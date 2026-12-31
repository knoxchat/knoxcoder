use super::*;

fn link(start: (usize, usize), end: (usize, usize)) -> Link {
    Link { handle: 1, dto: json!({}), start, end }
}

fn ranges(links: &[Link]) -> Vec<((usize, usize), (usize, usize))> {
    links.iter().map(|link| (link.start, link.end)).collect()
}

#[test]
fn union_drops_the_earlier_lists_links_touching_new_ones() {
    let old = vec![link((1, 1), (1, 5)), link((3, 1), (3, 4))];
    let new = vec![link((1, 5), (1, 9)), link((2, 1), (2, 3)), link((4, 1), (4, 2))];
    assert_eq!(ranges(&union(old, new)), [((1, 5), (1, 9)), ((2, 1), (2, 3)), ((3, 1), (3, 4)), ((4, 1), (4, 2))]);
}

#[test]
fn links_never_grow_when_typing_at_their_edges() {
    // Typing "x" at the link's start moves it right, at its end leaves it.
    assert_eq!(tracked((1, 5), (1, 5), (1, 5), (1, 6), false), (1, 6));
    assert_eq!(tracked((1, 9), (1, 9), (1, 9), (1, 10), true), (1, 9));
    // A line break before the link moves it down.
    assert_eq!(tracked((1, 9), (1, 2), (1, 2), (2, 1), false), (2, 8));
    assert_eq!(end_after((1, 2), "a\nbc"), (2, 3));
}

#[test]
fn the_hover_message_names_the_gesture() {
    assert_eq!(hover_message(&json!({ "url": "https://a.b/c d" }), "cmd + click"), json!({ "value": "[Follow link](https://a.b/c%20d) (cmd + click)", "isTrusted": true }));
    assert_eq!(hover_message(&json!({ "url": "command:foo.bar?1" }), "cmd + click"), json!({ "value": "[Execute command](command:foo.bar?1 \"Execute command foo.bar\") (cmd + click)", "isTrusted": true }));
    assert_eq!(hover_message(&json!({ "tooltip": "Open [x]" }), "option + click"), json!({ "value": "Open&nbsp;\\[x\\]&nbsp;\\(option&nbsp;\\+&nbsp;click\\)" }));
    // A url cannot close the trusted link and open a command link of its own.
    let injected = hover_message(&json!({ "url": "https://a.b/(x)[y](command:z)" }), "cmd + click");
    assert_eq!(injected["value"], json!("[Follow link](https://a.b/\\(x\\)[y]\\(command:z\\)) (cmd + click)"));
}

/// links.ts `openLinkOccurrence` opens with `fromWorkspace`: in a trusted workspace a web link opens without the
/// trusted domains prompt, which refuses in tests.
#[gpui::test]
fn an_editor_link_opens_without_the_domain_prompt_in_a_trusted_workspace(cx: &mut gpui::TestAppContext) {
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-links-open-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "see https://example.com/a now\n").unwrap();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.open_file(file.clone(), true, window, cx);
        workbench.editors.active_mut().unwrap().set_selections(vec![crate::editor::Selection::caret(crate::editor::Position::new(0, 8))]);
        workbench
    });
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.workspace_trust.is_trusted()));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.links.list.len()), 1);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("editor.action.openLink", vec![], window, cx)));
    cx.run_until_parked();
    assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/a"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_worker_finds_urls_with_utf16_columns() {
    let lines = vec!["é see https://x.y/z now".to_string()];
    assert_eq!(worker_links(&lines), json!({ "links": [{ "range": { "startLineNumber": 1, "startColumn": 7, "endLineNumber": 1, "endColumn": 20 }, "url": "https://x.y/z" }] }));
}

/// languageSelector.ts `score` is 0 for a model the host was not given: a webview panel's placeholder (Claude Code's
/// `*` link provider was asked for it and failed "Unable to retrieve document from URI 'webview-panel:...'").
#[gpui::test]
fn an_extension_link_provider_is_not_asked_for_a_webview_panel(cx: &mut gpui::TestAppContext) {
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-links-webview-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "a\n").unwrap();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.open_file(file.clone(), true, window, cx);
        workbench.language_features.register(REGISTER, vec![json!(42), json!([{ "language": "*" }])]);
        workbench
    });
    cx.run_until_parked();
    let asked = |cx: &mut gpui::VisualTestContext| workbench.update(cx, |workbench, cx| workbench.request_links(cx).map(|(_, _, calls)| calls.into_iter().map(|(handle, _)| handle).collect::<Vec<_>>()));
    assert!(asked(cx).unwrap().contains(&42), "the text file asks the extension");
    let init = json!({ "title": "Preview", "panelOptions": {}, "webviewOptions": {} });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_webview_request("$createWebviewPanel", &[json!({ "id": "ext" }), json!("h1"), json!("preview"), init, json!({ "viewColumn": 0 })], window, cx)));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().scheme.clone())).as_deref(), Some(super::super::webview_panels::WEBVIEW_PANEL_SCHEME));
    assert!(!asked(cx).unwrap_or_default().contains(&42), "the webview panel does not");
    std::fs::remove_dir_all(dir).unwrap();
}
