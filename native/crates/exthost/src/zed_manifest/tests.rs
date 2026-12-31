use super::*;

const TOML: &str = r#"
id = "toml"
name = "TOML"
description = "TOML support."
version = "1.1.0"
schema_version = 1
authors = ["Ada Example <ada@example.com>"]
repository = "https://github.com/zed-extensions/toml"

[language_servers.taplo]
name = "Taplo"
languages = ["TOML"]

[grammars.toml]
repository = "https://github.com/tree-sitter/tree-sitter-toml"
commit = "342d9be207c2dba869b9967124c679b5e6fd0ebe"
"#;

#[test]
fn manifest_becomes_a_vscode_description() {
    let manifest = parse(TOML).unwrap();
    assert_eq!(provides(&manifest), ["grammars", "language-servers"]);
    let description = description(&manifest).unwrap();
    assert_eq!(description["name"], "toml");
    assert_eq!(description["publisher"], "zed");
    assert_eq!(description["version"], "1.1.0");
    assert_eq!(description["displayName"], "TOML");
    assert_eq!(description["description"], "TOML support.");
    assert_eq!(description["engines"]["vscode"], "*");
    assert_eq!(description["categories"], json!(["Programming Languages"]));
    assert_eq!(description["repository"]["url"], "https://github.com/zed-extensions/toml");
    assert_eq!(description[MANIFEST_KEY]["grammars"]["toml"]["commit"], "342d9be207c2dba869b9967124c679b5e6fd0ebe");
    assert!(description.get("main").is_none());
}

#[test]
fn manifest_without_id_or_with_an_invalid_one_is_refused() {
    assert!(description(&parse("name = \"X\"\nversion = \"1.0.0\"").unwrap()).is_err());
    assert!(description(&parse("id = \"../x\"\nname = \"X\"\nversion = \"1.0.0\"").unwrap()).is_err());
    assert!(parse("id = ").is_err());
}

#[test]
fn categories_of_provides() {
    assert_eq!(categories(&["themes", "icon-themes", "snippets", "debug-adapters", "context-servers"]), ["Themes", "Snippets", "Debuggers"]);
    assert!(categories(&[] as &[&str]).is_empty());
}

#[test]
fn left_out_parts_are_named_and_an_extension_of_only_those_is_left_out() {
    assert_eq!(left_out_parts(&["languages", "slash-commands", "context-servers"]), ["Context Servers", "Slash Commands"]);
    assert!(left_out_parts(&["languages", "themes"]).is_empty());
    assert!(provides_only_left_out(&["context-servers", "slash-commands"]));
    assert!(!provides_only_left_out(&["context-servers", "languages"]));
    assert!(!provides_only_left_out(&[] as &[&str]));
}

fn package(name: &str) -> std::path::PathBuf {
    let folder = std::env::temp_dir().join(format!("zed-package-{name}-{}", std::process::id()));
    test_support::write_package(&folder);
    folder
}

/// An installed package's scan reads a theme, icon theme or snippet file once: its summary stays in
/// `__metadata.json` until the file's modification time changes. A package without one has its files read each time.
#[test]
fn an_installed_package_s_scan_reads_its_large_files_once() {
    let folder = package("summaries");
    let labels = |description: &Value| description["contributes"]["themes"].as_array().into_iter().flatten().map(|theme| theme["label"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let family = folder.join("themes/family.json");
    let modified = std::fs::metadata(&family).unwrap().modified().unwrap();
    let rewrite = |text: &str, modified: std::time::SystemTime| {
        std::fs::write(&family, text).unwrap();
        std::fs::File::options().write(true).open(&family).unwrap().set_modified(modified).unwrap();
    };
    rewrite("{ not json", modified);
    assert!(labels(&scan(&folder).unwrap()).is_empty(), "without __metadata.json every file is read");
    std::fs::write(folder.join(METADATA_FILE), r#"{ "installedTimestamp": 1, "size": 2 }"#).unwrap();
    let family_text = r#"{ "name": "Fam", "themes": [{ "name": "Fam Dark", "appearance": "dark", "style": {} }] }"#;
    rewrite(family_text, modified);
    let description = scan(&folder).unwrap();
    assert_eq!(labels(&description), ["Fam Dark"]);
    assert_eq!(description["__metadata"], json!({ "installedTimestamp": 1, "size": 2 }), "the summaries stay out of the description");
    let metadata: Value = serde_json::from_slice(&std::fs::read(folder.join(METADATA_FILE)).unwrap()).unwrap();
    let summaries = metadata["fileSummaries"].as_object().unwrap();
    let mut paths: Vec<&String> = summaries.keys().collect();
    paths.sort();
    assert_eq!(paths, ["icon_themes/icons.json", "snippets.json", "themes/family.json"], "a file that does not parse is read each time");
    assert_eq!(summaries["themes/family.json"]["summary"], json!([{ "appearance": "dark", "name": "Fam Dark" }]));
    rewrite("{ not json", modified);
    assert_eq!(labels(&scan(&folder).unwrap()), ["Fam Dark"], "a file of the same modification time is not read");
    rewrite(family_text.replace("Fam Dark", "Fam Night").as_str(), modified + std::time::Duration::from_secs(1));
    assert_eq!(labels(&scan(&folder).unwrap()), ["Fam Night"], "a changed file is read again");
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_package_contributes_what_its_files_hold() {
    let folder = package("contributes");
    let description = scan(&folder).unwrap();
    let contributes = &description["contributes"];
    assert_eq!(description["categories"], json!(["Debuggers", "Programming Languages", "Themes", "Snippets"]));
    assert_eq!(description["capabilities"]["untrustedWorkspaces"]["supported"], "limited");
    assert_eq!(contributes["languages"], json!([
        { "aliases": [], "extensions": [], "filenames": [], "id": "inline", "zedConfiguration": "languages/hidden/config.toml", "zedHidden": true, "zedName": "Inline" },
        { "aliases": ["Shell Script"], "extensions": [".sh", ".PKGBUILD"], "filenames": ["sh", "PKGBUILD"], "id": "shell script", "zedConfiguration": "languages/shell/config.toml", "zedName": "Shell Script" },
        { "aliases": ["TOML"], "extensions": [".Cargo.lock", ".toml", ".Pipfile", ".uv.lock"], "filenames": ["Cargo.lock", "toml", "Pipfile", "uv.lock"], "id": "toml", "zedConfiguration": "languages/toml/config.toml", "zedName": "TOML" },
    ]));
    assert_eq!(contributes["grammars"], json!([{ "language": "toml", "path": "grammars/toml.wasm", "scopeName": "source.toml", "treeSitter": { "grammar": "toml", "highlights": "languages/toml/highlights.scm", "outline": "languages/toml/outline.scm" }, "zedName": "TOML" }]));
    assert_eq!(contributes["themes"], json!([
        { "label": "Fam Dark", "path": "themes/family.json", "uiTheme": "vs-dark", "zedTheme": "Fam Dark" },
        { "label": "Fam Light", "path": "themes/family.json", "uiTheme": "vs", "zedTheme": "Fam Light" },
    ]));
    assert_eq!(contributes["iconThemes"], json!([{ "id": "Icons", "label": "Icons", "path": "icon_themes/icons.json", "zedIconTheme": "Icons" }]));
    assert_eq!(contributes["snippets"], json!([{ "path": "snippets.json", "zedGlobal": true }]));
    assert_eq!(contributes["configurationDefaults"], json!({ "[inline]": { "editor.insertSpaces": false, "editor.wordWrap": "on" }, "[shell script]": { "editor.tabSize": 2 } }));
    assert_eq!(contributes["debuggers"][0]["type"], "rdbg");
    assert_eq!(contributes["debuggers"][0]["languages"], json!(["shell script"]));
    assert_eq!(contributes["debuggers"][0]["configurationAttributes"]["launch"]["properties"]["script"]["type"], "string");
    let properties = contributes["configuration"]["properties"].as_object().unwrap();
    assert_eq!(contributes["configuration"]["title"], "TOML");
    assert_eq!(properties.keys().collect::<Vec<_>>(), ["rdbg.binary.path", "taplo.binary.arguments", "taplo.binary.env", "taplo.binary.path", "taplo.initializationOptions", "taplo.settings"]);
    assert_eq!(properties["taplo.binary.arguments"]["items"]["type"], "string");
    let messages: Vec<&str> = description[MESSAGES_KEY].as_array().unwrap().iter().map(|message| message["message"].as_str().unwrap()).collect();
    assert_eq!(messages, ["The language 'Shell Script' names the grammar 'bash', which the package does not hold as grammars/bash.wasm.", "themes/broken.json is not valid JSON"]);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_language_named_like_a_vscode_language_takes_its_id_and_keeps_its_configuration() {
    let folder = package("resolve");
    let zed = crate::scan::scan_extension(&folder, false).unwrap();
    let shell = crate::scan::ScannedExtension { id: "vscode.shellscript".into(), location: "/x".into(), description: json!({ "contributes": { "languages": [{ "id": "shellscript", "aliases": ["Shell Script", "shell"] }] } }).into() };
    let mut extensions = vec![zed];
    assert_eq!(resolve_language_ids(&mut extensions, std::slice::from_ref(&shell)), [0]);
    let resolved = extensions[0].description.clone();
    let shell_language = &resolved["contributes"]["languages"][1];
    assert_eq!(shell_language["id"], "shellscript");
    assert_eq!(shell_language[MAPPED_KEY], true);
    assert!(shell_language.get("aliases").is_none(), "the VS Code language keeps its name");
    assert_eq!(resolved["contributes"]["debuggers"][0]["languages"], json!(["shellscript"]));
    assert_eq!(resolved["contributes"]["configurationDefaults"], json!({ "[inline]": { "editor.insertSpaces": false, "editor.wordWrap": "on" } }), "the VS Code language keeps its defaults");
    assert!(resolve_language_ids(&mut extensions, std::slice::from_ref(&shell)).is_empty());
    assert!(std::sync::Arc::ptr_eq(&extensions[0].description, &resolved), "resolving again changes nothing and keeps the shared description");
    assert_eq!(resolve_language_ids(&mut extensions, &[]), [0]);
    assert_eq!(resolved["contributes"]["languages"][1]["id"], "shellscript", "a changed description is a copy of its own");
    assert_eq!(extensions[0].description["contributes"]["languages"][1]["aliases"], json!(["Shell Script"]), "without the VS Code language it is a language of its own again");
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn config_toml_becomes_a_language_configuration() {
    let config: Value = serde_json::to_value(toml::from_str::<toml::Table>(r#"
line_comments = ["// ", "/// "]
block_comment = { start = "/* ", prefix = "* ", end = " */", tab_size = 1 }
autoclose_before = ";:.,=}])>"
word_characters = ["-", "$"]
increase_indent_pattern = "\\{$"
brackets = [
    { start = "{", end = "}", close = true, newline = true },
    { start = "<", end = ">", close = false, newline = true, surround = false },
    { start = "\"", end = "\"", close = true, newline = false, not_in = ["string", "comment", "jsx_text"] },
]
"#).unwrap()).unwrap();
    assert_eq!(language_configuration(&config), json!({
        "autoCloseBefore": ";:.,=}])>",
        "autoClosingPairs": [{ "close": "}", "open": "{" }, { "close": "\"", "notIn": ["string", "comment"], "open": "\"" }],
        "brackets": [["{", "}"], ["<", ">"]],
        "comments": { "blockComment": ["/*", "*/"], "lineComment": "//" },
        "indentationRules": { "decreaseIndentPattern": "a^", "increaseIndentPattern": "\\{$" },
        "surroundingPairs": [["{", "}"], ["\"", "\""]],
        "wordPattern": "(-?\\d*\\.\\d\\w*)|([^\\`\\~\\!\\@\\#\\%\\^\\&\\*\\(\\)\\=\\+\\[\\{\\]\\}\\\\\\|\\;\\:\\'\\\"\\,\\.\\<\\>\\/\\?\\s]+)",
    }));
    let legacy: Value = serde_json::to_value(toml::from_str::<toml::Table>("block_comment = [\"<!-- \", \" -->\"]").unwrap()).unwrap();
    assert_eq!(language_configuration(&legacy)["comments"]["blockComment"], json!(["<!--", "-->"]));
}
