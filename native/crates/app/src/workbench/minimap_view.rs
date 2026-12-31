//! The minimap (minimap.ts `Minimap` and `InnerMinimap`, minimap.css) left of the vertical scrollbar, or at the text
//! area's left edge with `editor.minimap.side: left`: the lines canvas, the decorations canvas over it, the slider and
//! the shadow.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, DispatchPhase, Font, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, RenderImage, Rgba, SharedString, Stateful,
    Task, TextRun, Window, canvas, div, fill, font, point, prelude::*, px, size,
};
use image::{Frame, RgbaImage};

use super::Workbench;
use crate::editor::minimap::{
    CharRenderer, LinesColors, MINIMAP_GUTTER_WIDTH, MinimapLayout, MinimapLayoutInfo, MinimapLayoutInput, MinimapOptions, MinimapRange, MinimapSampling, MinimapSide, MinimapSize, RenderedLines,
    SliderOptions, compute_minimap_layout, contained_minimap_line_count, decoration_fills, render_lines,
};
use crate::editor::folding::{FoldDecoration, hidden_range};
use crate::editor::section_headers::{FindOptions, SectionHeader, find_section_headers, fit_section_header, moved_section_headers};
use crate::editor::{OpenEditor, Position, TextModel, Viewport};
use crate::theme::relative_luminance;
use crate::workbench::editor_options::{
    MINIMAP_AUTOHIDE, MINIMAP_ENABLED, MINIMAP_MARK_SECTION_HEADER_REGEX, MINIMAP_MAX_COLUMN, MINIMAP_RENDER_CHARACTERS, MINIMAP_SCALE, MINIMAP_SECTION_HEADER_FONT_SIZE, MINIMAP_SECTION_HEADER_LETTER_SPACING,
    MINIMAP_SHOW_MARK_SECTION_HEADERS, MINIMAP_SHOW_REGION_SECTION_HEADERS, MINIMAP_SHOW_SLIDER, MINIMAP_SIDE, MINIMAP_SIZE,
};

/// minimap.css `.minimap-slider` opacity transition, and `_hideSliderAfterScrollScheduler`.
const SLIDER_FADE: Duration = Duration::from_millis(100);
const SLIDER_SCROLLING_TIMEOUT: Duration = Duration::from_millis(500);
/// `_hideDelayedScheduler` of `autohide: scroll`.
const MINIMAP_HIDE_DELAY: Duration = Duration::from_millis(500);
/// minimap.css `.minimap-shadow-visible`: a 6px strip left of the minimap with `--vscode-shadow-md`,
/// `0 0 6px rgba(0, 0, 0, 0.08)`, a blur of sigma 3px.
const SHADOW_STRIP_WIDTH: f32 = 6.;
const SHADOW_ALPHA: f32 = 0.08;
const SHADOW_SIGMA: f32 = 3.;
/// sectionHeaders.ts `onDidChangeModelTokens`: `computeSectionHeaders.schedule(1000)`.
const TOKENS_CHANGED_DELAY: Duration = Duration::from_millis(1000);

#[derive(Default)]
pub(super) struct Minimap {
    /// The minimap's layout in the text area and the window's pixel ratio, from the last layout.
    pub info: Option<(MinimapLayoutInfo, f64)>,
    /// `_lastRenderData.renderedLayout` with the model it showed: the next layout keeps the lines from jumping back.
    rendered: Cell<Option<(u32, MinimapLayout)>>,
    /// `_samplingState` with the model, its version and the view lines of its model lines then.
    sampling: RefCell<Option<(u32, u32, ViewLineCounts, MinimapSampling)>>,
    image: RefCell<Option<Arc<RenderImage>>>,
    /// The RGBA lines behind `image`, whose unchanged rows the next frame copies.
    lines: RefCell<Option<RenderedLines>>,
    /// Replaced images, dropped from the sprite atlas at the next paint.
    stale: Rc<RefCell<Vec<Arc<RenderImage>>>>,
    /// Window y of the minimap, recorded at paint, to turn a press into a minimap row.
    top: Rc<Cell<f32>>,
    mouse_over: bool,
    /// `slider-scrolling`: shown for 500ms after the scroll top changes.
    scrolling: Option<Task<()>>,
    scroll_top: f32,
    drag: Option<MinimapDrag>,
    slider: Fade,
    /// `autohide`: the minimap's own opacity, shown while hovered (`mouseover`) or `active` (`scroll`).
    autohide: Fade,
    /// `active` of `autohide: scroll`: shown after a scroll until 500ms pass without the pointer over it.
    active: Option<Task<()>>,
    /// The section headers of a model version and the find options they were found with.
    section_headers: RefCell<Option<FoundSectionHeaders>>,
}

/// A section header in the minimap's lines: its view line (1-based), label and separator line.
struct SectionLabel {
    view_line: usize,
    text: String,
    has_separator_line: bool,
}

/// `_startSliderDragging`: the pointer's window y at the press, the layout then and the editor's scroll top.
#[derive(Clone, Copy)]
struct MinimapDrag {
    pointer: f32,
    layout: MinimapLayout,
    scroll_top: f32,
}

/// An opacity transition between hidden (0) and shown (1).
#[derive(Default)]
struct Fade {
    shown: bool,
    /// When `shown` last flipped, and the opacity the transition started from.
    changed: Option<(Instant, f32)>,
}

impl Fade {
    fn set(&mut self, shown: bool, now: Instant, transition: Transition) {
        if self.shown != shown {
            let from = self.opacity(now, transition);
            self.shown = shown;
            self.changed = Some((now, from));
        }
    }

    fn opacity(&self, now: Instant, (duration, curve): Transition) -> f32 {
        let target = if self.shown { 1. } else { 0. };
        let Some((at, from)) = self.changed else { return target };
        let progress = (now.duration_since(at).as_secs_f32() / duration.as_secs_f32()).min(1.);
        from + (target - from) * curve(progress)
    }

    fn in_transition(&self, now: Instant, transition: Transition) -> bool {
        self.opacity(now, transition) != if self.shown { 1. } else { 0. }
    }
}

type Transition = (Duration, fn(f32) -> f32);
/// minimap.css: `transition: opacity 100ms linear` on the slider, `transition: opacity 0.5s` (ease) on the minimap.
const SLIDER_TRANSITION: Transition = (SLIDER_FADE, |progress| progress);
const AUTOHIDE_TRANSITION: Transition = (Duration::from_millis(500), super::editor_view::ease);

impl Minimap {
    fn update_slider(&mut self, now: Instant) {
        let shown = self.mouse_over || self.scrolling.is_some() || self.drag.is_some();
        self.slider.set(shown, now, SLIDER_TRANSITION);
    }

    pub(super) fn in_transition(&self, now: Instant) -> bool {
        self.slider.in_transition(now, SLIDER_TRANSITION) || self.autohide.in_transition(now, AUTOHIDE_TRANSITION)
    }
}

/// The `editor.minimap.*` settings of the view, validated as `EditorMinimap.validate`.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct MinimapSettings {
    pub enabled: bool,
    pub layout: MinimapOptions,
    pub slider_always: bool,
    pub autohide: Autohide,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Autohide {
    None,
    Mouseover,
    Scroll,
}

/// `EditorLayoutInfoComputer` for the minimap: the text area's outer size, the gutter's width, the editor font's
/// metrics and the view's line count.
pub(super) fn minimap_info(outer_width: f32, outer_height: f32, content_left: f32, char_width: f32, line_height: f32, view_line_count: usize, pixel_ratio: f32, vertical_scrollbar_width: f32, scroll_beyond_last_line: bool, options: MinimapOptions) -> MinimapLayoutInfo {
    compute_minimap_layout(&layout_input(outer_width, outer_height, content_left, char_width, line_height, view_line_count, pixel_ratio, vertical_scrollbar_width, scroll_beyond_last_line, options))
}

fn layout_input(outer_width: f32, outer_height: f32, content_left: f32, char_width: f32, line_height: f32, view_line_count: usize, pixel_ratio: f32, vertical_scrollbar_width: f32, scroll_beyond_last_line: bool, options: MinimapOptions) -> MinimapLayoutInput {
    MinimapLayoutInput {
        outer_width: outer_width as f64,
        outer_height: outer_height as f64,
        line_height: line_height as f64,
        typical_halfwidth_character_width: char_width as f64,
        pixel_ratio: pixel_ratio as f64,
        scroll_beyond_last_line,
        padding_top: 0.,
        padding_bottom: 0.,
        vertical_scrollbar_width: vertical_scrollbar_width as f64,
        view_line_count,
        remaining_width: (outer_width - content_left) as f64,
        options,
    }
}

/// `MinimapSamplingState.compute` for the editor's view lines from `old`; only the heights count, the widths are 0.
fn minimap_sampling(editor: &OpenEditor, viewport: Viewport, pixel_ratio: f64, options: MinimapOptions, old: Option<&MinimapSampling>) -> MinimapSampling {
    let input = layout_input(0., viewport.height, 0., viewport.char_width, viewport.line_height, editor.view_line_count(), pixel_ratio as f32, viewport.vertical_scrollbar_width, viewport.scroll_beyond_last_line, options);
    MinimapSampling::compute(editor.view_line_count(), contained_minimap_line_count(&input).minimap_line_count as usize, old)
}

/// viewModelLines.ts `projectedModelLineLineCounts`: the view lines of each model line, none for a hidden one.
#[derive(Clone)]
struct ViewLineCounts {
    line_count: usize,
    hidden: Vec<Range<usize>>,
    wrapped_starts: Option<Rc<crate::editor::word_wrap::ViewStarts>>,
}

impl ViewLineCounts {
    fn of(editor: &OpenEditor) -> Self {
        ViewLineCounts { line_count: editor.document().lines.len(), hidden: editor.folding.hidden().to_vec(), wrapped_starts: editor.wraps().then(|| editor.view_starts()) }
    }

    fn count(&self, line: usize) -> usize {
        match &self.wrapped_starts {
            Some(starts) => starts.count(line),
            None => usize::from(hidden_range(&self.hidden, line).is_none()),
        }
    }
}

fn follow_line_change(sampling: &mut MinimapSampling, line_start: usize, old_count: usize, new_count: usize) {
    let kept_end = line_start + old_count.min(new_count);
    if old_count > new_count {
        sampling.on_lines_deleted(kept_end, kept_end + old_count - new_count - 1);
    }
    if new_count > old_count {
        sampling.on_lines_inserted(kept_end, kept_end + new_count - old_count - 1);
    }
}

/// `MinimapSamplingState.onLinesDeleted` and `onLinesInserted` for the view line events of the model's replaces
/// since `old`'s version: textModel.ts `_doApplyEdits` reports each replace's changed lines (last first), its
/// deleted lines, then its inserted ones, and viewModelLines.ts turns them into view lines, a changed or inserted
/// line with its line breaks after the edits (`lineNumberPostEdit`).
fn follow_edits(sampling: &mut MinimapSampling, model: &TextModel, version: u32, old: &ViewLineCounts, new: &ViewLineCounts) {
    if !model.edits.first().is_some_and(|(first, ..)| *first <= version) {
        return;
    }
    let first = model.edits.partition_point(|(edit_version, ..)| *edit_version < version);
    let edits = &model.edits[first..];
    // A replace the log does not hold (a reload) is a `Flush`: the state stays as `onFlushed` keeps it.
    let line_delta: isize = edits.iter().map(|(_, _, end, new_end, _)| new_end.line as isize - end.line as isize).sum();
    if old.line_count as isize + line_delta != new.line_count as isize {
        return;
    }
    if let [(.., start, end, new_end, _)] = edits
        && start.line == end.line && start.line == new_end.line
        && let Some(starts) = &old.wrapped_starts
    {
        follow_line_change(sampling, starts.view_line(start.line) + 1, old.count(start.line), new.count(start.line));
        return;
    }
    let mut counts = match &old.wrapped_starts {
        Some(starts) => starts.counts(),
        None => (0..old.line_count).map(|line| old.count(line)).collect(),
    };
    for (index, &(_, start, end, new_end, _)) in edits.iter().enumerate() {
        // shortcut: a line two versions between frames both edit counts its last line breaks at both, where upstream
        // breaks it per version; upgrade if the word wrap keeps the breaks of each version.
        let new_count = |line: usize| new.count(line_after(&edits[index + 1..], line));
        let (deleting, inserting) = (end.line - start.line, new_end.line - start.line);
        let editing = deleting.min(inserting);
        let edit_start = counts[..start.line].iter().sum::<usize>() + 1;
        let mut line_start = edit_start + counts[start.line..=start.line + editing].iter().sum::<usize>();
        for line in (start.line..=start.line + editing).rev() {
            let (old_count, new_count) = (counts[line], new_count(line));
            line_start -= old_count;
            follow_line_change(sampling, line_start, old_count, new_count);
            counts[line] = new_count;
        }
        let splice = start.line + editing + 1;
        let splice_view_line = edit_start + counts[start.line..splice].iter().sum::<usize>();
        if deleting > editing {
            let deleted: usize = counts.drain(splice..=start.line + deleting).sum();
            if deleted > 0 {
                sampling.on_lines_deleted(splice_view_line, splice_view_line + deleted - 1);
            }
        }
        if inserting > editing {
            let inserted: Vec<_> = (splice..=start.line + inserting).map(new_count).collect();
            let inserted_view_lines: usize = inserted.iter().sum();
            if inserted_view_lines > 0 {
                sampling.on_lines_inserted(splice_view_line, splice_view_line + inserted_view_lines - 1);
            }
            counts.splice(splice..splice, inserted);
        }
    }
}

/// The 0-based model line `line` moved through `edits`; a line inside a replace keeps its offset in it, clamped.
fn line_after(edits: &[(u32, Position, Position, Position, usize)], line: usize) -> usize {
    let mut line = line;
    for &(_, start, end, new_end, _) in edits {
        line = if line < start.line {
            line
        } else if line > end.line {
            line - end.line + new_end.line
        } else {
            start.line + (line - start.line).min(new_end.line - start.line)
        };
    }
    line
}

/// The 1-based view line a 1-based minimap line shows.
fn sampled_view_line(sampling: Option<&MinimapSampling>, minimap_line: usize) -> usize {
    sampling.map_or(minimap_line, |sampling| sampling.lines[minimap_line - 1])
}

impl Workbench {
    /// `_recreateLineSampling` from the last frame's state, moved through the edits since.
    fn sticky_minimap_sampling(&self, editor: &OpenEditor, viewport: Viewport, pixel_ratio: f64, options: MinimapOptions) -> MinimapSampling {
        let model = editor.text_model();
        let view_lines = ViewLineCounts::of(editor);
        let mut cached = self.minimap.sampling.borrow_mut();
        let mut old = cached.take().filter(|(model_id, ..)| *model_id == editor.model_id);
        if let Some((_, version, old_view_lines, sampling)) = &mut old
            && *version != model.version_id
        {
            follow_edits(sampling, &model, *version, old_view_lines, &view_lines);
        }
        let sampling = minimap_sampling(editor, viewport, pixel_ratio, options, old.as_ref().map(|(.., sampling)| sampling));
        *cached = Some((editor.model_id, model.version_id, view_lines, sampling.clone()));
        sampling
    }

    /// `InnerMinimap.render`: the slider's layout, the lines and decorations of the lines it covers.
    pub(super) fn minimap(&self, editor: &OpenEditor, cx: &mut Context<Self>) -> Option<Stateful<gpui::Div>> {
        let (info, pixel_ratio) = self.minimap.info?;
        if info.canvas_inner_width == 0. || info.canvas_inner_height == 0. {
            return None;
        }
        let viewport = self.editors.viewport;
        let settings = self.minimap_settings(editor);
        let sampling = info.is_sampling.then(|| Rc::new(self.sticky_minimap_sampling(editor, viewport, pixel_ratio, settings.layout)));
        let layout = self.minimap_layout(editor, info, pixel_ratio, viewport, sampling.as_deref());
        let image = self.minimap_image(editor, &info, &layout, sampling.as_deref());
        let fills = self.minimap_decorations(editor, &info, &layout, sampling.as_deref(), cx);
        let label_options = self.section_header_options(editor);
        let labels = self.minimap_section_labels(editor, &info, pixel_ratio, &layout, &label_options, sampling.as_deref());
        let background = self.minimap_background();
        let label_background = Rgba { a: 0.7, ..background };
        let label_foreground = Rgba { a: 1., ..self.theme.color("editor.foreground").unwrap_or_else(|| Rgba::try_from(self.theme.tokens.color_map()[1].as_str()).expect("the token color map holds hex colors")) };
        let now = cx.background_executor().now();
        // minimap.css: only `.slider-mouseover` hides the slider.
        let opacity = if settings.slider_always { 1. } else { self.minimap.slider.opacity(now, SLIDER_TRANSITION) };
        let minimap_opacity = if settings.autohide == Autohide::None { 1. } else { self.minimap.autohide.opacity(now, AUTOHIDE_TRANSITION) };
        // `.minimap-autohide-scroll` takes pointer events only while `active`.
        let takes_pointer = settings.autohide != Autohide::Scroll || self.minimap.active.is_some();
        let dragging = self.minimap.drag.is_some();
        let slider_color = |key: &str| self.color(key);
        let (slider, slider_hover, slider_active) = (slider_color("minimapSlider.background"), slider_color("minimapSlider.hoverBackground"), slider_color("minimapSlider.activeBackground"));
        let shadow = editor.scroll.left + viewport.width < editor.scroll_width(viewport);
        let stale = self.minimap.stale.clone();
        let top = self.minimap.top.clone();
        let drag = self.minimap.drag;
        let workbench = cx.entity();
        let lines = canvas(
            move |bounds, _, _| top.set(f32::from(bounds.top())),
            move |bounds, _, window, _| {
                for image in stale.borrow_mut().drain(..) {
                    window.drop_image(image).expect("dropping a sprite cannot fail");
                }
                window.paint_image(bounds, bounds, Default::default(), image, 0, false).expect("the minimap image fits the atlas");
                let device = |value: f64| px((value / pixel_ratio) as f32);
                for decoration in &fills {
                    let origin = bounds.origin + point(device(decoration.x), device(decoration.y));
                    window.paint_quad(fill(Bounds::new(origin, size(device(decoration.width), device(decoration.height))), decoration.color));
                }
                paint_section_labels(&labels, &label_options, &info, pixel_ratio, &layout, label_background, label_foreground, bounds.origin, window);
                let Some(drag) = drag else { return };
                let workbench_moved = workbench.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        workbench_moved.update(cx, |workbench, cx| workbench.drag_minimap_slider(drag, f32::from(event.position.y), cx));
                    }
                });
                let workbench = workbench.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        workbench.update(cx, |workbench, cx| {
                            workbench.minimap.drag = None;
                            workbench.minimap.update_slider(cx.background_executor().now());
                            cx.notify();
                        });
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .w(px(info.canvas_outer_width as f32))
        .h(px(info.canvas_outer_height as f32));
        let slider_fill = div()
            .size_full()
            // roundedCorners.css: `.minimap-slider-horizontal` matches the scrollbar sliders' 4px.
            .rounded(px(super::list_scroll::SLIDER_RADIUS))
            .bg(if dragging { slider_active } else { slider })
            .when(!dragging, |fill| fill.hover(move |style| style.bg(slider_hover)));
        let slider = div()
            .id("minimap-slider")
            .absolute()
            .left_0()
            .top(px(layout.slider_top as f32))
            .w_full()
            .h(px(layout.slider_height as f32))
            .opacity(opacity)
            .child(slider_fill)
            .when(takes_pointer, |slider| {
                slider.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |workbench, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        workbench.start_minimap_drag(f32::from(event.position.y), layout, cx);
                    }),
                )
            });
        Some(
            div()
                .id("minimap")
                .absolute()
                .top_0()
                .left(px(info.left as f32))
                .w(px(info.width as f32))
                .h(px(viewport.height))
                // _applyLayout paints an opaque minimap background behind the canvas too.
                .when(background.a == 1., |minimap| minimap.bg(background))
                .opacity(minimap_opacity)
                .when(shadow, |minimap| minimap.child(self.minimap_shadow().absolute().top_0().h_full().left(px(-SHADOW_STRIP_WIDTH - 3. * SHADOW_SIGMA)).w(px(3. * SHADOW_SIGMA))))
                .child(lines)
                .when(layout.slider_needed, |minimap| minimap.child(slider))
                .when(takes_pointer, |minimap| {
                    minimap
                        .cursor_default()
                        .block_mouse_except_scroll()
                        .on_hover(cx.listener(|workbench, hovered: &bool, _, cx| {
                            workbench.minimap.mouse_over = *hovered;
                            workbench.minimap_mouse_over_changed(cx);
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |workbench, event: &MouseDownEvent, _, cx| workbench.press_minimap(f32::from(event.position.y), info, pixel_ratio, layout, sampling.as_deref(), cx)),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|workbench, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                workbench.show_scrollbar_context_menu(event.position, window, cx);
                            }),
                        )
                }),
        )
    }

    /// `MinimapLayout.create` from the last frame's layout of the same editor.
    fn minimap_layout(&self, editor: &OpenEditor, info: MinimapLayoutInfo, pixel_ratio: f64, viewport: Viewport, sampling: Option<&MinimapSampling>) -> MinimapLayout {
        let options = SliderOptions {
            pixel_ratio,
            minimap_line_height: info.line_height,
            canvas_inner_height: info.canvas_inner_height,
            line_height: viewport.line_height as f64,
            height_is_editor_height: info.height_is_editor_height,
            minimap_height: viewport.height as f64,
            padding_top: 0.,
            padding_bottom: 0.,
            // Same effective flag as `Editor::scroll_height` and the overview ruler.
            scroll_beyond_last_line: viewport.scroll_beyond_last_line,
        };
        let previous = self.minimap.rendered.get().filter(|(model_id, _)| *model_id == editor.model_id).map(|(_, layout)| layout);
        let (mut first_line, mut line_count) = (editor.visible_lines(viewport).start + 1, editor.view_line_count());
        if let Some(sampling) = sampling {
            (first_line, line_count) = (sampling.minimap_line(first_line), sampling.lines.len());
        }
        let layout = MinimapLayout::create(&options, first_line, viewport.height as f64, line_count, editor.view_line_count(), editor.scroll.top as f64, editor.scroll_height(viewport) as f64, previous.as_ref());
        self.minimap.rendered.set(Some((editor.model_id, layout)));
        layout
    }

    /// `renderLines`, kept as the last image while its pixels do not change, so the atlas holds one minimap.
    fn minimap_image(&self, editor: &OpenEditor, info: &MinimapLayoutInfo, layout: &MinimapLayout, sampling: Option<&MinimapSampling>) -> Arc<RenderImage> {
        let color_map = self.theme.tokens.color_map();
        let default_background = Rgba::try_from(color_map[2].as_str()).expect("the token color map holds hex colors");
        let colors = LinesColors {
            background: bytes(self.minimap_background()),
            default_background: [default_background.r, default_background.g, default_background.b].map(byte),
            foreground_alpha: self.theme.color("minimap.foregroundOpacity").map_or(255, |color| byte(color.a)),
            use_lighter_font: relative_luminance(default_background) >= 0.5,
        };
        let document = &editor.document();
        let tab_size = document.indentation.tab_size;
        let renderer = CharRenderer::create(info.scale);
        let token_colors = crate::syntax::Tokenization::minimap_colors(&self.theme);
        let mut lines = self.minimap.lines.borrow_mut();
        let Some(rendered) = render_lines(info, layout, &renderer, &colors, tab_size, lines.as_ref(), |minimap_line| {
            let view_line = sampled_view_line(sampling, minimap_line);
            let index = editor.model_line(view_line - 1);
            editor.view_line_minimap_data(view_line - 1, document.tokens.minimap_runs(&self.theme, &token_colors, &document.lines, index), crate::editor::minimap::drawn_chars(info))
        }) else {
            return self.minimap.image.borrow().as_ref().expect("cached lines have a minimap image").clone();
        };
        let (width, height, mut data) = (rendered.image.width, rendered.image.height, rendered.image.data.clone());
        *lines = Some(rendered);
        // RenderImage holds BGRA.
        for pixel in data.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let mut current = self.minimap.image.borrow_mut();
        if let Some(previous) = current.as_ref().filter(|previous| previous.as_bytes(0) == Some(data.as_slice())) {
            return previous.clone();
        }
        let buffer = RgbaImage::from_raw(width as u32, height as u32, data).expect("the buffer holds width * height pixels");
        let next = Arc::new(RenderImage::new([Frame::new(buffer)]));
        if let Some(previous) = current.replace(next.clone()) {
            self.minimap.stale.borrow_mut().push(previous);
        }
        next
    }

    /// `renderDecorations`: the selections in `minimap.selectionHighlight`, then the word highlights in
    /// `minimap.selectionOccurrenceHighlight`, the collapsed folds' whole lines in `editor.foldBackground` and the find
    /// matches in `minimap.findMatchHighlight`.
    fn minimap_decorations(&self, editor: &OpenEditor, info: &MinimapLayoutInfo, layout: &MinimapLayout, sampling: Option<&MinimapSampling>, cx: &mut Context<Self>) -> Vec<crate::editor::minimap::Fill> {
        // convertModelPositionToViewPosition: a hidden position shows at the end of its fold line.
        let view = |line: usize, column: usize| {
            if editor.folding.is_hidden(line) {
                let view_line = editor.view_line(line);
                let fold_line = editor.segment(view_line).line;
                let (view_line, column) = editor.view_column(Position::new(fold_line, editor.document().lines[fold_line].chars().count()));
                return (view_line + 1, column);
            }
            let (view_line, column) = editor.view_column(Position::new(line, column));
            (view_line + 1, column)
        };
        let cursor_selections = if editor.cursor_changed { editor.selections.as_slice() } else { &[] };
        let mut selections: Vec<MinimapRange> = cursor_selections.iter().map(|selection| MinimapRange { start: view(selection.start().line, selection.start().column), end: view(selection.end().line, selection.end().column) }).collect();
        selections.sort_by_key(|range| range.start);
        let mut decorations = Vec::new();
        // `_getMinimapDecorationsInViewport`: a word highlighted all over a long file costs a view column per line.
        let in_viewport = |line: usize| {
            let view_line = editor.view_line(line) + 1;
            (layout.start_line_number..=layout.end_line_number).contains(&sampling.map_or(view_line, |sampling| sampling.minimap_line(view_line)))
        };
        if let Some(color) = self.theme.color("minimap.selectionOccurrenceHighlight") {
            for (line, columns) in editor.highlights.iter().filter(|(line, _)| in_viewport(*line)) {
                decorations.push((MinimapRange { start: view(*line, columns.start), end: view(*line, columns.end) }, color));
            }
        }
        if let Some(color) = self.theme.color("editor.foldBackground") {
            for (range, decoration) in editor.folding.regions.ranges().iter().zip(editor.folding.decorations()) {
                if decoration == FoldDecoration::Collapsed {
                    let line = range.start - 1;
                    decorations.push((MinimapRange { start: view(line, 0), end: view(line, editor.document().lines[line].chars().count()) }, color));
                }
            }
        }
        decorations.sort_by_key(|(range, _)| range.start);
        // Find matches after the z-index 0 decorations above, the current match last (findDecorations.ts zIndex 10, 13).
        if let Some(color) = self.theme.color("minimap.findMatchHighlight") {
            for mark in self.find_marks(editor, self.editors.viewport.height).into_iter().filter(|mark| mark.in_minimap) {
                decorations.push((MinimapRange { start: view(mark.range.start.line, mark.range.start.column), end: view(mark.range.end.line, mark.range.end.column) }, color));
            }
        }
        // markerDecorationsService.ts: inline minimap colors at z-index 10, 20 and 30.
        for (start, end, color) in self.marker_minimap_ranges(editor) {
            decorations.push((MinimapRange { start: view(start.line, start.column), end: view(end.line, end.column) }, color));
        }
        // `_getMinimapDecorationsInViewport` and `getSelections` with sampling: the ranges move to minimap lines.
        if let Some(sampling) = sampling {
            for range in &mut selections {
                (range.start.0, range.end.0) = sampling.decoration_lines(range.start.0, range.end.0);
            }
            for (range, _) in &mut decorations {
                (range.start.0, range.end.0) = (sampling.minimap_line(range.start.0), sampling.minimap_line(range.end.0));
            }
        }
        let tab_size = editor.document().indentation.tab_size;
        let mut fills = decoration_fills(info, layout, self.theme.color("minimap.selectionHighlight"), &selections, &decorations, tab_size, |minimap_line| editor.view_line_text_prefix(sampled_view_line(sampling, minimap_line) - 1, crate::editor::minimap::drawn_chars(info)));
        // minimap.ts `_renderDecorationsHighlights` for `MinimapPosition.Gutter` (the quick diff's and coverage's): 2px
        // at x 2, in start line order.
        let mut gutter_lines = self.quick_diff_minimap_lines(editor);
        gutter_lines.extend(self.coverage_minimap_lines(&editor.document().uri(), editor.document().lines.len(), cx));
        gutter_lines.sort_by_key(|(start, ..)| *start);
        for (start, end, color) in gutter_lines {
            let (mut first, mut last) = (view(start, 0).0, view(end, 0).0);
            if let Some(sampling) = sampling {
                (first, last) = sampling.decoration_lines(first, last);
            }
            let Some((first, last)) = layout.intersect_with_viewport(first, last) else { continue };
            for line in first..=last {
                fills.push(crate::editor::minimap::Fill { x: 2., y: layout.y_for_line_number(line, info.line_height), width: 2., height: info.line_height, color });
            }
        }
        fills
    }

    /// sectionHeaders.ts `getSectionHeaderDecorationsInViewport`: the headers from a font size above the first line to
    /// the last.
    fn minimap_section_labels(&self, editor: &OpenEditor, info: &MinimapLayoutInfo, pixel_ratio: f64, layout: &MinimapLayout, options: &SectionHeaderOptions, sampling: Option<&MinimapSampling>) -> Vec<SectionLabel> {
        let headers = self.found_section_headers(editor, options);
        let header_lines = options.font_size * pixel_ratio / info.line_height;
        let first_line = (layout.start_line_number as f64 - header_lines).max(1.).floor() as usize;
        let mut labels: Vec<SectionLabel> = headers
            .iter()
            .map(|header| {
                let view_line = editor.view_line(header.start.line) + 1;
                let view_line = sampling.map_or(view_line, |sampling| sampling.minimap_line(view_line));
                SectionLabel { view_line, text: header.text.clone(), has_separator_line: header.has_separator_line }
            })
            .filter(|label| (first_line..=layout.end_line_number).contains(&label.view_line))
            .collect();
        labels.sort_by_key(|label| label.view_line);
        labels
    }

    /// sectionHeaders.ts `SectionHeaderDetector`: the decorations of the editor's section headers. Found again 250 ms
    /// after the editor's last edit (`computeSectionHeaders`, model_events.rs `FindSoon`), the ones found before moving
    /// with the edits meanwhile; found at once for a model version the editor did not edit or other options. On the UI
    /// thread rather than in the worker: port/notes.md "Scheduling differences". New tokens find them again at most
    /// once a second (`onDidChangeModelTokens`), and once all are in.
    pub(super) fn found_section_headers(&self, editor: &OpenEditor, options: &SectionHeaderOptions) -> Rc<Vec<SectionHeader>> {
        let key = (editor.model_id, options.show_region, options.mark_regex.clone());
        let version = editor.text_model().version_id;
        let waiting = self.find_soon.model_id == Some(editor.model_id);
        let first_untrusted = {
            let document = editor.document();
            document.tokens.first_untrusted_line(&document.lines)
        };
        let mut cached = self.minimap.section_headers.borrow_mut();
        'headers: {
            if let Some(found) = cached.as_mut().filter(|found| found.key == key) {
                let tokens_seen = found.tokens_at == first_untrusted || (first_untrusted.is_some() && found.at.elapsed() < TOKENS_CHANGED_DELAY);
                if found.shown == version && (waiting || (found.found == version && tokens_seen)) {
                    break 'headers found.headers.clone();
                }
                if waiting && let Some(moved) = moved_section_headers(&found.headers, &editor.text_model(), found.shown) {
                    found.shown = version;
                    found.headers = Rc::new(moved);
                    break 'headers found.headers.clone();
                }
            }
            let headers = Rc::new(section_headers(editor, options));
            *cached = Some(FoundSectionHeaders { key, found: version, shown: version, tokens_at: first_untrusted, at: Instant::now(), headers: headers.clone() });
            headers
        }
    }

    /// `MinimapOptions._getMinimapBackground`: `minimap.background`, else the token color map's default background.
    fn minimap_background(&self) -> Rgba {
        self.theme.color("minimap.background").unwrap_or_else(|| Rgba::try_from(self.theme.tokens.color_map()[2].as_str()).expect("the token color map holds hex colors"))
    }

    /// The shadow left of the 6px strip: the strip's blurred box, outside the box itself.
    fn minimap_shadow(&self) -> gpui::Canvas<()> {
        canvas(
            |_, _, _| {},
            |bounds, _, window, _| {
                let scale = window.scale_factor();
                let columns = (f32::from(bounds.size.width) * scale) as usize;
                let erfc = |x: f32| super::editor_view::erfc(x / (SHADOW_SIGMA * std::f32::consts::SQRT_2));
                for column in 0..columns {
                    // Distance from the strip's left edge, leftwards.
                    let distance = f32::from(bounds.size.width) - (column as f32 + 0.5) / scale;
                    let alpha = SHADOW_ALPHA * 0.5 * (erfc(distance) - erfc(distance + SHADOW_STRIP_WIDTH));
                    let origin = bounds.origin + point(px(column as f32 / scale), px(0.));
                    window.paint_quad(fill(Bounds::new(origin, size(px(1. / scale), bounds.size.height)), Rgba { r: 0., g: 0., b: 0., a: alpha }));
                }
            },
        )
    }

    /// A press off the slider: `revealLineNumber` of the line under the pointer.
    fn press_minimap(&mut self, pointer: f32, info: MinimapLayoutInfo, pixel_ratio: f64, layout: MinimapLayout, sampling: Option<&MinimapSampling>, cx: &mut Context<Self>) {
        let offset = (pointer - self.minimap.top.get()) as f64;
        let line_index = (offset * pixel_ratio / info.line_height).floor() as usize;
        let viewport = self.editors.viewport;
        let editor = self.editors.active_mut().expect("the minimap shows only with an editor open");
        let line_count = sampling.map_or(editor.view_line_count(), |sampling| sampling.lines.len());
        let line = (line_index + layout.start_line_number).saturating_sub(layout.top_padding_line_count).min(line_count).max(1);
        editor.reveal_view_line_centered(sampled_view_line(sampling, line) - 1, viewport);
        self.editor_scrolled(cx);
    }

    /// The pointer entered or left the minimap: the slider, and with `autohide: mouseover` the minimap, fade.
    fn minimap_mouse_over_changed(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        self.minimap.update_slider(now);
        if self.editors.active().is_some_and(|editor| self.minimap_settings(editor).autohide == Autohide::Mouseover) {
            self.minimap.autohide.set(self.minimap.mouse_over, now, AUTOHIDE_TRANSITION);
        }
        cx.notify();
    }

    fn start_minimap_drag(&mut self, pointer: f32, layout: MinimapLayout, cx: &mut Context<Self>) {
        let editor = self.editors.active().expect("the minimap shows only with an editor open");
        self.minimap.drag = Some(MinimapDrag { pointer, layout, scroll_top: editor.scroll.top });
        self.minimap.update_slider(cx.background_executor().now());
        cx.notify();
    }

    /// `handlePointerMove`: the slider follows the pointer; back where it was pressed, the editor's scroll is back too.
    fn drag_minimap_slider(&mut self, drag: MinimapDrag, pointer: f32, cx: &mut Context<Self>) {
        let delta = pointer - drag.pointer;
        let viewport = self.editors.viewport;
        let editor = self.editors.active_mut().expect("the minimap shows only with an editor open");
        let top = if delta == 0. { drag.scroll_top } else { drag.layout.desired_scroll_top_from_delta(delta as f64) as f32 };
        if editor.set_scroll(top, editor.scroll.left, viewport) {
            self.editor_scrolled(cx);
        }
    }

    /// `onScrollChanged` with `showSlider: mouseover`: a new scroll top shows the slider for 500ms.
    pub(super) fn minimap_scrolled(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active() else { return };
        if editor.scroll.top == self.minimap.scroll_top {
            return;
        }
        self.minimap.scroll_top = editor.scroll.top;
        if self.minimap_settings(editor).autohide == Autohide::Scroll {
            self.minimap.autohide.set(true, cx.background_executor().now(), AUTOHIDE_TRANSITION);
            self.minimap.active = Some(cx.spawn(async move |workbench, cx| {
                // `_hideSoon`: 500ms, again while the pointer is over the minimap.
                loop {
                    cx.background_executor().timer(MINIMAP_HIDE_DELAY).await;
                    let hidden = workbench.update(cx, |workbench, cx| {
                        if workbench.minimap.mouse_over {
                            return false;
                        }
                        workbench.minimap.active = None;
                        workbench.minimap.autohide.set(false, cx.background_executor().now(), AUTOHIDE_TRANSITION);
                        cx.notify();
                        true
                    });
                    if !matches!(hidden, Ok(false)) {
                        return;
                    }
                }
            }));
        }
        self.minimap.scrolling = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(SLIDER_SCROLLING_TIMEOUT).await;
            workbench
                .update(cx, |workbench, cx| {
                    workbench.minimap.scrolling = None;
                    workbench.minimap.update_slider(cx.background_executor().now());
                    cx.notify();
                })
                .ok();
        }));
        self.minimap.update_slider(cx.background_executor().now());
    }
}

/// Section headers of a code editor under some options (`show_region`, `mark_regex`): found at model version
/// `found`, moved with the edits up to version `shown`; the first line then waiting for tokens, and when they were found.
struct FoundSectionHeaders {
    key: (u32, bool, Option<String>),
    found: u32,
    shown: u32,
    tokens_at: Option<usize>,
    at: Instant,
    headers: Rc<Vec<SectionHeader>>,
}

/// The `editor.minimap` section header options as editorOptions.ts `EditorMinimap.validate` reads them.
pub(super) struct SectionHeaderOptions {
    show_region: bool,
    /// `markSectionHeaderRegex` when `showMarkSectionHeaders` is on; one that does not compile falls back to the default.
    mark_regex: Option<String>,
    font_size: f64,
    letter_spacing: f64,
}

impl Workbench {
    /// `EditorMinimap.validate` of the code editor's `editor.minimap` (minimap.ts `options.get(EditorOption.minimap)`).
    pub(super) fn minimap_settings(&self, editor: &OpenEditor) -> MinimapSettings {
        let layout = MinimapOptions {
            size: match self.editor_option(editor, &MINIMAP_SIZE) {
                "fill" => MinimapSize::Fill,
                "fit" => MinimapSize::Fit,
                _ => MinimapSize::Proportional,
            },
            side: if self.editor_option(editor, &MINIMAP_SIDE) == "left" { MinimapSide::Left } else { MinimapSide::Right },
            render_characters: self.editor_option(editor, &MINIMAP_RENDER_CHARACTERS),
            max_column: self.editor_option(editor, &MINIMAP_MAX_COLUMN) as f64,
            scale: self.editor_option(editor, &MINIMAP_SCALE) as f64,
        };
        MinimapSettings {
            enabled: self.editor_option(editor, &MINIMAP_ENABLED),
            layout,
            slider_always: self.editor_option(editor, &MINIMAP_SHOW_SLIDER) == "always",
            autohide: match self.editor_option(editor, &MINIMAP_AUTOHIDE) {
                "mouseover" => Autohide::Mouseover,
                "scroll" => Autohide::Scroll,
                _ => Autohide::None,
            },
        }
    }

    /// sectionHeaders.ts `createOptions(editor.getOption(EditorOption.minimap))`.
    pub(super) fn section_header_options(&self, editor: &OpenEditor) -> SectionHeaderOptions {
        SectionHeaderOptions {
            show_region: self.editor_option(editor, &MINIMAP_SHOW_REGION_SECTION_HEADERS),
            mark_regex: self.editor_option(editor, &MINIMAP_SHOW_MARK_SECTION_HEADERS).then(|| self.editor_option(editor, &MINIMAP_MARK_SECTION_HEADER_REGEX)),
            font_size: self.editor_option(editor, &MINIMAP_SECTION_HEADER_FONT_SIZE),
            letter_spacing: self.editor_option(editor, &MINIMAP_SECTION_HEADER_LETTER_SPACING),
        }
    }
}

/// `findSectionHeaders` then `updateDecorations`: a mark header stays only when it starts in a comment token.
fn section_headers(editor: &OpenEditor, options: &SectionHeaderOptions) -> Vec<SectionHeader> {
    let document = &editor.document();
    let options = FindOptions {
        region_start: document.folding_markers.as_deref().filter(|_| options.show_region),
        mark_regex: options.mark_regex.as_deref(),
        block_comment: document.block_comment.as_ref().map(|(start, end)| (start.as_str(), end.as_str())),
    };
    let mut headers = find_section_headers(&document.lines, &options);
    headers.retain(|header| {
        let text = &document.lines[header.start.line];
        let offset = text.char_indices().nth(header.start.column).map_or(text.len(), |(offset, _)| offset);
        !header.should_be_in_comments || document.tokens.stored_token_type_at(&document.lines, header.start.line, offset) == textmate::StandardTokenType::Comment
    });
    headers
}

/// `_renderSectionHeaders`: each label on a 70% minimap background, in the `500` system font at `sectionHeaderFontSize`
/// with `sectionHeaderLetterSpacing` canvas pixels between letters; labels of nearby lines stack below one another.
/// Canvas pixels are `pixel_ratio` per point.
fn paint_section_labels(labels: &[SectionLabel], options: &SectionHeaderOptions, info: &MinimapLayoutInfo, pixel_ratio: f64, layout: &MinimapLayout, background: Rgba, foreground: Rgba, origin: Point<Pixels>, window: &mut Window) {
    let font_size = options.font_size * pixel_ratio;
    let background_height = font_size * 1.5;
    let label_width = info.canvas_inner_width;
    let point_at = |x: f64, y: f64| origin + point(px((x / pixel_ratio) as f32), px((y / pixel_ratio) as f32));
    let text_system = window.text_system().clone();
    let label_font = Font { weight: FontWeight::MEDIUM, ..font(".SystemUIFont") };
    let font_id = text_system.resolve_font(&label_font);
    let run = |len: usize| TextRun { len, font: label_font.clone(), color: foreground.into(), background_color: None, underline: None, strikethrough: None };
    let shape = |text: &str| text_system.shape_line(SharedString::from(text.to_string()), px(font_size as f32), &[run(text.len())], None);
    // Glyph advances, not CoreText line positions: Chrome's canvas skips the font's `trak` tracking.
    let advance = |text: &str| text.chars().map(|ch| f64::from(f32::from(text_system.advance(font_id, px(font_size as f32), ch).map_or_else(|_| shape(&ch.to_string()).width, |size| size.width))) + options.letter_spacing).sum::<f64>();
    let measure = |text: &str| advance(text);
    let mut next_label_y = f64::NEG_INFINITY;
    for label in labels {
        let text = fit_section_header(&label.text, label_width - MINIMAP_GUTTER_WIDTH, measure);
        let line_y = layout.y_for_line_number(label.view_line, info.line_height);
        let background_y = if text.is_empty() { line_y } else { line_y.max(next_label_y) };
        if !text.is_empty() {
            next_label_y = background_y + background_height;
            window.paint_quad(fill(Bounds::from_corners(point_at(0., background_y), point_at(label_width, background_y + background_height)), background));
            let shaped = shape(&text);
            let baseline = point_at(MINIMAP_GUTTER_WIDTH, background_y + font_size);
            for shaped_run in &shaped.runs {
                for glyph in &shaped_run.glyphs {
                    let x = advance(&text[..glyph.index]);
                    let glyph_origin = baseline + point(px((x / pixel_ratio) as f32), glyph.position.y / pixel_ratio as f32);
                    window.paint_glyph(glyph_origin, shaped_run.font_id, glyph.id, px(options.font_size as f32), foreground.into()).expect("the system font paints its glyphs");
                }
            }
        }
        // A 0.4 canvas pixel line through `backgroundFillY + 2`.
        if label.has_separator_line {
            let y = background_y + 2. - 0.2;
            window.paint_quad(fill(Bounds::from_corners(point_at(0., y), point_at(label_width, y + 0.4)), foreground));
        }
    }
}

fn byte(channel: f32) -> u8 {
    (channel * 255.).round() as u8
}

fn bytes(color: Rgba) -> [u8; 4] {
    [color.r, color.g, color.b, color.a].map(byte)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::test_editor;

    #[test]
    fn sampling_follows_the_lines_each_edit_inserts_and_deletes() {
        let mut editor = test_editor("0\n1\n2\n3\n4\n5\n6\n7\n8\n9", "\n");
        let (version, before) = (editor.text_model().version_id, ViewLineCounts::of(&editor));
        let sampled = MinimapSampling::compute(10, 4, None);
        editor.move_to(Position::new(1, 0), false);
        editor.type_text("\n");
        editor.move_to(Position::new(5, 0), false);
        editor.move_to(Position::new(7, 0), true);
        editor.type_text("x");
        let mut followed = sampled.clone();
        follow_edits(&mut followed, &editor.text_model(), version, &before, &ViewLineCounts::of(&editor));
        // textModel.ts `_doApplyEdits`: the newline inserts line 3, the two-line replace deletes lines 7 to 8.
        let mut expected = sampled.clone();
        expected.on_lines_inserted(3, 3);
        expected.on_lines_deleted(7, 8);
        assert_ne!(followed.lines, sampled.lines);
        assert_eq!(followed.lines, expected.lines);
    }

    #[test]
    fn sampling_follows_the_view_lines_of_wrapped_and_folded_lines() {
        use crate::editor::folding::{FoldRange, FoldingRegions};
        use crate::editor::word_wrap::{BREAK_AFTER, BREAK_BEFORE, WrapOptions, WrappingIndent};
        let mut editor = test_editor("a\nb\nc\nd\ne\nf\ng\nh\ni\nj", "\n");
        let options = WrapOptions { column: 10, viewport_wrapping: false, tab_size: 4, indent: WrappingIndent::None, keep_all: false, wrap_on_escaped_line_feeds: false, columns_for_full_width_char: 2., two_cell_full_width: false, break_before: BREAK_BEFORE.into(), break_after: BREAK_AFTER.into() };
        let lines = editor.document().lines.clone();
        editor.word_wrap.configure(Some(options), &lines, &[]);
        editor.folding.update_post(FoldingRegions::new(vec![FoldRange { collapsed: true, ..FoldRange::new(6, 8) }]));
        assert_eq!(editor.view_line_count(), 8);
        let (version, before) = (editor.text_model().version_id, ViewLineCounts::of(&editor));
        let sampled = MinimapSampling::compute(8, 8, None);
        editor.move_to(Position::new(2, 1), false);
        editor.type_text(" xxxx yyyy zzzz");
        assert_eq!(editor.view_line_count(), 9);
        let mut single = sampled.clone();
        follow_edits(&mut single, &editor.text_model(), version, &before, &ViewLineCounts::of(&editor));
        let mut expected = sampled.clone();
        expected.on_lines_inserted(4, 4);
        assert_eq!(single.lines, expected.lines);

        editor.move_to(Position::new(3, 0), false);
        editor.move_to(Position::new(4, 0), true);
        editor.type_text("x");
        editor.move_to(Position::new(7, 1), false);
        editor.type_text("\n");
        let mut followed = sampled.clone();
        follow_edits(&mut followed, &editor.text_model(), version, &before, &ViewLineCounts::of(&editor));
        // viewModelLines.ts: line 3 wraps into view lines 3 and 4, line 5 (view line 6, past the wrapped line) is
        // deleted, and the line inserted after "i" is view line 8, past the two folded lines.
        let mut expected = sampled.clone();
        expected.on_lines_inserted(4, 4);
        expected.on_lines_deleted(6, 6);
        expected.on_lines_inserted(8, 8);
        assert_eq!(followed.lines, expected.lines);
    }
}
