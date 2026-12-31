//! The sashes that resize a side by side diff editor's sides (diffEditorSash.ts).

use std::cell::Cell;
use std::rc::Rc;

use gpui::{AnyElement, App, Context, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Stateful, Task, canvas, div, prelude::*, px};

use super::Workbench;
use crate::diff_editor::sash_left;

/// A sash of the diff editor in a group.
#[derive(Clone, Copy, PartialEq)]
struct SashId {
    group: u32,
    edge: SashEdge,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum SashEdge {
    /// diffEditorWidget.ts: the modified editor's left edge.
    Split,
    /// gutterFeature.ts: the gutter's left edge.
    Gutter,
}

/// The split of a diff editor as laid out: the modified editor's `left` in `width`, the width left of the overview
/// ruler, and the ratio a sash sets (`SashLayout.sashRatio`).
#[derive(Clone)]
pub(super) struct DiffSplit {
    pub left: f32,
    pub width: f32,
    pub ratio: Rc<Cell<Option<f32>>>,
}

/// The sash that shows its hover border, the pending hover and the drag.
#[derive(Default)]
pub(in crate::workbench) struct DiffSash {
    hovered: Option<SashId>,
    hover: Option<Task<()>>,
    drag: Option<SashDrag>,
}

/// A pressed sash: the pointer's x less the split's left at the press, and the split it resizes.
struct SashDrag {
    sash: SashId,
    offset: f32,
    ratio: Rc<Cell<Option<f32>>>,
}

impl Workbench {
    /// diffEditorSash.ts `DiffEditorSash` at `left` in the active group's diff editor: a drag moves the split, a double
    /// click gives back the default (`resetSash`).
    pub(super) fn diff_sash(&self, edge: SashEdge, left: f32, split: DiffSplit, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let size = self.sash_size();
        let hover = self.sash_hover_size();
        let sash = SashId { group: self.editors.id, edge };
        let name = match edge {
            SashEdge::Split => "diff-split-sash",
            SashEdge::Gutter => "diff-gutter-sash",
        };
        let id = gpui::SharedString::from(format!("{name}-{}", sash.group));
        let active = self.diff_sash.hovered == Some(sash) || self.diff_sash.drag.as_ref().is_some_and(|drag| drag.sash == sash);
        div()
            .id(id.clone())
            .debug_selector({
                let id = id.clone();
                move || id.to_string()
            })
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(left - size / 2.))
            .w(px(size))
            .cursor(gpui::CursorStyle::ResizeColumn)
            .children(self.sash_highlight(id, active, div().absolute().top_0().bottom_0().left(px((size - hover) / 2.)).w(px(hover)).rounded(px(hover / 2.))))
            .on_hover(cx.listener(move |workbench, over: &bool, window, cx| {
                workbench.diff_sash.hovered = workbench.diff_sash.hovered.filter(|hovered| *hovered != sash);
                workbench.diff_sash.hover = None;
                if *over {
                    let delay = workbench.sash_hover_delay();
                    workbench.diff_sash.hover = Some(cx.spawn_in(window, async move |workbench, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = workbench.update(cx, |workbench, cx| {
                            workbench.diff_sash.hovered = Some(sash);
                            cx.notify();
                        });
                    }));
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |workbench, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        workbench.diff_sash.drag = None;
                        split.ratio.set(None);
                    } else {
                        workbench.diff_sash.drag = Some(SashDrag { sash, offset: f32::from(event.position.x) - split.left, ratio: split.ratio.clone() });
                    }
                    cx.notify();
                }),
            )
    }

    /// Follows the pointer anywhere in the window while a sash of the active group's diff editor drags, in the `width`
    /// the diff is drawn with (diffEditorSash.ts `SashLayout.sashLeft` reads `dimensions.width` on each set).
    pub(super) fn diff_sash_drag(&self, width: f32, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.diff_sash.drag.as_ref().filter(|drag| drag.sash.group == self.editors.id)?;
        let workbench = cx.entity();
        let follow = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                // The diff's view alone draws the split.
                let view = window.current_view();
                let moved = workbench.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if !phase.capture() {
                        return;
                    }
                    moved.update(cx, |workbench, cx| {
                        let Some(drag) = &workbench.diff_sash.drag else { return };
                        if event.pressed_button != Some(MouseButton::Left) {
                            // A release while the diff did not show must not turn a later move into a drag.
                            workbench.diff_sash.drag = None;
                            App::notify(cx, view);
                            return;
                        }
                        // `SashLayout.sashLeft`'s setter: the ratio is the dragged left over the width, clamped when read.
                        let ratio = Some((f32::from(event.position.x) - drag.offset) / width);
                        if sash_left(drag.ratio.replace(ratio), width) != sash_left(ratio, width) {
                            App::notify(cx, view);
                        }
                    });
                });
                // The code areas keep the moves over them that have no button, so a new press ends such a drag too. The
                // sash's own press starts its drag after this, in the bubble phase.
                let pressed = workbench.clone();
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                    if phase.capture() {
                        pressed.update(cx, |workbench, cx| {
                            workbench.diff_sash.drag = None;
                            App::notify(cx, view);
                        });
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if !phase.capture() {
                        return;
                    }
                    workbench.update(cx, |workbench, cx| {
                        workbench.diff_sash.drag = None;
                        App::notify(cx, view);
                    });
                });
            },
        );
        Some(follow.size_0().into_any_element())
    }
}
