use gpui::TestAppContext;
use serde_json::json;

use super::*;
use crate::workbench::peek_view::PeekSash;
use crate::workbench::goto_symbol::tests::{answer, link, open, run};

/// referencesController.ts `openReference` with `sideBySide`: the reference opens in a group to the side, and the
/// peek stays open in the first group.
#[gpui::test]
fn a_reference_opened_to_the_side_opens_in_a_side_group_and_keeps_the_peek(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "peek-side", "foo\nbar foo\nfoo\n");
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 2, 5, 8), link(&dir, 3, 1, 4)]), cx);
    let first = workbench.read_with(cx, |workbench, _| workbench.editors.id);
    workbench.update_in(cx, |workbench, window, cx| workbench.peek_reference_selected(1, Selected::Side, window, cx));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.groups_in_grid_order().len(), 2);
        assert_ne!(workbench.editors.id, first, "the side group is active");
        assert_eq!(workbench.editors.active().unwrap().selection().head.line, 2);
    });
    workbench.update_in(cx, |workbench, window, cx| workbench.focus_group(first, window, cx));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.references_peek_visible()), "the peek stays open");
}

/// zoneWidget.ts `_initSash`: the zone grows by whole lines while dragged and stays between 5 and 35 lines; the
/// split view sash keeps the preview at least 200px wide; both are stored as `peekViewLayout` on close.
#[gpui::test]
fn the_sashes_resize_the_zone_and_the_preview_and_the_layout_is_stored(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "peek-sashes", "foo\nbar foo\nfoo\n");
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 2, 5, 8), link(&dir, 3, 1, 4)]), cx);
    workbench.update(cx, |workbench, cx| {
        let line_height = workbench.editors.viewport.line_height;
        let widget = workbench.references_peek.widget.as_mut().unwrap();
        let start = widget.layout.height_in_lines;
        widget.layout.sash_drag = Some((PeekSash::Zone, 100., start, 800.));
        workbench.drag_peek_sash(PeekKind::References, 0., 100. + 2.5 * line_height, cx);
        let widget = workbench.references_peek.widget.as_ref().unwrap();
        assert_eq!(widget.layout.height_in_lines, start + 2.);
        let zone = workbench.editors.active().unwrap().view_zone(widget.layout.zone_id).unwrap();
        assert_eq!(zone.height, (start + 2.) * line_height);
        workbench.drag_peek_sash(PeekKind::References, 0., 100. + 40. * line_height, cx);
        assert_eq!(workbench.references_peek.widget.as_ref().unwrap().layout.height_in_lines, start + 2.);
        workbench.references_peek.widget.as_mut().unwrap().layout.sash_drag = Some((PeekSash::Split, 560., 560., 800.));
        workbench.drag_peek_sash(PeekKind::References, 0., 0., cx);
        assert_eq!(workbench.references_peek.widget.as_ref().unwrap().layout.ratio, 200. / 800.);
    });
    run(&workbench, cx, "closeReferenceSearch");
    workbench.read_with(cx, |workbench, _| {
        let layout: serde_json::Value = serde_json::from_str(&workbench.profile_storage.lock().unwrap().get(LAYOUT.key).unwrap()).unwrap();
        assert_eq!(layout["ratio"], json!(0.25));
    });
}

/// referencesWidget.ts `_preview`: an embedded code editor of the revealed reference's model with the cursor at the
/// reference and the file's references decorated; `togglePeekWidgetFocus` moves the focus between it and the tree,
/// and typing in it edits the model of the peek's editor.
#[gpui::test]
fn the_preview_is_an_editor_of_the_reference_model_that_takes_the_focus(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "peek-preview", "foo\nbar foo\nfoo\n");
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 2, 5, 8), link(&dir, 3, 1, 4)]), cx);
    workbench.update(cx, |workbench, cx| workbench.reveal_peek_reference(1, cx));
    workbench.read_with(cx, |workbench, _| {
        let preview = workbench.editors.peek_editor(crate::editor::PeekOwner::References).unwrap();
        assert!(std::rc::Rc::ptr_eq(&preview.model, &workbench.editors.pane_editor().unwrap().model));
        assert_eq!(preview.selection().head, Position::new(2, 0));
        let decorated: Vec<_> = preview.text_decorations.iter().map(|decoration| (decoration.start, decoration.end)).collect();
        assert_eq!(decorated, [(Position::new(1, 4), Position::new(1, 7)), (Position::new(2, 0), Position::new(2, 3))]);
    });
    run(&workbench, cx, "togglePeekWidgetFocus");
    workbench.update_in(cx, |workbench, window, _| {
        assert!(workbench.editors.active().unwrap().peek_preview.is_some());
        let context = workbench.key_context(window);
        assert_eq!(context["inReferenceSearchEditor"], json!(true));
        assert_eq!(context["referenceSearchVisible"], json!(true));
    });
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("type", vec![json!({ "text": "x" })], window, cx));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.pane_editor().unwrap().document().lines[2], "xfoo"));
    run(&workbench, cx, "togglePeekWidgetFocus");
    workbench.update_in(cx, |workbench, window, _| {
        assert!(workbench.references_peek.tree_focus.is_focused(window));
        assert!(workbench.editors.active().unwrap().peek_preview.is_none());
    });
    run(&workbench, cx, "closeReferenceSearch");
    workbench.read_with(cx, |workbench, _| assert!(workbench.editors.peek_editor(crate::editor::PeekOwner::References).is_none()));
}

/// mainThreadDocumentsAndEditors.ts `_updateState`: the preview is a text editor of the host without a view column
/// (`_findEditorPosition`), the active one while it has the text focus, addressable by its id, and gone with the peek.
#[gpui::test]
fn the_preview_is_a_text_editor_of_the_host(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "peek-host-editor", "foo\nbar foo\nfoo\n");
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 2, 5, 8), link(&dir, 3, 1, 4)]), cx);
    let deltas = |receiver: &std::sync::mpsc::Receiver<crate::host_sync::HostMessage>| -> Vec<serde_json::Value> {
        receiver.try_iter().filter(|message| message.method == "$acceptDocumentsAndEditorsDelta").map(|message| message.args[0].clone()).collect()
    };
    let (preview, pane) = workbench.read_with(cx, |workbench, _| {
        (crate::host_sync::snapshot_id(workbench.editors.peek_editor(crate::editor::PeekOwner::References).unwrap()), crate::host_sync::snapshot_id(workbench.editors.pane_editor().unwrap()))
    });
    assert_ne!(preview, pane);
    let added = deltas(&receiver);
    let added = added.iter().find(|delta| delta.get("addedEditors").is_some()).expect("the preview is added");
    assert_eq!(added["addedEditors"][0]["id"], json!(preview));
    assert_eq!(added["addedEditors"][0]["editorPosition"], json!(null));

    run(&workbench, cx, "togglePeekWidgetFocus");
    assert!(deltas(&receiver).iter().any(|delta| delta["newActiveEditor"] == json!(preview)));
    let selection = json!([{ "selectionStartLineNumber": 1, "selectionStartColumn": 2, "positionLineNumber": 1, "positionColumn": 2 }]);
    workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", "$trySetSelections", &[json!(preview), selection], window, cx)).unwrap();
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editors.peek_editor(crate::editor::PeekOwner::References).unwrap().selection().head, Position::new(0, 1)));

    run(&workbench, cx, "closeReferenceSearch");
    let closed = deltas(&receiver);
    assert!(closed.iter().any(|delta| delta["removedEditors"] == json!([preview]) && delta["newActiveEditor"] == json!(pane)));
}

/// referencesModel.ts `FileReferences.resolve` asks `ITextModelService` for the model, which holds it while any group
/// shows it: a peek previews a file shown only in another group from its open model, edits included.
#[gpui::test]
fn the_preview_of_a_file_in_another_group_is_its_open_model(cx: &mut TestAppContext) {
    let (workbench, cx, _receiver, dir) = open(cx, "peek-other-group", "foo\n");
    run(&workbench, cx, "cursorEnd");
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("type", vec![json!({ "text": "bar" })], window, cx));
    crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
    let uri = crate::editor::uri_string("file", &dir.join("a.txt"));
    let previewed = workbench.read_with(cx, |workbench, _| match workbench.peek_document(&uri, &[]) {
        Some(crate::workbench::peek_view::PeekDocument::Open(document)) => Some(document.lines[0].clone()),
        _ => None,
    });
    assert_eq!(previewed.as_deref(), Some("foobar"));
}

/// peekView.ts `PeekViewWidget.dispose` removes its zone from the editor it lives in, whichever group shows it: a peek
/// closed from another group leaves no empty zone behind.
#[gpui::test]
fn closing_a_peek_from_another_group_removes_its_zone(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "peek-close-other-group", "foo\nbar foo\nfoo\n");
    run(&workbench, cx, "editor.action.revealDefinition");
    answer(&receiver, "$provideDefinition", json!([link(&dir, 2, 5, 8), link(&dir, 3, 1, 4)]), cx);
    let peek_editor = workbench.read_with(cx, |workbench, _| workbench.references_peek.widget.as_ref().unwrap().layout.model_id);
    workbench.update_in(cx, |workbench, window, cx| workbench.peek_reference_selected(1, Selected::Side, window, cx));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.references_peek.widget.is_some()), "the peek stays open in the first group");
    run(&workbench, cx, "closeReferenceSearch");
    let zones = workbench.read_with(cx, |workbench, _| workbench.editors.all_tabs().find(|editor| editor.model_id == peek_editor).unwrap().view_zones.len());
    assert_eq!(zones, 0);
}
