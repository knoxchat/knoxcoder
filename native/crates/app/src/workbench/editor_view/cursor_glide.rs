//! viewCursors.ts `editor.cursorSmoothCaretAnimation`: a moved cursor goes from where it was drawn to its new place
//! over viewCursors.css's `transition: all 80ms` (`ease`). While it moves it is drawn over the lines, so it can cross
//! them; the rows only report where each cursor lands.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{App, BorderStyle, Bounds, ContentMask, Context, Font, Pixels, Point, Rgba, SharedString, TextAlign, TextRun, Window, canvas, div, fill, outline, prelude::*, px};

use super::super::Workbench;
use crate::editor::{OpenEditor, Position};
use crate::workbench::editor_options::CURSOR_SMOOTH_CARET_ANIMATION;

/// viewCursors.css `.cursor-smooth-caret-animation > .cursor { transition: all 80ms }`.
pub(in crate::workbench) const DURATION: Duration = Duration::from_millis(80);

/// A cursor's box and color: in window coordinates as a row lays it out, in content coordinates (the scroll left out)
/// once the overlay has read it. A block cursor also has the char under it and that char's color; a `block-outline`
/// one is only a 1px border.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::workbench) struct CursorBox {
    pub bounds: Bounds<Pixels>,
    pub color: Rgba,
    pub text: Option<(SharedString, Rgba)>,
    pub outline: bool,
}

/// The editor's font, for the char a gliding block cursor carries, and where its text starts in the overlay.
#[derive(Clone)]
pub(in crate::workbench) struct GlideText {
    pub font: Font,
    pub font_size: f32,
    pub line_height: f32,
    pub content_left: f32,
}

/// The cursors of one frame of the focused code editor: whether they glide, the boxes the rows lay out and the
/// opacity of the blink.
pub(in crate::workbench) struct GlideFrame {
    pub gliding: bool,
    pub opacity: f32,
    pub laid_out: RefCell<Vec<Option<CursorBox>>>,
    pub text: GlideText,
}

#[derive(Default)]
pub(in crate::workbench) struct CursorGlide {
    /// The editor and the cursor heads drawn last: a change of the heads is `onCursorPositionChanged`.
    key: Option<(u32, Vec<Position>)>,
    /// Whether the last cursor change was `CursorChangeReason.Explicit`: a cursor command or the mouse, not typing, a
    /// paste, an undo or an API call. Taken by the next change of the heads.
    pub explicit: bool,
    /// Each cursor's box in content coordinates where the last frame drew it.
    placed: Vec<Option<CursorBox>>,
    /// The running transition: where each cursor started, and when.
    from: Vec<Option<CursorBox>>,
    started: Option<Instant>,
    /// The frame the overlay draws, set by the rows.
    frame: Option<Rc<GlideFrame>>,
    /// The model whose lines the text area is building, which draws the overlay: other rows (a notebook's other cells)
    /// draw their cursors as they are.
    pub in_text_area: Option<u32>,
}

impl CursorGlide {
    /// viewCursors.ts `_onCursorPositionChanged` with the heads of a frame: a move starts the transition from where each
    /// cursor shows now, unless the animation pauses (`transitionProperty = 'none'`): a cursor added or removed, or
    /// "explicit" and a move that was not.
    fn heads_changed(&mut self, key: (u32, Vec<Position>), mode: &str, now: Instant) {
        let explicit = std::mem::take(&mut self.explicit);
        let previous = self.key.replace(key);
        let Some((model, heads)) = previous else {
            self.started = None;
            return;
        };
        let (new_model, new_heads) = self.key.as_ref().expect("just set");
        let pause = model != *new_model || heads.len() != new_heads.len() || (mode == "explicit" && !explicit);
        if pause {
            self.started = None;
            return;
        }
        self.from = (0..new_heads.len()).map(|index| self.shown(index, now)).collect();
        self.started = Some(now);
    }

    /// Cursor `index` where it shows at `now`: on its way while the transition runs, else where it was drawn.
    fn shown(&self, index: usize, now: Instant) -> Option<CursorBox> {
        let placed = self.placed.get(index).cloned().flatten()?;
        match (self.progress(now), self.from.get(index).cloned().flatten()) {
            (Some(progress), Some(from)) => Some(interpolate(from, placed, progress)),
            _ => Some(placed),
        }
    }

    /// The eased progress of the running transition, `None` once it ended.
    fn progress(&self, now: Instant) -> Option<f32> {
        let elapsed = now.saturating_duration_since(self.started?);
        (elapsed < DURATION).then(|| super::ease(elapsed.as_secs_f32() / DURATION.as_secs_f32()))
    }

    #[cfg(test)]
    pub(in crate::workbench) fn gliding(&self, now: Instant) -> bool {
        self.progress(now).is_some()
    }

    /// The char cursor `index` carries where it shows at `now`.
    #[cfg(test)]
    pub(in crate::workbench) fn shown_text(&self, index: usize, now: Instant) -> Option<SharedString> {
        Some(self.shown(index, now)?.text?.0)
    }

    /// Where cursor `index` was drawn last, in content coordinates.
    #[cfg(test)]
    pub(in crate::workbench) fn placed_origin(&self, index: usize) -> Option<Point<Pixels>> {
        Some(self.placed_box(index)?.bounds.origin)
    }

    /// The box cursor `index` was drawn in last, in content coordinates.
    #[cfg(test)]
    pub(in crate::workbench) fn placed_box(&self, index: usize) -> Option<CursorBox> {
        self.placed.get(index).cloned().flatten()
    }
}

/// CSS `transition: all`: the box's left, top, width and height, and its color, eased from `from` to `to`; the char is
/// the new place's at once, as the cursor's text content changes without a transition.
fn interpolate(from: CursorBox, to: CursorBox, progress: f32) -> CursorBox {
    let mix = |a: Pixels, b: Pixels| a + (b - a) * progress;
    let channel = |a: f32, b: f32| a + (b - a) * progress;
    CursorBox {
        bounds: Bounds { origin: Point { x: mix(from.bounds.origin.x, to.bounds.origin.x), y: mix(from.bounds.origin.y, to.bounds.origin.y) }, size: gpui::size(mix(from.bounds.size.width, to.bounds.size.width), mix(from.bounds.size.height, to.bounds.size.height)) },
        color: Rgba { r: channel(from.color.r, to.color.r), g: channel(from.color.g, to.color.g), b: channel(from.color.b, to.color.b), a: channel(from.color.a, to.color.a) },
        text: to.text,
        outline: to.outline,
    }
}

impl Workbench {
    /// The glide of the focused `editor`'s cursors in this frame, `None` while `editor.cursorSmoothCaretAnimation` is
    /// off, while motion is reduced (accessibility.md) and outside the text area: the rows then draw the cursors as
    /// they are.
    pub(in crate::workbench) fn cursor_glide_frame(&self, editor: &OpenEditor, opacity: f32, text: GlideText, window: &mut Window, cx: &mut Context<Self>) -> Option<Rc<GlideFrame>> {
        let mode = self.editor_option(editor, &CURSOR_SMOOTH_CARET_ANIMATION);
        let mut glide = self.cursor_glide.borrow_mut();
        if glide.in_text_area != Some(editor.model_id) {
            return None;
        }
        if mode == "off" || self.is_motion_reduced() {
            *glide = CursorGlide { in_text_area: glide.in_text_area, ..CursorGlide::default() };
            return None;
        }
        let now = cx.background_executor().now();
        let key = (editor.model_id, editor.selections.iter().map(|selection| selection.head).collect::<Vec<_>>());
        if glide.key.as_ref() != Some(&key) {
            glide.heads_changed(key, mode, now);
        }
        let gliding = glide.progress(now).is_some();
        if gliding {
            window.request_animation_frame();
        }
        let frame = Rc::new(GlideFrame { gliding, opacity, laid_out: RefCell::new(vec![None; editor.selections.len()]), text });
        glide.frame = Some(frame.clone());
        Some(frame)
    }

    /// Over the lines of the focused code editor: reads where the rows laid out each cursor, in content coordinates for
    /// the next move, and draws the cursors on their way while they glide.
    pub(in crate::workbench) fn cursor_glide_overlay(&self, editor: &OpenEditor) -> Option<impl IntoElement> {
        let frame = self.cursor_glide.borrow_mut().frame.take()?;
        let glide = self.cursor_glide.clone();
        let scroll = Point { x: px(editor.scroll.left), y: px(editor.scroll.top) };
        Some(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, cx: &mut App| {
                    let mut glide = glide.borrow_mut();
                    let to_content = |cursor: CursorBox| CursorBox { bounds: Bounds { origin: cursor.bounds.origin - bounds.origin + scroll, size: cursor.bounds.size }, ..cursor };
                    glide.placed = frame.laid_out.borrow().iter().map(|cursor| cursor.clone().map(to_content)).collect();
                    if !frame.gliding {
                        return;
                    }
                    let now = cx.background_executor().now();
                    // A cursor in a row is clipped to the text, right of the gutter; on its way too.
                    let text_area = Bounds::from_corners(gpui::point(bounds.left() + px(frame.text.content_left), bounds.top()), bounds.bottom_right());
                    window.with_content_mask(Some(ContentMask { bounds: text_area }), |window| {
                        for index in 0..glide.placed.len() {
                            let Some(cursor) = glide.shown(index, now) else { continue };
                            let origin = cursor.bounds.origin - scroll + bounds.origin;
                            let (bounds, color) = (Bounds { origin, size: cursor.bounds.size }, Rgba { a: cursor.color.a * frame.opacity, ..cursor.color });
                            window.paint_quad(if cursor.outline { outline(bounds, color, BorderStyle::default()) } else { fill(bounds, color) });
                            // viewCursor.ts: a block cursor shows the char under it in its contrasting color.
                            if let Some((text, color)) = cursor.text {
                                let run = TextRun { len: text.len(), font: frame.text.font.clone(), color: Rgba { a: color.a * frame.opacity, ..color }.into(), background_color: None, underline: None, strikethrough: None };
                                let line = window.text_system().shape_line(text, px(frame.text.font_size), &[run], None);
                                _ = line.paint(origin, px(frame.text.line_height), TextAlign::Left, None, window, cx);
                            }
                        }
                    });
                },
            )
            .absolute()
            .inset_0(),
        )
    }
}

/// Where a row lays out cursor `index`: its box, and a block cursor's char, drawn by the row unless the cursor glides.
pub(in crate::workbench) fn cursor_place(frame: &Rc<GlideFrame>, index: usize, color: Rgba, text: Option<(SharedString, Rgba)>, outline: bool, left: f32, top: f32, width: f32, height: f32) -> impl IntoElement {
    let frame = frame.clone();
    div().absolute().left(px(left)).top(px(top)).w(px(width)).h(px(height)).child(
        canvas(
            move |bounds, _, _| {
                if let Some(slot) = frame.laid_out.borrow_mut().get_mut(index) {
                    *slot = Some(CursorBox { bounds, color, text, outline });
                }
            },
            |_, _, _, _| {},
        )
        .size_full(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(x: f32, y: f32) -> CursorBox {
        CursorBox { bounds: Bounds { origin: Point { x: px(x), y: px(y) }, size: gpui::size(px(2.), px(18.)) }, color: Rgba { r: 1., g: 1., b: 1., a: 1. }, text: None, outline: false }
    }

    fn glide_at(placed: Vec<Option<CursorBox>>, model: u32, heads: Vec<Position>) -> CursorGlide {
        CursorGlide { key: Some((model, heads)), placed, ..CursorGlide::default() }
    }

    /// viewCursors.css `transition: all 80ms` with the default `ease`: the cursor leaves its last box and reaches the
    /// new one after 80ms.
    #[test]
    fn a_moved_cursor_eases_from_its_last_box_over_80ms() {
        let start = Instant::now();
        let mut glide = glide_at(vec![Some(cursor(10., 0.))], 1, vec![Position::new(0, 1)]);
        glide.explicit = true;
        glide.heads_changed((1, vec![Position::new(3, 9)]), "explicit", start);
        glide.placed = vec![Some(cursor(90., 54.))];
        assert_eq!(glide.shown(0, start), Some(cursor(10., 0.)), "it starts where it was");
        let half = glide.shown(0, start + DURATION / 2).unwrap().bounds.origin;
        assert!(px(10.) < half.x && half.x < px(90.) && px(0.) < half.y && half.y < px(54.), "{half:?}");
        assert!(glide.gliding(start + DURATION - Duration::from_millis(1)));
        assert!(!glide.gliding(start + DURATION));
        assert_eq!(glide.shown(0, start + DURATION), Some(cursor(90., 54.)), "then it is where it was drawn");
    }

    /// viewCursors.ts `_onCursorPositionChanged`: "explicit" pauses the animation for a move that was not explicit,
    /// any mode for a cursor added or removed and for another editor.
    #[test]
    fn the_animation_pauses_as_upstream() {
        let start = Instant::now();
        let heads = vec![Position::new(0, 1)];
        let mut glide = glide_at(vec![Some(cursor(10., 0.))], 1, heads.clone());
        glide.heads_changed((1, vec![Position::new(0, 2)]), "explicit", start);
        assert!(!glide.gliding(start), "typing moves without a transition in explicit");
        glide.heads_changed((1, vec![Position::new(0, 3)]), "on", start);
        assert!(glide.gliding(start), "on: every move");
        glide.explicit = true;
        glide.heads_changed((1, vec![Position::new(0, 3), Position::new(1, 3)]), "on", start);
        assert!(!glide.gliding(start), "a cursor added");
        glide.explicit = true;
        glide.heads_changed((2, vec![Position::new(0, 3), Position::new(1, 3)]), "on", start);
        assert!(!glide.gliding(start), "another editor");
    }

    /// A move during a transition starts the next one where the cursor shows, as a CSS transition restarts from the
    /// current value.
    #[test]
    fn a_move_during_a_transition_starts_where_the_cursor_shows() {
        let start = Instant::now();
        let mut glide = glide_at(vec![Some(cursor(0., 0.))], 1, vec![Position::new(0, 0)]);
        glide.heads_changed((1, vec![Position::new(0, 5)]), "on", start);
        glide.placed = vec![Some(cursor(50., 0.))];
        let midway = glide.shown(0, start + DURATION / 2).unwrap();
        glide.heads_changed((1, vec![Position::new(0, 9)]), "on", start + DURATION / 2);
        assert_eq!(glide.shown(0, start + DURATION / 2), Some(midway));
    }
}
