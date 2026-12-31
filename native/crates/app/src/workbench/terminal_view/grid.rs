//! The xterm.js WebGL renderer's output for one terminal: the cell grid with its backgrounds, selection, text,
//! decorations and cursor, and the overlay scrollbar of xterm's viewport.

use std::collections::HashMap;
use ghostty_vt::{Cell, Color, ColorOverrides, Column, CursorShape, Flags, Line, Point, Side};
use gpui::{BoxShadow, Bounds, ContentMask, Corners, Font, FontFallbacks, FontStyle, FontWeight, Hsla, PathBuilder, Pixels, Rgba, SharedString, StrikethroughStyle, TextRun, UnderlineStyle, Window, fill, font, outline, point, px, size};

use crate::editor::Scrollbar;
use crate::terminal::TerminalInstance;
use crate::terminal::sticky_scroll::StickyScroll;
use crate::terminal::colors::{TerminalColors, ensure_contrast_ratio};

/// xtermTerminal.ts `TerminalScrollbarWidth` under `workbench.experimental.modernUI`, else the classic width.
pub const SCROLLBAR_WIDTH_MODERN: f32 = 10.;
pub const SCROLLBAR_WIDTH: f32 = 14.;
/// terminal.css `.xterm` padding-left: the gutter left of the grid.
pub const GUTTER: f32 = 20.;
/// modernUI padding.css `.part.panel .integrated-terminal .xterm { top: 0; padding-block }`: above and below the grid.
pub const PADDING_BLOCK: f32 = 8.;

/// The font as `TerminalConfigurationService.getFont` resolves it and the cell `WebglRenderer._updateDimensions`
/// derives from xterm's `TextMetricsMeasureStrategy` ('W' advance, font bounding box height).
#[derive(Clone, Debug, PartialEq)]
pub struct CellMetrics {
    pub family: SharedString,
    pub fallbacks: Option<FontFallbacks>,
    pub font_size: f32,
    pub bold_weight: FontWeight,
    pub normal_weight: FontWeight,
    pub line_height: f32,
    pub letter_spacing: f32,
    /// The rendered cell in px: whole device pixels.
    pub cell_width: f32,
    /// DomRenderer's cell width (`enableGpu: false`): the unrounded advance plus the letter spacing.
    pub dom_cell_width: f32,
    pub cell_height: f32,
    pub descent: f32,
    pub scale: f32,
}

impl CellMetrics {
    pub fn measure(window: &Window, family: SharedString, fallbacks: Option<FontFallbacks>, font_size: f32, line_height: f32, letter_spacing: f32, normal_weight: FontWeight, bold_weight: FontWeight) -> Self {
        let text_system = window.text_system();
        let font_id = text_system.resolve_font(&Font { fallbacks: fallbacks.clone(), ..font(family.clone()) });
        let char_width = f32::from(text_system.advance(font_id, px(font_size), 'W').map(|advance| advance.width).unwrap_or(px(font_size * 0.6)));
        let ascent = f32::from(text_system.ascent(font_id, px(font_size)));
        let descent = f32::from(text_system.descent(font_id, px(font_size))).abs();
        let char_height = ascent + descent;
        let scale = window.scale_factor();
        let device_char_width = (char_width * scale).floor();
        let device_char_height = (char_height * scale).ceil();
        let device_cell_height = (device_char_height * line_height).floor();
        let device_cell_width = device_char_width + letter_spacing.round();
        CellMetrics {
            family,
            fallbacks,
            font_size,
            bold_weight,
            normal_weight,
            line_height,
            letter_spacing,
            cell_width: device_cell_width / scale,
            dom_cell_width: char_width + letter_spacing,
            cell_height: device_cell_height / scale,
            descent,
            scale,
        }
    }

    /// `getXtermScaledDimensions`: the columns and rows that fit `width` by `height` px, on the font `getFont` takes
    /// from the rendered cell (`dimensions.css.cell`), not the unrounded advance: Menlo 12 at 2x is 7px, not 7.2.
    pub fn grid_size(&self, width: f32, height: f32) -> (u16, u16) {
        let char_width = self.cell_width - self.letter_spacing.round() / self.scale;
        let char_height = self.cell_height / self.line_height;
        let scaled_char_width = char_width * self.scale + self.letter_spacing;
        let cols = ((width * self.scale) / scaled_char_width).floor().max(1.);
        let scaled_line_height = ((char_height * self.scale).ceil() * self.line_height).floor();
        let rows = ((height * self.scale) / scaled_line_height).floor().max(1.);
        (cols.min(u16::MAX as f32) as u16, rows.min(u16::MAX as f32) as u16)
    }

    fn font(&self, bold: bool, italic: bool) -> Font {
        Font {
            weight: if bold { self.bold_weight } else { self.normal_weight },
            style: if italic { FontStyle::Italic } else { FontStyle::Normal },
            fallbacks: self.fallbacks.clone(),
            ..font(self.family.clone())
        }
    }
}

/// What paints besides the cells: the settings and state xterm's renderer reads.
pub struct Look<'a> {
    pub colors: &'a TerminalColors,
    pub metrics: &'a CellMetrics,
    pub focused: bool,
    /// xterm `isCursorInitialized`: the cursor draws only once set.
    pub cursor_initialized: bool,
    /// The blinking cursor's hidden phase.
    pub cursor_blink_off: bool,
    /// `terminal.integrated.cursorStyle` and `cursorStyleInactive`.
    pub cursor_inactive_style: &'a str,
    pub cursor_width: f32,
    pub minimum_contrast_ratio: f64,
    pub custom_glyphs: bool,
    pub draw_bold_text_in_bright_colors: bool,
    pub scrollbar_width: f32,
    /// A fixed width xterm's horizontal scrollbar shows while the pointer is over the terminal.
    pub hovered: bool,
    pub scrollbar_slider: Rgba,
    /// `shellIntegration.decorationsEnabled` with the overview ruler: its border color and the command marks.
    pub overview_ruler: Option<OverviewRuler>,
    /// The hovered link's cells (grid line, column) while the link modifier is down: xterm's link underline.
    pub link_underline: &'a [(i32, usize)],
    /// The find widget's matches, the selected one, and their `terminal.findMatch*Background` colors.
    pub find_matches: &'a [crate::terminal::search::Match],
    pub find_current: Option<usize>,
    pub find_match: Rgba,
    pub find_highlight: Rgba,
}

pub struct OverviewRuler {
    pub border: Rgba,
    /// Each decorated command's buffer line, its color and whether it sits right (failed) or left.
    pub marks: Vec<(i64, Rgba, bool)>,
    /// The navigation highlight's first line, a mark across the whole ruler (`registerTemporaryDecoration`).
    pub navigation: Option<(i64, Rgba)>,
}

/// The grid's top left: `grid_top` below the pane's top, right of the gutter.
pub fn grid_origin(bounds: Bounds<Pixels>, instance: &TerminalInstance) -> gpui::Point<Pixels> {
    point(bounds.origin.x + px(GUTTER), bounds.origin.y + px(instance.grid_top))
}

/// `search::find_matches` and the paint loop both walk in buffer order. Keep the original match
/// index for the active highlight, including matches above the viewport and spanning soft wraps.
pub(super) fn match_at(matches: &[crate::terminal::search::Match], next: &mut usize, point: Point) -> Option<usize> {
    while let Some(found) = matches.get(*next) {
        if *found.end() >= point {
            return (*found.start() <= point).then_some(*next);
        }
        *next += 1;
    }
    None
}

/// Empty parts of a pane already have the terminal background. Keep styled blanks, overlays
/// and the focused block cursor on the normal path; the other cursor shapes paint separately.
pub(super) fn skip_blank(cell: &Cell, selected: bool, block: bool, highlighted: bool) -> bool {
    cell.c == ' ' && cell.bg == Color::Background && cell.flags.is_empty() && cell.zerowidth.is_empty()
        && !selected && !block && !highlighted
}

pub fn paint(bounds: Bounds<Pixels>, instance: &TerminalInstance, look: &Look, window: &mut Window) {
    let metrics = look.metrics;
    let term = &instance.term;
    let (cols, rows) = (term.columns(), term.screen_lines());
    let origin = grid_origin(bounds, instance);
    let display_offset = term.display_offset();
    let offset = display_offset as i32;
    let colors = look.colors;
    let overrides = term.color_overrides();
    let resolve = |color: Color, bold: bool| resolve_color(color, bold, &overrides, look);
    let cursor_point = term.render_cursor().point;
    let cursor_shape = term.cursor_style().shape;
    let selection = term.selection_range();
    let cursor_row = cursor_point.line.0 + offset;
    let cursor_shown = look.cursor_initialized && cursor_shape != CursorShape::Hidden && !(look.focused && look.cursor_blink_off) && instance.preedit().is_none();
    let block_cursor = look.focused && cursor_shown && cursor_shape == CursorShape::Block;
    let mut contrast_cache: HashMap<([u32; 4], [u32; 4]), Option<Rgba>> = HashMap::new();
    let mut rows_text: Vec<RowText> = (0..rows).map(|_| RowText::default()).collect();
    let cell = |column: usize, row: usize| Bounds::new(origin + point(px(column as f32 * metrics.cell_width), px(row as f32 * metrics.cell_height)), size(px(metrics.cell_width), px(metrics.cell_height)));

    let mut next_match = 0;
    let viewport = term.viewport_rows();
    for (row, column) in (0..rows).flat_map(|row| (0..cols).map(move |column| (row, column))) {
        let point = Point::new(Line(row as i32 - offset), Column(column));
        let content = &viewport[row][Column(column)];
        let flags = content.flags;
        if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let is_block = block_cursor && point == cursor_point;
        let selected = selection.as_ref().is_some_and(|selection| selection.contains(point));
        let highlight = match_at(look.find_matches, &mut next_match, point);
        if skip_blank(content, selected, is_block, highlight.is_some()) {
            continue;
        }
        let bold = flags.contains(Flags::BOLD);
        let mut fg = resolve(content.fg, bold);
        let mut bg = match content.bg {
            Color::Background => None,
            color => Some(resolve(color, false)),
        };
        if flags.contains(Flags::INVERSE) {
            let background = bg.unwrap_or(colors.background);
            bg = Some(fg);
            fg = background;
        }
        if flags.contains(Flags::DIM) {
            fg.a *= 0.5;
        }
        let width = if flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
        if selected && let Some(selection_foreground) = colors.selection_foreground {
            fg = selection_foreground;
        }
        if is_block {
            bg = Some(colors.cursor);
            fg = colors.cursor_accent;
        } else if look.minimum_contrast_ratio > 1. && !skip_contrast_ratio(content.c) {
            let background = bg.unwrap_or(colors.background);
            let key = (key(background), key(fg));
            let adjusted = *contrast_cache.entry(key).or_insert_with(|| ensure_contrast_ratio(background, Rgba { a: 1., ..fg }, look.minimum_contrast_ratio));
            if let Some(adjusted) = adjusted {
                fg = Rgba { a: fg.a, ..adjusted };
            }
        }
        let cell_bounds = Bounds::new(cell(column, row).origin, size(px(metrics.cell_width * width as f32), px(metrics.cell_height)));
        if let Some(bg) = bg {
            window.paint_quad(fill(cell_bounds, bg));
        }
        if let Some(index) = highlight {
            window.paint_quad(fill(cell_bounds, if look.find_current == Some(index) { look.find_match } else { look.find_highlight }));
        }
        if selected && !is_block {
            let selection = if look.focused { colors.selection } else { colors.inactive_selection };
            window.paint_quad(fill(cell_bounds, selection));
        }
        push_cell_text(content, column, fg, cell_bounds, &mut rows_text[row], &resolve, look, window);
    }

    let baseline = |row: usize| {
        let y = f32::from(origin.y) + row as f32 * metrics.cell_height + metrics.cell_height - metrics.descent;
        px((y * metrics.scale).round() / metrics.scale)
    };
    let mut runs = Vec::new();
    for (row, line) in rows_text.into_iter().enumerate() {
        paint_row_text(line, origin.x, baseline(row), metrics, &mut runs, window);
    }

    for &(line, column) in look.link_underline {
        let row = line + offset;
        if (0..rows as i32).contains(&row) && column < cols {
            let bounds = cell(column, row as usize);
            let style = UnderlineStyle { thickness: px(1.), color: Some(Hsla::from(colors.foreground)), wavy: false };
            window.paint_underline(point(bounds.origin.x, bounds.bottom() - px(metrics.descent.max(2.)) + px(1.)), bounds.size.width, &style);
        }
    }

    if cursor_shown && (0..rows as i32).contains(&cursor_row) {
        let bounds = cell(cursor_point.column.0.min(cols - 1), cursor_row as usize);
        let thickness = px(look.cursor_width.max(1.));
        let shape = if look.focused { Some(cursor_shape) } else { inactive_shape(look.cursor_inactive_style) };
        match shape {
            Some(CursorShape::Beam) => window.paint_quad(fill(Bounds::new(bounds.origin, size(thickness, bounds.size.height)), colors.cursor)),
            Some(CursorShape::Underline) => window.paint_quad(fill(Bounds::new(point(bounds.origin.x, bounds.bottom() - thickness), size(bounds.size.width, thickness)), colors.cursor)),
            Some(CursorShape::HollowBlock) => window.paint_quad(outline(bounds, colors.cursor, gpui::BorderStyle::Solid)),
            Some(CursorShape::Block) if !look.focused => window.paint_quad(fill(bounds, colors.cursor)),
            _ => {}
        }
    }

    let history = term.history_size();
    if let Some(ruler) = look.overview_ruler.as_ref().filter(|_| !term.mode().contains(ghostty_vt::TermMode::ALT_SCREEN)) {
        let canvas = Bounds::new(point(bounds.right() - px(look.scrollbar_width), origin.y), size(px(look.scrollbar_width), px(rows as f32 * metrics.cell_height)));
        paint_overview_ruler(canvas, history + rows, ruler, window);
    }
}

/// xterm.css `.composition-view` (VS Code's media/xterm.css copy overrides nothing) as CompositionHelper.ts
/// `updateCompositionElements` places it: #FFF on #000 at the cursor cell, one cell high with the text centered in that
/// line height, in the terminal's font family and size, and no wider than the space from the cursor to the grid's
/// right edge (`maxWidth`). `direction: rtl` with `overflow: hidden` keeps the end of a longer composition in view.
pub fn paint_composition(bounds: Bounds<Pixels>, instance: &TerminalInstance, text: &str, look: &Look, window: &mut Window) {
    let term = &instance.term;
    let cursor = term.cursor().point;
    let row = cursor.line.0 + term.display_offset() as i32;
    if text.is_empty() || !(0..term.screen_lines() as i32).contains(&row) {
        return;
    }
    let metrics = look.metrics;
    let columns = term.columns();
    let column = cursor.column.0.min(columns.saturating_sub(1));
    let origin = grid_origin(bounds, instance) + point(px(column as f32 * metrics.cell_width), px(row as f32 * metrics.cell_height));
    let font_size = px(metrics.font_size);
    let runs = [TextRun { len: text.len(), font: metrics.font(false, false), color: Hsla::default(), background_color: None, underline: None, strikethrough: None }];
    let shaped = window.text_system().layout_line(text, font_size, &runs, None);
    let (width, hidden) = composition_extent(shaped.width, px((columns - column) as f32 * metrics.cell_width));
    let area = Bounds::new(origin, size(width, px(metrics.cell_height)));
    window.paint_quad(fill(area, gpui::black()));
    let left = origin.x - hidden;
    let (ascent, descent) = (f32::from(shaped.ascent), f32::from(shaped.descent).abs());
    let baseline = f32::from(origin.y) + (metrics.cell_height - ascent - descent) / 2. + ascent;
    let baseline = px((baseline * metrics.scale).round() / metrics.scale);
    window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
        for run in &shaped.runs {
            for glyph in &run.glyphs {
                let at = point(left + glyph.position.x, baseline);
                let result = if glyph.is_emoji { window.paint_emoji(at, run.font_id, glyph.id, font_size) } else { window.paint_glyph(at, run.font_id, glyph.id, font_size, gpui::white()) };
                if let Err(error) = result {
                    eprintln!("[terminal] painting the composition: {error}");
                }
            }
        }
    });
}

/// The composition view's width for text `text_width` wide under `maxWidth`, and how much of the text's start
/// `direction: rtl` with `overflow: hidden` pushes out of it on the left.
pub fn composition_extent(text_width: Pixels, max_width: Pixels) -> (Pixels, Pixels) {
    let width = text_width.min(max_width);
    (width, text_width - width)
}

/// terminalStickyScroll.css `.terminal-sticky-scroll`: its colors, the hover one while the pointer is over it.
pub struct StickyLook {
    pub background: Rgba,
    pub hover: Option<Rgba>,
    pub border: Option<Rgba>,
    pub shadow: Option<Rgba>,
}

/// The overlay: left of the gutter to the scrollbar, its top `shift` rows above the grid's.
pub fn sticky_scroll_bounds(bounds: Bounds<Pixels>, instance: &TerminalInstance, sticky: &StickyScroll, metrics: &CellMetrics, scrollbar_width: f32) -> Bounds<Pixels> {
    let top = grid_origin(bounds, instance).y - px(sticky.shift as f32 * metrics.cell_height);
    Bounds::new(point(bounds.origin.x, top), size(bounds.size.width - px(scrollbar_width), px(sticky.count as f32 * metrics.cell_height)))
}

/// The sticky overlay's own xterm: the buffer lines `sticky` names, without cursor or selection, ` …` after the
/// last when truncated, a `0 3px 2px -2px` shadow and a bottom border.
pub fn paint_sticky_scroll(bounds: Bounds<Pixels>, instance: &TerminalInstance, sticky: &StickyScroll, sticky_look: &StickyLook, look: &Look, window: &mut Window) {
    let metrics = look.metrics;
    let term = &instance.term;
    let overlay = sticky_scroll_bounds(bounds, instance, sticky, metrics, look.scrollbar_width);
    if let Some(shadow) = sticky_look.shadow {
        let shadow = BoxShadow { color: Hsla::from(shadow), offset: point(px(0.), px(3.)), blur_radius: px(2.), spread_radius: px(-2.), inset: false };
        window.paint_drop_shadows(overlay, Corners::default(), &[shadow]);
    }
    let background = sticky_look.hover.unwrap_or(sticky_look.background);
    window.paint_quad(fill(overlay, background));
    if let Some(border) = sticky_look.border {
        window.paint_quad(fill(Bounds::new(point(overlay.origin.x, overlay.bottom()), size(overlay.size.width, px(1.))), border));
    }

    let origin = point(overlay.origin.x + px(GUTTER), overlay.origin.y);
    let overrides = term.color_overrides();
    let resolve = |color: Color, bold: bool| resolve_color(color, bold, &overrides, look);
    let mut contrast_cache: HashMap<([u32; 4], [u32; 4]), Option<Rgba>> = HashMap::new();
    let mut runs = Vec::new();
    for row in 0..sticky.count {
        let line = sticky.start + row as i64;
        let y = origin.y + px(row as f32 * metrics.cell_height);
        let mut text = RowText::default();
        let mut last_column = None;
        let line_cells = term.row(Line((line - term.history_size() as i64) as i32));
        for column in 0..term.columns() {
            let cell = &line_cells[Column(column)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let bold = cell.flags.contains(Flags::BOLD);
            let mut fg = resolve(cell.fg, bold);
            let mut bg = match cell.bg {
                Color::Background => None,
                color => Some(resolve(color, false)),
            };
            if cell.flags.contains(Flags::INVERSE) {
                let cell_background = bg.unwrap_or(background);
                bg = Some(fg);
                fg = cell_background;
            }
            if cell.flags.contains(Flags::DIM) {
                fg.a *= 0.5;
            }
            if look.minimum_contrast_ratio > 1. && !skip_contrast_ratio(cell.c) {
                let cell_background = bg.unwrap_or(background);
                let adjusted = *contrast_cache.entry((key(cell_background), key(fg))).or_insert_with(|| ensure_contrast_ratio(cell_background, Rgba { a: 1., ..fg }, look.minimum_contrast_ratio));
                if let Some(adjusted) = adjusted {
                    fg = Rgba { a: fg.a, ..adjusted };
                }
            }
            let width = if cell.flags.contains(Flags::WIDE_CHAR) { 2. } else { 1. };
            let cell_bounds = Bounds::new(point(origin.x + px(column as f32 * metrics.cell_width), y), size(px(metrics.cell_width * width), px(metrics.cell_height)));
            if let Some(bg) = bg {
                window.paint_quad(fill(cell_bounds, bg));
            }
            if cell.c != ' ' && cell.c != '\0' {
                last_column = Some(column);
            }
            push_cell_text(cell, column, fg, cell_bounds, &mut text, &resolve, look, window);
        }
        if sticky.truncated && row + 1 == sticky.count {
            let column = last_column.map_or(0, |column| column + 2);
            if column < term.columns() {
                let start = text.text.len();
                text.text.push('…');
                text.cells.push(CellText { start, column, fg: look.colors.foreground, bold: false, italic: false });
            }
        }
        let baseline = f32::from(y) + metrics.cell_height - metrics.descent;
        paint_row_text(text, origin.x, px((baseline * metrics.scale).round() / metrics.scale), metrics, &mut runs, window);
    }
}

/// The cell's text joins its row's, shaped and painted later; Powerline custom glyphs, underline and strikethrough paint now.
fn push_cell_text(cell: &Cell, column: usize, fg: Rgba, cell_bounds: Bounds<Pixels>, line: &mut RowText, resolve: &dyn Fn(Color, bool) -> Rgba, look: &Look, window: &mut Window) {
    let metrics = look.metrics;
    let flags = cell.flags;
    if cell.c == ' ' || cell.c == '\0' || flags.contains(Flags::HIDDEN) {
        return;
    }
    if !(custom_powerline(cell, look.custom_glyphs) && paint_powerline_glyph(cell.c, cell_bounds, fg, window)) {
        let start = line.text.len();
        line.text.push(cell.c);
        for &zero_width in cell.zerowidth().into_iter().flatten() {
            line.text.push(zero_width);
        }
        line.cells.push(CellText { start, column, fg, bold: flags.contains(Flags::BOLD), italic: flags.contains(Flags::ITALIC) });
    }
    let decoration_width = cell_bounds.size.width;
    if flags.intersects(Flags::ALL_UNDERLINES) {
        let underline_color = cell.underline_color().map_or(fg, |color| resolve(color, false));
        let style = UnderlineStyle { thickness: px(1.), color: Some(Hsla::from(underline_color)), wavy: flags.contains(Flags::UNDERCURL) };
        window.paint_underline(point(cell_bounds.origin.x, cell_bounds.bottom() - px(metrics.descent.max(2.)) + px(1.)), decoration_width, &style);
    }
    if flags.contains(Flags::STRIKEOUT) {
        let style = StrikethroughStyle { thickness: px(1.), color: Some(Hsla::from(fg)) };
        window.paint_strikethrough(point(cell_bounds.origin.x, cell_bounds.origin.y + px((metrics.cell_height / 2.).round())), decoration_width, &style);
    }
}

/// xterm.js `TextureAtlas.ts` / `RendererUtils.ts` `treatGlyphAsBackgroundColor`: Powerline separators and box-drawing/block
/// characters keep their exact colors under `minimumContrastRatio` so segment transitions match adjacent backgrounds.
fn skip_contrast_ratio(ch: char) -> bool {
    matches!(ch, '\u{2500}'..='\u{259F}' | '\u{E0A4}'..='\u{E0D6}')
}

/// Only a single separator can replace a text run. Keep combining marks with their base.
fn custom_powerline(cell: &Cell, enabled: bool) -> bool {
    enabled && matches!(cell.c, '\u{E0B0}'..='\u{E0BF}' | '\u{E0C4}'..='\u{E0C7}' | '\u{E0D2}' | '\u{E0D4}') && cell.zerowidth.is_empty()
}

/// xterm.js `CustomGlyphDefinitions.ts` (`terminal.integrated.customGlyphs`): draws Powerline geometric separators
/// cleanly across the full cell height so prompts (Oh My Posh, Starship, Powerlevel10k) have no font-scaling gaps.
fn paint_powerline_glyph(ch: char, bounds: Bounds<Pixels>, color: Rgba, window: &mut Window) -> bool {
    let (l, t, r, b) = (bounds.left(), bounds.top(), bounds.right(), bounds.bottom());
    let (w, h) = (bounds.size.width, bounds.size.height);
    let my = t + h * 0.5;
    let stroke_w = px((f32::from(w) / 10.).max(1.));
    // GPUI's fast::path_cache shares outlines and binned tiles across frames and whole-pixel moves.
    let lines = |points: &[gpui::Point<Pixels>], filled: bool| {
        let mut path = if filled { PathBuilder::fill() } else { PathBuilder::stroke(stroke_w) };
        path.move_to(points[0]);
        for &p in &points[1..] {
            path.line_to(p);
        }
        if filled {
            path.close();
        }
        path.build()
    };
    let polygon = |points: &[_]| lines(points, true);
    let polyline = |points: &[_]| lines(points, false);
    let half_circle = |start: Pixels, width: Pixels, filled: bool| {
        let mut path = if filled { PathBuilder::fill() } else { PathBuilder::stroke(stroke_w) };
        let (edge, peak, ctrl, tangent, dy) = if filled { (0., 1., 0.552, 1., 0.276) } else { (0.2, 0.78, 0.422, 0.8, 0.326) };
        let x = |ratio: f32| start + width * ratio;
        path.move_to(point(x(edge), t));
        path.cubic_bezier_to(point(x(peak), my), point(x(ctrl), t), point(x(tangent), my - h * dy));
        path.cubic_bezier_to(point(x(edge), b), point(x(tangent), my + h * dy), point(x(ctrl), b));
        if filled {
            path.close();
        }
        path.build()
    };
    let path = match ch {
        '\u{E0B0}' => polygon(&[point(l, t), point(r, my), point(l, b)]),
        '\u{E0B1}' => polyline(&[point(l, t), point(r, my), point(l, b)]),
        '\u{E0B2}' => polygon(&[point(r, t), point(l, my), point(r, b)]),
        '\u{E0B3}' => polyline(&[point(r, t), point(l, my), point(r, b)]),
        '\u{E0B4}' => half_circle(l, w, true),
        '\u{E0B5}' => half_circle(l, w, false),
        '\u{E0B6}' => half_circle(r, -w, true),
        '\u{E0B7}' => half_circle(r, -w, false),
        '\u{E0B8}' => polygon(&[point(l, t), point(r, b), point(l, b)]),
        '\u{E0B9}' | '\u{E0BF}' => polyline(&[point(l, t), point(r, b)]),
        '\u{E0BA}' => polygon(&[point(r, t), point(r, b), point(l, b)]),
        '\u{E0BB}' | '\u{E0BD}' => polyline(&[point(r, t), point(l, b)]),
        '\u{E0BC}' => polygon(&[point(l, t), point(r, t), point(l, b)]),
        '\u{E0BE}' => polygon(&[point(l, t), point(r, t), point(r, b)]),
        '\u{E0C4}' | '\u{E0C5}' => {
            let rows: &[&[usize]] = &[&[0, 1, 2, 3, 4, 5, 6, 7], &[0, 1, 3, 4, 6, 7], &[0, 2, 4, 6], &[1, 5]];
            paint_pixel_grid(bounds, 4, 8, rows, ch == '\u{E0C5}', color, window);
            return true;
        }
        '\u{E0C6}' | '\u{E0C7}' => {
            let rows: &[&[usize]] = &[&[0, 1, 2, 3, 4, 5], &[0, 2, 4], &[1, 3, 5]];
            paint_pixel_grid(bounds, 3, 6, rows, ch == '\u{E0C7}', color, window);
            return true;
        }
        '\u{E0D2}' | '\u{E0D4}' => {
            let x = |ratio: f32| if ch == '\u{E0D2}' { l + w * ratio } else { r - w * ratio };
            let mut path = PathBuilder::fill();
            let top = t + h * 0.4552;
            let bottom = t + h * 0.5448;
            path.add_polygon(&[point(x(0.9764), t), point(x(0.3179), top), point(x(0.), top), point(x(0.), t)], true);
            path.add_polygon(&[point(x(1.), b), point(x(0.), b), point(x(0.), bottom), point(x(0.3091), bottom)], true);
            path.build()
        }
        _ => return false,
    };
    let Ok(path) = path else { return false };
    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| window.paint_path(path, color));
    true
}

fn paint_pixel_grid(bounds: Bounds<Pixels>, cols: usize, rows: usize, filled_rows_per_col: &[&[usize]], mirrored: bool, color: Rgba, window: &mut Window) {
    let (l, t, w, h) = (f32::from(bounds.left()), f32::from(bounds.top()), f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (cw, ch) = (w / cols as f32, h / rows as f32);
    for (col_idx, filled) in filled_rows_per_col.iter().enumerate() {
        let col = if mirrored { cols - 1 - col_idx } else { col_idx };
        let x0 = l + col as f32 * cw;
        let x1 = l + (col + 1) as f32 * cw;
        for &row in *filled {
            let y0 = t + row as f32 * ch;
            let y1 = t + (row + 1) as f32 * ch;
            window.paint_quad(fill(Bounds::new(point(px(x0), px(y0)), size(px(x1 - x0), px(y1 - y0))), color));
        }
    }
}

/// xterm's color lookup: an OSC 4/10/11 override, else the theme palette, bold colors brightened when
/// `drawBoldTextInBrightColors` is on.
fn resolve_color(color: Color, bold: bool, overrides: &ColorOverrides, look: &Look) -> Rgba {
    let colors = look.colors;
    let index = match color {
        Color::Spec(rgb) => return rgba(rgb.r, rgb.g, rgb.b),
        Color::Indexed(index) if bold && look.draw_bold_text_in_bright_colors && index < 8 => index as usize + 8,
        Color::Indexed(index) => index as usize,
        Color::Foreground => 256,
        Color::Background => 257,
    };
    if let Some(rgb) = overrides[index] {
        return rgba(rgb.r, rgb.g, rgb.b);
    }
    match index {
        0..256 => colors.palette[index],
        256 => colors.foreground,
        _ => colors.background,
    }
}

/// `cursorStyleInactive`: outline, block, line, underline or none while the terminal is not focused.
fn inactive_shape(style: &str) -> Option<CursorShape> {
    match style {
        "outline" => Some(CursorShape::HollowBlock),
        "block" => Some(CursorShape::Block),
        "line" => Some(CursorShape::Beam),
        "underline" => Some(CursorShape::Underline),
        _ => None,
    }
}

/// The monaco scrollbar xterm.js 6 uses for its viewport (Viewport.ts `_sync`): the canvas is the visible size,
/// every buffer line the scroll size.
pub fn scrollbar(instance: &TerminalInstance, cell_height: f32) -> Scrollbar {
    let term = &instance.term;
    let (rows, history) = (term.screen_lines() as f32, term.history_size());
    let top_row = history.saturating_sub(term.display_offset()) as f32;
    Scrollbar::new(0., rows * cell_height, (rows + history as f32) * cell_height, top_row * cell_height)
}

/// The track over the grid's rows at the right edge of the xterm element.
pub fn scrollbar_track(xterm: Bounds<Pixels>, instance: &TerminalInstance, bar: Scrollbar, width: f32) -> Bounds<Pixels> {
    Bounds::new(point(xterm.right() - px(width), xterm.origin.y + px(instance.grid_top)), size(px(width), px(bar.track)))
}

pub fn slider_bounds(track: Bounds<Pixels>, bar: Scrollbar) -> Bounds<Pixels> {
    Bounds::new(point(track.origin.x, track.origin.y + px(bar.slider_position)), size(track.size.width, px(bar.slider_size)))
}

/// `_addScrollbar`'s DomScrollableElement: a 10px horizontal slider over the pane's bottom, sized to the part of
/// the fixed width xterm it shows.
pub fn paint_horizontal_scrollbar(pane: Bounds<Pixels>, xterm: Bounds<Pixels>, look: &Look, window: &mut Window) {
    let track = f32::from(pane.size.width);
    // `scrollWidth: this._fixedCols * charWidth + 40`
    let scroll_width = f32::from(xterm.size.width) - GUTTER - look.scrollbar_width + 40.;
    if scroll_width <= track {
        return;
    }
    let slider_width = (track * track / scroll_width).max(20.);
    let left = (track - slider_width) * f32::from(pane.origin.x - xterm.origin.x) / (scroll_width - track);
    let slider = Bounds::new(point(pane.origin.x + px(left), pane.bottom() - px(10.)), size(px(slider_width), px(10.)));
    window.paint_quad(fill(slider, look.scrollbar_slider));
}

/// xterm.js OverviewRulerRenderer: a left and top border, then each mark a third of the ruler wide at its line,
/// 6 to 12 pixels tall by the pixels a line gets.
fn paint_overview_ruler(canvas: Bounds<Pixels>, buffer_lines: usize, ruler: &OverviewRuler, window: &mut Window) {
    let (width, height) = (f32::from(canvas.size.width), f32::from(canvas.size.height));
    window.paint_quad(fill(Bounds::new(canvas.origin, size(px(1.), canvas.size.height)), ruler.border));
    window.paint_quad(fill(Bounds::new(canvas.origin + point(px(1.), px(0.)), size(px(width - 1.), px(1.))), ruler.border));
    let outer = ((width - 1.) / 3.).floor();
    let center = ((width - 1.) / 3.).ceil();
    let mark_height = (height / buffer_lines as f32).clamp(6., 12.).round();
    let y = |line: i64| ((height - 1.) * line as f32 / buffer_lines as f32 - mark_height / 2.).round();
    for &(line, color, right) in &ruler.marks {
        let x = if right { 1. + outer + center } else { 1. };
        window.paint_quad(fill(Bounds::new(canvas.origin + point(px(x), px(y(line))), size(px(outer), px(mark_height))), color));
    }
    if let Some((line, color)) = ruler.navigation {
        window.paint_quad(fill(Bounds::new(canvas.origin + point(px(1.), px(y(line))), size(px(width - 1.), px(mark_height))), color));
    }
}

#[derive(Default)]
struct RowText {
    text: String,
    cells: Vec<CellText>,
}

struct CellText {
    /// The byte offset of the cell's text in its row.
    start: usize,
    column: usize,
    fg: Rgba,
    bold: bool,
    italic: bool,
}

fn row_runs(line: &RowText, metrics: &CellMetrics, runs: &mut Vec<TextRun>) {
    runs.clear();
    // xterm.js GlyphRenderer.ts asks the atlas for each cell independently. On Linux,
    // CosmicTextSystem's pick_covering_slot prefers the last fallback over earlier faces
    // until the primary covers a character again. Restart at distinct adjacent non-ASCII
    // cells, keeping each cell's combining marks and ZWJ sequence together.
    let reset_fallback = cfg!(target_os = "linux") && line.text.len() != line.cells.len() && metrics.fallbacks.is_some();
    let bytes = line.text.as_bytes();
    let mut run_style = None;
    for (index, cell) in line.cells.iter().enumerate() {
        let end = line.cells.get(index + 1).map_or(line.text.len(), |next| next.start);
        let style = (cell.bold, cell.italic);
        let restart = reset_fallback && index > 0 && !bytes[cell.start].is_ascii() && {
            let previous = line.cells[index - 1].start;
            !bytes[previous].is_ascii() && bytes[previous..cell.start] != bytes[cell.start..end]
        };
        match runs.last_mut() {
            Some(run) if run_style == Some(style) && !restart => run.len += end - cell.start,
            _ => {
                // WindowTextSystem::font_runs merges identical fonts and decorations. Alternate
                // layout colors to retain the boundary. paint_row_text uses the cell's actual fg.
                let color = if reset_fallback && runs.len() % 2 == 1 { Hsla::black() } else { Hsla::default() };
                runs.push(TextRun { len: end - cell.start, font: metrics.font(cell.bold, cell.italic), color, background_color: None, underline: None, strikethrough: None });
                run_style = Some(style);
            }
        }
    }
}

/// Shapes a row's text in one pass and paints each glyph at its cell, as xterm draws every cell on the grid
/// whatever the font's advance.
fn paint_row_text(line: RowText, left: Pixels, baseline: Pixels, metrics: &CellMetrics, runs: &mut Vec<TextRun>, window: &mut Window) {
    if line.cells.is_empty() {
        return;
    }
    row_runs(&line, metrics, runs);
    let font_size = px(metrics.font_size);
    // We paint decorations ourselves. layout_line also avoids converting a cached row into a SharedString.
    let shaped = window.text_system().layout_line(line.text, font_size, runs, None);
    let mut cell_index = 0;
    let mut cluster_x = px(0.);
    for run in &shaped.runs {
        for glyph in &run.glyphs {
            while cell_index + 1 < line.cells.len() && line.cells[cell_index + 1].start <= glyph.index {
                cell_index += 1;
                cluster_x = glyph.position.x;
            }
            if cell_index == 0 && glyph.index == 0 {
                cluster_x = px(0.).min(glyph.position.x);
            }
            let cell = &line.cells[cell_index];
            let x = left + px(cell.column as f32 * metrics.cell_width) + (glyph.position.x - cluster_x);
            let origin = point(x, baseline);
            let result = if glyph.is_emoji {
                window.paint_emoji(origin, run.font_id, glyph.id, font_size)
            } else {
                window.paint_glyph(origin, run.font_id, glyph.id, font_size, Hsla::from(cell.fg))
            };
            if let Err(error) = result {
                eprintln!("[terminal] painting a glyph: {error}");
            }
        }
    }
}

fn rgba(r: u8, g: u8, b: u8) -> Rgba {
    Rgba { r: r as f32 / 255., g: g as f32 / 255., b: b as f32 / 255., a: 1. }
}

fn key(color: Rgba) -> [u32; 4] {
    [color.r, color.g, color.b, color.a].map(f32::to_bits)
}

/// The viewport cell under a position, with the side of the cell it is on (xterm's `getCoords`).
pub fn cell_at(bounds: Bounds<Pixels>, position: gpui::Point<Pixels>, instance: &TerminalInstance, metrics: &CellMetrics) -> (i32, usize, Side) {
    let term = &instance.term;
    let origin = grid_origin(bounds, instance);
    let x = f32::from(position.x - origin.x).max(0.);
    let y = f32::from(position.y - origin.y);
    let column = ((x / metrics.cell_width) as usize).min(term.columns() - 1);
    let side = if x - column as f32 * metrics.cell_width < metrics.cell_width / 2. { Side::Left } else { Side::Right };
    let row = (y / metrics.cell_height).floor() as i32;
    (row, column, side)
}

#[cfg(test)]
mod tests {
    use super::{custom_powerline, skip_contrast_ratio};
    use ghostty_vt::Cell;

    #[gpui::test]
    fn styled_cells_keep_the_measured_fallback_chain(cx: &mut gpui::TestAppContext) {
        use gpui::{FontFallbacks, FontWeight};
        let fallbacks = FontFallbacks::from_fonts(vec!["Symbols Nerd Font Mono".into(), "MesloLGS NF".into()]);
        cx.add_empty_window().update(|window, _| {
            let metrics = super::CellMetrics::measure(window, "Menlo".into(), Some(fallbacks.clone()), 12., 1., 0., FontWeight::NORMAL, FontWeight::BOLD);
            for (bold, italic) in [(false, false), (true, false), (false, true), (true, true)] {
                assert_eq!(metrics.font(bold, italic).fallbacks.as_ref(), Some(&fallbacks));
            }
        });
    }

    fn row(cells: &[&str]) -> super::RowText {
        let mut line = super::RowText::default();
        for (column, text) in cells.iter().enumerate() {
            line.cells.push(super::CellText { start: line.text.len(), column, fg: Default::default(), bold: false, italic: false });
            line.text.push_str(text);
        }
        line
    }

    #[gpui::test]
    fn fallback_boundaries_keep_ascii_and_whole_cells_together(cx: &mut gpui::TestAppContext) {
        use gpui::{FontFallbacks, FontWeight};
        let fallbacks = FontFallbacks::from_fonts(vec!["Symbols Nerd Font Mono".into(), "MesloLGS NF".into()]);
        let mut metrics = cx.add_empty_window().update(|window, _| {
            super::CellMetrics::measure(window, "Menlo".into(), Some(fallbacks), 12., 1., 0., FontWeight::NORMAL, FontWeight::BOLD)
        });
        let mut runs = Vec::new();
        super::row_runs(&row(&["a", "b", "c"]), &metrics, &mut runs);
        assert_eq!(runs.len(), 1);
        let mut line = row(&["a", "👩‍💻", "⟳", "⟳", "é\u{301}", "b"]);
        line.cells.last_mut().unwrap().bold = true;
        super::row_runs(&line, &metrics, &mut runs);
        let lengths: Vec<_> = runs.iter().map(|run| run.len).collect();
        if cfg!(target_os = "linux") {
            assert_eq!(lengths, ["a👩‍💻".len(), "⟳⟳".len(), "é\u{301}".len(), 1]);
        } else {
            assert_eq!(lengths, [line.text.len() - 1, 1]);
        }
        assert_eq!(runs.last().unwrap().font.weight, FontWeight::BOLD);
        metrics.fallbacks = None;
        super::row_runs(&line, &metrics, &mut runs);
        assert_eq!(runs.len(), 2);
    }

    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn adjacent_cells_choose_the_same_fallback_as_in_isolation(cx: &mut gpui::TestAppContext) {
        use gpui::{FontFallbacks, FontWeight, TextSystem, WindowTextSystem, px};

        let platform = gpui_platform::current_text_system();
        let families = platform.all_font_names();
        if !["DejaVu Sans Mono", "DejaVu Serif", "DejaVu Sans"].iter().all(|name| families.iter().any(|family| family == name)) {
            return;
        }
        let text = WindowTextSystem::new(std::sync::Arc::new(TextSystem::new(platform)));
        let fallbacks = FontFallbacks::from_fonts(vec!["DejaVu Serif".into(), "DejaVu Sans".into()]);
        let metrics = cx.add_empty_window().update(|window, _| {
            super::CellMetrics::measure(window, "DejaVu Sans Mono".into(), Some(fallbacks), 12., 1., 0., FontWeight::NORMAL, FontWeight::BOLD)
        });
        let glyph = |cells: &[&str]| {
            let line = row(cells);
            let mut runs = Vec::new();
            super::row_runs(&line, &metrics, &mut runs);
            let layout = text.layout_line(line.text, px(metrics.font_size), &runs, None);
            let run = layout.runs.last().unwrap();
            (run.font_id, run.glyphs.last().unwrap().id)
        };
        // Sans has the emoji. Both Serif and Sans have the arrow, so Serif should win.
        assert_eq!(glyph(&["😀", "⟳"]), glyph(&["⟳"]));
    }

    #[test]
    fn custom_glyphs_only_replace_single_powerline_separators() {
        for c in ['\u{E0B0}', '\u{E0B5}', '\u{E0BF}', '\u{E0C4}', '\u{E0D2}', '\u{E0D4}'] {
            let mut cell = Cell { c, ..Cell::default() };
            assert!(custom_powerline(&cell, true));
            assert!(!custom_powerline(&cell, false));
            cell.zerowidth.push('\u{301}');
            assert!(!custom_powerline(&cell, true));
        }
        for c in ['x', '\u{E0A0}', '\u{E0D6}', '\u{E0D7}', '\u{F303}'] {
            assert!(!custom_powerline(&Cell { c, ..Cell::default() }, true));
        }
    }

    #[test]
    fn powerline_and_box_drawing_skip_minimum_contrast_ratio() {
        for ch in ['\u{2500}', '\u{2588}', '\u{259F}', '\u{E0A4}', '\u{E0B0}', '\u{E0BA}', '\u{E0BC}', '\u{E0C5}', '\u{E0D6}'] {
            assert!(skip_contrast_ratio(ch), "U+{:04X} should keep its exact color", ch as u32);
        }
        for ch in ['A', '0', ' ', '\u{E0A0}', '\u{E0D7}', '\u{F303}'] {
            assert!(!skip_contrast_ratio(ch), "U+{:04X} should still honor minimumContrastRatio", ch as u32);
        }
    }
}
