//! xterm.js 6's viewport scrollbar (Viewport.ts over its `SmoothScrollableElement`): shown while the pointer is over
//! the terminal, its slider dragged and its track pressed (abstractScrollbar.ts `_handlePointerDown`, no
//! `scrollByPage`), and reached from the window's edge (modernUI edgeScrollbar.ts).

use gpui::{App, Bounds, Context, Entity, CursorStyle, DispatchPhase, Hitbox, HitboxBehavior, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Window, canvas, fill, prelude::*, px};

use super::Workbench;
use super::edge_scrollbar::{EdgeTarget, at_window_edge};
use super::terminal_view::grid;
use crate::editor::Scrollbar;
use ghostty_vt::Scroll;

#[derive(Clone, Copy)]
pub(super) struct TerminalSliderDrag {
    id: u32,
    /// The pointer's window y at the press, and the scrollbar then.
    pointer: f32,
    state: Scrollbar,
}

impl Workbench {
    /// The vertical scrollbar over terminal `id`'s pane, painted after its grid.
    pub(super) fn terminal_scrollbar(&self, id: u32, cx: &mut Context<Self>) -> impl IntoElement {
        let workbench = cx.entity();
        canvas(
            {
                let workbench = workbench.clone();
                move |bounds, window, cx| {
                    let (track, bar) = workbench.read(cx).terminal_scrollbar_at(id, bounds)?;
                    // The probe of edgeScrollbar.ts' `elementFromPoint`, and the track while it shows; then the slider, whose hover
                    // is read from its hitbox so the view draws again when it changes, not on every pointer move.
                    bar.needed.then(|| (window.insert_hitbox(track, HitboxBehavior::Normal), window.insert_hitbox(grid::slider_bounds(track, bar), HitboxBehavior::Normal)))
                }
            },
            move |bounds, hitboxes: Option<(Hitbox, Hitbox)>, window, cx| paint_terminal_scrollbar(workbench, id, bounds, hitboxes, window, cx),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    pub(super) fn terminal_scrollbar_at(&self, id: u32, bounds: Bounds<Pixels>) -> Option<(Bounds<Pixels>, Scrollbar)> {
        let view = &self.terminal_view;
        let instance = view.instance(id)?;
        let bar = grid::scrollbar(instance, view.metrics.as_ref()?.cell_height);
        // A fixed width xterm scrolls sideways inside its pane, its scrollbar with it.
        let xterm = if instance.fixed_cols.is_some() { view.pane_bounds.get(&id).copied().unwrap_or(bounds) } else { bounds };
        Some((grid::scrollbar_track(xterm, instance, bar, self.terminal_scrollbar_width()), bar))
    }

    /// abstractScrollbar.ts `_handlePointerDown`: off the slider the track centers the slider on the pointer, then
    /// the slider follows the pointer.
    pub(super) fn press_terminal_scrollbar(&mut self, id: u32, offset: f32, pointer: f32, cx: &mut Context<Self>) {
        let Some(bar) = self.terminal_scrollbar_state(id) else { return };
        self.terminal_view.cancel_smooth_scroll(id);
        if !(bar.slider_position..bar.slider_position + bar.slider_size).contains(&offset) {
            self.scroll_terminal_to(id, bar.position_at(offset));
        }
        let state = self.terminal_scrollbar_state(id).expect("read above");
        self.terminal_view.scrollbar_drag = Some(TerminalSliderDrag { id, pointer, state });
        cx.notify();
    }

    /// scrollableElement.ts `setEdgeHover`: the window's edge beside the track reveals the scrollbar.
    pub(super) fn set_terminal_edge_hover(&mut self, id: u32, hovered: bool, cx: &mut Context<Self>) {
        self.terminal_view.scrollbar_edge_hovered = hovered.then_some(id);
        cx.notify();
    }

    fn terminal_scrollbar_state(&self, id: u32) -> Option<Scrollbar> {
        let view = &self.terminal_view;
        Some(grid::scrollbar(view.instance(id)?, view.metrics.as_ref()?.cell_height))
    }

    fn drag_terminal_slider(&mut self, drag: TerminalSliderDrag, pointer: f32, cx: &mut Context<Self>) {
        self.scroll_terminal_to(drag.id, drag.state.position_dragged(pointer - drag.pointer));
        cx.notify();
    }

    fn end_terminal_slider_drag(&mut self, cx: &mut Context<Self>) {
        self.terminal_view.scrollbar_drag = None;
        cx.notify();
    }

    /// Viewport.ts `_handleScroll`: the scroll top in whole rows from the first scrollback line.
    fn scroll_terminal_to(&mut self, id: u32, position: f32) {
        let Some(cell_height) = self.terminal_view.metrics.as_ref().map(|metrics| metrics.cell_height) else { return };
        let Some(instance) = self.terminal_view.instance_mut(id) else { return };
        let history = instance.term.history_size();
        let row = ((position / cell_height).round().max(0.) as usize).min(history);
        let lines = (history - row) as i32 - instance.term.display_offset() as i32;
        if lines != 0 {
            instance.scroll(Scroll::Delta(lines));
        }
    }
}

fn paint_terminal_scrollbar(workbench: Entity<Workbench>, id: u32, bounds: Bounds<Pixels>, hitboxes: Option<(Hitbox, Hitbox)>, window: &mut Window, cx: &mut App) {
    let Some((track, bar)) = workbench.read(cx).terminal_scrollbar_at(id, bounds) else { return };
    let (hitbox, slider_hitbox) = hitboxes.unzip();
    let edge = hitbox.clone().filter(|_| at_window_edge(track, window)).map(|probe| (track, probe, bar));
    workbench.update(cx, |workbench, _| workbench.note_edge_track(EdgeTarget::Terminal(id), edge));
    // Read when the event comes: a quick click can release before the frame that would see its drag.
    let moved = workbench.clone();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        let Some(drag) = moved.read(cx).terminal_view.scrollbar_drag.filter(|drag| drag.id == id && phase == DispatchPhase::Bubble) else { return };
        moved.update(cx, |workbench, cx| match event.pressed_button {
            Some(MouseButton::Left) => workbench.drag_terminal_slider(drag, f32::from(event.position.y), cx),
            _ => workbench.end_terminal_slider_drag(cx),
        });
    });
    let released = workbench.clone();
    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left && released.read(cx).terminal_view.scrollbar_drag.is_some_and(|drag| drag.id == id) {
            released.update(cx, |workbench, cx| workbench.end_terminal_slider_drag(cx));
        }
    });

    let read = workbench.read(cx);
    let view = &read.terminal_view;
    let dragging = view.scrollbar_drag.is_some_and(|drag| drag.id == id);
    // `ScrollbarVisibility.Auto`: shown while the pointer is over the terminal or its edge, or the slider is held.
    let shown = view.hovered == Some(id) || view.scrollbar_edge_hovered == Some(id) || dragging;
    let colors = [read.color("scrollbarSlider.background"), read.color("scrollbarSlider.hoverBackground"), read.color("scrollbarSlider.activeBackground")];
    let Some(hitbox) = hitbox.filter(|_| shown) else { return };
    window.set_cursor_style(CursorStyle::Arrow, &hitbox);
    let slider = grid::slider_bounds(track, bar);
    let painted_hover = slider_hitbox.is_some_and(|slider| slider.is_hovered(window));
    let color = match (dragging, painted_hover) {
        (true, _) => colors[2],
        (false, true) => colors[1],
        (false, false) => colors[0],
    };
    // roundedCorners.css: Modern UI rounds the xterm slider 4px too.
    window.paint_quad(fill(slider, color).corner_radii(px(4.)));

    // The view this paints in draws the slider's hover again, not the whole window.
    let painted_in = window.current_view();
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
        if phase == DispatchPhase::Bubble && !dragging && slider.contains(&event.position) != painted_hover {
            cx.notify(painted_in);
        }
    });
    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
        if phase != DispatchPhase::Bubble || event.button != MouseButton::Left || !hitbox.is_hovered(window) {
            return;
        }
        cx.stop_propagation();
        let offset = f32::from(event.position.y - track.top());
        workbench.update(cx, |workbench, cx| workbench.press_terminal_scrollbar(id, offset, f32::from(event.position.y), cx));
    });
}
