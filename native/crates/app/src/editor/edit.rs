//! Editing an open editor's text at every cursor: the cursor commands of coreCommands.ts and
//! cursorTypeOperations.ts, the undo stack of editStack.ts, and the content change events
//! mainThreadDocuments.ts forwards to the extension host. Line breaks inside edit text are "\n";
//! the host hears them in the document's EOL.

use std::cmp::Reverse;
use std::path::PathBuf;
use std::rc::Rc;

use super::auto_indent::{AutoIndent, Model};
use super::cursor::{self, Position, Selection};
use super::word_operations::{self, AutoClosing, DeleteWordContext, WordClassifier, WordDelete, WordDeleteKind, WordNavigation};
use super::edit_stack::{AppliedEdit, ModelResource, SingleModelEditStackElement, UndoElement};
use super::{OpenEditor, SharedModel, anchor_select, clipboard, folding, indent_guides};
use crate::undo_redo::{Direction, Next};

/// `EditOperationType`: what the last edit was, which decides where undo stops go.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum EditKind {
    #[default]
    Other,
    DeletingLeft,
    DeletingRight,
    TypingOther,
    TypingFirstSpace,
    TypingConsecutiveSpace,
}

impl EditKind {
    fn is_typing(self) -> bool {
        matches!(self, EditKind::TypingOther | EditKind::TypingFirstSpace | EditKind::TypingConsecutiveSpace)
    }

    fn is_space(self) -> bool {
        matches!(self, EditKind::TypingFirstSpace | EditKind::TypingConsecutiveSpace)
    }
}

/// `shouldPushStackElementBetween` (cursorTypeEditOperations.ts).
fn stop_between(previous: EditKind, next: EditKind) -> bool {
    if previous.is_typing() && !next.is_typing() {
        return true;
    }
    // `abc |d` keeps one undo group; `abc  |d` starts a new one at the second space.
    if previous == EditKind::TypingFirstSpace {
        return false;
    }
    previous != next && !(previous.is_space() && next.is_space())
}

/// The `TextModelEditSource` metadata the host receives as `detailedReason`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EditReason {
    /// `EditSources.cursor`: kind "type", "compositionType", "paste", "cut" or "executeCommands", and what ran it.
    Cursor { kind: &'static str, detailed_source: &'static str },
    /// `EditSources.unknown`, which `executeEdits` reports with the command id.
    Unknown(&'static str),
    /// `EditSources.applyEdits`, which undo and redo report.
    ApplyEdits,
    /// `EditSources.eolChange` of `setEOL`: the line ending changed, the text did not.
    EolChange,
}

/// How many replaces a model keeps for its other editors to follow (`sync_with_model`).
pub(super) const MAX_LOGGED_EDITS: usize = 1000;
pub(super) const TYPED: EditReason = EditReason::Cursor { kind: "type", detailed_source: "keyboard" };

pub(super) fn command(id: &'static str) -> EditReason {
    EditReason::Cursor { kind: "executeCommands", detailed_source: id }
}

/// `IModelContentChange`: 1-based lines and UTF-16 columns and offsets in the text before the change.
#[derive(Clone, Debug, PartialEq)]
pub struct ContentChange {
    pub start_line: usize,
    pub start_column: usize,
    pub end_line: usize,
    pub end_column: usize,
    pub range_offset: usize,
    pub range_length: usize,
    pub text: String,
}

/// One model content change event, as `$acceptModelChanged` carries it.
pub struct ContentChanged {
    /// The model that changed (`IModelContentChangedEvent` of one `ITextModel`).
    pub model: SharedModel,
    pub changes: Vec<ContentChange>,
    pub version_id: u32,
    pub is_undoing: bool,
    pub is_redoing: bool,
    pub reason: EditReason,
    /// The dirty state before the change, so the caller can tell the host when it flips.
    pub was_dirty: bool,
}

/// The version ids dirty state is measured by (textModel.ts); the undo elements are the undo/redo service's.
#[derive(Debug)]
pub struct History {
    pub(super) last_kind: EditKind,
    /// `getAlternativeVersionId`: undo returns to the id the text had, so undoing to the saved text is clean.
    pub(super) alternative_version_id: u32,
    saved_alternative_version_id: u32,
    /// The version id the last undo left: a model at it changed last by an undo (`isUndoing`).
    undone_version_id: u32,
}

impl Default for History {
    fn default() -> Self {
        History { last_kind: EditKind::Other, alternative_version_id: 1, saved_alternative_version_id: 1, undone_version_id: 0 }
    }
}

#[derive(Clone, Debug)]
pub struct Replace {
    pub start: Position,
    pub end: Position,
    pub text: String,
}

impl Replace {
    pub fn new(start: Position, end: Position, text: impl Into<String>) -> Self {
        Replace { start, end, text: text.into() }
    }

    fn is_noop(&self) -> bool {
        self.start == self.end && self.text.is_empty()
    }
}

/// What one cursor's command edits and where that cursor ends up, given in the text after its own
/// edits (`ICommand.getEditOperations` and `computeCursorState`); edits of cursors before it move it.
#[derive(Clone, Debug)]
pub struct CursorEdit {
    pub replaces: Vec<Replace>,
    pub after: Selection,
}

/// An `ICommand` for `execute_commands`: its edits in the order it adds them, the selection it tracks
/// (`trackSelection`), and its `computeCursorState` from that selection after the edits and the ranges its
/// edits' texts take then (the inverse edit operations, in its order).
pub struct Command {
    pub edits: Vec<Replace>,
    pub tracked: Option<Selection>,
    pub cursor_state: Box<dyn FnOnce(Option<Selection>, &[(Position, Position)]) -> Selection>,
}

impl CursorEdit {
    pub fn new(replaces: Vec<Replace>, after: Selection) -> Self {
        CursorEdit { replaces, after }
    }

    pub(super) fn replace(start: Position, end: Position, text: String, caret: Position) -> Self {
        CursorEdit { replaces: vec![Replace { start, end, text }], after: Selection::caret(caret) }
    }
}

impl OpenEditor {
    pub fn is_dirty(&self) -> bool {
        // untitledTextEditorModel.ts: dirty with an associated file path or any text.
        if self.document().scheme == "untitled" {
            return self.text_model().associated_file || self.document().lines != [""];
        }
        // A notebook cell's text is no working copy: its notebook is the one dirty. Nor is a playground snippet's or a comment input's.
        if matches!(self.document().scheme.as_str(), crate::notebook::CELL_SCHEME | crate::workbench::interactive::INPUT_SCHEME | crate::workbench::walkthrough_part::SNIPPET_SCHEME | crate::workbench::comments::INPUT_SCHEME) {
            return false;
        }
        if self.document().scheme == crate::workbench::webview_panels::WEBVIEW_PANEL_SCHEME {
            return self.text_model().custom_document_dirty;
        }
        self.text_model().history.alternative_version_id != self.text_model().history.saved_alternative_version_id
    }

    /// The primary cursor's selection (`getSelection`).
    pub fn selection(&self) -> Selection {
        self.selections[0]
    }

    /// The stack of the model's elements: `getUriComparisonKey` of its URI.
    pub fn undo_key(&self) -> String {
        let document = self.document();
        self.text_model().undo_redo.borrow().get_uri_comparison_key(&document.scheme, &document.path)
    }

    /// `pushStackElement`: the next edit starts a new undo element.
    pub fn push_undo_stop(&mut self) {
        let key = self.undo_key();
        if let Some(element) = self.text_model().undo_redo.borrow_mut().last_element_mut(&key) {
            element.close();
        }
    }

    /// `setSelections`: the first one is the primary cursor; overlapping ones merge. The vertical leftovers are dropped.
    pub fn set_selections(&mut self, selections: Vec<Selection>) {
        self.set_cursor_states(selections, Vec::new());
    }

    /// `setCursorStates`: an undo stop, the cursors with their (anchor, head) vertical leftovers, then
    /// `normalize` and the word highlights at the primary head. A cursor beyond the old count is the
    /// last added one (`_setSecondaryStates`).
    pub(super) fn set_cursor_states(&mut self, selections: Vec<Selection>, mut leftovers: Vec<(isize, isize)>) {
        self.push_undo_stop();
        let previous = self.selections.clone();
        self.last_added = match selections.len() > self.selections.len() {
            true => selections.len() - 1,
            false => self.last_added.min(selections.len() - 1),
        };
        self.selections = selections;
        for index in cursor::normalize(&mut self.selections, &mut self.last_added) {
            if index < leftovers.len() {
                leftovers.remove(index);
            }
        }
        self.leftovers = leftovers;
        self.validate_auto_closed();
        if self.selections != previous {
            self.cursor_changed = true;
            self.record_cursor_state(previous);
        }
        self.unfold_at_hidden_cursors();
        self.refresh_highlights();
    }

    /// `getLastAddedCursorIndex`.
    pub(super) fn last_added(&self) -> usize {
        self.last_added
    }

    /// `moveTo` from a click or the API: one cursor, the secondary ones go.
    pub fn move_to(&mut self, head: Position, select: bool) {
        let selection = self.selection().moved(head, select);
        self.set_selections(vec![selection]);
    }

    /// Moves every cursor's head with `step`, which also gets and returns the head's vertical leftover;
    /// a selecting move keeps the anchor's (`SingleCursorState.move`).
    fn move_cursors(&mut self, select: bool, mut step: impl FnMut(&[String], Selection, isize) -> (Position, isize)) {
        let mut leftovers = Vec::new();
        let mut selections = Vec::new();
        for (index, &selection) in self.selections.iter().enumerate() {
            let (anchor_leftover, head_leftover) = self.leftover(index);
            let (head, leftover) = step(&self.document().lines, selection, head_leftover);
            let head = folding::shown_position(&self.document().lines, self.folding.hidden(), head, head > selection.head);
            selections.push(selection.moved(head, select));
            leftovers.push((if select { anchor_leftover } else { leftover }, leftover));
        }
        self.set_cursor_states(selections, leftovers);
    }

    /// The (anchor, head) vertical leftovers of cursor `index`.
    pub(super) fn leftover(&self, index: usize) -> (isize, isize) {
        self.leftovers.get(index).copied().unwrap_or_default()
    }

    /// `cursorLeft`/`cursorRight`: a selection collapses to its start or end before the cursor moves. A move lands
    /// after the injections at its new column (`normalizePosition`), then at their cursor stop: going right stops
    /// after an inlay hint and goes past it with the next char, going left from there skips the stop before it.
    pub fn move_horizontally(&mut self, right: bool, select: bool) {
        let mut heads = Vec::new();
        for (index, &selection) in self.selections.iter().enumerate() {
            let lines = &self.document().lines;
            let edge_past = |edge: Position| if edge == selection.head { self.head_past_injections(index) } else { 0 };
            let (head, past) = match (select || selection.is_empty(), right) {
                (true, false) if selection.head == Position::default() => (selection.head, 0),
                (true, false) => (cursor::left(lines, selection.head), usize::MAX),
                (true, true) => (cursor::right(lines, selection.head), usize::MAX),
                (false, false) => (selection.start(), edge_past(selection.start())),
                (false, true) => (selection.end(), edge_past(selection.end())),
            };
            heads.push((folding::shown_position(lines, self.folding.hidden(), head, head > selection.head), past));
        }
        let mut moved = heads.iter();
        self.move_cursors(select, |_, _, _| (moved.next().expect("one head per cursor").0, 0));
        self.set_heads_past_injections(heads);
    }

    /// `cursorUp`/`cursorDown` and `cursorPageUp`/`cursorPageDown`: `count` lines from a selection's start or end,
    /// keeping the visible column through short lines.
    pub fn move_vertically(&mut self, down: bool, select: bool, count: usize) {
        if self.wraps() {
            return self.move_vertically_in_view(down, select, count);
        }
        let tab_size = self.document().indentation.tab_size;
        let hidden = self.folding.hidden().to_vec();
        let injected = self.injected_text.clone();
        let mut heads_past = (0..self.selections.len()).map(|index| self.head_past_injections(index)).collect::<Vec<_>>().into_iter();
        let line_count = self.document().lines.len();
        let mut results = Vec::with_capacity(self.selections.len());
        for (index, &selection) in self.selections.iter().enumerate() {
            let head_past = heads_past.next().expect("one past count per cursor");
            let (_, head_leftover) = self.leftover(index);
            let (from, past) = match (select || selection.is_empty(), down) {
                (true, _) => (selection.head, head_past),
                (false, false) => (selection.start(), if selection.start() == selection.head { head_past } else { 0 }),
                (false, true) => (selection.end(), if selection.end() == selection.head { head_past } else { 0 }),
            };
            let target = (0..count).try_fold(from.line, |line, _| folding::shown_neighbour(line_count, &hidden, line, down));
            let use_shaped = self.cached_text_x(from.line).is_some() || target.is_some_and(|line| self.cached_text_x(line).is_some());
            let step = if use_shaped {
                let from_layout = self.line_layout(from.line);
                let target_x = from_layout.cursor_x(from.column, past) + head_leftover as f32;
                let visible = target_x.round() as isize;
                let (moved, moved_visible) = match target {
                    None if down => {
                        let last_line = folding::last_shown_line(line_count, &hidden);
                        let last = Position::new(last_line, cursor::line_len(&self.document().lines, last_line));
                        (last, self.line_layout(last_line).width().round() as isize)
                    }
                    None => (Position::default(), 0),
                    Some(line) => {
                        let to_layout = self.line_layout(line);
                        let column = to_layout.column_at(target_x.max(0.));
                        let end_x = to_layout.cursor_x(column, if down { usize::MAX } else { 0 }).round() as isize;
                        (Position::new(line, column), end_x)
                    }
                };
                (moved, if moved == from { 0 } else { visible - moved_visible })
            } else {
                cursor::vertical_over_injections(&self.document().lines, &injected, &hidden, from, past, head_leftover, down, target, tab_size)
            };
            results.push(step);
        }
        let mut results = results.into_iter();
        self.move_cursors(select, |_, _, _| results.next().expect("one result per cursor"));
        self.set_heads_past_all_injections(down);
    }

    /// Every head after the injections at it or before them, then at their cursor stop: `MoveOperations.down` and
    /// the line's or document's end land after them (`RightOfInjectedText`, the view line's max column).
    pub(super) fn set_heads_past_all_injections(&mut self, after: bool) {
        let heads: Vec<_> = self.selections.iter().map(|selection| (selection.head, if after { usize::MAX } else { 0 })).collect();
        self.set_heads_past_injections(heads);
    }

    /// wordOperations.ts `MoveWordCommand`: every cursor's head by word; without `select` the cursor collapses there.
    pub fn move_word(&mut self, classifier: &WordClassifier, navigation: WordNavigation, right: bool, select: bool) {
        let has_multicursor = self.selections.len() > 1;
        self.move_cursors(select, |lines, selection, _| match right {
            true => (word_operations::move_word_right(classifier, lines, selection.head, navigation), 0),
            false => (word_operations::move_word_left(classifier, lines, selection.head, navigation, has_multicursor), 0),
        });
    }

    /// wordPartOperations.ts `CursorWordPartLeft` and `CursorWordPartRight`.
    pub fn move_word_part(&mut self, classifier: &WordClassifier, right: bool, select: bool) {
        let has_multicursor = self.selections.len() > 1;
        self.move_cursors(select, |lines, selection, _| match right {
            true => (word_operations::move_word_part_right(classifier, lines, selection.head), 0),
            false => (word_operations::move_word_part_left(classifier, lines, selection.head, has_multicursor), 0),
        });
    }

    /// `cursorHome`/`cursorEnd`; Home toggles between the first non-blank character and column 0.
    pub fn move_to_line_edge(&mut self, end: bool, select: bool) {
        if self.wraps() {
            return self.move_to_line_edge_in_view(end, select);
        }
        self.move_cursors(select, |lines, selection, _| (if end { cursor::line_end(lines, selection.head) } else { cursor::line_start(lines, selection.head) }, 0));
        self.set_heads_past_all_injections(end);
    }

    /// coreCommands.ts `LineStartCommand`/`LineEndCommand` (`cursorLineStart`/`cursorLineEnd`, macOS Ctrl+A/Ctrl+E):
    /// each cursor to its model line's first or last column, without Home's toggle and whatever the wrapping.
    pub fn move_to_model_line_edge(&mut self, end: bool, select: bool) {
        self.move_cursors(select, |lines, selection, _| (if end { cursor::line_end(lines, selection.head) } else { Position::new(selection.head.line, 0) }, 0));
        self.set_heads_past_all_injections(end);
    }

    /// `cursorTop`/`cursorBottom`: the primary cursor only.
    pub fn move_to_document_edge(&mut self, end: bool, select: bool) {
        let head = if end { self.last_shown_position() } else { Position::default() };
        self.move_to(head, select);
        self.set_heads_past_all_injections(end);
    }

    pub fn select_all(&mut self) {
        let head = cursor::last_position(&self.document().lines);
        self.set_selections(vec![Selection { anchor: Position::default(), head }]);
    }

    /// `CursorMoveCommands.expandLineSelection`: each selection from its start line's start to the start of the line
    /// after its end, or to the end of the last line.
    pub fn expand_line_selection(&mut self) {
        let document = self.document();
        let lines = &document.lines;
        let selections = self
            .selections
            .iter()
            .map(|selection| {
                let end = selection.end().line;
                let head = if end == lines.len() - 1 { cursor::last_position(lines) } else { Position::new(end + 1, 0) };
                Selection { anchor: Position::new(selection.start().line, 0), head }
            })
            .collect();
        drop(document);
        self.push_undo_stop();
        self.set_selections(selections);
    }

    /// The word highlights of the primary selection (wordHighlighter.ts `_run`): none for a multi-line selection
    /// or one that reaches past the word at its start.
    pub fn refresh_highlights(&mut self) {
        // wordHighlighter.ts `createWordHighlighterIfPossible`: none for a model too large for tokenization.
        if self.document().too_large_for_tokenization {
            return;
        }
        let selection = self.selection();
        let (start, end) = (selection.start(), selection.end());
        let document = self.document();
        // A highlight command can run after another pane edits the shared model, before this cursor follows the edit.
        let word = document.lines.get(start.line).and_then(|text| {
            let pattern = document.word_pattern.as_deref().unwrap_or(&super::in_place_replace::DEFAULT_WORD_REGEXP);
            let range = super::smart_select::pattern_word_at(pattern, text, start.column).filter(|word| start.line == end.line && word.start <= start.column && end.column <= word.end)?;
            Some(text.chars().skip(range.start).take(range.len()).collect::<String>())
        });
        drop(document);
        let Some(word) = word else {
            self.highlights = Vec::new();
            return;
        };
        let version = self.text_model().version_id;
        if let Some((_, _, found)) = self.word_query.as_ref().filter(|(queried, queried_word, _)| *queried == version && *queried_word == word) {
            self.highlights = found.clone();
            return;
        }
        let found = super::word_occurrences(&self.document().lines, &word);
        self.highlights = found.clone();
        self.word_query = Some((version, word, found));
    }

    /// `getPlainTextToCopy`: each selection in document order; with `emptySelectionClipboard` an empty one
    /// as its whole line with the line break, once per line. Several pieces also travel apart as
    /// `multicursorText`; `isFromEmptySelection` holds for one empty cursor only, `isBlock` for a column selection.
    pub fn copy_text(&self, empty_selection_clipboard: bool) -> Copied {
        let document = self.document();
        let lines = &document.lines;
        let eol = document.eol;
        let mut selections = self.selections.clone();
        selections.sort_by_key(|selection| (selection.start(), selection.end()));
        let whole_lines = empty_selection_clipboard && selections.iter().any(Selection::is_empty);
        let mut pieces = Vec::new();
        let mut previous_line = None;
        for selection in selections {
            let line = selection.start().line;
            if !selection.is_empty() {
                pieces.push(text_between(lines, selection.start(), selection.end()).replace('\n', eol));
            } else if whole_lines && previous_line != Some(line) {
                pieces.push(format!("{}{eol}", lines[line]));
            }
            previous_line = Some(line);
        }
        let from_empty_selection = empty_selection_clipboard && self.selections.len() == 1 && self.selection().is_empty();
        let multicursor_text = (pieces.len() > 1).then(|| pieces.clone());
        Copied { text: pieces.join(eol), from_empty_selection, is_block: self.is_column_selection(), multicursor_text }
    }

    /// `type`: text replaces every selection. Spaces and other text group into undo steps as upstream does.
    pub fn type_text(&mut self, text: &str) -> Option<ContentChanged> {
        self.type_replacing(text, 0, 0, "type")
    }

    /// `compositionType`: at every empty cursor the text replaces `previous` chars before it and `next`
    /// after it, as IME composition does with its marked text; a selection is replaced whole.
    pub fn type_replacing(&mut self, text: &str, previous: usize, next: usize, kind: &'static str) -> Option<ContentChanged> {
        let line_len = |line| cursor::line_len(&self.document().lines, line);
        let ranges: Vec<_> = self
            .selections
            .iter()
            .map(|selection| {
                let (mut start, mut end) = (selection.start(), selection.end());
                if selection.is_empty() {
                    start.column = start.column.saturating_sub(previous);
                    end.column = (end.column + next).min(line_len(end.line));
                }
                (start, end)
            })
            .collect();
        self.type_into(text, ranges, kind)
    }

    /// `SimpleCharacterTypeOperation` in overtype input mode (`ReplaceOvertypeCommand`): the text also replaces as many
    /// chars after each selection, up to its line's end.
    pub fn type_overtyping(&mut self, text: &str) -> Option<ContentChanged> {
        let text = normalize_line_breaks(text);
        let ranges = self.selections.iter().map(|selection| (selection.start(), overtype_end(&self.document().lines, *selection, &text))).collect();
        self.type_into(&text, ranges, "type")
    }

    /// `CompositionEndOvertypeOperation`: in overtype input mode the text an IME composed then removes as many chars
    /// after each cursor, up to its line's end.
    pub fn overtype_composed(&mut self, composed: &str) -> Option<ContentChanged> {
        let count = composed.chars().count();
        let document = self.document();
        let lines = &document.lines;
        let edits = self.each_cursor(|selection| {
            let head = selection.head;
            let end = Position::new(head.line, (head.column + count).min(cursor::line_len(lines, head.line)));
            CursorEdit::replace(head, end, String::new(), head)
        });
        drop(document);
        self.apply_cursor_edits(edits, TYPED)
    }

    /// The typed text replaces `ranges`, one per selection; spaces and other text group into undo steps as upstream does.
    pub(super) fn type_into(&mut self, text: &str, ranges: Vec<(Position, Position)>, kind: &'static str) -> Option<ContentChanged> {
        let text = normalize_line_breaks(text);
        let last_kind = self.text_model().history.last_kind;
        let typing = match text.as_str() {
            " " if last_kind.is_space() => EditKind::TypingConsecutiveSpace,
            " " => EditKind::TypingFirstSpace,
            _ => EditKind::TypingOther,
        };
        if stop_between(last_kind, typing) {
            self.push_undo_stop();
        }
        let edits = ranges.into_iter().map(|(start, end)| CursorEdit::replace(start, end, text.clone(), end_of(start, &text))).collect();
        let change = self.apply_cursor_edits(edits, EditReason::Cursor { kind, detailed_source: "keyboard" });
        self.text_model_mut().history.last_kind = typing;
        change
    }

    /// `type` from the keyboard: `typeWithInterceptors` per char, so a line break goes through Enter, a char
    /// the indentation rules outdent reindents its line, and a closing bracket takes its opening line's indent.
    /// Each char is its own model change, as upstream.
    pub fn type_keyboard(&mut self, text: &str, auto: AutoIndent, overtype: bool) -> Vec<ContentChanged> {
        normalize_line_breaks(text).chars().flat_map(|ch| self.type_with_interceptors(ch, auto, overtype)).collect()
    }

    /// `typeWithInterceptors` for one char.
    fn type_with_interceptors(&mut self, ch: char, auto: AutoIndent, overtype: bool) -> Vec<ContentChanged> {
        if ch == '\n' {
            return self.enter(auto).into_iter().collect();
        }
        if let Some(changes) = self.auto_indent_type(ch, auto).or_else(|| self.auto_closing_overtype(ch, auto)).or_else(|| self.auto_closing_open_type(ch, auto)).or_else(|| self.surround_selection(ch, auto)) {
            return changes;
        }
        let text = ch.to_string();
        let change = match self.electric_type(&text, auto) {
            Some(change) => change,
            None if overtype => self.type_overtyping(&text),
            None => self.type_text(&text),
        };
        change.into_iter().collect()
    }

    /// `AutoIndentOperation`: typing `ch` reindents every cursor's line, and auto-closes as
    /// `TypeWithIndentationAndAutoClosingCommand`, or `None` when one keeps its indentation.
    fn auto_indent_type(&mut self, ch: char, auto: AutoIndent) -> Option<Vec<ContentChanged>> {
        let document = self.document();
        let model = auto.model(&document);
        let mut edits = Vec::new();
        for selection in &self.selections {
            let (start, end, text, caret) = model.type_edit(selection.start(), selection.end(), &ch.to_string())?;
            edits.push(CursorEdit::replace(start, end, text, caret));
        }
        drop(document);
        if let Some((open, close)) = self.auto_closing_pair(ch, auto) {
            return Some(self.type_and_auto_close(edits, &open, &close));
        }
        self.push_undo_stop();
        let change = self.apply_cursor_edits(edits, TYPED);
        self.text_model_mut().history.last_kind = EditKind::TypingOther;
        Some(change.into_iter().collect())
    }

    /// `InterceptorElectricCharOperation`, for one cursor only: an undo stop after the reindented line.
    fn electric_type(&mut self, ch: &str, auto: AutoIndent) -> Option<Option<ContentChanged>> {
        let [selection] = self.selections[..] else { return None };
        if !selection.is_empty() {
            return None;
        }
        let (start, end, text, caret) = auto.model(&*self.document()).electric_edit(selection.head, ch)?;
        let change = self.apply_cursor_edits(vec![CursorEdit::replace(start, end, text, caret)], TYPED);
        self.push_undo_stop();
        self.text_model_mut().history.last_kind = EditKind::TypingOther;
        Some(change)
    }

    /// `EnterOperation`: a line break at each cursor, indented by the language's onEnter and indentation rules.
    pub fn enter(&mut self, auto: AutoIndent) -> Option<ContentChanged> {
        self.push_undo_stop();
        let document = self.document();
        let model = auto.model(&document);
        let edits = self.each_cursor(|selection| {
            let (start, end, text, caret) = model.enter_edit(selection.start(), selection.end());
            CursorEdit::replace(start, end, text, caret)
        });
        drop(document);
        let change = self.apply_cursor_edits(edits, TYPED);
        self.text_model_mut().history.last_kind = EditKind::TypingOther;
        change
    }

    /// `TypeOperations.lineBreakInsert`: the line break of `enter` with each cursor kept before it.
    pub fn line_break_insert(&mut self, auto: AutoIndent) -> Option<ContentChanged> {
        self.push_undo_stop();
        let document = self.document();
        let model = auto.model(&document);
        let edits = self.each_cursor(|selection| {
            let (start, end, text, _) = model.enter_edit(selection.start(), selection.end());
            CursorEdit::replace(start, end, text, start)
        });
        drop(document);
        self.apply_cursor_edits(edits, command("lineBreakInsert"))
    }

    /// `deleteLeft`: with every cursor between an auto-closing pair's open and its close, both go.
    pub fn delete_left(&mut self, auto_closing: &AutoClosing) -> Option<ContentChanged> {
        let auto_closed = self.auto_closed_characters();
        let pair_delete = self.selections.iter().all(|&selection| word_operations::is_auto_closing_pair_delete(auto_closing, &auto_closed, &self.document().lines, selection));
        if pair_delete {
            let edits = self.each_cursor(|selection| {
                let head = selection.head;
                let open = Position::new(head.line, head.column - 1);
                CursorEdit::replace(open, Position::new(head.line, head.column + 1), String::new(), open)
            });
            self.push_undo_stop();
            let change = self.apply_cursor_edits(edits, command("deleteLeft"));
            self.text_model_mut().history.last_kind = EditKind::DeletingLeft;
            return change;
        }
        let indentation = self.document().indentation;
        self.delete(|lines, selection| cursor::delete_left_range(lines, selection, indentation), Some(EditKind::DeletingLeft), command("deleteLeft"))
    }

    pub fn delete_right(&mut self) -> Option<ContentChanged> {
        self.delete(cursor::delete_right_range, Some(EditKind::DeletingRight), command("deleteRight"))
    }

    /// wordOperations.ts and wordPartOperations.ts `DeleteWordCommand`s: each cursor's range of `word_delete`,
    /// or nothing at the document edge, between undo stops.
    pub fn delete_word(&mut self, classifier: &WordClassifier, auto_closing: &AutoClosing, word_delete: WordDelete, id: &'static str) -> Option<ContentChanged> {
        let auto_closed = self.auto_closed_characters();
        let range = |lines: &[String], selection: Selection| {
            let ctx = DeleteWordContext { classifier, lines, selection, whitespace_heuristics: word_delete.whitespace_heuristics, auto_closing, auto_closed: &auto_closed };
            let range = match word_delete.kind {
                WordDeleteKind::Left(navigation) => word_operations::delete_word_left(&ctx, navigation),
                WordDeleteKind::Right(navigation) => word_operations::delete_word_right(&ctx, navigation),
                WordDeleteKind::PartLeft => word_operations::delete_word_part_left(&ctx),
                WordDeleteKind::PartRight => Some(word_operations::delete_word_part_right(&ctx)),
            };
            range.unwrap_or((selection.head, selection.head))
        };
        self.delete(range, None, command(id))
    }

    /// wordOperations.ts `DeleteInsideWord` (Delete Word).
    pub fn delete_inside_word(&mut self, classifier: &WordClassifier, only_word: bool) -> Option<ContentChanged> {
        self.delete(|lines, selection| word_operations::delete_inside_word(classifier, lines, selection, only_word), None, command("deleteInsideWord"))
    }

    /// Deletes each cursor's range. Consecutive char deletes (`kind`) in one direction undo together
    /// until one crosses a line break; the other deletes are undo steps of their own.
    fn delete(&mut self, range: impl Fn(&[String], Selection) -> (Position, Position), kind: Option<EditKind>, reason: EditReason) -> Option<ContentChanged> {
        let document = self.document();
        let lines = &document.lines;
        let edits = self.each_cursor(|selection| {
            let (start, end) = range(lines, selection);
            CursorEdit::replace(start, end, String::new(), start)
        });
        drop(document);
        let Some(kind) = kind else { return self.apply_between_stops(edits, reason) };
        let crosses_line = edits.iter().any(|edit| edit.replaces[0].start.line != edit.replaces[0].end.line);
        if self.text_model().history.last_kind != kind || crosses_line {
            self.push_undo_stop();
        }
        let change = self.apply_cursor_edits(edits, reason);
        self.text_model_mut().history.last_kind = kind;
        change
    }

    /// `TabOperation.getCommands` per cursor: a blank line takes the indentation the language's rules give it,
    /// an empty or in-line selection jumps to the next indent stop, a selection over whole lines indents them.
    pub fn tab(&mut self, auto: AutoIndent) -> Option<ContentChanged> {
        let document = self.document();
        let lines = &document.lines;
        let indentation = document.indentation;
        let model = auto.model(&document);
        let edits = self.each_cursor(|selection| {
            let (start, end) = (selection.start(), selection.end());
            let whole_lines = start.line != end.line || (start.column == 0 && end.column == cursor::line_len(lines, end.line));
            if !selection.is_empty() && whole_lines {
                return shift_edit(&model, selection, false);
            }
            let line = &lines[start.line];
            if selection.is_empty() && line.chars().all(|c| c == ' ' || c == '\t') {
                let indent = cursor::normalize_indentation(&model.tab_indent(start.line).unwrap_or_else(|| "\t".into()), indentation);
                if !line.starts_with(&indent) {
                    let line_start = Position::new(start.line, 0);
                    let caret = end_of(line_start, &indent);
                    return CursorEdit::replace(line_start, Position::new(start.line, cursor::line_len(lines, start.line)), indent, caret);
                }
            }
            let text = cursor::tab_text(line, start.column, indentation);
            let caret = end_of(start, &text);
            CursorEdit::replace(start, end, text, caret)
        });
        drop(document);
        self.apply_between_stops(edits, command("tab"))
    }

    /// Shift+Tab: `ShiftCommand` unshift over each cursor's lines.
    pub fn outdent(&mut self, auto: AutoIndent) -> Option<ContentChanged> {
        self.shift(true, auto, command("outdent"))
    }

    /// `editor.action.indentLines` / `outdentLines`: `ShiftCommand` over each cursor's lines.
    pub fn shift(&mut self, unshift: bool, auto: AutoIndent, reason: EditReason) -> Option<ContentChanged> {
        let document = self.document();
        let model = auto.model(&document);
        let edits = self.each_cursor(|selection| shift_edit(&model, selection, unshift));
        drop(document);
        self.apply_between_stops(edits, reason)
    }

    /// `PasteOperation.getEdits`: text replaces each selection. A column block copy at one cursor pastes as a
    /// block with `spread`. A whole line copied from an empty selection goes in above each empty cursor
    /// (`pasteOnNewLine`); with as many pieces as cursors, or with `spread` as many lines, each cursor gets one.
    /// With `overtype` (overtype input mode and `editor.overtypeOnPaste`) the text also replaces as many chars
    /// after the selection.
    pub fn paste(&mut self, pasted: Pasted, spread: bool, overtype: bool) -> Option<ContentChanged> {
        let Pasted { text, paste_on_new_line, multicursor_text, is_block } = pasted;
        let reason = EditReason::Cursor { kind: "paste", detailed_source: "keyboard" };
        if is_block && spread && self.selections.len() == 1 {
            let rows: Vec<String> = normalize_line_breaks(text).split('\n').map(String::from).collect();
            let command = clipboard::column_selection_paste(&self.document().lines, self.selection(), &rows, self.document().indentation.tab_size, overtype);
            self.push_undo_stop();
            let change = self.execute_commands(vec![command], reason);
            self.push_undo_stop();
            return change;
        }
        let text = normalize_line_breaks(text);
        if let Some(pieces) = self.distributed_paste(&text, paste_on_new_line, multicursor_text, spread) {
            let mut order: Vec<usize> = (0..self.selections.len()).collect();
            order.sort_by_key(|&index| (self.selections[index].start(), self.selections[index].end()));
            let mut edits = vec![CursorEdit::new(Vec::new(), Selection::default()); order.len()];
            for (index, piece) in order.into_iter().zip(pieces) {
                let selection = self.selections[index];
                let end = if overtype { overtype_end(&self.document().lines, selection, &piece) } else { selection.end() };
                edits[index] = CursorEdit::replace(selection.start(), end, piece.clone(), end_of(selection.start(), &piece));
            }
            return self.apply_between_stops(edits, reason);
        }
        // `_simplePaste`: one non-empty selection turns `pasteOnNewLine` off for the cursors after it.
        let mut on_new_line = paste_on_new_line && !text.is_empty() && text.find('\n') == Some(text.len() - 1);
        let mut edits = Vec::new();
        for &selection in &self.selections {
            on_new_line &= selection.is_empty();
            let head = selection.head;
            if on_new_line {
                let start = Position::new(head.line, 0);
                edits.push(CursorEdit::replace(start, start, text.clone(), Position::new(head.line + 1, head.column)));
                continue;
            }
            let end = if overtype { overtype_end(&self.document().lines, selection, &text) } else { selection.end() };
            edits.push(CursorEdit::replace(selection.start(), end, text.clone(), end_of(selection.start(), &text)));
        }
        self.apply_between_stops(edits, reason)
    }

    /// `_distributePasteToCursors`.
    fn distributed_paste(&self, text: &str, paste_on_new_line: bool, multicursor_text: Option<&[String]>, spread: bool) -> Option<Vec<String>> {
        let count = self.selections.len();
        if count == 1 {
            return None;
        }
        if let Some(pieces) = multicursor_text.filter(|pieces| pieces.len() == count) {
            return Some(pieces.iter().map(|piece| normalize_line_breaks(piece)).collect());
        }
        if paste_on_new_line || !spread {
            return None;
        }
        let lines: Vec<String> = text.strip_suffix('\n').unwrap_or(text).split('\n').map(String::from).collect();
        (lines.len() == count).then_some(lines)
    }

    /// `DeleteOperations.cut`: each selection; with `emptySelectionClipboard` an empty cursor's whole line with
    /// a line break next to it, the last line's break before it unless an earlier cut already reached that line.
    pub fn cut(&mut self, empty_selection_clipboard: bool) -> Option<ContentChanged> {
        let document = self.document();
        let lines = &document.lines;
        let mut order: Vec<usize> = (0..self.selections.len()).collect();
        order.sort_by_key(|&index| self.selections[index].start());
        let mut edits = vec![CursorEdit::new(Vec::new(), Selection::default()); order.len()];
        let mut last_cut_end_line = None;
        for index in order {
            let selection = self.selections[index];
            edits[index] = match (selection.is_empty(), empty_selection_clipboard) {
                (false, _) => CursorEdit::replace(selection.start(), selection.end(), String::new(), selection.start()),
                (true, false) => CursorEdit::new(Vec::new(), selection),
                (true, true) => {
                    let line = selection.head.line;
                    let (start, end) = if line + 1 < lines.len() {
                        (Position::new(line, 0), Position::new(line + 1, 0))
                    } else if line > 0 && last_cut_end_line != Some(line) {
                        (cursor::line_end(lines, Position::new(line - 1, 0)), cursor::line_end(lines, Position::new(line, 0)))
                    } else {
                        (Position::new(line, 0), cursor::line_end(lines, Position::new(line, 0)))
                    };
                    last_cut_end_line = Some(end.line);
                    match start == end {
                        true => CursorEdit::new(Vec::new(), selection),
                        false => CursorEdit::replace(start, end, String::new(), start),
                    }
                }
            };
        }
        drop(document);
        self.apply_between_stops(edits, EditReason::Cursor { kind: "cut", detailed_source: "keyboard" })
    }

    pub fn undo(&mut self) -> Option<ContentChanged> {
        self.undo_redo_own_element(Direction::Undo)
    }

    pub fn redo(&mut self) -> Option<ContentChanged> {
        self.undo_redo_own_element(Direction::Redo)
    }

    /// The undo/redo service's `undo(resource)` / `redo(resource)` for a caller without the workbench, which runs the
    /// elements that ask or span several resources.
    fn undo_redo_own_element(&mut self, direction: Direction) -> Option<ContentChanged> {
        let key = self.undo_key();
        let service = self.text_model().undo_redo.clone();
        let next = match direction {
            Direction::Undo => service.borrow_mut().undo(&key),
            Direction::Redo => service.borrow_mut().redo(&key),
        };
        let mut running = match next {
            Next::Done => return None,
            Next::Run(running) => running,
            _ => unreachable!("an element that asks first runs through the workbench"),
        };
        let UndoElement::Model(element) = &mut running.work else { unreachable!("the closest element of one model's stack is the model's own") };
        let change = self.apply_stack_element(element, direction);
        let next = service.borrow_mut().finish(running);
        assert!(matches!(next, Next::Done), "a model's own element has no group");
        change
    }

    /// `SingleModelEditStackElement.undo` / `redo` on this model (`_applyUndo` / `_applyRedo`); `None` for an element
    /// that changes neither the text nor the EOL.
    pub fn apply_stack_element(&mut self, element: &mut SingleModelEditStackElement, direction: Direction) -> Option<ContentChanged> {
        element.is_open = false;
        let was_dirty = self.is_dirty();
        let mut changes = Vec::new();
        let (alternative_version_id, selections) = match direction {
            Direction::Undo => {
                for edit in element.changes.iter().rev() {
                    changes.push(self.replace(edit.start, end_of(edit.start, &edit.inserted), &edit.removed));
                }
                (element.before_version_id, element.before_cursor_state.clone())
            }
            Direction::Redo => {
                for edit in &element.changes {
                    changes.push(self.replace(edit.start, end_of(edit.start, &edit.removed), &edit.inserted));
                }
                (element.after_version_id, element.after_cursor_state.clone())
            }
        };
        let eol = if direction == Direction::Undo { element.before_eol } else { element.after_eol };
        let eol_changed = std::mem::replace(&mut self.document_mut().eol, eol) != eol;
        self.text_model_mut().history.alternative_version_id = alternative_version_id;
        if changes.is_empty() && !eol_changed {
            return None;
        }
        let mut change = self.finish_undo_redo(changes, selections, direction == Direction::Undo, was_dirty);
        if change.changes.is_empty() {
            change.reason = EditReason::EolChange;
        }
        if direction == Direction::Undo {
            let mut model = self.text_model_mut();
            model.history.undone_version_id = model.version_id;
        }
        Some(change)
    }

    pub fn last_change_was_undo(&self) -> bool {
        self.text_model().history.undone_version_id == self.text_model().version_id
    }

    fn finish_undo_redo(&mut self, changes: Vec<ContentChange>, selections: Vec<Selection>, is_undoing: bool, was_dirty: bool) -> ContentChanged {
        self.text_model_mut().version_id += 1;
        // cursor.ts: a model change the cursor did not make resets the previous edit type.
        self.text_model_mut().history.last_kind = EditKind::Other;
        self.after_text_change(selections);
        ContentChanged { model: self.model.clone(), changes, version_id: self.text_model().version_id, is_undoing, is_redoing: !is_undoing, reason: EditReason::ApplyEdits, was_dirty }
    }

    /// The document as saving writes it: its EOL, in its encoding, with the BOM that encoding takes.
    pub fn saved_bytes(&self) -> Vec<u8> {
        let document = &self.document();
        files::encoding::encode(&document.lines.join(document.eol), &document.encoding, files::encoding::has_bom(&document.encoding))
    }

    /// `pushEOL`: the model takes the line ending of `EndOfLineSequence` (0 is LF), is dirty, and the change joins
    /// the model's open undo element or a new one (`EditStack.pushEOL`).
    pub fn push_eol(&mut self, sequence: u64) -> Option<ContentChanged> {
        let eol = if sequence == 1 { "\r\n" } else { "\n" };
        if self.document().eol == eol {
            return None;
        }
        let was_dirty = self.is_dirty();
        let selections = self.selections.clone();
        let before_eol = std::mem::replace(&mut self.document_mut().eol, eol);
        let version_id = {
            let mut model = self.text_model_mut();
            model.version_id += 1;
            model.version_id
        };
        self.push_edit_operation(Vec::new(), version_id, selections, before_eol);
        self.seen_version = version_id;
        Some(ContentChanged { model: self.model.clone(), changes: Vec::new(), version_id, is_undoing: false, is_redoing: false, reason: EditReason::EolChange, was_dirty })
    }

    pub fn mark_saved(&mut self) {
        let mut model = self.text_model_mut();
        model.history.saved_alternative_version_id = model.history.alternative_version_id;
    }

    /// The version a save marks clean once its write is done, so edits made while it writes stay dirty.
    pub fn alternative_version_id(&self) -> u32 {
        self.text_model().history.alternative_version_id
    }

    pub fn mark_saved_at(&mut self, alternative_version_id: u32) {
        self.text_model_mut().history.saved_alternative_version_id = alternative_version_id;
    }

    /// `codeEditorWidget.executeEdits`: each edit is a range, its text, and `forceMoveMarkers`. Without
    /// `end_selections` every selection follows the edits as the cursor's tracked range does.
    pub fn execute_edits(&mut self, edits: Vec<(Position, Position, String, bool)>, end_selections: Option<Vec<Selection>>, reason: EditReason) -> Option<ContentChanged> {
        // Cursor selections are tracked with `AlwaysGrowsWhenTypingAtEdges`: the start sticks to the character before it, the end does not.
        let end = match end_selections {
            Some(selections) => EndSelections::Given(selections),
            None => EndSelections::Tracked { selections: self.selections.iter().map(|&selection| (selection, [true, false])).collect(), collapse_grown_carets: true },
        };
        self.execute_tracked(edits, end, reason)
    }

    /// linkedEditing.ts `_syncRanges`: `popUndoStop`, the edits, and the previous edit type kept, so the edits join
    /// the typing's undo group and the typing after them still does.
    pub fn execute_edits_in_last_undo_group(&mut self, edits: Vec<(Position, Position, String, bool)>, reason: EditReason) -> Option<ContentChanged> {
        let key = self.undo_key();
        if let Some(element) = self.text_model().undo_redo.borrow_mut().last_element_mut(&key) {
            element.open();
        }
        let last_kind = self.text_model().history.last_kind;
        let change = self.execute_edits(edits, None, reason);
        self.text_model_mut().history.last_kind = last_kind;
        change
    }

    /// `executeCommand` of a command whose cursor state is `trackSelection` of the primary selection
    /// (replaceAllCommand.ts): the primary cursor alone stays.
    pub fn execute_edits_tracking_primary(&mut self, edits: Vec<(Position, Position, String)>, reason: EditReason) -> Option<ContentChanged> {
        self.execute_edits_tracking_primary_on_empty(edits, None, reason)
    }

    /// `execute_edits_tracking_primary` with `trackSelection`'s `trackPreviousOnEmpty`: whether an empty
    /// primary selection sticks to the character before it, else as at the line end.
    pub fn execute_edits_tracking_primary_on_empty(&mut self, edits: Vec<(Position, Position, String)>, track_previous_on_empty: Option<bool>, reason: EditReason) -> Option<ContentChanged> {
        let primary = self.selection();
        let sticks = match track_previous_on_empty.filter(|_| primary.is_empty()) {
            Some(previous) => [previous; 2],
            None => track_selection_sticks(&self.document().lines, primary),
        };
        let edits = edits.into_iter().map(|(start, end, text)| (start, end, text, false)).collect();
        self.execute_tracked(edits, EndSelections::Tracked { selections: vec![(primary, sticks)], collapse_grown_carets: false }, reason)
    }

    /// `CommandExecutor.executeCommands`: command `i` belongs to cursor `i`. A cursor whose edits overlap an
    /// earlier cursor's loses them and is removed; when the first cursor loses, nothing happens. A cursor without
    /// edits keeps its selection.
    pub fn execute_commands(&mut self, mut commands: Vec<Command>, reason: EditReason) -> Option<ContentChanged> {
        for command in &mut commands {
            command.edits.retain(|edit| !edit.is_noop());
        }
        if commands.iter().all(|command| command.edits.is_empty()) {
            return None;
        }
        let mut losers = losers(commands.iter().map(|command| command.edits.as_slice()));
        if losers.contains(&0) {
            return None;
        }
        for &loser in &losers {
            commands[loser].edits.clear();
        }
        let model = self.text_model();
        let eol = model.document.eol;
        let lines = &model.document.lines;
        let offset = |position| model.offset_at(position);
        let markers: Vec<Option<([usize; 2], [bool; 2])>> =
            commands.iter().map(|command| command.tracked.map(|selection| ([offset(selection.start()), offset(selection.end())], track_selection_sticks(lines, selection)))).collect();
        // `_getInverseEditRanges`: each edit's text in the new text, the edits taken by their start in the old one.
        let mut by_start: Vec<(usize, usize, usize, usize, usize)> = Vec::new();
        for (index, command) in commands.iter().enumerate() {
            for (minor, edit) in command.edits.iter().enumerate() {
                by_start.push((offset(edit.start), offset(edit.end), edit.text.replace('\n', eol).encode_utf16().count(), index, minor));
            }
        }
        by_start.sort_by_key(|&(start, end, ..)| (start, end));
        let mut inverse: Vec<(usize, usize, usize, usize)> = Vec::new();
        let mut delta = 0isize;
        for (start, end, inserted, index, minor) in by_start {
            let new_start = (start as isize + delta) as usize;
            inverse.push((index, minor, new_start, new_start + inserted));
            delta += inserted as isize - (end - start) as isize;
        }
        inverse.sort_by_key(|&(index, minor, ..)| (index, minor));
        // Edits at one position apply last to first, so the first one's text ends up first.
        let replaces: Vec<Replace> = commands.iter().flat_map(|command| command.edits.iter().cloned()).rev().collect();
        let before = self.selections.clone();
        drop(model);
        let change = self.apply(replaces, before.clone(), reason)?;
        let model = self.text_model();
        let position = |offset| model.position_at(offset);
        let mut selections = Vec::new();
        for (index, (command, marker)) in commands.into_iter().zip(markers).enumerate() {
            if command.edits.is_empty() {
                selections.push(before[index]);
                continue;
            }
            let tracked = command.tracked.zip(marker).map(|(selection, ([mut start, mut end], [start_sticks, end_sticks]))| {
                for change in &change.changes {
                    let (from, to, inserted) = (change.range_offset, change.range_offset + change.range_length, change.text.encode_utf16().count());
                    start = accept_edit(start, start_sticks, from, to, inserted, false);
                    end = accept_edit(end, end_sticks, from, to, inserted, false);
                }
                let (start, end) = (position(start), position(end));
                if selection.head < selection.anchor { Selection { anchor: end, head: start } } else { Selection { anchor: start, head: end } }
            });
            let ranges: Vec<(Position, Position)> = inverse.iter().filter(|edit| edit.0 == index).map(|&(_, _, start, end)| (position(start), position(end))).collect();
            selections.push((command.cursor_state)(tracked, &ranges));
        }
        losers.sort_unstable_by(|a, b| b.cmp(a));
        for loser in losers {
            selections.remove(loser);
        }
        drop(model);
        self.after_text_change(selections);
        self.set_after_cursor_state();
        Some(change)
    }

    fn execute_tracked(&mut self, edits: Vec<(Position, Position, String, bool)>, end: EndSelections, reason: EditReason) -> Option<ContentChanged> {
        let mut edits: Vec<_> = edits.into_iter().filter(|(start, end, text, _)| start != end || !text.is_empty()).collect();
        // Edits at one position apply last to first, so the first one's text ends up first (`_doApplyEdits` sorts ties by sortIndex).
        edits.reverse();
        edits.sort_by_key(|edit| std::cmp::Reverse(edit.0));
        let model = self.text_model();
        let tracked: &[(Selection, [bool; 2])] = match &end {
            EndSelections::Given(_) => &[],
            EndSelections::Tracked { selections, .. } => selections,
        };
        let markers: Vec<[usize; 2]> = tracked.iter().map(|(selection, _)| [model.offset_at(selection.start()), model.offset_at(selection.end())]).collect();
        let force_moves: Vec<bool> = edits.iter().map(|edit| edit.3).collect();
        let replaces = edits.into_iter().map(|(start, end, text, _)| Replace { start, end, text: normalize_line_breaks(&text) }).collect();
        drop(model);
        let change = self.apply(replaces, self.selections.clone(), reason)?;
        let model = self.text_model();
        let selections = match end {
            // `Cursor.setStates` validates the computed states, so a cursor past the deleted lines lands on the last.
            EndSelections::Given(selections) => selections
                .into_iter()
                .map(|selection| Selection { anchor: valid_position(&model.document.lines, selection.anchor), head: valid_position(&model.document.lines, selection.head) })
                .collect(),
            EndSelections::Tracked { selections: tracked, collapse_grown_carets } => tracked
                .iter()
                .zip(markers)
                .map(|(&(selection, [start_sticks, end_sticks]), [mut start, mut end])| {
                    for (change, &force_move) in change.changes.iter().zip(&force_moves) {
                        let (from, to, inserted) = (change.range_offset, change.range_offset + change.range_length, change.text.encode_utf16().count());
                        start = accept_edit(start, start_sticks, from, to, inserted, force_move);
                        end = accept_edit(end, end_sticks, from, to, inserted, force_move);
                    }
                    let (mut start, end) = (model.position_at(start), model.position_at(end));
                    // `readSelectionFromMarkers`: a caret whose range grew does not select the text.
                    if collapse_grown_carets && selection.is_empty() {
                        start = end;
                    }
                    if selection.head < selection.anchor { Selection { anchor: end, head: start } } else { Selection { anchor: start, head: end } }
                })
                .collect(),
        };
        drop(model);
        self.after_text_change(selections);
        self.set_after_cursor_state();
        Some(change)
    }

    /// The cursors the commands computed end the element the edit just joined (`afterCursorState`).
    fn set_after_cursor_state(&mut self) {
        let (key, uri) = (self.undo_key(), self.document().uri_string());
        let service = self.text_model().undo_redo.clone();
        let mut service = service.borrow_mut();
        let element = service.last_element_mut(&key).and_then(|element| element.append_target(&uri)).expect("the edit just joined an open element");
        element.after_cursor_state = self.selections.clone();
    }

    /// One edit per cursor, in the order of `selections`.
    pub fn each_cursor(&self, edit: impl Fn(Selection) -> CursorEdit) -> Vec<CursorEdit> {
        self.selections.iter().map(|&selection| edit(selection)).collect()
    }

    pub fn apply_between_stops(&mut self, edits: Vec<CursorEdit>, reason: EditReason) -> Option<ContentChanged> {
        self.push_undo_stop();
        let change = self.apply_cursor_edits(edits, reason);
        self.push_undo_stop();
        change
    }

    /// `_executeEditOperation`: the edits of every cursor as one model change. Cursors whose edits overlap
    /// an other cursor's lose them, the later cursor first (`_getLoserCursorMap`), and keep their selection.
    pub fn apply_cursor_edits(&mut self, mut edits: Vec<CursorEdit>, reason: EditReason) -> Option<ContentChanged> {
        for (edit, selection) in edits.iter_mut().zip(&self.selections) {
            edit.replaces.retain(|replace| !replace.is_noop());
            if edit.replaces.is_empty() {
                edit.after = *selection;
            }
        }
        for loser in losers(edits.iter().map(|edit| edit.replaces.as_slice())) {
            edits[loser] = CursorEdit::new(Vec::new(), self.selections[loser]);
        }
        let selections = selections_after(&edits, &self.selections);
        let replaces = edits.into_iter().flat_map(|edit| edit.replaces).collect();
        self.apply(replaces, selections, reason)
    }

    /// Applies the replaces end to beginning, so each range still holds, as one model change event
    /// added to the open undo group. Nothing happens when every replace is empty.
    fn apply(&mut self, mut replaces: Vec<Replace>, selections: Vec<Selection>, reason: EditReason) -> Option<ContentChanged> {
        replaces.retain(|replace| !replace.is_noop());
        self.text_model_mut().history.last_kind = EditKind::Other;
        if replaces.is_empty() {
            return None;
        }
        // pieceTreeTextBuffer.ts `_sortOpsAscending` by end, applied last first: of an insert and a delete at one
        // start, the delete goes first and the inserted text stays.
        replaces.sort_by_key(|replace| Reverse((replace.start, replace.end)));
        let was_dirty = self.is_dirty();
        let selections_before = self.selections.clone();
        let mut edits = Vec::new();
        let mut changes = Vec::new();
        for replace in replaces {
            let removed = text_between(&self.document().lines, replace.start, replace.end);
            changes.push(self.replace(replace.start, replace.end, &replace.text));
            edits.push(AppliedEdit { start: replace.start, removed, inserted: replace.text });
        }
        self.text_model_mut().version_id += 1;
        let version_id = self.text_model().version_id;
        self.after_text_change(selections);
        let eol = self.document().eol;
        self.push_edit_operation(edits, version_id, selections_before, eol);
        // Editing a preview editor pins it (editorGroupView.ts pins a preview editor once it is dirty).
        self.preview = false;
        Some(ContentChanged { model: self.model.clone(), changes, version_id, is_undoing: false, is_redoing: false, reason, was_dirty })
    }

    /// `EditStack.pushEditOperation`: the edits join the model's open element on the undo/redo service, or a new
    /// "Typing" element, which drops the stack's redo elements.
    fn push_edit_operation(&mut self, edits: Vec<AppliedEdit>, version_id: u32, selections_before: Vec<Selection>, eol_before: &'static str) {
        let key = self.undo_key();
        let (uri, scheme, path) = {
            let document = self.document();
            (document.uri_string(), document.scheme.clone(), document.path.clone())
        };
        let mut model = self.text_model_mut();
        let alternative_before = std::mem::replace(&mut model.history.alternative_version_id, version_id);
        let service = model.undo_redo.clone();
        let mut service = service.borrow_mut();
        if model.initial_undo_redo_snapshot.is_none() {
            model.initial_undo_redo_snapshot = Some(service.create_snapshot(&key));
        }
        drop(model);
        let eol = self.document().eol;
        if let Some(element) = service.last_element_mut(&key).and_then(|element| element.append_target(&uri)) {
            element.append(edits, eol, version_id, self.selections.clone());
            return;
        }
        let mut element = SingleModelEditStackElement::new(Self::undo_resource(&service, key, &uri, &scheme, path), alternative_before, eol_before, selections_before);
        element.append(edits, eol, version_id, self.selections.clone());
        service.push(super::edit_stack::TYPING_LABEL.into(), vec![element.resource()], 0, 0, false, UndoElement::Model(element));
    }

    /// The resource of the stack's last element when it is this model's, so the elements of a typing session share one.
    fn undo_resource(service: &crate::undo_redo::UndoRedoService<UndoElement>, key: String, uri: &str, scheme: &str, path: PathBuf) -> Rc<ModelResource> {
        match service.last_element(&key) {
            Some(UndoElement::Model(last)) if last.resource.uri == uri => last.resource.clone(),
            _ => ModelResource::new(key, scheme, path),
        }
    }

    /// Another editor of the shared model changed it: the cursors move with its edits as tracked ranges do
    /// (`_onModelContentChanged`), or clamp to the text when the log no longer reaches back. The folding regions
    /// move with the edits and wait for the update Delayer (`folding_stale`); without the log they are computed again.
    pub fn sync_with_model(&mut self) {
        let model = self.model.borrow();
        if self.seen_version == model.version_id {
            return;
        }
        let seen = self.seen_version;
        let version = model.version_id;
        let logged = model.edits.first().is_some_and(|(version, ..)| *version <= seen);
        let mut selections = self.selections.clone();
        for &(_, start, end, new_end, start_line_len) in model.edits.iter().filter(|(version, ..)| logged && *version >= seen) {
            self.folding.accept_edit(start, end, new_end, start_line_len);
            for selection in &mut selections {
                selection.anchor = folding::tracked(selection.anchor, start, end, new_end, false);
                selection.head = folding::tracked(selection.head, start, end, new_end, false);
            }
            for injection in &mut self.injected_text {
                injection.position = folding::tracked(injection.position, start, end, new_end, injection.at_range_start);
            }
            for decoration in &mut self.text_decorations {
                decoration.track(start, end, new_end);
            }
            for action in &mut self.auto_closed {
                action.track(start, end, new_end);
            }
        }
        let lines = &model.document.lines;
        let clamp = |position: Position| {
            let line = position.line.min(lines.len() - 1);
            Position::new(line, position.column.min(cursor::line_len(lines, line)))
        };
        for selection in &mut selections {
            *selection = Selection { anchor: clamp(selection.anchor), head: clamp(selection.head) };
        }
        for injection in &mut self.injected_text {
            injection.position = clamp(injection.position);
        }
        for decoration in &mut self.text_decorations {
            (decoration.start, decoration.end) = (clamp(decoration.start), clamp(decoration.end));
        }
        self.injected_text.sort_by_key(|injection| injection.position);
        super::decoration_types::place_decoration_content(&self.text_decorations, lines, &mut self.injected_text);
        self.hidden_text = super::decoration_types::hidden_text(&self.text_decorations, lines);
        self.word_wrap.lines_changed_elsewhere(lines, &self.injected_text);
        self.shaped_lines.borrow_mut().clear();
        drop(model);
        self.seen_version = version;
        self.selections = selections;
        cursor::normalize(&mut self.selections, &mut self.last_added);
        self.validate_auto_closed();
        self.leftovers.clear();
        self.highlights.clear();
        if !logged {
            return self.refresh_folding_ranges();
        }
        self.folding_stale = true;
        self.adjust_selections_to_folds();
    }

    /// Word highlights stop while the text changes: wordHighlighter.ts ignores non-explicit cursor changes.
    fn after_text_change(&mut self, selections: Vec<Selection>) {
        self.selections = selections;
        self.cursor_changed = true;
        self.clear_cursor_states();
        cursor::normalize(&mut self.selections, &mut self.last_added);
        self.validate_auto_closed();
        self.leftovers.clear();
        self.highlights.clear();
        let mut model = self.text_model_mut();
        let document = &model.document;
        let indentation = document.indentation;
        let guides = indent_guides(&document.lines, indentation.tab_size, indentation.indent_size(), document.off_side);
        model.guides = guides;
        drop(model);
        let version = self.text_model().version_id;
        self.seen_version = version;
        // folding.ts computes the regions again in its update Delayer (workbench `trigger_folding_model_changed`).
        self.adjust_selections_to_folds();
    }

    /// Replaces `start..end` with `text` in the lines and describes it in the text before it.
    fn replace(&mut self, start: Position, end: Position, text: &str) -> ContentChange {
        let mut model = self.model.borrow_mut();
        let version = model.version_id;
        let start_line_len = model.document.lines[start.line].chars().count();
        model.edits.push((version, start, end, end_of(start, text), start_line_len));
        if model.edits.len() > MAX_LOGGED_EDITS {
            model.edits.remove(0);
        }
        let eol = model.document.eol;
        let lines = &model.document.lines;
        let removed = text_between(lines, start, end);
        let start_column = utf16_column(&lines[start.line], start.column);
        let change = ContentChange {
            start_line: start.line + 1,
            start_column: start_column + 1,
            end_line: end.line + 1,
            end_column: utf16_column(&lines[end.line], end.column) + 1,
            range_offset: model.utf16_offsets.line_start(start.line, eol.len()) + start_column,
            range_length: removed.replace('\n', eol).encode_utf16().count(),
            text: text.replace('\n', eol),
        };
        self.folding.accept_edit(start, end, end_of(start, text), start_line_len);
        if let Some(anchor) = self.selection_anchor {
            self.selection_anchor = Some(anchor_select::anchor_after_edit(anchor, lines, start, end, text));
        }
        drop(model);
        self.track_markers(start, end, text);
        self.track_view_zones(start, end, text);
        self.track_injected_text(start, end, text);
        for action in &mut self.auto_closed {
            action.track(start, end, end_of(start, text));
        }
        if let Some(session) = self.snippet_session.as_mut() {
            session.track(start, end, text);
        }
        let mut model_guard = self.model.borrow_mut();
        let model = &mut *model_guard;
        let lines = &mut model.document.lines;
        let prefix: String = lines[start.line].chars().take(start.column).collect();
        let suffix: String = lines[end.line].chars().skip(end.column).collect();
        let start_byte = prefix.len();
        let joined = prefix + text + &suffix;
        model.utf16_offsets.replace(start.line..end.line + 1, joined.split('\n'));
        lines.splice(start.line..=end.line, joined.split('\n').map(String::from));
        drop(model_guard);
        self.track_text_decorations(start, end, end_of(start, text));
        let mut model = self.model.borrow_mut();
        let inserted = text.split('\n').count();
        self.shaped_lines.borrow_mut().lines_replaced(start.line, end.line, inserted);
        self.word_wrap.lines_replaced(&model.document.lines, start.line, end.line, inserted, &self.injected_text);
        let document = &mut model.document;
        document.tokens.accept_edit(&document.lines, start.line, start_byte, &removed, text);
        model.semantic_tokens.accept_edit(&change);
        change
    }
}

/// What copy puts on the clipboard (`ClipboardStoredMetadata`).
#[derive(Debug, PartialEq)]
pub struct Copied {
    pub text: String,
    pub from_empty_selection: bool,
    pub is_block: bool,
    pub multicursor_text: Option<Vec<String>>,
}

/// A paste's text and the clipboard metadata that came with it (`PastePayload`).
#[derive(Clone, Copy)]
pub struct Pasted<'a> {
    pub text: &'a str,
    pub paste_on_new_line: bool,
    pub multicursor_text: Option<&'a [String]>,
    pub is_block: bool,
}

/// `ShiftCommand`: every line of the selection moves one indent stop; a multi-line selection skips empty lines.
fn shift_edit(model: &Model, selection: Selection, unshift: bool) -> CursorEdit {
    let indent_empty = selection.start().line == selection.end().line;
    let mut replaces = Vec::new();
    let mut extra_spaces = 0;
    for line in cursor::shift_lines(selection) {
        extra_spaces = model.shift_extra_spaces(line, extra_spaces);
        let Some((indent_end, indent)) = cursor::shift_line_edit(&model.lines[line], model.indentation, unshift, indent_empty, extra_spaces) else { continue };
        replaces.push(Replace { start: Position::new(line, 0), end: Position::new(line, indent_end), text: indent });
    }
    let moved = |position: Position| match replaces.iter().find(|replace| replace.start.line == position.line) {
        // A selection over whole lines keeps starting at column 0.
        Some(_) if position.column == 0 && !selection.is_empty() => position,
        Some(replace) if position.column >= replace.end.column => Position::new(position.line, position.column - replace.end.column + replace.text.chars().count()),
        Some(replace) => Position::new(position.line, position.column.min(replace.text.chars().count())),
        None => position,
    };
    let after = Selection { anchor: moved(selection.anchor), head: moved(selection.head) };
    CursorEdit::new(replaces, after)
}

/// `_getLoserCursorMap`: with the edits sorted by their end, last first, an edit starting before the end
/// of the next one overlaps it; the cursor with the higher index loses all its edits.
fn losers<'a>(edits: impl Iterator<Item = &'a [Replace]>) -> Vec<usize> {
    let mut operations: Vec<(usize, Position, Position)> = edits.enumerate().flat_map(|(index, replaces)| replaces.iter().map(move |replace| (index, replace.start, replace.end))).collect();
    operations.sort_by_key(|&(_, start, end)| Reverse((end, start)));
    let mut losers = Vec::new();
    let mut at = 1;
    while at < operations.len() {
        let (previous, current) = (operations[at - 1], operations[at]);
        if previous.0 == current.0 || previous.1 >= current.2 {
            at += 1;
            continue;
        }
        let loser = previous.0.max(current.0);
        losers.push(loser);
        operations.retain(|operation| operation.0 != loser);
        at = at.saturating_sub(1).max(1);
    }
    losers
}

/// Each cursor's selection after all edits: its own edits are in `after`, and every edit of an other
/// cursor that starts before its own moves it.
pub fn selections_after(edits: &[CursorEdit], before: &[Selection]) -> Vec<Selection> {
    let mut all: Vec<(usize, &Replace)> = edits.iter().enumerate().flat_map(|(index, edit)| edit.replaces.iter().map(move |replace| (index, replace))).collect();
    all.sort_by_key(|edit| Reverse(edit.1.start));
    edits
        .iter()
        .enumerate()
        .map(|(index, edit)| {
            let own_start = edit.replaces.iter().map(|replace| replace.start).min().unwrap_or(before[index].start());
            let mut after = edit.after;
            for (_, replace) in all.iter().filter(|(other, replace)| *other != index && replace.start < own_start) {
                after = Selection { anchor: shifted(after.anchor, replace), head: shifted(after.head, replace) };
            }
            after
        })
        .collect()
}

/// Where a position at or after `replace` goes once it is applied.
fn shifted(position: Position, replace: &Replace) -> Position {
    let new_end = end_of(replace.start, &replace.text);
    if position < replace.end {
        return new_end;
    }
    if position.line == replace.end.line {
        return Position::new(new_end.line, new_end.column + position.column - replace.end.column);
    }
    Position::new(position.line + new_end.line - replace.end.line, position.column)
}

/// A decoration's model offsets through a change, with the default `AlwaysGrowsWhenTypingAtEdges`.
pub(super) fn track_decoration([mut start, mut end]: [usize; 2], change: &ContentChanged) -> [usize; 2] {
    for change in &change.changes {
        let (from, to, inserted) = (change.range_offset, change.range_offset + change.range_length, change.text.encode_utf16().count());
        start = accept_edit(start, true, from, to, inserted, false);
        end = accept_edit(end, false, from, to, inserted, false);
    }
    [start, end]
}

/// `ICommand`'s `trackSelection` stickiness as whether the start and the end stick to the character before
/// them: a caret keeps to the text before it at the end of its line, else to the text after it; a selection
/// never grows (`NeverGrowsWhenTypingAtEdges`).
fn track_selection_sticks(lines: &[String], selection: Selection) -> [bool; 2] {
    match selection.is_empty() {
        true => [selection.head.column == cursor::line_len(lines, selection.head.line); 2],
        false => [false, true],
    }
}

/// The selections after `execute_tracked`: given, or each one tracked through the edits with whether its
/// start and end stick to the character before them.
enum EndSelections {
    Given(Vec<Selection>),
    Tracked { selections: Vec<(Selection, [bool; 2])>, collapse_grown_carets: bool },
}

/// intervalTree.ts `nodeAcceptEdit` for one marker: where an offset goes when `start..end` becomes `inserted` code units.
fn accept_edit(marker: usize, stick_to_previous: bool, start: usize, end: usize, inserted: usize, force_move: bool) -> usize {
    #[derive(PartialEq)]
    enum Move {
        MarkerDefined,
        Forced,
        ForcedStay,
    }
    let stays_before = |check: usize, semantics: Move| match marker.cmp(&check) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => match semantics {
            Move::Forced => false,
            Move::ForcedStay => true,
            Move::MarkerDefined => stick_to_previous,
        },
    };
    let deleted = end - start;
    let common = deleted.min(inserted);
    let semantics = if force_move { Move::Forced } else if deleted > 0 { Move::ForcedStay } else { Move::MarkerDefined };
    if stays_before(start, semantics) {
        return marker;
    }
    if common > 0 && !force_move && stays_before(start + common, if deleted > inserted { Move::ForcedStay } else { Move::MarkerDefined }) {
        return marker;
    }
    if stays_before(end, if force_move { Move::Forced } else { Move::MarkerDefined }) {
        return start + inserted;
    }
    (marker + inserted).saturating_sub(deleted)
}

/// The model offset of a position: UTF-16 code units, each line break counted as the document's EOL.
pub(super) fn document_offset(lines: &[String], eol_len: usize, position: Position) -> usize {
    lines[..position.line].iter().map(|line| line.encode_utf16().count() + eol_len).sum::<usize>() + utf16_column(&lines[position.line], position.column)
}

pub(super) fn document_position(lines: &[String], eol_len: usize, mut offset: usize) -> Position {
    for (index, line) in lines.iter().enumerate() {
        let length = line.encode_utf16().count();
        if offset <= length || index == lines.len() - 1 {
            return Position::new(index, char_column(line, offset.min(length)));
        }
        offset -= length + eol_len;
    }
    unreachable!("a document has at least one line")
}

/// The char column at a UTF-16 column; one inside a surrogate pair lands after the pair.
pub fn char_column(line: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, c) in line.chars().enumerate() {
        if units >= utf16 {
            return index;
        }
        units += c.len_utf16();
    }
    line.chars().count()
}

pub fn utf16_column(line: &str, column: usize) -> usize {
    line.chars().take(column).map(char::len_utf16).sum()
}

/// `TextModel.validatePosition`: a line past the document becomes the end of the last line.
pub fn valid_position(lines: &[String], position: Position) -> Position {
    if position.line >= lines.len() {
        return cursor::last_position(lines);
    }
    Position::new(position.line, position.column.min(cursor::line_len(lines, position.line)))
}

/// The text from `start` to `end`, lines joined by "\n".
pub fn text_between(lines: &[String], start: Position, end: Position) -> String {
    if start.line == end.line {
        return lines[start.line].chars().skip(start.column).take(end.column - start.column).collect();
    }
    let mut text: String = lines[start.line].chars().skip(start.column).collect();
    for line in &lines[start.line + 1..end.line] {
        text.push('\n');
        text.push_str(line);
    }
    text.push('\n');
    text.extend(lines[end.line].chars().take(end.column));
    text
}

/// Where text inserted at `start` ends.
/// replaceCommand.ts `ReplaceOvertypeCommand`: the selection's end moved past as many chars as `text` has (one
/// fewer for a selection), never past its line's end.
pub(super) fn overtype_end(lines: &[String], selection: Selection, text: &str) -> Position {
    let end = selection.end();
    let delta = (text.chars().count() + usize::from(selection.is_empty())).saturating_sub(1);
    Position::new(end.line, (end.column + delta).min(cursor::line_len(lines, end.line)))
}

pub fn end_of(start: Position, text: &str) -> Position {
    match text.rsplit_once('\n') {
        Some((before, last)) => Position::new(start.line + before.matches('\n').count() + 1, last.chars().count()),
        None => Position::new(start.line, start.column + text.chars().count()),
    }
}

/// Pasted and typed text may hold CRLF or CR; the model stores lines.
fn normalize_line_breaks(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::editor::auto_indent::Strategy;
    use crate::editor::{EditorGroup, Indentation, TextDocument};
    use crate::languages::Languages;
    use std::path::PathBuf;

    /// `TestLanguageConfigurationService` with no language registered.
    pub(in crate::editor) fn no_rules(strategy: Strategy) -> AutoIndent<'static> {
        AutoIndent { languages: Box::leak(Box::new(Languages::new(&[]))), strategy, closing: Default::default() }
    }

    #[test]
    fn executed_edits_carry_the_selection_as_its_tracked_range() {
        let api = EditReason::Unknown("MainThreadTextEditor");
        // TextEditorEdit.insert forces markers to move: the caret ends after the text.
        let mut inserted = editor("", "\n");
        inserted.execute_edits(vec![(Position::new(0, 0), Position::new(0, 0), "Hello".into(), true)], None, api);
        assert_eq!(inserted.selection(), Selection::caret(Position::new(0, 5)));
        // A replace at the caret grows its tracked range over the new text; `readSelectionFromMarkers` collapses it to the end.
        let mut replaced = editor("ab\ncd", "\r\n");
        replaced.move_to(Position::new(1, 1), false);
        replaced.execute_edits(vec![(Position::new(1, 1), Position::new(1, 1), "x\ny".into(), false)], None, api);
        assert_eq!(replaced.selection(), Selection::caret(Position::new(2, 1)));
        // Text deleted around the selection collapses it to the deletion's start; edits after it leave it alone.
        let mut deleted = editor("one two three", "\n");
        deleted.move_to(Position::new(0, 5), false);
        deleted.move_to(Position::new(0, 6), true);
        let edits = vec![(Position::new(0, 4), Position::new(0, 8), String::new(), false), (Position::new(0, 8), Position::new(0, 13), "3".into(), false)];
        deleted.execute_edits(edits, None, api);
        assert_eq!((deleted.document().lines[0].as_str(), deleted.selection()), ("one 3", Selection::caret(Position::new(0, 4))));
    }

    #[test]
    fn edits_at_one_position_insert_in_their_order() {
        // workspace.test.ts #80688: two inserts at 0,0 in one edit read 'import1;import2;'.
        let mut model = editor("", "\n");
        let at_start = |text: &str| (Position::new(0, 0), Position::new(0, 0), text.to_string(), true);
        model.execute_edits(vec![at_start("import1;"), at_start("import2;")], None, EditReason::ApplyEdits);
        assert_eq!(model.document().lines, ["import1;import2;"]);
    }

    #[test]
    fn push_eol_changes_the_line_ending_and_dirties_the_model() {
        let mut model = editor("foo\nbar", "\n");
        assert!(model.push_eol(0).is_none());
        let change = model.push_eol(1).expect("LF to CRLF");
        assert_eq!((change.version_id, change.changes.len(), model.document().eol, model.is_dirty()), (2, 0, "\r\n", true));
        // `EditStack.pushEOL`: the change is an undo element of its own.
        let undone = model.undo().expect("the EOL change is on the undo stack");
        assert_eq!((undone.reason, undone.is_undoing, model.document().eol, model.is_dirty()), (EditReason::EolChange, true, "\n", false));
        model.redo().expect("and on the redo stack");
        assert_eq!((model.document().eol, model.is_dirty()), ("\r\n", true));
    }

    #[test]
    fn paste_empty_text_with_paste_on_new_line_does_not_underflow() {
        let mut model = editor("abc", "\n");
        model.paste(Pasted { text: "", paste_on_new_line: true, multicursor_text: None, is_block: false }, false, false);
        assert_eq!(model.document().lines, ["abc"]);
    }

    pub(crate) fn editor(text: &str, eol: &'static str) -> OpenEditor {
        let document = TextDocument {
            scheme: "file".into(),
            path: PathBuf::from("/w/a.ts"),
            lines: text.split('\n').map(String::from).collect(),
            eol,
            encoding: "utf8".into(),
            language_id: "typescript".into(),
            indentation: Indentation { tab_size: 4, indent_size: None, insert_spaces: true },
            off_side: false,
            folding_markers: None,
            word_pattern: None,
            block_comment: None,
            tokens: Default::default(),
            too_large_for_tokenization: false,
            too_large_for_syncing: false,
            open_error: None,
        };
        let mut group = EditorGroup::default();
        group.open(document, true);
        group.editors.remove(0)
    }

    fn at(line: usize, column: usize) -> Position {
        Position::new(line, column)
    }

    fn text(editor: &OpenEditor) -> String {
        editor.document().lines.join("\n")
    }

    #[test]
    fn typing_reports_utf16_changes_in_the_document_eol() {
        let mut editor = editor("hé😀\nx", "\r\n");
        editor.move_to(at(1, 0), false);
        let change = editor.type_text("a\nb").unwrap();
        assert_eq!(text(&editor), "hé😀\na\nbx");
        assert_eq!(change.changes, [ContentChange { start_line: 2, start_column: 1, end_line: 2, end_column: 1, range_offset: 6, range_length: 0, text: "a\r\nb".into() }]);
        assert_eq!((change.version_id, change.reason), (2, TYPED));
        assert_eq!(editor.selection(), Selection::caret(at(2, 1)));

        editor.set_selections(vec![Selection { anchor: at(0, 3), head: at(0, 1) }]);
        let change = editor.delete_left(&word_operations::NO_AUTO_CLOSING).unwrap();
        assert_eq!(text(&editor), "h\na\nbx");
        assert_eq!((change.changes[0].start_column, change.changes[0].end_column, change.changes[0].range_length), (2, 5, 3));
    }

    #[test]
    fn utf16_offsets_follow_multiple_cursors_undo_and_eol_changes() {
        let rows = vec!["😀x"; 300].join("\n");
        let mut editor = editor(&rows, "\r\n");
        editor.set_selections(vec![Selection::caret(at(1, 0)), Selection::caret(at(200, 1))]);
        let change = editor.type_text("é\n😀").unwrap();
        assert_eq!(change.changes.iter().map(|change| change.range_offset).collect::<Vec<_>>(), [1002, 5]);
        assert_eq!(editor.text_model().offset_at(at(203, 0)), 1015);
        editor.undo().unwrap();
        assert_eq!(editor.text_model().offset_at(at(200, 1)), 1002);
        editor.redo().unwrap();
        assert_eq!(editor.text_model().offset_at(at(203, 0)), 1015);
        editor.push_eol(0).unwrap();
        assert_eq!(editor.text_model().offset_at(at(203, 0)), 812);
        assert_eq!(editor.text_model().position_at(812), at(203, 0));
    }

    #[test]
    fn words_and_spaces_undo_in_upstream_groups() {
        let mut editor = editor("", "\n");
        for c in "ab  cd".chars() {
            editor.type_text(&c.to_string());
        }
        // The run of spaces is its own step between the words; a char right after one space would join it.
        editor.undo();
        assert_eq!(text(&editor), "ab  ");
        editor.undo();
        assert_eq!(text(&editor), "ab");
        editor.undo();
        assert_eq!(text(&editor), "");
        assert!(!editor.is_dirty());
        let change = editor.redo().unwrap();
        assert!(change.is_redoing && editor.is_dirty());
        assert_eq!((text(&editor), editor.selection().head), ("ab".into(), at(0, 2)));
    }

    #[test]
    fn deletes_group_until_they_cross_a_line_or_change_direction() {
        let mut editor = editor("ab\ncd", "\n");
        editor.move_to(at(1, 2), false);
        editor.delete_left(&word_operations::NO_AUTO_CLOSING);
        editor.delete_left(&word_operations::NO_AUTO_CLOSING);
        editor.delete_left(&word_operations::NO_AUTO_CLOSING);
        assert_eq!(text(&editor), "ab");
        editor.undo();
        assert_eq!(text(&editor), "ab\n");
        editor.undo();
        assert_eq!(text(&editor), "ab\ncd");
        // A cursor move pushes an undo stop between typing runs.
        editor.type_text("x");
        editor.move_to(at(0, 0), false);
        editor.type_text("y");
        editor.undo();
        assert_eq!(text(&editor), "ab\ncdx");
    }

    #[test]
    fn saving_makes_the_current_version_clean() {
        let mut editor = editor("a", "\r\n");
        editor.document_mut().encoding = "utf8bom".into();
        editor.move_to(at(0, 1), false);
        editor.enter(no_rules(Strategy::Full));
        assert_eq!(editor.saved_bytes(), b"\xEF\xBB\xBFa\r\n");
        editor.mark_saved();
        assert!(!editor.is_dirty());
        editor.undo();
        assert!(editor.is_dirty());
        editor.redo();
        assert!(!editor.is_dirty());
    }

    #[test]
    fn enter_keeps_the_indentation_and_tab_indents_a_blank_line_without_rules_by_one_tab() {
        let auto = no_rules(Strategy::Full);
        let mut editor = editor("    let x", "\n");
        editor.move_to(at(0, 9), false);
        editor.enter(auto);
        assert_eq!(editor.document().lines, ["    let x", "    "]);
        editor.type_text("y");
        editor.move_to(at(1, 0), false);
        editor.delete_all_right();
        assert_eq!(editor.document().lines[1], "");
        let change = editor.tab(auto).unwrap();
        assert_eq!((editor.document().lines[1].as_str(), editor.selection().head), ("    ", at(1, 4)));
        assert_eq!(change.reason, command("tab"));
        editor.tab(auto);
        assert_eq!(editor.document().lines[1], "        ");
    }

    #[test]
    fn tab_over_lines_shifts_them_and_keeps_the_selection_on_them() {
        let mut editor = editor("a\n  b\n\nc", "\n");
        editor.set_selections(vec![Selection { anchor: at(0, 0), head: at(3, 1) }]);
        editor.tab(no_rules(Strategy::Full));
        assert_eq!(editor.document().lines, ["    a", "    b", "", "    c"]);
        assert_eq!(editor.selection(), Selection { anchor: at(0, 0), head: at(3, 5) });
        editor.outdent(no_rules(Strategy::Full));
        assert_eq!(editor.document().lines, ["a", "b", "", "c"]);
        editor.undo();
        editor.undo();
        assert_eq!(text(&editor), "a\n  b\n\nc");
    }

    #[test]
    fn cut_and_paste_a_whole_line_from_an_empty_selection() {
        let mut editor = editor("one\ntwo\nthree", "\n");
        editor.move_to(at(1, 1), false);
        let copied = editor.copy_text(true);
        assert_eq!((copied.text.as_str(), copied.from_empty_selection, copied.multicursor_text.is_none()), ("two\n", true, true));
        editor.cut(true);
        assert_eq!((text(&editor), editor.selection().head), ("one\nthree".into(), at(1, 0)));
        editor.move_to(at(1, 2), false);
        editor.paste(Pasted { text: &copied.text, paste_on_new_line: copied.from_empty_selection, multicursor_text: None, is_block: false }, true, false);
        assert_eq!((text(&editor), editor.selection().head), ("one\ntwo\nthree".into(), at(2, 2)));
        editor.move_to(at(2, 5), false);
        editor.cut(true);
        assert_eq!(text(&editor), "one\ntwo");
    }

    #[test]
    fn moves_collapse_selections_and_keep_the_column_through_short_lines() {
        let mut editor = editor("abcd\nx\nabcd", "\n");
        editor.set_selections(vec![Selection { anchor: at(0, 1), head: at(0, 3) }]);
        editor.move_horizontally(false, false);
        assert_eq!(editor.selection(), Selection::caret(at(0, 1)));
        editor.move_to(at(0, 4), false);
        editor.move_vertically(true, false, 1);
        editor.move_vertically(true, true, 1);
        assert_eq!(editor.selection(), Selection { anchor: at(1, 1), head: at(2, 4) });
        editor.select_all();
        assert_eq!(editor.selection().head, at(2, 4));
    }

    /// cursorMoveCommand.test.ts "move up by cursor move command" and "move up and down with tabs by cursor move
    /// command" (columns 0-based here).
    #[test]
    fn vertical_moves_go_count_lines_and_keep_the_visible_column() {
        let mut editor = editor("    \tMy First Line\t \n\tMy Second Line\n    Third Line🐶\n\n1", "\n");
        editor.move_to(at(2, 4), false);
        editor.move_vertically(false, false, 2);
        assert_eq!(editor.selection(), Selection::caret(at(0, 4)));
        editor.move_vertically(false, false, 1);
        assert_eq!(editor.selection(), Selection::caret(at(0, 0)));
        editor.move_to(at(0, 4), false);
        editor.move_vertically(true, false, 4);
        assert_eq!(editor.selection(), Selection::caret(at(4, 1)));
        for expected in [at(3, 0), at(2, 4), at(1, 1), at(0, 4)] {
            editor.move_vertically(false, false, 1);
            assert_eq!(editor.selection(), Selection::caret(expected));
        }
    }

    /// A paste without clipboard metadata.
    pub(in crate::editor) fn plain(text: &str) -> Pasted<'_> {
        Pasted { text, paste_on_new_line: false, multicursor_text: None, is_block: false }
    }

    fn range(anchor: (usize, usize), head: (usize, usize)) -> Selection {
        Selection { anchor: at(anchor.0, anchor.1), head: at(head.0, head.1) }
    }

    #[test]
    fn multi_cursor_paste_spreads_pieces_or_lines_over_the_cursors() {
        // cursor.test.ts issue #4996: multicursorText pieces go one per cursor.
        let mut pieces = editor("line1\nline2\nline3", "\n");
        pieces.set_selections(vec![range((0, 0), (0, 0)), range((1, 0), (1, 0))]);
        pieces.paste(Pasted { multicursor_text: Some(&["a\nb".into(), "c\nd".into()]), ..plain("a\nb\nc\nd") }, true, false);
        assert_eq!(text(&pieces), "a\nbline1\nc\ndline2\nline3");
        // multiCursorPasteCases: as many lines as cursors spread, a trailing line break ignored; other counts paste whole.
        let cases: [(&str, &[Selection], &str, &str); 4] = [
            ("test\ntest\ntest\ntest", &[range((0, 0), (0, 4)), range((1, 0), (1, 4)), range((2, 0), (2, 4)), range((3, 0), (3, 4))], "aaa\nbbb\nccc\n", "aaa\nbbb\nccc\n\naaa\nbbb\nccc\n\naaa\nbbb\nccc\n\naaa\nbbb\nccc\n"),
            ("test\ntest\ntest\ntest", &[range((0, 0), (0, 4)), range((1, 0), (1, 4)), range((2, 0), (2, 4)), range((3, 0), (3, 4))], "aaa\r\nbbb\r\nccc\r\nddd\r\n", "aaa\nbbb\nccc\nddd"),
            ("line1\nline2\nline3", &[range((0, 0), (0, 0)), range((1, 0), (1, 0)), range((2, 0), (2, 0))], "a\nb\nc", "aline1\nbline2\ncline3"),
            ("line1\nline2\nline3", &[range((0, 0), (0, 0)), range((1, 0), (1, 0)), range((2, 0), (2, 0))], "a\nb\nc\n", "aline1\nbline2\ncline3"),
        ];
        for (before, selections, pasted, expected) in cases {
            let mut lines = editor(before, "\n");
            lines.set_selections(selections.to_vec());
            lines.paste(plain(pasted), true, false);
            assert_eq!(text(&lines), expected, "pasting {pasted:?}");
        }
    }

    #[test]
    fn overtype_mode_replaces_the_characters_after_the_cursor_up_to_the_line_end() {
        // cursor.test.ts suite 'Overtype Mode'.
        let typed = |selection, typed: &str| {
            let mut editor = editor("123456789\n123456789", "\n");
            editor.set_selections(vec![selection]);
            editor.type_keyboard(typed, no_rules(Strategy::None), true);
            text(&editor)
        };
        assert_eq!(typed(range((0, 2), (0, 2)), "a"), "12a456789\n123456789");
        assert_eq!(typed(range((0, 8), (0, 8)), "bbb"), "12345678bbb\n123456789");
        assert_eq!(typed(range((0, 4), (1, 2)), "cc"), "1234cc456789");
        let pasted = |selection, pasted: &str| {
            let mut editor = editor("123456789\n123456789", "\n");
            editor.set_selections(vec![selection]);
            editor.paste(plain(pasted), true, true);
            text(&editor)
        };
        assert_eq!(pasted(range((0, 4), (0, 4)), "cc"), "1234cc789\n123456789");
        assert_eq!(pasted(range((0, 4), (0, 4)), "dddddddd"), "1234dddddddd\n123456789");
        assert_eq!(pasted(range((0, 4), (1, 2)), "cc"), "1234cc456789");
        assert_eq!(pasted(range((0, 4), (0, 4)), "aaaaaaa\nbbbbbbb"), "1234aaaaaaa\nbbbbbbb\n123456789");
        let mut composed = editor("123456789\n123456789", "\n");
        composed.set_selections(vec![range((0, 4), (0, 4))]);
        composed.type_replacing("セ", 0, 0, "type");
        assert_eq!(text(&composed), "1234セ56789\n123456789");
        composed.overtype_composed("セ");
        assert_eq!(text(&composed), "1234セ6789\n123456789");
    }

    #[test]
    fn typing_over_several_selections_undoes_as_one_step() {
        // cursor.test.ts issue #93585, with the cursors given bottom first.
        let mut editor = editor("hello world\nhello world", "\n");
        editor.set_selections(vec![range((1, 6), (1, 11)), range((0, 6), (0, 11))]);
        editor.type_text("no");
        assert_eq!(text(&editor), "hello no\nhello no");
        assert_eq!(editor.selections, [Selection::caret(at(1, 8)), Selection::caret(at(0, 8))]);
        editor.undo();
        assert_eq!(text(&editor), "hello world\nhello world");
        assert_eq!(editor.selections, [range((1, 6), (1, 11)), range((0, 6), (0, 11))]);
    }

    #[test]
    fn every_cursor_moves_and_edits_with_the_line_shifts_of_the_ones_before() {
        // cursor.test.ts issue #105730: each selection collapses to its own start.
        let mut moved = editor("asdfghjkl, asdfghjkl, asdfghjkl, ", "\n");
        moved.set_selections(vec![range((0, 9), (0, 11)), range((0, 20), (0, 22)), range((0, 31), (0, 33))]);
        moved.move_horizontally(false, false);
        assert_eq!(moved.selections, [Selection::caret(at(0, 9)), Selection::caret(at(0, 20)), Selection::caret(at(0, 31))]);
        // An Enter at each cursor puts the later cursors on new lines.
        let mut split = editor("ab\ncd", "\n");
        split.set_selections(vec![range((0, 1), (0, 1)), range((1, 1), (1, 1))]);
        split.enter(no_rules(Strategy::Full));
        assert_eq!(text(&split), "a\nb\nc\nd");
        assert_eq!(split.selections, [Selection::caret(at(1, 0)), Selection::caret(at(3, 0))]);
        // Touching deletes both apply, then the cursors meet and merge.
        let mut touching = editor("abc", "\n");
        touching.set_selections(vec![range((0, 2), (0, 2)), range((0, 3), (0, 3))]);
        touching.delete_left(&word_operations::NO_AUTO_CLOSING);
        assert_eq!(text(&touching), "a");
        assert_eq!(touching.selections, [Selection::caret(at(0, 1))]);
        // Overlapping deletes: the later cursor loses its edit (`_getLoserCursorMap`) and only follows the text.
        let mut overlapping = editor("ab cd", "\n");
        overlapping.set_selections(vec![range((0, 4), (0, 4)), range((0, 5), (0, 5))]);
        let (_, delete_word_left) = word_operations::DELETE_COMMANDS[2];
        overlapping.delete_word(&WordClassifier::new(word_operations::DEFAULT_WORD_SEPARATORS, &[]), &word_operations::NO_AUTO_CLOSING, delete_word_left, "deleteWordLeft");
        assert_eq!(text(&overlapping), "ab d");
        assert_eq!(overlapping.selections, [Selection::caret(at(0, 3)), Selection::caret(at(0, 4))]);
    }

    /// lineSelection.test.ts (columns 0-based here).
    #[test]
    fn expand_line_selection_grows_by_whole_lines() {
        let mut editor = editor("    \tMy First Line\t \n\tMy Second Line\n    Third Line🐶\n\n1", "\n");
        for column in [0, 1, 4, 18, 19, 20] {
            editor.set_selections(vec![Selection::caret(at(0, column))]);
            editor.expand_line_selection();
            assert_eq!(editor.selections, [range((0, 0), (1, 0))]);
        }
        for expected in [at(2, 0), at(3, 0), at(4, 0), at(4, 1), at(4, 1)] {
            editor.expand_line_selection();
            assert_eq!(editor.selections, [Selection { anchor: at(0, 0), head: expected }]);
        }
    }

    #[test]
    fn copy_joins_selections_in_document_order_and_keeps_the_pieces() {
        let mut editor = editor("one\ntwo\nthree", "\r\n");
        editor.set_selections(vec![range((2, 0), (2, 2)), range((0, 0), (1, 1))]);
        let copied = editor.copy_text(true);
        assert_eq!(copied.text, "one\r\nt\r\nth");
        assert_eq!(copied.multicursor_text, Some(vec!["one\r\nt".to_string(), "th".to_string()]));
        assert!(!copied.from_empty_selection);
        // Two empty cursors on one line copy it once; several empty cursors are not "from empty selection".
        editor.set_selections(vec![range((1, 0), (1, 0)), range((1, 2), (1, 2))]);
        let copied = editor.copy_text(true);
        assert_eq!((copied.text.as_str(), copied.from_empty_selection), ("two\r\n", false));
    }
}
