// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The graph (`checkpointGraph.ts`): the lanes and a row for each checkpoint. Only those in view are drawn.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, PathBuilder, Pixels, Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, canvas, div,
    point, px, relative,
};
use knox_util::clock;
use knox_view::checkpoints::graph::{Column, GraphUi, Line, ROW_HEIGHT, VERTEX_RADIUS, Vertex, visible_rows};
use knox_view::checkpoints::graph_menu::{MenuEntry, MenuTarget, Prompt};
use knox_view::checkpoints::graph_view::Row;

use super::Checkpoints;
use super::fields::FieldId;
use super::kit::{Rows, kind_chip, lane_color, note, show};
use crate::look::{Look, fade, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Choice, MenuItem, Said, dialog, focus_ring, input_box, label, menu_at, row};

/// The description keeps this much room. Columns that would take it do not show.
const LEAST_DESCRIPTION: f32 = 140.;

#[derive(Default)]
pub(super) struct GraphPage {
    pub scroll: ScrollHandle,
    /// The scroll position and the height that `knox_view` knows.
    reported: Rc<Cell<(f32, f32)>>,
    /// The column whose edge is dragged, where that began, and how wide it was.
    resized: Rc<Cell<Option<(Column, Pixels, f32)>>>,
    /// The question that got the keyboard.
    asked: Option<Prompt>,
    /// The search field got the keyboard since it opened.
    is_finding: bool,
    /// The files in the details, below their head.
    pub files: Rows,
    pub shown_details: Option<String>,
}

impl GraphPage {
    /// The key that opens the search field brings the keyboard back to it.
    pub(super) fn focus_find_again(&mut self) {
        self.is_finding = false;
    }
}

impl Checkpoints {
    pub(super) fn draw_graph(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let graph = &ui.state.checkpoints.graph;
        let bar = self.draw_graph_bar(ui);
        let settings = graph.is_settings_open.then(|| self.draw_graph_settings(ui, window, cx));
        let find = graph.find.is_open.then(|| self.draw_graph_find(ui, window, cx));
        if self.graph.is_finding != graph.find.is_open {
            self.graph.is_finding = graph.find.is_open;
            if graph.find.is_open {
                self.fields.focus(FieldId::Find, window, cx);
            }
        }
        let columns = columns(&graph.ui, self.width - graph.graph.width());
        let table = self.draw_table(ui, &columns, window);
        let docked = graph.open_node().filter(|_| graph.ui.is_docked).map(|_| {
            let details = self.draw_graph_details(ui);
            div().flex().flex_none().w_full().h(px(240.)).max_h(relative(0.6)).border_t_1().border_color(ui.border()).child(details)
        });
        let prompt = self.draw_prompt(ui, window, cx);
        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .text_size(px(12.))
            .child(bar)
            .child(div().relative().flex().flex_col().flex_1().min_h_0().child(self.draw_header(ui, &columns)).child(table).children(docked).children(find))
            .children(settings)
            .children(draw_menu(ui))
            .children(prompt)
            .into_any_element()
    }

    fn draw_header(&self, ui: &Ui, columns: &[(Column, f32)]) -> Stateful<Div> {
        let lanes = ui.state.checkpoints.graph.graph.width();
        let title =
            |text: SharedString| div().id(text.clone()).role(Role::ColumnHeader).aria_label(text.clone()).relative().px(px(8.)).py(px(6.)).child(label(text));
        let cells = columns.iter().map(|(column, width)| {
            let (column, width, resized) = (*column, *width, self.graph.resized.clone());
            let handle = div()
                .id(("resize", column as usize))
                .role(Role::Splitter)
                .aria_label(ui.text(column.label_key()))
                .absolute()
                .top_0()
                .right_0()
                .h_full()
                .w(px(5.))
                .cursor_col_resize()
                .hover(|style| style.bg(fade(ui.primary(), 0.5)))
                .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    resized.set(Some((column, event.position.x, width)));
                });
            title(ui.text(column.label_key())).flex_none().w(px(width)).child(handle)
        });
        let controller = ui.controller.clone();
        row(0.)
            .id("graph-header")
            .role(Role::Row)
            .flex_none()
            .w_full()
            .border_b_1()
            .border_color(ui.border())
            .text_size(px(11.))
            .text_color(ui.muted())
            .on_mouse_down(MouseButton::Right, move |event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                controller.open_graph_menu(event.position.x.into(), event.position.y.into(), MenuTarget::Columns);
            })
            .child(div().flex_none().w(px(lanes)))
            .child(title(ui.text("checkpointGraph.columns.description")).flex_1().min_w_0())
            .children(cells)
            .child(self.drag_of_column(ui))
    }

    /// Follows the mouse while the edge of a column is dragged, wherever it goes.
    fn drag_of_column(&self, ui: &Ui) -> impl IntoElement + use<> {
        let (resized, controller) = (self.graph.resized.clone(), ui.controller.clone());
        let paint = move |_: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            window.on_mouse_event({
                let (resized, controller) = (resized.clone(), controller.clone());
                move |event: &MouseMoveEvent, phase, _, cx| {
                    let Some((column, start, width)) = resized.get().filter(|_| phase.capture()) else { return };
                    cx.stop_propagation();
                    controller.resize_graph_column(column, width + f32::from(event.position.x - start));
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase.capture() && resized.take().is_some() {
                    controller.save_graph_ui();
                }
            });
        };
        canvas(|_, _, _| (), paint).absolute().size_0()
    }

    fn draw_table(&mut self, ui: &Ui, columns: &[(Column, f32)], window: &Window) -> AnyElement {
        let view = &ui.state.checkpoints.graph;
        let (graph, expand) = (view.graph.clone(), view.expand());
        let scroll = self.graph.scroll.clone();
        if let Some(top) = view.scroll_to {
            scroll.set_offset(point(px(0.), px(-top)));
        }
        let top = -f32::from(scroll.offset().y);
        let height = f32::from(scroll.bounds().size.height);
        let height = if height > 0. { height } else { window.viewport_size().height.into() };
        let rows = visible_rows(graph.nodes().len(), top, height, expand);
        let now = clock::now_ms();
        let details = expand.filter(|expand| rows.contains(&expand.row)).map(|expand| {
            let top = knox_view::checkpoints::graph::row_top(expand.row, Some(expand)) + ROW_HEIGHT;
            let details = self.draw_graph_details(ui);
            let edge = fade(ui.border(), 0.4);
            div()
                .absolute()
                .flex()
                .top(px(top))
                .left(px(graph.width()))
                .right_0()
                .h(px(expand.height))
                .occlude()
                .bg(ui.color("editor.background"))
                .border_b_1()
                .border_l_1()
                .border_color(edge)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(details)
        });
        let shown = rows.clone().filter_map(|index| Some(draw_row(ui, index, &view.row(index)?, columns, now)));
        let lines: Vec<Line> = graph.lines(&rows, expand, &view.ui).collect();
        let vertices: Vec<Vertex> = rows.clone().map(|row| graph.vertex(row, expand, &view.ui)).collect();
        let spots = rows.clone().zip(&vertices).map(|(index, vertex)| vertex_spot(ui, index, vertex));
        let lanes = div().absolute().top_0().left_0().w(px(graph.width())).h_full().child(draw_lanes(ui, lines, vertices.clone()));
        let content = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(graph.height(expand)))
            .children(shown.collect::<Vec<_>>())
            .child(lanes)
            .children(spots.collect::<Vec<_>>())
            .children(details);
        let list = div()
            .id("graph")
            .role(Role::Grid)
            .aria_label(ui.text("checkpointGraph.title"))
            .aria_row_count(graph.nodes().len())
            .tab_index(0)
            .flex()
            .flex_col()
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .on_key_down(self.table_keys(ui))
            .border_1()
            .border_color(fade(ui.border(), 0.))
            .child(content)
            .children(load_more(ui));
        div().relative().flex_1().min_h_0().w_full().child(focus_ring(ui, list)).child(self.report_scroll(ui)).into_any_element()
    }

    /// Tells `knox_view` where the page is, after the frame that changed it.
    fn report_scroll(&self, ui: &Ui) -> impl IntoElement + use<> {
        let (scroll, reported, controller) = (self.graph.scroll.clone(), self.graph.reported.clone(), ui.controller.clone());
        let has_moved = ui.state.checkpoints.graph.scroll_to.is_some();
        let measure = move |_: Bounds<Pixels>, _: &mut Window, cx: &mut App| {
            let now = (-f32::from(scroll.offset().y), f32::from(scroll.bounds().size.height));
            if has_moved || reported.get() != now {
                reported.set(now);
                cx.defer(move |_| controller.graph_scrolled(now.0, now.1));
            }
        };
        canvas(measure, |_, (), _, _| ()).absolute().size_0()
    }

    /// While the graph itself has the keyboard. What moves the open row is in `knox_view`.
    fn table_keys(&self, ui: &Ui) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + use<> {
        let (controller, state, scroll) = (ui.controller.clone(), ui.state.clone(), self.graph.scroll.clone());
        move |event, window, cx| {
            let graph = &state.checkpoints.graph;
            let modifiers = event.keystroke.modifiers;
            match event.keystroke.key.as_str() {
                "down" | "enter" | "space" if graph.open.is_none() && !modifiers.modified() => {
                    let top = -f32::from(scroll.offset().y);
                    let first = graph.graph.nodes().get((top / ROW_HEIGHT).ceil() as usize).or(graph.graph.nodes().last());
                    let Some(node) = first else { return };
                    controller.click_graph_row(&node.id, false);
                }
                "enter" | "space" if !modifiers.modified() => controller.close_graph_details(),
                "menu" | "f10" if event.keystroke.key == "menu" || modifiers.shift => {
                    let Some((node, row)) = graph.open_node().and_then(|node| Some((node, graph.graph.row_of(&node.id)?))) else { return };
                    let top = graph.row(row).map_or(0., |row| row.top) + ROW_HEIGHT;
                    let place = scroll.bounds().origin + scroll.offset() + point(px(graph.graph.width()), px(top));
                    controller.open_graph_menu(place.x.into(), place.y.into(), MenuTarget::Row(node.id.clone()));
                }
                _ => return,
            }
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    fn draw_prompt(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let graph = &ui.state.checkpoints.graph;
        let prompt = graph.prompt.as_ref();
        let is_new = self.graph.asked.as_ref() != prompt;
        self.graph.asked = prompt.cloned();
        let prompt = prompt?;
        let title = ui.text(prompt.title_key());
        let controller = ui.controller.clone();
        let mut card = dialog(ui, "graph-prompt", move |_, _| controller.close_graph_prompt()).title(title.clone()).width(384.);
        if let Some(body) = prompt.body() {
            card = card.child(note(ui, "prompt-body", show(ui, &body)).text_size(px(12.)));
        }
        if let Prompt::Notice(paths) = prompt {
            let paths = paths.iter().enumerate().map(|(index, path)| {
                div().said(("conflict", index), path.clone()).font(ui.code_font.clone()).text_size(px(12.)).child(SharedString::from(path.clone()))
            });
            card = card.child(div().id("conflicts").max_h(px(160.)).overflow_y_scroll().children(paths));
        }
        if prompt.has_input() {
            let field = self.fields.show(ui, FieldId::Prompt, title, &graph.prompt_value, window, cx);
            card = card.child(input_box(ui, &field, window, cx));
            if is_new {
                self.fields.focus(FieldId::Prompt, window, cx);
            }
        }
        let close = if prompt.confirm_key().is_some() { "checkpointGraph.cancel" } else { "checkpointGraph.findClose" };
        card = card.button(
            Button::new(ui, "prompt-close").kind(ButtonKind::Outlined).label(ui.text(close)).on_click(ui.act(|controller| controller.close_graph_prompt())),
        );
        if let Some(key) = prompt.confirm_key() {
            let is_final = matches!(prompt, Prompt::Delete { .. } | Prompt::DeleteTag { .. } | Prompt::ResetFile { .. } | Prompt::ResetWorkingTree { .. });
            let kind = if is_final { ButtonKind::Danger } else { ButtonKind::Filled };
            card = card.button(Button::new(ui, "prompt-confirm").kind(kind).label(ui.text(key)).on_click(ui.act(|controller| {
                controller.run(|this| async move { this.confirm_graph_prompt().await });
            })));
        }
        Some(card.into_any_element())
    }
}

/// The columns that have room beside the description.
fn columns(ui: &GraphUi, width: f32) -> Vec<(Column, f32)> {
    let mut columns: Vec<(Column, f32)> = ui.columns().collect();
    while !columns.is_empty() && width - columns.iter().map(|(_, width)| width).sum::<f32>() < LEAST_DESCRIPTION {
        columns.pop();
    }
    columns
}

/// Opens the menu of `target` at the mouse.
pub(super) fn opens_menu<E: InteractiveElement>(ui: &Ui, element: E, target: MenuTarget) -> E {
    let controller = ui.controller.clone();
    element.on_mouse_down(MouseButton::Right, move |event: &MouseDownEvent, _, cx| {
        cx.stop_propagation();
        controller.open_graph_menu(event.position.x.into(), event.position.y.into(), target.clone());
    })
}

fn draw_row(ui: &Ui, index: usize, row_of: &Row, columns: &[(Column, f32)], now: i64) -> Stateful<Div> {
    let Row { node, top, branches, is_head, is_muted, is_found, is_open } = row_of;
    let graph = &ui.state.checkpoints.graph;
    let (ink, primary) = (ui.first(&["editor.foreground", "foreground"], 0xcccccc), ui.accent());
    let background = if *is_head {
        Some(fade(primary, 0.08))
    } else if *is_found {
        Some(fade(ink, 0.1))
    } else {
        None
    };
    let hover = if *is_head { fade(primary, 0.08) } else { fade(ink, 0.05) };
    let title = show(ui, &node.title());
    let chips = branches.iter().enumerate().map(|(index, branch)| {
        let color = lane_color(ui, branch.color);
        let chip = div()
            .id(("branch", index))
            .flex_none()
            .max_w(px(128.))
            .px(px(4.))
            .rounded(px(4.))
            .border_1()
            .text_size(px(10.))
            .line_height(relative(1.4))
            .map(|chip| {
                if branch.is_active {
                    chip.border_color(color).text_color(color)
                } else {
                    let color = super::kit::input_color(ui);
                    chip.border_color(ui.contrast_border().unwrap_or(color)).bg(color).text_color(ui.muted())
                }
            })
            .tooltip(tooltip(show(ui, &branch.tooltip())))
            .child(label(branch.name.clone()));
        opens_menu(ui, chip, MenuTarget::Branch(branch.id.clone()))
    });
    let tags = node.tags.iter().enumerate().map(|(index, tag)| {
        let chip = div()
            .id(("tag", index))
            .flex_none()
            .max_w(px(128.))
            .px(px(4.))
            .rounded(px(4.))
            .border_1()
            .border_color(ui.border())
            .text_size(px(10.))
            .line_height(relative(1.4))
            .text_color(ui.muted())
            .tooltip(tooltip(tag.clone()))
            .child(label(tag.clone()));
        opens_menu(ui, chip, MenuTarget::Tag { id: node.id.clone(), tag: tag.clone() })
    });
    let date = show(ui, &node.date());
    let shown_date = if graph.ui.has_absolute_dates { date.clone() } else { show(ui, &node.age(now)) };
    let cells = columns.iter().map(|(column, width)| {
        let cell = div().id(column.label_key()).role(Role::GridCell).flex_none().w(px(*width)).px(px(8.));
        match column {
            Column::Date => cell.aria_label(shown_date.clone()).text_color(ui.muted()).tooltip(tooltip(date.clone())).child(label(shown_date.clone())),
            Column::Kind if node.is_working_tree() => cell.aria_label(title.clone()).text_color(ui.muted()).child(label(title.clone())),
            Column::Kind => cell.aria_label(ui.text(node.kind.label_key())).flex().child(kind_chip(ui, node.kind)),
            Column::Id => {
                let cell = cell.aria_label(node.short_id.clone()).font(ui.code_font.clone()).child(label(node.short_id.clone()));
                if node.is_working_tree() { cell } else { cell.tooltip(tooltip(node.id.clone())) }
            }
        }
    });
    let (controller, id) = (ui.controller.clone(), node.id.clone());
    let names: Vec<&str> = branches.iter().map(|branch| branch.name.as_str()).chain(node.tags.iter().map(String::as_str)).collect();
    let name = if names.is_empty() { title.clone() } else { SharedString::from(format!("{title}, {}", names.join(", "))) };
    let element = row(0.)
        .id(("row", index))
        .role(Role::Row)
        .aria_label(name)
        .aria_row_index(index)
        .aria_expanded(*is_open)
        .when(*is_open, |row| row.aria_active_descendant())
        .absolute()
        .left_0()
        .right_0()
        .top(px(*top))
        .h(px(ROW_HEIGHT))
        .overflow_hidden()
        .border_b_1()
        .border_color(fade(ui.border(), 0.4))
        .when(*is_head, |row| row.border_1().border_color(primary))
        .when_some(background, |row, color| row.bg(color))
        .hover(move |style| style.bg(hover))
        .when(*is_muted, |row| row.text_color(ui.first(&["disabledForeground"], 0x7f7f7f)))
        .cursor_pointer()
        .on_click(move |event: &ClickEvent, _, cx| {
            cx.stop_propagation();
            let modifiers = event.modifiers();
            controller.click_graph_row(&id, modifiers.control || modifiers.platform);
        })
        .child(div().flex_none().w(px(graph.graph.width())))
        .child(
            row(4.)
                .flex_1()
                .overflow_hidden()
                .px(px(8.))
                .children(chips)
                .children(tags)
                .child(label(title.clone()).id("title").flex_1().tooltip(tooltip(title.clone()))),
        )
        .children(cells);
    opens_menu(ui, element, MenuTarget::Row(node.id.clone()))
}

/// Says what a vertex is while the mouse is on it.
fn vertex_spot(ui: &Ui, index: usize, vertex: &Vertex) -> impl IntoElement + use<> {
    const REACH: f32 = 7.;
    let state = ui.state.clone();
    div()
        .id(("vertex", index))
        .absolute()
        .left(px(vertex.center.x - REACH))
        .top(px(vertex.center.y - REACH))
        .size(px(2. * REACH))
        .tooltip(move |window, cx| tooltip(state.checkpoints.graph.hover(index, state.language).join("\n"))(window, cx))
        .tooltip_show_delay(std::time::Duration::ZERO)
}

fn draw_lanes(look: &Look, lines: Vec<Line>, vertices: Vec<Vertex>) -> impl IntoElement + use<> {
    let colors: Vec<_> = lines.iter().map(|line| lane_color(look, line.color)).collect();
    let dots: Vec<_> = vertices.iter().map(|vertex| lane_color(look, vertex.color)).collect();
    let background = look.color("editor.background");
    let paint = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
        let at = |place: knox_view::checkpoints::graph::Point| bounds.origin + point(px(place.x), px(place.y));
        for (line, color) in lines.iter().zip(&colors) {
            let mut path = PathBuilder::stroke(px(2.));
            path.move_to(at(line.start));
            if let Some([first, second, end]) = line.curve {
                path.cubic_bezier_to(at(end), at(first), at(second));
            }
            path.line_to(at(line.end));
            // A line without a length has no shape.
            if let Ok(path) = path.build() {
                window.paint_path(path, *color);
            }
        }
        for (vertex, color) in vertices.iter().zip(&dots) {
            let radius = VERTEX_RADIUS + if vertex.is_head { 1. } else { 0. };
            let corner = at(vertex.center) - point(px(radius), px(radius));
            let dot = gpui::fill(Bounds::new(corner, gpui::size(px(2. * radius), px(2. * radius))), if vertex.is_head { background } else { *color });
            let dot = dot.corner_radii(px(radius));
            window.paint_quad(if vertex.is_head { dot.border_widths(px(2.)).border_color(*color) } else { dot });
        }
    };
    canvas(|_, _, _| (), paint).size_full()
}

fn load_more(ui: &Ui) -> Option<AnyElement> {
    let graph = &ui.state.checkpoints.graph;
    let error = graph.has_load_error.then(|| note(ui, "load-error", ui.text("checkpointGraph.loadMoreFailed")).role(Role::Alert));
    let button = graph.has_more.then(|| {
        Button::new(ui, "load-more").label(ui.text("checkpointGraph.loadMore")).disabled(graph.is_busy).on_click(ui.act(|controller| {
            controller.run(|this| async move { this.load_more_checkpoints().await });
        }))
    });
    (error.is_some() || button.is_some())
        .then(|| row(8.).flex_none().flex_wrap().w_full().justify_center().py(px(8.)).children(error).children(button).into_any_element())
}

fn draw_menu(ui: &Ui) -> Option<AnyElement> {
    let menu = ui.state.checkpoints.graph.menu.clone()?;
    let (state, controller, look) = (ui.state.clone(), ui.controller.clone(), ui.look.clone());
    let items = move || {
        let item = |entry| match entry {
            MenuEntry::Separator => MenuItem::Separator,
            MenuEntry::Item { label_key, detail_key, action } => {
                let controller = controller.clone();
                let choice = Choice::new(look.text(label_key), move |_, _| {
                    let action = action.clone();
                    controller.run(|this| async move { this.run_graph_menu(action).await });
                });
                match detail_key {
                    Some(key) => choice.note(look.text(key)).into(),
                    None => choice.into(),
                }
            }
        };
        state.checkpoints.graph.menu_entries().into_iter().map(item).collect()
    };
    let id = SharedString::from(format!("graph-menu-{}-{}-{:?}", menu.x, menu.y, menu.target));
    let close = ui.controller.clone();
    Some(menu_at(ui, id, point(px(menu.x), px(menu.y)), items, move |_, _| close.close_graph_menu()).into_any_element())
}
