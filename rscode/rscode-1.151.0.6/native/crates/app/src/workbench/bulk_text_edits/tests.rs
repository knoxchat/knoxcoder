use std::path::Path;

use gpui::VisualTestContext;
use serde_json::{Value, json};

use crate::workbench::Workbench;

fn uri(path: &Path) -> Value {
    json!({ "scheme": "file", "path": path.to_string_lossy() })
}

fn type_text(workbench: &gpui::Entity<Workbench>, text: &str, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("type", vec![json!({ "text": text })], window, cx)));
    cx.run_until_parked();
}

/// The (path, text, dirty) of the active group's editors.
fn tabs(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<(String, String, bool)> {
    workbench.read_with(cx, |workbench, _| {
        let tab = |editor: &crate::editor::OpenEditor| (editor.document().path.file_name().unwrap().to_string_lossy().into_owned(), editor.document().lines.join("\n"), editor.is_dirty());
        workbench.editors.editors.iter().map(tab).collect()
    })
}

/// workingCopyFileService.ts `delete`: the dirty models of a deleted folder's files are soft-reverted, their text kept.
#[gpui::test]
fn a_delete_soft_reverts_the_dirty_models_inside(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "bulk-delete-soft-revert", "alpha");
    type_text(&workbench, "1", cx);
    assert_eq!(tabs(&workbench, cx), [("a.txt".into(), "1alpha".into(), true)]);
    workbench.update(cx, |workbench, cx| workbench.models_after_file_operation(1, &json!([{ "target": uri(&dir) }]), cx));
    assert_eq!(tabs(&workbench, cx), [("a.txt".into(), "1alpha".into(), false)]);
}

/// workingCopyFileService.ts `doMoveOrCopy`: a copy soft-reverts the target's dirty model, which then shows the copied file.
#[gpui::test]
fn a_copy_onto_a_dirty_model_reverts_it_to_the_copied_file(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "bulk-copy-revert", "alpha");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    type_text(&workbench, "1", cx);
    std::fs::write(&b, "beta").unwrap();
    std::fs::copy(&b, &a).unwrap();
    workbench.update(cx, |workbench, cx| workbench.models_after_file_operation(3, &json!([{ "source": uri(&b), "target": uri(&a), "bytes": b"beta".to_vec() }]), cx));
    cx.run_until_parked();
    assert_eq!(tabs(&workbench, cx), [("a.txt".into(), "beta".into(), false)]);
}

/// textFileEditorModelManager.ts `onDidRunWorkingCopyFileOperation` for a move onto an open model: the target model
/// takes the dirty source's text and stays dirty, and the source's editor goes where the group shows the target already.
#[gpui::test]
fn a_dirty_move_onto_an_open_model_gives_it_the_text(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "bulk-move-onto-open", "alpha");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&b, "beta").unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(b.clone(), true, window, cx);
        workbench.open_file(a.clone(), true, window, cx);
    });
    cx.run_until_parked();
    type_text(&workbench, "1", cx);
    std::fs::rename(&a, &b).unwrap();
    workbench.update(cx, |workbench, cx| workbench.models_after_file_operation(2, &json!([{ "source": uri(&a), "target": uri(&b) }]), cx));
    cx.run_until_parked();
    assert_eq!(tabs(&workbench, cx), [("b.txt".into(), "1alpha".into(), true)]);
    let active = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().path.clone()));
    assert_eq!(active, Some(b));
}

/// editorService.ts `handleMovedFile` replaces the source's editors in every group, not only the active one.
#[gpui::test]
fn a_move_onto_an_open_model_replaces_the_source_in_every_group(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "bulk-move-every-group", "alpha");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&b, "beta").unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(b.clone(), true, window, cx);
        workbench.open_file(a.clone(), true, window, cx);
    });
    cx.run_until_parked();
    type_text(&workbench, "1", cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.splitEditor", vec![], window, cx)));
    cx.run_until_parked();
    std::fs::rename(&a, &b).unwrap();
    workbench.update(cx, |workbench, cx| workbench.models_after_file_operation(2, &json!([{ "source": uri(&a), "target": uri(&b) }]), cx));
    cx.run_until_parked();
    assert_eq!(tabs(&workbench, cx), [("b.txt".into(), "1alpha".into(), true)], "the split group's editor shows the target");
    let first_group = workbench.read_with(cx, |workbench, _| workbench.editors.other_groups[0].editors.iter().map(|editor| editor.document().path.clone()).collect::<Vec<_>>());
    assert_eq!(first_group, [b], "the first group's editor of the source closes where it shows the target");
}

/// The same move from a clean source: the target model reads the moved file, clean; a source with no editor of the
/// target in its group shows the target model in its place.
#[gpui::test]
fn a_clean_move_onto_an_open_model_reloads_it(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "bulk-move-onto-model", "alpha");
    let (a, b) = (dir.join("a.txt"), dir.join("b.txt"));
    std::fs::write(&b, "beta").unwrap();
    workbench.update(cx, |workbench, _| {
        let document = workbench.resolve_document("file", &b, &Value::Null).unwrap();
        workbench.editors.open_model(document);
    });
    std::fs::rename(&a, &b).unwrap();
    workbench.update(cx, |workbench, cx| workbench.models_after_file_operation(2, &json!([{ "source": uri(&a), "target": uri(&b) }]), cx));
    cx.run_until_parked();
    assert_eq!(tabs(&workbench, cx), [("b.txt".into(), "alpha".into(), false)]);
    let models = workbench.read_with(cx, |workbench, _| workbench.editors.all_editors().filter(|editor| editor.document().is("file", &b)).count());
    let shared = workbench.read_with(cx, |workbench, _| std::rc::Rc::ptr_eq(&workbench.editors.editors[0].model, &workbench.editors.models.iter().find(|model| model.document().is("file", &b)).unwrap().model));
    assert_eq!((models, shared), (2, true), "the tab and the model without an editor share the target's text model");
}

fn insert(path: &Path, column: u32, text: &str, version_id: Option<u32>) -> Value {
    let range = json!({ "startLineNumber": 1, "startColumn": column, "endLineNumber": 1, "endColumn": column });
    json!({ "resource": uri(path), "versionId": version_id, "textEdit": { "range": range, "text": text } })
}

fn apply_with_stops(workbench: &gpui::Entity<Workbench>, edit: Value, before: bool, after: bool, cx: &mut VisualTestContext) {
    let stops = exthost::main_thread_bulk_edits::UndoStops { before, after };
    workbench.update(cx, |workbench, cx| workbench.apply_text_edits_with_undo_stops(&json!([edit]), &json!([]), files::operations::new_undo_group(), None, stops, cx)).unwrap();
}

/// The text after each of `steps` undos.
fn undo_texts(workbench: &gpui::Entity<Workbench>, steps: usize, cx: &mut VisualTestContext) -> Vec<String> {
    (0..steps)
        .map(|_| {
            workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("undo", Vec::new(), window, cx)));
            cx.run_until_parked();
            tabs(workbench, cx)[0].1.clone()
        })
        .collect()
}

fn version_id(workbench: &gpui::Entity<Workbench>, path: &Path, cx: &mut VisualTestContext) -> u32 {
    workbench.read_with(cx, |workbench, _| workbench.editors.model("file", path).unwrap().text_model().version_id)
}

/// mainThreadEditors.test.ts "bulk edit can coalesce consecutive single-document edits into one undo step".
#[gpui::test]
fn bulk_edit_without_undo_stops_coalesces_into_one_undo_step(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "bulk-edit-coalesce", "");
    let a = dir.join("a.txt");
    apply_with_stops(&workbench, insert(&a, 1, "h", None), true, false, cx);
    apply_with_stops(&workbench, insert(&a, 2, "i", None), false, false, cx);
    apply_with_stops(&workbench, insert(&a, 3, "!", None), false, true, cx);
    assert_eq!(tabs(&workbench, cx)[0].1, "hi!");
    assert_eq!(undo_texts(&workbench, 1, cx), [""]);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("redo", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(tabs(&workbench, cx)[0].1, "hi!");
}

/// mainThreadEditors.test.ts "bulk edit undoStopBefore: true breaks an open undo group".
#[gpui::test]
fn bulk_edit_undo_stop_before_breaks_an_open_undo_group(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "bulk-edit-break", "");
    let a = dir.join("a.txt");
    apply_with_stops(&workbench, insert(&a, 1, "h", None), true, false, cx);
    apply_with_stops(&workbench, insert(&a, 2, "i", None), false, false, cx);
    apply_with_stops(&workbench, insert(&a, 3, " ", None), true, false, cx);
    apply_with_stops(&workbench, insert(&a, 4, "y", None), false, false, cx);
    apply_with_stops(&workbench, insert(&a, 5, "o", None), false, false, cx);
    // A default edit closes the open group and makes its own step.
    workbench.update(cx, |workbench, cx| workbench.apply_workspace_text_edits(&json!([insert(&a, 6, "!", None)]), &json!([]), files::operations::new_undo_group(), None, cx)).unwrap();
    assert_eq!(tabs(&workbench, cx)[0].1, "hi yo!");
    assert_eq!(undo_texts(&workbench, 3, cx), ["hi yo", "hi", ""]);
}

/// mainThreadEditors.test.ts "bulk edit sequence applies steps atomically with per-step undo stops".
#[gpui::test]
fn bulk_edit_sequence_applies_steps_with_their_own_undo_stops(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "bulk-edit-sequence", "");
    let a = dir.join("a.txt");
    let version = version_id(&workbench, &a, cx);
    apply_with_stops(&workbench, insert(&a, 1, "hell", Some(version)), true, false, cx);
    let version = version_id(&workbench, &a, cx);
    let steps = json!([
        { "edit": { "edits": [insert(&a, 5, "o", Some(version))] }, "undoStopBefore": false, "undoStopAfter": false },
        { "edit": { "edits": [insert(&a, 6, " world", None)] }, "undoStopBefore": true, "undoStopAfter": false },
        { "edit": { "edits": [insert(&a, 12, "!", None)] }, "undoStopBefore": true, "undoStopAfter": true },
    ]);
    let applied = workbench.update(cx, |workbench, cx| workbench.apply_workspace_text_edit_sequence(&steps, &json!([]), cx)).unwrap();
    assert_eq!((applied, tabs(&workbench, cx)[0].1.clone()), (json!(true), "hello world!".to_owned()));
    assert_eq!(undo_texts(&workbench, 3, cx), ["hello world", "hello", ""]);
}

/// mainThreadEditors.test.ts "bulk edit sequence rejects atomically without partial writes on version mismatch".
#[gpui::test]
fn bulk_edit_sequence_rejects_a_stale_version_without_partial_writes(cx: &mut gpui::TestAppContext) {
    let (workbench, cx, _, dir) = crate::workbench::goto_symbol::tests::open(cx, "bulk-edit-sequence-stale", "hell");
    let a = dir.join("a.txt");
    let stale = version_id(&workbench, &a, cx);
    type_text(&workbench, "# ", cx);
    let steps = json!([
        { "edit": { "edits": [insert(&a, 5, "o", Some(stale))] }, "undoStopBefore": false, "undoStopAfter": false },
        { "edit": { "edits": [insert(&a, 6, " world", None)] }, "undoStopBefore": true, "undoStopAfter": true },
    ]);
    let result = workbench.update(cx, |workbench, cx| workbench.apply_workspace_text_edit_sequence(&steps, &json!([]), cx));
    assert!(result.is_err());
    assert_eq!(tabs(&workbench, cx)[0].1, "# hell");
}
