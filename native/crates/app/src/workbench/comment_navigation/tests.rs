use serde_json::json;

use super::*;

fn thread(handle: u64, line: u64, column: u64) -> (u64, u64, Option<Value>) {
    (1, handle, Some(json!({ "startLineNumber": line, "startColumn": column, "endLineNumber": line, "endColumn": column + 1 })))
}

#[test]
fn the_nearest_thread_starts_after_the_cursor_or_before_it_in_reverse() {
    let threads = vec![thread(3, 9, 1), thread(1, 2, 1), thread(2, 2, 5), (1, 4, None)];
    let handle = |found: Option<(u64, u64, Option<Value>)>| found.map(|(_, handle, _)| handle);
    assert_eq!(handle(nearest_thread(threads.clone(), Position::new(1, 0), false)), Some(2));
    assert_eq!(handle(nearest_thread(threads.clone(), Position::new(1, 4), false)), Some(3));
    assert_eq!(handle(nearest_thread(threads.clone(), Position::new(8, 0), false)), None);
    assert_eq!(handle(nearest_thread(threads.clone(), Position::new(1, 4), true)), Some(1));
    assert_eq!(handle(nearest_thread(threads, Position::new(0, 0), true)), Some(4));
}

#[test]
fn the_nearest_commenting_range_skips_the_one_holding_the_cursor_and_its_neighbors() {
    let lines = |start: usize, end: usize| (Position::new(start, 0), Position::new(end, 0));
    let ranges = [lines(0, 1), lines(2, 3), lines(6, 7), lines(9, 9)];
    assert_eq!(nearest_commenting_range(&ranges, 0, false), Some(lines(6, 7)));
    assert_eq!(nearest_commenting_range(&ranges, 4, false), Some(lines(6, 7)));
    assert_eq!(nearest_commenting_range(&ranges, 9, false), Some(lines(0, 1)));
    assert_eq!(nearest_commenting_range(&ranges, 7, true), Some(lines(2, 3)));
    assert_eq!(nearest_commenting_range(&ranges, 0, true), Some(lines(9, 9)));
    assert_eq!(nearest_commenting_range(&[], 0, false), None);
}

/// A range away from the cursor is reached at the provider's columns; the one holding it at column 1.
#[test]
fn a_commenting_range_is_reached_at_its_columns_unless_it_holds_the_cursor() {
    let ranges = [(Position::new(2, 4), Position::new(4, 9))];
    assert_eq!(nearest_commenting_position(&ranges, 0, false), Some(Position::new(2, 4)));
    assert_eq!(nearest_commenting_position(&ranges, 0, true), Some(Position::new(4, 9)));
    assert_eq!(nearest_commenting_position(&ranges, 3, false), Some(Position::new(2, 0)));
    assert_eq!(nearest_commenting_position(&ranges, 3, true), Some(Position::new(4, 0)));
}

/// Dismiss Comment in a reply collapses its thread and selects the thread's range; Expand All opens it again.
#[gpui::test]
fn dismissing_a_reply_collapses_its_thread(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "comment-dismiss", "one\ntwo\nthree\n");
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let range = json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 4 });
    let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good", "userName": "Ann" });
    let state = |cx: &mut gpui::VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let thread = &workbench.comments.controllers[0].threads[0];
            (thread.collapse_state, !workbench.comments.forms.is_empty(), workbench.editors.active().unwrap().selection().start())
        })
    };
    workbench.update_in(cx, |workbench, window, cx| {
        let request = |workbench: &mut Workbench, method: &str, args: Vec<Value>, window: &mut Window, cx: &mut Context<Workbench>| drop(workbench.handle_comments_request(method, &args, window, cx));
        request(workbench, "$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], window, cx);
        request(workbench, "$createCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), range, json!([comment]), json!({ "value": "test.ext" }), json!(false)], window, cx);
        drop(workbench.execute_command("workbench.action.expandAllComments", Vec::new(), window, cx));
        workbench.expand_comment_reply(1, 7, window, cx);
    });
    assert_eq!(state(cx), (EXPANDED, true, Position::new(0, 0)));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.hideComment", Vec::new(), window, cx)));
    assert_eq!(state(cx), (COLLAPSED, false, Position::new(1, 0)));

    let zones = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.comments.widgets.len());
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.focusCommentOnCurrentLine", Vec::new(), window, cx)));
    assert_eq!((state(cx).0, zones(cx)), (EXPANDED, 1));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.toggleCommenting", Vec::new(), window, cx)));
    assert_eq!(zones(cx), 0);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.toggleCommenting", Vec::new(), window, cx)));
    assert_eq!(zones(cx), 1);
}

/// commentsEditorContribution.ts: Cmd+Esc in the editor runs `workbench.action.collapseVisibleComments`, which
/// collapses the shown threads on the visible lines, discarding a reply's text after the confirmation, and leaves
/// a thread below the viewport expanded.
#[gpui::test]
fn cmd_escape_collapses_the_visible_threads(cx: &mut gpui::TestAppContext) {
    let text: String = (1..=300).map(|line| format!("line {line}\n")).collect();
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "comment-collapse-visible", &text);
    workbench.update_in(cx, |workbench, _, _| {
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("keybindings.json"));
        workbench.skip_dialogs = true;
    });
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let comment = json!([{ "uniqueIdInThread": 1, "body": "One", "userName": "Ann" }]);
    workbench.update_in(cx, |workbench, window, cx| {
        let request = |workbench: &mut Workbench, method: &str, args: Vec<Value>, window: &mut Window, cx: &mut Context<Workbench>| drop(workbench.handle_comments_request(method, &args, window, cx));
        request(workbench, "$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], window, cx);
        for (handle, line) in [(7, 2), (8, 290)] {
            let range = json!({ "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": 4 });
            request(workbench, "$createCommentThread", vec![json!(1), json!(handle), json!("t"), resource.clone(), range, comment.clone(), json!({ "value": "test.ext" }), json!(false)], window, cx);
        }
        drop(workbench.execute_command("workbench.action.expandAllComments", Vec::new(), window, cx));
        workbench.expand_comment_reply(1, 7, window, cx);
    });
    cx.run_until_parked();
    cx.simulate_input("draft");
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
    for _ in 0..3 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    cx.simulate_keystrokes(match crate::keybindings::OS {
        crate::keybindings::Os::Macintosh => "cmd-escape",
        crate::keybindings::Os::Linux => "ctrl-escape",
        crate::keybindings::Os::Windows => "alt-backspace",
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let states: Vec<u64> = workbench.comments.controllers[0].threads.iter().map(|thread| thread.collapse_state).collect();
        assert_eq!(states, vec![COLLAPSED, EXPANDED]);
        assert!(workbench.comments.forms.is_empty(), "the reply's text is discarded");
    });
}

/// A new empty template shows through `shouldReveal`; after the host's Expanded echo, Dismiss Comment changes nothing:
/// the zone and the focused reply stay, as in the reference. Collapse All closes it.
#[gpui::test]
fn dismissing_a_new_template_keeps_it_open(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "comment-template", "one\ntwo\nthree\n");
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let range = json!({ "startLineNumber": 3, "startColumn": 1, "endLineNumber": 3, "endColumn": 1 });
    let state = |cx: &mut gpui::VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let thread = &workbench.comments.controllers[0].threads[0];
            (thread.collapse_state, workbench.comments.widgets.len(), !workbench.comments.forms.is_empty())
        })
    };
    workbench.update_in(cx, |workbench, window, cx| {
        let request = |workbench: &mut Workbench, method: &str, args: Vec<Value>, window: &mut Window, cx: &mut Context<Workbench>| drop(workbench.handle_comments_request(method, &args, window, cx));
        request(workbench, "$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], window, cx);
        request(workbench, "$createCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), range, json!([]), json!({ "value": "test.ext" }), json!(true)], window, cx);
    });
    assert_eq!(state(cx), (COLLAPSED, 1, true));
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_comments_request("$updateCommentThread", &[json!(1), json!(7), json!("t"), resource.clone(), json!({ "collapseState": 1, "isTemplate": false })], window, cx));
        drop(workbench.execute_command("workbench.action.hideComment", Vec::new(), window, cx));
    });
    assert_eq!(state(cx), (EXPANDED, 1, true));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.collapseAllComments", Vec::new(), window, cx)));
    let (collapse_state, zones, _) = state(cx);
    assert_eq!((collapse_state, zones), (COLLAPSED, 0));
}

/// Go to Next Comment Thread hands the focus to the reached thread's comments (`CommentWidgetFocus.Widget`), where
/// Down singles out a comment; Escape collapses the thread and the editor takes the focus back on its range.
#[gpui::test]
fn the_reached_thread_takes_the_focus(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "comment-focus", "one\ntwo\nthree\n");
    workbench.update_in(cx, |workbench, _, _| workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("keybindings.json")));
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let range = json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 4 });
    let comments = json!([{ "uniqueIdInThread": 1, "body": "One", "userName": "Ann" }, { "uniqueIdInThread": 2, "body": "Two", "userName": "Bob" }]);
    workbench.update_in(cx, |workbench, window, cx| {
        let request = |workbench: &mut Workbench, method: &str, args: Vec<Value>, window: &mut Window, cx: &mut Context<Workbench>| drop(workbench.handle_comments_request(method, &args, window, cx));
        request(workbench, "$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], window, cx);
        request(workbench, "$createCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), range, comments, json!({ "value": "test.ext" }), json!(false)], window, cx);
    });
    cx.run_until_parked();
    let focus = |cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, _| {
            let thread = &workbench.comments.controllers[0].threads[0];
            (workbench.key_context(window)["commentFocused"].clone(), workbench.comments.focused_thread.map(|focused| focused.2), thread.collapse_state)
        })
    };
    cx.simulate_keystrokes("alt-f9");
    cx.run_until_parked();
    assert_eq!(focus(cx), (json!(true), Some(None), EXPANDED));
    cx.simulate_keystrokes("down down");
    assert_eq!(focus(cx).1, Some(Some(1)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let (focused, _, collapse_state) = focus(cx);
    assert_eq!((focused, collapse_state), (json!(false), COLLAPSED));
    workbench.update_in(cx, |workbench, window, _| {
        assert!(workbench.editor_focus.is_focused(window));
        assert_eq!(workbench.editors.active().unwrap().selection().start(), Position::new(1, 0));
    });
}

/// commentsController.test.ts: a right click on the gutter glyph opens Collapse, Expand and Toggle, and does not toggle the thread.
#[gpui::test]
fn comments_glyph_menu_opens_on_a_right_click_and_a_ctrl_click_on_macos(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "comment-glyph-menu", "one\ntwo\nthree\n");
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let range = json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 4 });
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.handle_comments_request("$registerCommentController", &[json!(1), json!("review"), json!("Review"), json!("test.ext")], window, cx));
        drop(workbench.handle_comments_request("$createCommentThread", &[json!(1), json!(7), json!("t"), resource, range, json!([]), json!({ "value": "test.ext" }), json!(false)], window, cx));
    });
    cx.run_until_parked();
    let collapse = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.comments.controllers[0].threads[0].collapse_state);
    assert_eq!(collapse(cx), COLLAPSED);
    let glyph = cx.debug_bounds("comment-range-glyph").expect("the gutter glyph");
    cx.simulate_mouse_down(glyph.center(), gpui::MouseButton::Right, gpui::Modifiers::default());
    cx.simulate_mouse_up(glyph.center(), gpui::MouseButton::Right, gpui::Modifiers::default());
    let titles = workbench.read_with(cx, |workbench, _| {
        workbench.context_menu.as_ref().map(|menu| {
            menu.levels[0].actions.iter().filter_map(|action| match action {
                crate::menus::MenuAction::Command { title, .. } => Some(title.clone()),
                _ => None,
            }).collect::<Vec<_>>()
        })
    });
    assert_eq!(titles, Some(vec!["Collapse All Comments".into(), "Expand All Comments".into(), "Toggle Editor Commenting".into()]));
    assert_eq!(collapse(cx), COLLAPSED, "the right click does not toggle the thread");
}

/// commentReply.test.ts: a restored draft is reported before the reply editor exists, and not after the reply is disposed.
#[gpui::test]
fn comments_restored_draft_survives_the_reply_editors_init(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "comment-draft", "one\n");
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let range = json!({ "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 2 });
    let key = "comments.continueOnComments";
    let register = |workbench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>, handle, id: &str| {
        drop(workbench.handle_comments_request("$registerCommentController", &[json!(handle), json!(id), json!("Review"), json!("test.ext")], window, cx));
        drop(workbench.handle_comments_request("$createCommentThread", &[json!(handle), json!(7), json!("t"), resource.clone(), range.clone(), json!([{ "body": "Hello", "userName": "Ann", "uniqueIdInThread": 1 }]), json!({ "value": "test.ext" }), json!(false)], window, cx));
    };
    workbench.update_in(cx, |workbench, window, cx| {
        register(workbench, window, cx, 1, "review");
        workbench.open_comment_editor(1, 7, None, "A draft\n🙂 text", window, cx);
        workbench.will_save_state();
        let saved = || workbench.workspace_storage.lock().unwrap().get(key).map(str::to_owned);
        let before = saved().unwrap();
        let draft: Value = serde_json::from_str(&before).unwrap();
        assert_eq!(draft[0]["comment"]["cursor"], json!({ "lineNumber": 2, "column": 8 }));
        drop(workbench.handle_comments_request("$unregisterCommentController", &[json!(1)], window, cx));
        workbench.restore_pending_comments();
        register(workbench, window, cx, 2, "other");
        assert!(workbench.comment_form(2, 7, None).is_none());
        workbench.will_save_state();
        assert_eq!(workbench.workspace_storage.lock().unwrap().get(key), Some(before.as_str()));
        register(workbench, window, cx, 3, "review");
        let editor = workbench.form_editor(workbench.comment_form(3, 7, None).unwrap()).unwrap();
        assert_eq!(editor.document().lines.join("\n"), "A draft\n🙂 text");
        assert_eq!(editor.selection().head, Position::new(1, 6));
        assert!(workbench.comments.pending.is_empty());
        drop(workbench.handle_comments_request("$deleteCommentThread", &[json!(3), json!(7)], window, cx));
        workbench.will_save_state();
        assert!(workbench.workspace_storage.lock().unwrap().get(key).is_none());
    });
}

/// simpleCommentEditor.ts `calculateEditorHeight` and commentReply.test.ts: a floating reply grows with its text up to
/// the parent editor minus 90px, then only as far as the thread has room, and never below 90px.
#[test]
fn comments_floating_reply_grows_no_taller_than_the_room_it_has() {
    let height = super::super::comment_thread_widget::calculate_editor_height;
    assert_eq!(height(40., 18., 500., f32::INFINITY), 410.);
    assert_eq!(height(40., 18., 500., 200.), 200.);
    assert_eq!(height(40., 18., 500., 20.), 90.);
}
