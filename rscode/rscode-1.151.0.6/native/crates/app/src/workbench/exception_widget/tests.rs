use gpui::TestAppContext;
use serde_json::json;

use super::exception_label;
use crate::workbench::editor_groups::tests::workbench_with;

/// debugEditorContribution.ts `exceptionWidgetVisible` and `CloseExceptionWidgetAction`: while the widget shows in the
/// focused editor the key holds, and Escape closes the widget.
#[gpui::test]
fn escape_closes_the_exception_widget_of_the_focused_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_with("escape-exception-widget", &["a.txt"], cx);
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    let path = dir.join("a.txt").to_string_lossy().into_owned();
    let visible = |cx: &mut gpui::VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.key_context(window).get("exceptionWidgetVisible").cloned());
    assert_eq!(visible(cx), Some(json!(false)));
    workbench.update(cx, |workbench, cx| workbench.show_exception_widget(&path, 1, json!({ "description": "boom" }), cx));
    cx.run_until_parked();
    assert_eq!(visible(cx), Some(json!(true)));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.debug_view.exception.is_none()));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &dir.join("a.txt")).unwrap().view_zones.len()), 0);
    assert_eq!(visible(cx), Some(json!(false)));
    std::fs::remove_dir_all(dir).unwrap();
}

/// exceptionWidget.ts `exceptionThrownWithId` and `exceptionThrown`.
#[test]
fn exception_labels_follow_the_display_language_pack() {
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/debug/browser/exceptionWidget": {
            "exceptionThrownWithId": "Ausnahme aufgetreten: {0}",
            "exceptionThrown": "Ausnahme aufgetreten.",
        },
    }));
    assert_eq!(exception_label(&json!({ "id": "ValueError" })), "Ausnahme aufgetreten: ValueError");
    assert_eq!(exception_label(&json!({ "id": "" })), "Ausnahme aufgetreten.");
    assert_eq!(exception_label(&json!({ "description": "boom" })), "Ausnahme aufgetreten.");
}
