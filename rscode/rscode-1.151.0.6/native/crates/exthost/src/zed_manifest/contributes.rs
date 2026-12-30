//! What a Zed package brings, as VS Code's `contributes`: languages and their tree-sitter grammars from
//! `languages/*/config.toml`, theme and icon theme families, snippet files, a setting section per language server
//! and debug adapter, and debuggers from their schemas. The files keep Zed's format; the readers convert them when
//! they load (docs/extensions.md).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path};
use std::sync::Arc;

use anyhow::Context;
use serde_json::{Map, Value, json};

use super::MANIFEST_KEY;
use crate::scan::ScannedExtension;

/// The problems the scan found in the package's files, each `{ severity, message }`, for its extension messages.
pub const MESSAGES_KEY: &str = "zedMessages";
/// A language's `editor.*` defaults by its Zed name, kept to write `configurationDefaults` once its id is known.
const DEFAULTS_KEY: &str = "zedLanguageDefaults";
/// The Zed language name a language, grammar, snippet file or debugger entry resolves to a language id from.
pub const NAME_KEY: &str = "zedName";
/// The debuggers' languages by Zed name.
const LANGUAGE_NAMES_KEY: &str = "zedLanguages";
/// A language's `config.toml`, read and converted when the language registers.
pub const CONFIGURATION_KEY: &str = "zedConfiguration";
/// A language Zed hides (`hidden = true`): registered with no name, so no picker lists it.
const HIDDEN_KEY: &str = "zedHidden";
/// A language whose name is an id or alias of a VS Code language: it adds to that language and keeps its
/// configuration.
pub const MAPPED_KEY: &str = "zedMapped";
/// A `contributes.grammars` entry that is a tree-sitter grammar: `{ grammar, highlights, injections?, outline? }`.
pub const TREE_SITTER_KEY: &str = "treeSitter";
/// A `contributes.themes` entry of a Zed theme family: the theme's name in the family file.
pub const THEME_KEY: &str = "zedTheme";
/// A `contributes.iconThemes` entry of a Zed icon theme family: the icon theme's name in the family file.
pub const ICON_THEME_KEY: &str = "zedIconTheme";
/// A `contributes.snippets` entry for every language (`snippets.json`).
pub const GLOBAL_SNIPPETS_KEY: &str = "zedGlobal";

/// What the scan needs of a package's theme, icon theme and snippet files, by path, each with the modification time
/// of the file it was read from: the families' theme names and appearances, `true` for a snippet file that parses.
/// An installed package keeps them in `__metadata.json`, so a scan reads only the files changed since.
pub struct FileSummaries {
    known: Map<String, Value>,
    used: Map<String, Value>,
}

impl FileSummaries {
    pub fn new(known: &Value) -> Self {
        FileSummaries { known: known.as_object().cloned().unwrap_or_default(), used: Map::new() }
    }

    /// The summary of the file `path` of the package in `folder`: the one kept while the file's modification time is
    /// the one it was read at, else `read` of the file.
    fn get(&mut self, folder: &Path, path: &str, read: impl FnOnce() -> anyhow::Result<Value>) -> anyhow::Result<Value> {
        let modified = std::fs::metadata(folder.join(path)).and_then(|metadata| metadata.modified()).ok().and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map(|since| since.as_nanos() as u64);
        let known = self.known.get(path).filter(|entry| modified.is_some() && entry["modified"].as_u64() == modified);
        let summary = match known {
            Some(entry) => entry["summary"].clone(),
            None => read()?,
        };
        if let Some(modified) = modified {
            self.used.insert(path.to_owned(), json!({ "modified": modified, "summary": summary }));
        }
        Ok(summary)
    }

    /// The summaries of the files the scan read, when they differ from the ones known before it.
    pub fn changed(self) -> Option<Value> {
        (self.used != self.known).then_some(Value::Object(self.used))
    }
}

/// The `contributes` of the package in `folder` and the description keys beside it; problems go to `messages`.
pub(super) fn contributes(folder: &Path, manifest: &Value, title: &str, description: &mut Value, summaries: &mut FileSummaries) {
    let mut messages = Vec::new();
    let mut contributes = Map::new();
    let mut defaults = Map::new();
    let mut debugger_languages: HashMap<String, Vec<String>> = HashMap::new();
    let (mut languages, mut grammars) = (Vec::new(), Vec::new());
    for dir in listed_or_found(folder, &manifest["languages"], "languages", |path| path.join("config.toml").is_file()) {
        match language(folder, &dir, &mut languages, &mut grammars, &mut defaults, &mut debugger_languages) {
            Ok(Some(problem)) => messages.push(json!({ "message": problem, "severity": "warning" })),
            Ok(None) => {}
            Err(error) => messages.push(json!({ "message": format!("{error:#}"), "severity": "error" })),
        }
    }
    let mut themes = Vec::new();
    for path in listed_or_found(folder, &manifest["themes"], "themes", |path| path.extension().is_some_and(|extension| extension == "json")) {
        match family(folder, &path, summaries) {
            Ok(family) => themes.extend(family.into_iter().map(|(name, appearance)| json!({ "label": name, "path": path, "uiTheme": if appearance == "light" { "vs" } else { "vs-dark" }, THEME_KEY: name }))),
            Err(error) => messages.push(json!({ "message": format!("{error:#}"), "severity": "error" })),
        }
    }
    let mut icon_themes = Vec::new();
    for path in listed_or_found(folder, &manifest["icon_themes"], "icon_themes", |path| path.extension().is_some_and(|extension| extension == "json")) {
        match family(folder, &path, summaries) {
            Ok(family) => icon_themes.extend(family.into_iter().map(|(name, _)| json!({ "id": name, "label": name, "path": path, ICON_THEME_KEY: name }))),
            Err(error) => messages.push(json!({ "message": format!("{error:#}"), "severity": "error" })),
        }
    }
    let mut snippets = Vec::new();
    for path in snippet_files(folder, &manifest["snippets"], &mut messages) {
        let parses = || read_json(folder, &path).and_then(|snippets| if snippets.is_object() { Ok(json!(true)) } else { anyhow::bail!("{path} is not a JSON object") });
        if let Err(error) = summaries.get(folder, &path, parses) {
            messages.push(json!({ "message": format!("{error:#}"), "severity": "error" }));
            continue;
        }
        let stem = Path::new(&path).file_stem().map(|stem| stem.to_string_lossy().to_lowercase()).unwrap_or_default();
        snippets.push(match stem.as_str() {
            "snippets" => json!({ "path": path, GLOBAL_SNIPPETS_KEY: true }),
            _ => json!({ "language": stem, "path": path, NAME_KEY: stem }),
        });
    }
    let mut properties = Map::new();
    for server in manifest["language_servers"].as_object().into_iter().flat_map(Map::keys) {
        server_settings(server, &mut properties);
    }
    let mut debuggers = Vec::new();
    for (adapter, entry) in manifest["debug_adapters"].as_object().into_iter().flatten() {
        properties.insert(format!("{adapter}.binary.path"), json!({ "default": "", "description": format!("The path of the `{adapter}` debug adapter's executable. When empty, the extension provides it."), "restricted": true, "scope": "machine-overridable", "type": "string" }));
        let schema_path = entry["schema_path"].as_str().map_or_else(|| format!("debug_adapter_schemas/{adapter}.json"), str::to_owned);
        match read_json(folder, &schema_path) {
            Ok(schema) => {
                let names = debugger_languages.remove(adapter).unwrap_or_default();
                debuggers.push(json!({ "configurationAttributes": { "attach": schema, "launch": schema }, "label": adapter, "languages": names.iter().map(|name| language_id(name)).collect::<Vec<_>>(), "type": adapter, LANGUAGE_NAMES_KEY: names }));
            }
            Err(error) => messages.push(json!({ "message": format!("{error:#}"), "severity": "error" })),
        }
    }
    let mut add = |key: &str, items: Vec<Value>| {
        if !items.is_empty() {
            contributes.insert(key.into(), Value::Array(items));
        }
    };
    add("debuggers", debuggers);
    add("grammars", grammars);
    add("iconThemes", icon_themes);
    add("languages", languages);
    add("snippets", snippets);
    add("themes", themes);
    if !properties.is_empty() {
        properties.sort_keys();
        contributes.insert("configuration".into(), json!({ "properties": properties, "title": title }));
    }
    if !defaults.is_empty() {
        description[DEFAULTS_KEY] = Value::Object(defaults);
    }
    resolve(&mut contributes, &description[DEFAULTS_KEY], &HashMap::new());
    description["contributes"] = Value::Object(contributes);
    if !messages.is_empty() {
        description[MESSAGES_KEY] = Value::Array(messages);
    }
}

/// The `provides` kinds of what the scan found.
pub(super) fn found_kinds(contributes: &Value) -> Vec<&'static str> {
    let kinds = [("debuggers", "debug-adapters"), ("grammars", "grammars"), ("iconThemes", "icon-themes"), ("languages", "languages"), ("snippets", "snippets"), ("themes", "themes")];
    kinds.into_iter().filter(|(key, _)| contributes[key].as_array().is_some_and(|items| !items.is_empty())).map(|(_, kind)| kind).collect()
}

/// The `<server>.*` settings of a language server (port/notes.md "Zed package content").
fn server_settings(server: &str, properties: &mut Map<String, Value>) {
    let binary = |description: String, kind: &str, default: Value| json!({ "default": default, "description": description, "restricted": true, "scope": "machine-overridable", "type": kind });
    let object = |description: String| json!({ "default": {}, "description": description, "scope": "resource", "type": "object" });
    let mut arguments = binary(format!("The arguments the `{server}` language server starts with, in place of the extension's."), "array", json!([]));
    arguments["items"] = json!({ "type": "string" });
    properties.insert(format!("{server}.binary.arguments"), arguments);
    properties.insert(format!("{server}.binary.env"), binary(format!("The environment variables the `{server}` language server starts with, beside the extension's."), "object", json!({})));
    properties.insert(format!("{server}.binary.path"), binary(format!("The path of the `{server}` language server's executable. When empty, the extension provides it."), "string", json!("")));
    properties.insert(format!("{server}.initializationOptions"), object(format!("The initialization options of the `{server}` language server, over the extension's.")));
    properties.insert(format!("{server}.settings"), object(format!("The settings the `{server}` language server reads as its workspace configuration.")));
}

/// One `languages/<name>` folder: its language entry, its grammar and its defaults. A missing grammar is a problem,
/// not a failure.
fn language(folder: &Path, dir: &str, languages: &mut Vec<Value>, grammars: &mut Vec<Value>, defaults: &mut Map<String, Value>, debugger_languages: &mut HashMap<String, Vec<String>>) -> anyhow::Result<Option<String>> {
    let config_path = format!("{dir}/config.toml");
    let config = read_toml(folder, &config_path)?;
    let name = config["name"].as_str().filter(|name| !name.trim().is_empty()).with_context(|| format!("{config_path} has no 'name'"))?.to_owned();
    let lsp_id = language_id(&name);
    let suffixes: Vec<&str> = config["path_suffixes"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|suffix| !suffix.is_empty()).collect();
    let mut entry = json!({
        "extensions": suffixes.iter().map(|suffix| format!(".{suffix}")).collect::<Vec<_>>(),
        "filenames": suffixes,
        "id": lsp_id,
        CONFIGURATION_KEY: config_path,
        NAME_KEY: name,
    });
    if let Some(pattern) = config["first_line_pattern"].as_str().filter(|pattern| !pattern.is_empty()) {
        entry["firstLine"] = json!(first_line(pattern));
    }
    if config["hidden"] == true {
        entry[HIDDEN_KEY] = json!(true);
    }
    languages.push(entry);
    let mut editor = Map::new();
    if let Some(size) = config["tab_size"].as_u64() {
        editor.insert("editor.tabSize".into(), json!(size));
    }
    if let Some(hard_tabs) = config["hard_tabs"].as_bool() {
        editor.insert("editor.insertSpaces".into(), json!(!hard_tabs));
    }
    if let Some(wrap) = config["soft_wrap"].as_str().and_then(word_wrap) {
        editor.insert("editor.wordWrap".into(), json!(wrap));
    }
    if !editor.is_empty() {
        defaults.insert(name.clone(), Value::Object(editor));
    }
    for adapter in config["debuggers"].as_array().into_iter().flatten().filter_map(Value::as_str) {
        debugger_languages.entry(adapter.to_owned()).or_default().push(name.clone());
    }
    let Some(grammar) = config["grammar"].as_str() else { return Ok(None) };
    let wasm = format!("grammars/{grammar}.wasm");
    let highlights = format!("{dir}/highlights.scm");
    if !super::is_id(grammar) || !folder.join(&wasm).is_file() {
        return Ok(Some(format!("The language '{name}' names the grammar '{grammar}', which the package does not hold as {wasm}.")));
    }
    if !folder.join(&highlights).is_file() {
        return Ok(Some(format!("The language '{name}' has no {highlights}.")));
    }
    let mut tree_sitter = json!({ "grammar": grammar, "highlights": highlights });
    for query in ["injections", "outline"] {
        let path = format!("{dir}/{query}.scm");
        if folder.join(&path).is_file() {
            tree_sitter[query] = json!(path);
        }
    }
    grammars.push(json!({ "language": lsp_id, "path": wasm, "scopeName": format!("source.{lsp_id}"), TREE_SITTER_KEY: tree_sitter, NAME_KEY: name }));
    Ok(None)
}

/// Zed's `soft_wrap` as `editor.wordWrap`.
fn word_wrap(soft_wrap: &str) -> Option<&'static str> {
    match soft_wrap {
        "none" | "prefer_line" => Some("off"),
        "editor_width" => Some("on"),
        "bounded" | "preferred_line_length" => Some("bounded"),
        _ => None,
    }
}

/// Zed's `LanguageName::lsp_id`: the lowercased name, `Plain Text` as `plaintext`.
pub fn language_id(name: &str) -> String {
    match name {
        "Plain Text" => "plaintext".into(),
        name => name.to_lowercase(),
    }
}

/// Zed's `first_line_pattern` as a `firstLine`: Zed finds the pattern anywhere in the first line, VS Code matches
/// `firstLine` at its start, so a pattern not anchored itself may start after any text.
fn first_line(pattern: &str) -> String {
    match pattern.starts_with('^') {
        true => pattern.to_owned(),
        false => format!(".*(?:{pattern})"),
    }
}

/// The names and appearances of the themes of a theme or icon theme family file.
fn family(folder: &Path, path: &str, summaries: &mut FileSummaries) -> anyhow::Result<Vec<(String, String)>> {
    let read = || {
        let family = read_json(folder, path)?;
        let themes = family["themes"].as_array().with_context(|| format!("{path} has no 'themes' list"))?;
        let mut found = Vec::new();
        for theme in themes {
            let name = theme["name"].as_str().filter(|name| !name.is_empty()).with_context(|| format!("A theme of {path} has no 'name'"))?;
            found.push(json!({ "appearance": theme["appearance"].as_str().unwrap_or("dark"), "name": name }));
        }
        Ok(Value::Array(found))
    };
    let summary = summaries.get(folder, path, read)?;
    Ok(summary.as_array().into_iter().flatten().filter_map(|theme| Some((theme["name"].as_str()?.to_owned(), theme["appearance"].as_str()?.to_owned()))).collect())
}

/// The manifest's snippet files, else `snippets.json` beside it.
fn snippet_files(folder: &Path, listed: &Value, messages: &mut Vec<Value>) -> Vec<String> {
    let paths: Vec<String> = match listed {
        Value::String(path) => vec![path.clone()],
        Value::Array(paths) => paths.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        _ => return folder.join("snippets.json").is_file().then(|| vec!["snippets.json".to_owned()]).unwrap_or_default(),
    };
    paths
        .into_iter()
        .filter(|path| {
            let inside = inside(path);
            if !inside {
                messages.push(json!({ "message": format!("The snippet file {path} is outside the extension's folder."), "severity": "error" }));
            }
            inside
        })
        .collect()
}

/// The manifest's list of paths when it has one, else the entries of the folder `dir` that pass `keep`, by name.
fn listed_or_found(folder: &Path, listed: &Value, dir: &str, keep: impl Fn(&Path) -> bool) -> Vec<String> {
    if let Some(paths) = listed.as_array().filter(|paths| !paths.is_empty()) {
        return paths.iter().filter_map(Value::as_str).filter(|path| inside(path)).map(|path| path.trim_end_matches('/').to_owned()).collect();
    }
    let Ok(entries) = std::fs::read_dir(folder.join(dir)) else { return Vec::new() };
    let mut found: Vec<String> = entries.filter_map(|entry| entry.ok()).filter(|entry| keep(&entry.path())).map(|entry| format!("{dir}/{}", entry.file_name().to_string_lossy())).collect();
    found.sort();
    found
}

/// A relative path that stays inside the extension's folder.
fn inside(path: &str) -> bool {
    Path::new(path).components().all(|component| matches!(component, Component::Normal(_) | Component::CurDir))
}

fn read_json(folder: &Path, path: &str) -> anyhow::Result<Value> {
    anyhow::ensure!(inside(path), "{path} is outside the extension's folder");
    let text = std::fs::read_to_string(folder.join(path)).with_context(|| format!("Cannot read {path}"))?;
    let mut errors = Vec::new();
    let value = config::json::parse(&text, &mut errors, config::json::ParseOptions::default());
    value.filter(|_| errors.is_empty()).with_context(|| format!("{path} is not valid JSON"))
}

fn read_toml(folder: &Path, path: &str) -> anyhow::Result<Value> {
    anyhow::ensure!(inside(path), "{path} is outside the extension's folder");
    read_toml_file(&folder.join(path)).with_context(|| format!("Cannot read {path}"))
}

fn read_toml_file(path: &Path) -> anyhow::Result<Value> {
    let table: toml::Table = toml::from_str(&std::fs::read_to_string(path)?)?;
    Ok(serde_json::to_value(table)?)
}

/// A language's `config.toml` as a VS Code language configuration (language-configuration.json's shape).
pub fn read_language_configuration(path: &Path) -> anyhow::Result<Value> {
    Ok(language_configuration(&read_toml_file(path)?))
}

/// wordHelper.ts `USUAL_WORD_SEPARATORS`.
const USUAL_WORD_SEPARATORS: &str = "`~!@#$%^&*()-=+[{]}\\|;:'\",.<>/?";

/// Zed's `LanguageConfig` as a VS Code language configuration: comments, brackets, auto-closing and surrounding
/// pairs, `autoCloseBefore`, the word pattern and the indentation rules.
pub fn language_configuration(config: &Value) -> Value {
    let mut configuration = json!({});
    if let Some(line) = config["line_comments"][0].as_str().map(str::trim_end).filter(|line| !line.is_empty()) {
        configuration["comments"]["lineComment"] = json!(line);
    }
    let block = &config["block_comment"];
    let (start, end) = match block {
        Value::Array(pair) => (pair.first().and_then(Value::as_str), pair.get(1).and_then(Value::as_str)),
        _ => (block["start"].as_str(), block["end"].as_str()),
    };
    if let (Some(start), Some(end)) = (start.map(str::trim), end.map(str::trim)) {
        configuration["comments"]["blockComment"] = json!([start, end]);
    }
    let pairs: Vec<&Value> = config["brackets"].as_array().into_iter().flatten().filter(|pair| pair["start"].is_string() && pair["end"].is_string()).collect();
    if !pairs.is_empty() {
        let pair = |pair: &Value| json!([pair["start"], pair["end"]]);
        configuration["brackets"] = pairs.iter().filter(|bracket| bracket["start"] != bracket["end"]).map(|bracket| pair(bracket)).collect();
        configuration["autoClosingPairs"] = pairs
            .iter()
            .filter(|bracket| bracket["close"] == true)
            .map(|bracket| {
                let not_in: Vec<&str> = bracket["not_in"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|scope| matches!(*scope, "comment" | "string")).collect();
                let mut entry = json!({ "close": bracket["end"], "open": bracket["start"] });
                if !not_in.is_empty() {
                    entry["notIn"] = json!(not_in);
                }
                entry
            })
            .collect();
        configuration["surroundingPairs"] = pairs.iter().filter(|bracket| bracket["surround"] != false).map(|bracket| pair(bracket)).collect();
    }
    if let Some(before) = config["autoclose_before"].as_str().filter(|before| !before.is_empty()) {
        configuration["autoCloseBefore"] = json!(before);
    }
    let word_characters: String = config["word_characters"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if !word_characters.is_empty() {
        let separators: String = USUAL_WORD_SEPARATORS.chars().filter(|separator| !word_characters.contains(*separator)).map(|separator| format!("\\{separator}")).collect();
        configuration["wordPattern"] = json!(format!("(-?\\d*\\.\\d\\w*)|([^{separators}\\s]+)"));
    }
    let (increase, decrease) = (config["increase_indent_pattern"].as_str(), config["decrease_indent_pattern"].as_str());
    if increase.is_some() || decrease.is_some() {
        const NEVER: &str = "a^";
        configuration["indentationRules"] = json!({ "decreaseIndentPattern": decrease.unwrap_or(NEVER), "increaseIndentPattern": increase.unwrap_or(NEVER) });
    }
    configuration
}

/// The fields of `contributes` that `resolve_language_ids` writes.
const RESOLVED_FIELDS: [&str; 5] = ["configurationDefaults", "debuggers", "grammars", "languages", "snippets"];

/// Gives the languages of the Zed packages among `extensions` their ids: a language whose name is the id or an
/// alias of a VS Code language (`others` and `extensions`, case-insensitively) takes that id, any other Zed's
/// `lsp_id`. The grammars, snippet files, debuggers and language defaults follow. Running it again gives the same.
/// Returns the indices of the extensions whose description changed: only those get a description of their own, the
/// others keep sharing theirs with the other extension lists.
pub fn resolve_language_ids(extensions: &mut [ScannedExtension], others: &[ScannedExtension]) -> Vec<usize> {
    let is_zed = |extension: &ScannedExtension| extension.description[MANIFEST_KEY].is_object();
    if !extensions.iter().any(is_zed) {
        return Vec::new();
    }
    let mut known: HashMap<String, String> = HashMap::new();
    for extension in others.iter().chain(extensions.iter()).filter(|extension| !is_zed(extension)) {
        for language in extension.description["contributes"]["languages"].as_array().into_iter().flatten() {
            let Some(id) = language["id"].as_str() else { continue };
            known.insert(id.to_lowercase(), id.to_owned());
            for alias in language["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|alias| !alias.is_empty()) {
                known.insert(alias.to_lowercase(), id.to_owned());
            }
        }
    }
    let mut changed = Vec::new();
    for (index, extension) in extensions.iter_mut().enumerate().filter(|(_, extension)| is_zed(extension)) {
        let contributes = &extension.description["contributes"];
        let mut resolved: Map<String, Value> = RESOLVED_FIELDS.iter().filter_map(|field| Some(((*field).to_owned(), contributes.get(*field)?.clone()))).collect();
        resolve(&mut resolved, &extension.description[DEFAULTS_KEY], &known);
        if RESOLVED_FIELDS.iter().all(|field| resolved.get(*field) == contributes.get(*field)) {
            continue;
        }
        let Some(contributes) = Arc::make_mut(&mut extension.description)["contributes"].as_object_mut() else { continue };
        for field in RESOLVED_FIELDS {
            match resolved.remove(field) {
                Some(value) => contributes.insert(field.to_owned(), value),
                None => contributes.remove(field),
            };
        }
        changed.push(index);
    }
    changed
}

/// `resolve_language_ids` on the `RESOLVED_FIELDS` of one Zed package's `contributes`, `defaults` its language
/// defaults by language name.
fn resolve(contributes: &mut Map<String, Value>, defaults: &Value, known: &HashMap<String, String>) {
    let mut ids: HashMap<String, String> = HashMap::new();
    let mut mapped: HashSet<String> = HashSet::new();
    for language in contributes.get_mut("languages").and_then(Value::as_array_mut).into_iter().flatten() {
        let Some(name) = language[NAME_KEY].as_str().map(str::to_owned) else { continue };
        let Some(entry) = language.as_object_mut() else { continue };
        let existing = known.get(&name.to_lowercase());
        let id = existing.cloned().unwrap_or_else(|| language_id(&name));
        entry.insert("id".into(), json!(id));
        match existing {
            Some(_) => {
                entry.remove("aliases");
                entry.insert(MAPPED_KEY.into(), json!(true));
                mapped.insert(name.clone());
            }
            None => {
                let aliases = if entry.contains_key(HIDDEN_KEY) { json!([]) } else { json!([name]) };
                entry.insert("aliases".into(), aliases);
                entry.remove(MAPPED_KEY);
            }
        }
        ids.insert(name.to_lowercase(), id);
    }
    let id_of = |name: &str| ids.get(&name.to_lowercase()).or_else(|| known.get(&name.to_lowercase())).cloned().unwrap_or_else(|| language_id(name));
    for grammar in contributes.get_mut("grammars").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(name) = grammar[NAME_KEY].as_str() {
            let id = id_of(name);
            grammar["scopeName"] = json!(format!("source.{id}"));
            grammar["language"] = json!(id);
        }
    }
    for snippet in contributes.get_mut("snippets").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(name) = snippet[NAME_KEY].as_str() {
            snippet["language"] = json!(id_of(name));
        }
    }
    for debugger in contributes.get_mut("debuggers").and_then(Value::as_array_mut).into_iter().flatten() {
        let languages: Vec<String> = debugger[LANGUAGE_NAMES_KEY].as_array().into_iter().flatten().filter_map(Value::as_str).map(&id_of).collect();
        debugger["languages"] = json!(languages);
    }
    let defaults: BTreeMap<String, Value> = defaults
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| !mapped.contains(*name))
        .map(|(name, editor)| (format!("[{}]", id_of(name)), editor.clone()))
        .collect();
    match defaults.is_empty() {
        true => contributes.remove("configurationDefaults"),
        false => contributes.insert("configurationDefaults".into(), json!(defaults)),
    };
}
