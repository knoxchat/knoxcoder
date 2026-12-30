//! The sash between the terminals and the tabs list (terminalTabbedView.ts `_splitView`): dragging it sizes the list, a
//! double click fits the list to its labels or collapses it to icons, and each panel orientation stores its own width.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{AnyElement, Context, CursorStyle, EntityId, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Task, Window, canvas, div, prelude::*, px};

use crate::workbench::Workbench;
use crate::workbench::action_widget::text_width;
use crate::workbench::layout::Part;
use crate::workbench::part_view::{CachedPart, redraw_after_frame};

/// terminalTabsList.ts `TerminalTabsListSizes`.
pub(super) const NARROW_VIEW_WIDTH: f32 = 46.;
const WIDE_VIEW_MINIMUM_WIDTH: f32 = 80.;
const DEFAULT_WIDTH: f32 = 120.;
pub(super) const MIDPOINT_VIEW_WIDTH: f32 = (NARROW_VIEW_WIDTH + WIDE_VIEW_MINIMUM_WIDTH) / 2.;
const ACTIONBAR_MINIMUM_WIDTH: f32 = 105.;
const MAXIMUM_WIDTH: f32 = 500.;
/// terminalTabbedView.ts `_setupSplitView`: the terminals' `minimumSize`.
const TERMINALS_MINIMUM_WIDTH: f32 = 120.;
/// terminalTabbedView.ts `_getAdditionalWidth`: the padding and the icon, then `WidthConstants`.
const LABEL_ADDITIONAL_WIDTH: f32 = 40.;
const STATUS_ICON_WIDTH: f32 = 30.;
const SPLIT_ANNOTATION_WIDTH: f32 = 30.;
/// terminalStorageKeys.ts `TabsListWidthHorizontal` and `TabsListWidthVertical`.
pub(super) const WIDTH_HORIZONTAL_KEY: &str = "tabs-list-width-horizontal";
pub(super) const WIDTH_VERTICAL_KEY: &str = "tabs-list-width-vertical";

#[derive(Default)]
pub(super) struct TabsSash {
    hovered: bool,
    hover: Option<Task<()>>,
    drag: Option<Drag>,
    /// The painted width of the terminals and the list together, 0 before the first paint.
    body_width: Rc<Cell<f32>>,
}

pub(super) struct TabsWidth {
    wanted: f32,
    pub(super) shown: f32,
}

struct Drag {
    /// Where the pointer pressed the sash, and the list's width there.
    from: f32,
    start: f32,
    width: f32,
    reset_on_release: bool,
}

/// The widest the list gets beside the terminals' minimum width.
fn maximum_width(body_width: f32) -> f32 {
    if body_width == 0. { MAXIMUM_WIDTH } else { (body_width - TERMINALS_MINIMUM_WIDTH).clamp(NARROW_VIEW_WIDTH, MAXIMUM_WIDTH) }
}

/// `_updateListWidth`: snap to icons or text when SplitView finishes the drag.
fn snapped_width(width: f32, maximum: f32) -> f32 {
    // SplitView.getViewSize reports the clamped size before _updateListWidth snaps it for storage.
    let width = width.min(maximum);
    if width < MIDPOINT_VIEW_WIDTH {
        NARROW_VIEW_WIDTH
    } else {
        width.max(WIDE_VIEW_MINIMUM_WIDTH)
    }
}

/// terminalTabsList.ts `layout` includes the midpoint, while `_updateHasText` in the view title excludes it.
pub(super) fn has_text(width: f32) -> bool {
    width >= MIDPOINT_VIEW_WIDTH
}

/// terminalTabsList.ts `layout`: the rows have room for their inline actions.
pub(super) fn has_action_bar(width: f32) -> bool {
    width > ACTIONBAR_MINIMUM_WIDTH
}

impl Workbench {
    /// terminalGroup.ts `layout`: the view may have moved out of its original container.
    fn terminal_tabs_storage(&self, part: EntityId) -> (&'static str, f32) {
        let in_panel = self.part_views.get(&CachedPart::Grid(Part::Panel)).is_some_and(|panel| panel.entity_id() == part);
        if in_panel && self.arrangement().panel.is_horizontal() {
            (WIDTH_HORIZONTAL_KEY, DEFAULT_WIDTH)
        } else {
            (WIDTH_VERTICAL_KEY, NARROW_VIEW_WIDTH)
        }
    }

    /// `_getLastListWidth`, or the width a drag gives the list.
    fn terminal_tabs_wanted_width(&self, part: EntityId) -> f32 {
        if let Some(drag) = &self.terminal_view.tabs_sash.drag {
            return drag.width;
        }
        let (key, default) = self.terminal_tabs_storage(part);
        let stored = self.profile_storage.lock().unwrap().get(key).and_then(|width| width.parse::<f32>().ok());
        stored.filter(|width| *width >= 1.).map_or(default, f32::trunc)
    }

    /// The tabs list's width, within its limits and the view.
    pub(super) fn terminal_tabs_width(&self, part: EntityId) -> TabsWidth {
        let wanted = self.terminal_tabs_wanted_width(part);
        let shown = wanted.clamp(NARROW_VIEW_WIDTH, maximum_width(self.terminal_view.tabs_sash.body_width.get()));
        TabsWidth { wanted, shown }
    }

    fn store_terminal_tabs_width(&self, part: EntityId, width: f32) {
        let (key, _) = self.terminal_tabs_storage(part);
        self.profile_storage.lock().unwrap().set(key, width.to_string());
    }

    /// Draw again only when a change in the available space changes the list's width.
    pub(super) fn terminal_body_tracker(&self, TabsWidth { wanted, shown }: TabsWidth, at_left: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let workbench = cx.entity();
        let body_width = self.terminal_view.tabs_sash.body_width.clone();
        canvas(
            move |bounds, window, cx| {
                let width = f32::from(bounds.size.width);
                body_width.set(width);
                if wanted.clamp(NARROW_VIEW_WIDTH, maximum_width(width)) != shown {
                    redraw_after_frame(window, cx);
                }
            },
            move |_, _, window, _| track_tabs_sash(workbench, at_left, window),
        )
        .absolute()
        .size_full()
    }

    /// The sash over the list's inner edge.
    pub(super) fn terminal_tabs_sash(&self, at_left: bool, width: f32, part: EntityId, cx: &mut Context<Self>) -> AnyElement {
        let sash = &self.terminal_view.tabs_sash;
        let (size, hover_size) = (self.sash_size(), self.sash_hover_size());
        let highlight = div().absolute().top_0().bottom_0().left(px((size - hover_size) / 2.)).w(px(hover_size));
        let (narrowest, widest) = (width <= NARROW_VIEW_WIDTH, width >= maximum_width(sash.body_width.get()));
        let ends = if at_left { (narrowest, widest) } else { (widest, narrowest) };
        let cursor = match ends {
            (true, false) => CursorStyle::ResizeRight,
            (false, true) => CursorStyle::ResizeLeft,
            _ => CursorStyle::ResizeColumn,
        };
        div()
            .id("terminal-tabs-sash")
            .occlude()
            .debug_selector(|| "terminal-tabs-sash".into())
            .absolute()
            .top_0()
            .bottom_0()
            .map(|sash| if at_left { sash.left(px(width - size / 2.)) } else { sash.right(px(width - size / 2.)) })
            .w(px(size))
            .children(self.sash_highlight("terminal-tabs-sash", sash.hovered || sash.drag.is_some(), highlight))
            .cursor(cursor)
            .on_hover(cx.listener(move |workbench, hovered: &bool, window, cx| {
                let delay = workbench.sash_hover_delay();
                let sash = &mut workbench.terminal_view.tabs_sash;
                sash.hovered = false;
                sash.hover = hovered.then(|| {
                    cx.spawn_in(window, async move |workbench, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = workbench.update(cx, move |workbench, cx| {
                            workbench.terminal_view.tabs_sash.hovered = true;
                            gpui::App::notify(cx, part);
                        });
                    })
                });
                gpui::App::notify(cx, part);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |workbench, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    // sash.ts listens for dblclick after the second release. Keep its target
                    // in place until then, even if a frame runs between press and release.
                    workbench.terminal_view.tabs_sash.drag = Some(Drag {
                        from: f32::from(event.position.x), start: width, width, reset_on_release: event.click_count == 2,
                    });
                    gpui::App::notify(cx, part);
                }),
            )
            .into_any_element()
    }

    /// `_handleOnDidSashReset`: the width that shows every label, or icons only when the list has it already.
    fn reset_terminal_tabs_width(&self, part: EntityId, width: f32, window: &Window) {
        let view = &self.terminal_view;
        let mut ideal = WIDE_VIEW_MINIMUM_WIDTH;
        for group in &view.groups {
            let split = if group.instances.len() > 1 { SPLIT_ANNOTATION_WIDTH } else { 0. };
            for instance in group.instances.iter().filter_map(|&id| view.instance(id)) {
                let label = format!("{}{}", instance.title(), self.terminal_description(instance));
                let status = if instance.statuses.is_empty() { 0. } else { STATUS_ICON_WIDTH };
                ideal = ideal.max(text_width(&label, 13., FontWeight::NORMAL, window) + LABEL_ADDITIONAL_WIDTH + split + status);
            }
        }
        let ideal = ideal.ceil();
        self.store_terminal_tabs_width(part, if width.ceil() == ideal { NARROW_VIEW_WIDTH } else { ideal });
    }
}

/// Listen on every painted list. A press and release can both arrive before the next frame,
/// so the rendered frame cannot tell us whether the sash is being dragged.
fn track_tabs_sash(workbench: gpui::Entity<Workbench>, at_left: bool, window: &mut Window) {
    let part = window.current_view();
    let moved = workbench.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if !phase.capture() || moved.read(cx).terminal_view.tabs_sash.drag.is_none() {
            return;
        }
        moved.update(cx, |workbench, cx| {
            let sash = &mut workbench.terminal_view.tabs_sash;
            if event.pressed_button != Some(MouseButton::Left) {
                // A release while the view was hidden must not turn a later hover into a drag.
                sash.drag = None;
                gpui::App::notify(cx, part);
                return;
            }
            // SplitView disables pointer input to the panes during the drag. A mouse-reporting
            // program must receive neither the sash's motion nor its button release.
            cx.stop_propagation();
            let maximum = maximum_width(sash.body_width.get());
            let Some(drag) = &mut sash.drag else { return };
            if drag.reset_on_release {
                return;
            }
            let delta = f32::from(event.position.x) - drag.from;
            let width = (drag.start + if at_left { delta } else { -delta }).round();
            let width = width.clamp(NARROW_VIEW_WIDTH, maximum);
            if drag.width != width {
                drag.width = width;
                gpui::App::notify(cx, part);
            }
        });
    });
    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
        if !phase.capture() || event.button != MouseButton::Left || workbench.read(cx).terminal_view.tabs_sash.drag.is_none() {
            return;
        }
        cx.stop_propagation();
        workbench.update(cx, |workbench, cx| {
            let Some(drag) = workbench.terminal_view.tabs_sash.drag.take() else { return };
            if drag.reset_on_release {
                workbench.reset_terminal_tabs_width(part, drag.start, window);
            } else if drag.width != drag.start {
                let maximum = maximum_width(workbench.terminal_view.tabs_sash.body_width.get());
                workbench.store_terminal_tabs_width(part, snapped_width(drag.width, maximum));
            }
            gpui::App::notify(cx, part);
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_is_narrow_or_wide_enough_for_text() {
        assert_eq!([46., 62., 63., 79., 80., 213.].map(|width| snapped_width(width, MAXIMUM_WIDTH)), [46., 46., 80., 80., 80., 213.]);
        assert_eq!(snapped_width(146., maximum_width(180.)), 46.);
        assert_eq!(snapped_width(146., maximum_width(190.)), 80.);
        assert_eq!([46., 63., 80.].map(has_text), [false, true, true]);
        assert_eq!([105., 106.].map(has_action_bar), [false, true]);
    }

    #[test]
    fn the_list_leaves_the_terminals_their_minimum_width() {
        assert_eq!([0., 100., 300., 900.].map(maximum_width), [500., 46., 180., 500.]);
    }
}
