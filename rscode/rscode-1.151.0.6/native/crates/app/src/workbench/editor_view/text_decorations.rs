//! The extension decorations of a text editor (`createTextEditorDecorationType` and `setDecorations`), drawn as
//! decorationRenderOptions.ts turns them into CSS: background, outline and border boxes per line (the whole line with
//! `isWholeLine`), text color, font style, text decoration and opacity over the range, the `before` and `after`
//! content as injected text in their own box, the `hoverMessage` in the content hover, and overview ruler marks.

use std::borrow::Cow;
use std::ops::{Range, RangeInclusive};

use gpui::{AnyElement, Div, FontStyle, FontWeight, HighlightStyle, Rgba, StrikethroughStyle, UnderlineStyle, div, prelude::*, px};
use serde_json::json;

use super::Workbench;
use super::css_color::css_color;
use crate::editor::decoration_types::{ContentStyle, CssLength, CssValue, DecorationStyle, Stroke, TextDecoration, css_tokens, split_top_level};
use crate::editor::injected_text::{InjectedText, InjectionOwner, LineLayout, WrapWidth};
use crate::editor::{OpenEditor, Position, expand_tabs};
use crate::workbench::content_hover::{Anchor, Part, PartContent, Participant};
use crate::theme::{color_mix, over};
use crate::workbench::inlay_hints::EDITOR_CHAR_EM;

impl Workbench {
    /// The style of one decoration's type for the theme's kind: a registered type's is read when it registers.
    fn decoration_style(&self, decoration: &TextDecoration) -> Option<Cow<'_, DecorationStyle>> {
        let dark = !self.theme.kind.is_light();
        let options = match decoration.key.as_str() {
            // referencesWidget.css `.reference-decoration` and the hierarchy peeks' alike, their previews' own decoration types.
            super::super::references_peek::REFERENCE_DECORATION | super::super::hierarchy_peek::HIERARCHY_DECORATION => {
                json!({ "backgroundColor": { "id": "peekViewEditor.matchHighlightBackground" }, "border": "2px solid", "borderColor": { "id": "peekViewEditor.matchHighlightBorder" } })
            }
            // findWidget.ts theming: `.findMatch` and `.findMatchInline`.
            super::super::output_view::FILTER_MATCH_DECORATION => {
                let find_border = if self.theme.kind.is_high_contrast() { "1px dotted" } else { "1px solid" };
                json!({ "backgroundColor": { "id": "editor.findMatchHighlightBackground" }, "border": find_border, "borderColor": { "id": "editor.findMatchHighlightBorder" }, "color": { "id": "editor.findMatchHighlightForeground" }, "overviewRulerColor": { "id": "editorOverviewRuler.findMatchForeground" }, "overviewRulerLane": 2 })
            }
            key if key.starts_with(super::super::testing_message_colorizer::PREFIX) => super::super::testing_message_colorizer::decoration_options(key),
            key => return self.editors.decoration_types.get(key).map(|decoration_type| Cow::Borrowed(decoration_type.style(dark))),
        };
        Some(Cow::Owned(DecorationStyle::from_options(&options, dark)))
    }

    /// The `before` (`side` 0) or `after` (1) of a decoration: its type's declarations and its own `renderOptions`
    /// in CSS cascade order. Without a `content` the pseudo element is not generated.
    fn decoration_content_style(&self, decoration: &TextDecoration, side: usize) -> Option<ContentStyle> {
        let style = self.decoration_style(decoration)?;
        let own = decoration.render_options.as_ref().and_then(|options| options.attachment(!self.theme.kind.is_light(), side));
        let base = if side == 0 { style.before.as_ref() } else { style.after.as_ref() };
        if base.is_none() && own.is_none() {
            return None;
        }
        let content = ContentStyle::cascade(base, own);
        content.content_text.is_some().then_some(content)
    }

    fn text_decoration_color(&self, color: &Option<CssValue>) -> Option<Rgba> {
        match color.as_ref()? {
            CssValue::Theme(id) => self.theme.color(id),
            CssValue::Css(css) => self.css_value_color(css),
        }
    }

    /// A CSS color, or `var(--vscode-<id>, <fallback>)`: colorRegistry.ts `asCssVariableName` writes a theme color's
    /// `.` as `-`.
    ///
    /// A `background` of several layers (`linear-gradient(<tint>, <tint>), var(--vscode-editorGutter-background)`,
    /// the IntelliJ-style blame gutter's) is its layers painted over each other, the first on top; a gradient is
    /// its first color, and `color-mix(in srgb, <a> <p>%, <b>)` mixes its two colors.
    pub(in crate::workbench) fn css_value_color(&self, css: &str) -> Option<Rgba> {
        self.nested_css_color(css, 0)
    }

    /// `css_value_color` of a value nested `depth` functions or layers deep: an extension's CSS could nest deep
    /// enough to overflow the stack, so past 8 levels it is no color.
    fn nested_css_color(&self, css: &str, depth: usize) -> Option<Rgba> {
        if depth >= 8 {
            return None;
        }
        let nested = |css: &str| self.nested_css_color(css, depth + 1);
        let css = css.trim();
        let layers = split_top_level(css, ',');
        if layers.len() > 1 {
            return layers.iter().rev().filter_map(|layer| nested(layer)).reduce(|below, above| over(above, below));
        }
        if let Some(arguments) = function_arguments(css, "linear-gradient") {
            return split_top_level(arguments, ',').iter().find_map(|stop| css_tokens(stop).iter().find_map(|token| nested(token)));
        }
        if let Some(arguments) = function_arguments(css, "color-mix") {
            let parts = split_top_level(arguments, ',');
            let [space, a, b] = parts.as_slice() else { return None };
            if space.trim() != "in srgb" {
                return None;
            }
            let color = |part: &str| -> Option<(Rgba, Option<f32>)> {
                let tokens = css_tokens(part);
                let percent = tokens.iter().find_map(|token| token.strip_suffix('%')?.parse::<f32>().ok().filter(|percent| (0. ..=100.).contains(percent))).map(|percent| percent / 100.);
                Some((tokens.iter().find_map(|token| nested(token))?, percent))
            };
            let ((a, pa), (b, pb)) = (color(a)?, color(b)?);
            let (pa, pb) = match (pa, pb) {
                (Some(pa), Some(pb)) => (pa, pb),
                (Some(pa), None) => (pa, 1. - pa),
                (None, Some(pb)) => (1. - pb, pb),
                (None, None) => (0.5, 0.5),
            };
            // css-color-5: the weights scaled to add up to 1, and an alpha multiplier when they add up to less.
            let sum = pa + pb;
            if sum <= 0. {
                return None;
            }
            let mixed = color_mix(a, pa / sum, b);
            return Some(Rgba { a: mixed.a * sum.min(1.), ..mixed });
        }
        let Some(variable) = function_arguments(css, "var") else { return css_color(css) };
        let (name, fallback) = variable.split_once(',').map_or((variable, None), |(name, fallback)| (name, Some(fallback)));
        let theme = name.trim().strip_prefix("--vscode-").and_then(|id| self.theme.color(&id.replace('-', ".")));
        theme.or_else(|| nested(fallback?))
    }

    /// A drawn stroke's side widths and color; `currentColor` is the decoration's text color, else the editor's.
    fn stroke_color(&self, stroke: &Stroke, current: &Option<CssValue>) -> Option<([f32; 4], Rgba)> {
        let widths = stroke.drawn_widths()?;
        let color = match &stroke.color {
            Some(color) => self.text_decoration_color(&Some(color.clone()))?,
            None => self.text_decoration_color(current).or_else(|| self.theme.color("editor.foreground"))?,
        };
        Some((widths, color))
    }

    /// The decorations that reach model lines `lines`, walked once per frame so that each line in view looks only
    /// at these.
    pub(in crate::workbench) fn decorations_on(editor: &OpenEditor, lines: RangeInclusive<usize>) -> Vec<&TextDecoration> {
        editor.text_decorations.iter().filter(|decoration| decoration.start.line <= *lines.end() && *lines.start() <= decoration.end.line).collect()
    }

    /// The boxes of the decorations on model line `line`: a range spans its chars, after the injected text at its
    /// start and before the one at its end (`convertModelRangeToViewRange`).
    pub(super) fn text_decoration_boxes(&self, editor: &OpenEditor, decorations: &[&TextDecoration], line: usize, scroll_left: f32, layout: &LineLayout, char_width: f32) -> Vec<Div> {
        let line_length = editor.document().lines[line].chars().count();
        let font_size = self.editor_font_size(editor);
        let mut boxes = Vec::new();
        for decoration in decorations.iter().filter(|decoration| decoration.start.line <= line && line <= decoration.end.line) {
            let Some(style) = self.decoration_style(decoration) else { continue };
            let from = if line == decoration.start.line { decoration.start.column } else { 0 };
            let to = if line == decoration.end.line { decoration.end.column } else { line_length };
            // A whole-line decoration ending at column 0 of its last line does not reach that line (Range of lines).
            if style.is_whole_line && line == decoration.end.line && to == 0 && decoration.end.line > decoration.start.line {
                continue;
            }
            let (left, right) = match style.is_whole_line {
                true => (scroll_left, None),
                false => {
                    let (start, end) = layout.range(from, to);
                    (start * char_width, Some((end - start) * char_width))
                }
            };
            let place = |area: Div, grow: f32| {
                let area = area.absolute().top(px(-grow)).bottom(px(-grow)).left(px(left - grow));
                match right {
                    Some(width) => area.w(px(width + 2. * grow)),
                    None => area.right(px(-grow)),
                }
            };
            // The border sits inside the box (`box-sizing: border-box`).
            let mut area = place(div(), 0.);
            if let Some(background) = self.text_decoration_color(&style.background_color) {
                area = area.bg(background);
            }
            if let Some(radius) = style.border_radius {
                area = area.rounded(px(radius.px(font_size, font_size * EDITOR_CHAR_EM, right.unwrap_or_default())));
            }
            if let Some((widths, color)) = self.stroke_color(&style.border, &style.color) {
                area = bordered(area, widths, color, style.border.is_dashed());
            }
            boxes.push(area);
            // The outline is drawn outside the box and takes no room.
            if let Some(([width, ..], color)) = self.stroke_color(&style.outline, &style.color) {
                let outline = bordered(place(div(), width), [width; 4], color, style.outline.is_dashed());
                boxes.push(outline.debug_selector(move || format!("text-decoration-outline-{line}")));
            }
        }
        boxes
    }

    /// The `before` and `after` content of `editor`'s decorations as injected text, `id` being twice the
    /// decoration's index, plus one for `after`: upstream draws them as inline pseudo elements that move the text
    /// behind them by their margin box.
    // shortcut: the widths are taken when the decorations are set; a theme kind switch or a font size change that changes them applies at the next set.
    pub(in crate::workbench) fn decoration_content_text(&self, editor: &OpenEditor) -> Vec<InjectedText> {
        let font_size = self.editor_font_size(editor);
        let char_width = font_size * EDITOR_CHAR_EM;
        let document = editor.document();
        let mut injections = Vec::new();
        for (index, decoration) in editor.text_decorations.iter().enumerate() {
            for side in [0, 1] {
                let position = decoration.content_position(side, &document.lines);
                let Some(mut content) = self.decoration_content_style(decoration, side) else { continue };
                // The view line's `nowrap` drops collapsible spaces at its start and end; an `inline-block` content is
                // its own line box, trimmed at both.
                let starts_line = side == 0 && position.column == 0;
                let ends_line = side == 1 && document.lines[position.line].chars().nth(position.column).is_none();
                content.trim_collapsible(starts_line || content.inline_block, ends_line || content.inline_block);
                let layout = content.layout(font_size, char_width);
                // An empty box shows nothing and takes no room.
                if layout.width <= 0. && layout.advance() == 0. {
                    continue;
                }
                let columns = layout.advance().max(0.) / char_width;
                injections.push(InjectedText { position, columns, content: content.text().into_owned(), wrap: WrapWidth::Chars, owner: InjectionOwner::DecorationContent, id: index * 2 + side, at_range_start: side == 0 });
            }
        }
        injections
    }

    /// One `before` or `after` box: its margins around it, its border, padding, background and inset shadow, and its
    /// text in the editor font unless it gives its own size or family. The text is the injection's, whose width took
    /// its room when the decorations were set.
    pub(super) fn decoration_content_element(&self, editor: &OpenEditor, injection: &InjectedText, left: f32, line_height: f32) -> Option<AnyElement> {
        let id = injection.id;
        let mut content = self.decoration_content_style(editor.text_decorations.get(id / 2)?, id % 2)?;
        content.content_text = Some(injection.content.clone());
        let font_size = self.editor_font_size(editor);
        let char_width = font_size * EDITOR_CHAR_EM;
        let layout = content.layout(font_size, char_width);
        let [top, right, bottom, left_padding] = layout.padding;
        // The box is as wide as its text draws (`ContentStyle::text_columns`), so clipping to it keeps the whole
        // text: an extension's `overflow: hidden` holds only what its own `width` cuts off.
        let mut element = div()
            .absolute()
            .top_0()
            .left(px(left + layout.margin_left))
            .w(px(layout.width))
            .h(px(layout.height.unwrap_or(line_height)))
            .flex()
            .items_center()
            .overflow_hidden()
            .whitespace_nowrap()
            .pt(px(top))
            .pr(px(right))
            .pb(px(bottom))
            .pl(px(left_padding));
        if content.font_size.is_some() {
            element = element.text_size(px(layout.font_size));
        }
        if let Some(family) = content.font_family.as_deref().and_then(|family| family.split(',').next()) {
            element = element.font_family(family.trim().trim_matches(['"', '\'']).to_string());
        }
        if let Some(color) = self.text_decoration_color(&content.color) {
            element = element.text_color(color);
        }
        if let Some(background) = self.text_decoration_color(&content.background_color) {
            element = element.bg(background);
        }
        if let Some(radius) = content.border_radius {
            element = element.rounded(px(radius.px(layout.font_size, layout.char_width, layout.width)));
        }
        if let Some((widths, color)) = self.stroke_color(&content.border, &content.color) {
            element = bordered(element, widths, color, content.border.is_dashed());
        }
        if let Some(style) = content.font_style.as_deref().and_then(font_style) {
            element.text_style().font_style = Some(style);
        }
        if let Some(weight) = content.font_weight.as_deref().and_then(font_weight) {
            element = element.font_weight(weight);
        }
        if let Some(opacity) = content.opacity {
            element = element.opacity(opacity);
        }
        if let Some(decoration) = content.text_decoration.as_deref() {
            let (underline, strikethrough) = self.text_lines(decoration);
            let text = element.text_style();
            (text.underline, text.strikethrough) = (underline, strikethrough);
        }
        // `box-shadow: inset 2px 0 <color>`: a bar inside the left edge (the right one for a negative offset), and
        // alike for the vertical offset.
        if let Some((x, y, color)) = &content.inset_shadow
            && let Some(color) = self.text_decoration_color(&Some(color.clone()))
        {
            let (x, y) = (x.px(layout.font_size, layout.char_width, 0.), y.px(layout.font_size, layout.char_width, 0.));
            let bar = || div().absolute().bg(color);
            if x != 0. {
                let bar = bar().top_0().bottom_0().w(px(x.abs()));
                element = element.child(if x > 0. { bar.left_0() } else { bar.right_0() });
            }
            if y != 0. {
                let bar = bar().left_0().right_0().h(px(y.abs()));
                element = element.child(if y > 0. { bar.top_0() } else { bar.bottom_0() });
            }
        }
        let text = content.text().into_owned();
        Some(element.child(text).debug_selector(move || format!("decoration-content-{id}")).into_any_element())
    }

    /// The underline and line-through of a CSS `text-decoration` (`underline wavy red`, `line-through 2px`); `dotted`
    /// and `dashed` lines are drawn solid, `overline` is not drawn.
    fn text_lines(&self, decoration: &str) -> (Option<UnderlineStyle>, Option<StrikethroughStyle>) {
        let tokens = css_tokens(decoration);
        let color = tokens.iter().find_map(|token| self.css_value_color(token)).map(Into::into);
        let thickness = px(tokens.iter().find_map(|token| match CssLength::parse(token) {
            Some(CssLength::Px(width)) => Some(width),
            _ => None,
        }).unwrap_or(1.));
        let has = |line: &str| tokens.iter().any(|token| token == line);
        let underline = has("underline").then_some(UnderlineStyle { thickness, color, wavy: has("wavy") });
        let strikethrough = has("line-through").then_some(StrikethroughStyle { thickness, color });
        (underline, strikethrough)
    }

    /// The text styles of the decorations on model line `line`, as byte ranges of its tab-expanded text.
    pub(in crate::workbench) fn text_decoration_styles(&self, editor: &OpenEditor, decorations: &[&TextDecoration], line: usize, tab_size: usize) -> Vec<(Range<usize>, HighlightStyle)> {
        let text = &editor.document().lines[line];
        let byte = |column: usize| expand_tabs(&text.chars().take(column).collect::<String>(), tab_size).len();
        let mut styles = Vec::new();
        let dark = !self.theme.kind.is_light();
        for decoration in decorations.iter().filter(|decoration| decoration.start.line <= line && line <= decoration.end.line) {
            let Some(style) = self.decoration_style(decoration) else { continue };
            let (from, to) = match style.is_whole_line {
                true => (0, text.chars().count()),
                false => (if line == decoration.start.line { decoration.start.column } else { 0 }, if line == decoration.end.line { decoration.end.column } else { text.chars().count() }),
            };
            if from >= to {
                continue;
            }
            // A registered type's unthemed and themed rules rank apart; a built-in decoration's rule is in another
            // sheet and goes under every registered type's.
            let (order, unthemed, themed) = match self.editors.decoration_types.get(&decoration.key) {
                Some(decoration_type) => {
                    let (unthemed, themed) = decoration_type.rules(dark);
                    (decoration_type.order, unthemed, Some(themed))
                }
                None => (usize::MAX, style.as_ref(), None),
            };
            for (is_themed, rule) in [(false, Some(unthemed)), (true, themed)] {
                let Some(rule) = rule else { continue };
                let highlight = self.text_highlight(rule);
                if highlight != HighlightStyle::default() {
                    styles.push(((is_themed, std::cmp::Reverse(order)), byte(from)..byte(to), highlight));
                }
            }
        }
        // A `.vs-dark` rule is more specific than every unthemed one; among equals, the type registered first has its
        // rule last in the sheet and goes on top.
        styles.sort_by_key(|(rank, ..)| *rank);
        styles.into_iter().map(|(_, range, highlight)| (range, highlight)).collect()
    }

    /// The text style of one range rule.
    fn text_highlight(&self, style: &DecorationStyle) -> HighlightStyle {
        let (underline, strikethrough) = style.text_decoration.as_deref().map(|decoration| self.text_lines(decoration)).unwrap_or_default();
        HighlightStyle {
            color: self.text_decoration_color(&style.color).map(Into::into),
            font_style: style.font_style.as_deref().and_then(font_style),
            font_weight: style.font_weight.as_deref().and_then(font_weight),
            fade_out: style.opacity.map(|opacity| 1. - opacity),
            underline,
            strikethrough,
            ..Default::default()
        }
    }

    /// `overviewRulerColor` marks: first and last line, color and `OverviewRulerLane`.
    pub(super) fn text_decoration_ruler_marks(&self, editor: &OpenEditor) -> Vec<(usize, usize, Rgba, u64)> {
        // One type's decorations are set together, so the mark of the last key is reused.
        let mut marks = Vec::new();
        let mut last: Option<(&str, Option<(Rgba, u64)>)> = None;
        for decoration in &editor.text_decorations {
            let mark = match last {
                Some((key, mark)) if key == decoration.key => mark,
                _ => {
                    let style = self.decoration_style(decoration);
                    let mark = style.and_then(|style| Some((self.text_decoration_color(&style.overview_ruler_color)?, style.overview_ruler_lane)));
                    last = Some((&decoration.key, mark));
                    mark
                }
            };
            if let Some((color, lane)) = mark {
                marks.push((decoration.start.line, decoration.end.line, color, lane));
            }
        }
        marks
    }

    /// markdownHoverParticipant.ts `computeSync`: the `hoverMessage` of each decoration around the anchor
    /// (contentHoverComputer.ts `_getLineDecorations`), over the decoration's range on the anchor's line.
    pub(in crate::workbench) fn text_decoration_hover_parts(&self, editor: &OpenEditor, anchor: Anchor) -> Vec<Part> {
        let line = anchor.line;
        let max_column = editor.document().lines[line].chars().count();
        let mut parts = Vec::new();
        for decoration in editor.text_decorations.iter().filter(|decoration| !decoration.hover_message.is_empty() && decoration.start.line <= line && line <= decoration.end.line) {
            let whole_line = self.decoration_style(decoration).is_some_and(|style| style.is_whole_line);
            let start = if decoration.start.line == line { decoration.start.column } else { 0 };
            let end = if decoration.end.line == line { decoration.end.column } else { max_column };
            if !whole_line && (anchor.start < start || end < anchor.end) {
                continue;
            }
            let messages: Vec<_> = decoration.hover_message.iter().filter(|message| message["value"].as_str().is_some_and(|value| !value.is_empty())).cloned().collect();
            if messages.is_empty() {
                continue;
            }
            let ordinal = 1000 + parts.len();
            parts.push(Part { participant: Participant::Markdown, ordinal, start: Position::new(line, start), end: Position::new(line, end), content: PartContent::Markdown(messages), source: None, copy_content: None });
        }
        parts
    }
}

/// The decorations' text styles over the token styles: as the inline class's rules over the token's `.mtk*` in
/// VS Code, each property a decoration sets replaces the token's, each style over the ones before it in `styles`,
/// where `gpui::combine_highlights` blends overlapping styles in no fixed order. `base` is sorted and does not overlap
/// itself.
pub(in crate::workbench) fn overlay_text_decoration_styles(base: Vec<(Range<usize>, HighlightStyle)>, styles: &[(Range<usize>, HighlightStyle)]) -> Vec<(Range<usize>, HighlightStyle)> {
    if styles.is_empty() {
        return base;
    }
    let mut points: Vec<usize> = base.iter().chain(styles).flat_map(|(range, _)| [range.start, range.end]).collect();
    points.sort_unstable();
    points.dedup();
    let mut base_index = 0;
    let mut result: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for pair in points.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        while base_index < base.len() && base[base_index].0.end <= start {
            base_index += 1;
        }
        let base_style = base.get(base_index).filter(|(range, _)| range.start <= start).map(|(_, style)| *style);
        let mut covering = styles.iter().filter(|(range, _)| range.start <= start && end <= range.end).peekable();
        if base_style.is_none() && covering.peek().is_none() {
            continue;
        }
        let style = covering.fold(base_style.unwrap_or_default(), |below, (_, above)| HighlightStyle {
            color: above.color.or(below.color),
            font_weight: above.font_weight.or(below.font_weight),
            font_style: above.font_style.or(below.font_style),
            background_color: above.background_color.or(below.background_color),
            underline: above.underline.or(below.underline),
            strikethrough: above.strikethrough.or(below.strikethrough),
            fade_out: match (below.fade_out, above.fade_out) {
                (Some(below), Some(above)) => Some(1. - (1. - below) * (1. - above)),
                (below, above) => above.or(below),
            },
        });
        match result.last_mut() {
            Some((last, last_style)) if last.end == start && *last_style == style => last.end = end,
            _ => result.push((start..end, style)),
        }
    }
    result
}

/// A CSS `font-style`, which replaces an italic token's when it is `normal`.
fn font_style(style: &str) -> Option<FontStyle> {
    match style.trim() {
        "normal" => Some(FontStyle::Normal),
        "italic" => Some(FontStyle::Italic),
        style if style.starts_with("oblique") => Some(FontStyle::Oblique),
        _ => None,
    }
}

/// A CSS `font-weight`, which replaces a bold token's when it is `normal`; `bolder` and `lighter` are taken as
/// relative to a normal weight.
fn font_weight(weight: &str) -> Option<FontWeight> {
    match weight.trim() {
        "bold" | "bolder" => Some(FontWeight::BOLD),
        "normal" => Some(FontWeight::NORMAL),
        "lighter" => Some(FontWeight::THIN),
        weight => weight.parse::<f32>().ok().filter(|weight| (1. ..=1000.).contains(weight)).map(FontWeight),
    }
}

/// The arguments of the CSS function `name`, when `css` is a call of it.
fn function_arguments<'a>(css: &'a str, name: &str) -> Option<&'a str> {
    css.trim().strip_prefix(name)?.strip_prefix('(')?.strip_suffix(')')
}

fn bordered(area: Div, widths: [f32; 4], color: Rgba, dashed: bool) -> Div {
    let [top, right, bottom, left] = widths;
    area.border_t(px(top)).border_r(px(right)).border_b(px(bottom)).border_l(px(left)).border_color(color).when(dashed, |area| area.border_dashed())
}

#[cfg(test)]
mod tests {
    use gpui::{FontWeight, HighlightStyle, Hsla, Rgba};

    use super::{font_weight, overlay_text_decoration_styles};

    #[test]
    fn a_decorations_color_replaces_the_tokens_and_keeps_its_other_properties() {
        let color = |hex: u32| Some(Hsla::from(Rgba { r: ((hex >> 16) & 0xff) as f32 / 255., g: ((hex >> 8) & 0xff) as f32 / 255., b: (hex & 0xff) as f32 / 255., a: 1. }));
        let token = HighlightStyle { color: color(0xce9178), font_weight: Some(FontWeight::BOLD), ..Default::default() };
        let base = vec![(0..4, HighlightStyle { color: color(0xd4d4d4), ..Default::default() }), (4..10, token)];
        // The decoration's black over the string token, then a later decoration's red over part of it.
        let styles = vec![(2..8, HighlightStyle { color: color(0x000000), ..Default::default() }), (6..8, HighlightStyle { color: color(0xff0000), ..Default::default() })];
        let runs = overlay_text_decoration_styles(base, &styles);
        let ranges: Vec<_> = runs.iter().map(|(range, _)| range.clone()).collect();
        assert_eq!(ranges, vec![0..2, 2..4, 4..6, 6..8, 8..10]);
        assert_eq!(runs[1].1.color, color(0x000000));
        assert_eq!(runs[2].1, HighlightStyle { color: color(0x000000), ..token });
        assert_eq!(runs[3].1.color, color(0xff0000));
        assert_eq!(runs[4].1, token);
    }

    /// The inline class's `font-weight: normal` comes after `.mtkb` and wins over a bold token.
    #[test]
    fn a_normal_font_weight_replaces_a_bold_tokens() {
        assert_eq!((font_weight("normal"), font_weight("400"), font_weight("600"), font_weight("heavy")), (Some(FontWeight::NORMAL), Some(FontWeight::NORMAL), Some(FontWeight::SEMIBOLD), None));
        let token = HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() };
        let runs = overlay_text_decoration_styles(vec![(0..4, token)], &[(0..4, HighlightStyle { font_weight: font_weight("normal"), ..Default::default() })]);
        assert_eq!(runs, vec![(0..4, HighlightStyle { font_weight: Some(FontWeight::NORMAL), ..Default::default() })]);
    }
}
