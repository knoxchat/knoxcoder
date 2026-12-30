use serde_json::json;

use super::*;

/// port/fixtures/settings-import: a macOS home folder with VS Code, Cursor and VSCodium user data.
fn fixture_home() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/settings-import")
}

fn fixture_sources() -> Vec<Source> {
    sources_in(&fixture_home(), &fixture_home().join("Library/Application Support"))
}

fn source(name: &str) -> Source {
    fixture_sources().into_iter().find(|source| source.name == name).unwrap()
}

#[test]
fn finds_the_three_editors() {
    let names: Vec<&str> = fixture_sources().iter().map(|source| source.name).collect();
    assert_eq!(names, ["VS Code", "Cursor", "VSCodium"]);
}

#[test]
fn finds_insiders_alone_and_reads_it_separately_from_stable() {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let home = std::env::temp_dir().join(format!("app-settings-import-insiders-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&home).unwrap();
    let support = home.join("app-data");
    let insiders = support.join("Code - Insiders/User");
    assert!(sources_in(&home, &support).is_empty());
    std::fs::create_dir_all(&insiders).unwrap();
    std::fs::write(insiders.join("settings.json"), r#"{ "editor.fontSize": 17 }"#).unwrap();
    let available = sources_in(&home, &support);
    let stable = support.join("Code/User");
    std::fs::create_dir_all(&stable).unwrap();
    std::fs::write(stable.join("settings.json"), r#"{ "editor.fontSize": 13 }"#).unwrap();
    let both = sources_in(&home, &support);
    let font_sizes = both.iter().map(|source| read(source).settings["editor.fontSize"].clone()).collect::<Vec<_>>();
    std::fs::remove_dir_all(&home).unwrap();

    assert_eq!(available, [Source { name: "VS Code Insiders", user_dir: insiders, extensions_dir: home.join(".vscode-insiders/extensions"), shared_dir: home.join(".vscode-insiders-shared") }]);
    assert_eq!(both.iter().map(|source| source.name).collect::<Vec<_>>(), ["VS Code", "VS Code Insiders"]);
    assert_eq!(both[1], available[0]);
    assert_eq!(font_sizes, [json!(13), json!(17)]);
}

#[test]
fn reads_vs_code_without_the_removed_features() {
    let import = read(&source("VS Code"));
    let keys: Vec<&str> = import.settings.keys().map(String::as_str).collect();
    assert_eq!(keys, ["editor.fontSize", "workbench.colorTheme", "workbench.iconTheme", "[markdown]"]);
    assert_eq!(import.settings["[markdown]"], json!({ "editor.wordWrap": "on" }));
    assert_eq!(import.keybindings, [json!({ "key": "cmd+k cmd+t", "command": "workbench.action.selectTheme" })]);
    assert_eq!(import.snippets.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["rust.json"]);
    assert_eq!(import.extensions, ["rust-lang.rust-analyzer"]);
}

#[test]
fn reads_cursor_and_vscodium() {
    let cursor = read(&source("Cursor"));
    assert_eq!(cursor.settings.keys().collect::<Vec<_>>(), ["editor.tabSize", "workbench.colorTheme"]);
    assert_eq!(cursor.extensions, ["esbenp.prettier-vscode"]);
    let vscodium = read(&source("VSCodium"));
    assert_eq!(vscodium.settings["workbench.colorTheme"], "Quiet Light");
    assert_eq!(vscodium.snippets.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), ["global.code-snippets"]);
    // No extensions.json: the folder names give the ids.
    assert_eq!(vscodium.extensions, ["vscodevim.vim"]);
}

#[test]
fn writes_into_the_profile_keeping_what_it_has() {
    let root = std::env::temp_dir().join(format!("app-settings-import-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("snippets")).unwrap();
    std::fs::write(root.join("settings.json"), "{\n\t// mine\n\t\"editor.fontSize\": 12,\n\t\"files.trimTrailingWhitespace\": true\n}").unwrap();
    std::fs::write(root.join("keybindings.json"), "[\n\t{ \"key\": \"cmd+k cmd+t\", \"command\": \"workbench.action.selectTheme\" }\n]").unwrap();
    let configuration = config::service::Settings::load(config::registry::Registry::core(), root.join("User"), None).configuration;
    let target = Target { settings: &root.join("settings.json"), keybindings: &root.join("keybindings.json"), snippets_home: &root.join("snippets") };

    let written = write(&read(&source("VS Code")), &target, &configuration).unwrap();
    assert_eq!(written, Written { settings: 4, keybindings: 0, snippets: 1 });
    let written = write(&read(&source("Cursor")), &target, &configuration).unwrap();
    assert_eq!(written, Written { settings: 2, keybindings: 1, snippets: 0 });

    let settings = std::fs::read_to_string(root.join("settings.json")).unwrap();
    assert!(settings.contains("// mine"));
    let settings = json::parse(&settings, &mut Vec::new(), parse_options()).unwrap();
    assert_eq!(settings["editor.fontSize"], 15);
    assert_eq!(settings["files.trimTrailingWhitespace"], true);
    assert_eq!(settings["workbench.colorTheme"], "Monokai");
    assert_eq!(settings["editor.tabSize"], 2);
    let keybindings = json::parse(&std::fs::read_to_string(root.join("keybindings.json")).unwrap(), &mut Vec::new(), parse_options()).unwrap();
    assert_eq!(keybindings.as_array().unwrap().len(), 2);
    assert!(root.join("snippets/rust.json").is_file());
    std::fs::remove_dir_all(&root).unwrap();
}

/// A profile without keybindings gets `keybindings.json` as the user wrote it: its comments stay.
#[test]
fn an_empty_profile_takes_keybindings_json_with_its_comments() {
    let root = std::env::temp_dir().join(format!("app-settings-import-comments-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let configuration = config::service::Settings::load(config::registry::Registry::core(), root.join("User"), None).configuration;
    let target = Target { settings: &root.join("settings.json"), keybindings: &root.join("keybindings.json"), snippets_home: &root.join("snippets") };

    let written = write(&Import { snippets: Vec::new(), ..read(&source("VS Code")) }, &target, &configuration).unwrap();
    assert_eq!(written.keybindings, 1);
    let keybindings = std::fs::read_to_string(root.join("keybindings.json")).unwrap();
    // jsonEdit.ts `removeProperty` formats the lines it touches: the entry before the removed one.
    let expected = "// Place your key bindings in this file to override the defaults\n[\n\t{\n\t\t\"key\": \"cmd+k cmd+t\",\n\t\t\"command\": \"workbench.action.selectTheme\"\n\t}\n]";
    assert_eq!(keybindings.trim_end(), expected);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn finds_an_extensions_folder_by_extensions_json_else_by_its_manifest() {
    let vscode = source("VS Code").extensions_dir;
    assert_eq!(extension_folder(&vscode, "rust-lang.rust-analyzer"), Some(vscode.join("rust-lang.rust-analyzer-0.3.2000")));
    assert_eq!(extension_folder(&vscode, "vscodevim.vim"), None);
    let vscodium = source("VSCodium").extensions_dir;
    assert_eq!(extension_folder(&vscodium, "vscodevim.vim"), Some(vscodium.join("vscodevim.vim-1.29.0")));
}

/// The extensions VS Code has disabled (`extensionsIdentifiers/disabled` in its global storage) are read, and the
/// database is opened read-only.
#[test]
fn reads_the_disabled_extensions() {
    let home = std::env::temp_dir().join(format!("app-settings-import-disabled-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let source = Source { name: "VS Code", user_dir: home.join("Code/User"), extensions_dir: home.join(".vscode/extensions"), shared_dir: home.join(".vscode-shared") };
    std::fs::create_dir_all(source.user_dir.join("globalStorage")).unwrap();
    std::fs::create_dir_all(&source.extensions_dir).unwrap();
    std::fs::write(source.extensions_dir.join("extensions.json"), r#"[{ "identifier": { "id": "alpha.one" } }, { "identifier": { "id": "Beta.Two" } }]"#).unwrap();
    let database = source.user_dir.join("globalStorage/state.vscdb");
    storage::Storage::open(&database).set("extensionsIdentifiers/disabled", r#"[{ "id": "beta.two" }, { "id": "github.copilot-chat" }]"#.into());
    let modified = std::fs::metadata(&database).unwrap().modified().unwrap();

    let import = read(&source);
    assert_eq!(import.extensions, ["alpha.one", "beta.two"]);
    assert_eq!(import.disabled_extensions, ["beta.two"]);
    assert_eq!(std::fs::metadata(&database).unwrap().modified().unwrap(), modified);
    std::fs::remove_dir_all(&home).unwrap();
}

/// The recently opened list comes from the shared storage (`~/.vscode-shared`, VS Code 1.150), else from the global
/// storage, where Cursor's older VS Code keeps it; remote entries and ones of no known kind are left out.
#[test]
fn reads_the_recently_opened_from_the_shared_storage_else_the_global_one() {
    let home = std::env::temp_dir().join(format!("app-settings-import-recent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let source = Source { name: "VS Code", user_dir: home.join("Code/User"), extensions_dir: home.join(".vscode/extensions"), shared_dir: home.join(".vscode-shared") };
    std::fs::create_dir_all(source.user_dir.join("globalStorage")).unwrap();
    std::fs::create_dir_all(source.shared_dir.join("sharedStorage")).unwrap();
    let key = crate::recently_opened::STORAGE_KEY;
    storage::Storage::open(&source.user_dir.join("globalStorage/state.vscdb")).set(key, r#"{ "entries": [{ "folderUri": "file:///old" }] }"#.into());
    assert_eq!(read(&source).recently_opened, [json!({ "folderUri": "file:///old" })]);

    let shared = r#"{ "entries": [{ "folderUri": "file:///a" }, { "fileUri": "file:///a/b.rs" }, { "folderUri": "vscode-remote://ssh-remote+box/srv" }, { "other": 1 }] }"#;
    storage::Storage::open(&source.shared_dir.join("sharedStorage/state.vscdb")).set(key, shared.into());
    assert_eq!(read(&source).recently_opened, [json!({ "folderUri": "file:///a" }), json!({ "fileUri": "file:///a/b.rs" })]);
    std::fs::remove_dir_all(&home).unwrap();
}
