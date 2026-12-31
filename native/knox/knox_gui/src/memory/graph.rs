// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Graph tab: what the memory knows of, and the surroundings of one entity.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Window, div, px, rgb,
};
use knox_types::protocol::brain::{GraphExploration, MemoryEntity, MemoryGraphStats};
use knox_util::js;
use knox_view::memory::format::{self, TEAL};
use knox_view::memory::graph::{self, Chip, Exploration, Relation};
use knox_view::state::State;

use super::Memory;
use super::drawing::Drawing;
use super::fields::FieldId;
use super::kit::{Kept, SMALL, TEXT, TINY, between, choice, dot, edge, heading, ink, loading, note, nothing, or_all, pale, said, tinted};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Rows, WhenContrast, column, focus_ring, label, row, spinner};

/// Of an entity, as far as the scrollbar knows.
const ROW_HEIGHT: f32 = 72.;

/// A line of the page, which scrolls as a whole.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Line {
    /// Everything above the entities.
    Head,
    /// By its place in the state.
    Entity(usize),
}

#[derive(Default)]
struct List {
    lines: Arc<Vec<Line>>,
    /// The types with how many entities have each.
    types: Vec<(String, u64)>,
}

pub(super) struct GraphTab {
    list: Kept<List>,
    explored: Kept<Option<Exploration>>,
    rows: Rows,
    /// Of what is above the entities, for its fields.
    focus: Option<FocusHandle>,
    pub drawing: Drawing,
}

impl Default for GraphTab {
    fn default() -> Self {
        Self { list: Kept::default(), explored: Kept::default(), rows: Rows::of_height(ROW_HEIGHT), focus: None, drawing: Drawing::default() }
    }
}

fn is_same(before: &State, now: &State) -> bool {
    let (a, b) = (&before.memory.graph, &now.memory.graph);
    shows_entities(before) == shows_entities(now) && a.query == b.query && a.entities == b.entities && a.stats == b.stats
}

/// Else a message stands in their place.
fn shows_entities(state: &State) -> bool {
    !state.memory.graph.is_loading && state.memory.graph.error.is_none()
}

impl List {
    fn new(state: &State) -> Self {
        let graph = &state.memory.graph;
        let mut lines = vec![Line::Head];
        if shows_entities(state) {
            // What was loaded before is filtered until the answer for this search comes.
            let shown = graph::filtered(&graph.entities, &graph.query);
            let mut places = graph.entities.iter().enumerate();
            lines.extend(shown.into_iter().filter_map(|entity| places.find(|(_, it)| std::ptr::eq(*it, entity))).map(|(place, _)| Line::Entity(place)));
        }
        Self { lines: Arc::new(lines), types: graph::types(graph.stats.as_ref().map(|stats| &stats.entity_types), &graph.entities) }
    }
}

impl Memory {
    pub(super) fn draw_graph(&mut self, ui: &Ui, cx: &mut Context<KnoxView>) -> AnyElement {
        let graph = &ui.state.memory.graph;
        let list = self.graph.list.get(ui, is_same, |_| List::new(&ui.state));
        let focus = self.graph.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        let has_more = graph.has_more && list.lines.len() > 1;
        if self.graph.rows.set(&list.lines, usize::from(has_more), false) {
            self.graph.rows.keep(0, &focus);
        }
        let ui_of_row = ui.clone();
        let draw = cx.processor(move |view: &mut KnoxView, index: usize, window, cx| {
            let ui = &ui_of_row;
            let content = match list.lines.get(index) {
                Some(Line::Head) => {
                    let head = view.memory.graph_head(ui, &list, window, cx);
                    return div().track_focus(&focus).w_full().px(px(16.)).pt(px(16.)).pb(px(8.)).child(head).into_any_element();
                }
                Some(Line::Entity(place)) => match ui.state.memory.graph.entities.get(*place) {
                    Some(entity) => draw_entity(ui, entity).into_any_element(),
                    None => div().into_any_element(),
                },
                None => {
                    let load = |controller: &Arc<knox_view::controller::Controller>| {
                        controller.run(|this| async move { this.load_memory_graph(true).await });
                    };
                    let more = super::browser::load_more(ui, "more", ui.state.memory.graph.is_loading_more, load);
                    div().flex().justify_center().py(px(8.)).child(more).into_any_element()
                }
            };
            div().w_full().px(px(16.)).pb(px(8.)).child(content).into_any_element()
        });
        self.graph.rows.draw(ui, "graph", draw).size_full().into_any_element()
    }

    fn graph_head(&mut self, ui: &Ui, list: &List, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let graph = &ui.state.memory.graph;
        let stats = graph.stats.as_ref().map(|stats| draw_stats(ui, stats));
        let search = self.fields.search(ui, FieldId::Entities, "memorySearchEntities", &graph.query, window, cx);
        let types = or_all(ui, "memoryAllTypes", list.types.iter().map(|(kind, count)| (kind.clone(), format!("{kind} ({count})").into())));
        let types = choice(ui, "type", ui.text("memoryAllTypes"), types, &graph.kind, false, |controller, kind: Option<String>| {
            controller.filter_memory_graph(kind.as_deref());
        });
        let filters = row(8.).w_full().child(div().flex_1().min_w_0().child(search)).child(types.flex_none().max_w(px(160.)));
        let explored = graph.explored.as_ref().map(|explored| self.draw_explored(ui, explored, cx));
        let legend = (!list.types.is_empty()).then(|| {
            row(8.)
                .flex_wrap()
                .children(list.types.iter().enumerate().map(|(index, (kind, count))| type_chip(ui, index, kind, *count, graph.kind.as_ref() == Some(kind))))
        });
        let shown = list.lines.len() - 1;
        let state = if graph.is_loading {
            loading(ui, "graph-loading", 24., None).into_any_element()
        } else if let Some(error) = &graph.error {
            let text = format!("{}: {error}", ui.text("memoryGraphLoadFailed"));
            let retry = Button::new(ui, "retry").kind(ButtonKind::Outlined).label(ui.text("memoryRetry")).on_click(ui.act(|controller| {
                controller.run(|this| async move { this.load_memory_graph(false).await });
            }));
            let text = div().id("graph-error").role(Role::Alert).aria_label(text.clone()).text_size(px(TEXT)).text_color(pale(ui, 0.8)).child(text);
            column(8.).w_full().items_center().py(px(32.)).text_center().child(text).child(retry).into_any_element()
        } else if shown == 0 {
            let is_filtered = !js::trim(&graph.query).is_empty() || graph.kind.is_some();
            nothing(ui, "no-entities", ui.text(if is_filtered { "memoryNoEntitiesFound" } else { "memoryNoEntitiesYet" })).into_any_element()
        } else {
            let total = if graph.total == 0 { shown } else { graph.total };
            note(ui, "shown", ui.text_with("memoryGraphShowingEntities", &[("shown", &shown), ("total", &total)])).into_any_element()
        };
        column(16.).w_full().children(stats).child(filters).children(explored).children(legend).child(state).into_any_element()
    }

    fn draw_explored(&mut self, ui: &Ui, found: &GraphExploration, cx: &mut Context<KnoxView>) -> AnyElement {
        let is_same = |before: &State, now: &State| before.memory.graph.explored == now.memory.graph.explored;
        let explored = self.graph.explored.get(ui, is_same, |_| Some(Exploration::new(found)));
        let Some(explored) = explored.as_ref() else { return div().into_any_element() };
        let title = format!("{}: {}", ui.text("memoryExploring"), explored.center_name);
        let depth = explored.depth.map(|depth| {
            let depth = format!("({})", ui.text_with("memoryGraphDepth", &[("count", &depth)]));
            note(ui, "depth", depth).flex_none()
        });
        let close = Button::new(ui, "close-explored").color(ui.foreground()).icon(Icon::X, 12.).label(ui.text("memoryClose"));
        let title = row(8.).child(Icon::Compass.draw(14., ui.foreground())).child(heading("exploring", title, TEXT).truncate()).children(depth);
        let head = between(8.).child(title).child(close.on_click(ui.act(|controller| controller.close_explored_memory())));
        let about = explored.center_description.as_ref().map(|text| said("about", text.clone()).text_size(px(SMALL)).text_color(pale(ui, 0.7)));
        let relations = if explored.relations.is_empty() {
            note(ui, "no-relations", ui.text("memoryGraphNoRelationships")).into_any_element()
        } else {
            let rows = explored.relations.iter().enumerate().map(|(index, relation)| draw_relation(ui, index, relation));
            let rows = column(4.).id("relations").role(Role::List).max_h(px(256.)).overflow_y_scroll().pr(px(4.)).children(rows);
            // The padding and the edges of the page and of the panel.
            let drawing = self.draw_surroundings(ui, found, (self.width.get() - 58.).max(100.), cx);
            column(12.).w_full().child(drawing).child(rows).into_any_element()
        };
        let (connected, count) = (ui.text("memoryConnectedEntities"), ui.text("memoryRelationships"));
        let sum = format!("{} {connected} · {} {count}", explored.connected, explored.relations.len());
        column(8.)
            .id("explored")
            .role(Role::Group)
            .aria_label(explored.center_name.clone())
            .w_full()
            .p(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(ui.accent())
            .bg(fade(rgb(TEAL), 0.05))
            .child(head)
            .children(about)
            .child(relations)
            .child(note(ui, "sum", sum))
            .into_any_element()
    }
}

fn draw_stats(ui: &Ui, stats: &MemoryGraphStats) -> impl IntoElement + use<> {
    let stat = |key: &'static str, value: String| {
        let name = ui.text(key);
        column(0.)
            .id(key)
            .role(Role::Label)
            .aria_label(format!("{name}: {value}"))
            .items_center()
            .p(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(edge(ui))
            .text_center()
            .child(div().text_size(px(16.)).font_weight(FontWeight::BOLD).text_color(ui.accent()).child(value))
            .child(div().max_w_full().text_size(px(SMALL)).text_color(pale(ui, 0.6)).child(name))
    };
    let alpha = js::number_to_string(stats.ppr_alpha.unwrap_or(0.15));
    let hint = |id: &'static str, text: SharedString| note(ui, id, text).text_size(px(TINY));
    let numbers = div()
        .grid()
        .grid_cols(3)
        .gap(px(12.))
        .w_full()
        .child(stat("memoryGraphEntities", stats.channel_size.unwrap_or(stats.total_entities).to_string()))
        .child(stat("memoryEdges", stats.total_edges.to_string()))
        .child(stat("memoryEntityTypesCount", stats.entity_types.len().to_string()));
    column(8.)
        .w_full()
        .child(numbers)
        .child(hint("cap-hint", ui.text("memoryGraphCapLruHint")))
        .child(hint("rank-hint", ui.text_with("memoryGraphPprHint", &[("alpha", &alpha)])))
}

/// In the legend, which filters by a type, too.
fn type_chip(ui: &Ui, index: usize, kind: &str, count: u64, is_on: bool) -> impl IntoElement + use<> {
    let color = format::entity_color(kind);
    let ground = rgb(color);
    let chosen = (!is_on).then(|| kind.to_owned());
    let edge = ui.contrast_border().unwrap_or(if is_on { ground } else { fade(ground, 0.2) });
    focus_ring(ui, div().id(("type", index)))
        .role(Role::Button)
        .aria_label(format!("{kind} ({count})"))
        .aria_toggled(gpui::accesskit::Toggled::from(is_on))
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(4.))
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .border_1()
        .border_color(edge)
        .bg(fade(ground, if is_on { 0.25 } else { 0.08 }))
        .text_color(ink(ui, color))
        .text_size(px(SMALL))
        .cursor_pointer()
        .on_click(ui.act(move |controller| controller.filter_memory_graph(chosen.as_deref())))
        .child(dot(color, 8.))
        .child(kind.to_owned())
        .child(div().text_color(pale(ui, 0.6)).child(format!("({count})")))
}

fn draw_relation(ui: &Ui, index: usize, relation: &Relation) -> impl IntoElement + use<> {
    let depth = relation.depth.map(|depth| format!("d{depth}")).unwrap_or_default();
    let told = format!("{depth} {} {} {}", relation.from.name, relation.relationship, relation.to.name);
    row(6.)
        .id(("relation", index))
        .role(Role::ListItem)
        .aria_label(told.trim().to_owned())
        .flex_wrap()
        .text_size(px(SMALL))
        .child(div().flex_none().w(px(24.)).text_size(px(TINY)).text_color(pale(ui, 0.6)).child(depth))
        .child(entity_chip(ui, "from", &relation.from))
        .child(div().min_w_0().italic().text_color(pale(ui, 0.6)).child(relation.relationship.clone()))
        .child(Icon::ArrowRight.draw(10., pale(ui, 0.5)))
        .child(entity_chip(ui, "to", &relation.to))
}

fn entity_chip(ui: &Ui, place: &'static str, chip: &Chip) -> Stateful<gpui::Div> {
    let ground = rgb(chip.color);
    let id = chip.id;
    let drawn = div()
        .id(place)
        .aria_label(chip.name.clone())
        .max_w_full()
        .px(px(8.))
        .py(px(1.))
        .rounded_full()
        .border_1()
        .when(!chip.hint.is_empty(), |drawn| drawn.tooltip(tooltip(chip.hint.clone())))
        .child(label(chip.name.clone()));
    if chip.is_center {
        let ground = crate::look::mix(ground, rgb(0x000000), 0.7);
        return drawn.role(Role::Label).border_color(ground).bg(ground).text_color(gpui::white()).font_weight(FontWeight::BOLD);
    }
    focus_ring(ui, drawn.border_color(ui.contrast_border().unwrap_or(fade(ground, 0.3))))
        .role(Role::Button)
        .tab_index(0)
        .bg(fade(ground, 0.18))
        .text_color(ink(ui, chip.color))
        .cursor_pointer()
        .on_click(ui.act(move |controller| {
            controller.run(move |this| async move { this.explore_memory(id).await });
        }))
}

fn draw_entity(ui: &Ui, entity: &MemoryEntity) -> impl IntoElement + use<> {
    let color = format::entity_color(&entity.entity_type);
    let ground = rgb(color);
    let id = entity.id;
    let is_exploring = ui.state.memory.graph.exploring == Some(id);
    let letter = div()
        .flex()
        .flex_none()
        .size(px(32.))
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(fade(ground, 0.13))
        .when_contrast(ui)
        .text_color(ink(ui, color))
        .text_size(px(SMALL))
        .font_weight(FontWeight::BOLD)
        .child(graph::initial(entity));
    let title = row(8.).child(label(entity.name.clone()).text_size(px(TEXT)).font_weight(FontWeight::MEDIUM)).child(tinted(
        ui,
        entity.entity_type.clone(),
        ink(ui, color),
    ));
    let about = entity.description.as_ref().filter(|text| !text.is_empty());
    let about = about.map(|text| label(text.replace('\n', " ")).mt(px(2.)).text_size(px(SMALL)).text_color(pale(ui, 0.6)));
    let number = |id: &'static str, key: &'static str, count: u64| said(id, format!("{}: {count}", ui.text(key))).flex_none();
    let numbers = row(12.)
        .mt(px(2.))
        .text_size(px(SMALL))
        .text_color(pale(ui, 0.55))
        .child(number("mentions", "memoryEntityMentions", entity.mention_count.into()))
        .children(entity.edge_count.map(|count| number("edges", "memoryGraphEntityEdges", count.into())));
    let explore = Button::new(ui, "explore").kind(ButtonKind::Outlined).label(ui.text("memoryExplore")).disabled(is_exploring);
    let explore = if is_exploring { explore.picture(spinner(ui, "exploring", 12.)) } else { explore.icon(Icon::Compass, 12.) };
    let explore = explore.on_click(ui.act(move |controller| {
        controller.run(move |this| async move { this.explore_memory(id).await });
    }));
    row(12.)
        .id(("entity", id as u64))
        .role(Role::ListItem)
        .aria_label(entity.name.clone())
        .w_full()
        .p(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(edge(ui))
        .child(letter)
        .child(column(0.).flex_1().child(title).children(about).child(numbers))
        .child(explore)
}
