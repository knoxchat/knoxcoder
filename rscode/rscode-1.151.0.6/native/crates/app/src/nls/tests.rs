use serde_json::json;

use super::*;

#[test]
fn index_accepts_a_translator_comment_before_the_key() {
    assert!(INDEX.lines().any(|line| line == "vs/workbench/contrib/debug/browser/repl\tdebugFocusConsole\tFocus on Debug Console View"));
}

#[test]
fn index_maps_english_messages_to_the_pack() {
    let index = "vs/a\tinstalled\tInstalled\nvs/b\tinstalled\tInstalled\nvs/c\tquote\tSay \\\"hi\\\"\\n\n";
    let contents = json!({ "vs/b": { "installed": "Installé" }, "vs/c": { "quote": "Dis « salut »" } });
    let translations = translations_from(index, &contents);
    assert_eq!(translations["Installed"], "Installé", "vs/a has no translation, vs/b's counts");
    assert_eq!(translations["Say \"hi\"\n"], "Dis « salut »");
}

#[test]
fn a_palette_title_two_modules_translate_resolves_per_module() {
    let reference: Value = serde_json::from_str(include_str!("../command_palette/reference-commands.json")).unwrap();
    let contents = json!({
        "vs/workbench/electron-browser/actions/windowActions": { "zoomIn": "Vergrößern" },
        "vs/workbench/contrib/mediaPreview/browser/mediaPreviewActions": { "imagePreview.zoomIn": "Bild vergrößern" },
    });
    let mut titles: Vec<_> = reference["commandPalette"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["title"] == "Zoom In")
        .map(|item| (item["id"].as_str().unwrap(), keyed(&contents, item["titleKey"].as_str().expect("a titleKey"), "Zoom In").into_owned()))
        .collect();
    titles.sort();
    assert_eq!(titles, [("imagePreview.zoomIn", "Bild vergrößern".to_owned()), ("workbench.action.browser.zoomIn", "Zoom In".to_owned()), ("workbench.action.zoomIn", "Vergrößern".to_owned())]);
}

#[test]
fn menu_bar_items_and_view_titles_resolve_per_scope() {
    let contents = json!({
        "vs/workbench/browser/parts/titlebar/menubar.contribution": { "mTerminal": "&&Terminal-Menü" },
        "vs/workbench/contrib/terminal/browser/terminal.contribution": { "miToggleIntegratedTerminal": "&&Terminal-Ansicht" },
        "vs/workbench/contrib/scm/browser/scm.contribution": { "source control": "Quellcodeverwaltung", "source control view": "Quellcodeverwaltungsansicht" },
    });
    let view_menu = format!("{:?}", crate::menus::MenuId::MenubarViewMenu);
    assert_eq!(scoped(&contents, &view_menu, "&&Terminal"), "&&Terminal-Ansicht", "View > Terminal, not the Terminal menu");
    assert_eq!(scoped(&contents, "workbench.view.scm", "Source Control"), "Quellcodeverwaltung", "the container's title");
    assert_eq!(scoped(&contents, "workbench.scm", "Source Control"), "Quellcodeverwaltungsansicht", "the Changes view's merged title");
    assert_eq!(scoped(&contents, "workbench.explorer.fileView", "Source Control"), "Source Control", "a folder's name stays");
}

#[test]
fn the_build_index_holds_workbench_messages() {
    assert!(INDEX.lines().any(|line| line == "vs/workbench/contrib/localization/common/localizationsActions\tchooseLocale\tSelect Display Language"));
    assert!(INDEX.lines().any(|line| line == "vs/workbench/services/localization/electron-browser/localeService\trestart\t&&Restart"), "an object key with a comment");
    // The keys view_containers.rs names the view commands by.
    for line in ["vs/workbench/services/views/browser/viewsService\tshow view\tShow {0}", "vs/workbench/services/views/browser/viewsService\ttoggle view\tToggle {0}", "vs/workbench/services/views/browser/viewsService\tfocus view\tFocus on {0} View", "vs/platform/action/common/actionCommonCategories\tview\tView"] {
        assert!(INDEX.lines().any(|indexed| indexed == line), "{line}");
    }
}

#[test]
fn a_formatted_title_gets_its_arguments_in_the_pack_text() {
    let show = Some("vs/workbench/services/views/browser/viewsService#show view");
    let focus = Some("vs/workbench/services/views/browser/viewsService#focus view");
    let _pack = test_pack::set(json!({
        "vs/workbench/services/views/browser/viewsService": { "show view": "{0} anzeigen", "focus view": "Fokus auf Ansicht \"{0}\"" },
        "vs/platform/action/common/actionCommonCategories": { "view": "Anzeigen" },
    }));
    assert_eq!(localize_formatted(show, "Show References"), "References anzeigen");
    assert_eq!(localize_formatted(focus, "Focus on NPM Scripts View"), "Fokus auf Ansicht \"NPM Scripts\"");
    assert_eq!(localize_formatted(focus, "Reveal NPM Scripts"), "Reveal NPM Scripts", "a title that is not its message stays English");
    assert_eq!(localize_formatted(Some("vs/platform/action/common/actionCommonCategories#view"), "View"), "Anzeigen", "a message without arguments");
    assert_eq!(localize_formatted(Some("vs/workbench/services/views/browser/viewsService#toggle view"), "Toggle Panel"), "Toggle Panel", "no translation");
}

#[test]
fn arguments_are_read_from_a_formatted_message() {
    let texts = |values: &[&str]| Some(values.iter().map(|value| value.to_string()).collect::<Vec<_>>());
    assert_eq!(arguments("Show {0}", "Show References"), texts(&["References"]));
    assert_eq!(arguments("Open '{0}'", "Open 'launch.json'"), texts(&["launch.json"]));
    assert_eq!(arguments("{0} of {1}", "3 of 12"), texts(&["3", "12"]));
    assert_eq!(arguments("{1} in {0}, {1}", "a in b, a"), texts(&["b", "a"]));
    assert_eq!(arguments("{0} and {0}", "a and b"), None, "one argument, two texts");
    assert_eq!(arguments("{0}{1}", "ab"), None, "no literal between two arguments");
    assert_eq!(arguments("Show {0}", "Toggle Panel"), None);
    assert_eq!(format("{1}: {0} ({2})", &["a".to_owned(), "b".to_owned()]), "b: a ({2})");
    assert_eq!(format("a {} {x} {0", &["b".to_owned()]), "a {} {x} {0", "braces that are no argument");
}

#[test]
fn unescapes_typescript_literals() {
    assert_eq!(unescape(r"It\'s \u00e9t\u00e9\t\\"), "It's été\t\\");
}

#[test]
fn chinese_locales() {
    assert_eq!(process_zh_locale("zh-hans-cn"), "zh-cn");
    assert_eq!(process_zh_locale("zh-hant-tw"), "zh-tw");
    assert_eq!(process_zh_locale("fr-fr"), "fr-fr");
}

#[test]
fn extension_host_nls_keeps_the_requested_locale_with_and_without_a_pack() {
    let mut nls = Nls::english("fr-ca");
    for (language, available) in [("en", json!({})), ("fr", json!({ "*": "fr" }))] {
        nls.language = language.into();
        let (name, value) = extension_host_env(&nls);
        assert_eq!(name, "VSCODE_NLS_CONFIG");
        let config: Value = serde_json::from_str(&value).unwrap();
        assert_eq!(config["userLocale"], "fr-ca");
        assert_eq!(config["locale"], "fr-ca");
        assert_eq!(config["resolvedLanguage"], language);
        assert_eq!(config["availableLanguages"], available);
        assert!(config["osLocale"].is_string());
    }
}

#[test]
fn argv_locale_is_written_and_cleared() {
    let file = std::env::temp_dir().join(format!("rscode-argv-locale-{}/argv.json", std::process::id()));
    let _ = std::fs::remove_dir_all(file.parent().unwrap());
    let options = |_: &str| FormattingOptions { tab_size: 4, insert_spaces: false, eol: "\n".into() };
    write_argv_locale(&file, Some("fr"), options).unwrap();
    assert_eq!(user_locale(None, &file), "fr");
    assert_eq!(user_locale(Some("DE"), &file), "de", "--locale wins");
    write_argv_locale(&file, None, options).unwrap();
    assert!(!std::fs::read_to_string(&file).unwrap().contains("locale"));
    std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
}

/// Chromium's locale on Windows is a BCP 47 tag of the UI language (`en-US`, `pl-PL`).
#[cfg(target_os = "windows")]
#[test]
fn the_windows_ui_language_is_the_os_locale() {
    let locale = os_locale();
    assert!(locale.len() >= 2 && locale.chars().all(|char| char.is_ascii_alphanumeric() || char == '-'), "{locale}");
}

#[test]
fn localize_args_reorders_and_repeats_without_interpreting_user_text() {
    let key = "vs/example#move";
    let english = "Move {0} to {1}";
    let args = ["file {1}", "dir"];
    {
        let _pack = test_pack::set(json!({ "vs/example": { "move": "Do {1}: {0} ({0})", "empty": "" } }));
        assert_eq!(localize_args(key, english, &args), "Do dir: file {1} (file {1})");
        for missing in ["vs/example#empty", "vs/example#missing"] {
            assert_eq!(localize_args(missing, english, &args), "Move file {1} to dir");
        }
    }
    assert_eq!(localize_args(key, english, &args), "Move file {1} to dir");
}
