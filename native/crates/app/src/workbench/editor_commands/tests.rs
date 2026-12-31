use std::path::Path;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::session::ForwardedRequest;
use gpui::{EntityInputHandler, TestAppContext};
use serde_json::json;

use crate::commands::Outcome;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::goto_symbol::tests::open;

// textMateTokenizationFeature.contribution.ts `_workbench.colorizeTextMateTokens`, as vscode-colorize-perf-tests calls it.
#[gpui::test]
fn colorize_text_mate_tokens_times_a_file_and_fails_without_a_tokenizer(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let extensions = exthost::scan::scan_builtin_extensions(&app_root.join("extensions")).unwrap();
    let theme = load_theme(&extensions, "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-colorize-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ts"), "let a = 1;\nfunction f() {}\n").unwrap();
    std::fs::write(dir.join("a.txt"), "text").unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&extensions), settings, HostSync::new(sender), cx));
    let mut colorize = |file: &str| {
        let uri = json!({ "scheme": "file", "path": dir.join(file) });
        match workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("_workbench.colorizeTextMateTokens", vec![uri], window, cx)) {
            Outcome::Ready(result) => result,
            Outcome::Pending(_) => panic!("answers at once"),
        }
    };
    assert!(colorize("a.ts").unwrap()["tokenizeTime"].as_f64().unwrap() >= 0.);
    assert_eq!(colorize("a.txt").unwrap_err()["message"], "Cannot resolve tokenizer for language plaintext");
    let missing = colorize("missing.ts").unwrap_err();
    assert!(missing["message"].as_str().unwrap().starts_with("Cannot resolve text model for resource file:///"), "{missing}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The active editor's anchor and head (line, column) and its scroll top.
fn cursor_and_scroll(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> ((usize, usize), (usize, usize), f32) {
    workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        let selection = editor.selection();
        ((selection.anchor.line, selection.anchor.column), (selection.head.line, selection.head.column), editor.scroll.top)
    })
}

/// A focused editor on a 300-line file, and the viewport's page size and line height.
fn long_file<'a>(name: &str, cx: &'a mut TestAppContext) -> (std::path::PathBuf, gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext, usize, f32) {
    let (dir, workbench, cx) = crate::workbench::editor_groups::tests::workbench_with(name, &[], cx);
    let text: String = (0..300).map(|line| format!("line {line}\n")).collect();
    std::fs::write(dir.join("long.txt"), text).unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(dir.join("long.txt"), true, window, cx);
        window.focus(&workbench.editor_focus, cx);
    });
    cx.run_until_parked();
    let (page, line_height) = workbench.read_with(cx, |workbench, _| (workbench.editors.viewport.page_size(), workbench.editors.viewport.line_height));
    assert!(page > 1, "the test window shows more than a page of three lines");
    (dir, workbench, cx, page, line_height)
}

/// coreCommands.ts `ScrollLineDown`/`ScrollLineUp` (Ctrl+Down/Up, macOS Ctrl+PageDown/PageUp) scroll a line and
/// `ScrollPageDown`/`ScrollPageUp` (Alt+PageDown/PageUp, macOS Cmd+PageDown/PageUp) a page; the cursor stays.
#[gpui::test]
fn scroll_keys_scroll_a_line_or_a_page_and_leave_the_cursor(cx: &mut TestAppContext) {
    let (dir, workbench, cx, page, line_height) = long_file("scroll-keys", cx);
    let mac = crate::keybindings::OS == crate::keybindings::Os::Macintosh;
    let (line_down, line_up, page_down, page_up) = if mac { ("ctrl-pagedown", "ctrl-pageup", "cmd-pagedown", "cmd-pageup") } else { ("ctrl-down", "ctrl-up", "alt-pagedown", "alt-pageup") };
    let scroll = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext, keys: &str| {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        cursor_and_scroll(workbench, cx)
    };
    assert_eq!(cursor_and_scroll(&workbench, cx), ((0, 0), (0, 0), 0.));
    assert_eq!(scroll(&workbench, cx, page_down), ((0, 0), (0, 0), page as f32 * line_height));
    assert_eq!(scroll(&workbench, cx, line_down).2, (page + 1) as f32 * line_height);
    assert_eq!(scroll(&workbench, cx, line_up).2, page as f32 * line_height);
    assert_eq!(scroll(&workbench, cx, page_up), ((0, 0), (0, 0), 0.));
    let _ = std::fs::remove_dir_all(dir);
}

/// coreCommands.ts `CursorLineStart`/`CursorLineEnd` (macOS Ctrl+A/Ctrl+E): the model line's first and last column,
/// with no toggle to the first non-blank character; the `Select` forms extend.
#[gpui::test]
fn cursor_line_start_and_end_go_to_the_line_edges(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = crate::workbench::editor_groups::tests::workbench_with("line-edges", &[], cx);
    std::fs::write(dir.join("indented.txt"), "    word here\n").unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(dir.join("indented.txt"), true, window, cx);
        window.focus(&workbench.editor_focus, cx);
    });
    cx.run_until_parked();
    let run = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext, command: &str| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, vec![], window, cx)));
        cx.run_until_parked();
        let (anchor, head, _) = cursor_and_scroll(workbench, cx);
        (anchor, head)
    };
    assert_eq!(run(&workbench, cx, "cursorLineEnd"), ((0, 13), (0, 13)));
    assert_eq!(run(&workbench, cx, "cursorLineStartSelect"), ((0, 13), (0, 0)));
    assert_eq!(run(&workbench, cx, "cursorLineStart"), ((0, 0), (0, 0)), "column 0 again: no toggle to the word");
    assert_eq!(run(&workbench, cx, "cursorLineEndSelect"), ((0, 0), (0, 13)));
    let _ = std::fs::remove_dir_all(dir);
}

/// rscode#370, coreCommands.ts `registerOverwritableCommand`: with an extension's `type` on top, as VSCodeVim's, typed
/// text goes to the extension alone, and its `default:type` runs the editor's own typing, not the extension's again.
#[gpui::test]
fn an_extension_that_overrides_type_types_through_default_type(cx: &mut TestAppContext) {
    let (workbench, cx, host, _) = open(cx, "default-type", "");
    let request = |method: &str, args: serde_json::Value, cx: &mut gpui::VisualTestContext| {
        let request = ForwardedRequest { req: 1, proxy: "MainThreadCommands", method: method.into(), args: args.as_array().unwrap().clone() };
        let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(request, window, cx));
        cx.run_until_parked();
        outcome
    };
    let lines = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.clone());
    let forwarded = || host.try_iter().filter(|message| message.method == "$executeContributedCommand").map(|message| message.args).collect::<Vec<_>>();

    drop(request("$registerCommand", json!(["type"]), cx));
    workbench.update_in(cx, |workbench, window, cx| workbench.replace_text_in_range(None, "h", window, cx));
    cx.run_until_parked();
    assert_eq!(forwarded(), [vec![json!("type"), json!({ "text": "h" })]]);
    assert_eq!(lines(cx), [""], "the extension decides what the key does");

    drop(request("$executeCommand", json!(["default:type", [{ "text": "h" }], false]), cx));
    assert_eq!(lines(cx), ["h"]);
    assert!(forwarded().is_empty(), "the extension's `type` does not run again");
}

/// sidebarActions.ts `FocusSideBarAction` (ctrl+0): a hidden primary side bar is shown, preserving the active Search view.
#[gpui::test]
fn focus_side_bar_shows_the_hidden_side_bar(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let extensions = exthost::scan::scan_builtin_extensions(&app_root.join("extensions")).unwrap();
    let theme = load_theme(&extensions, "Dark Modern").unwrap();
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&extensions), crate::default_settings(), HostSync::new(sender), cx));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.view.search", Vec::new(), window, cx));
        window.focus(&workbench.editor_focus, cx);
    });
    workbench.update(cx, |workbench, cx| workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, true, cx));
    assert!(!workbench.read_with(cx, |workbench, _| workbench.is_part_visible(crate::workbench::layout::Part::SideBar)));
    drop(workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.focusSideBar", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.is_part_visible(crate::workbench::layout::Part::SideBar)));
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.search.input(crate::workbench::search_view::SearchField::Query).focus.is_focused(window)));
}

/// coreCommands.ts `RevealLine` (rscode#1227): scrolls the active editor to a 0-based `lineNumber` (number or string)
/// at `"top"`, `"center"`, `"bottom"`, or minimally, clamping out-of-range lines and leaving the cursor untouched.
#[gpui::test]
fn reveal_line_scrolls_to_top_center_bottom_and_clamps_without_moving_cursor(cx: &mut TestAppContext) {
    let padding = "x".repeat(240);
    let text: String = (1..=200).map(|i| format!("line {i} {padding}\n")).collect();
    let (workbench, cx, _, _) = open(cx, "reveal-line", &text);
    let reveal = |args: serde_json::Value, cx: &mut gpui::VisualTestContext| {
        let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("revealLine", vec![args], window, cx));
        assert!(matches!(outcome, Outcome::Ready(Ok(_))), "revealLine must be registered");
        cx.run_until_parked();
        cursor_and_scroll(&workbench, cx)
    };
    let (expected_top, expected_center, expected_bottom, last_line) = workbench.read_with(cx, |workbench, _| {
        let viewport = workbench.editors.viewport;
        let context = (viewport.height / viewport.line_height / 2.).min(viewport.sticky_scroll_lines as f32);
        let padding_top = context * viewport.line_height;
        let padding_bottom = (context - 1.).max(0.) * viewport.line_height;
        let box_start = viewport.line_top(100) - padding_top;
        let box_end = viewport.line_top(100) + viewport.line_height + padding_bottom;
        let top = box_start.max(0.);
        let center = ((box_start + box_end) / 2. - viewport.height / 2.).max(0.).floor();
        let bottom = (box_end + viewport.line_height - viewport.height).max(0.);
        let last_line = workbench.editors.active().unwrap().document().lines.len().saturating_sub(1);
        (top, center, bottom, last_line)
    });

    let (anchor, head, top_scroll) = reveal(json!({ "lineNumber": 100, "at": "top" }), cx);
    assert_eq!((anchor, head), ((0, 0), (0, 0)), "revealLine does not move the cursor");
    assert_eq!(top_scroll, expected_top, "at=top aligns line 100 to the top");

    let (_, _, center_scroll) = reveal(json!({ "lineNumber": "100abc", "at": "center" }), cx);
    assert_eq!(center_scroll, expected_center, "at=center centers line 100");
    assert!(center_scroll < top_scroll && center_scroll > 0., "at=center ({center_scroll}) sits above at=top ({top_scroll})");

    let (_, _, bottom_scroll) = reveal(json!({ "lineNumber": 100, "at": "bottom" }), cx);
    assert_eq!(bottom_scroll, expected_bottom, "at=bottom includes the extra bottom padding line");
    assert!(bottom_scroll < center_scroll && bottom_scroll > 0., "at=bottom ({bottom_scroll}) sits above at=center ({center_scroll})");

    let (_, _, clamped_start) = reveal(json!({ "lineNumber": -50, "at": "top" }), cx);
    assert_eq!(clamped_start, 0., "negative lineNumber clamps to line 0");

    let (_, _, simple_scroll) = reveal(json!({ "lineNumber": 100 }), cx);
    assert_eq!(simple_scroll, expected_bottom, "omitting `at` uses Simple reveal from above");

    let (_, _, last_line_scroll) = reveal(json!({ "lineNumber": last_line, "at": "bottom" }), cx);
    let (_, _, clamped_end) = reveal(json!({ "lineNumber": 9999, "at": "bottom" }), cx);
    assert_eq!(clamped_end, last_line_scroll, "out-of-range lineNumber clamps to the last line");

    let (_, _, overflow_end) = reveal(json!({ "lineNumber": "9223372036854775808", "at": "bottom" }), cx);
    assert_eq!(overflow_end, last_line_scroll, "positive overflowing string prefix clamps to the last line");

    let (_, _, bom_top) = reveal(json!({ "lineNumber": "\u{FEFF}100", "at": "top" }), cx);
    assert_eq!(bom_top, expected_top, "leading U+FEFF BOM is trimmed like JS parseInt");

    workbench.update(cx, |workbench, _| {
        workbench.editors.active_mut().unwrap().scroll.left = 120.;
    });
    let _ = reveal(json!({ "lineNumber": 50, "at": "center" }), cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().scroll.left), 120., "revealLine preserves horizontal scroll");

    let (_, _, nel_prefix) = reveal(json!({ "lineNumber": "\u{85}100", "at": "top" }), cx);
    assert_eq!(nel_prefix, 0., "U+0085 NEL is not ECMAScript whitespace so it falls back to line 0");

    let (_, _, hex_scroll) = reveal(json!({ "lineNumber": "0x10", "at": "top" }), cx);
    let (_, _, dec16_scroll) = reveal(json!({ "lineNumber": 16, "at": "top" }), cx);
    assert_eq!(hex_scroll, dec16_scroll, "0x10 parses as hexadecimal line 16");
    let (_, _, neg_hex) = reveal(json!({ "lineNumber": "-0x10", "at": "top" }), cx);
    assert_eq!(neg_hex, 0., "-0x10 parses as -16 and clamps to line 0");

    let (_, _, no_digits) = reveal(json!({ "lineNumber": "abc", "at": "top" }), cx);
    assert_eq!(no_digits, 0., "string with no leading digits reveals line 0");
    let (_, _, clamped_end) = reveal(json!({ "lineNumber": 9999, "at": "bottom" }), cx);

    let empty_outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("revealLine", Vec::new(), window, cx));
    match empty_outcome {
        Outcome::Ready(Err(err)) => assert_eq!(err.get("message").and_then(serde_json::Value::as_str), Some("revealLine requires an argument")),
        _ => panic!("argument-free revealLine must return an error object"),
    }
    for bad in [json!({}), json!({ "lineNumber": 5, "at": 3 })] {
        let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("revealLine", vec![bad], window, cx));
        assert!(matches!(outcome, Outcome::Ready(Err(_))), "invalid revealLine args must be rejected");
    }
    assert_eq!(cursor_and_scroll(&workbench, cx).2, clamped_end, "rejected calls do not scroll");
}

/// coreCommands.ts `SelectAll` (rscode#1687): selecting everything sets the selection to the whole
/// document without revealing its head, so a viewport scrolled to the middle stays there.
#[gpui::test]
fn select_all_keeps_the_viewport_where_it_was(cx: &mut TestAppContext) {
    let (dir, workbench, cx, _page, line_height) = long_file("select-all-viewport", cx);
    let middle = 100. * line_height;
    let last_line = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.len() - 1);
    workbench.update(cx, |workbench, _| workbench.editors.active_mut().unwrap().scroll.top = middle);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("editor.action.selectAll", vec![], window, cx)));
    cx.run_until_parked();
    let (anchor, head, scroll_top) = cursor_and_scroll(&workbench, cx);
    assert_eq!(anchor, (0, 0));
    assert_eq!(head.0, last_line, "the selection covers the whole document");
    assert_eq!(scroll_top, middle, "select all does not scroll to the head at the end of the file");
    let _ = std::fs::remove_dir_all(dir);
}
