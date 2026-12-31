//! The quick diff peek (quickDiffWidget.ts): `QuickDiffEditorController` opens a `QuickDiffWidget`, a peek view
//! (peekView.ts) in a view zone (zoneWidget.ts) below a change, with the change drawn as an inline diff.

use gpui::{AnyElement, ClickEvent, Context, Div, PathBuilder, Window, canvas, div, point, prelude::*, px};
use serde_json::{Value, json};

use super::quick_diff::{ChangeKind, QuickDiffChange};
use super::{EditorMetrics, LineNumbers, Workbench};
use crate::editor::Reveal;
use crate::workbench::model_events::Cursor;
use crate::commands::Outcome;
use crate::editor::{OpenEditor, PeekOwner, Position, Selection, VerticalReveal, Viewport};
use crate::menus::{MenuAction, MenuId};
use crate::workbench::hover::HoverOptions;

/// zoneWidget.ts: the arrow is `round(lineHeight / 3)` high, the frame `frameWidth` 1.
const ARROW_HEIGHT: f32 = 6.;
const FRAME_WIDTH: f32 = 1.;

/// The shown widget: its zone in the editor of `model_id`, the change it shows, and the inline diff its embedded
/// editor (`EditorGroup::peek_editor`, `PeekOwner::QuickDiff`) draws.
pub(in crate::workbench) struct PeekWidget {
    model_id: u32,
    zone_id: u32,
    index: usize,
    /// `providerId`: the quick diff of the shown change, an index into the entry's quick diffs.
    provider: usize,
    /// The original lines (`QuickDiffModel.originalTextModels`) and the inline diff the embedded editor computes.
    diff: diff::LinesDiff,
    /// The embedded editor's view zones of deleted lines, with the index of their change in `diff`.
    deleted_zones: Vec<(u32, usize)>,
}

/// quickDiffWidget.ts renderTitle picks the plural from all changes and counts only this provider.
fn quick_diff_detail(label: Option<&str>, position: usize, count: usize, plural: bool) -> String {
    use crate::nls::localize_args;

    let position = position.to_string();
    let count = count.to_string();
    match (label, plural) {
        (Some(label), true) => localize_args("vs/workbench/contrib/scm/browser/quickDiffWidget#changes", "{0} - {1} of {2} changes", &[label, &position, &count]),
        (Some(label), false) => localize_args("vs/workbench/contrib/scm/browser/quickDiffWidget#change", "{0} - {1} of {2} change", &[label, &position, &count]),
        (None, true) => localize_args("vs/workbench/contrib/scm/browser/quickDiffWidget#multiChanges", "{0} of {1} changes", &[&position, &count]),
        (None, false) => localize_args("vs/workbench/contrib/scm/browser/quickDiffWidget#multiChange", "{0} of {1} change", &[&position, &count]),
    }
}

/// quickDiff.ts `getChangeHeight`.
fn change_height(change: &QuickDiffChange) -> usize {
    let modified = change.end as isize - change.start as isize + 1;
    let original = change.original_end as isize - change.original_start as isize + 1;
    let height = match (change.original_end, change.end) {
        (0, _) => modified,
        (_, 0) => original,
        _ => modified + original,
    };
    height.max(0) as usize
}

/// quickDiff.ts `getModifiedEndLineNumber`.
fn modified_end_line(change: &QuickDiffChange) -> usize {
    match change.end {
        0 => change.start.max(1),
        end => end,
    }
}

/// quickDiff.ts `lineIntersectsChange`.
fn line_intersects(line: usize, change: &QuickDiffChange) -> bool {
    if line == 1 && change.start == 0 && change.end == 0 {
        return true;
    }
    line >= change.start && line <= if change.end == 0 { change.start } else { change.end }
}

/// quickDiffModel.ts `findNextClosestChange` over the changes `eligible` keeps (of the provider, of visible quick
/// diffs).
fn next_closest(changes: &[QuickDiffChange], line: usize, inclusive: bool, eligible: impl Fn(&QuickDiffChange) -> bool) -> usize {
    let found = changes.iter().position(|change| eligible(change) && if inclusive { modified_end_line(change) >= line } else { change.start > line });
    found.unwrap_or(0)
}

/// quickDiffModel.ts `findPreviousClosestChange`.
fn previous_closest(changes: &[QuickDiffChange], line: usize, inclusive: bool, eligible: impl Fn(&QuickDiffChange) -> bool) -> usize {
    let found = changes.iter().rposition(|change| eligible(change) && if inclusive { change.start <= line } else { modified_end_line(change) < line });
    found.unwrap_or(changes.len() - 1)
}

/// `rot` within `quickDiffChanges.get(providerId)`: the provider's change after or before `index`.
fn step_in_provider(changes: &[QuickDiffChange], index: usize, provider: usize, forward: bool) -> usize {
    let provider_changes: Vec<usize> = (0..changes.len()).filter(|&at| changes[at].provider == provider).collect();
    let position = provider_changes.iter().position(|&at| at == index).map_or(-1, |position| position as isize);
    let next = (position + if forward { 1 } else { -1 }).rem_euclid(provider_changes.len() as isize);
    provider_changes[next as usize]
}

/// The `IChange` the git extension's change commands take.
pub(super) fn change_json(change: &QuickDiffChange) -> Value {
    json!({
        "originalStartLineNumber": change.original_start,
        "originalEndLineNumber": change.original_end,
        "modifiedStartLineNumber": change.start,
        "modifiedEndLineNumber": change.end,
    })
}

impl Workbench {
    pub(in crate::workbench) fn register_quick_diff_commands(&mut self) {
        self.register_quick_diff_visibility_commands();
        for (id, forward) in [("editor.action.dirtydiff.next", true), ("editor.action.dirtydiff.previous", false)] {
            self.commands.register(id, move |workbench, _, window, cx| {
                if workbench.quick_diff_can_navigate() {
                    workbench.navigate_quick_diff(forward, None, window, cx);
                }
                Outcome::done()
            });
        }
        for (id, forward) in [("workbench.action.editor.nextChange", true), ("workbench.action.editor.previousChange", false)] {
            self.commands.register(id, move |workbench, _, window, cx| {
                workbench.go_to_change(forward, window, cx);
                Outcome::done()
            });
        }
        self.commands.register("closeQuickDiff", |workbench, _, window, cx| {
            workbench.close_quick_diff(cx);
            window.focus(&workbench.editor_focus, cx);
            Outcome::done()
        });
        self.commands.register("toggleQuickDiffWidgetFocus", |workbench, _, window, cx| {
            if workbench.quick_diff_visible() {
                workbench.toggle_quick_diff_focus(window, cx);
            }
            Outcome::done()
        });
    }

    /// `QuickDiffWidget.toggleFocus`: the embedded editor's text focus goes to the outer editor, else it takes it.
    fn toggle_quick_diff_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(embedded) = self.editors.peek_editor(PeekOwner::QuickDiff).map(|editor| editor.model_id) else { return };
        if self.quick_diff_editor_focused(window) {
            return self.focus_outer_editor(window, cx);
        }
        self.focus_code_editor(embedded, window, cx);
    }

    /// The embedded diff editor's `hasTextFocus`.
    fn quick_diff_editor_focused(&self, window: &Window) -> bool {
        self.editors.peek_editor(PeekOwner::QuickDiff).is_some_and(|peek| self.editor_focus.is_focused(window) && self.editors.focused_zone_editor() == Some(peek.model_id))
    }

    /// `getOuterEditor` then `editor.focus()`: the code editor the peek sits in takes the focus.
    fn focus_outer_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(outer) = self.editors.pane_editor().map(|editor| editor.model_id) else { return };
        self.focus_code_editor(outer, window, cx);
    }

    /// `dirtyDiffVisible`.
    pub(in crate::workbench) fn quick_diff_visible(&self) -> bool {
        self.quick_diffs.widget.is_some()
    }

    /// `quickDiffDecorationCount` of the active editor: the changes of visible quick diffs.
    pub(in crate::workbench) fn quick_diff_decoration_count(&self) -> usize {
        let Some(entry) = self.editors.active().and_then(|editor| self.quick_diff_entry(editor)) else { return 0 };
        entry.changes.iter().filter(|change| self.quick_diff_provider_visible(&entry.quick_diffs[change.provider].id)).count()
    }

    /// Whether a change's quick diff is visible.
    fn quick_diff_change_visible(&self, editor: &OpenEditor, change: &QuickDiffChange) -> bool {
        self.quick_diff_entry(editor).is_some_and(|entry| self.quick_diff_provider_visible(&entry.quick_diffs[change.provider].id))
    }

    /// `QuickDiffEditorController.canNavigate`.
    fn quick_diff_can_navigate(&self) -> bool {
        self.quick_diffs.widget.is_none() || self.editors.pane_editor().is_some_and(|editor| self.quick_diff_changes(editor).len() > 1)
    }

    /// `QuickDiffEditorController.next` and `previous`: from a line (a gutter click) or a new widget, the closest
    /// change; else the one after or before the shown one.
    fn navigate_quick_diff(&mut self, forward: bool, line: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_diff_editor_focused(window) {
            self.focus_outer_editor(window, cx);
        }
        let Some(editor) = self.editors.active() else { return };
        let changes = self.quick_diff_changes(editor).to_vec();
        if changes.is_empty() {
            return self.close_quick_diff(cx);
        }
        let shown = self.quick_diffs.widget.as_ref().filter(|widget| widget.model_id == editor.model_id).map(|widget| (widget.index, widget.provider));
        let index = match (shown, line) {
            (Some((index, provider)), None) => step_in_provider(&changes, index, provider, forward),
            (shown, line) => {
                let line = line.unwrap_or(editor.selection().head.line + 1);
                let provider = shown.map(|shown| shown.1);
                let eligible = |change: &QuickDiffChange| provider.is_none_or(|provider| change.provider == provider) && self.quick_diff_change_visible(editor, change);
                if forward { next_closest(&changes, line, true, eligible) } else { previous_closest(&changes, line, true, eligible) }
            }
        };
        self.show_quick_diff_change(index, true, cx);
        window.focus(&self.editor_focus, cx);
    }

    /// `GotoNextChangeAction`, `GotoPreviousChangeAction`: the cursor to the change's first line, centered.
    fn go_to_change(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let viewport = self.editors.viewport;
        let Some(editor) = self.editors.active() else { return };
        let changes = self.quick_diff_changes(editor).to_vec();
        if changes.is_empty() {
            return;
        }
        let line = editor.selection().head.line + 1;
        let eligible = |change: &QuickDiffChange| self.quick_diff_change_visible(editor, change);
        let index = if forward { next_closest(&changes, line, false, eligible) } else { previous_closest(&changes, line, false, eligible) };
        let editor = self.editors.active_mut().expect("checked above");
        let position = Position::new(changes[index].start.max(1) - 1, 0);
        editor.set_selections(vec![Selection::caret(position)]);
        editor.reveal_range(position, position, VerticalReveal::Center, viewport);
        self.cursor_position_changed(Cursor { moved: true, source: "api", reveal: Reveal::Nothing }, cx);
        self.editor_scrolled(cx);
        window.focus(&self.editor_focus, cx);
        cx.notify();
    }

    /// `QuickDiffWidget.showChange`: the zone below the change's last line, `min(change + 8, a third of the editor)`
    /// lines high, the embedded diff centered on the change; with `use_position` the cursor moves there.
    fn show_quick_diff_change(&mut self, index: usize, use_position: bool, cx: &mut Context<Self>) {
        let viewport = self.editors.viewport;
        let Some(editor) = self.editors.pane_editor() else { return };
        let key = (editor.document().scheme.clone(), editor.document().path.clone());
        let Some(entry) = self.quick_diffs.entries.get(&key) else { return };
        let Some(change) = entry.changes.get(index).copied() else { return };
        let original = &entry.quick_diffs[change.provider].original;
        let Some(original) = self.editors.model(&original.scheme, &original.path) else { return };
        let diff = inline_diff(original, editor);
        let model_id = editor.model_id;
        let editor_lines = (viewport.height / viewport.line_height).floor() as usize;
        let height_in_lines = (change_height(&change) + 2 + 6).min(editor_lines / 3);
        let height = height_in_lines as f32 * viewport.line_height + 1.;
        let position = Position::new(modified_end_line(&change) - 1, 0);
        let old = self.quick_diffs.widget.take();
        let editor = self.editors.pane_editor_mut().expect("checked above");
        let zone_id = match old.as_ref().filter(|widget| widget.model_id == model_id && !use_position) {
            Some(widget) => widget.zone_id,
            None => {
                if let Some(widget) = old.as_ref().filter(|widget| widget.model_id == model_id) {
                    editor.remove_view_zone(widget.zone_id);
                }
                editor.add_view_zone(Some(position), height)
            }
        };
        let deleted_zones = self.show_quick_diff_editor(&key, &diff, old.map(|widget| widget.deleted_zones));
        self.reveal_quick_diff_change(&change, height);
        // The picker's items: one command per quick diff of the model (`QuickDiffPickerBaseAction`).
        let quick_diff_count = self.quick_diffs.entries.get(&key).map_or(0, |entry| entry.quick_diffs.len());
        for provider in 0..quick_diff_count {
            self.commands.register(&format!("_quickDiff.switchProvider.{provider}"), move |workbench, _, _, cx| {
                workbench.switch_quick_diff(provider, cx);
                Outcome::done()
            });
        }
        self.quick_diffs.widget = Some(PeekWidget { model_id, zone_id, index, provider: change.provider, diff, deleted_zones });
        if use_position {
            let editor = self.editors.pane_editor_mut().expect("checked above");
            editor.set_selections(vec![Selection::caret(position)]);
            let below = Position::new((position.line + 1).min(editor.document().lines.len() - 1), 0);
            editor.reveal_range(below, below, VerticalReveal::CenterIfOutsideViewport, viewport);
            self.cursor_position_changed(Cursor { moved: true, source: "api", reveal: Reveal::Nothing }, cx);
            self.editor_scrolled(cx);
        }
        cx.notify();
    }

    /// `_fillBody` and `diffEditor.setModel`: the embedded inline diff editor (`EmbeddedDiffEditorWidget`) edits the
    /// model `key` itself, with `diff`'s deleted lines in its view zones.
    fn show_quick_diff_editor(&mut self, key: &(String, std::path::PathBuf), diff: &diff::LinesDiff, old_zones: Option<Vec<(u32, usize)>>) -> Vec<(u32, usize)> {
        let line_height = self.editors.viewport.line_height;
        let peek = self.editors.show_in_peek_editor(PeekOwner::QuickDiff, &key.0, &key.1, || unreachable!("the outer editor's model is open"));
        for (zone, _) in old_zones.unwrap_or_default() {
            peek.editor.remove_view_zone(zone);
        }
        let mut deleted_zones = Vec::new();
        for (index, mapping) in diff.changes.iter().enumerate().filter(|(_, mapping)| !mapping.original.is_empty()) {
            let anchor = (mapping.modified.start - 1).checked_sub(1).map(|line| Position::new(line, 0));
            deleted_zones.push((peek.editor.add_view_zone(anchor, mapping.original.len() as f32 * line_height), index));
        }
        deleted_zones
    }

    /// `revealChange`: the embedded editor centers the lines around the change, in a peek `height` high, and puts its
    /// cursor on the change's first line so that focusing it keeps the change in view.
    fn reveal_quick_diff_change(&mut self, change: &QuickDiffChange, height: f32) {
        let Some(embedded) = self.editors.peek_editor(PeekOwner::QuickDiff).map(|editor| editor.model_id) else { return };
        let body_height = height - 2. * ARROW_HEIGHT - 2. * FRAME_WIDTH - self.peek_head_height() - 1.;
        let viewport = Viewport { height: body_height, sticky_scroll_lines: 0, ..self.code_editor_viewport(embedded) };
        let peek = self.editors.peek_editors.iter_mut().find(|peek| peek.owner == PeekOwner::QuickDiff).expect("just shown");
        peek.viewport = viewport;
        let last = peek.editor.document().lines.len();
        let (start, end) = match (change.end, change.original_end) {
            (0, _) => (change.start, change.start + 1),
            (_, 0) => (change.start, change.end),
            _ => (change.start.saturating_sub(1), change.end + 1),
        };
        let line = |line: usize| Position::new(line.clamp(1, last) - 1, 0);
        peek.editor.reveal_range(line(start), line(end), VerticalReveal::Center, viewport);
        peek.editor.set_selections(vec![Selection::caret(line(change.start))]);
    }

    /// The embedded diff editor recomputes its diff after an edit that leaves the quick diff's changes as they were.
    fn refresh_quick_diff_editor(&mut self, cx: &mut Context<Self>) {
        let Some(widget) = self.quick_diffs.widget.as_ref() else { return };
        let Some(editor) = self.editors.pane_editor() else { return };
        let key = (editor.document().scheme.clone(), editor.document().path.clone());
        let Some(original) = self.quick_diffs.entries.get(&key).map(|entry| &entry.quick_diffs[widget.provider].original) else { return };
        let Some(original) = self.editors.model(&original.scheme, &original.path) else { return };
        let diff = inline_diff(original, editor);
        let old_zones = std::mem::take(&mut self.quick_diffs.widget.as_mut().expect("checked above").deleted_zones);
        let deleted_zones = self.show_quick_diff_editor(&key, &diff, Some(old_zones));
        let widget = self.quick_diffs.widget.as_mut().expect("checked above");
        (widget.diff, widget.deleted_zones) = (diff, deleted_zones);
        cx.notify();
    }

    /// The embedded editor's view zone `id`: a change's deleted lines.
    pub(super) fn quick_diff_deleted_zone(&self, editor: &OpenEditor, id: u32, content_left: f32) -> Option<Div> {
        let widget = self.quick_diffs.widget.as_ref()?;
        self.editors.peek_editor(PeekOwner::QuickDiff).filter(|peek| peek.model_id == editor.model_id)?;
        let &(_, change) = widget.deleted_zones.iter().find(|(zone, _)| *zone == id)?;
        let original = self.quick_diff_original(widget)?;
        let mapping = &widget.diff.changes[change];
        Some(self.deleted_lines(original, mapping.original, mapping, false, self.editors.viewport.line_height, content_left, editor.scroll.left))
    }

    /// The original model of the shown quick diff.
    fn quick_diff_original(&self, widget: &PeekWidget) -> Option<&OpenEditor> {
        let outer = self.editors.editor_by_id(widget.model_id)?;
        let original = &self.quick_diff_entry(outer)?.quick_diffs[widget.provider].original;
        self.editors.model(&original.scheme, &original.path)
    }

    /// The embedded editor's inline diff, when `editor` is it.
    pub(super) fn quick_diff_editor_diff(&self, editor: &OpenEditor) -> Option<&diff::LinesDiff> {
        self.editors.peek_editor(PeekOwner::QuickDiff).filter(|peek| peek.model_id == editor.model_id)?;
        Some(&self.quick_diffs.widget.as_ref()?.diff)
    }

    /// `QuickDiffEditorController.close`.
    pub(in crate::workbench) fn close_quick_diff(&mut self, cx: &mut Context<Self>) {
        let Some(widget) = self.quick_diffs.widget.take() else { return };
        if let Some(editor) = self.editors.all_tabs_mut().find(|editor| editor.model_id == widget.model_id) {
            editor.remove_view_zone(widget.zone_id);
        }
        self.drop_peek_editor(PeekOwner::QuickDiff);
        cx.notify();
    }

    /// The controller's listeners, run when the quick diff updates: another model closes the widget
    /// (`onDidChangeModel`); new changes move it on when they start at or before the shown one, else redraw it
    /// (`onDidModelChange`), and the embedded editor's diff follows the edit.
    pub(in crate::workbench) fn follow_quick_diff_widget(&mut self, diffed: Option<(&(String, std::path::PathBuf), Vec<QuickDiffChange>)>, cx: &mut Context<Self>) {
        let Some(widget) = &self.quick_diffs.widget else { return };
        let Some(editor) = self.editors.pane_editor().filter(|editor| editor.model_id == widget.model_id) else { return self.close_quick_diff(cx) };
        let is_shown = |(scheme, path): &(String, std::path::PathBuf)| *scheme == editor.document().scheme && *path == editor.document().path;
        let Some((_, old_changes)) = diffed.filter(|(key, _)| is_shown(key)) else { return };
        let changes = self.quick_diff_changes(editor).to_vec();
        if changes.is_empty() {
            return self.close_quick_diff(cx);
        }
        let (index, provider) = (widget.index, widget.provider);
        let first_difference = (0..old_changes.len().max(changes.len())).find(|&at| old_changes.get(at) != changes.get(at));
        match first_difference {
            None => self.refresh_quick_diff_editor(cx),
            Some(start) if start <= index => {
                let provider = if changes.iter().any(|change| change.provider == provider) { provider } else { changes[0].provider };
                self.show_quick_diff_change(step_in_provider(&changes, index.min(changes.len() - 1), provider, true), true, cx)
            }
            _ => self.show_quick_diff_change(index, false, cx),
        }
    }

    /// `QuickDiffWidget.switchQuickDiff`: the other provider's change closest to the shown one, by last modified line.
    fn switch_quick_diff(&mut self, provider: usize, cx: &mut Context<Self>) {
        let Some(widget) = &self.quick_diffs.widget else { return };
        let Some(editor) = self.editors.pane_editor().filter(|editor| editor.model_id == widget.model_id) else { return };
        let changes = self.quick_diff_changes(editor);
        let index = widget.index;
        if provider == changes[index].provider {
            return;
        }
        let count = changes.len();
        let mut greater = if index < count - 1 { index + 1 } else { 0 };
        let mut at = greater;
        while at != index {
            if changes[at].provider == provider {
                greater = at;
                break;
            }
            at = if at < count - 1 { at + 1 } else { 0 };
        }
        let mut lesser = if index > 0 { index - 1 } else { count - 1 };
        let mut at = lesser;
        while at != index {
            if changes[at].provider == provider {
                lesser = at;
                break;
            }
            at = if at > 0 { at - 1 } else { count - 1 };
        }
        let distance = |at: usize| changes[at].end.abs_diff(changes[index].end);
        let closest = if distance(greater) < distance(lesser) { greater } else { lesser };
        self.show_quick_diff_change(closest, false, cx);
    }

    /// `onEditorMouseUp` on a change's glyph with `scm.diffDecorationsGutterAction` `diff`: the shown change closes
    /// the widget, another one shows.
    pub(super) fn quick_diff_glyph_clicked(&mut self, line: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active() else { return };
        let Some(index) = self.quick_diff_changes(editor).iter().position(|change| line_intersects(line, change)) else { return };
        let shown = self.quick_diffs.widget.as_ref().filter(|widget| widget.model_id == editor.model_id).map(|widget| widget.index);
        match shown == Some(index) {
            true => self.close_quick_diff(cx),
            false => self.navigate_quick_diff(true, Some(line), window, cx),
        }
    }

    /// The peek over its zone's whitespace, as wide as the editor without the vertical scrollbar, framed in the
    /// change's gutter color with the arrow at column 2 (zoneWidget.ts moves column 1 there).
    pub(super) fn quick_diff_widget(&self, editor: &OpenEditor, metrics: EditorMetrics, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let widget = self.quick_diffs.widget.as_ref().filter(|widget| widget.model_id == editor.model_id)?;
        let viewport = self.editors.viewport;
        let zone = editor.view_zone(widget.zone_id)?;
        let top = editor.view_zone_top(widget.zone_id, viewport)? - editor.scroll.top;
        let changes = self.quick_diff_changes(editor);
        let change = changes.get(widget.index)?;
        let key = (editor.document().scheme.clone(), editor.document().path.clone());
        let entry = self.quick_diffs.entries.get(&key)?;
        let frame = self.color(match change.kind {
            ChangeKind::Add => "editorGutter.addedBackground",
            ChangeKind::Delete => "editorGutter.deletedBackground",
            ChangeKind::Modify => "editorGutter.modifiedBackground",
        });
        let anchor = zone.anchor?;
        let line_len = editor.document().lines[anchor.line].chars().count();
        let arrow_column = anchor.column.max(1).min(line_len.max(1));
        let arrow_x = metrics.content_left() + editor.column_x_of(anchor.line, arrow_column) * metrics.char_width - editor.scroll.left;
        let arrow = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let (x, y) = (bounds.origin.x, bounds.origin.y);
                let mut path = PathBuilder::fill();
                path.move_to(point(x, y + px(ARROW_HEIGHT)));
                path.line_to(point(x + px(2. * ARROW_HEIGHT), y + px(ARROW_HEIGHT)));
                path.line_to(point(x + px(ARROW_HEIGHT), y));
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, frame);
                }
            },
        )
        .absolute()
        .top_0()
        .left(px(arrow_x - ARROW_HEIGHT))
        .w(px(2. * ARROW_HEIGHT))
        .h(px(ARROW_HEIGHT));
        let container_height = zone.height - 2. * ARROW_HEIGHT - 2. * FRAME_WIDTH;
        // `renderTitle`: the position among the provider's changes; the label when no picker shows it.
        let mut count = 0;
        let mut position = 1;
        for (index, item) in changes.iter().enumerate() {
            if item.provider == widget.provider {
                count += 1;
                if index == widget.index {
                    position = count;
                }
            }
        }
        let pickable = self.quick_diffs_containing(editor, change);
        let label = (pickable.len() <= 1).then(|| entry.quick_diffs[widget.provider].label.as_str());
        let detail = quick_diff_detail(label, position, count, changes.len() > 1);
        let picker = (pickable.len() > 1).then(|| self.quick_diff_picker(&entry.quick_diffs[widget.provider].label, pickable, widget.provider, cx));
        let title = div()
            .ml(px(20.))
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_baseline()
            .text_size(px(13.))
            .children(picker)
            .child(div().whitespace_nowrap().text_color(self.color("peekViewTitleLabel.foreground")).child(editor.document().name()))
            .child(div().whitespace_nowrap().ml(px(0.5 * 0.9 * 13.)).text_size(px(0.9 * 13.)).text_color(self.color("peekViewTitleDescription.foreground")).child(detail));
        let head_height = self.peek_head_height();
        let head = div()
            .h(px(head_height))
            .line_height(px(head_height))
            .flex()
            .justify_between()
            .flex_nowrap()
            .font_family(".SystemUIFont")
            .when_some(self.theme.color("peekViewTitle.background"), |head, color| head.bg(color))
            .child(title)
            .child(self.quick_diff_actions(editor, entry, widget, window, cx));
        let body = self.quick_diff_body(container_height - head_height, window, cx);
        let container = div()
            .absolute()
            .top(px(ARROW_HEIGHT))
            .left_0()
            .right_0()
            .h(px(container_height + 2. * FRAME_WIDTH))
            .overflow_hidden()
            .border_t(px(FRAME_WIDTH))
            .border_b(px(FRAME_WIDTH))
            .border_color(frame)
            .child(head)
            .child(body);
        let widget = div()
            .id("quick-diff-widget")
            .absolute()
            .left_0()
            .top(px(top))
            .w(px(metrics.content_left() + viewport.width - viewport.vertical_scrollbar_width))
            .h(px(zone.height))
            .cursor_default()
            .occlude()
            .child(container)
            .child(arrow);
        Some(widget.into_any_element())
    }

    /// `getQuickDiffsContainingChange`: the visible quick diffs with a change touching the shown one's lines, in the
    /// model's order, as indices.
    fn quick_diffs_containing(&self, editor: &OpenEditor, change: &QuickDiffChange) -> Vec<usize> {
        let Some(entry) = self.quick_diff_entry(editor) else { return Vec::new() };
        let touching: Vec<usize> = entry.changes.iter().filter(|other| change.modified.start <= other.modified.end && other.modified.start <= change.modified.end).map(|other| other.provider).collect();
        (0..entry.quick_diffs.len()).filter(|index| touching.contains(index) && self.quick_diff_provider_visible(&entry.quick_diffs[*index].id)).collect()
    }

    /// `QuickDiffPickerViewItem`: a select box before the title naming the shown change's quick diff; picking another
    /// shows that one's closest change.
    fn quick_diff_picker(&self, label: &str, providers: Vec<usize>, shown: usize, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
        let foreground = self.foreground_or("dropdown.foreground");
        let key = self.editors.pane_editor().map(|editor| (editor.document().scheme.clone(), editor.document().path.clone()));
        let tracked = bounds.clone();
        div()
            .id("quick-diff-picker")
            .relative()
            .self_center()
            .mr(px(8.))
            .h(px(20.))
            .flex()
            .items_center()
            .pl(px(6.))
            .pr(px(22.))
            .border_1()
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(px(11.))
            .whitespace_nowrap()
            .bg(self.color("dropdown.background"))
            .border_color(self.color("dropdown.border"))
            .text_color(foreground)
            .child(label.to_string())
            .child(self.icon("chevron-down", 16., 16., foreground).absolute().right(px(3.)))
            .child(canvas(move |bounds, _, _| tracked.set(bounds), |_, _, _, _| ()).absolute().inset_0())
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(move |workbench, _: &gpui::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                let Some(entry) = key.as_ref().and_then(|key| workbench.quick_diffs.entries.get(key)) else { return };
                let actions = providers.iter().map(|&provider| MenuAction::Command { id: format!("_quickDiff.switchProvider.{provider}"), title: entry.quick_diffs[provider].label.clone(), enabled: true, checked: provider == shown, alt: None }).collect();
                let context = workbench.key_context(window);
                workbench.show_context_menu_actions(actions, &context, bounds.get(), Vec::new(), window, cx);
            }))
    }

    /// `updateActions`: the `scm/change/title` menu reversed, then next, previous and close. A menu action runs with
    /// `[uri, changes, index]` and closes the widget (`QuickDiffWidgetActionRunner`).
    fn quick_diff_actions(&self, editor: &OpenEditor, entry: &super::quick_diff::Entry, widget: &PeekWidget, window: &Window, cx: &mut Context<Self>) -> Div {
        let foreground = self.foreground_or("icon.foreground");
        let hover = self.color("toolbar.hoverBackground");
        let mut context = self.key_context(window);
        let original = &entry.quick_diffs[widget.provider].original;
        context.insert("originalResource".into(), json!(crate::editor::uri_string(&original.scheme, &original.path)));
        context.insert("originalResourceScheme".into(), json!(original.scheme));
        // The context is the provider's changes and the shown one's index among them.
        let provider_changes: Vec<&QuickDiffChange> = entry.changes.iter().filter(|change| change.provider == widget.provider).collect();
        let context_index = entry.changes[..widget.index].iter().filter(|change| change.provider == widget.provider).count();
        let args = vec![editor.document().uri(), Value::Array(provider_changes.into_iter().map(change_json).collect()), json!(context_index)];
        let mut bar = div().flex_1().flex().justify_end().items_center().pr(px(2.));
        let mut commands: Vec<(String, String)> = Vec::new();
        for action in crate::menus::menu_actions(&self.menus, MenuId::ScmChangeContext, &context) {
            if let MenuAction::Command { id, title, enabled: true, .. } = action {
                commands.push((id, title));
            }
        }
        for (id, title) in commands.into_iter().rev() {
            let icon = match self.command_icons.get(&id) {
                Some(crate::menus::CommandIcon::Codicon(name)) => self.icon(name, 22., 16., foreground),
                _ => div().px(px(4.)).child(title.clone()),
            };
            let args = args.clone();
            let command = id.clone();
            bar = bar.child(
                icon.id(gpui::SharedString::from(format!("quick-diff-{id}")))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(move |action| action.bg(hover))
                    .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        drop(workbench.execute_command(&command, args.clone(), window, cx));
                        workbench.close_quick_diff(cx);
                    }))
                    .child(self.hover_target(gpui::SharedString::from(format!("quick-diff-hover-{id}")), super::super::hover::HoverContent::Text(title), HoverOptions::mouse())),
            );
        }
        bar.child(self.peek_action("arrow-down", "Show Next Change", "editor.action.dirtydiff.next", cx))
            .child(self.peek_action("arrow-up", "Show Previous Change", "editor.action.dirtydiff.previous", cx))
            .child(self.peek_action("close", "Close", "closeQuickDiff", cx))
    }

    /// `_fillBody`: the embedded inline diff editor (no indicators, no overview ruler, no minimap), below the head's
    /// 1px border: the original editor's line numbers, then the code editor of the file.
    fn quick_diff_body(&self, height: f32, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = div().id("quick-diff-body").relative().h(px(height)).flex().overflow_hidden().border_t(px(1.)).border_color(self.color("peekView.border")).bg(self.color("editor.background"));
        let (Some(widget), Some(embedded)) = (self.quick_diffs.widget.as_ref(), self.editors.peek_editor(PeekOwner::QuickDiff)) else { return body };
        let body = body.children(self.quick_diff_original(widget).map(|original| self.quick_diff_original_numbers(original, embedded, &widget.diff, height, window)));
        body.child(self.embedded_code_editor(embedded, window, cx).min_w_0())
    }

    /// diffEditorWidget.ts inline: the original editor up to its line numbers, scrolled with the embedded editor; a
    /// change's original lines face its deleted lines, and its added lines leave a gap below them.
    fn quick_diff_original_numbers(&self, original: &OpenEditor, embedded: &OpenEditor, diff: &diff::LinesDiff, height: f32, window: &mut Window) -> Div {
        let metrics = EditorMetrics::measure(window, self.editor_font(original, window), original.document().lines.len(), LineNumbers::On);
        let line_height = metrics.line_height;
        let added_below = |line: usize| diff.changes.iter().filter(|change| change.original.end - 1 == line).map(|change| change.modified.len()).sum::<usize>() as f32 * line_height;
        let scroll_top = embedded.scroll.top;
        let mut rows = Vec::new();
        let mut top = added_below(0);
        for index in 0..original.document().lines.len() {
            if top > scroll_top + height {
                break;
            }
            if top + line_height >= scroll_top {
                rows.push(self.original_line_number(Some(diff), original, index, metrics).absolute().top(px(top - scroll_top)).left_0().right_0());
            }
            top += line_height + added_below(index + 1);
        }
        div()
            .w(px(metrics.line_numbers_width.max(5.)))
            .flex_none()
            .h_full()
            .relative()
            .overflow_hidden()
            .font_family(metrics.font_family)
            .font_weight(metrics.font_weight)
            .text_size(px(metrics.font_size))
            .line_height(px(line_height))
            .children(rows)
    }
}

/// quickDiffWidget.ts fixes `ignoreTrimWhitespace` to false and `diffAlgorithm` to advanced-wasm.
fn inline_diff(original: &OpenEditor, modified: &OpenEditor) -> diff::LinesDiff {
    let options = diff::DiffOptions { max_computation_time_ms: 5000, ..Default::default() };
    diff::compute_diff(&original.document().lines, &modified.document().lines, options)
}

#[cfg(test)]
mod tests {
    use super::super::quick_diff::{QuickDiff, QuickDiffKind};
    use super::*;

    #[test]
    fn localized_quick_diff_detail_reorders_provider_and_preserves_fallback() {
        let _pack = crate::nls::test_pack::set(json!({
            "vs/workbench/contrib/scm/browser/quickDiffWidget": {
                "changes": "Zmiany {1} z {2} ({0})",
                "change": "Zmiana {1} z {2} ({0})",
                "multiChanges": "Zmiany {0} z {1}"
            }
        }));
        assert_eq!(quick_diff_detail(Some("Git {1}"), 2, 3, true), "Zmiany 2 z 3 (Git {1})");
        assert_eq!(quick_diff_detail(Some("Git"), 1, 1, false), "Zmiana 1 z 1 (Git)");
        assert_eq!(quick_diff_detail(None, 1, 1, true), "Zmiany 1 z 1");
        assert_eq!(quick_diff_detail(None, 1, 1, false), "1 of 1 change");
    }

    #[test]
    fn quick_diff_peek_finds_closest_changes_as_quick_diff_model() {
        let change = |start, end, provider| QuickDiffChange { kind: ChangeKind::Modify, start, end, original_start: start, original_end: end, provider, modified: diff::LineRange { start, end: end + 1 } };
        let changes = [change(3, 4, 0), change(6, 6, 1), change(10, 10, 0)];
        let any = |_: &QuickDiffChange| true;
        let first_provider = |change: &QuickDiffChange| change.provider == 0;
        assert_eq!(next_closest(&changes, 4, true, any), 0);
        assert_eq!(next_closest(&changes, 4, false, any), 1);
        assert_eq!(next_closest(&changes, 4, false, first_provider), 2);
        assert_eq!(next_closest(&changes, 11, true, any), 0);
        assert_eq!(previous_closest(&changes, 3, true, any), 0);
        assert_eq!(previous_closest(&changes, 3, false, any), 2);
        assert_eq!(step_in_provider(&changes, 2, 0, true), 0);
        assert_eq!(step_in_provider(&changes, 0, 0, false), 2);
        assert!(line_intersects(4, &changes[0]));
        assert!(!line_intersects(5, &changes[0]));
        let deletion = QuickDiffChange { kind: ChangeKind::Delete, start: 0, end: 0, original_start: 1, original_end: 2, provider: 0, modified: diff::LineRange { start: 1, end: 1 } };
        assert!(line_intersects(1, &deletion));
        assert_eq!((change_height(&deletion), modified_end_line(&deletion)), (2, 1));
        assert_eq!(change_height(&changes[0]), 4);
    }

    /// A window with `a.txt` holding `text` open, the quick diffs of `originals` (index ref, text, kind, provider id)
    /// computed for it.
    fn quick_diff_window<'a>(cx: &'a mut gpui::TestAppContext, name: &str, text: &str, originals: &[(&str, &str, QuickDiffKind, &str)]) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext) {
        use std::path::Path;
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-quick-diff-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = if cfg!(windows) { dir.join("a.txt") } else { dir.canonicalize().unwrap().join("a.txt") };
        std::fs::write(&file, text).unwrap();
        let (sender, _receiver) = std::sync::mpsc::channel();
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx));
        workbench.update_in(cx, |workbench, window, cx| open_with_originals(workbench, &file, originals, window, cx));
        cx.run_until_parked();
        (workbench, cx)
    }

    fn open_with_originals(workbench: &mut Workbench, file: &std::path::Path, originals: &[(&str, &str, QuickDiffKind, &str)], window: &mut Window, cx: &mut Context<Workbench>) {
        workbench.open_file(file.to_path_buf(), true, window, cx);
        let mut quick_diffs = Vec::new();
        for &(reference, text, kind, id) in originals {
            let original = json!({ "scheme": "git", "path": file.to_string_lossy(), "query": format!("{{\"ref\":\"{reference}\"}}") });
            workbench.try_open_document(&original, &Value::Null, &json!(text), false, cx).unwrap();
            let (scheme, path) = crate::workbench::host_requests::uri_parts(&original).map(|(scheme, path)| (scheme.to_string(), path)).unwrap();
            quick_diffs.push(QuickDiff { id: id.into(), label: "Git".into(), kind, original: crate::diff_editor::Side { scheme, path } });
        }
        let generation = Some(workbench.quick_diffs.generation);
        let model = std::rc::Rc::downgrade(&workbench.editors.active().unwrap().model);
        let entry = super::super::quick_diff::Entry { model, quick_diffs, generation, ..Default::default() };
        workbench.quick_diffs.entries.insert(("file".into(), file.to_path_buf()), entry);
        workbench.update_quick_diff(cx);
    }

    /// quickDiffModel.ts `_diffDelayer`: a diff waits 200 ms after the last edit; until then the changes move with the
    /// text, and formatting the modified lines diffs the text as it is.
    #[gpui::test]
    fn an_edit_is_diffed_once_the_typing_rests(cx: &mut gpui::TestAppContext) {
        let (workbench, cx) = quick_diff_window(cx, "rests", "one\nTWO\nthree", &[("", "one\ntwo\nthree", QuickDiffKind::Primary, "git.quickDiffProvider")]);
        let lines = |changes: &[QuickDiffChange]| changes.iter().map(|change| (change.start, change.end)).collect::<Vec<_>>();
        let drawn = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| lines(workbench.quick_diff_changes(workbench.editors.active().unwrap())));
        assert_eq!(drawn(cx), [(2, 2)]);
        for text in ["ze", "ro\n"] {
            workbench.update(cx, |workbench, cx| {
                workbench.editors.active_mut().unwrap().type_text(text).unwrap();
                workbench.update_quick_diff(cx);
            });
            cx.executor().advance_clock(std::time::Duration::from_millis(150));
            cx.run_until_parked();
        }
        assert_eq!(drawn(cx), [(3, 3)], "the second edit started the wait again");
        assert_eq!(workbench.read_with(cx, |workbench, _| lines(&workbench.quick_diff_line_changes(workbench.editors.active().unwrap()).unwrap())), [(1, 1), (3, 3)]);
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        cx.run_until_parked();
        assert_eq!(drawn(cx), [(1, 1), (3, 3)]);
    }

    #[gpui::test]
    fn an_action_with_more_edits_than_the_log_holds_is_diffed_at_once(cx: &mut gpui::TestAppContext) {
        let text = |changed: &str| format!("{}{changed}\n{}", "a\n".repeat(2200), "b\n".repeat(500));
        let (workbench, cx) = quick_diff_window(cx, "log", &text("TWO"), &[("", &text("two"), QuickDiffKind::Primary, "git.quickDiffProvider")]);
        let last = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.quick_diff_changes(workbench.editors.active().unwrap()).last().map(|change| (change.start, change.end)));
        assert_eq!(last(cx), Some((2201, 2201)));
        workbench.update(cx, |workbench, cx| {
            let every_other_line = (0..1100).map(|line| (Position::new(line * 2, 0), Position::new(line * 2 + 1, 0), String::new(), false)).collect();
            workbench.editors.active_mut().unwrap().execute_edits(every_other_line, None, crate::editor::EditReason::Unknown("test")).unwrap();
            workbench.update_quick_diff(cx);
        });
        assert_eq!(last(cx), Some((1602, 1602)), "until then the change stays on the lines there are");
        cx.run_until_parked();
        assert_eq!(last(cx), Some((1101, 1101)));
    }

    /// quickDiffModelService: each text model has its own quick diff model, so a file that closed and opened again with
    /// other text has none of the old marks, though an extension follows it and its version is 1 again.
    #[gpui::test]
    fn a_file_opened_again_has_no_marks_of_its_old_text(cx: &mut gpui::TestAppContext) {
        let (workbench, cx) = quick_diff_window(cx, "again", "one\nTWO\nthree", &[("", "one\ntwo\nthree", QuickDiffKind::Primary, "git.quickDiffProvider")]);
        let drawn = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.quick_diff_changes(workbench.editors.active().unwrap()).len());
        assert_eq!(drawn(cx), 1);
        let file = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().path.clone());
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.handle_quick_diff_request("$createSourceControlDiffInformation", &[json!(3), exthost::scan::file_uri(&file)], cx));
            drop(workbench.execute_command("workbench.action.closeActiveEditor", Vec::new(), window, cx));
        });
        cx.run_until_parked();
        std::fs::write(&file, "one\ntwo\nthree").unwrap();
        workbench.update_in(cx, |workbench, window, cx| {
            assert!(workbench.editors.active().is_none());
            workbench.open_file(file.clone(), true, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(drawn(cx), 0);
    }

    #[gpui::test]
    fn quick_diff_peek_shows_next_changes_and_closes(cx: &mut gpui::TestAppContext) {
        // The index (primary) has the staged `TWO`; HEAD (secondary) still has `two`. Both have `eight`.
        let originals = [("", "one\nTWO\nthree\nfour\nfive\nsix\nseven\neight", QuickDiffKind::Primary, "git.quickDiffProvider"), ("HEAD", "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight", QuickDiffKind::Secondary, "git.secondaryQuickDiffProvider")];
        let (workbench, cx) = quick_diff_window(cx, "peek", "one\nTWO\nthree\nfour\nfive\nsix\nseven\nEIGHT", &originals);
        let run = |command: &'static str, cx: &mut gpui::VisualTestContext| {
            workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
            workbench.read_with(cx, |workbench, _| {
                let widget = workbench.quick_diffs.widget.as_ref()?;
                let editor = workbench.editors.active().unwrap();
                Some((widget.index, editor.view_zone(widget.zone_id).unwrap().anchor.unwrap().line, editor.selection().head.line))
            })
        };
        // HEAD's line 8 change repeats the index's, so the changes are HEAD's line 2 and the index's line 8.
        let changes = workbench.read_with(cx, |workbench, _| workbench.quick_diff_changes(workbench.editors.active().unwrap()).iter().map(|change| (change.start, change.provider)).collect::<Vec<_>>());
        assert_eq!(changes, [(2, 1), (8, 0)]);
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.quick_diff_decoration_count()), 2);
        // From the cursor on line 1 the closest change is line 2; the zone sits below it and the cursor moves there.
        assert_eq!(run("editor.action.dirtydiff.next", cx), Some((0, 1, 1)));
        // Next stays among the shown quick diff's changes; the picker switches to the other one.
        assert_eq!(run("editor.action.dirtydiff.next", cx), Some((0, 1, 1)));
        assert_eq!(run("_quickDiff.switchProvider.0", cx), Some((1, 1, 1)));
        assert_eq!(run("closeQuickDiff", cx), None);
        assert_eq!(run("editor.action.dirtydiff.previous", cx), Some((0, 1, 1)));
        assert_eq!(run("closeQuickDiff", cx), None);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_quickDiff.toggleProviderVisibility", vec![json!("git.secondaryQuickDiffProvider")], window, cx)));
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.quick_diff_decoration_count()), 1);
        assert_eq!(run("editor.action.dirtydiff.next", cx), Some((1, 7, 7)));
        assert_eq!(run("closeQuickDiff", cx), None);
        assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().view_zones.is_empty()));
        // From line 8 the only visible earlier change is hidden, so it falls back to the last change, as upstream.
        assert_eq!(run("workbench.action.editor.previousChange", cx), None);
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selection().head.line), 7);
    }

    /// quickDiffWidget.ts follows its own `QuickDiffModel`: the late diff of another file leaves the peek and the cursor.
    #[gpui::test]
    fn the_diff_of_one_file_leaves_the_peek_of_another(cx: &mut gpui::TestAppContext) {
        let (workbench, cx) = quick_diff_window(cx, "two-files", "one\ntwo\nTHREE", &[("", "one\ntwo\nthree", QuickDiffKind::Primary, "git.quickDiffProvider")]);
        let first = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().path.clone());
        let second = first.with_file_name("b.txt");
        std::fs::write(&second, "a\nB\nc\nD").unwrap();
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.editors.active_mut().unwrap().type_text("zero\n").unwrap();
            workbench.update_quick_diff(cx);
            open_with_originals(workbench, &second, &[("", "a\nb\nc\nd", QuickDiffKind::Primary, "git.quickDiffProvider")], window, cx);
        });
        cx.run_until_parked();
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("editor.action.dirtydiff.next", Vec::new(), window, cx)));
        let peek = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.quick_diffs.widget.as_ref().map(|widget| widget.index), workbench.editors.active().unwrap().selection().head.line));
        let changes = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.quick_diffs.entries[&("file".to_string(), first.clone())].changes.len());
        assert_eq!((peek(cx), changes(cx)), ((Some(0), 1), 1));
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        cx.run_until_parked();
        assert_eq!((peek(cx), changes(cx)), ((Some(0), 1), 2), "the first file has its new diff, the second its peek");
    }

    /// quickDiffWidget.ts `_fillBody`: the body is an inline diff editor of the file's own model, the deleted lines in
    /// its view zones; `toggleQuickDiffWidgetFocus` moves the text focus into it and back, and typing in it edits the file.
    #[gpui::test]
    fn quick_diff_peek_body_is_an_editor_of_the_model(cx: &mut gpui::TestAppContext) {
        let originals = [("", "one\ntwo\nthree", QuickDiffKind::Primary, "git.quickDiffProvider")];
        let (workbench, cx) = quick_diff_window(cx, "embedded", "one\nTWO\nthree", &originals);
        let run = |command: &'static str, cx: &mut gpui::VisualTestContext| {
            workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
            cx.run_until_parked();
        };
        run("editor.action.dirtydiff.next", cx);
        let embedded = workbench.read_with(cx, |workbench, _| {
            let embedded = workbench.editors.peek_editor(PeekOwner::QuickDiff).expect("the body is an embedded editor");
            assert!(std::rc::Rc::ptr_eq(&embedded.model, &workbench.editors.pane_editor().unwrap().model));
            let widget = workbench.quick_diffs.widget.as_ref().unwrap();
            assert_eq!(widget.deleted_zones.len(), 1, "`two` is a view zone of the embedded editor");
            assert!(embedded.view_zone(widget.deleted_zones[0].0).is_some());
            assert_eq!(embedded.highlights, vec![(1, 0..3)], "the outer cursor's word highlight is drawn in every editor of the model");
            embedded.model_id
        });
        run("toggleQuickDiffWidgetFocus", cx);
        // #351216: the embedded editor's cursor waits on the change.
        let focused = workbench.read_with(cx, |workbench, _| {
            let editor = workbench.editors.active().unwrap();
            (editor.model_id, editor.selection().head)
        });
        assert_eq!(focused, (embedded, Position::new(1, 0)));
        run("cursorTop", cx);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("type", vec![json!({ "text": "x" })], window, cx)));
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| {
            assert_eq!(workbench.editors.pane_editor().unwrap().document().lines[0], "xone");
            assert!(workbench.quick_diff_visible(), "an edit outside the change keeps the peek");
        });
        run("toggleQuickDiffWidgetFocus", cx);
        assert_ne!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().model_id), embedded);
        run("closeQuickDiff", cx);
        assert!(workbench.read_with(cx, |workbench, _| workbench.editors.peek_editor(PeekOwner::QuickDiff).is_none()));
    }

    /// #349944: quickDiffWidget.ts `_fillBody` no longer pins `verticalScrollbarSize` to 14, the embedded diff editor
    /// reads `editor.scrollbar.verticalScrollbarSize` and `horizontalScrollbarSize` as the editor it is shown in.
    #[gpui::test]
    fn the_quick_diff_peek_reads_the_scrollbar_sizes(cx: &mut gpui::TestAppContext) {
        let originals = [("", "one\ntwo\nthree", QuickDiffKind::Primary, "git.quickDiffProvider")];
        let (workbench, cx) = quick_diff_window(cx, "scrollbar-sizes", "one\nTWO\nthree", &originals);
        workbench.update_in(cx, |workbench, window, cx| {
            let mut settings = workbench.settings.lock().unwrap();
            settings.update_value_derived("editor.scrollbar.verticalScrollbarSize", Some(&json!(30))).unwrap();
            settings.update_value_derived("editor.scrollbar.horizontalScrollbarSize", Some(&json!(20))).unwrap();
            drop(settings);
            drop(workbench.execute_command("editor.action.dirtydiff.next", Vec::new(), window, cx));
        });
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        let (outer, embedded) = workbench.read_with(cx, |workbench, _| {
            let embedded = workbench.editors.peek_editor(PeekOwner::QuickDiff).expect("the peek is open").model_id;
            (workbench.editors.viewport, workbench.code_editor_viewport(embedded))
        });
        assert_eq!((outer.vertical_scrollbar_width, outer.horizontal_scrollbar_height), (30., 20.));
        assert_eq!((embedded.vertical_scrollbar_width, embedded.horizontal_scrollbar_height), (30., 20.));
        assert_ne!(embedded.width, outer.width, "the embedded editor was laid out in the peek");
    }

    /// zoneWidget.ts `ZoneWidget.dispose` removes the zone from its own editor: the peek closed after its editor moved
    /// to another group leaves no empty zone behind.
    #[gpui::test]
    fn closing_the_quick_diff_in_another_group_removes_its_zone(cx: &mut gpui::TestAppContext) {
        let originals = [("", "one\ntwo\nthree", QuickDiffKind::Primary, "git.quickDiffProvider")];
        let (workbench, cx) = quick_diff_window(cx, "other-group", "one\nTWO\nthree", &originals);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("editor.action.dirtydiff.next", Vec::new(), window, cx)));
        cx.run_until_parked();
        let zones = |workbench: &Workbench| workbench.editors.all_tabs().find(|editor| editor.document().scheme == "file").unwrap().view_zones.len();
        assert_eq!(workbench.read_with(cx, |workbench, _| zones(workbench)), 1, "the peek's zone");
        crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
        workbench.update(cx, |workbench, cx| workbench.close_quick_diff(cx));
        assert_eq!(workbench.read_with(cx, |workbench, _| zones(workbench)), 0);
    }
}
