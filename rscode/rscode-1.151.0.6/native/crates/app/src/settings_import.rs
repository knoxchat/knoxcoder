//! Settings import (port feature, Artur; no upstream counterpart): settings, keybindings, snippets and the extension
//! list of a VS Code (Stable or Insiders), Cursor or VSCodium user data folder, written into the current profile. Settings and
//! extensions of what the port removed by decision (AI, sign-in, Microsoft services, telemetry, remote) are left out.

use std::path::{Path, PathBuf};

use config::configuration::Configuration;
use config::json::{self, ParseOptions, Segment};
use config::json_edit::{apply_edits, set_property};
use config::service::{formatting_options, write_user_data_file};
use serde_json::{Map, Value};

/// An editor whose user data can be imported.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub name: &'static str,
    /// `<user data>/User`.
    pub user_dir: PathBuf,
    /// The extensions folder with its `extensions.json`.
    pub extensions_dir: PathBuf,
    /// `~/<sharedDataFolderName>` of its product.json, with the shared storage.
    pub shared_dir: PathBuf,
}

/// The editors the import looks for in their user data folders under `home` (Electron's `appData`).
pub fn sources(home: &Path) -> Vec<Source> {
    #[cfg(target_os = "macos")]
    let support = home.join("Library/Application Support");
    // shortcut: ignores XDG_CONFIG_HOME, read it when a user moves ~/.config.
    #[cfg(target_os = "linux")]
    let support = home.join(".config");
    // %APPDATA% is FOLDERID_RoamingAppData, moved folder included, set at logon.
    #[cfg(target_os = "windows")]
    let support = std::env::var_os("APPDATA").map_or_else(|| home.join("AppData").join("Roaming"), PathBuf::from);
    sources_in(home, &support)
}

/// `sources` with the user data folders under `support`.
fn sources_in(home: &Path, support: &Path) -> Vec<Source> {
    let source = |name, folder: &str, extensions: &str, shared: &str| Source { name, user_dir: support.join(folder).join("User"), extensions_dir: home.join(extensions).join("extensions"), shared_dir: home.join(shared) };
    // VSCodium keeps Code - OSS's sharedDataFolderName.
    let all = [
        source("VS Code", "Code", ".vscode", ".vscode-shared"),
        source("VS Code Insiders", "Code - Insiders", ".vscode-insiders", ".vscode-insiders-shared"),
        source("Cursor", "Cursor", ".cursor", ".cursor-shared"),
        source("VSCodium", "VSCodium", ".vscode-oss", ".vscode-oss-shared"),
    ];
    all.into_iter().filter(|source| source.user_dir.is_dir() || source.extensions_dir.is_dir()).collect()
}

/// What one source holds that the port takes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Import {
    pub settings: Map<String, Value>,
    /// The `keybindings.json` entries.
    pub keybindings: Vec<Value>,
    /// `keybindings.json` as written, comments included.
    pub keybindings_text: String,
    /// Snippet files by their name in the snippets folder.
    pub snippets: Vec<(String, PathBuf)>,
    /// Gallery extension ids, lowercased.
    pub extensions: Vec<String>,
    /// The ones of `extensions` disabled there.
    pub disabled_extensions: Vec<String>,
    /// The global storage entries a profile export carries as its UI state (view locations, pinned and hidden views).
    pub ui_state: Map<String, Value>,
    /// The `history.recentlyOpenedPathsList` entries: folders, workspaces and files.
    pub recently_opened: Vec<Value>,
}

/// Setting prefixes of removed features.
const REMOVED_SETTINGS: [&str; 16] = [
    "chat.",
    "inlineChat.",
    "github.copilot",
    "copilot.",
    "mcp",
    "telemetry.",
    "remote.",
    "remoteTunnels.",
    "settingsSync.",
    "accounts.",
    "workbench.experimental.chat",
    "cursor.",
    "cursorai.",
    "aiFeatures.",
    "notebook.experimental.generate",
    "workbench.settings.showAISearchToggle",
];

/// Extension id prefixes of removed features: AI, remote, Live Share and the editors' own extensions.
const REMOVED_EXTENSIONS: [&str; 10] = [
    "github.copilot",
    "ms-vscode-remote.",
    "ms-vscode.remote-",
    "ms-vsliveshare.",
    "ms-azuretools.vscode-azure-github-copilot",
    "visualstudioexptteam.",
    "anysphere.",
    "ms-toolsai.vscode-ai",
    "ms-vscode.vscode-speech",
    "github.remotehub",
];

pub fn is_removed_setting(key: &str) -> bool {
    REMOVED_SETTINGS.iter().any(|prefix| key.starts_with(prefix))
}

pub fn is_removed_extension(id: &str) -> bool {
    REMOVED_EXTENSIONS.iter().any(|prefix| id.starts_with(prefix))
}

/// Reads `source`. Language override blocks keep only their settings the port has.
pub fn read(source: &Source) -> Import {
    let mut import = Import::default();
    if let Some(Value::Object(settings)) = parse(&source.user_dir.join("settings.json")) {
        for (key, value) in settings {
            if is_removed_setting(&key) {
                continue;
            }
            let value = match value {
                Value::Object(block) if key.starts_with('[') => Value::Object(block.into_iter().filter(|(key, _)| !is_removed_setting(key)).collect()),
                value => value,
            };
            import.settings.insert(key, value);
        }
    }
    let keybindings_text = std::fs::read_to_string(source.user_dir.join("keybindings.json")).unwrap_or_default();
    if let Some(Value::Array(keybindings)) = json::parse(&keybindings_text, &mut Vec::new(), parse_options()) {
        import.keybindings_text = keybindings_text;
        let removed = |entry: &Value| entry["command"].as_str().is_some_and(|command| command.trim_start_matches('-').starts_with("github.copilot") || command.contains(".chat.") || command.starts_with("inlineChat."));
        import.keybindings = keybindings.into_iter().filter(|entry| !removed(entry)).collect();
    }
    for entry in std::fs::read_dir(source.user_dir.join("snippets")).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_file() && path.extension().is_some_and(|extension| extension == "json" || extension == "code-snippets") {
            import.snippets.push((entry.file_name().to_string_lossy().into_owned(), path));
        }
    }
    import.snippets.sort();
    import.extensions = extension_ids(&source.extensions_dir).into_iter().filter(|id| !is_removed_extension(id)).collect();
    // The default profile's `extensionsIdentifiers/disabled` (extensionEnablementService.ts).
    let disabled = storage::read_item(&source.user_dir.join("globalStorage/state.vscdb"), "extensionsIdentifiers/disabled");
    if let Some(Ok(Value::Array(disabled))) = disabled.map(|disabled| serde_json::from_str(&disabled)) {
        let ids: Vec<String> = disabled.iter().filter_map(|identifier| identifier["id"].as_str().map(str::to_lowercase)).collect();
        import.disabled_extensions = import.extensions.iter().filter(|id| ids.contains(id)).cloned().collect();
    }
    import.ui_state = ui_state(&source.user_dir.join("globalStorage/state.vscdb"));
    import.recently_opened = recently_opened(source);
    import
}

/// The recently opened list of the source's shared storage, else of its global storage, where editors on an older
/// VS Code keep it. Only `file` entries: the port cannot open remote ones, and Open Recent hides them.
fn recently_opened(source: &Source) -> Vec<Value> {
    let databases = [source.shared_dir.join("sharedStorage/state.vscdb"), source.user_dir.join("globalStorage/state.vscdb")];
    let stored = databases.iter().find_map(|database| storage::read_item(database, crate::recently_opened::STORAGE_KEY));
    let stored: Value = stored.and_then(|stored| serde_json::from_str(&stored).ok()).unwrap_or_default();
    stored["entries"].as_array().into_iter().flatten().filter(|entry| crate::recently_opened::kind(entry).is_some() && crate::recently_opened::path(entry).is_some()).cloned().collect()
}

/// The layout part of globalStateResource.ts `getGlobalState` (the keys stored with `StorageTarget.USER`): view
/// locations, pinned and hidden views. Its other keys, such as `extensions.trustedPublishers` or a sign-in's account
/// access, would skip the trust and sign-in this import leaves to the user.
fn ui_state(database: &Path) -> Map<String, Value> {
    const LAYOUT_KEYS: [&str; 6] = ["views.customizations", "workbench.activity.pinnedViewlets2", "workbench.auxiliarybar.pinnedPanels", "workbench.panel.pinnedPanels", "workbench.panel.alignment", "workbench.statusbar.hidden"];
    let targets = storage::read_item(database, "__$__targetStorageMarker").and_then(|targets| serde_json::from_str::<Map<String, Value>>(&targets).ok());
    let mut state = Map::new();
    for (key, target) in targets.unwrap_or_default() {
        let layout = LAYOUT_KEYS.contains(&key.as_str()) || key.ends_with(".hidden");
        if target != 0 || !layout || is_removed_setting(&key) {
            continue;
        }
        if let Some(value) = storage::read_item(database, &key) {
            state.insert(key, Value::String(value));
        }
    }
    state
}

/// The ids of `extensions.json`, else of the folder names (`<publisher>.<name>-<version>`).
fn extension_ids(folder: &Path) -> Vec<String> {
    let mut ids: Vec<String> = match parse(&folder.join("extensions.json")) {
        Some(Value::Array(entries)) => entries.iter().filter_map(|entry| entry["identifier"]["id"].as_str().map(str::to_lowercase)).collect(),
        _ => std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.path().join("package.json").is_file())
            .filter_map(|entry| entry.file_name().to_string_lossy().rsplit_once('-').map(|(id, _)| id.to_lowercase()))
            .collect(),
    };
    ids.sort();
    ids.dedup();
    ids
}

/// Where `id` is installed in `folder`: its `extensions.json` entry, else the folder whose package.json names it.
pub fn extension_folder(folder: &Path, id: &str) -> Option<PathBuf> {
    if let Some(Value::Array(entries)) = parse(&folder.join("extensions.json")) {
        let entry = entries.iter().find(|entry| entry["identifier"]["id"].as_str().is_some_and(|other| other.eq_ignore_ascii_case(id)))?;
        return match entry["relativeLocation"].as_str() {
            Some(relative) => Some(folder.join(relative)),
            None => entry["location"]["path"].is_string().then(|| PathBuf::from(crate::uri::json_fs_path(&entry["location"]))),
        };
    }
    let children = std::fs::read_dir(folder).ok()?.flatten().map(|entry| entry.path());
    // shortcut: of two versions the greater folder name wins (1.9 over 1.10), compare versions if that bites.
    children.filter(|path| parse(&path.join("package.json")).is_some_and(|manifest| exthost::extension_management::gallery_extension_id(&manifest) == id)).max()
}

/// What `write` changed, for the report.
#[derive(Debug, Default, PartialEq)]
pub struct Written {
    pub settings: usize,
    pub keybindings: usize,
    pub snippets: usize,
}

/// The profile files the import writes.
pub struct Target<'a> {
    pub settings: &'a Path,
    pub keybindings: &'a Path,
    pub snippets_home: &'a Path,
}

/// Writes `import` into the profile: each setting set in its settings.json (comments and other settings kept),
/// the keybindings not there yet appended, the snippet files the profile does not have copied.
pub fn write(import: &Import, target: &Target, configuration: &Configuration) -> Result<Written, String> {
    let mut written = Written::default();
    if !import.settings.is_empty() {
        let mut text = std::fs::read_to_string(target.settings).unwrap_or_else(|_| "{}".into());
        let options = formatting_options(&text, configuration, target.settings);
        for (key, value) in &import.settings {
            let edits = set_property(&text, &[Segment::Key(key.clone())], Some(value), &options);
            text = apply_edits(&text, &edits);
            written.settings += 1;
        }
        save(target.settings, &text)?;
    }
    if !import.keybindings.is_empty() {
        let mut text = std::fs::read_to_string(target.keybindings).unwrap_or_else(|_| "[]".into());
        let mut existing = match json::parse(&text, &mut Vec::new(), parse_options()) {
            Some(Value::Array(existing)) => existing,
            _ => Vec::new(),
        };
        if existing.is_empty() {
            // A profile without keybindings takes the file as written, comments included, less the left-out entries.
            (text, existing) = without_left_out_keybindings(import, configuration, target.keybindings);
            written.keybindings += existing.len();
        }
        let options = formatting_options(&text, configuration, target.keybindings);
        for entry in import.keybindings.iter().filter(|entry| !existing.contains(entry)) {
            // jsonEdit.ts appends with index -1; the port's index is clamped to the array's length.
            let edits = set_property(&text, &[Segment::Index(usize::MAX)], Some(entry), &options);
            text = apply_edits(&text, &edits);
            written.keybindings += 1;
        }
        save(target.keybindings, &text)?;
    }
    for (name, path) in &import.snippets {
        let destination = target.snippets_home.join(name);
        if destination.exists() {
            continue;
        }
        let content = std::fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        write_user_data_file(&destination, &content).map_err(|error| format!("{}: {error}", destination.display()))?;
        written.snippets += 1;
    }
    Ok(written)
}

/// The source's `keybindings.json` text without the entries `import.keybindings` left out, and the entries it keeps.
fn without_left_out_keybindings(import: &Import, configuration: &Configuration, path: &Path) -> (String, Vec<Value>) {
    let mut text = import.keybindings_text.clone();
    let Some(Value::Array(entries)) = json::parse(&text, &mut Vec::new(), parse_options()) else { return ("[]".into(), Vec::new()) };
    let options = formatting_options(&text, configuration, path);
    for (index, entry) in entries.iter().enumerate().rev() {
        if !import.keybindings.contains(entry) {
            let edits = set_property(&text, &[Segment::Index(index)], None, &options);
            text = apply_edits(&text, &edits);
        }
    }
    let kept = entries.into_iter().filter(|entry| import.keybindings.contains(entry)).collect();
    (text, kept)
}

fn parse(path: &Path) -> Option<Value> {
    json::parse(&std::fs::read_to_string(path).ok()?, &mut Vec::new(), parse_options())
}

fn parse_options() -> ParseOptions {
    ParseOptions { allow_trailing_comma: true, allow_empty_content: true, ..ParseOptions::default() }
}

fn save(path: &Path, text: &str) -> Result<(), String> {
    write_user_data_file(path, text.as_bytes()).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests;
