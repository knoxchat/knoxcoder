//! A Zed extension's `extension.toml` (zed: crates/extension/src/extension_manifest.rs) read as a VS Code
//! extension description, so that the scan, the extension list and the install flows treat a Zed package as any other
//! extension: `zed.<id>` by the publisher `zed`, with the parsed manifest kept under `zedManifest`.

use std::path::Path;

use anyhow::{Context, bail};
use serde_json::{Value, json};

pub const FILE_NAME: &str = "extension.toml";
/// The install metadata of a Zed package, which has no package.json to hold `__metadata`.
pub const METADATA_FILE: &str = "__metadata.json";
/// The `__metadata.json` key with the scan's `FileSummaries`, which stay out of the description's `__metadata`.
const FILE_SUMMARIES_KEY: &str = "fileSummaries";
pub const PUBLISHER: &str = "zed";
/// The description key that says whether the package has code, an `extension.wasm`: read once by the scan, so no
/// command asks the disk.
pub const CODE_KEY: &str = "zedCode";
/// The description key with the parsed `extension.toml`.
pub const MANIFEST_KEY: &str = "zedManifest";
/// `capabilities.untrustedWorkspaces.description` of every Zed package.
const UNTRUSTED_WORKSPACES: &str = "Language servers and debug adapters start only in a trusted workspace.";
/// The `provides` kinds the port does not offer, AI features and context servers (port/notes.md "Extension stores"),
/// with the name an extension's page gives each.
pub const LEFT_OUT: [(&str, &str); 5] = [
    ("agent-servers", "Agent Servers"),
    ("context-servers", "Context Servers"),
    ("indexed-docs-providers", "Docs Indexing"),
    ("language-model-providers", "Language Model Providers"),
    ("slash-commands", "Slash Commands"),
];

/// The manifest's `[section]` tables and the `provides` kind each one gives (zed: `ExtensionProvides`).
const PROVIDES: [(&str, &str); 11] = [
    ("agent_servers", "agent-servers"),
    ("context_servers", "context-servers"),
    ("debug_adapters", "debug-adapters"),
    ("grammars", "grammars"),
    ("icon_themes", "icon-themes"),
    ("language_model_providers", "language-model-providers"),
    ("language_servers", "language-servers"),
    ("languages", "languages"),
    ("slash_commands", "slash-commands"),
    ("snippets", "snippets"),
    ("themes", "themes"),
];

/// Zed's extension ids: ASCII letters, digits, `-` and `_`.
pub fn is_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `extension.toml` as JSON.
pub fn parse(text: &str) -> anyhow::Result<Value> {
    let table: toml::Table = toml::from_str(text).context("extension.toml is not valid TOML")?;
    Ok(serde_json::to_value(table)?)
}

/// The `provides` kinds of a parsed manifest, in the order of `PROVIDES`.
pub fn provides(manifest: &Value) -> Vec<&'static str> {
    let present = |value: &Value| match value {
        Value::Array(items) => !items.is_empty(),
        Value::Object(entries) => !entries.is_empty(),
        Value::String(text) => !text.is_empty(),
        _ => false,
    };
    PROVIDES.iter().filter(|(section, _)| present(&manifest[section])).map(|(_, kind)| *kind).collect()
}

/// The names of the left-out parts among the `provides` kinds, in the order of `LEFT_OUT`.
pub fn left_out_parts(provides: &[impl AsRef<str>]) -> Vec<&'static str> {
    LEFT_OUT.iter().filter(|(kind, _)| provides.iter().any(|provided| provided.as_ref() == *kind)).map(|(_, name)| *name).collect()
}

/// Everything the extension provides is a kind the port leaves out; an extension that names nothing stays.
pub fn provides_only_left_out(provides: &[impl AsRef<str>]) -> bool {
    !provides.is_empty() && provides.iter().all(|kind| LEFT_OUT.iter().any(|(left_out, _)| *left_out == kind.as_ref()))
}

/// The VS Code categories of the `provides` kinds, each once.
pub fn categories(provides: &[impl AsRef<str>]) -> Vec<String> {
    let mut categories: Vec<String> = Vec::new();
    for kind in provides {
        let category = match kind.as_ref() {
            "themes" | "icon-themes" => "Themes",
            "languages" | "grammars" | "language-servers" => "Programming Languages",
            "snippets" => "Snippets",
            "debug-adapters" => "Debuggers",
            _ => continue,
        };
        if !categories.iter().any(|known| known == category) {
            categories.push(category.into());
        }
    }
    categories
}

/// The VS Code-shaped description of a parsed manifest: no `main`, so it never runs in the extension host,
/// `engines.vscode` `*`, so the validator accepts it, and limited support of an untrusted workspace, where its
/// language servers and debug adapters do not start.
pub fn description(manifest: &Value) -> anyhow::Result<Value> {
    let field = |key: &str| manifest[key].as_str().filter(|value| !value.is_empty()).with_context(|| format!("extension.toml has no '{key}'"));
    let id = field("id")?;
    if !is_id(id) {
        bail!("extension.toml has the invalid id '{id}'");
    }
    let mut description = json!({
        "capabilities": { "untrustedWorkspaces": { "description": UNTRUSTED_WORKSPACES, "supported": "limited" } },
        "categories": categories(&provides(manifest)),
        "description": manifest["description"].as_str().unwrap_or_default(),
        "displayName": field("name")?,
        "engines": { "vscode": "*" },
        "name": id,
        "publisher": PUBLISHER,
        "version": field("version")?,
    });
    if let Some(repository) = manifest["repository"].as_str() {
        description["repository"] = json!({ "type": "git", "url": repository });
    }
    description[MANIFEST_KEY] = manifest.clone();
    Ok(description)
}

/// The description of the Zed package in `folder` with what it contributes, and the install metadata of
/// `__metadata.json`. An installed package's `__metadata.json` keeps what the scan read of its large files
/// (`contributes::FileSummaries`), written again when a file changed since; a package without one, loaded for
/// development, has each file read.
pub fn scan(folder: &Path) -> anyhow::Result<Value> {
    let text = std::fs::read_to_string(folder.join(FILE_NAME))?;
    let manifest = parse(&text)?;
    let mut description = description(&manifest)?;
    description[CODE_KEY] = json!(folder.join("extension.wasm").is_file());
    let title = description["displayName"].as_str().unwrap_or_default().to_owned();
    let metadata_file = folder.join(METADATA_FILE);
    let metadata = std::fs::read(&metadata_file).ok().and_then(|metadata| serde_json::from_slice::<Value>(&metadata).ok()).filter(Value::is_object);
    let mut summaries = contributes::FileSummaries::new(metadata.as_ref().map_or(&Value::Null, |metadata| &metadata[FILE_SUMMARIES_KEY]));
    contributes::contributes(folder, &manifest, &title, &mut description, &mut summaries);
    let mut kinds = provides(&manifest);
    kinds.extend(contributes::found_kinds(&description["contributes"]));
    kinds.sort_by_key(|kind| PROVIDES.iter().position(|(_, known)| known == kind));
    kinds.dedup();
    description["categories"] = json!(categories(&kinds));
    if let Some(mut metadata) = metadata {
        if let Some(changed) = summaries.changed() {
            metadata[FILE_SUMMARIES_KEY] = changed;
            let _ = std::fs::write(&metadata_file, serde_json::to_vec_pretty(&metadata)?);
        }
        metadata.as_object_mut().expect("the metadata is an object").remove(FILE_SUMMARIES_KEY);
        description["__metadata"] = metadata;
    }
    Ok(description)
}

/// A folder with `extension.toml` and no package.json.
pub fn is_package(folder: &Path) -> bool {
    folder.join(FILE_NAME).is_file() && !folder.join("package.json").exists()
}

mod contributes;
pub use contributes::{CONFIGURATION_KEY, GLOBAL_SNIPPETS_KEY, ICON_THEME_KEY, MAPPED_KEY, MESSAGES_KEY, NAME_KEY, THEME_KEY, TREE_SITTER_KEY, language_configuration, language_id, read_language_configuration, resolve_language_ids};

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;
