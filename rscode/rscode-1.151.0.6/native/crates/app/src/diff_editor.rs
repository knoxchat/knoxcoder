//! The diff editor's input and view model: diffEditorInput.ts (labels), diffEditorViewModel.ts (the diff of two
//! models, recomputed when either changes) and diffEditorViewZones.ts `computeRangeAlignment` (the whitespace that
//! keeps both sides aligned). Drawn by `workbench/diff_editor_view.rs`.

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use diff::{DiffAlgorithm, DiffOptions, LineRange, LineRangeMapping, LinesDiff, RangeMapping};
use gpui::Task;

use crate::editor::folding::tracked;
use crate::editor::{OpenEditor, Position, Selection, TextModel, split_query};

pub mod unchanged_regions;

use unchanged_regions::{OutlineSymbol, UnchangedDrag, UnchangedKey, UnchangedRegion};

/// diffEditorViewModel.ts `debouncer`.
pub const DIFF_DELAY: Duration = Duration::from_millis(200);

/// The scheme of a diff editor's tab entry: the group keeps it as an editor without text, its `DiffInput` names the
/// two models it shows.
pub const DIFF_EDITOR_SCHEME: &str = "diff-editor";

/// One side's model, as `EditorGroup::model` finds it.
#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    pub scheme: String,
    pub path: PathBuf,
}

impl Side {
    pub fn name(&self) -> String {
        split_query(&self.scheme, &self.path).0.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

/// `DiffEditorInput`: the original and modified resources and the preferred label. The preferred description is
/// left out: the port's tabs show no descriptions yet.
pub struct DiffInput {
    pub original: Side,
    pub modified: Side,
    pub label: Option<String>,
    pub diff: Option<ComputedDiff>,
    pub pending_diff: Option<PendingDiff>,
    /// What the first diff reveals, the `selection` option or null for the first change, and the cursor when it opened.
    pub reveal: Option<(serde_json::Value, Selection)>,
    /// The view mode the editor draws now: inline by setting or below the breakpoint.
    pub inline_now: bool,
    /// The view zones of the current diff and view mode, both sides.
    pub zones: Vec<DiffZone>,
    /// The modified side's zones as placed in its model: view zone id and zone.
    pub placed_zones: Vec<(u32, DiffZone)>,
    /// The collapsed unchanged regions with `diffEditor.hideUnchangedRegions.enabled`.
    pub unchanged: Vec<UnchangedRegion>,
    pub unchanged_key: Option<UnchangedKey>,
    /// The placeholder view zones of the modified side: view zone id and region index.
    pub placed_unchanged: Vec<(u32, usize)>,
    /// The modified editor's cursor lines the regions last revealed, and the bar being dragged.
    pub unchanged_cursors: Vec<usize>,
    pub unchanged_drag: Option<UnchangedDrag>,
    /// The modified model's document symbols for the breadcrumbs, and the model version they were asked for.
    pub symbols: Vec<OutlineSymbol>,
    pub symbols_version: Option<u32>,
    /// The modified side's code editor: its model's, with its own cursors, scroll and view zones, as
    /// diffEditorWidget.ts creates a CodeEditorWidget per side. `EditorGroup` attaches it on open.
    pub modified_editor: Option<OpenEditor>,
    /// The original side's code editor, attached with the modified one: its own cursor, not a text editor's.
    pub original_editor: Option<OpenEditor>,
    /// The original editor has the focus (`getFocusedCodeEditor`): editor commands, find and the cursor act in it.
    pub original_focused: bool,
    /// Side by side, the original editor's diff zones and unchanged region placeholders as placed in it.
    pub placed_original_zones: Vec<(u32, DiffZone)>,
    pub placed_original_unchanged: Vec<(u32, usize)>,
    /// The scroll each side editor (original, modified) had after the last sync: a side whose axis differs
    /// from its recorded value scrolled on that axis.
    pub synced_scroll: [crate::editor::Scroll; 2],
    /// The custom editor showing the diff in place of the text diff editor (customEditors.ts `createDiffEditorInput`).
    pub custom: Option<CustomDiff>,
    /// A diff widget a view embeds with fixed options (testResultsOutput.ts `diffEditorOptions`), not a diff editor.
    pub embedded: bool,
}

/// A custom editor's diff: its view type, and whether it is one `CustomEditorDiffInput` (inline) rather than a
/// `DiffEditorInput` of a webview per side.
#[derive(Clone, PartialEq)]
pub struct CustomDiff {
    pub view_type: String,
    pub inline: bool,
}

/// The diff of the models' versions it was computed for, its ranges moved with the edits up to the versions `shown`.
pub struct ComputedDiff {
    pub versions: (u32, u32),
    pub shown: (u32, u32),
    pub options: DiffOptions,
    /// `IDocumentDiff.identical`.
    pub identical: bool,
    pub diff: LinesDiff,
}

impl ComputedDiff {
    /// The diff of two texts of the models' `versions`, their lines ended by `\n`.
    pub fn of(original: &str, modified: &str, versions: (u32, u32), options: DiffOptions) -> Self {
        let lines = |text: &str| -> Vec<String> { text.split('\n').map(str::to_owned).collect() };
        ComputedDiff { versions, shown: versions, options, identical: original == modified, diff: diff::compute_diff(&lines(original), &lines(modified), options) }
    }

    /// Moves the ranges with the models' edits (`None` for a missing side) as diffEditorDecorations.ts's decorations
    /// move (`AlwaysGrowsWhenTypingAtEdges`). More edits than a model logs leave no change to show.
    pub fn follow(&mut self, original: Option<&TextModel>, modified: Option<&TextModel>) {
        let changes = &mut self.diff.changes;
        let sides = [
            (original, &mut self.shown.0, (|change| &mut change.original) as LinesOf, (|inner| &mut inner.original) as CharactersOf),
            (modified, &mut self.shown.1, |change| &mut change.modified, |inner| &mut inner.modified),
        ];
        for (model, shown, lines, characters) in sides {
            let Some(model) = model.filter(|model| model.version_id != *shown) else { continue };
            match model.edits_since(*shown) {
                Some(edits) => edits.for_each(|edit| move_changes(changes, edit, lines, characters)),
                None => changes.clear(),
            }
            keep_apart(changes, lines, characters);
            *shown = model.version_id;
        }
    }
}

type LinesOf = fn(&mut LineRangeMapping) -> &mut LineRange;
type CharactersOf = fn(&mut RangeMapping) -> &mut diff::Range;

/// One deletion over two changes leaves both on the line it ends in: the second one starts below the first.
fn keep_apart(changes: &mut [LineRangeMapping], lines: LinesOf, characters: CharactersOf) {
    let mut free = 1;
    for change in changes {
        let range = lines(change);
        range.start = range.start.max(free);
        range.end = range.end.max(range.start);
        free = range.end;
        let (first, last) = (diff::Position { line: range.start, column: 1 }, diff::Position { line: range.end, column: 1 });
        for inner in change.inner_changes.iter_mut().flatten() {
            let range = characters(inner);
            *range = diff::Range { start: range.start.clamp(first, last), end: range.end.clamp(first, last) };
        }
    }
}

/// Moves one side of `changes` with an edit (start, end, new end).
fn move_changes(changes: &mut [LineRangeMapping], edit: (Position, Position, Position), lines: LinesOf, characters: CharactersOf) {
    let (start, end, new_end) = edit;
    let moved = |position: diff::Position, stick_to_previous: bool| {
        let to = tracked(Position::new(position.line - 1, position.column - 1), start, end, new_end, stick_to_previous);
        diff::Position { line: to.line + 1, column: to.column + 1 }
    };
    for change in changes {
        let range = lines(change);
        *range = moved_lines(*range, edit);
        for inner in change.inner_changes.iter_mut().flatten() {
            let range = characters(inner);
            let from = moved(range.start, true);
            *range = diff::Range { start: from, end: moved(range.end, false).max(from) };
        }
    }
}

/// Where the lines of `range` are after an edit (start, end, new end): a line typed at an edge is one of them.
fn moved_lines(range: LineRange, (start, end, new_end): (Position, Position, Position)) -> LineRange {
    let first = tracked(Position::new(range.start - 1, 0), start, end, new_end, true).line + 1;
    if range.is_empty() {
        return LineRange::new(first, first);
    }
    // The end column stands for `Number.MAX_SAFE_INTEGER` clamped to the line's end: past every edit on that line.
    let last = tracked(Position::new(range.end - 2, u32::MAX as usize), start, end, new_end, false).line + 1;
    LineRange::new(first, last + 1)
}

/// A diff to come: of which versions and options, and its task, which stops when this is dropped.
pub struct PendingDiff {
    /// Finds the file again: a multi diff editor can list the same two sides twice.
    pub key: Rc<()>,
    /// The last ones seen, which a running diff can be behind.
    pub versions: (u32, u32),
    pub options: DiffOptions,
    /// Past its delay: it finishes before the diff of a later edit starts.
    pub running: bool,
    /// When a running diff fell behind `versions`: the delay of the next one starts there.
    pub edited: Instant,
    pub _task: Task<()>,
}

/// After which delay a diff of the models' `versions` starts: at once the first time and after a changed option, else
/// 200 ms after the last edit. `None` while the shown or the pending one will do.
pub fn next_diff(shown: Option<&ComputedDiff>, pending: &mut Option<PendingDiff>, versions: (u32, u32), options: DiffOptions, now: Instant) -> Option<Duration> {
    if shown.is_some_and(|shown| shown.versions == versions && shown.options == options) {
        *pending = None;
        return None;
    }
    if let Some(pending) = pending.as_mut().filter(|pending| pending.options == options) {
        if pending.versions == versions {
            return None;
        }
        if pending.running {
            (pending.versions, pending.edited) = (versions, now);
            return None;
        }
    }
    let edited = shown.is_some_and(|shown| shown.options == options);
    Some(if edited { DIFF_DELAY } else { Duration::ZERO })
}

impl DiffInput {
    pub fn new(original: Side, modified: Side, label: Option<String>) -> Self {
        DiffInput { original, modified, label, diff: None, pending_diff: None, reveal: None, inline_now: false, zones: Vec::new(), placed_zones: Vec::new(), unchanged: Vec::new(), unchanged_key: None, placed_unchanged: Vec::new(), unchanged_cursors: Vec::new(), unchanged_drag: None, symbols: Vec::new(), symbols_version: None, modified_editor: None, original_editor: None, original_focused: false, placed_original_zones: Vec::new(), placed_original_unchanged: Vec::new(), synced_scroll: [crate::editor::Scroll::default(); 2], custom: None, embedded: false }
    }

    /// `computeLabels` name: the preferred label, else `original ↔ modified`; customEditorDiffInput.ts `getName`
    /// of an inline custom editor diff: `original - modified`.
    pub fn name(&self) -> String {
        match &self.label {
            Some(label) => label.clone(),
            None if self.custom.as_ref().is_some_and(|custom| custom.inline) => format!("{} - {}", self.original.name(), self.modified.name()),
            None => format!("{} \u{2194} {}", self.original.name(), self.modified.name()),
        }
    }

    /// `computeLabels` title (medium verbosity): the sides' paths joined with ` ↔ `, after the preferred label.
    pub fn title(&self, path_label: impl Fn(&Side) -> String) -> String {
        // customEditorDiffInput.ts `getTitle`: the name, as no description is passed.
        if self.custom.as_ref().is_some_and(|custom| custom.inline) {
            return self.name();
        }
        let (original, modified) = (path_label(&self.original), path_label(&self.modified));
        let title = if original == modified { modified } else { format!("{original} \u{2194} {modified}") };
        match &self.label {
            Some(label) => format!("{label} ({title})"),
            None => title,
        }
    }

    /// `updateUnchangedRegions` when the diff changed; without `hide_unchanged` (minimum and context line counts) no
    /// region, as the view model resets them when the option goes off.
    pub fn update_unchanged(&mut self, original: &TextModel, modified: &TextModel, hide_unchanged: Option<(usize, usize)>) {
        let Some(counts) = hide_unchanged else {
            self.unchanged.clear();
            self.unchanged_key = None;
            return;
        };
        let computed = self.diff.as_ref().expect("a diff to hide the unchanged lines of");
        unchanged_regions::update(&mut self.unchanged, &mut self.unchanged_key, computed, Some(original), Some(modified), counts);
    }
}

/// diffEditorSash.ts `SashLayout._computeSashLeft` with diffEditor.ts `splitViewDefaultRatio: 0.5`: the sash's left
/// in `width` at `ratio` (`None`: the default), each side at least 100px wide unless there is no room for both.
pub fn sash_left(ratio: Option<f32>, width: f32) -> f32 {
    const MINIMUM_EDITOR_WIDTH: f32 = 100.;
    let midpoint = (0.5 * width).floor();
    if width <= MINIMUM_EDITOR_WIDTH * 2. {
        return midpoint;
    }
    ratio.map_or(midpoint, |ratio| (ratio * width).floor()).clamp(MINIMUM_EDITOR_WIDTH, width - MINIMUM_EDITOR_WIDTH)
}

/// diffEditorOptions.ts `validateDiffEditorOptions` and mergeEditor/model/diffComputer.ts.
/// Keep the port's existing built-in behavior for legacy and its old name smart.
pub fn diff_algorithm(value: &serde_json::Value) -> DiffAlgorithm {
    match value.as_str() {
        Some("advanced" | "experimental" | "legacy" | "smart") => DiffAlgorithm::Advanced,
        _ => DiffAlgorithm::Package,
    }
}

/// `diffEditor.*` settings the view reads, with diffEditor.ts defaults.
pub fn diff_options(setting: impl Fn(&str) -> serde_json::Value) -> DiffOptions {
    DiffOptions {
        algorithm: diff_algorithm(&setting("diffEditor.diffAlgorithm")),
        ignore_trim_whitespace: setting("diffEditor.ignoreTrimWhitespace").as_bool().unwrap_or(true),
        max_computation_time_ms: setting("diffEditor.maxComputationTime").as_u64().unwrap_or(5000),
        compute_moves: setting("diffEditor.experimental.showMoves").as_bool().unwrap_or(false),
        extend_to_subwords: false,
    }
}

/// `ILineRangeAlignment`: lines of both sides drawn at the same height; `changed` when they belong to a change.
#[derive(Clone, Debug, PartialEq)]
pub struct Alignment {
    pub original: LineRange,
    pub modified: LineRange,
    pub original_height: f32,
    pub modified_height: f32,
    pub changed: bool,
}

/// `getAdditionalLineHeights` without wrapped lines: the other view zones' heights by the 1-based line they follow
/// (0 above the first line), sorted, the zones of one line together.
pub fn additional_heights(zones: impl Iterator<Item = (usize, f32)>) -> Vec<(usize, f32)> {
    let mut zones: Vec<(usize, f32)> = zones.collect();
    zones.sort_by_key(|zone| zone.0);
    let mut joined: Vec<(usize, f32)> = Vec::new();
    for (line, height) in zones {
        match joined.last_mut() {
            Some(last) if last.0 == line => last.1 += height,
            _ => joined.push((line, height)),
        }
    }
    joined
}

/// `computeRangeAlignment` without wrapped lines: per change, the stretches the inner changes break it into when
/// `inner_hunk_alignment` (side by side), else the whole change; outside the changes, one line of each side per other
/// view zone (`additional_heights`), so the zones of one side leave room in the other.
pub fn range_alignment(diff: &LinesDiff, original_lines: &[String], inner_hunk_alignment: bool, original_zones: &[(usize, f32)], modified_zones: &[(usize, f32)], line_height: f32) -> Vec<Alignment> {
    let mut queues = ZoneQueues { original: original_zones, modified: modified_zones, line_height };
    let mut result = Vec::new();
    let (mut last_original_line, mut last_modified_line) = (0, 0);
    for change in &diff.changes {
        queues.align_outside(change.original.start, change.modified.start, last_original_line, last_modified_line, &mut result);
        let mut first = true;
        let mut last_original = change.original.start;
        let mut last_modified = change.modified.start;
        let mut emit = |original_end: usize, modified_end: usize, force: bool, queues: &mut ZoneQueues, result: &mut Vec<Alignment>| {
            if original_end < last_original || modified_end < last_modified {
                return;
            }
            if first {
                first = false;
            } else if !force && (original_end == last_original || modified_end == last_modified) {
                return;
            }
            let original = LineRange::new(last_original, original_end);
            let modified = LineRange::new(last_modified, modified_end);
            if original.is_empty() && modified.is_empty() {
                return;
            }
            let original_height = original.len() as f32 * line_height + take_before(&mut queues.original, original_end);
            let modified_height = modified.len() as f32 * line_height + take_before(&mut queues.modified, modified_end);
            result.push(Alignment { original, modified, original_height, modified_height, changed: true });
            last_original = original_end;
            last_modified = modified_end;
        };
        if inner_hunk_alignment {
            for inner in change.inner_changes.iter().flatten() {
                if inner.original.start.column > 1 && inner.modified.start.column > 1 {
                    emit(inner.original.start.line, inner.modified.start.line, false, &mut queues, &mut result);
                }
                let max_column = original_lines.get(inner.original.end.line - 1).map_or(usize::MAX, |line| line.chars().count() + 1);
                if inner.original.end.column < max_column {
                    emit(inner.original.end.line, inner.modified.end.line, false, &mut queues, &mut result);
                }
            }
        }
        emit(change.original.end, change.modified.end, true, &mut queues, &mut result);
        (last_original_line, last_modified_line) = (change.original.end, change.modified.end);
    }
    queues.align_outside(usize::MAX, usize::MAX, last_original_line, last_modified_line, &mut result);
    result
}

/// The other view zones of both sides not aligned yet.
struct ZoneQueues<'a> {
    original: &'a [(usize, f32)],
    modified: &'a [(usize, f32)],
    line_height: f32,
}

impl ZoneQueues<'_> {
    /// `handleAlignmentsOutsideOfDiffs`: each zone before the lines, nearest first, aligned with the line of the other
    /// side as far from the last change (zones on both lines at once together).
    fn align_outside(&mut self, until_original: usize, until_modified: usize, last_original: usize, last_modified: usize, result: &mut Vec<Alignment>) {
        loop {
            let original = self.original.first().copied().filter(|zone| zone.0 < until_original);
            let modified = self.modified.first().copied().filter(|zone| zone.0 < until_modified);
            let distance = |zone: Option<(usize, f32)>, last: usize| zone.map_or(usize::MAX, |zone| zone.0 - last);
            let (original_distance, modified_distance) = (distance(original, last_original), distance(modified, last_modified));
            let (original, modified) = match (original, modified) {
                (None, None) => break,
                _ if original_distance < modified_distance => {
                    let original = original.expect("nearer than none");
                    self.original = &self.original[1..];
                    (original, (original.0 - last_original + last_modified, 0.))
                }
                _ if original_distance > modified_distance => {
                    let modified = modified.expect("nearer than none");
                    self.modified = &self.modified[1..];
                    ((modified.0 - last_modified + last_original, 0.), modified)
                }
                (Some(original), Some(modified)) => {
                    (self.original, self.modified) = (&self.original[1..], &self.modified[1..]);
                    (original, modified)
                }
                _ => unreachable!("equal distances are of two zones"),
            };
            result.push(Alignment {
                original: LineRange::new(original.0, original.0 + 1),
                modified: LineRange::new(modified.0, modified.0 + 1),
                original_height: self.line_height + original.1,
                modified_height: self.line_height + modified.1,
                changed: false,
            });
        }
    }
}

/// `takeWhile(v => v.lineNumber < end)`: the heights of the zones before `end`, taken off the queue.
fn take_before(queue: &mut &[(usize, f32)], end: usize) -> f32 {
    let count = queue.iter().take_while(|zone| zone.0 < end).count();
    let height = queue[..count].iter().map(|zone| zone.1).sum();
    *queue = &queue[count..];
    height
}

/// Which editor a view zone goes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoneSide {
    Original,
    Modified,
}

/// What a diff view zone shows.
#[derive(Clone, Debug, PartialEq)]
pub enum ZoneContent {
    /// `createFakeLinesDiv`: the diagonal fill of the side with fewer lines.
    Fill,
    /// The inline view's deleted lines (`line-delete`), with the change they belong to.
    Deleted { original: LineRange, change: usize },
}

/// A view zone of the diff: below `after_line` (1-based, 0 above the first line), `height` pixels tall.
#[derive(Clone, Debug, PartialEq)]
pub struct DiffZone {
    pub side: ZoneSide,
    pub after_line: usize,
    pub height: f32,
    pub content: ZoneContent,
}

/// The view zones of `diffEditorViewZones.ts` for `alignments`: the diagonal fill under the shorter side of each
/// stretch; inline, a change shows its deleted lines above it in the modified editor, and the original editor, which
/// shows only its line numbers, the space of the modified lines below it.
pub fn view_zones(diff: &LinesDiff, alignments: &[Alignment], side_by_side: bool, line_height: f32) -> Vec<DiffZone> {
    let mut zones = Vec::new();
    for alignment in alignments {
        if alignment.changed && !side_by_side {
            if !alignment.original.is_empty() {
                let change = diff.changes.iter().position(|change| change.original.start <= alignment.original.start && alignment.original.end <= change.original.end).unwrap_or(0);
                let height = alignment.original.len() as f32 * line_height;
                zones.push(DiffZone { side: ZoneSide::Modified, after_line: alignment.modified.start - 1, height, content: ZoneContent::Deleted { original: alignment.original, change } });
            }
            if alignment.modified_height > 0. {
                zones.push(DiffZone { side: ZoneSide::Original, after_line: alignment.original.end - 1, height: alignment.modified_height, content: ZoneContent::Fill });
            }
            continue;
        }
        let delta = alignment.modified_height - alignment.original_height;
        if delta > 0. {
            zones.push(DiffZone { side: ZoneSide::Original, after_line: alignment.original.end - 1, height: delta, content: ZoneContent::Fill });
        } else if delta < 0. {
            zones.push(DiffZone { side: ZoneSide::Modified, after_line: alignment.modified.end - 1, height: -delta, content: ZoneContent::Fill });
        }
    }
    zones
}

/// diffEditorWidget.ts `mapToOtherSide`: `selection` of the side `mappings` map from, on the other side: the hull
/// (`Range.plusRange`) of where its start and its end land.
pub fn map_to_other_side(selection: Selection, mappings: &[LineRangeMapping]) -> Selection {
    let one_based = |position: Position| diff::Position { line: position.line + 1, column: position.column + 1 };
    let zero_based = |position: diff::Position| Position::new(position.line - 1, position.column - 1);
    let (start_from, start_to) = translate_position(one_based(selection.start()), mappings);
    let (end_from, end_to) = translate_position(one_based(selection.end()), mappings);
    Selection { anchor: zero_based(start_from.min(end_from)), head: zero_based(start_to.max(end_to)) }
}

/// utils.ts `translatePosition`: the range on the mappings' modified side that 1-based `position` of their original
/// side lands on.
pub(crate) fn translate_position(position: diff::Position, mappings: &[LineRangeMapping]) -> (diff::Position, diff::Position) {
    let at = |line, column| (diff::Position { line, column }, diff::Position { line, column });
    let Some(mapping) = mappings.iter().rfind(|mapping| mapping.original.start <= position.line) else {
        return (position, position);
    };
    if mapping.original.end <= position.line {
        return at(position.line + mapping.modified.end - mapping.original.end, position.column);
    }
    let Some(inner_changes) = &mapping.inner_changes else {
        return at(mapping.modified.start, 1);
    };
    let Some(inner) = inner_changes.iter().rfind(|inner| inner.original.start <= position) else {
        return at(position.line + mapping.modified.start - mapping.original.start, position.column);
    };
    if inner.original.start <= position && position <= inner.original.end {
        return (inner.modified.start, inner.modified.end);
    }
    // `lengthBetweenPositions(original end, position).addToPosition(modified end)`.
    let (from, to) = (inner.original.end, inner.modified.end);
    match from.line == position.line {
        true => at(to.line, to.column + position.column - from.column),
        false => at(to.line + position.line - from.line, position.column),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('\n').map(str::to_string).collect()
    }

    #[test]
    fn the_changes_stay_in_order_and_on_the_lines_whatever_the_edits_delete() {
        let (original, modified) = ("a\nb\nc\nd\ne\nf\ng\nh", "a\nB\nc\nd\nE\nf\ng\nx\nh");
        let shown = |edits: &[((usize, usize), (usize, usize), &str)]| {
            let (original, mut modified) = (crate::editor::test_editor(original, "\n"), crate::editor::test_editor(modified, "\n"));
            let mut computed = ComputedDiff::of(&original.document().lines.join("\n"), &modified.document().lines.join("\n"), (1, 1), DiffOptions::default());
            for &((start_line, start), (end_line, end), text) in edits {
                modified.execute_edits(vec![(Position::new(start_line, start), Position::new(end_line, end), text.to_owned(), false)], None, crate::editor::EditReason::ApplyEdits);
            }
            computed.follow(Some(&original.text_model()), Some(&modified.text_model()));
            let line_count = modified.document().lines.len();
            assert!(computed.diff.changes.iter().flat_map(|change| change.inner_changes.iter().flatten().map(move |inner| (change, inner))).all(|(change, inner)| change.modified.start <= inner.modified.start.line && inner.modified.end.line <= change.modified.end));
            assert!(computed.diff.changes.iter().all(|change| change.modified.end <= line_count + 1));
            // Reads each side in order: it fails on overlapping changes.
            range_alignment(&computed.diff, &original.document().lines, true, &[(1, 10.), (8, 10.)], &[(line_count, 10.)], 18.);
            computed.diff.changes.iter().map(|change| change.modified.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(shown(&[]), ["[2,3)", "[5,6)", "[8,9)"]);
        assert_eq!(shown(&[((1, 0), (1, 0), "0\n")]), ["[2,4)", "[6,7)", "[9,10)"], "a line typed at its start grows a change");
        assert_eq!(shown(&[((1, 0), (4, 1), "")]), ["[2,3)", "[3,3)", "[5,6)"], "both changes deleted into one line");
        assert_eq!(shown(&[((0, 0), (8, 1), "")]), ["[1,2)", "[2,2)", "[2,2)"], "the whole text deleted");
    }

    #[test]
    fn a_selection_maps_through_the_changes_to_the_other_side() {
        // "a", "b", "abc", "d" against "a", "X", "b", "aXYZbc", "d": a line inserted, then "XYZ" inserted into a line.
        let inner = diff::RangeMapping { original: diff::Range::new(3, 2, 3, 2), modified: diff::Range::new(4, 2, 4, 5) };
        let mappings = [LineRangeMapping::new(LineRange::new(2, 2), LineRange::new(2, 3)), LineRangeMapping { inner_changes: Some(vec![inner]), ..LineRangeMapping::new(LineRange::new(3, 4), LineRange::new(4, 5)) }];
        let caret = |line, column| Selection::caret(Position::new(line, column));
        assert_eq!(map_to_other_side(caret(0, 1), &mappings), caret(0, 1), "before every change");
        assert_eq!(map_to_other_side(caret(1, 0), &mappings), caret(2, 0), "after the inserted line");
        assert_eq!(map_to_other_side(caret(2, 2), &mappings), caret(3, 5), "after the inserted text");
        assert_eq!(map_to_other_side(caret(2, 1), &mappings), Selection { anchor: Position::new(3, 1), head: Position::new(3, 4) }, "at the inserted text");
        assert_eq!(map_to_other_side(caret(3, 0), &mappings), caret(4, 0), "after the changed line");
    }

    fn aligned(diff: &LinesDiff, original: &[String]) -> Vec<Alignment> {
        range_alignment(diff, original, true, &[], &[], 1.)
    }

    #[test]
    fn an_insertion_fills_the_original_side_both_side_by_side_and_inline() {
        let (original, modified) = (lines("a\nb\nc"), lines("a\nx\ny\nb\nc"));
        let diff = diff::compute_diff(&original, &modified, DiffOptions::default());
        let alignments = aligned(&diff, &original);
        assert_eq!(alignments, vec![Alignment { original: LineRange::new(2, 2), modified: LineRange::new(2, 4), original_height: 0., modified_height: 2., changed: true }]);
        assert_eq!(view_zones(&diff, &alignments, true, 1.), vec![DiffZone { side: ZoneSide::Original, after_line: 1, height: 2., content: ZoneContent::Fill }]);
        assert_eq!(view_zones(&diff, &alignments, false, 1.), vec![DiffZone { side: ZoneSide::Original, after_line: 1, height: 2., content: ZoneContent::Fill }]);
    }

    #[test]
    fn a_deletion_fills_the_modified_side_and_inline_shows_the_deleted_lines_above() {
        let (original, modified) = (lines("a\nb\nc\nd"), lines("a\nd"));
        let diff = diff::compute_diff(&original, &modified, DiffOptions::default());
        let alignments = aligned(&diff, &original);
        assert_eq!(view_zones(&diff, &alignments, true, 1.), vec![DiffZone { side: ZoneSide::Modified, after_line: 1, height: 2., content: ZoneContent::Fill }]);
        assert_eq!(
            view_zones(&diff, &alignments, false, 1.),
            vec![DiffZone { side: ZoneSide::Modified, after_line: 1, height: 2., content: ZoneContent::Deleted { original: LineRange::new(2, 4), change: 0 } }]
        );
    }

    #[test]
    fn inner_changes_split_a_change_into_aligned_stretches() {
        // Two changed lines, each with unchanged text after its change: one stretch per line, the fill under line 2.
        let (original, modified) = (lines("let a = 1;\nlet b = 1;\nz"), lines("let a = 2;\nlet b = 2;\nnew one\nnew two\nz"));
        let diff = diff::compute_diff(&original, &modified, DiffOptions::default());
        let alignments = aligned(&diff, &original);
        assert_eq!(alignments.first().map(|a| (a.original, a.modified)), Some((LineRange::new(1, 2), LineRange::new(1, 2))));
        assert_eq!(view_zones(&diff, &alignments, true, 1.).iter().map(|zone| (zone.side, zone.after_line, zone.height)).collect::<Vec<_>>(), vec![(ZoneSide::Original, 2, 2.)]);
    }

    #[test]
    fn another_view_zone_of_one_side_fills_the_other() {
        // A 50px zone below unchanged modified line 1 and a 30px one in the change (below modified line 3); line height 10.
        let (original, modified) = (lines("a\nb\nc"), lines("a\nb\nx\nc"));
        let diff = diff::compute_diff(&original, &modified, DiffOptions::default());
        let zones = additional_heights([(3, 20.), (1, 50.), (3, 10.)].into_iter());
        assert_eq!(zones, vec![(1, 50.), (3, 30.)]);
        let alignments = range_alignment(&diff, &original, true, &[], &zones, 10.);
        assert_eq!(view_zones(&diff, &alignments, true, 10.).iter().map(|zone| (zone.side, zone.after_line, zone.height)).collect::<Vec<_>>(), vec![(ZoneSide::Original, 1, 50.), (ZoneSide::Original, 2, 40.)]);
        // The original side's zone below line 1 fills the modified side instead.
        let alignments = range_alignment(&diff, &original, true, &[(1, 50.)], &[], 10.);
        assert_eq!(view_zones(&diff, &alignments, true, 10.).iter().map(|zone| (zone.side, zone.after_line, zone.height)).collect::<Vec<_>>(), vec![(ZoneSide::Modified, 1, 50.), (ZoneSide::Original, 2, 10.)]);
    }
}
