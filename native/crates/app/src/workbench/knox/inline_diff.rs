// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The changes Knox proposes in open editors (2.x: diff/vertical): red and green lines in the text, an Accept and a Reject
//! above each block, and the commands for them. `knox_host::inline_diff` knows which lines are which.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{Context, Div, Rgba, Window, prelude::*, px, rgba};
use knox_host::editor::{DiffEvent, StartDiff, StartedDiff};
use knox_host::inline_diff::{Change, InlineDiff, LineEdit, Side};
use knox_types::DiffLine;
use knox_types::protocol::events::ApplyState;
use serde_json::{Value, json};

use super::KNOX_SCHEME;
use super::editor::{text_of, uri_text};
use crate::commands::Outcome;
use crate::contextkey::KeyContext;
use crate::diff_editor::ZoneSide;
use crate::editor::{ContentChange, ContentChanged, EditReason, OpenEditor, Position, Reveal, Selection};
use crate::host_sync::tab_id;
use crate::uri::Uri;
use crate::workbench::Workbench;
use crate::workbench::host_requests::uri_parts;
use crate::workbench::model_events::Cursor;

const ACCEPT_BLOCK: &str = "knoxchat.acceptVerticalDiffBlock";
const REJECT_BLOCK: &str = "knoxchat.rejectVerticalDiffBlock";

pub(super) type Listener = Arc<dyn Fn(DiffEvent) + Send + Sync>;

/// The open changes, at most one for a document, and who hears of them.
#[derive(Default)]
pub(super) struct InlineDiffs {
    open: Vec<OpenDiff>,
    last_id: u64,
    /// An edit of a change itself is on its way through the listeners.
    editing: bool,
    pub listeners: Vec<Listener>,
    mark: Option<EditMark>,
}

/// EditDecorationManager.ts: the lines the chat is about to edit, for as long as its edit mode is on.
struct EditMark {
    scheme: String,
    path: PathBuf,
    lines: Range<usize>,
}

struct OpenDiff {
    id: u64,
    scheme: String,
    path: PathBuf,
    uri: String,
    /// The answer in the chat it belongs to.
    stream_id: Option<String>,
    state: InlineDiff,
    /// One of its blocks was accepted.
    accepted: bool,
}

impl OpenDiff {
    fn is_of(&self, editor: &OpenEditor) -> bool {
        editor.document().is(&self.scheme, &self.path)
    }
}

impl InlineDiffs {
    fn of(&self, editor: &OpenEditor) -> Option<&OpenDiff> {
        self.open.iter().find(|diff| diff.is_of(editor))
    }

    fn tell(&self, event: &DiffEvent) {
        for listener in &self.listeners {
            listener(event.clone());
        }
    }
}

/// `edit` as positions and text of a document whose lines are `lines`.
fn replacement(edit: &LineEdit, lines: &[String], eol: &str) -> (Position, Position, String, bool) {
    let Range { start, end } = edit.lines;
    let text = edit.text.join(eol);
    let line_end = |line: usize| Position::new(line, lines[line].chars().count());
    let (from, to, text) = match (edit.text.is_empty(), end < lines.len()) {
        // Lines above another one, or without them.
        (false, true) => (Position::new(start, 0), Position::new(end, 0), text + eol),
        (true, true) => (Position::new(start, 0), Position::new(end, 0), text),
        // The last lines: the line break before them is theirs.
        (_, false) if start == 0 => (Position::new(0, 0), line_end(lines.len() - 1), text),
        (false, false) => (line_end(start - 1), line_end(lines.len() - 1), format!("{eol}{text}")),
        (true, false) => (line_end(start - 1), line_end(lines.len() - 1), text),
    };
    (from, to, text, false)
}

/// The changes as [`InlineDiff::changed`] wants them, the last in the document first. `lines` has them already.
fn changes(event: &ContentChanged, lines: &[String]) -> Vec<Change> {
    let added = |change: &ContentChange| change.text.matches('\n').count();
    let mut sorted: Vec<&ContentChange> = event.changes.iter().collect();
    sorted.sort_by_key(|change| std::cmp::Reverse(change.range_offset));
    let describe = |(index, change): (usize, &&ContentChange)| {
        let added = added(change);
        // Where the new text ends now, after the changes above it.
        let above = &sorted[index + 1..];
        let line = above.iter().fold(change.start_line - 1 + added, |line, other| line + other.text.matches('\n').count() - (other.end_line - other.start_line));
        let last = change.text.rsplit('\n').next().unwrap_or_default().encode_utf16().count();
        let same_line = above.first().is_some_and(|other| other.end_line == change.start_line);
        let column = if added == 0 { change.start_column - 1 + last } else { last };
        Change {
            start: change.start_line - 1,
            end: change.end_line - 1,
            added,
            from_line_start: change.start_column == 1,
            to_line_end: !(added == 0 && same_line) && lines.get(line).is_some_and(|line| line.encode_utf16().count() == column),
            inserted: change.range_length == 0,
        }
    };
    sorted.iter().enumerate().map(describe).collect()
}

impl Workbench {
    pub(super) fn register_inline_diffs(&mut self) {
        for (command, accept) in [("knoxchat.acceptDiff", true), ("knoxchat.rejectDiff", false)] {
            self.commands.register(command, move |workbench, args, window, cx| {
                workbench.settle_diff_command(accept, &args, window, cx);
                Outcome::done()
            });
        }
        for (command, accept) in [(ACCEPT_BLOCK, true), (REJECT_BLOCK, false)] {
            self.commands.register(command, move |workbench, args, _, cx| {
                let uri = args.first().and_then(Value::as_str).map(str::to_owned);
                if let Some(uri) = uri.or_else(|| workbench.active_text_editor_control().map(uri_text)) {
                    workbench.settle_diff_block(&uri, args.get(1).and_then(Value::as_u64).unwrap_or(0) as usize, accept, cx);
                }
                Outcome::done()
            });
        }
        for (command, accept) in [("knox.batch.acceptAll", true), ("knox.batch.rejectAll", false)] {
            self.commands.register(command, move |workbench, _, _, cx| {
                for (uri, _) in workbench.pending_diffs() {
                    workbench.settle_diff(&uri, accept, cx);
                    if accept {
                        workbench.save_settled(&uri, cx);
                    }
                }
                Outcome::done()
            });
        }
    }

    /// `knoxchat.diffVisible` and `knoxchat.streamingDiff`, of the active editor: Undo rejects the change while it is there.
    pub(in crate::workbench) fn inline_diff_context(&self, context: &mut KeyContext) {
        let diff = self.active_text_editor_control().and_then(|editor| self.knox.diffs.of(editor));
        context.insert("knoxchat.diffVisible".into(), json!(diff.is_some()));
        context.insert("knoxchat.streamingDiff".into(), json!(diff.is_some_and(|diff| diff.state.progress().is_some())));
        context.insert("knoxchat.inEditMode".into(), json!(self.knox.diffs.mark.is_some()));
    }

    /// Marks lines of a document, whose selection gives way to it, or takes the mark away.
    pub(super) fn mark_edit(&mut self, lines: Option<(String, Range<u32>)>, cx: &mut Context<Self>) {
        self.knox.diffs.mark = lines.and_then(|(uri, lines)| {
            let resource = Uri::parse(&uri).ok()?.to_json();
            let (scheme, path) = uri_parts(&resource).ok()?;
            let scheme = scheme.to_owned();
            self.unselect(&scheme, &path, |selection| selection.anchor, cx);
            Some(EditMark { scheme, path, lines: lines.start as usize..lines.end as usize })
        });
        cx.notify();
    }

    /// Leaves a cursor in place of the selection of a document, when that is active.
    fn unselect(&mut self, scheme: &str, path: &Path, cursor: fn(Selection) -> Position, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active_mut().filter(|editor| editor.document().is(scheme, path)) else { return };
        let selection = editor.selections[0];
        if !selection.is_empty() {
            editor.set_selections(vec![Selection::caret(cursor(selection))]);
            self.editor_cursor_changed(Cursor { moved: true, source: "api", reveal: Reveal::Nothing }, cx);
        }
    }

    /// Replaces what is selected in the active editor.
    pub(super) fn insert_for_knox(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active_mut().filter(|editor| editor.document().scheme != KNOX_SCHEME) else { return };
        let selection = editor.selections[0];
        editor.push_undo_stop();
        let change = editor.execute_edits(vec![(selection.start(), selection.end(), text, true)], None, EditReason::Unknown("knoxInsertAtCursor"));
        editor.push_undo_stop();
        if change.is_some() {
            self.editor_content_changed(change, Cursor { moved: true, source: "knoxInsertAtCursor", reveal: Reveal::All }, cx);
        }
    }

    /// Closes a document in every group without asking about changes: its file goes away.
    pub(super) fn close_for_knox(&mut self, uri: &str, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let resource = Uri::parse(uri)?.to_json();
        let (scheme, path) = uri_parts(&resource).map_err(|error| error.to_string())?;
        if self.editors.model(scheme, &path).is_some_and(OpenEditor::is_dirty) && self.revert_text_file(scheme, &path, cx).is_err() {
            // The file is gone, and nothing asks to save its text.
            self.editors.model_mut(scheme, &path).into_iter().for_each(OpenEditor::mark_saved);
        }
        let is_of = |editor: &&OpenEditor| editor.document().is(scheme, &path);
        let tabs_of = |group| self.editors.group_tabs(group).0.iter().filter(is_of).map(|editor| json!(tab_id(group, editor))).collect::<Vec<_>>();
        let tabs: Vec<Value> = self.groups_in_grid_order().into_iter().flat_map(tabs_of).collect();
        drop(self.close_tabs(&tabs, window, cx));
        Ok(())
    }

    /// Starts a change in a document that is open. A change that is there already is rejected first.
    pub(super) fn start_inline_diff(&mut self, request: StartDiff, cx: &mut Context<Self>) -> Option<StartedDiff> {
        if let Some(index) = self.diff_index_of(&request.uri) {
            self.settle_all(index, false, cx);
        }
        let resource = Uri::parse(&request.uri).ok()?.to_json();
        let (scheme, path) = uri_parts(&resource).ok()?;
        let scheme = scheme.to_owned();
        let model = self.editors.model_mut(&scheme, &path)?;
        model.push_undo_stop();
        let (count, text) = (model.document().lines.len(), text_of(&model.document()));
        let lines = request.lines.map_or(0..count, |lines| (lines.start as usize).min(count)..(lines.end as usize).min(count));
        // The colors of a selection would cover those of the change.
        self.unselect(&scheme, &path, |selection| selection.head, cx);
        let diffs = &mut self.knox.diffs;
        diffs.last_id += 1;
        diffs.open.push(OpenDiff { id: diffs.last_id, scheme, path, uri: request.uri, stream_id: request.stream_id, state: InlineDiff::new(lines), accepted: false });
        cx.notify();
        Some(StartedDiff { id: self.knox.diffs.last_id, text })
    }

    /// Takes a change back that failed.
    pub(super) fn drop_diff(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.diff_index(id) {
            self.settle_all(index, false, cx);
        }
    }

    /// The next lines of a change; false once the user has settled it or closed the document.
    pub(super) fn push_diff_lines(&mut self, id: u64, lines: Vec<DiffLine>, cx: &mut Context<Self>) -> bool {
        for line in lines {
            let Some(index) = self.diff_index(id) else { return false };
            let diff = &mut self.knox.diffs.open[index];
            let edit = {
                let model = self.editors.model(&diff.scheme, &diff.path).expect("diff_index found it");
                let document = model.document();
                let text = line.line.clone();
                diff.state.push(line, |at| document.lines.get(at).is_some_and(|line| *line == text))
            };
            self.edit_for_diff(index, edit, cx);
        }
        self.inline_diff_drawn(id, cx);
        true
    }

    /// The stream of a change has ended; it waits for the user now.
    pub(super) fn finish_inline_diff(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.diff_index(id) else { return };
        let edit = self.knox.diffs.open[index].state.finish();
        self.edit_for_diff(index, edit, cx);
        let diff = &self.knox.diffs.open[index];
        if let Some(model) = self.editors.model_mut(&diff.scheme, &diff.path) {
            model.push_undo_stop();
        }
        self.diff_state_changed(index, Some("done"));
        self.inline_diff_drawn(id, cx);
    }

    /// The documents with a change, and how many blocks each has.
    pub(super) fn pending_diffs(&self) -> Vec<(String, u32)> {
        self.knox.diffs.open.iter().map(|diff| (diff.uri.clone(), diff.state.blocks().len() as u32)).filter(|(_, blocks)| *blocks > 0).collect()
    }

    /// Accepts or rejects a whole change. False when the document has none.
    pub(super) fn settle_diff(&mut self, uri: &str, accept: bool, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.diff_index_of(uri) else { return false };
        self.settle_all(index, accept, cx);
        self.knox.diffs.tell(&DiffEvent::Settled { uri: uri.to_owned(), accepted: accept });
        true
    }

    fn settle_all(&mut self, index: usize, accept: bool, cx: &mut Context<Self>) {
        let edits = self.knox.diffs.open[index].state.resolve_all(accept);
        self.edit_for_diff(index, edits, cx);
        self.close_diff(index, cx);
    }

    fn settle_diff_block(&mut self, uri: &str, block: usize, accept: bool, cx: &mut Context<Self>) {
        let Some(index) = self.diff_index_of(uri) else { return };
        let diff = &mut self.knox.diffs.open[index];
        let mut blocks = diff.state.blocks();
        if block >= blocks.len() {
            return;
        }
        diff.accepted |= accept;
        let (id, accepted, last) = (diff.id, diff.accepted, blocks.len() == 1 && diff.state.progress().is_none());
        let edits = diff.state.resolve(&blocks.swap_remove(block), accept);
        self.edit_for_diff(index, edits, cx);
        if last {
            self.close_diff(index, cx);
            return self.knox.diffs.tell(&DiffEvent::Settled { uri: uri.to_owned(), accepted });
        }
        self.diff_state_changed(index, None);
        self.inline_diff_drawn(id, cx);
    }

    /// `processDiff`: the file is shown, its change settled and the file saved.
    fn settle_diff_command(&mut self, accept: bool, args: &[Value], window: &mut Window, cx: &mut Context<Self>) {
        let text = |index: usize| args.get(index).and_then(Value::as_str).map(str::to_owned);
        let Some(uri) = text(0).or_else(|| self.active_text_editor_control().map(uri_text)) else { return };
        let Ok(resource) = Uri::parse(&uri) else { return };
        if self.active_text_editor_control().is_none_or(|editor| uri_text(editor) != uri) {
            drop(self.try_show_text_document(&resource.to_json(), &Value::Null, window, cx));
        }
        if self.settle_diff(&uri, accept, cx) {
            self.save_settled(&uri, cx);
        } else if let Some(stream_id) = text(1) {
            // The chat still shows the change of a file that was closed.
            let state = ApplyState { stream_id, status: Some("closed".into()), num_diffs: Some(0), filepath: Some(uri), file_content: None };
            self.knox.diffs.tell(&DiffEvent::State(state));
        }
    }

    fn save_settled(&mut self, uri: &str, cx: &mut Context<Self>) {
        // A save that fails tells the user itself.
        if let Ok(uri) = Uri::parse(uri) {
            drop(self.try_save_document(&uri.to_json(), cx));
        }
    }

    fn diff_index(&self, id: u64) -> Option<usize> {
        self.knox.diffs.open.iter().position(|diff| diff.id == id && self.editors.model(&diff.scheme, &diff.path).is_some())
    }

    fn diff_index_of(&self, uri: &str) -> Option<usize> {
        let resource = Uri::parse(uri).ok()?.to_json();
        let (scheme, path) = uri_parts(&resource).ok()?;
        let diff = self.knox.diffs.open.iter().find(|diff| diff.scheme == scheme && diff.path == path)?;
        self.diff_index(diff.id)
    }

    fn edit_for_diff(&mut self, index: usize, edits: impl IntoIterator<Item = LineEdit>, cx: &mut Context<Self>) {
        let diff = &self.knox.diffs.open[index];
        let Some(model) = self.editors.model_mut(&diff.scheme, &diff.path) else { return };
        let edits: Vec<_> = {
            let document = model.document();
            edits.into_iter().map(|edit| replacement(&edit, &document.lines, document.eol)).collect()
        };
        if edits.is_empty() {
            return;
        }
        let change = model.execute_edits(edits, None, EditReason::Unknown("knoxInlineDiff"));
        self.knox.diffs.editing = true;
        self.model_content_changed(change, Cursor::model_change(), cx);
        self.knox.diffs.editing = false;
    }

    fn close_diff(&mut self, index: usize, cx: &mut Context<Self>) {
        self.diff_state_changed(index, Some("closed"));
        let diff = self.knox.diffs.open.remove(index);
        if let Some(model) = self.editors.model_mut(&diff.scheme, &diff.path) {
            model.push_undo_stop();
        }
        self.refresh_own_code_lenses(cx);
        cx.notify();
    }

    /// `updateApplyState`; without a status only the number of blocks changed.
    fn diff_state_changed(&self, index: usize, status: Option<&str>) {
        let diff = &self.knox.diffs.open[index];
        let Some(stream_id) = diff.stream_id.clone() else { return };
        let state = ApplyState {
            stream_id,
            status: status.map(str::to_owned),
            num_diffs: Some(diff.state.blocks().len() as u32),
            filepath: Some(diff.uri.clone()),
            file_content: self.editors.model(&diff.scheme, &diff.path).map(|model| text_of(&model.document())),
        };
        self.knox.diffs.tell(&DiffEvent::State(state));
    }

    /// The lines or blocks of a change are others now.
    fn inline_diff_drawn(&mut self, id: u64, cx: &mut Context<Self>) {
        let shown = self.diff_index(id).is_some_and(|index| self.editors.active().is_some_and(|editor| self.knox.diffs.open[index].is_of(editor)));
        if shown {
            self.refresh_own_code_lenses(cx);
        }
        cx.notify();
    }

    /// `onDidChangeTextDocument`: the change follows what the user types around and in it.
    pub(super) fn follow_change(&mut self, event: &ContentChanged) {
        if self.knox.diffs.open.is_empty() || self.knox.diffs.editing {
            return;
        }
        let model = event.model.borrow();
        let Some(index) = self.knox.diffs.open.iter().position(|diff| model.document.is(&diff.scheme, &diff.path)) else { return };
        let state = &mut self.knox.diffs.open[index].state;
        let has_new = |state: &InlineDiff| state.spans().iter().any(|span| span.side == Side::New);
        let had_new = has_new(state);
        for change in changes(event, &model.document.lines) {
            state.changed(change);
        }
        // Undone, or deleted by hand: there is nothing left to accept or reject.
        let gone = state.progress().is_none() && (state.spans().is_empty() || (event.is_undoing && had_new && !has_new(state)));
        drop(model);
        if gone {
            self.knox.diffs.open[index].state.forget();
            self.diff_state_changed(index, Some("closed"));
            self.knox.diffs.open.remove(index);
        }
    }

    /// The changes of documents that were closed are gone with their text.
    pub(super) fn drop_closed_diffs(&mut self) {
        while let Some(index) = self.knox.diffs.open.iter().position(|diff| self.editors.model(&diff.scheme, &diff.path).is_none()) {
            self.knox.diffs.open[index].state.forget();
            self.diff_state_changed(index, Some("closed"));
            self.knox.diffs.open.remove(index);
        }
    }

    /// The Accept and Reject of each block of a document's change, by line from 0.
    pub(in crate::workbench) fn inline_diff_lenses(&self, editor: &OpenEditor) -> Vec<(usize, Value)> {
        let Some(diff) = self.knox.diffs.of(editor) else { return Vec::new() };
        let lens = |line: usize, index: usize, id: &str, title: &str| (line, json!({ "id": id, "title": title, "arguments": [diff.uri, index] }));
        let blocks = diff.state.blocks().into_iter().enumerate();
        blocks.flat_map(|(index, block)| [lens(block.lines.start, index, ACCEPT_BLOCK, "Accept"), lens(block.lines.start, index, REJECT_BLOCK, "Reject")]).collect()
    }

    /// knoxDiffDecorations.css: the red and green lines, the line the stream is at and those it has yet to reach.
    pub(in crate::workbench) fn inline_diff_line(&self, editor: &OpenEditor, index: usize, scroll_left: f32) -> Option<Div> {
        let InlineDiffs { open, mark, .. } = &self.knox.diffs;
        if mark.as_ref().is_some_and(|mark| mark.lines.contains(&index) && editor.document().is(&mark.scheme, &mark.path)) {
            return Some(gpui::div().absolute().inset_0().left(px(scroll_left)).bg(self.color("editor.selectionHighlightBackground")));
        }
        if open.is_empty() {
            return None;
        }
        let state = &self.knox.diffs.of(editor)?.state;
        if let Some(span) = state.span_at(index) {
            return self.line_background(zone_side(span.side)).map(|line| line.left(px(scroll_left)));
        }
        let (current, below) = state.progress()?;
        let light = self.theme.kind.is_light();
        let color = match index {
            index if index == current => if light { 0x00000014 } else { 0xffffff24 },
            index if below.contains(&index) => if light { 0x0000000a } else { 0xffffff12 },
            _ => return None,
        };
        Some(gpui::div().absolute().inset_0().left(px(scroll_left)).bg(rgba(color)))
    }

    /// The marks in the overview ruler's left lane: first and last line, color, lane.
    pub(in crate::workbench) fn inline_diff_ruler_marks(&self, editor: &OpenEditor) -> Vec<(usize, usize, Rgba, u64)> {
        let Some(diff) = self.knox.diffs.of(editor) else { return Vec::new() };
        let color = |side: Side| self.theme.color(if side == Side::Old { "diffEditor.removedLineBackground" } else { "diffEditor.insertedLineBackground" });
        diff.state.spans().iter().filter_map(|span| Some((span.lines.start, span.lines.end - 1, color(span.side)?, 1))).collect()
    }
}

fn zone_side(side: Side) -> ZoneSide {
    match side {
        Side::Old => ZoneSide::Original,
        Side::New => ZoneSide::Modified,
    }
}
