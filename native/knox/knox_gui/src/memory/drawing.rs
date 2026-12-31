// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The surroundings of an entity as a drawing: a circle of entities with lines between them, which the mouse and the keys move and zoom.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels, Point, Role, ScrollEvent, StatefulInteractiveElement, Styled, Window, canvas, div, point,
    px, rgb,
};
use knox_types::protocol::brain::{GraphExploration, MemoryEdge, MemoryEntity};
use knox_view::memory::format::entity_color;
use knox_view::memory::graph::{Layout, Line, Node, layout};

use super::Memory;
use super::kit::{Kept, TINY, edge, ink, pale};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, focus_ring, label, row};

const HEIGHT: f32 = 240.;
const NODE: f32 = 12.;
const CENTER: f32 = 18.;
/// Room for a name below its node.
const NAME: f32 = 88.;
/// With more nodes than this, only a drawing that is zoomed in names all of them.
const NAMED: usize = 14;
const NAMED_FROM: f32 = 2.;
const ZOOMS: (f32, f32) = (0.5, 8.);
const ZOOM_STEP: f32 = 1.25;

pub(super) struct Drawing {
    layout: Kept<Layout>,
    /// The entity in the middle of what is drawn. Another one starts anew.
    center: Option<i64>,
    zoom: f32,
    /// How far it was moved.
    pan: Point<f32>,
    /// The node that Tab goes to.
    at: Option<i64>,
    /// Where the mouse holds it.
    grabbed: Option<Point<Pixels>>,
    handles: HashMap<i64, FocusHandle>,
}

impl Default for Drawing {
    fn default() -> Self {
        Self { layout: Kept::default(), center: None, zoom: 1., pan: Point::default(), at: None, grabbed: None, handles: HashMap::new() }
    }
}

/// The entity itself in the middle and first, with the others around it. In shares of the drawing's height, so that it fits every size.
fn place(explored: &GraphExploration) -> Layout {
    let is_center = |entity: &&MemoryEntity| explored.center.as_ref().is_some_and(|center| center.id == entity.id);
    let around: Vec<_> = explored.entities.iter().filter(|entity| !is_center(entity)).cloned().collect();
    let mut nodes = layout(&around, &[], 1., 1.).nodes;
    let middle =
        explored.center.as_ref().map(|center| Node { id: center.id, name: center.name.clone(), color: entity_color(&center.entity_type), x: 0.5, y: 0.5 });
    nodes.splice(0..0, middle);
    let places: HashMap<_, _> = nodes.iter().map(|node| (node.id, (node.x, node.y))).collect();
    let line = |edge: &MemoryEdge| Some(Line { from: *places.get(&edge.source_entity_id)?, to: *places.get(&edge.target_entity_id)? });
    let lines = explored.edges.iter().filter_map(line).collect();
    Layout { nodes, lines }
}

impl Drawing {
    /// From the middle of the drawing.
    fn spot(&self, x: f64, y: f64) -> Point<f32> {
        let scale = HEIGHT * self.zoom;
        point((x as f32 - 0.5) * scale + self.pan.x, (y as f32 - 0.5) * scale + self.pan.y)
    }

    /// `at`: what stays where it is, from the middle.
    fn zoom_by(&mut self, factor: f32, at: Point<f32>) {
        let zoom = (self.zoom * factor).clamp(ZOOMS.0, ZOOMS.1);
        let factor = zoom / self.zoom;
        self.pan = point(at.x - (at.x - self.pan.x) * factor, at.y - (at.y - self.pan.y) * factor);
        self.zoom = zoom;
    }

    fn fit(&mut self) {
        (self.zoom, self.pan) = (1., Point::default());
    }

    /// Moves the drawing until the node is in view.
    fn reveal(&mut self, node: &Node, width: f32) {
        let spot = self.spot(node.x, node.y);
        let into = |at: f32, half: f32| at.clamp(-half, half.max(-half)) - at;
        self.pan.x += into(spot.x, width / 2. - 24.);
        self.pan.y += into(spot.y, HEIGHT / 2. - 24.);
    }
}

impl Memory {
    /// Where the arrow keys go from the node that has the keyboard: around the circle.
    fn drawing_key(&mut self, layout: &Layout, event: &KeyDownEvent, width: f32, window: &mut Window, cx: &mut App) -> bool {
        let drawing = &mut self.graph.drawing;
        if event.keystroke.modifiers.control || event.keystroke.modifiers.platform || event.keystroke.modifiers.alt {
            return false;
        }
        let count = layout.nodes.len();
        let now = layout.nodes.iter().position(|node| Some(node.id) == drawing.at).unwrap_or(0);
        let next = match event.keystroke.key.as_str() {
            "right" | "down" => (now + 1) % count.max(1),
            "left" | "up" => (now + count.max(1) - 1) % count.max(1),
            "home" => 0,
            "end" => count.saturating_sub(1),
            "+" | "=" => {
                drawing.zoom_by(ZOOM_STEP, Point::default());
                return true;
            }
            "-" => {
                drawing.zoom_by(1. / ZOOM_STEP, Point::default());
                return true;
            }
            "0" => {
                drawing.fit();
                return true;
            }
            _ => return false,
        };
        let Some(node) = layout.nodes.get(next) else { return false };
        drawing.at = Some(node.id);
        drawing.reveal(node, width);
        if let Some(focus) = drawing.handles.get(&node.id) {
            window.focus(focus, cx);
        }
        true
    }

    pub(super) fn draw_surroundings(&mut self, ui: &Ui, explored: &GraphExploration, width: f32, cx: &mut Context<KnoxView>) -> AnyElement {
        let drawing = &mut self.graph.drawing;
        let layout = drawing.layout.get(ui, |before, now| before.memory.graph.explored == now.memory.graph.explored, |_| place(explored));
        let center = explored.center.as_ref().map(|center| center.id);
        if drawing.center != center {
            (drawing.center, drawing.at) = (center, center);
            drawing.fit();
        }
        if !layout.nodes.iter().any(|node| Some(node.id) == drawing.at) {
            drawing.at = layout.nodes.first().map(|node| node.id);
        }
        drawing.handles.retain(|id, _| layout.nodes.iter().any(|node| node.id == *id));
        let names_all = layout.nodes.len() <= NAMED || drawing.zoom >= NAMED_FROM;
        let (half, tall) = (width / 2., HEIGHT / 2.);
        let mut nodes = Vec::new();
        for node in &layout.nodes {
            let focus = drawing.handles.entry(node.id).or_insert_with(|| cx.focus_handle()).clone();
            let spot = drawing.spot(node.x, node.y);
            // Beyond the edge, unless the keyboard is on it.
            let is_at = Some(node.id) == drawing.at;
            if !is_at && (spot.x.abs() > half + NAME / 2. || spot.y.abs() > tall + CENTER) {
                continue;
            }
            let is_center = Some(node.id) == center;
            nodes.push(draw_node(ui, node, point(half + spot.x, tall + spot.y), (is_center, is_at, names_all || is_center || is_at), focus.tab_stop(is_at)));
        }
        let lines: Vec<_> = layout.lines.iter().map(|line| [line.from, line.to].map(|(x, y)| drawing.spot(x, y))).collect();
        let color = pale(ui, 0.3);
        let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            let middle = bounds.center();
            for [from, to] in &lines {
                let mut path = PathBuilder::stroke(px(1.));
                path.move_to(middle + from.map(px));
                path.line_to(middle + to.map(px));
                // A line without a length has no shape.
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        };
        let name = explored.center.as_ref().map(|center| center.name.clone()).unwrap_or_default();
        let told = ui.text_with("memoryGraphDrawing", &[("name", &name), ("count", &layout.nodes.len().saturating_sub(1))]);
        let zoom = |id: &'static str, icon: Icon, title: &'static str, change: fn(&mut Drawing)| {
            let button = Button::new(ui, id).color(ui.foreground()).icon(icon, 12.).title(ui.text(title));
            button.on_click(ui.change(move |view, _, _| change(&mut view.memory.graph.drawing)))
        };
        let zooms = row(2.)
            .absolute()
            .top(px(4.))
            .right(px(4.))
            .rounded(px(6.))
            .bg(fade(ui.color("editor.background"), 0.8))
            .child(zoom("zoom-out", Icon::Minus, "memoryGraphZoomOut", |drawing| drawing.zoom_by(1. / ZOOM_STEP, Point::default())))
            .child(zoom("zoom-in", Icon::Plus, "memoryGraphZoomIn", |drawing| drawing.zoom_by(ZOOM_STEP, Point::default())))
            .child(zoom("zoom-fit", Icon::Maximize2, "memoryGraphZoomFit", Drawing::fit));
        let is_grabbed = drawing.grabbed.is_some();
        let keys: Rc<Layout> = layout.clone();
        div()
            .id("drawing")
            .role(Role::Group)
            .aria_label(told)
            .relative()
            .flex_none()
            .w_full()
            .h(px(HEIGHT))
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(edge(ui))
            .bg(ui.color("editor.background"))
            .cursor(if is_grabbed { CursorStyle::ClosedHand } else { CursorStyle::OpenHand })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, _, cx| {
                    view.memory.graph.drawing.grabbed = Some(event.position);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
                let drawing = &mut view.memory.graph.drawing;
                let Some(from) = drawing.grabbed else { return };
                // The button came up outside of the drawing.
                drawing.grabbed = event.dragging().then_some(event.position);
                if drawing.grabbed.is_some() {
                    drawing.pan = drawing.pan + (event.position - from).map(f32::from);
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| {
                    view.memory.graph.drawing.grabbed = None;
                    cx.notify();
                }),
            )
            .on_scroll(cx.listener(move |view, event: &ScrollEvent, _, cx| {
                // Else the wheel scrolls the page.
                if !(event.modifiers.control || event.modifiers.platform) {
                    return;
                }
                let by = f32::from(event.delta.pixel_delta(px(20.)).y);
                view.memory.graph.drawing.zoom_by((by / 200.).exp(), Point::default());
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                if view.memory.drawing_key(&keys, event, width, window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(canvas(|_, _, _| (), paint).absolute().size_full())
            .children(nodes)
            .child(zooms)
            .into_any_element()
    }
}

/// `at`: its middle in the drawing.
fn draw_node(ui: &Ui, node: &Node, at: Point<f32>, (is_center, is_at, has_name): (bool, bool, bool), focus: FocusHandle) -> impl IntoElement + use<> {
    let size = if is_center { CENTER } else { NODE };
    let id = node.id;
    let circle = div()
        .id(("node", id as u64))
        .role(Role::Button)
        .aria_label(node.name.clone())
        .track_focus(&focus)
        .size(px(size))
        .rounded_full()
        .border_2()
        .border_color(ui.color("editor.background"))
        .bg(rgb(node.color))
        .tooltip(tooltip(node.name.clone()))
        // Else the drawing would move with it.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .when(!is_center, |circle| {
            circle.cursor_pointer().on_click(ui.act(move |controller| {
                controller.run(move |this| async move { this.explore_memory(id).await });
            }))
        });
    let name = has_name.then(|| {
        let name = label(node.name.clone()).max_w_full().text_size(px(TINY)).text_color(if is_center || is_at { ui.foreground() } else { ink(ui, node.color) });
        if is_center { name.font_weight(FontWeight::BOLD) } else { name }
    });
    div()
        .absolute()
        .left(px(at.x - NAME / 2.))
        .top(px(at.y - size / 2.))
        .w(px(NAME))
        .flex()
        .flex_col()
        .items_center()
        .child(focus_ring(ui, circle))
        .children(name)
}
