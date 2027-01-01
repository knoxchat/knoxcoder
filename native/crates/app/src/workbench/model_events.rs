//! The one announcement of a model content change and of a cursor move: textModel.ts `onDidChangeContent` of the
//! model, then codeEditorWidget.ts `onDidChangeModelContent` and `onDidChangeCursorPosition` of the active code
//! editor when it shows it. The host hears the change first, so every provider request follows the edit.

use std::rc::Rc;
use std::time::Duration;

use gpui::{Context, Task};

use super::Workbench;
use crate::editor::{ContentChanged, EditReason, Reveal, VerticalReveal, uri_string};
use crate::navigation::Reason;

/// sectionHeaders.ts `computeSectionHeaders` and unicodeHighlighter.ts `_updateSoon`: `RunOnceScheduler`s of 250 ms
/// that each content change of the code editor starts again.
const FIND_SOON: Duration = Duration::from_millis(250);

/// The code editor whose section headers and unicode highlights wait for `FIND_SOON` after its last edit. Meanwhile
/// the ones found before move with the edits, as their decorations do upstream (minimap_view.rs
/// `minimap_section_labels`, unicode_highlight.rs `unicode_highlights`).
#[derive(Default)]
pub(super) struct FindSoon {
    pub model_id: Option<u32>,
    task: Option<Task<()>>,
}

/// How the active editor's cursors moved with an announcement.
pub(super) struct Cursor<'a> {
    pub moved: bool,
    /// cursorEvents.ts `source`: "keyboard", "mouse", "api", "modelChange", ...
    pub source: &'a str,
    pub reveal: Reveal,
}

impl Cursor<'_> {
    /// An edit made without the editor (bulk edit, host edit, save participant, revert): the cursors only follow it.
    pub(super) fn model_change() -> Cursor<'static> {
        Cursor { moved: false, source: "modelChange", reveal: Reveal::Nothing }
    }
}

/// cursor.ts `source` of an edit made through the code editor: `executeEdits` and `executeCommands` pass theirs,
/// which the reason carries; undo, redo and an EOL change reach the cursors by `onModelContentChanged`.
pub(super) fn edit_source(reason: &EditReason) -> &'static str {
    match reason {
        EditReason::Cursor { detailed_source, .. } => detailed_source,
        EditReason::Unknown(name) => name,
        EditReason::ApplyEdits | EditReason::EolChange => "modelChange",
    }
}

impl Workbench {
    /// `onDidChangeContent` of the change's model, then `onDidChangeModelContent` and `onDidChangeCursorPosition`
    /// when the active code editor shows it. Without a change, `cursor_position_changed`.
    pub(super) fn model_content_changed(&mut self, change: Option<ContentChanged>, cursor: Cursor, cx: &mut Context<Self>) {
        if self.announce_model_change(change, cursor, cx).is_some() {
            cx.notify();
        }
    }

    /// `model_content_changed` for an edit made through the active editor: from its own input (a key, an editor
    /// command, a click, a snippet) or an extension's TextEditor (mainThreadEditor.ts `applyEdits`): the parts that
    /// show the editor draw again (`notify_active_editor_parts`), all of them when the change shows elsewhere too.
    pub(super) fn editor_content_changed(&mut self, change: Option<ContentChanged>, cursor: Cursor, cx: &mut Context<Self>) {
        match self.announce_model_change(change, cursor, cx) {
            Some(true) => self.notify_active_editor_parts(cx),
            Some(false) => cx.notify(),
            None => {}
        }
    }

    /// `onDidChangeCursorPosition` of the active code editor.
    pub(super) fn cursor_position_changed(&mut self, cursor: Cursor, cx: &mut Context<Self>) {
        if self.editors.active().is_none() {
            return;
        }
        self.editor_listeners(None, cursor, cx);
        cx.notify();
    }

    /// `cursor_position_changed` for a move made through the active editor: from its own input (a key, an editor
    /// command, a click) or an extension's TextEditor (mainThreadEditor.ts `setSelections`): the parts that show the
    /// editor draw again (`notify_active_editor_parts`).
    pub(super) fn editor_cursor_changed(&mut self, cursor: Cursor, cx: &mut Context<Self>) {
        self.editor_content_changed(None, cursor, cx);
    }

    /// The listeners of a content change, or of a cursor move without one. Returns whether what changed shows only
    /// in the active editor: false for a model it does not show (a host edit, a save participant), which can show
    /// anywhere, and for one the Search view has matches in; `None` for a move without an active editor.
    fn announce_model_change(&mut self, change: Option<ContentChanged>, cursor: Cursor, cx: &mut Context<Self>) -> Option<bool> {
        let Some(change) = change else {
            self.editors.active()?;
            self.editor_listeners(None, cursor, cx);
            return Some(true);
        };
        let shown = self.editors.active().is_some_and(|editor| Rc::ptr_eq(&editor.model, &change.model));
        if !change.was_dirty {
            self.pin_dirty_editors(&change);
        }
        self.send_model_change(&change, shown, cursor.source);
        let search_view = self.model_listeners(&change, cx);
        if shown {
            self.editor_listeners(Some(&change), cursor, cx);
        }
        Some(shown && !search_view)
    }

    /// mainThreadDocuments.ts and mainThreadEditor.ts: `$acceptModelChanged`, then the selection of the shown model.
    fn send_model_change(&mut self, change: &ContentChanged, shown: bool, source: &str) {
        let editor = self.editors.all_editors().find(|editor| Rc::ptr_eq(&editor.model, &change.model)).expect("an edited model is open");
        self.host.send_model_change(&self.editors, editor, change);
        if shown {
            self.host.send_selection(self.editors.active().expect("shown"), source);
        }
    }

    /// editorGroupView.ts `onDidChangeEditorDirty`: every group that shows the changed model pins its editor.
    fn pin_dirty_editors(&mut self, change: &ContentChanged) {
        for editor in self.editors.all_tabs_mut().filter(|editor| editor.preview && Rc::ptr_eq(&editor.model, &change.model)) {
            editor.preview = !editor.is_dirty();
        }
    }

    /// The listeners of any model. Returns whether one changed what a part other than the editor's shows: the
    /// Search view's matches in the model.
    fn model_listeners(&mut self, change: &ContentChanged, cx: &mut Context<Self>) -> bool {
        let model = change.model.borrow();
        let (scheme, path) = (model.document.scheme.clone(), model.document.path.clone());
        drop(model);
        let search = self.search_model_changed(&scheme, &path);
        self.language_detection_content_changed(&scheme, &path, cx);
        self.semantic_tokens_content_changed(&uri_string(&scheme, &path), cx);
        self.cell_status_bar_content_changed(&scheme, &path, cx);
        self.knox_model_changed(change, cx);
        search
    }

    /// The listeners of the active code editor: its content changed with `change`, its cursors as `cursor` says.
    fn editor_listeners(&mut self, change: Option<&ContentChanged>, cursor: Cursor, cx: &mut Context<Self>) {
        let Cursor { moved, source, reveal } = cursor;
        let scrolled = self.scroll_smoothly(cx, |editor, viewport| match reveal {
            Reveal::Nothing => {}
            Reveal::All => editor.reveal_cursors(source, viewport),
            Reveal::Position(position) => editor.reveal_position(position, source, viewport),
            Reveal::CenterIfOutside(position) => editor.reveal_range(position, position, VerticalReveal::CenterIfOutsideViewport, viewport),
        });
        if scrolled {
            self.editor_scrolled(cx);
        }
        if change.is_none() && !moved {
            return;
        }
        // coreCommands.ts and the mouse set `CursorChangeReason.Explicit`; an edit, an API call or a jump does not.
        self.cursor_glide.borrow_mut().explicit = change.is_none() && matches!(source, "keyboard" | "mouse");
        self.find_editor_edited(change);
        self.record_navigation(Some(if change.is_some() { Reason::Edit } else { Reason::of_source(source) }));
        if change.is_none() {
            self.host.send_selection(self.editors.active().expect("checked by the caller"), source);
        }
        if let Some(change) = change {
            self.editor_content_listeners(change, cx);
        }
        if moved {
            self.output_cursor_moved();
        }
        self.snippet_state_changed(cx);
        self.suggest_editor_changed(change.is_some(), source, cx);
        self.parameter_hints_editor_changed(source, cx);
        self.code_actions_cursor_changed(change.is_some(), cx);
        self.standalone_color_picker_cursor_changed(cx);
        self.linked_editing_editor_changed(change, true, cx);
        self.knox_selection_changed(cx);
        match change {
            Some(change) => self.inline_completions_edited(change, source, cx),
            None => self.inline_completions_cursor_moved(cx),
        }
    }

    /// `onDidChangeModelContent` of the active code editor.
    fn editor_content_listeners(&mut self, change: &ContentChanged, cx: &mut Context<Self>) {
        // The edit can unfold a region or change the line count, which changes the visible lines.
        self.host.send_visible_ranges(&self.editors);
        let document = self.editors.active().expect("shown").document();
        let (scheme, path) = (document.scheme.clone(), document.path.clone());
        drop(document);
        self.schedule_debug_inline_values(cx);
        self.search_editor_edited(&path, change);
        self.format_on_type_content_changed(change);
        self.links_content_changed(change, cx);
        // untitledTextEditorModel.ts `onDidChangeName`: the first line names the tab.
        if scheme == "untitled" {
            self.host.send_tabs(&self.editors);
        }
        // commentReply.ts `onDidChangeModelContent`: the comment editor grows or shrinks by its lines.
        if scheme == super::comments::INPUT_SCHEME {
            self.sync_comment_widgets();
        }
        self.schedule_keybinding_marks(cx);
        self.schedule_unsupported_settings_markers(cx);
        self.code_lens_content_changed(cx);
        self.refresh_commenting_ranges(true, cx);
        self.inlay_hints_content_changed(cx);
        self.color_detector_content_changed(cx);
        self.color_picker_content_changed(cx);
        self.find_soon_content_changed(cx);
    }

    /// `onDidChangeModelContent`: `schedule()` of the section headers and the unicode highlights; when it runs, the
    /// editor's next frame finds them again.
    fn find_soon_content_changed(&mut self, cx: &mut Context<Self>) {
        let model_id = self.editors.active().expect("shown").model_id;
        self.find_soon.model_id = Some(model_id);
        self.find_soon.task = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(FIND_SOON).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.find_soon.model_id = None;
                workbench.notify_editor_parts(Some(model_id), cx);
            });
        }));
    }
}

#[cfg(test)]
mod tests;
