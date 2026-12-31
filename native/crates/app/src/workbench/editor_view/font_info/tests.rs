use super::*;

/// fontInfo.ts `BareFontInfo._create`: 0 is the golden ratio of the font size, under 8 a multiple of it, rounded and
/// at least 8; the zoom scales the size and the line height, which `FontInfo` truncates.
#[test]
fn the_line_height_follows_the_font_size_like_upstream() {
    let golden = if cfg!(target_os = "macos") { 1.5 } else { 1.35 };
    assert_eq!(bare_font_info(EDITOR_FONT, gpui::FontWeight::NORMAL, 12., 0., 1.), EditorFont { family: EDITOR_FONT, fallbacks: None, weight: gpui::FontWeight::NORMAL, size: 12., line_height: (12. * golden as f32).round() });
    assert_eq!(bare_font_info(EDITOR_FONT, gpui::FontWeight::NORMAL, 13.5, 1.6, 1.).line_height, 22.);
    assert_eq!(bare_font_info(EDITOR_FONT, gpui::FontWeight::NORMAL, 12., 30., 1.).line_height, 30.);
    assert_eq!(bare_font_info(EDITOR_FONT, gpui::FontWeight::NORMAL, 6., 1., 1.).line_height, 8.);
    let zoomed = bare_font_info(EDITOR_FONT, gpui::FontWeight::NORMAL, 12., 18., 1.1);
    assert!((zoomed.size - 13.2).abs() < 1e-4);
    assert_eq!(zoomed.line_height, 19.);
}

/// A CSS font-family list keeps its order and drops quotes and blanks. A generic name resolves once.
#[test]
fn a_font_family_list_is_split_like_css() {
    let families: Vec<_> = installed_families(" 'JetBrains Mono', \"Fira Code\",, MonoSpace ", &["A", "B"], |name| Some(name.to_owned())).collect();
    assert_eq!(families, ["JetBrains Mono", "Fira Code", "A"]);
}

/// rscode#269: a Linux installation without Droid Sans Mono should still use a monospace font.
#[test]
fn monospace_takes_the_first_installed_family_else_menlo() {
    let liberation_only = |name: &str| (name == "Liberation Mono").then(|| name.to_owned());
    for list in ["'Droid Sans Mono', monospace", "'No Such Font'"] {
        assert_eq!(installed_families(list, LINUX_MONOSPACE_FAMILIES, liberation_only).next().as_deref(), Some("Liberation Mono"));
        assert_eq!(resolve_families(list, LINUX_MONOSPACE_FAMILIES, liberation_only, &[]), ("Liberation Mono", None));
        assert_eq!(resolve_families(list, LINUX_MONOSPACE_FAMILIES, |_| None, &[]), (EDITOR_FONT, None));
    }
}

#[test]
fn fontconfig_probe_skips_relative_search_directories() {
    use std::path::Path;
    let bin = std::env::current_dir().unwrap().join("bin");
    let path = std::env::join_paths([Path::new(""), Path::new("."), Path::new("tools"), &bin]).unwrap();
    assert_eq!(fontconfig_candidates(&path).collect::<Vec<_>>(), [bin.join("fc-match")]);
}

#[test]
fn parse_fc_match_family_reads_first_localized_name() {
    assert_eq!(parse_fc_match_family("JetBrainsMono Nerd Font\n").as_deref(), Some("JetBrainsMono Nerd Font"));
    assert_eq!(parse_fc_match_family("Noto Sans Mono,Noto Sans Mono CJK\n").as_deref(), Some("Noto Sans Mono"));
    assert_eq!(parse_fc_match_family("  \n"), None);
    assert_eq!(parse_fc_match_family(""), None);
}

/// rscode#1021: model CosmicTextSystem's exact lookup, including a miss before the canonical retry.
#[test]
fn resolve_families_keeps_explicit_fallbacks_in_order_and_deduplicates() {
    let available = ["JetBrains Mono", "Symbols Nerd Font Mono", "MesloLGS NF", "DejaVu Sans Mono"];
    // CosmicTextSystem::can_be_primary requires 'm'. An icon font can still supply fallback glyphs.
    let exact = |name: &str| (name != "Symbols Nerd Font Mono" && available.contains(&name)).then(|| name.to_owned());
    let names = available.map(str::to_owned);
    let installed = |name: &str| linux_family(name, exact, &names);
    assert_eq!(installed("JetBrains Mono").as_deref(), Some("JetBrains Mono"));
    assert!(installed("Symbols Nerd Font Mono").is_none());
    let monospace = ["MesloLGS NF", "DejaVu Sans Mono", "Liberation Mono"];
    let list = "'jetbrains mono', 'symbols nerd font mono', missing, monospace, JetBrains Mono, Symbols Nerd Font Mono";
    let (primary, fallbacks) = resolve_families(list, &monospace, installed, &names);
    assert_eq!(primary, "JetBrains Mono");
    assert_eq!(fallbacks.unwrap().fallback_list(), ["Symbols Nerd Font Mono", "MesloLGS NF"]);
    let (primary, fallbacks) = resolve_families("Symbols Nerd Font Mono, JetBrains Mono", &monospace, installed, &names);
    assert_eq!(primary, "JetBrains Mono");
    assert_eq!(fallbacks.unwrap().fallback_list(), ["Symbols Nerd Font Mono", "MesloLGS NF"]);
    assert_eq!(resolve_families("'No Such Font', monospace", &monospace, installed, &names), ("MesloLGS NF", None));
    assert_eq!(linux_family("meslolgs nf", exact, &names).as_deref(), Some("MesloLGS NF"));
}

/// terminalConfigurationService.ts getFont appends monospace even to a list of installed names.
#[test]
fn terminal_appends_the_system_alias_after_explicit_fallbacks() {
    let available = ["JetBrains Mono", "Symbols Nerd Font Mono", "MesloLGS NF"];
    let installed = |name: &str| available.contains(&name).then(|| name.to_owned());
    let (_, fallbacks) = resolve_families("JetBrains Mono, Symbols Nerd Font Mono", &["MesloLGS NF"], installed, &[]);
    assert_eq!(fallbacks.unwrap().fallback_list(), ["Symbols Nerd Font Mono", "MesloLGS NF"]);
}

/// textEditor.ts `updateEditorConfiguration`: the code editor measures and draws with the user's `editor.fontSize`,
/// `editor.fontFamily`, `editor.fontWeight` and `editor.lineHeight`, its language's block over them.
#[gpui::test]
fn the_code_editor_draws_with_the_configured_font(cx: &mut gpui::TestAppContext) {
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-editor-font-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = r#"{ "editor.fontSize": 13.5, "editor.fontFamily": "'No Such Font', monospace", "editor.fontWeight": "bold", "[plaintext]": { "editor.lineHeight": 24, "editor.fontWeight": "300" } }"#;
    std::fs::write(dir.join("User/settings.json"), settings).unwrap();
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    let settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
    let host = crate::host_sync::HostSync::new(std::sync::mpsc::channel().0);
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), settings, host, cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        workbench
    });
    cx.run_until_parked();
    // `GOLDEN_LINE_HEIGHT_RATIO` of 13.5: 20.25 on macOS, 18.225 elsewhere.
    let golden = if cfg!(target_os = "macos") { 20. } else { 18. };
    workbench.update_in(cx, |workbench, window, _| {
        let metrics = workbench.editor_metrics(workbench.editors.active().unwrap(), window);
        assert_eq!((metrics.font_size, metrics.line_height, metrics.font_weight), (13.5, 24., gpui::FontWeight(300.)));
        assert!(MONOSPACE_FAMILIES.contains(&metrics.font_family) || metrics.font_family == EDITOR_FONT, "{}", metrics.font_family);
        assert_eq!(workbench.global_editor_font(window), EditorFont { family: metrics.font_family, fallbacks: metrics.font_fallbacks, weight: gpui::FontWeight::BOLD, size: 13.5, line_height: golden });
        assert_eq!(workbench.global_editor_font_info().line_height, golden);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// rscode#1422: `editor.fontFamily`'s installed families after the first reach the editor's font as GPUI fallbacks, and
/// the element styles carry them.
#[gpui::test]
fn the_editor_font_keeps_the_fallback_families_of_the_setting(cx: &mut gpui::TestAppContext) {
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-editor-fallbacks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), "{}").unwrap();
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    let settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
    let host = crate::host_sync::HostSync::new(std::sync::mpsc::channel().0);
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), settings, host, cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        workbench
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, _| {
        // The test text system has no fonts, so the list is resolved here as if both families were installed.
        let list = "'First Test Font', 'Second Test Font'";
        let first = intern("First Test Font");
        RESOLVED.lock().unwrap().insert(list.to_owned(), first);
        RESOLVED_WITH_FALLBACKS.lock().unwrap().insert(list.to_owned(), (first, Some(FontFallbacks::from_fonts(vec!["Second Test Font".to_owned()]))));
        workbench.update_setting("editor.fontFamily", serde_json::json!(list));
        let font = workbench.global_editor_font(window);
        assert_eq!(font.family, first);
        assert_eq!(font.fallbacks.expect("the second family of the list is a fallback").fallback_list(), ["Second Test Font"]);
        let editor_font = workbench.editor_font(workbench.editors.active().unwrap(), window);
        assert_eq!(editor_font.fallbacks, font.fallbacks);
        assert_eq!(workbench.editor_metrics(workbench.editors.active().unwrap(), window).font_fallbacks, font.fallbacks);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// The element's text style takes the fallbacks (`Styled` has no setter of its own).
#[test]
fn the_fallbacks_style_an_element() {
    let fallbacks: &'static FontFallbacks = intern_fallbacks(FontFallbacks::from_fonts(vec!["Symbols Nerd Font Mono".to_owned()]));
    assert!(std::ptr::eq(fallbacks, intern_fallbacks(FontFallbacks::from_fonts(vec!["Symbols Nerd Font Mono".to_owned()]))), "an equal list is interned once");
    let mut styled = gpui::div().font_fallbacks(Some(fallbacks));
    assert_eq!(styled.text_style().font_fallbacks.as_ref(), Some(fallbacks));
    let mut plain = gpui::div().font_fallbacks(None);
    assert_eq!(plain.text_style().font_fallbacks, None);
}

/// fontInfo.ts `fontFeatureSettings` is CSS `font-feature-settings`: each quoted 4-character tag with `on`, `off`, an
/// integer or nothing (1), the last of a tag winning; `normal` or a value CSS rejects keeps the font's own features, and
/// a tag CSS accepts that is not 4 ASCII letters or digits names no feature.
#[test]
fn font_feature_settings_are_parsed_like_css() {
    let features = |settings: &str| font_feature_settings(settings).tag_value_list().to_vec();
    let tags = |list: &[(&str, u32)]| list.iter().map(|(tag, value)| (tag.parse::<gpui::FontFeatureTag>().unwrap(), *value)).collect::<Vec<_>>();
    assert_eq!(features(r#""liga" off, "calt" off"#), tags(&[("liga", 0), ("calt", 0)]));
    assert_eq!(features("'liga'/**/off"), tags(&[("liga", 0)]), "a comment is a token boundary");
    assert_eq!(features("'liga' /*,*/ off, 'calt' on"), tags(&[("liga", 0), ("calt", 1)]), "a comma in a comment splits nothing");
    assert_eq!(features("/* x */ 'li/*' 2, 'liga' /**/ 3"), tags(&[("liga", 3)]), "a quoted tag is a string, not a comment");
    assert_eq!(features(r"'\6c iga' off"), tags(&[("liga", 0)]), "a hex escape ends at one whitespace, which it consumes");
    assert_eq!(features(r"'\00006ciga' off, 'l\69ga' on"), tags(&[("liga", 1)]), "an escape takes at most 6 digits; one ends at a non-digit");
    assert_eq!(features("'\\6c\r\niga' off"), tags(&[("liga", 0)]), "CRLF after a hex escape is one terminator");
    assert_eq!(features(r"'\6c  iga' off"), [], "only one whitespace after a hex escape is consumed: the second is a 5th character");
    assert_eq!(features(r#"'l\iga' 2, '\'\"\\x' 1"#), tags(&[("liga", 2)]), "\\x is x; escaped quotes and backslashes make 4 printable characters that name no feature");
    assert_eq!(features("'li\\\nga' off"), tags(&[("liga", 0)]), "a backslash before a newline continues the string");
    assert_eq!(features(r#"'l\'ga' 1, "\"iga" 1, 'liga' 3"#), tags(&[("liga", 3)]), "an escaped quote does not close the string");
    assert_eq!(features(r"'a/*b' 2, '/*/*' 1, 'liga' 3"), tags(&[("liga", 3)]), "comment-like text in a quoted tag is literal");
    assert_eq!(features(r"'\2f*xy' 2, 'liga' 3"), tags(&[("liga", 3)]), "an escaped slash before a star in a tag is text, not a comment");
    assert_eq!(features("'liga' off"), tags(&[("liga", 0)]), "an ordinary space is CSS whitespace");
    assert_eq!(features("'liga'\t\x0c\r\n off"), tags(&[("liga", 0)]), "tab, form feed, CR and LF are CSS whitespace");
    assert_eq!(features("'liga'\u{a0}off"), [], "U+00A0 between tag and value is not CSS whitespace");
    assert_eq!(features("'liga' off\u{a0}"), [], "U+00A0 after the value is not CSS whitespace");
    assert_eq!(features("\u{a0}'liga' off"), [], "U+00A0 before a tag is not CSS whitespace");
    assert_eq!(features("'liga' off,\u{a0}'calt' on"), [], "U+00A0 after a comma is not CSS whitespace");
    assert_eq!(features("'calt' off, 'cv01'"), tags(&[("calt", 0), ("cv01", 1)]));
    assert_eq!(features(" 'ss01' 2,'zero' ON , 'ss01' Off "), tags(&[("zero", 1), ("ss01", 0)]));
    assert_eq!(features("'a,bc', 'liga' 3"), tags(&[("liga", 3)]), "a tag that names no OpenType feature is skipped");
    for rejected in ["normal", "", "liga", "'liga' maybe", "'liga' -1", "'liga' 1.5", "'ligature' on", "'liga' on,", "'liga", "'li\nga' on", "'\\6c"] {
        assert_eq!(features(rejected), [], "{rejected:?}");
    }
}

/// The parse cache of custom `editor.fontLigatures` strings stays bounded as a settings file edited live passes
/// through many; each string still resolves to its features. `PARSED` is process-wide, so the strings are this test's
/// own and the bound holds whatever other tests put there.
#[test]
fn custom_font_feature_settings_are_cached_within_a_bound() {
    for value in 0..PARSED_CAPACITY as u32 * 2 + 1 {
        let settings = format!("'ss01' {value}, /* parse cache bound */ 'zero'");
        let expected = [("ss01".parse::<gpui::FontFeatureTag>().unwrap(), value), ("zero".parse().unwrap(), 1)];
        assert_eq!(font_feature_settings(&settings).tag_value_list(), expected, "{settings:?}");
        let cached = PARSED.lock().unwrap().len();
        assert!(cached <= PARSED_CAPACITY, "{cached} cached after {settings:?}");
    }
}

/// rscode#421: editorOptions.ts `EditorFontLigatures`: the editor shapes its text with `editor.fontLigatures`, `liga`
/// and `calt` off by default and for `false`, on for `true`, a string as the CSS property, a `[lang]` block over it.
#[gpui::test]
fn editor_font_ligatures_resolves_like_upstream(cx: &mut gpui::TestAppContext) {
    use crate::workbench::editor_options::FONT_LIGATURES;
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-font-ligatures-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("a.txt"), "a != b => c\n").unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    let settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
    let host = crate::host_sync::HostSync::new(std::sync::mpsc::channel().0);
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), settings, host, cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        workbench
    });
    cx.run_until_parked();
    let tags = |list: &[(&str, u32)]| list.iter().map(|(tag, value)| (tag.parse::<gpui::FontFeatureTag>().unwrap(), *value)).collect::<Vec<_>>();
    let off = tags(&[("liga", 0), ("calt", 0)]);
    let on = tags(&[("liga", 1), ("calt", 1)]);
    let cases = [
        (None, off.clone()),
        (Some(serde_json::json!(false)), off.clone()),
        (Some(serde_json::json!("")), off.clone()),
        (Some(serde_json::json!(true)), on.clone()),
        (Some(serde_json::json!("true")), on),
        (Some(serde_json::json!("'calt' off, 'cv01'")), tags(&[("calt", 0), ("cv01", 1)])),
    ];
    for (setting, expected) in cases {
        workbench.update(cx, |workbench, _| {
            // Unset: the schema's default, `false`.
            if let Some(value) = &setting {
                workbench.update_setting("editor.fontLigatures", value.clone());
            }
            let editor = workbench.editors.active().unwrap();
            assert_eq!(workbench.editor_option(editor, &FONT_LIGATURES).tag_value_list(), expected, "{setting:?}");
        });
    }
    workbench.update(cx, |workbench, _| {
        workbench.update_setting("[plaintext]", serde_json::json!({ "editor.fontLigatures": "'ss02'" }));
        let editor = workbench.editors.active().unwrap();
        assert_eq!(workbench.editor_option(editor, &FONT_LIGATURES).tag_value_list(), tags(&[("ss02", 1)]), "the language's block wins");
        assert_eq!(workbench.global_editor_option(&FONT_LIGATURES).tag_value_list(), tags(&[("calt", 0), ("cv01", 1)]), "outside a code editor");
    });
    std::fs::remove_dir_all(dir).unwrap();
}
