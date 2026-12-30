use gpui::TestAppContext;
use serde_json::json;

use crate::workbench::goto_symbol::tests::{open, run};

/// mainThreadComments.ts: a controller's threads come and change through the host requests; the view registers
/// with the first thread, and revealing one opens its file at its range.
#[gpui::test]
fn threads_follow_the_host_and_reveal_their_range(cx: &mut TestAppContext) {
    let (workbench, cx, _, dir) = open(cx, "comments", "one\ntwo\nthree\n");
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let request = |method: &str, args: Vec<serde_json::Value>, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request(method, &args, window, cx)));
    };
    request("$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], cx);
    assert!(!workbench.read_with(cx, |workbench, _| workbench.comments_view_registered()));
    let range = json!({ "startLineNumber": 3, "startColumn": 2, "endLineNumber": 3, "endColumn": 4 });
    request("$createCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), range, json!([]), json!({ "value": "test.ext" }), json!(false)], cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.comments_view_registered()));
    let comment = |id: u64, name: &str| json!({ "uniqueIdInThread": id, "body": "Looks good", "userName": name });
    request("$updateCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), json!({ "comments": [comment(1, "Ann"), comment(2, "Bob")], "state": 0, "label": "Review" })], cx);
    workbench.read_with(cx, |workbench, _| {
        let thread = &workbench.comments.controllers[0].threads[0];
        assert_eq!((thread.comments.len(), thread.state, thread.label.as_deref(), thread.can_reply.clone()), (2, Some(0), Some("Review"), json!(true)));
        // commentGlyphWidget.ts: the unresolved thread marks its last line in the overview ruler.
        let [resolved, unresolved, draft] = workbench.comment_ruler_lines(workbench.editors.active().unwrap());
        assert_eq!((resolved.0, unresolved.0, draft.0), (vec![], vec![(2, 2)], vec![]));
        assert_eq!(unresolved.1, workbench.color("editorGutter.commentRangeForeground"), "editorOverviewRuler.commentUnresolvedForeground defaults to the range color");
    });
    request("$revealCommentThread", vec![json!(1), json!(7), json!(1), json!({})], cx);
    let head = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selection().head);
    assert_eq!(head, crate::editor::Position::new(2, 1));
    request("$deleteCommentThread", vec![json!(1), json!(7)], cx);
    request("$unregisterCommentController", vec![json!(1)], cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.comments.controllers.is_empty()));
    assert!(workbench.read_with(cx, |workbench, _| workbench.comments_view_registered()), "the view stays registered");
}

/// commentsTreeViewer.ts rows in a pane (modernUI padding.css): 4px in from the pane's edges, the thread's contents
/// after the tree's 16px indent and 22px twistie, and an indent guide 16px into the row (tree.css).
#[gpui::test]
fn rows_sit_in_the_pane_s_inset_with_the_tree_s_indent_and_guides(cx: &mut TestAppContext) {
    let (workbench, cx, _, dir) = open(cx, "comments-rows", "one\ntwo\n");
    let resource = exthost::scan::file_uri(&dir.join("a.txt"));
    let request = |method: &str, args: Vec<serde_json::Value>, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_comments_request(method, &args, window, cx)));
    };
    request("$registerCommentController", vec![json!(1), json!("review"), json!("Review"), json!("test.ext")], cx);
    let range = json!({ "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 2 });
    request("$createCommentThread", vec![json!(1), json!(7), json!("t"), resource.clone(), range, json!([]), json!({ "value": "test.ext" }), json!(false)], cx);
    let comment = json!({ "uniqueIdInThread": 1, "body": "Looks good", "userName": "Ann" });
    request("$updateCommentThread", vec![json!(1), json!(7), json!("t"), resource, json!({ "comments": [comment] })], cx);
    run(&workbench, cx, "workbench.action.focusCommentsPanel");
    cx.simulate_keystrokes("down");
    cx.run_until_parked();
    let left = |selector: &'static str, cx: &mut gpui::VisualTestContext| f32::from(cx.debug_bounds(selector).unwrap().origin.x);
    let tree = left("comments-tree", cx);
    assert_eq!(left("comments-resource-row", cx) - tree, 4.);
    assert_eq!(left("comments-thread-line", cx) - tree, 42.);
    assert_eq!(left("tree-guide", cx) - tree, 20., "the selected thread's guide");
}
