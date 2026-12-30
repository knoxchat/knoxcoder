//! Injected text (model.ts `InjectedTextOptions`, modelLineProjectionData.ts): text an editor shows between a model
//! line's chars without it being in the model (inlay hints, color boxes, ghost text). It moves every later x of
//! its line right, so every x of a model column goes through `LineLayout`. A cursor head keeps its model position
//! plus how many injections at its column it sits after (upstream's view position).

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use super::cursor::Position;
use super::folding::tracked;
use super::{OpenEditor, char_advance, char_columns, edit::end_of, graphemes, is_basic_ascii_line};

/// Who injected the text; each owner draws its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InjectionOwner {
    InlayHint,
    Color,
    GhostText,
    /// The `before` and `after` content text of an extension's decoration type.
    DecorationContent,
    /// The room of the inline progress widget, which draws itself.
    InlineProgress,
    /// A debug inline value after its line (debugEditorContribution.ts `createInlineValueDecoration`).
    DebugInlineValue,
    /// The arrow before a top stack frame's column (callStackEditorContribution.ts `makeStackFrameColumnDecoration`).
    StackFrameColumn,
    /// An inline breakpoint or candidate's `debug-breakpoint-placeholder` (breakpointEditorContribution.ts).
    InlineBreakpoint,
    /// An inline coverage count badge or missed-branch indicator (codeCoverageDecorations.ts `countBadge`).
    Coverage,
}

impl InjectionOwner {
    /// The `InjectedTextCursorStops` of the owner's injections: an inlay hint's last part `Right`, ghost text `Left`,
    /// a color box and the progress room the default `Both`. Decoration content is CSS content upstream, outside
    /// the view positions, so the cursor stays before it.
    fn cursor_stops(self) -> CursorStops {
        match self {
            InjectionOwner::InlayHint => CursorStops::Right,
            // A debug inline value's `InjectedTextCursorStops.None` sits at the line's end, where Left is the one stop.
            InjectionOwner::GhostText | InjectionOwner::DecorationContent | InjectionOwner::DebugInlineValue | InjectionOwner::Coverage => CursorStops::Left,
            InjectionOwner::Color | InjectionOwner::InlineProgress | InjectionOwner::StackFrameColumn | InjectionOwner::InlineBreakpoint => CursorStops::Both,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CursorStops {
    Left,
    Right,
    Both,
}

impl CursorStops {
    fn left(self) -> bool {
        self != CursorStops::Right
    }

    fn right(self) -> bool {
        self != CursorStops::Left
    }
}

/// `normalizeOffsetInInputWithInjectionsAroundInjections` with `PositionAffinity.None` over the injections at one
/// column: a position `past` of them (clamped to all) moves to where a cursor may rest, also as a count.
pub fn cursor_stop(stops: &[CursorStops], past: usize) -> usize {
    let past = past.min(stops.len());
    if stops.is_empty() {
        return 0;
    }
    let index = past.saturating_sub(1);
    if past > 0 && stops[index].right() {
        return past;
    }
    if stops[index].left() {
        return index;
    }
    let mut result = index;
    for previous in (0..index).rev() {
        if stops[previous].right() {
            break;
        }
        result -= 1;
        if stops[previous].left() {
            break;
        }
    }
    result
}

/// How monospaceLineBreaksComputer.ts measures an injected text when wrapping; the drawn width does not count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WrapWidth {
    /// Each injected char its own column width, whatever font draws it.
    Chars,
    /// `widthInEm`: one piece `columns` wide that never breaks.
    Fixed,
    /// An inlay hint: its label chars between its `paddingLeft` and `paddingRight` whitespace (width-only
    /// injections) of these columns; the `editor.inlayHints.padding` box (`padding` columns each side) and font size
    /// do not count. The box's left side is on the first label part (its chars end at `first_part_end`), its right
    /// side on the last (from `last_part_start`).
    Hint { left: f32, right: f32, padding: f32, first_part_end: usize, last_part_start: usize },
}

impl WrapWidth {
    /// A wrap before label char `index` of a hint cuts its part's span in two, and each piece takes the part's
    /// padding (inlayHintsController.ts `cssProperties.padding`): the right side added to the piece before the wrap
    /// and the left side to the piece after it, in columns.
    pub fn hint_split_padding(&self, index: usize) -> (f32, f32) {
        let WrapWidth::Hint { padding, first_part_end, last_part_start, .. } = *self else { return (0., 0.) };
        let right = if index > last_part_start { padding } else { 0. };
        let left = if index < first_part_end { padding } else { 0. };
        (right, left)
    }
}

/// One injected text before the char at `position` (after the line's last char at its length).
#[derive(Clone, Debug, PartialEq)]
pub struct InjectedText {
    pub position: Position,
    /// The drawn width in editor columns (fractional when the text uses another font size or has padding).
    pub columns: f32,
    /// `InjectedTextOptions.content`: the injected chars, which the tab stops after them count (`_renderLine`).
    pub content: String,
    pub wrap: WrapWidth,
    pub owner: InjectionOwner,
    /// The owner's index of what it drew here.
    pub id: usize,
    /// `AlwaysGrowsWhenTypingAtEdges` on the owner's range: an injection at the range's start keeps to the
    /// char before it when text is typed at it, one at the end moves with the typed text.
    pub at_range_start: bool,
}

const MAX_SHAPED_LINES: usize = 512;

#[derive(Clone, Debug, PartialEq)]
struct ShapedLineEntry {
    model_version: u32,
    text_len: usize,
    tab_size: usize,
    injection_signature: u64,
    text_x: Rc<[f32]>,
}

/// Cached shaped `text_x` (in editor columns) for visible non-ASCII lines, keeping `editor/` free of GPUI.
#[derive(Clone, Debug, Default)]
pub struct ShapedLineCache {
    active_font_key: u64,
    active_stop_after: Option<usize>,
    entries: HashMap<usize, ShapedLineEntry>,
}

impl ShapedLineCache {
    pub fn set_context(&mut self, font_key: u64, stop_after: Option<usize>) {
        if (self.active_font_key, self.active_stop_after) != (font_key, stop_after) {
            self.active_font_key = font_key;
            self.active_stop_after = stop_after;
            self.entries.clear();
        }
    }

    pub(crate) fn has_line(&self, line: usize) -> bool {
        !self.entries.is_empty() && self.entries.contains_key(&line)
    }

    pub fn get(&self, line: usize, model_version: u32, text_len: usize, tab_size: usize, injection_signature: u64) -> Option<Rc<[f32]>> {
        if self.entries.is_empty() {
            return None;
        }
        let entry = self.entries.get(&line)?;
        (entry.model_version == model_version
            && entry.text_len == text_len
            && entry.tab_size == tab_size
            && entry.injection_signature == injection_signature)
            .then(|| entry.text_x.clone())
    }

    pub fn insert(&mut self, line: usize, model_version: u32, text_len: usize, tab_size: usize, injection_signature: u64, text_x: Rc<[f32]>) {
        if self.entries.len() >= MAX_SHAPED_LINES && !self.entries.contains_key(&line) {
            self.entries.clear();
        }
        self.entries.insert(line, ShapedLineEntry { model_version, text_len, tab_size, injection_signature, text_x });
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn invalidate_line(&mut self, line: usize) {
        self.entries.remove(&line);
    }

    pub fn lines_replaced(&mut self, start: usize, end: usize, inserted: usize) {
        if self.entries.is_empty() {
            return;
        }
        let removed = end - start + 1;
        let old = std::mem::take(&mut self.entries);
        for (line, entry) in old {
            if line < start {
                self.entries.insert(line, entry);
            } else if line > end {
                self.entries.insert(line - removed + inserted, entry);
            }
        }
    }
}

/// The grapheme cluster boundary char indices of `text`, or empty when every char is its own cluster.
pub(crate) fn grapheme_stops(text: &str) -> Vec<usize> {
    if text.is_ascii() {
        return Vec::new();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut stops = Vec::with_capacity(chars.len() + 1);
    let mut offset = 0;
    let mut has_multi_char_cluster = false;
    while offset < chars.len() {
        stops.push(offset);
        let step = graphemes::next_layout_cluster_len(&chars, offset);
        if step > 1 {
            has_multi_char_cluster = true;
        }
        offset += step;
    }
    if !has_multi_char_cluster {
        return Vec::new();
    }
    stops.push(chars.len());
    stops
}

pub(crate) fn injection_signature(injections: &[InjectedText], splits: &[(usize, usize)]) -> u64 {
    let mut hasher = DefaultHasher::new();
    injections.len().hash(&mut hasher);
    for injection in injections {
        injection.position.column.hash(&mut hasher);
        injection.columns.to_bits().hash(&mut hasher);
        injection.content.hash(&mut hasher);
    }
    splits.hash(&mut hasher);
    hasher.finish()
}

/// The x of every model column of one line, in editor columns from the line's start: `column_x`, the injected
/// texts' widths added (`ModelLineProjectionData.translateToOutputPosition`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LineLayout {
    /// The x in columns of each char boundary without the injections (`column_x`), `len + 1` entries.
    text_x: Rc<[f32]>,
    /// The visible column each char starts at, the injected chars before it counted (`_renderLine`'s `visibleColumn`).
    visible: Vec<usize>,
    /// (char column, width, width of its last char) of each injection, by column.
    injections: Vec<(usize, f32, f32)>,
    /// Valid cursor char stops at grapheme cluster boundaries (`0..=len`), empty when every char is 1 cluster.
    grapheme_stops: Vec<usize>,
    /// The char columns a decoration hides, by column and apart: they take no width, their tab stops still count.
    hidden: Vec<Range<usize>>,
}

impl LineLayout {
    /// `injections` are (char column, width, content) by column.
    pub fn new<'a>(text: &str, tab_size: usize, injections: impl IntoIterator<Item = (usize, f32, &'a str)>) -> Self {
        Self::with_text_x(text, tab_size, None, injections)
    }

    /// `new` with pre-measured model boundary positions `shaped_text_x` (in editor columns) when available.
    pub fn with_text_x<'a>(text: &str, tab_size: usize, shaped_text_x: Option<Rc<[f32]>>, injections: impl IntoIterator<Item = (usize, f32, &'a str)>) -> Self {
        let injections: Vec<_> = injections.into_iter().collect();
        let char_count = text.chars().count();
        let shaped = shaped_text_x.filter(|xs| xs.len() == char_count + 1);
        let mut unshaped = Vec::with_capacity(if shaped.is_some() { 0 } else { char_count + 1 });
        let mut visible_at = Vec::with_capacity(char_count);
        let (mut visible, mut x) = (0, 0.);
        let mut pending = injections.iter().peekable();
        if shaped.is_none() {
            unshaped.push(0.);
        }
        for (column, c) in text.chars().enumerate() {
            while let Some((_, _, content)) = pending.next_if(|(at, ..)| *at == column) {
                visible = content.chars().fold(visible, |visible, c| visible + char_columns(c, visible, tab_size));
            }
            visible_at.push(visible);
            if shaped.is_none() {
                x += char_advance(c, visible, tab_size);
                unshaped.push(x);
            }
            visible += char_columns(c, visible, tab_size);
        }
        let text_x = shaped.unwrap_or_else(|| Rc::from(unshaped));
        let grapheme_stops = grapheme_stops(text);
        LineLayout { text_x, visible: visible_at, injections: injections.into_iter().map(|(column, width, content)| (column, width, width / content.chars().count().max(1) as f32)).collect(), grapheme_stops, hidden: Vec::new() }
    }

    /// The visible column char `column` starts at, the injected chars before it counted.
    pub fn visible(&self, column: usize) -> usize {
        self.visible[column]
    }

    fn len(&self) -> usize {
        self.text_x.len() - 1
    }

    /// How far the injected and the hidden text before `column` move it from its model x.
    fn shift_before(&self, column: usize, including_column: bool) -> f32 {
        let injected: f32 = self.injections.iter().take_while(|(at, ..)| *at < column || (including_column && *at == column)).map(|(_, width, _)| width).sum();
        injected - self.hidden_before(column)
    }

    fn hidden_before(&self, column: usize) -> f32 {
        self.hidden.iter().take_while(|range| range.start < column).map(|range| self.text_x[range.end.min(column)] - self.text_x[range.start]).sum()
    }

    /// The layout with the char columns `hidden`, by column and apart, taking no room.
    pub fn hiding(self, hidden: Vec<Range<usize>>) -> Self {
        LineLayout { hidden, ..self }
    }

    pub fn hidden(&self) -> &[Range<usize>] {
        &self.hidden
    }

    pub fn is_hidden(&self, column: usize) -> bool {
        self.hidden.iter().any(|range| range.contains(&column))
    }

    /// The model text's x at `column`, without injections.
    pub fn text_x_at(&self, column: usize) -> f32 {
        self.text_x[column.min(self.len())]
    }

    /// The `(start, end)` char columns of the grapheme cluster containing `column`.
    pub fn cluster_bounds(&self, column: usize) -> Range<usize> {
        let len = self.len();
        if len == 0 {
            return 0..0;
        }
        let column = column.min(len);
        if self.grapheme_stops.is_empty() {
            return column..(column + 1).min(len);
        }
        let index = self.grapheme_stops.partition_point(|&stop| stop <= column).saturating_sub(1);
        let start = self.grapheme_stops[index];
        let end = self.grapheme_stops.get(index + 1).copied().unwrap_or(len);
        start..end
    }

    /// `PositionAffinity.None`: a position at an injection is before it, as the cursor draws.
    pub fn x(&self, column: usize) -> f32 {
        let column = column.min(self.len());
        self.text_x[column] + self.shift_before(column, false)
    }

    /// A cursor at `column` after `past` of the injections there.
    pub fn cursor_x(&self, column: usize, past: usize) -> f32 {
        let column = column.min(self.len());
        let at_column = self.injections.iter().filter(|(at, ..)| *at == column).take(past).map(|(_, width, _)| width).sum::<f32>();
        self.x(column) + at_column
    }

    /// `PositionAffinity.Right`: where the char at `column` starts, after the injections at it.
    pub fn char_x(&self, column: usize) -> f32 {
        let column = column.min(self.len());
        self.text_x[column] + self.shift_before(column, true)
    }

    /// `convertModelRangeToViewRange`: an empty range sits before the injections at it; a range starts after
    /// the injections at its start and ends before the ones at its end.
    pub fn range(&self, start: usize, end: usize) -> (f32, f32) {
        match start == end {
            true => (self.x(start), self.x(start)),
            false => (self.char_x(start), self.x(end)),
        }
    }

    /// The line's width with the injections after its last char.
    pub fn width(&self) -> f32 {
        self.char_x(self.len())
    }

    /// The model column nearest to `x` for a click: a char takes the clicks up to its middle, a click on an
    /// injection goes to its column.
    pub fn column_at(&self, x: f32) -> usize {
        self.position_at(x).0
    }

    /// The view position nearest to `x` for a click (`caretRangeFromPoint`), as (model column, injections there
    /// it is past): an injection takes the clicks up to the middle of its last char, the char after it the clicks up
    /// to its own middle, both after the injection.
    pub fn position_at(&self, x: f32) -> (usize, usize) {
        let mut injections = self.injections.iter().peekable();
        let mut stop_index = 0;
        loop {
            let (column, next) = if self.grapheme_stops.is_empty() {
                (stop_index, (stop_index < self.len()).then_some(stop_index + 1))
            } else {
                let col = self.grapheme_stops[stop_index];
                (col, self.grapheme_stops.get(stop_index + 1).copied())
            };
            let mut left = self.x(column);
            let mut past = 0;
            while let Some(&(at, width, last_char)) = injections.next_if(|(at, ..)| *at <= column) {
                if at < column {
                    continue;
                }
                if x < left + width {
                    return (column, if x > left + width - last_char / 2. { past + 1 } else { past });
                }
                left += width;
                past += 1;
            }
            let Some(next_col) = next else {
                return (column, past);
            };
            let mut inner_at = None;
            let mut inner_left = 0.;
            let mut inner_past = 0;
            while let Some(&(at, width, last_char)) = injections.next_if(|(at, ..)| *at < next_col) {
                if inner_at != Some(at) {
                    inner_at = Some(at);
                    inner_left = self.x(at);
                    inner_past = 0;
                }
                if inner_left <= x && x < inner_left + width {
                    return (at, if x > inner_left + width - last_char / 2. { inner_past + 1 } else { inner_past });
                }
                inner_left += width;
                inner_past += 1;
            }
            let text_mid = self.x(next_col) - (self.text_x[next_col] - self.text_x[column]) / 2.;
            // `columnFromVisibleColumn`: the left column on a tie.
            if x <= text_mid {
                return (column, past);
            }
            stop_index += 1;
        }
    }

    /// Whether `x` falls on an injection (`detail.injectedText` of a `CONTENT_TEXT` mouse target).
    pub fn on_injection(&self, x: f32) -> bool {
        let mut left = 0.;
        let mut previous = None;
        for &(at, width, _) in &self.injections {
            if previous != Some(at) {
                left = self.x(at);
                previous = Some(at);
            }
            if (left..left + width).contains(&x) {
                return true;
            }
            left += width;
        }
        false
    }

    /// `column_at` as the x of the model text alone, which the click handlers take.
    pub fn model_visible(&self, x: f32) -> f32 {
        self.text_x[self.column_at(x)]
    }

    /// mouseTarget.ts `_getMouseColumn` (mouseColumn): on the text, the model visible column nearest `x`;
    /// at or past the last char's midpoint, `x` itself, keeping the pointer's column past the line's end.
    pub fn mouse_visible(&self, x: f32) -> f32 {
        let column = self.column_at(x);
        if column < self.len() { self.text_x[column] } else { x }
    }

    /// `x` in the model text's x for a hover, which takes the char under the mouse (mouseTarget.ts
    /// `createMouseTargetFromHitTestPosition`'s range): an x on an injection is its column's.
    pub fn model_x(&self, x: f32) -> f32 {
        let mut injected = 0.;
        let mut injections = self.injections.iter().peekable();
        for column in 0..=self.len() {
            let hidden = self.hidden_before(column);
            while let Some((_, width, _)) = injections.next_if(|(at, ..)| *at == column) {
                if x < self.text_x[column] + injected - hidden + width {
                    return self.text_x[column];
                }
                injected += width;
            }
            if column < self.len() && x < self.text_x[column + 1] + injected - self.hidden_before(column + 1) {
                return x - injected + hidden;
            }
        }
        x - injected + self.hidden_before(self.len())
    }

    pub fn injection_column(&self, index: usize) -> usize {
        self.injections[index].0
    }

    /// The injections of the line with their x, for drawing.
    pub fn injection_x(&self) -> impl Iterator<Item = (usize, f32)> + '_ {
        self.injections.iter().enumerate().map(|(index, &(column, ..))| (index, self.text_x[column.min(self.len())] - self.hidden_before(column) + self.injections[..index].iter().map(|(_, width, _)| width).sum::<f32>()))
    }
}

impl OpenEditor {
    /// The injected texts on model line `line`, by column.
    pub fn injected_text_on(&self, line: usize) -> &[InjectedText] {
        let first = self.injected_text.partition_point(|injection| injection.position.line < line);
        let count = self.injected_text[first..].partition_point(|injection| injection.position.line == line);
        &self.injected_text[first..first + count]
    }

    /// The char columns of model line `line` its decorations hide.
    fn hidden_text_on(&self, line: usize) -> Vec<Range<usize>> {
        let first = self.hidden_text.partition_point(|(hidden, _)| *hidden < line);
        self.hidden_text[first..].iter().take_while(|(hidden, _)| *hidden == line).map(|(_, range)| range.clone()).collect()
    }

    /// How many injections at cursor `index`'s head it sits after: set by the last cursor move while the cursors
    /// stay where it left them, the injections there since then counted again.
    pub fn head_past_injections(&self, index: usize) -> usize {
        let head = self.selections[index].head;
        let Some((selections, heads)) = &self.past_injections else { return 0 };
        let past = if *selections == self.selections { heads.iter().find(|(at, _)| *at == head).map_or(0, |(_, past)| *past) } else { 0 };
        cursor_stop(&self.cursor_stops(head), past)
    }

    /// `head_past_injections` where the cursor draws. viewLine.ts `_readPixelOffset`: on an empty line whose only
    /// injections are decoration content (CSS content, no view position), it draws at the left edge of the first
    /// `after` content, past every `before` one.
    pub fn drawn_past_injections(&self, index: usize) -> usize {
        let line = self.selections[index].head.line;
        let injections = self.injected_text_on(line);
        if injections.is_empty() || injections.iter().any(|injection| injection.owner != InjectionOwner::DecorationContent) || !self.document().lines[line].is_empty() {
            return self.head_past_injections(index);
        }
        injections.iter().position(|injection| !injection.at_range_start).unwrap_or(injections.len())
    }

    /// After a cursor move: each head (position, injections past it, `usize::MAX` for all) at its cursor stop.
    pub(super) fn set_heads_past_injections(&mut self, heads: impl IntoIterator<Item = (Position, usize)>) {
        let heads: Vec<_> = heads.into_iter().map(|(head, past)| (head, cursor_stop(&self.cursor_stops(head), past))).filter(|(_, past)| *past > 0).collect();
        self.past_injections = (!heads.is_empty()).then(|| (self.selections.clone(), heads));
    }

    /// A press at x `layout_x` of model line `line` that put the last cursor at its column: it rests past the
    /// injections the press was past (`normalizePosition` with `PositionAffinity.None`).
    pub fn click_past_injections(&mut self, line: usize, layout_x: f32) {
        let (column, past) = self.line_layout(line).position_at(layout_x);
        let head = self.selections.last().expect("an editor has a cursor").head;
        if head == Position::new(line, column) {
            let heads: Vec<_> = self.selections.iter().map(|selection| (selection.head, if selection.head == head { past } else { 0 })).collect();
            self.set_heads_past_injections(heads);
        }
    }

    /// The x range of cursor `index`'s selection over columns `start..end` of `layout`'s model line `line`: `range`,
    /// its head's edge at the head's view position (`viewState.selection`), past the injections it moved over.
    pub fn selection_x(&self, index: usize, layout: &LineLayout, line: usize, start: usize, end: usize) -> (f32, f32) {
        let selection = self.selections[index];
        let (mut left, mut right) = layout.range(start, end);
        if selection.head == Position::new(line, end) && selection.head > selection.anchor {
            right = layout.cursor_x(end, self.head_past_injections(index));
        }
        if selection.head == Position::new(line, start) && selection.head < selection.anchor {
            left = layout.cursor_x(start, self.head_past_injections(index));
        }
        (left, right)
    }

    fn cursor_stops(&self, position: Position) -> Vec<CursorStops> {
        self.injected_text_on(position.line).iter().filter(|injection| injection.position.column == position.column).map(|injection| injection.owner.cursor_stops()).collect()
    }

    /// The cached shaped `text_x` for model line `line`, if valid for its current version, tab size and injections.
    pub(crate) fn cached_text_x(&self, line: usize) -> Option<Rc<[f32]>> {
        if !self.shaped_lines.borrow().has_line(line) {
            return None;
        }
        let model = self.model.borrow();
        let text = model.document.lines.get(line)?;
        let tab_size = model.document.indentation.tab_size;
        let signature = injection_signature(self.injected_text_on(line), self.hint_splits(line));
        self.shaped_lines.borrow().get(line, model.version_id, text.len(), tab_size, signature)
    }

    pub fn set_shaped_context(&self, font_key: u64, stop_after: Option<usize>) {
        self.shaped_lines.borrow_mut().set_context(font_key, stop_after);
    }

    pub fn needs_shaping(&self, line: usize) -> bool {
        if self.cached_text_x(line).is_some() {
            return false;
        }
        self.document().lines.get(line).is_some_and(|text| super::needs_shaping_text(text))
    }

    pub fn store_shaped_line(&self, line: usize, text_x: Rc<[f32]>) {
        let model = self.model.borrow();
        let Some(text) = model.document.lines.get(line) else { return };
        let tab_size = model.document.indentation.tab_size;
        let signature = injection_signature(self.injected_text_on(line), self.hint_splits(line));
        self.shaped_lines.borrow_mut().insert(line, model.version_id, text.len(), tab_size, signature, text_x);
    }

    /// The x of column `column` of model line `line` in editor columns, using shaped glyph coordinates when cached.
    pub fn column_x_of(&self, line: usize, column: usize) -> f32 {
        if let Some(text_x) = self.cached_text_x(line) {
            return text_x[column.min(text_x.len() - 1)];
        }
        let document = self.document();
        let Some(text) = document.lines.get(line) else { return 0. };
        super::column_x(text, column, document.indentation.tab_size)
    }

    /// The char index nearest to x `target` (in columns) of model line `line`, snapped to grapheme boundaries.
    pub fn column_at_x(&self, line: usize, target: f32) -> usize {
        let cached = self.cached_text_x(line);
        let document = self.document();
        let Some(text) = document.lines.get(line) else { return 0 };
        let tab_size = document.indentation.tab_size;
        if cached.is_none() && is_basic_ascii_line(text) {
            return super::column_at_visible(text, target, tab_size);
        }
        LineLayout::with_text_x(text, tab_size, cached, []).column_at(target)
    }

    /// Model boundary layout without injected text, sharing the cached `Rc<[f32]>` when present.
    pub fn model_text_layout(&self, line: usize) -> LineLayout {
        let cached = self.cached_text_x(line);
        let document = self.document();
        let Some(text) = document.lines.get(line) else {
            return LineLayout::new("", document.indentation.tab_size, []);
        };
        LineLayout::with_text_x(text, document.indentation.tab_size, cached, [])
    }

    pub(crate) fn unshaped_line_layout(&self, line: usize) -> LineLayout {
        self.line_layout_with_shaped(line, None)
    }

    /// The x of every column of model line `line`.
    pub fn line_layout(&self, line: usize) -> LineLayout {
        let shaped = self.cached_text_x(line);
        self.line_layout_with_shaped(line, shaped)
    }

    fn line_layout_with_shaped(&self, line: usize, shaped: Option<Rc<[f32]>>) -> LineLayout {
        let document = self.document();
        // A caller holding a line of another, longer model (#482: a copy on Windows) gets an empty line, not an index
        // panic: the panic runs inside the window procedure, where it cannot unwind and aborts the app.
        if line >= document.lines.len() {
            report_stale_line(line, document.lines.len());
            return LineLayout::new("", document.indentation.tab_size, []);
        }
        let splits = self.hint_splits(line);
        let columns = |index: usize, injection: &InjectedText| {
            let split_padding = |(_, char): &(usize, usize)| -> f32 {
                let (right, left) = injection.wrap.hint_split_padding(*char);
                right + left
            };
            injection.columns + splits.iter().filter(|(split, _)| *split == index).map(split_padding).sum::<f32>()
        };
        let text = &document.lines[line];
        let tab_size = document.indentation.tab_size;
        let injections = self.injected_text_on(line).iter().enumerate().map(|(index, injection)| (injection.position.column, columns(index, injection), injection.content.as_str()));
        LineLayout::with_text_x(text, tab_size, shaped, injections).hiding(self.hidden_text_on(line))
    }

    /// `changeDecorations` of one owner's injected text: replaces what it injected before; the lines with
    /// changed injections break again.
    pub fn set_injected_text(&mut self, owner: InjectionOwner, mut injections: Vec<InjectedText>) {
        let mut lines: Vec<usize> = self.injected_text.iter().filter(|injection| injection.owner == owner).map(|injection| injection.position.line).collect();
        lines.extend(injections.iter().map(|injection| injection.position.line));
        self.injected_text.retain(|injection| injection.owner != owner);
        self.injected_text.append(&mut injections);
        // Stable, so the owner's order holds among the injections at one position.
        self.injected_text.sort_by_key(|injection| injection.position);
        lines.sort_unstable();
        lines.dedup();
        let document = self.model.borrow();
        let mut cache = self.shaped_lines.borrow_mut();
        for line in lines.into_iter().filter(|line| *line < document.document.lines.len()) {
            cache.invalidate_line(line);
            self.word_wrap.line_injections_changed(&document.document.lines, line, &self.injected_text);
        }
    }

    /// The injections follow an edit like their owner's decorations (intervalTree.ts `nodeAcceptEdit`).
    pub(super) fn track_injected_text(&mut self, start: Position, end: Position, text: &str) {
        let new_end = end_of(start, text);
        for injection in &mut self.injected_text {
            injection.position = tracked(injection.position, start, end, new_end, injection.at_range_start);
        }
        self.injected_text.sort_by_key(|injection| injection.position);
    }
}

/// #482: the first line past a model's end in this process, with the backtrace that names its caller, goes to the
/// window's renderer.log (a Windows release build has no stderr) and to stderr; a render path that keeps asking
/// does not repeat it every frame.
fn report_stale_line(line: usize, lines: usize) {
    static REPORTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if REPORTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let message = format!("[Editor] line_layout({line}) of a model with {lines} lines; laid out as an empty line (#482).\n{}", std::backtrace::Backtrace::force_capture());
    eprintln!("{message}");
    if let Some(user_data) = crate::workbench::command_line::USER_DATA.get() {
        let file = exthost::session::window_logs_path(user_data).join("renderer.log");
        let _ = std::fs::OpenOptions::new().create(true).append(true).open(file).and_then(|mut file| std::io::Write::write_all(&mut file, format!("[error] {message}\n").as_bytes()));
    }
}

#[cfg(test)]
mod tests;
