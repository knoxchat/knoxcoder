//! viewLineRenderer.ts with injected text: the line's text drawn in pieces between the injected texts, each piece at
//! its x from the line's `LineLayout`, and each injected text drawn by its owner in the gap left for it.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;

use gpui::{AnyElement, Context, Div, Font, FontFeatures, HighlightStyle, StyledText, TextRun, Window, div, font, prelude::*, px};

use super::{EditorMetrics, Workbench};
use crate::editor::injected_text::{InjectionOwner, LineLayout};
use crate::editor::{OpenEditor, expand_tabs, graphemes, is_rtl_char, line_overflow, push_drawn_char};

/// The font the cached glyph positions were measured with, `editor.fontLigatures` included: ligatures change advances.
pub(super) fn editor_font_key(metrics: &EditorMetrics, features: &FontFeatures) -> u64 {
    let mut hasher = DefaultHasher::new();
    metrics.font_family.hash(&mut hasher);
    metrics.font_fallbacks.map(|fallbacks| fallbacks.fallback_list()).hash(&mut hasher);
    features.hash(&mut hasher);
    metrics.font_weight.0.to_bits().hash(&mut hasher);
    metrics.font_size.to_bits().hash(&mut hasher);
    metrics.char_width.to_bits().hash(&mut hasher);
    hasher.finish()
}

/// Visual pixel X of every `char` boundary of `text` (`len = chars.len() + 1`) measured from `layout`,
/// anchored to Unicode grapheme cluster starts so out-of-order combining glyphs stay monotonic per cluster.
pub(in crate::workbench) fn cluster_x_positions(layout: &gpui::LineLayout, text: &str) -> Vec<f32> {
    let char_bytes: Vec<usize> = text.char_indices().map(|(byte, _)| byte).chain([text.len()]).collect();
    let char_count = char_bytes.len() - 1;
    if char_count == 0 {
        return vec![0.];
    }
    let chars: Vec<char> = text.chars().collect();
    let mut clusters: Vec<(usize, usize)> = Vec::with_capacity(char_count);
    let mut offset = 0;
    while offset < char_count {
        let len = graphemes::next_layout_cluster_len(&chars, offset);
        clusters.push((offset, offset + len));
        offset += len;
    }
    let m = clusters.len();
    let mut cluster_byte_starts: Vec<usize> = Vec::with_capacity(m + 1);
    for &(start, _) in &clusters {
        cluster_byte_starts.push(char_bytes[start]);
    }
    cluster_byte_starts.push(text.len());

    let total_width = f32::from(layout.width).max(0.);
    let mut cluster_x: Vec<Option<f32>> = vec![None; m + 1];
    cluster_x[0] = Some(0.);
    cluster_x[m] = Some(total_width);
    for run in &layout.runs {
        for glyph in &run.glyphs {
            if let Ok(index) = cluster_byte_starts.binary_search(&glyph.index)
                && index > 0
                && index < m
            {
                let x = f32::from(glyph.position.x);
                cluster_x[index] = Some(cluster_x[index].map_or(x, |existing| existing.min(x)));
            }
        }
    }

    let mut resolved = vec![0.0f32; m + 1];
    let mut left_index = 0usize;
    let mut left_x = 0.0f32;
    for index in 1..=m {
        if let Some(right_x) = cluster_x[index] {
            let span = (index - left_index) as f32;
            for mid in (left_index + 1)..index {
                let ratio = (mid - left_index) as f32 / span;
                resolved[mid] = left_x + ratio * (right_x - left_x);
            }
            resolved[index] = right_x;
            left_index = index;
            left_x = right_x;
        }
    }
    if !text.chars().any(is_rtl_char) {
        let mut prev = 0.0f32;
        for x in &mut resolved {
            *x = (*x).max(prev).min(total_width);
            prev = *x;
        }
    }

    let mut positions = vec![0.0f32; char_count + 1];
    for (cluster_index, &(start, end)) in clusters.iter().enumerate() {
        positions[start] = resolved[cluster_index];
        for col in (start + 1)..end {
            positions[col] = resolved[cluster_index + 1];
        }
    }
    positions[char_count] = resolved[m];
    positions
}

/// Visual pixel X of UTF-8 `byte` in shaped `layout`, using grapheme-cluster alignment for non-ASCII text.
pub(in crate::workbench) fn shaped_x_for_byte(layout: &gpui::LineLayout, text: &str, byte: usize) -> f32 {
    if text.is_ascii() {
        return f32::from(layout.x_for_index(byte));
    }
    let positions = cluster_x_positions(layout, text);
    let column = text[..byte.min(text.len())].chars().count();
    positions[column.min(positions.len() - 1)]
}

/// UTF-8 byte boundary in `text` at a grapheme cluster edge nearest pixel `x`.
pub(in crate::workbench) fn shaped_closest_byte_for_x(layout: &gpui::LineLayout, text: &str, x: f32) -> usize {
    if text.is_ascii() {
        return layout.closest_index_for_x(px(x));
    }
    let positions = cluster_x_positions(layout, text);
    let chars: Vec<char> = text.chars().collect();
    let char_bytes: Vec<usize> = text.char_indices().map(|(byte, _)| byte).chain([text.len()]).collect();
    let mut offset = 0;
    while offset < chars.len() {
        let next = offset + graphemes::next_layout_cluster_len(&chars, offset);
        if x <= (positions[offset] + positions[next]) / 2. {
            return char_bytes[offset];
        }
        offset = next;
    }
    text.len()
}

fn measure_runs_for_slice(
    slice: &str,
    start_byte: usize,
    base_font: &Font,
    default_color: gpui::Hsla,
    runs: &[(Range<usize>, HighlightStyle)],
) -> Vec<TextRun> {
    let end_byte = start_byte + slice.len();
    let mut text_runs: Vec<TextRun> = Vec::new();
    let mut push_run = |len: usize, highlight: Option<&HighlightStyle>| {
        if len == 0 {
            return;
        }
        let mut run_font = base_font.clone();
        let mut color = default_color;
        let mut underline = None;
        let mut strikethrough = None;
        if let Some(style) = highlight {
            if let Some(weight) = style.font_weight {
                run_font.weight = weight;
            }
            if let Some(font_style) = style.font_style {
                run_font.style = font_style;
            }
            if let Some(style_color) = style.color {
                color = style_color;
            }
            underline = style.underline;
            strikethrough = style.strikethrough;
        }
        if let Some(last) = text_runs.last_mut()
            && last.font == run_font
            && last.color == color
            && last.underline == underline
            && last.strikethrough == strikethrough
        {
            last.len += len;
            return;
        }
        text_runs.push(TextRun { len, font: run_font, color, background_color: None, underline, strikethrough });
    };
    let mut cursor = start_byte;
    for (range, style) in runs {
        if range.end <= start_byte || range.start >= end_byte {
            continue;
        }
        let s = range.start.max(start_byte);
        let e = range.end.min(end_byte);
        if s > cursor {
            push_run(s - cursor, None);
        }
        if e > cursor {
            push_run(e - cursor.max(s), Some(style));
            cursor = e;
        }
    }
    if cursor < end_byte {
        push_run(end_byte - cursor, None);
    }
    text_runs
}

/// Shapes a non-ASCII line `text` using GPUI's `TextSystem` and returns model `char`-boundary X positions in editor columns.
pub(super) fn measure_line_text_x(
    text: &str,
    layout: &LineLayout,
    tab_size: usize,
    metrics: &EditorMetrics,
    features: &FontFeatures,
    default_color: gpui::Hsla,
    runs: &[(Range<usize>, HighlightStyle)],
    stop_rendering_line_after: Option<usize>,
    window: &mut Window,
) -> Rc<[f32]> {
    let char_count = text.chars().count();
    if char_count == 0 || metrics.char_width <= 0. {
        return Rc::from(vec![0.; char_count + 1]);
    }
    // Shaped with the features the text area paints with (`editor.fontLigatures`), or the carets and hit-testing drift.
    let base_font = Font { weight: metrics.font_weight, features: features.clone(), fallbacks: metrics.font_fallbacks.cloned(), ..font(metrics.font_family) };
    let font_size = px(metrics.font_size);
    let mut text_x = vec![0.0f32; char_count + 1];

    if let Some((limit, byte, _)) = line_overflow(text, stop_rendering_line_after) {
        let rendered = expand_tabs(&text[..byte], tab_size);
        let font_runs = measure_runs_for_slice(&rendered, 0, &base_font, default_color, runs);
        let shaped = window.text_system().layout_line(rendered.clone(), font_size, &font_runs, None);
        let px_xs = cluster_x_positions(&shaped, &rendered);
        let (mut drawn, mut rendered_char) = (String::new(), 0);
        let mut visible = 0;
        let mut x = 0.;
        for (column, c) in text.chars().enumerate() {
            if column < limit {
                drawn.clear();
                push_drawn_char(&mut drawn, c, visible, tab_size);
                rendered_char += drawn.chars().count();
                x = px_xs[rendered_char.min(px_xs.len() - 1)] / metrics.char_width;
            } else {
                x += crate::editor::char_advance(c, visible, tab_size);
            }
            visible += crate::editor::char_columns(c, visible, tab_size);
            text_x[column + 1] = x;
        }
        return Rc::from(text_x);
    }

    let (rendered, bytes, moved_runs) = drawn_line(runs.to_vec(), text, layout, tab_size);
    let mut cuts: Vec<usize> = layout.injection_x().map(|(index, _)| layout.injection_column(index)).filter(|column| *column > 0).collect();
    cuts.dedup();
    let byte = |column: usize| bytes[column.min(bytes.len() - 1)];
    let mut start_column = 0;
    let mut running_px = 0.0f32;
    for end_column in cuts.into_iter().chain([usize::MAX]) {
        let piece_end_col = if end_column == usize::MAX { char_count } else { end_column.min(char_count) };
        let (start, end) = (byte(start_column), byte(piece_end_col));
        if start < end {
            let slice = &rendered[start..end];
            let font_runs = measure_runs_for_slice(slice, start, &base_font, default_color, &moved_runs);
            let shaped = window.text_system().layout_line(slice.to_string(), font_size, &font_runs, None);
            let px_xs = cluster_x_positions(&shaped, slice);
            let mut local_char = 0;
            for col in start_column..piece_end_col {
                local_char += rendered[bytes[col]..bytes[col + 1]].chars().count();
                text_x[col + 1] = (running_px + px_xs[local_char]) / metrics.char_width;
            }
            running_px += f32::from(shaped.width);
        }
        start_column = piece_end_col;
    }
    Rc::from(text_x)
}

/// Shapes non-ASCII line `line` (after `needs_shaping` passed) and caches its glyph positions on `editor`.
pub(super) fn shape_line(
    editor: &OpenEditor,
    line: usize,
    metrics: &EditorMetrics,
    features: &FontFeatures,
    default_color: gpui::Hsla,
    runs: &[(Range<usize>, HighlightStyle)],
    stop_rendering_line_after: Option<usize>,
    window: &mut Window,
) {
    let (text, tab_size) = {
        let document = editor.document();
        let Some(text) = document.lines.get(line) else { return };
        (text.clone(), document.indentation.tab_size)
    };
    let layout = editor.unshaped_line_layout(line);
    let text_x = measure_line_text_x(&text, &layout, tab_size, metrics, features, default_color, runs, stop_rendering_line_after, window);
    editor.store_shaped_line(line, text_x);
}

/// The drawn line of `text` in its `drawn_spans`; `runs` are by bytes of `expand_tabs(text)`.
pub(super) fn line_text_pieces(runs: Vec<(Range<usize>, HighlightStyle)>, text: &str, layout: &LineLayout, tab_size: usize, char_width: f32) -> Vec<Div> {
    let (rendered, bytes, runs) = drawn_line(runs, text, layout, tab_size);
    let byte = |column: usize| bytes[column.min(bytes.len() - 1)];
    let mut pieces = Vec::new();
    for Range { start: start_column, end: end_column } in drawn_spans(layout) {
        let (start, end) = (byte(start_column), byte(end_column));
        if start < end || start_column == 0 {
            let piece_runs: Vec<_> = runs.iter().filter(|(range, _)| range.end > start && range.start < end).map(|(range, style)| (range.start.max(start) - start..range.end.min(end) - start, *style)).collect();
            let left = layout.char_x(start_column) * char_width;
            pieces.push(div().absolute().top_0().left(px(left)).whitespace_nowrap().child(StyledText::new(rendered[start..end].to_string()).with_highlights(piece_runs)));
        }
    }
    pieces
}

/// The char columns drawn in one piece each: the line cut at the injected texts' columns and around the hidden
/// text, without it. The last ends at `usize::MAX`.
fn drawn_spans(layout: &LineLayout) -> Vec<Range<usize>> {
    let mut cuts: Vec<usize> = layout.injection_x().map(|(index, _)| layout.injection_column(index)).collect();
    cuts.extend(layout.hidden().iter().flat_map(|range| [range.start, range.end]));
    cuts.extend([0, usize::MAX]);
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2).map(|cut| cut[0]..cut[1]).filter(|span| !layout.is_hidden(span.start)).collect()
}

/// viewLineRenderer.ts `_renderLine`: the line with each tab expanded to the tab stop after the injected chars
/// before it, the byte each char starts at in it, and `runs` moved there from the bytes of `expand_tabs(text)`.
fn drawn_line(runs: Vec<(Range<usize>, HighlightStyle)>, text: &str, layout: &LineLayout, tab_size: usize) -> (String, Vec<usize>, Vec<(Range<usize>, HighlightStyle)>) {
    let (mut rendered, mut plain) = (String::new(), String::new());
    let (mut bytes, mut plain_bytes) = (vec![0], vec![0]);
    let mut plain_visible = 0;
    for (column, c) in text.chars().enumerate() {
        push_drawn_char(&mut rendered, c, layout.visible(column), tab_size);
        plain_visible += push_drawn_char(&mut plain, c, plain_visible, tab_size);
        bytes.push(rendered.len());
        plain_bytes.push(plain.len());
    }
    // A run edge inside a tab keeps its offset into the tab's spaces, as far as they reach.
    let moved = |plain_byte: usize| {
        let column = plain_bytes.partition_point(|&byte| byte <= plain_byte) - 1;
        let char_len = bytes.get(column + 1).map_or(0, |next| next - bytes[column]);
        bytes[column] + (plain_byte - plain_bytes[column]).min(char_len)
    };
    let runs = runs.into_iter().map(|(range, style)| (moved(range.start)..moved(range.end), style)).collect();
    (rendered, bytes, runs)
}

impl Workbench {
    /// Each injected text of model line `line`, drawn by its owner at its x.
    pub(super) fn injected_text_elements(&self, editor: &OpenEditor, line: usize, layout: &LineLayout, metrics: &EditorMetrics, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let injections = editor.injected_text_on(line);
        let hint_splits = editor.hint_splits(line);
        let mut elements = Vec::new();
        for (index, x) in layout.injection_x() {
            let injection = &injections[index];
            let left = x * metrics.char_width;
            let element = match injection.owner {
                InjectionOwner::InlayHint => {
                    let splits: Vec<usize> = hint_splits.iter().filter(|(split, _)| *split == index).map(|(_, char)| *char).collect();
                    self.inlay_hint_element(editor, injection.id, &splits, left, metrics.line_height, cx)
                }
                InjectionOwner::Color => self.color_decorator_element(editor, injection.id, left, metrics.line_height, cx),
                InjectionOwner::GhostText => self.ghost_text_element(injection.id, left, metrics.line_height),
                InjectionOwner::DecorationContent => self.decoration_content_element(editor, injection, left, metrics.line_height),
                InjectionOwner::InlineProgress => None,
                InjectionOwner::DebugInlineValue => Some(self.debug_inline_value_element(&injection.content, left, metrics.line_height)),
                InjectionOwner::StackFrameColumn => Some(self.stack_frame_column_element(injection.id == 1, left, metrics.line_height)),
                InjectionOwner::Coverage => Some(self.coverage_injection_element(&injection.content, left, metrics.line_height)),
                InjectionOwner::InlineBreakpoint => {
                    // The widget sits at the column before its decoration's (`getPosition`).
                    let anchor = injection.position.column.checked_sub(1).map(|column| layout.char_x(column) * metrics.char_width);
                    self.inline_breakpoint_element(editor, injection.id, anchor, metrics.line_height, cx)
                }
            };
            elements.extend(element);
        }
        elements
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_after_injected_chars_draws_to_their_tab_stop() {
        // "a" + "xy" + "\tb": the tab takes one column where `expand_tabs` gives it three; `b` keeps its run.
        let layout = LineLayout::new("a\tb", 4, [(1, 2., "xy")]);
        let style = HighlightStyle::default();
        let (rendered, bytes, runs) = drawn_line(vec![(4..5, style)], "a\tb", &layout, 4);
        assert_eq!((rendered.as_str(), bytes, runs), ("a b", vec![0, 1, 2, 3], vec![(2..3, style)]));
    }

    #[test]
    fn hidden_text_is_not_drawn() {
        let hidden = vec![Range { start: 3, end: 5 }, Range { start: 7, end: 8 }];
        let layout = LineLayout::new("t('ab') x", 4, [(3, 3., "xyz")]).hiding(hidden);
        assert_eq!(drawn_spans(&layout), [0..3, 5..7, 8..usize::MAX]);
    }

    /// rscode#421: the cached glyph positions are keyed by `editor.fontLigatures` too, so a setting change shapes
    /// the lines again; the same features keep the key, and the lines.
    #[test]
    fn the_shaped_line_key_follows_the_font_features() {
        use super::super::LineNumbers;
        use crate::workbench::editor_view::font_info::{FONT_LIGATURES_OFF, FONT_LIGATURES_ON, font_feature_settings};
        let metrics = EditorMetrics { font_family: super::super::EDITOR_FONT, font_fallbacks: None, font_weight: gpui::FontWeight::NORMAL, font_size: 14., line_height: 19., char_width: 8.4, line_numbers: LineNumbers::On, line_numbers_width: 0., decorations_width: 0., glyph_margin: true };
        let key = |settings: &str| editor_font_key(&metrics, &font_feature_settings(settings));
        assert_eq!(key(FONT_LIGATURES_OFF), key(FONT_LIGATURES_OFF));
        assert_eq!(key("'ss01' 2, 'calt' off"), key("'ss01' 2, 'calt' off"));
        assert_ne!(key(FONT_LIGATURES_OFF), key(FONT_LIGATURES_ON));
        assert_ne!(key(FONT_LIGATURES_OFF), key("'ss01' 2, 'calt' off"));
    }
}
