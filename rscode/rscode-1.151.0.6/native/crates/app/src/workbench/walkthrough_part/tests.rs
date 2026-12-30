use std::path::Path;
use std::sync::{Arc, Mutex};

use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use super::*;
use crate::host_sync::{HostMessage, HostSync};
use crate::languages::Languages;
use crate::theme::load_theme;

fn workbench(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut VisualTestContext, std::sync::mpsc::Receiver<HostMessage>) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let instance = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("rscode-playground-{}-{instance}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    let extensions: Vec<_> = ["css", "javascript", "json", "html"].iter().map(|name| scan_extension(&app_root.join("extensions").join(name), true).unwrap()).collect();
    let (sender, receiver) = std::sync::mpsc::channel();
    let (workbench, cx) =
        cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&extensions), Arc::new(Mutex::new(settings)), HostSync::new(sender), cx));
    workbench.update_in(cx, |workbench, _, _| workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("User/keybindings.json")));
    workbench.update(cx, |workbench, _| workbench.pin_editor_font());
    run(&workbench, "workbench.action.showInteractivePlayground", cx);
    (workbench, cx, receiver)
}

fn run(workbench: &gpui::Entity<Workbench>, id: &str, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(id, Vec::new(), window, cx)));
    cx.run_until_parked();
}

#[gpui::test]
fn the_playground_opens_one_editor_per_code_block_in_its_language(cx: &mut TestAppContext) {
    let (workbench, cx, receiver) = workbench(cx);
    workbench.read_with(cx, |workbench, _| {
        let tab = workbench.editors.active_tab().unwrap();
        assert_eq!(workbench.editor_name(tab), "Editor Playground");
        let snippets: Vec<(String, String)> = workbench.snippet_models().iter().map(|model| (crate::editor::split_fragment(SNIPPET_SCHEME, &model.document().path).1.to_owned(), model.document().language_id.clone())).collect();
        let expected = [("1.css", "css"), ("2.js", "javascript"), ("3.json", "json"), ("4.js", "javascript"), ("5.js", "javascript"), ("6.html", "html"), ("7.js", "javascript"), ("8.js", "javascript"), ("9.html", "html"), ("10.js", "javascript")];
        assert_eq!(snippets, expected.map(|(fragment, language)| (fragment.to_owned(), language.to_owned())));
        assert_eq!(workbench.snippet_models()[2].document().lines[1], "\t\"name\": \"John\",");
        assert!(!workbench.snippet_models()[0].is_dirty());
    });
    // mainThreadDocumentsAndEditors.ts: each snippet is a document and a visible text editor of the host.
    let deltas: Vec<Value> = receiver.try_iter().filter(|message| message.method == "$acceptDocumentsAndEditorsDelta").map(|message| message.args[0].clone()).collect();
    let documents: Vec<&Value> = deltas.iter().flat_map(|delta| delta["addedDocuments"].as_array().into_iter().flatten()).filter(|document| document["uri"]["scheme"] == SNIPPET_SCHEME).collect();
    assert_eq!(documents.len(), 10);
    let uri = &documents[0]["uri"];
    assert_eq!((uri["authority"].as_str(), uri["fragment"].as_str()), (Some("vscode-app"), Some("1.css")));
    assert!(uri["path"].as_str().unwrap().ends_with("/out/vs/workbench/contrib/welcomeWalkthrough/browser/editor/vs_code_editor_walkthrough.md"));
    assert_eq!(uri["query"], json!({ "moduleId": MODULE_ID }).to_string());
    let editors = deltas.iter().flat_map(|delta| delta["addedEditors"].as_array().into_iter().flatten()).filter(|editor| editor["documentUri"]["scheme"] == SNIPPET_SCHEME).count();
    assert_eq!(editors, 10);
}

#[gpui::test]
fn the_page_has_the_focus_until_a_snippet_is_pressed(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    workbench.update_in(cx, |workbench, window, _| {
        let context = workbench.key_context(window);
        assert_eq!(context.get("interactivePlaygroundFocus"), Some(&json!(true)));
        assert_eq!(context["activeEditor"], "workbench.editor.walkThroughPart");
        assert_eq!(context["editorTextFocus"], false);
    });
    workbench.update_in(cx, |workbench, window, cx| {
        let path = workbench.snippet_models()[1].document().path.clone();
        workbench.focus_snippet(path, window, cx);
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, _| {
        let context = workbench.key_context(window);
        assert_eq!(context.get("interactivePlaygroundFocus"), None);
        assert_eq!(context["editorTextFocus"], true);
        assert_eq!(context["activeEditor"], "workbench.editor.walkThroughPart");
        assert_eq!(workbench.editors.active().unwrap().document().language_id, "javascript");
    });
    // Typing edits the focused snippet; the tab stays clean.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("type", vec![json!({ "text": "x" })], window, cx)));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.snippet_models()[1].document().lines[0], "xconst canvas = document.querySelector('canvas');");
        assert!(!workbench.tab_shows_dirty(0));
    });
}

#[gpui::test]
fn a_click_on_a_snippet_focuses_it_and_one_on_the_page_takes_the_focus_back(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    let blocks = parse(CONTENT);
    let css = blocks.iter().position(|block| matches!(block, Block::Code { .. })).unwrap();
    let bounds = workbench.read_with(cx, |workbench, _| workbench.playground.scroll.bounds_for_item(css + 1).unwrap());
    // Line 3 of an unfocused snippet under the mouse while the page, a 1 line model, is the active editor.
    cx.simulate_mouse_move(bounds.origin + point(px(200.), px(18. * 2.5)), None, gpui::Modifiers::none());
    cx.run_until_parked();
    // Line 2 of the CSS snippet, right of its text.
    cx.simulate_click(bounds.origin + point(px(600.), px(18. * 1.5)), gpui::Modifiers::none());
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, _| {
        assert_eq!(workbench.editors.active().unwrap().document().language_id, "css");
        assert_eq!(workbench.editors.active().unwrap().selection().head, crate::editor::Position { line: 1, column: 73 });
        assert_eq!(workbench.key_context(window)["editorTextFocus"], true);
    });
    cx.simulate_click(bounds.origin + point(px(600.), px(-6.)), gpui::Modifiers::none());
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, _| assert_eq!(workbench.key_context(window).get("interactivePlaygroundFocus"), Some(&json!(true))));
}

#[gpui::test]
fn the_arrow_and_page_commands_scroll_the_page(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    let top = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.playground_scroll_top());
    run(&workbench, "workbench.action.interactivePlayground.arrowDown", cx);
    run(&workbench, "workbench.action.interactivePlayground.arrowDown", cx);
    assert_eq!(top(&workbench, cx), 72.);
    run(&workbench, "workbench.action.interactivePlayground.arrowUp", cx);
    assert_eq!(top(&workbench, cx), 36.);
    let height = workbench.read_with(cx, |workbench, _| f32::from(workbench.playground.scroll.bounds().size.height));
    assert!(height > 0.);
    run(&workbench, "workbench.action.interactivePlayground.pageDown", cx);
    assert_eq!(top(&workbench, cx), 36. + height);
    run(&workbench, "workbench.action.interactivePlayground.pageUp", cx);
    run(&workbench, "workbench.action.interactivePlayground.pageUp", cx);
    assert_eq!(top(&workbench, cx), 0.);
}

/// walkThroughPart.ts puts the page in a DomScrollableElement: the pointer over it shows its scrollbar.
#[gpui::test]
fn the_page_shows_its_scrollbar_under_the_pointer(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    let page = crate::workbench::list_scroll::ListId::Page("walkthrough-playground");
    let center = workbench.read_with(cx, |workbench, _| workbench.playground.scroll.bounds().center());
    cx.simulate_mouse_move(center, None, gpui::Modifiers::none());
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.list_hover(page).map(|(over, _)| over)), Some(true));
}

#[gpui::test]
fn a_heading_link_scrolls_its_heading_20px_below_the_top(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_playground_link("#line-actions", window, cx));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let blocks = parse(CONTENT);
        let heading = blocks.iter().position(|block| matches!(block, Block::Heading(_, inline) if inline.text == "Line Actions")).unwrap();
        let bounds = workbench.playground.scroll.bounds_for_item(heading + 1).unwrap();
        let top = f32::from(bounds.top() - workbench.playground.scroll.bounds().top());
        assert_eq!(workbench.playground_scroll_top(), top - 20.);
    });
}

#[gpui::test]
fn a_closed_playground_comes_back_at_its_scroll_position(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    run(&workbench, "workbench.action.interactivePlayground.pageDown", cx);
    let top = workbench.read_with(cx, |workbench, _| workbench.playground_scroll_top());
    assert!(top > 0.);
    run(&workbench, "workbench.action.closeActiveEditor", cx);
    workbench.update(cx, |workbench, _| workbench.playground.scroll.set_offset(point(px(0.), px(0.))));
    run(&workbench, "workbench.action.showInteractivePlayground", cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.playground_scroll_top()), top);
}

/// walkThroughPart.ts: each snippet is its own code editor (`alwaysConsumeMouseWheel: false`), so one without the
/// focus draws its own text area and a sideways wheel over it scrolls that snippet, not the focused one.
#[gpui::test]
fn a_wheel_over_an_unfocused_snippet_scrolls_that_snippet(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    let snippet = |index: usize, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.snippet_models()[index].document().path.clone(), workbench.snippet_models()[index].model_id));
    let ((first, first_id), (second, second_id)) = (snippet(0, cx), snippet(1, cx));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.focus_snippet(first, window, cx);
        drop(workbench.execute_command("type", vec![json!({ "text": "x".repeat(400) })], window, cx));
        workbench.focus_snippet(second, window, cx);
    });
    cx.run_until_parked();
    // The unfocused snippet's text area draws the frame after the one that asked for it.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let bounds = cx.debug_bounds(Box::leak(format!("snippet-editor-{first_id}").into_boxed_str())).unwrap();
    cx.simulate_event(gpui::ScrollEvent { position: bounds.center(), delta: gpui::ScrollDelta::Pixels(point(px(-100.), px(0.))), ..Default::default() });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.active().unwrap().model_id, second_id);
        let scroll_left = |id: u32| workbench.editors.editor_by_id(id).unwrap().scroll.left;
        assert!(scroll_left(first_id) > 0., "the wheel scrolled the first snippet");
        assert_eq!(scroll_left(second_id), 0.);
    });
}

#[gpui::test]
fn a_smooth_wheel_over_an_unfocused_snippet_animates_that_snippet(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    let snippet = |index: usize, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.snippet_models()[index].document().path.clone(), workbench.snippet_models()[index].model_id));
    let ((first, first_id), (second, second_id)) = (snippet(0, cx), snippet(1, cx));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.settings.lock().unwrap().update_value("editor.smoothScrolling", Some(&json!(true)), config::service::Target::User, None, &[]).unwrap();
        workbench.focus_snippet(first, window, cx);
        drop(workbench.execute_command("type", vec![json!({ "text": "x".repeat(400) })], window, cx));
        drop(workbench.execute_command("cursorHome", vec![], window, cx));
        workbench.focus_snippet(second, window, cx);
    });
    cx.executor().advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let scroll_left = |id: u32, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.editor_by_id(id).unwrap().scroll.left);
    assert_eq!(scroll_left(first_id, cx), 0.);
    let bounds = cx.debug_bounds(Box::leak(format!("snippet-editor-{first_id}").into_boxed_str())).unwrap();
    // AppKit line deltas: a physical wheel notch, which scrolls smoothly.
    cx.simulate_event(gpui::ScrollEvent { position: bounds.center(), delta: gpui::ScrollDelta::Lines(point(-2., 0.)), ..Default::default() });
    cx.executor().advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.active().unwrap().model_id, second_id));
    assert!(scroll_left(first_id, cx) > 0., "the animation scrolled the first snippet");
    assert_eq!(scroll_left(second_id, cx), 0.);
}

#[gpui::test]
fn the_focused_snippet_cursor_blinks_and_shows_after_a_move(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    // A test window starts inactive, and an inactive window's editor draws no cursor.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let first = workbench.read_with(cx, |workbench, _| workbench.snippet_models()[0].document().path.clone());
    workbench.update_in(cx, |workbench, window, cx| workbench.focus_snippet(first.clone(), window, cx));
    cx.run_until_parked();
    let hidden = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.cursor_blink.borrow().hidden);
    assert!(!hidden(cx));
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert!(hidden(cx), "the cursor hides after 500ms");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("type", vec![json!({ "text": "x" })], window, cx)));
    cx.run_until_parked();
    assert!(!hidden(cx), "typing shows the cursor again");
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert!(hidden(cx));
    // viewCursors.ts `onFocusChanged`: the focus coming back shows the cursors, before the next 500ms tick.
    workbench.update_in(cx, |workbench, window, cx| {
        window.activate_window();
        workbench.watch_editor_focus(window, cx);
        workbench.focus_playground_page(window, cx);
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| workbench.focus_snippet(first, window, cx));
    cx.run_until_parked();
    assert!(!hidden(cx), "the focus coming back shows the cursor");
}

/// viewCursors.ts `onConfigurationChanged`: a change to an editor option shows the cursors again; another setting
/// (`files.autoSave` is no editorOptions.ts option) leaves the blinking.
#[gpui::test]
fn an_editor_option_change_shows_the_blinking_cursor(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    // A test window starts inactive, and an inactive window's editor draws no cursor.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let first = workbench.read_with(cx, |workbench, _| workbench.snippet_models()[0].document().path.clone());
    workbench.update_in(cx, |workbench, window, cx| workbench.focus_snippet(first, window, cx));
    cx.run_until_parked();
    let hidden = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.cursor_blink.borrow().hidden);
    let change = |key: &str, value: serde_json::Value, cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, cx| {
            let before = workbench.model_creation_options();
            let change = workbench.settings.lock().unwrap().update_value(key, Some(&value), config::service::Target::User, None, &[]).unwrap();
            workbench.configuration_changed(&change, before, cx);
        });
        cx.run_until_parked();
    };
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    cx.run_until_parked();
    assert!(hidden(cx));
    change("files.autoSave", json!("afterDelay"), cx);
    assert!(hidden(cx), "files.autoSave is no editor option");
    change("editor.fontSize", json!(20), cx);
    assert!(!hidden(cx), "editor.fontSize restarts the blinking shown");
}

/// viewCursors.ts `onConfigurationChanged` for the computed options: `fontInfo` on the editor zoom, `layoutInfo` on a
/// resize show the cursors again.
#[gpui::test]
fn a_zoom_or_resize_shows_the_blinking_cursor(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    // A test window starts inactive, and an inactive window's editor draws no cursor.
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    let first = workbench.read_with(cx, |workbench, _| workbench.snippet_models()[0].document().path.clone());
    workbench.update_in(cx, |workbench, window, cx| workbench.focus_snippet(first, window, cx));
    cx.run_until_parked();
    let hidden = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.cursor_blink.borrow().hidden);
    let hide = |cx: &mut VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        cx.run_until_parked();
    };
    hide(cx);
    assert!(hidden(cx));
    // The frame after a layout change draws it: the test window draws only on a refresh.
    let redraw = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    };
    run(&workbench, "editor.action.fontZoomIn", cx);
    redraw(cx);
    assert!(!hidden(cx), "the editor zoom restarts the blinking shown");
    hide(cx);
    assert!(hidden(cx));
    let size = cx.update(|window, _| window.viewport_size());
    cx.simulate_resize(gpui::size(size.width - gpui::px(100.), size.height));
    redraw(cx);
    assert!(!hidden(cx), "a resize restarts the blinking shown");
}

#[test]
fn kb_macros_become_shortcuts_or_unbound() {
    let label = |command: &str| (command == "editor.action.rename").then(|| "F2".to_owned());
    assert_eq!(expand_macros("Hit kb(editor.action.rename) or kb(no.such-command).", label), "Hit `` F2 `` or `` unbound ``.");
    assert_eq!(expand_macros("kb() and kb(x y)", label), "kb() and kb(x y)");
}

#[test]
fn spans_render_as_on_macos() {
    let line = "press <span class=\"mac-only windows-only\">any of `` ⇧↓ ``. Also</span> <span class=\"shortcut mac-only\">`⇧⌥`</span><span class=\"shortcut windows-only linux-only\">`Shift+Alt`</span> while";
    assert_eq!(expand_spans(line, "⌥"), "press any of `` ⇧↓ ``. Also `⇧⌥` while");
    let modifier = "with <span class=\"shortcut\"><span class=\"multi-cursor-modifier\"></span>+Click</span> to";
    assert_eq!(expand_spans(modifier, "⌥"), "with `` ⌥+Click `` to");
    assert_eq!(expand_spans("a <span class=\"linux-only\">b</span>c", "⌥"), "a c");
}

#[test]
fn command_links_render_as_text() {
    let blocks = parse("our [keyboard reference guide](command:workbench.action.keybindingsReference) and [docs](https://code.visualstudio.com/docs)");
    let Block::Paragraph(inline) = &blocks[0] else { panic!("a paragraph") };
    let links: Vec<_> = inline.spans.iter().filter_map(|span| span.link.as_deref()).collect();
    assert_eq!(links, ["https://code.visualstudio.com/docs"]);
}

struct HeadingPage(gpui::Entity<Workbench>, Block);

impl gpui::Render for HeadingPage {
    fn render(&mut self, window: &mut gpui::Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        let Self(workbench, block) = self;
        workbench.update(cx, |workbench, cx| workbench.page_block("heading", block, &[], &mut 0, window, cx))
    }
}

/// walkThroughPart.css: an h4 shows uppercase. The shipped page has no h4, so the test draws one.
#[gpui::test]
fn an_h4_is_uppercase(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench(cx);
    let block = parse("#### Tips **and** tricks").remove(0);
    let (_, cx) = cx.add_window_view(|_, _| HeadingPage(workbench, block));
    cx.run_until_parked();
    assert!(cx.debug_bounds("walkthrough-heading TIPS AND TRICKS").is_some());
}

/// editorWalkThrough.ts: the playground itself is a `WalkThroughInput`, no text editor input. Only its snippets are
/// documents of the host; its tab is an `UnknownInput` without an editor id (mainThreadEditorTabs.ts `_buildTabObject`).
#[gpui::test]
fn the_playground_page_is_no_text_document_for_extensions(cx: &mut TestAppContext) {
    let (_workbench, _cx, receiver) = workbench(cx);
    let messages: Vec<HostMessage> = receiver.try_iter().collect();
    let deltas: Vec<&Value> = messages.iter().filter(|message| message.method == "$acceptDocumentsAndEditorsDelta").map(|message| &message.args[0]).collect();
    let schemes: Vec<&Value> = deltas.iter().flat_map(|delta| delta["addedDocuments"].as_array().into_iter().flatten()).map(|document| &document["uri"]["scheme"]).collect();
    assert!(!schemes.is_empty() && schemes.iter().all(|scheme| *scheme == SNIPPET_SCHEME), "{schemes:?}");
    let tab = messages
        .iter()
        .flat_map(|message| match message.method {
            "$acceptEditorTabModel" => message.args[0].as_array().into_iter().flatten().flat_map(|group| group["tabs"].as_array().into_iter().flatten()).collect(),
            "$acceptTabOperation" => vec![&message.args[0]["tabDto"]],
            _ => Vec::new(),
        })
        .last()
        .expect("the host has the playground's tab");
    assert_eq!((&tab["label"], &tab["input"], tab.get("editorId")), (&json!("Editor Playground"), &json!({ "kind": 0 }), None));
    assert!(tab["id"].as_str().unwrap().starts_with("0~undefined-workbench.editors.walkThroughInput-walkThrough:"), "{}", tab["id"]);
}
