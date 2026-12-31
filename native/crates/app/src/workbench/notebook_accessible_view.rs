//! notebookAccessibleView.ts (1.151.0, #351845): Alt+F2 in a notebook's cell list shows the text of the focused
//! cell's outputs under "Cell X of Y"; Alt+] and Alt+[ go to the next and previous cell with outputs, and closing
//! the view focuses the cell it ended on, or keeps the focus and selections when it did not move.

use std::cell::{Cell, RefCell};

use gpui::{Context, Window};

use super::Workbench;

/// `getAccessibleOutputProvider`'s state: the notebook editor's tab, the cell it shows by handle (`currentCell`),
/// and what it falls back on once that cell is gone.
pub(super) struct NotebookOutputView {
    pub(super) tab: u32,
    initial_index: usize,
    /// `selections[0]`, which closing without moving focuses again.
    initial_selection: (usize, usize),
    current: u64,
    last_known: Cell<usize>,
    did_navigate: bool,
    last_content: RefCell<String>,
}

/// What closing the view does to the notebook editor before it takes the focus.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum CloseFocus {
    /// `setFocus` only.
    Focus(usize),
    /// `setFocus`, `setSelections` and `revealInView` of the cell it navigated to.
    Navigated(usize),
    /// The cell is gone: the focus stays.
    Keep,
}

/// `formatCellOutput`: `Cell {index + 1} of {count}` above the outputs' text, none without any.
fn format_cell_output(index: usize, count: usize, text: &str) -> Option<String> {
    (!text.is_empty()).then(|| format!("Cell {} of {count}\n{text}", index + 1))
}

impl NotebookOutputView {
    /// The view of the first selected cell, none when it has no output text. `handles` are the cells in order,
    /// `text` the outputs' text of the cell at an index (`getAllOutputsText`).
    pub(super) fn new(tab: u32, handles: &[u64], selection: (usize, usize), text: &dyn Fn(usize) -> String) -> Option<(Self, String)> {
        let initial_index = selection.0;
        let current = *handles.get(initial_index)?;
        let content = format_cell_output(initial_index, handles.len(), &text(initial_index))?;
        let view = NotebookOutputView { tab, initial_index, initial_selection: selection, current, last_known: Cell::new(initial_index), did_navigate: false, last_content: RefCell::new(content.clone()) };
        Some((view, content))
    }

    /// `getCurrentCellIndex`: where the shown cell is now, remembered while it exists.
    fn current_index(&self, handles: &[u64]) -> Option<usize> {
        let index = handles.iter().position(|handle| *handle == self.current)?;
        self.last_known.set(index);
        Some(index)
    }

    /// `provideContent`: the shown cell's outputs as they are now, else the last content shown.
    pub(super) fn content(&self, handles: &[u64], text: &dyn Fn(usize) -> String) -> String {
        if let Some(content) = self.current_index(handles).and_then(|index| format_cell_output(index, handles.len(), &text(index))) {
            *self.last_content.borrow_mut() = content.clone();
            return content;
        }
        self.last_content.borrow().clone()
    }

    /// `navigate`: the next (`step` 1) or previous (-1) cell with output text from the shown one, or from where it was
    /// when it is gone; none past either end.
    pub(super) fn navigate(&mut self, handles: &[u64], step: isize, text: &dyn Fn(usize) -> String) -> Option<String> {
        let start = match self.current_index(handles) {
            Some(index) => index as isize + step,
            None if step > 0 => self.last_known.get() as isize,
            None => (self.last_known.get() as isize - 1).min(handles.len() as isize - 1),
        };
        let mut index = start;
        while index >= 0 && (index as usize) < handles.len() {
            if let Some(content) = format_cell_output(index as usize, handles.len(), &text(index as usize)) {
                self.current = handles[index as usize];
                self.last_known.set(index as usize);
                *self.last_content.borrow_mut() = content.clone();
                self.did_navigate = true;
                return Some(content);
            }
            index += step;
        }
        None
    }

    /// `onClose`.
    pub(super) fn close_focus(&self, handles: &[u64]) -> CloseFocus {
        match self.current_index(handles) {
            Some(index) if self.did_navigate => CloseFocus::Navigated(index),
            Some(index) if index == self.initial_index => CloseFocus::Focus(self.initial_selection.0),
            Some(index) => CloseFocus::Focus(index),
            None => CloseFocus::Keep,
        }
    }
}

impl Workbench {
    /// The cell handles of the notebook of `tab`'s editor and its outputs' text by index, for the view's methods.
    pub(super) fn notebook_output_cells(&self, tab: u32) -> Option<(Vec<u64>, impl Fn(usize) -> String + '_)> {
        let editor = self.host.notebooks.editor(tab)?;
        let model = self.host.notebooks.model(&editor.notebook)?;
        let handles = model.cells.iter().map(|cell| cell.handle).collect();
        Some((handles, move |index: usize| model.cells.get(index).map(|cell| self.cell_outputs_text(&model.view_type, cell)).unwrap_or_default()))
    }

    /// `NotebookAccessibleView` (`when`: the cell list has the focus, no cell editor): the provider of the active
    /// notebook editor's first selected cell, none without its output text.
    pub(super) fn notebook_output_view(&self, window: &Window) -> Option<(NotebookOutputView, String)> {
        if !self.notebook_views.list_focus.is_focused(window) {
            return None;
        }
        let editor = self.active_notebook_editor()?;
        let selection = *editor.selections.first()?;
        let (handles, text) = self.notebook_output_cells(editor.tab_model_id)?;
        NotebookOutputView::new(editor.tab_model_id, &handles, selection, &text)
    }

    /// `onClose`: the notebook editor focuses the cell the view ended on, then takes the focus.
    pub(super) fn close_notebook_output_view(&mut self, view: NotebookOutputView, window: &mut Window, cx: &mut Context<Self>) {
        let Some((handles, _)) = self.notebook_output_cells(view.tab) else { return };
        let close = view.close_focus(&handles);
        if let Some(editor) = self.host.notebooks.editors.iter_mut().find(|editor| editor.tab_model_id == view.tab) {
            match close {
                CloseFocus::Navigated(index) => {
                    editor.focus = index;
                    editor.selections = vec![(index, index + 1)];
                }
                CloseFocus::Focus(index) => editor.focus = index,
                CloseFocus::Keep => {}
            }
            if let CloseFocus::Navigated(index) = close {
                self.reveal_notebook_cells(view.tab, index, index + 1, super::notebook_editor::CellReveal::InView, cx);
            }
            self.editors_changed(cx);
        }
        window.focus(&self.notebook_views.list_focus, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
