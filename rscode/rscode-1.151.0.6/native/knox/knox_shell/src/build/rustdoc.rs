// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Signatures and documentation of the crates a project really uses (RL-28, RL-29, `rustdoc.ts`): from the JSON of
//! rustdoc, or the sources of the locked version. Never from docs.rs, which shows another version.

use super::pinned_crates::resolve_pinned_crates;
use anyhow::Result;
use knox_util::js;
use serde_json::{Map, Value};

pub const RUSTDOC_FALLBACK_MARKER: &str = "pinned registry/vendor source";
const MAX_HITS: usize = 5;
/// Types nested deeper than this are cut.
const MAX_TYPE_DEPTH: usize = 8;

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value[key].as_str().map(js::trim).filter(|text| !text.is_empty())
}

/// The formats of rustdoc name the same flag in several ways.
fn flag(value: &Value, keys: [&str; 2]) -> bool {
    keys.iter().any(|key| value[key] == true)
}

fn type_name(kind: &Value, depth: usize) -> String {
    if depth > MAX_TYPE_DEPTH {
        return "_".into();
    }
    let kind = match kind {
        Value::String(name) if name == "unit" => return "()".into(),
        Value::String(name) => return name.clone(),
        Value::Object(kind) => kind,
        _ => return String::new(),
    };
    let nested = |value: &Value| type_name(value, depth + 1);
    let object = |key: &str| kind.get(key).filter(|value| value.is_object());
    let is_mutable = |value: &Value| value["is_mutable"] == true || value["mutability"] == "mut";
    if let Some(name) = ["generic", "primitive"].iter().find_map(|key| kind.get(*key)?.as_str()) {
        return name.into();
    }
    if let Some(path) = object("resolved_path") {
        let name = path["path"].as_str().or(path["name"].as_str()).unwrap_or_default();
        return format!("{name}{}", generic_arguments(&path["args"], depth + 1));
    }
    if let Some(reference) = object("borrowed_ref") {
        let lifetime = reference["lifetime"].as_str().map(|lifetime| format!("{lifetime} ")).unwrap_or_default();
        return format!("&{lifetime}{}{}", if is_mutable(reference) { "mut " } else { "" }, nested(&reference["type"]));
    }
    if let Some(pointer) = object("raw_pointer") {
        return format!("*{} {}", if is_mutable(pointer) { "mut" } else { "const" }, nested(&pointer["type"]));
    }
    if let Some(Value::Array(items)) = kind.get("tuple") {
        return format!("({})", items.iter().map(nested).collect::<Vec<_>>().join(", "));
    }
    if let Some(slice) = kind.get("slice").filter(|slice| slice.is_object()) {
        return format!("[{}]", nested(slice));
    }
    if let Some(array) = object("array") {
        return format!("[{}; {}]", nested(&array["type"]), array["len"].as_str().unwrap_or_default());
    }
    if kind.contains_key("output") || kind.contains_key("inputs") {
        return function_signature(kind, "fn", &Value::Null, depth);
    }
    String::new()
}

/// `<T, 'a>`, or nothing.
fn generic_arguments(arguments: &Value, depth: usize) -> String {
    let list = arguments["angle_bracketed"]["args"].as_array().into_iter().flatten();
    let name =
        |argument: &Value| type_name(["type", "lifetime"].iter().find_map(|key| argument.get(key).filter(|value| !value.is_null())).unwrap_or(argument), depth);
    let names: Vec<String> = list.map(name).filter(|name| !name.is_empty()).collect();
    if names.is_empty() { String::new() } else { format!("<{}>", names.join(", ")) }
}

fn function_signature(declaration: &Map<String, Value>, name: &str, header: &Value, depth: usize) -> String {
    let input = |input: &Value| {
        // A pair of a name and a type, or an object with both.
        let (name, kind) = if input.is_array() { (&input[0], &input[1]) } else { (&input["name"], &input["type"]) };
        let (name, kind) = (name.as_str().unwrap_or("_"), type_name(kind, depth + 1));
        if kind.is_empty() { name.to_string() } else { format!("{name}: {kind}") }
    };
    let inputs = declaration.get("inputs").and_then(Value::as_array).into_iter().flatten().map(input).collect::<Vec<_>>().join(", ");
    let output = match declaration.get("output") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(unit)) if unit == "unit" => String::new(),
        Some(Value::Object(empty)) if empty.is_empty() => String::new(),
        Some(output) => format!(" -> {}", type_name(output, depth + 1)),
    };
    let mut words = String::new();
    for (keys, word) in [(["is_const", "const"], "const "), (["is_async", "async"], "async "), (["is_unsafe", "unsafe"], "unsafe ")] {
        if flag(header, keys) {
            words.push_str(word);
        }
    }
    format!("{words}fn {name}({inputs}){output}")
}

fn signature(item: &Value, name: &str) -> Option<String> {
    if let Some(declaration) = text(item, "decl") {
        return Some(declaration.into());
    }
    for kind in ["function", "struct", "enum", "trait", "type_alias", "constant"] {
        let inner = &item["inner"][kind];
        if !inner.is_object() {
            continue;
        }
        if let Some(declaration) = text(inner, "decl").or_else(|| text(inner, "header")) {
            return Some(declaration.into());
        }
        if kind != "function" {
            return Some(format!("{kind} {name}"));
        }
        if let Some(declaration) = inner["decl"].as_object().or(inner["sig"].as_object()) {
            return Some(function_signature(declaration, name, &inner["header"], 0));
        }
    }
    None
}

/// The items with the name `query` in the JSON of rustdoc, each with its signature and documentation; `a::b::C` looks
/// for `C`. The error is one of the JSON.
pub fn lookup_rustdoc_symbol(json: &str, query: &str) -> Result<Option<String>> {
    let query = js::trim(query).to_lowercase();
    if query.is_empty() {
        return Ok(None);
    }
    let short = query.rsplit("::").next().unwrap_or(&query);
    let document: Value = serde_json::from_str(json)?;
    let mut items: Vec<(&String, &Value)> = document["index"].as_object().into_iter().flatten().collect();
    // As JavaScript has them: numbers first, by value. Rustdoc itself writes them in no order.
    items.sort_by_key(|(id, _)| id.parse::<u32>().unwrap_or(u32::MAX));
    let mut hits = Vec::new();
    for (id, item) in items {
        let path = &document["paths"][id];
        let hint = match path["path"].as_array().and_then(|path| path.last()) {
            Some(last) => last.as_str(),
            None => path["name"].as_str(),
        };
        let name = item["name"].as_str().filter(|name| !name.is_empty()).or(hint).unwrap_or_default();
        let lower = name.to_lowercase();
        if !item.is_object() || lower.is_empty() || !(lower == query || lower == short || lower.ends_with(&format!("::{short}"))) {
            continue;
        }
        let parts = [Some(name.to_string()), signature(item, name), text(item, "docs").map(str::to_string)];
        hits.push(parts.into_iter().flatten().collect::<Vec<_>>().join("\n"));
        if hits.len() == MAX_HITS {
            break;
        }
    }
    Ok((!hits.is_empty()).then(|| hits.join("\n\n")))
}

/// Where the sources of a crate are on this machine.
fn source_hints(name: &str, version: Option<&str>) -> String {
    let folder = format!("{name}-{}", version.unwrap_or("<locked-version>"));
    format!(
        "Read pinned source (do not invent APIs, do not scrape docs.rs):\n\
         - vendor/{name}/src/ or vendor/{folder}/src/\n\
         - ~/.cargo/registry/src/*/{folder}/src/"
    )
}

/// The answer when there is no JSON for a symbol: which sources to read.
pub fn doc_lookup_fallback(symbol: &str, cargo_toml: &str, cargo_lock: &str) -> String {
    let symbol = js::trim(symbol);
    let wanted = symbol.split("::").next().unwrap_or_default();
    let mut lines = vec![
        if symbol.is_empty() {
            "builtin_build action=doc needs a symbol (e.g. doc: tokio::sync::Mutex).".to_string()
        } else {
            format!("No rustdoc JSON for {symbol}.")
        },
        "Prefer rust-analyzer hover / goToDefinition. Do not scrape docs.rs as ground truth.".into(),
    ];
    let placeholder = if wanted.is_empty() { "<crate>" } else { wanted };
    match resolve_pinned_crates(cargo_toml, cargo_lock) {
        None => lines.push("No Cargo.lock — run cargo generate-lockfile before reading crate APIs.".into()),
        Some(crates) => {
            if let Some(found) = crates.iter().find(|pinned| pinned.name.to_lowercase() == wanted.to_lowercase()) {
                lines.push(source_hints(&found.name, Some(&found.version)));
            } else {
                if !crates.is_empty() {
                    let list: Vec<String> = crates.iter().take(8).map(|pinned| format!("{} {}", pinned.name, pinned.version)).collect();
                    lines.push(format!("Pinned crates: {}.", list.join(", ")));
                }
                lines.push(source_hints(placeholder, None));
            }
        }
    }
    lines.push(RUSTDOC_FALLBACK_MARKER.into());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn lookup(document: &Value, query: &str) -> Option<String> {
        lookup_rustdoc_symbol(&document.to_string(), query).unwrap()
    }

    #[test]
    fn a_symbol_has_a_signature_and_documentation() {
        let document =
            json!({"index": {"0:1": {"name": "add", "docs": "Add two integers.", "inner": {"function": {"decl": "pub fn add(a: i32, b: i32) -> i32"}}}}});
        assert_eq!(lookup(&document, " math::Add ").as_deref(), Some("add\npub fn add(a: i32, b: i32) -> i32\nAdd two integers."));
        assert_eq!(lookup(&document, "missing"), None);
        assert_eq!(lookup(&document, ""), None);
        assert!(lookup_rustdoc_symbol("{", "add").is_err());
    }

    /// The name is in `paths`, and the declaration has parts.
    #[test]
    fn a_signature_is_put_together_from_its_parts() {
        let function = |header: Value, inputs: Value, output: Value| {
            let document = json!({
                "format_version": 39,
                "paths": {"7": {"crate_id": 0, "path": ["mini_rust", "add"], "kind": "function"}},
                "index": {"7": {"docs": "Add.", "inner": {"function": {"header": header, "sig": {"inputs": inputs, "output": output}}}}},
            });
            lookup(&document, "add").unwrap()
        };
        let i32 = json!({"primitive": "i32"});
        assert_eq!(function(json!({"is_const": false}), json!([["a", i32], ["b", i32]]), i32.clone()), "add\nfn add(a: i32, b: i32) -> i32\nAdd.");
        let list = json!({"resolved_path": {"path": "Vec", "args": {"angle_bracketed": {"args": [{"type": {"generic": "T"}}, {"lifetime": "'a"}]}}}});
        let inputs = json!([
            ["self", {"borrowed_ref": {"lifetime": "'a", "is_mutable": true, "type": {"generic": "Self"}}}],
            {"name": "raw", "type": {"raw_pointer": {"is_mutable": false, "type": {"slice": {"primitive": "u8"}}}}},
            ["pair", {"tuple": [{"primitive": "u8"}, {"array": {"type": {"primitive": "u8"}, "len": "4"}}]}],
            ["f", {"output": null, "inputs": [["_", {"primitive": "u8"}]]}],
        ]);
        assert_eq!(
            function(json!({"is_async": true, "is_unsafe": true}), inputs, list),
            "add\nasync unsafe fn add(self: &'a mut Self, raw: *const [u8], pair: (u8, [u8; 4]), f: fn fn(_: u8)) -> Vec<T, 'a>\nAdd."
        );
    }

    #[test]
    fn hits_are_in_the_order_of_their_numbers() {
        let item = |kind: &str| json!({"name": "X", "inner": {kind: {}}});
        let document = json!({"index": {"10": item("struct"), "a": item("trait"), "9": item("enum")}});
        assert_eq!(lookup(&document, "x").as_deref(), Some("X\nenum X\n\nX\nstruct X\n\nX\ntrait X"));
    }

    #[test]
    fn without_json_the_locked_sources_are_named() {
        let manifest = "[dependencies]\ntokio = \"1\"\n";
        let lock = "[[package]]\nname = \"tokio\"\nversion = \"1.40.0\"\n";
        let text = doc_lookup_fallback("tokio::sync::Mutex", manifest, lock);
        for part in ["tokio-1.40.0", "~/.cargo/registry/src", "vendor/", RUSTDOC_FALLBACK_MARKER] {
            assert!(text.contains(part), "{part}");
        }
        assert!(!text.contains("docs.rs/tokio"));
        let other = doc_lookup_fallback("serde", manifest, lock);
        assert!(other.contains("Pinned crates: tokio 1.40.0.") && other.contains("serde-<locked-version>"));
        // Without a lock no version is made up.
        let text = doc_lookup_fallback("axum::Router", "[dependencies]\naxum = \"0.7\"\n", "");
        assert!(text.contains("cargo generate-lockfile") && !text.contains("axum-0"));
        assert!(doc_lookup_fallback("", "", "").starts_with("builtin_build action=doc needs a symbol"));
    }
}
