//! notebookAccessibleView.test.ts.

use serde_json::Value;

use super::*;
use crate::notebook::{Cell as NotebookCell, Output, OutputItem};
use crate::workbench::notebook_editor::outputs::all_outputs_text;

/// `textOutput`.
fn text_output(text: &str, mime: &str) -> Output {
    Output { id: format!("out-{mime}-{text}"), metadata: Value::Null, items: vec![OutputItem { mime: mime.into(), data: text.as_bytes().to_vec() }] }
}

/// `emptyOutput`: an output without items.
fn empty_output(id: &str) -> Output {
    Output { id: id.into(), metadata: Value::Null, items: Vec::new() }
}

fn cell(handle: u64, outputs: Vec<Output>) -> NotebookCell {
    NotebookCell { handle, uri: Value::Null, kind: 2, language: "python".into(), mime: None, metadata: Value::Null, internal_metadata: Value::Null, outputs }
}

/// The test harness's cells: each output's picked mime is its first item's (`resolveMimeTypes` returning `[mimeTypes, 0]`).
struct Harness {
    cells: Vec<NotebookCell>,
}

impl Harness {
    fn new(outputs: Vec<Vec<Output>>) -> Self {
        Harness { cells: outputs.into_iter().enumerate().map(|(index, outputs)| cell(index as u64 + 1, outputs)).collect() }
    }

    fn handles(&self) -> Vec<u64> {
        self.cells.iter().map(|cell| cell.handle).collect()
    }

    fn text(&self) -> impl Fn(usize) -> String + '_ {
        |index| all_outputs_text(&self.cells[index], |output| output.items.first().map(|item| item.mime.clone()))
    }

    fn provider(&self, selection: (usize, usize)) -> Option<NotebookOutputView> {
        NotebookOutputView::new(7, &self.handles(), selection, &self.text()).map(|(view, _)| view)
    }

    fn content(&self, view: &NotebookOutputView) -> String {
        view.content(&self.handles(), &self.text())
    }

    fn navigate(&self, view: &mut NotebookOutputView, step: isize) -> Option<String> {
        view.navigate(&self.handles(), step, &self.text())
    }
}

const PLAIN: &str = "text/plain";

#[test]
fn includes_1_based_cell_index_and_navigates_between_cells_with_outputs() {
    let harness = Harness::new(vec![vec![text_output("first output", PLAIN)], vec![], vec![], vec![text_output("fourth output", PLAIN)]]);
    let mut view = harness.provider((0, 1)).expect("a provider");
    let initial = harness.content(&view);
    let next = harness.navigate(&mut view, 1);
    let next_past_end = harness.navigate(&mut view, 1);
    let current_after_end = harness.content(&view);
    let prev = harness.navigate(&mut view, -1);
    let prev_past_start = harness.navigate(&mut view, -1);
    let next_again = harness.navigate(&mut view, 1);
    assert_eq!(
        (initial.as_str(), next.as_deref(), next_past_end, current_after_end.as_str(), prev.as_deref(), prev_past_start, next_again.as_deref()),
        ("Cell 1 of 4\nfirst output", Some("Cell 4 of 4\nfourth output"), None, "Cell 4 of 4\nfourth output", Some("Cell 1 of 4\nfirst output"), None, Some("Cell 4 of 4\nfourth output"))
    );
    assert_eq!(view.close_focus(&harness.handles()), CloseFocus::Navigated(3), "focus, select and reveal the cell it ended on");
}

#[test]
fn preserves_original_focus_and_selections_on_close_when_user_did_not_navigate() {
    let harness = Harness::new(vec![vec![text_output("first output", PLAIN)], vec![text_output("second output", PLAIN)]]);
    let view = harness.provider((0, 2)).expect("a provider");
    assert_eq!(harness.content(&view), "Cell 1 of 2\nfirst output");
    assert_eq!(view.close_focus(&harness.handles()), CloseFocus::Focus(0), "the selection's start; the selections stay");
}

#[test]
fn returns_undefined_when_the_active_cell_has_no_text_output() {
    let harness = Harness::new(vec![vec![], vec![text_output("second output", PLAIN)]]);
    assert!(harness.provider((0, 1)).is_none());
}

#[test]
fn skips_cells_with_empty_output_item_arrays_and_formats_multi_output_cells() {
    let harness = Harness::new(vec![
        vec![text_output("first", PLAIN)],
        vec![empty_output("empty-only")],
        vec![empty_output("empty-first"), text_output("stdout ", "application/vnd.code.notebook.stdout"), text_output("stderr", "application/vnd.code.notebook.stderr"), text_output("plain output", PLAIN)],
    ]);
    let mut view = harness.provider((0, 1)).expect("a provider");
    let initial = harness.content(&view);
    let next = harness.navigate(&mut view, 1);
    let prev = harness.navigate(&mut view, -1);
    assert_eq!(
        (initial.as_str(), next.as_deref(), prev.as_deref()),
        ("Cell 1 of 3\nfirst", Some("Cell 3 of 3\nCell output 1 of 2\nstdout stderr\nCell output 2 of 2\nplain output"), Some("Cell 1 of 3\nfirst"))
    );
}

#[test]
fn tracks_current_cell_across_insertions_deletions_and_cleared_outputs() {
    let mut harness = Harness::new(vec![vec![text_output("first", PLAIN)], vec![text_output("second", PLAIN)], vec![text_output("third", PLAIN)]]);
    let mut view = harness.provider((0, 1)).expect("a provider");
    assert_eq!(harness.navigate(&mut view, 1).as_deref(), Some("Cell 2 of 3\nsecond"));

    // Insert a cell at index 0; "second" shifts from index 1 to index 2.
    harness.cells.insert(0, cell(10, Vec::new()));
    let content_after_insert = harness.content(&view);
    // Clear outputs on "second"; the content keeps "second"'s last content, not "first".
    harness.cells[2].outputs.clear();
    let content_after_clear = harness.content(&view);
    assert_eq!((content_after_insert.as_str(), content_after_clear.as_str()), ("Cell 3 of 4\nsecond", "Cell 3 of 4\nsecond"));
    assert_eq!(view.close_focus(&harness.handles()), CloseFocus::Navigated(2), "close focuses and reveals the shifted cell");

    // Delete the tracked cell at index 2; navigation recovers and close does not jump to an unrelated cell.
    harness.cells.remove(2);
    assert_eq!(view.close_focus(&harness.handles()), CloseFocus::Keep);
    assert_eq!(harness.navigate(&mut view, 1).as_deref(), Some("Cell 3 of 3\nthird"));
}
