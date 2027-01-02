//! Builds `IExtensionDescription`s from extension folders the way the built-in scanner does:
//! package.json with its `%key%` strings replaced from package.nls.json, or a Zed package's extension.toml
//! (`zed_manifest::scan`).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::language_packs::Messages;

#[derive(Clone, Debug)]
pub struct ScannedExtension {
    pub id: String,
    pub location: PathBuf,
    /// Shared by every copy of the extension list (workbench, extensions view, host session): 3 MB for the built-ins.
    pub description: Arc<Value>,
}

impl ScannedExtension {
    pub fn has_code(&self) -> bool {
        self.description.get("main").is_some()
    }
}

/// Built-in extension folders the port does not ship: AI, and the sign-in and the tunnels of Microsoft (port/notes.md), and the color
/// themes: KnoxCoder has its own Dark and Light (extensions/builtin/knoxcoder-theme) and no other.
pub const REMOVED_BUILTINS: [&str; 14] = [
    "copilot",
    "microsoft-authentication",
    "prompt-basics",
    "tunnel-forwarding",
    "theme-abyss",
    "theme-defaults",
    "theme-kimbie-dark",
    "theme-monokai",
    "theme-monokai-dimmed",
    "theme-quietlight",
    "theme-red",
    "theme-solarized-dark",
    "theme-solarized-light",
    "theme-tomorrow-night-blue",
];
/// Upstream's product leaves these out too (build/lib/extensions.ts excludedExtensions); api-tests load theirs as development extensions.
const TEST_BUILTINS: [&str; 4] = ["vscode-api-tests", "vscode-colorize-tests", "vscode-colorize-perf-tests", "vscode-test-resolver"];

/// Scans every direct child folder of `dir` that holds a package.json, except `REMOVED_BUILTINS` and `TEST_BUILTINS`.
pub fn scan_builtin_extensions(dir: &Path) -> anyhow::Result<Vec<ScannedExtension>> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.join("package.json").is_file())
        .filter(|path| !path.file_name().is_some_and(|name| REMOVED_BUILTINS.iter().chain(&TEST_BUILTINS).any(|skipped| name == *skipped)))
        .collect();
    folders.sort();
    folders.iter().map(|folder| scan_extension(folder, true)).collect()
}

/// extensionsScannerService.ts `scanDevSystemExtensions`: the named extensions (product.json `builtInExtensions` and
/// `portBuiltInExtensions`) from `.build/builtInExtensions`, where port/tools/build/fetch-builtin-extensions puts them.
pub fn scan_dev_system_extensions<'a>(app_root: &Path, names: impl IntoIterator<Item = &'a str>) -> anyhow::Result<Vec<ScannedExtension>> {
    let folders = names.into_iter().map(|name| app_root.join(".build/builtInExtensions").join(name)).filter(|folder| folder.join("package.json").is_file());
    folders.map(|folder| scan_extension(&folder, true)).collect()
}

pub fn scan_extension(folder: &Path, is_builtin: bool) -> anyhow::Result<ScannedExtension> {
    if is_builtin && crate::language_packs::nls().translations.is_empty() && folder.starts_with(env!("VSCODE_SRC")) {
        static CACHE: std::sync::LazyLock<std::sync::Mutex<std::collections::HashMap<PathBuf, ScannedExtension>>> = std::sync::LazyLock::new(Default::default);
        if let Some(extension) = CACHE.lock().unwrap().get(folder).cloned() {
            return Ok(extension);
        }
        let extension = scan_extension_uncached(folder, is_builtin)?;
        CACHE.lock().unwrap().insert(folder.to_path_buf(), extension.clone());
        return Ok(extension);
    }
    scan_extension_uncached(folder, is_builtin)
}

/// Keep sideloaded and registry manifests on the same runtime contract before dispatch.
pub(crate) fn validate_wasm_entry(manifest: &Value) -> anyhow::Result<()> {
    let Some(wasm) = manifest.get("rscodeWasm") else { return Ok(()) };
    if manifest.get("main").is_some() || manifest.get("browser").is_some() {
        anyhow::bail!("A KnoxCoder WASM extension cannot also declare main or browser.");
    }
    let path = wasm["main"].as_str().unwrap_or_default();
    let path = path.strip_prefix("./").unwrap_or(path);
    anyhow::ensure!(!path.contains(['\\', ':']) && path.ends_with(".wasm") && path.split('/').all(|c| !matches!(c, "" | "." | "..")), "Invalid KnoxCoder WASM entry point");
    anyhow::ensure!(wasm["apiVersion"] == "1.0.0" && wasm["capabilities"] == json!(["commands"]), "Unsupported KnoxCoder WASM API or capabilities");
    Ok(())
}

fn scan_extension_uncached(folder: &Path, is_builtin: bool) -> anyhow::Result<ScannedExtension> {
    let mut manifest: Value = match std::fs::read(folder.join("package.json")) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && crate::zed_manifest::is_package(folder) => crate::zed_manifest::scan(folder)?,
        Err(error) => return Err(error.into()),
    };
    validate_wasm_entry(&manifest)?;
    let publisher = manifest["publisher"].as_str().unwrap_or("undefined_publisher");
    let name = manifest["name"].as_str().ok_or_else(|| anyhow::anyhow!("{} has no name", folder.display()))?;
    let id = format!("{publisher}.{name}");
    if let Some(messages) = crate::language_packs::localized_messages(folder, &id, crate::language_packs::nls()) {
        replace_nls_placeholders(&mut manifest, &messages, false);
    }

    let object = manifest.as_object_mut().expect("package.json is an object");
    object.insert("id".into(), json!(id));
    object.insert("identifier".into(), extension_identifier(&id));
    object.insert("isBuiltin".into(), json!(is_builtin));
    object.insert("isUserBuiltin".into(), json!(false));
    object.insert("isUnderDevelopment".into(), json!(false));
    object.insert("extensionLocation".into(), file_uri(folder));
    object.insert("targetPlatform".into(), json!("undefined"));
    object.insert("preRelease".into(), json!(false));
    // extensionsScannerService.ts: a proposal may carry its version, `name@2`; the description keeps the name.
    if let Some(proposals) = object.get("enabledApiProposals").and_then(Value::as_array).cloned() {
        let names: Vec<Value> = proposals.iter().filter_map(Value::as_str).map(|proposal| json!(proposal.split('@').next())).collect();
        object.insert("originalEnabledApiProposals".into(), Value::Array(proposals));
        object.insert("enabledApiProposals".into(), Value::Array(names));
    }

    Ok(ScannedExtension { id, location: folder.to_path_buf(), description: manifest.into() })
}

/// `ExtensionIdentifier` as it serializes: `{ value, _lower }`.
pub fn extension_identifier(id: &str) -> Value {
    json!({ "value": id, "_lower": id.to_lowercase() })
}

/// `UriComponents` of a file path, marked as a URI for revival on the other side.
pub fn file_uri(path: &Path) -> Value {
    // `C:\x` is no URI path: `URI.file` makes it `/C:/x`.
    if cfg!(windows) {
        return config::uri::Uri::file(&path.to_string_lossy()).to_json();
    }
    json!({ "$mid": 1, "scheme": "file", "authority": "", "path": path.to_string_lossy(), "query": "", "fragment": "" })
}

/// extensionNls.ts `replaceNLStrings`: every string `%key%` becomes its message. The `title` and `category` of a command
/// become `{ value, original }` where the translation differs, so that the Command Palette finds both.
fn replace_nls_placeholders(value: &mut Value, messages: &Messages, in_commands: bool) {
    match value {
        Value::String(text) => {
            if let Some(message) = nls_key(text).and_then(|key| messages.get(key)) {
                *text = message.to_owned();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| replace_nls_placeholders(item, messages, in_commands)),
        Value::Object(fields) => {
            for (name, field) in fields {
                let both = if in_commands && matches!(name.as_str(), "title" | "category") { field.as_str().and_then(nls_key).and_then(|key| messages.translated(key)) } else { None };
                match both {
                    Some((value, original)) => *field = json!({ "value": value, "original": original }),
                    None => replace_nls_placeholders(field, messages, in_commands || name == "commands"),
                }
            }
        }
        _ => {}
    }
}

fn nls_key(text: &str) -> Option<&str> {
    text.strip_prefix('%').and_then(|rest| rest.strip_suffix('%'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    #[test]
    fn replaces_string_and_object_messages() {
        let messages = Messages { defaults: map(json!({ "a": "Alpha", "b": { "message": "Beta", "comment": ["x"] } })), localized: Map::new() };
        let mut manifest = json!({ "displayName": "%a%", "contributes": { "commands": [{ "title": "%b%" }, { "title": "%missing%" }] } });
        replace_nls_placeholders(&mut manifest, &messages, false);
        assert_eq!(manifest, json!({ "displayName": "Alpha", "contributes": { "commands": [{ "title": "Beta" }, { "title": "%missing%" }] } }));
    }

    /// extensionNls.test.ts: "creates localized string for title and category of a command".
    #[test]
    fn a_translated_command_keeps_its_english_name() {
        let messages = Messages { defaults: map(json!({ "a": "Alpha", "b": "Beta", "c": "Same" })), localized: map(json!({ "a": "Α", "c": "Same" })) };
        let mut manifest = json!({ "displayName": "%a%", "contributes": {
            "commands": [{ "title": "%a%", "category": "%b%", "shortTitle": "%a%" }, { "title": "%c%" }],
            "views": [{ "title": "%a%" }]
        } });
        replace_nls_placeholders(&mut manifest, &messages, false);
        assert_eq!(
            manifest,
            json!({ "displayName": "Α", "contributes": {
                "commands": [{ "title": { "value": "Α", "original": "Alpha" }, "category": "Beta", "shortTitle": "Α" }, { "title": "Same" }],
                "views": [{ "title": "Α" }]
            } })
        );
    }

    fn map(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn rejects_conflicting_wasm_entry_points_before_activation() {
        let dir = std::env::temp_dir().join(format!("scan-wasm-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for entry in ["main", "browser"] {
            let manifest = json!({"name":"test", "rscodeWasm":{}, (entry):"entry.js"});
            std::fs::write(dir.join("package.json"), manifest.to_string()).unwrap();
            assert!(scan_extension(&dir, false).is_err());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn skips_removed_builtins() {
        let dir = std::env::temp_dir().join(format!("scan-removed-{}", std::process::id()));
        for name in ["copilot", "git", "vscode-api-tests"] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("package.json"), format!(r#"{{"name":"{name}","publisher":"vscode"}}"#)).unwrap();
        }
        let ids: Vec<String> = scan_builtin_extensions(&dir).unwrap().into_iter().map(|e| e.id).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(ids, ["vscode.git"]);
    }

    #[test]
    fn keeps_the_name_of_a_versioned_proposal() {
        let dir = std::env::temp_dir().join(format!("scan-proposals-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("package.json"), r#"{"name":"a","publisher":"p","enabledApiProposals":["chatProvider@4","activeComment"]}"#).unwrap();
        let description = scan_extension(&dir, false).unwrap().description;
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((&description["enabledApiProposals"], &description["originalEnabledApiProposals"]), (&json!(["chatProvider", "activeComment"]), &json!(["chatProvider@4", "activeComment"])));
    }
}
