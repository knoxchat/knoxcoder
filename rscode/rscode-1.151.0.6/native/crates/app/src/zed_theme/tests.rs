use std::path::{Path, PathBuf};

use super::*;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/zed_theme");

fn golden(name: &str, theme: &Value) {
    let path = Path::new(FIXTURE).join(format!("{name}.golden.json"));
    let actual = serde_json::to_string_pretty(theme).unwrap() + "\n";
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &actual).unwrap();
    }
    assert_eq!(actual, std::fs::read_to_string(&path).unwrap(), "{name}: run with UPDATE_GOLDEN=1 to write the converted theme");
}

#[test]
fn a_theme_family_converts_to_vscode_themes() {
    let family = Path::new(FIXTURE).join("family.json");
    golden("family-dark", &color_theme(&family, "Fixture Dark").unwrap());
    golden("family-light", &color_theme(&family, "Fixture Light").unwrap());
    assert!(color_theme(&family, "Missing").is_err());
}

fn package(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("zed-theme-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(folder.join("themes")).unwrap();
    std::fs::create_dir_all(folder.join("icon_themes")).unwrap();
    std::fs::write(folder.join("extension.toml"), "id = \"fixture\"\nname = \"Fixture\"\nversion = \"1.0.0\"\nschema_version = 1\n").unwrap();
    std::fs::copy(Path::new(FIXTURE).join("family.json"), folder.join("themes/family.json")).unwrap();
    folder
}

#[test]
fn a_zed_theme_colors_zed_captures_as_zed_does() {
    let folder = package("colors");
    let extension = exthost::scan::scan_extension(&folder, false).unwrap();
    let entries = crate::theme::color_themes(std::slice::from_ref(&extension)).unwrap();
    assert_eq!(entries.iter().map(|entry| (entry.label.as_str(), entry.kind)).collect::<Vec<_>>(), [("Fixture Dark", crate::theme::ThemeKind::Dark), ("Fixture Light", crate::theme::ThemeKind::Light)]);
    let theme = entries[0].load().unwrap();
    let family: Value = serde_json::from_str(&std::fs::read_to_string(folder.join("themes/family.json")).unwrap()).unwrap();
    let syntax = &family["themes"][0]["style"]["syntax"];
    let captures = ["attribute", "boolean", "comment", "comment.doc", "constant", "constant.builtin", "constructor", "function", "function.call", "function.method", "keyword", "keyword.control", "number", "operator", "property", "punctuation.bracket", "punctuation.delimiter", "string", "string.escape", "string.special", "tag", "type", "type.builtin", "variable", "variable.special"];
    for capture in captures {
        let scope = treesitter::textmate_scope(capture).unwrap_or_else(|| panic!("{capture} has a scope"));
        let style = theme.tokens.style(&textmate::ScopeStack::from_names(&["source.fixture", scope]));
        let expected = resolve_syntax_key(syntax, capture).and_then(|entry| entry["color"].as_str()).unwrap_or_else(|| panic!("{capture} has a color"));
        let color = theme.tokens.color_map()[style.foreground].to_lowercase();
        assert_eq!(color.trim_end_matches("ff"), expected.trim_end_matches("ff"), "{capture} as {scope}");
    }
    let rgba = |key: &str| crate::theme::parse_hex(family["themes"][0]["style"][key].as_str().unwrap());
    assert_eq!(theme.color("editor.background"), rgba("editor.background"));
    assert_eq!(theme.color("terminal.ansiBrightBlue"), rgba("terminal.ansi.bright_blue"));
    assert_eq!(theme.color("editorCursor.foreground"), crate::theme::parse_hex("#74ade8ff"));
    assert!(theme.color("editor.selectionBackground").is_some_and(|color| (color.a - 0x3d as f32 / 255.).abs() < 0.01), "a color keeps its alpha");
    assert_eq!(theme.color("editorBracketHighlight.foreground6"), crate::theme::parse_hex("#61afefff"));
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_light_zed_theme_colors_its_bars_and_plain_text_with_its_text_colors() {
    let folder = package("light");
    let extension = exthost::scan::scan_extension(&folder, false).unwrap();
    let entries = crate::theme::color_themes(std::slice::from_ref(&extension)).unwrap();
    let family: Value = serde_json::from_str(&std::fs::read_to_string(folder.join("themes/family.json")).unwrap()).unwrap();
    for (index, entry) in entries.iter().enumerate() {
        let theme = entry.load().unwrap();
        let style = &family["themes"][index]["style"];
        let rgba = |key: &str| crate::theme::parse_hex(style[key].as_str().unwrap());
        for id in ["activityBar.foreground", "list.activeSelectionForeground", "statusBar.foreground", "tab.activeForeground", "titleBar.activeForeground"] {
            assert_eq!(theme.color(id), rgba("text"), "{} {id}", entry.label);
        }
        for id in ["activityBar.inactiveForeground", "tab.inactiveForeground", "titleBar.inactiveForeground"] {
            assert_eq!(theme.color(id), rgba("text.muted"), "{} {id}", entry.label);
        }
        for scopes in [&["source.python"][..], &["source.python", "meta.function-call.python"], &["source.fixture"]] {
            let token = theme.tokens.style(&textmate::ScopeStack::from_names(scopes));
            let color = crate::theme::parse_hex(&theme.tokens.color_map()[token.foreground]);
            assert_eq!(color, rgba("editor.foreground"), "{} {scopes:?} keeps the editor foreground, not primary's color", entry.label);
        }
    }
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn an_icon_theme_family_converts_to_a_file_icon_theme() {
    let folder = package("icons");
    let family = json!({ "name": "Icons", "themes": [
        { "name": "Icons Dark", "appearance": "dark", "directory_icons": { "collapsed": "./icons/folder.svg", "expanded": "./icons/folder-open.svg" }, "named_directory_icons": { "src": { "collapsed": "./icons/src.svg", "expanded": "./icons/src-open.svg" } }, "chevron_icons": { "collapsed": "./icons/right.svg", "expanded": "./icons/down.svg" }, "file_stems": { "Makefile": "make" }, "file_suffixes": { "rs": "rust", "d.ts": "typescript", "toml": "missing" }, "file_icons": { "default": { "path": "./icons/file.svg" }, "make": { "path": "./icons/make.svg" }, "rust": { "path": "./icons/rust.svg" }, "typescript": { "path": "./icons/ts.svg" } } },
        { "name": "Icons Light", "appearance": "light", "file_suffixes": { "rs": "rust" }, "file_icons": { "rust": { "path": "./icons/rust-light.svg" } } },
    ] });
    std::fs::write(folder.join("icon_themes/icons.json"), family.to_string()).unwrap();
    let path = folder.join("icon_themes/icons.json");
    let document = icon_theme(&path, "Icons Dark", &folder).unwrap();
    let icon = |id: &str| document["iconDefinitions"][id]["iconPath"].as_str().map(PathBuf::from);
    assert_eq!(document["file"], "default");
    assert_eq!(document["fileNames"], json!({ "Makefile": "make", "d.ts": "typescript", "rs": "rust" }), "a suffix also matches a whole name");
    assert_eq!(document["fileExtensions"], json!({ "d.ts": "typescript", "rs": "rust" }), "a suffix whose icon is missing is left out");
    assert_eq!(icon("rust"), Some(folder.join("./icons/rust.svg")));
    assert_eq!(icon(document["folderExpanded"].as_str().unwrap()), Some(folder.join("./icons/folder-open.svg")));
    assert_eq!(icon(document["folderNames"]["src"].as_str().unwrap()), Some(folder.join("./icons/src.svg")));
    assert_eq!(document["light"]["fileExtensions"], json!({ "rs": "light:rust" }));
    assert_eq!(icon("light:rust"), Some(folder.join("./icons/rust-light.svg")));
    assert!(icon_theme(&path, "Icons Light", &folder).unwrap().get("light").is_none());
    let extension = exthost::scan::scan_extension(&folder, false).unwrap();
    let theme = crate::file_icons::FileIconTheme::load(std::slice::from_ref(&extension), "Icons Dark").unwrap();
    assert!(theme.has_folder_icons());
    std::fs::remove_dir_all(folder).unwrap();
}
