// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tickets by their state, with a lane for each team (`gui/widget/org/board.ts`, ORG-041).

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Axis, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div,
    px, relative,
};
use knox_view::org::board::{Board, Card, Lane, column_key};
use knox_view::org::{Budget, BudgetLevel, oracle_look};

use super::kit::{SIZE, chip, colored, edge, empty, framed, hint, icon, marked, name, note, show, text, tone_color};
use super::stack::{Heights, Stack, key};
use crate::icons::Icon;
use crate::look::{Look, fade};
use crate::ui::Ui;
use crate::widgets::{Scroll, column, label, reveals, row, select, spacer};

/// Of a column, with the gap beside it.
const COLUMN: f32 = 168.;
const GAP: f32 = 6.;
/// Of a card, until it is drawn.
const CARD: f32 = 90.;

pub(super) fn draw(ui: &Ui, board: &Arc<Board>, heights: &Heights, down: &Scroll, across: &Scroll) -> Div {
    let page = column(8.).size_full().children((board.epics.len() > 1).then(|| draw_filter(ui, board)));
    if board.cards.is_empty() {
        return page.child(empty(ui, Some(ui.text("orgBoardEmptyTitle")), Some(ui.text("orgBoardEmptyBody"))));
    }
    // A screen reader hears the names of the columns with each list.
    let head = board.columns.iter().map(|column| {
        let name = ui.text(column_key(*column)).to_uppercase();
        div().flex_1().min_w_0().px(px(4.)).py(px(2.)).child(label(name))
    });
    let head = row(GAP).flex_none().w_full().text_size(px(SIZE * 0.82)).font_weight(FontWeight::SEMIBOLD).text_color(ui.muted()).children(head);
    let lanes = ui.state.org.lanes.clone();
    let lanes = column(8.).w_full().pb(px(8.)).children(lanes.iter().enumerate().map(|(index, lane)| draw_lane(ui, board, index, lane, heights)));
    let rows = down.area("lanes", Axis::Vertical).flex_1().min_h_0().w_full().child(lanes).child(down.follow());
    let wide = column(4.).h_full().w_full().min_w(px(board.columns.len() as f32 * COLUMN)).child(head).child(rows);
    let sides = across.area("board", Axis::Horizontal).size_full().child(wide).child(across.follow());
    let bars = [down.bar(ui, Axis::Vertical).into_any_element(), across.bar(ui, Axis::Horizontal).into_any_element()];
    page.child(div().relative().flex_1().min_h_0().w_full().child(sides).children(bars))
}

/// The tickets of one epic, or of all.
fn draw_filter(ui: &Ui, board: &Board) -> impl IntoElement + use<> {
    let title = ui.text("orgEpicFilter");
    let all = std::iter::once((None, ui.text("orgAllEpics")));
    let epics = board.epics.iter().map(|epic| (Some(epic.id.clone()), SharedString::from(format!("{} {}", epic.id, epic.title))));
    let controller = ui.controller.clone();
    let filter =
        select(ui, "epic", title.clone(), all.chain(epics).collect(), &ui.state.org.epic, move |epic, _, _| controller.filter_org_epic(epic.as_deref()));
    row(6.).flex_none().flex_wrap().child(text("epic-label", title)).child(framed(ui, filter))
}

fn draw_lane(ui: &Ui, board: &Arc<Board>, index: usize, lane: &Lane, heights: &Heights) -> impl IntoElement + use<> {
    let columns = board.columns.iter().map(|column| {
        let cards: Vec<usize> = lane.cards(*column).to_vec();
        let keys = cards.iter().map(|card| key(&board.cards[*card].id)).collect();
        let shown = board.clone();
        let stack = Stack::new(ui, heights, keys, CARD, move |index, ui| draw_card(ui, &shown.cards[cards[index]])).gap(GAP);
        div()
            .id(column_key(*column))
            .role(Role::List)
            .aria_label(show(ui, &lane.column_label(*column)))
            .flex_1()
            .min_w_0()
            .min_h(px(32.))
            .p(px(4.))
            .rounded(px(4.))
            .bg(ui.color("sideBar.background"))
            .when_some(ui.contrast_border(), |column, color| column.border_1().border_color(color))
            .child(stack)
    });
    let title = text("title", show(ui, &lane.title())).px(px(4.)).py(px(2.)).font_weight(FontWeight::SEMIBOLD);
    div().id(("lane", index)).w_full().child(title).child(div().flex().w_full().gap(px(GAP)).children(columns))
}

fn draw_card(ui: &Ui, card: &Card) -> AnyElement {
    let is_selected = ui.state.org.selected.as_deref() == Some(card.id.as_str());
    let focus = ui.first(&["focusBorder"], 0x159994);
    let (oracle_key, oracle_icon, oracle_tone) = oracle_look(card.oracle);
    let oracle = icon(oracle_icon).map(|icon| {
        let color = tone_color(ui, oracle_tone).unwrap_or(ui.muted());
        hint(div().id("oracle").role(Role::Image).aria_label(ui.text(oracle_key)), ui.text(oracle_key)).flex_none().child(icon.draw(12., color))
    });
    let head = row(6.)
        .w_full()
        .flex_wrap()
        .child(name(ui, "id", card.id.clone()))
        .child(marked(ui, chip(ui, "priority", card.priority.name()), card.priority.tone()))
        .child(hint(marked(ui, chip(ui, "risk", card.risk.name()), card.risk.tone()), show(ui, &card.risk.label())))
        .child(spacer())
        .children(oracle);
    let assignee = match &card.assignee {
        Some(seat) => text("assignee", seat.clone()),
        None => note(ui, "assignee", ui.text("orgUnassigned")),
    };
    let (met, total) = card.criteria;
    let criteria = (total > 0).then(|| {
        let chip = chip(ui, "criteria", format!("{met}/{total}"));
        let chip = if met == total { colored(ui, chip, knox_view::text::Tone::Green) } else { chip };
        hint(chip, show(ui, &card.criteria_label()))
    });
    let meta = row(6.)
        .flex_wrap()
        .child(Icon::User.draw(11., ui.foreground()))
        .child(assignee)
        .children(card.points.as_ref().map(|points| chip(ui, "points", show(ui, points))))
        .children(criteria)
        .children(card.flag.map(|flag| marked(ui, chip(ui, "flag", ui.text(flag.label_key())), flag.tone())));
    let id = card.id.clone();
    let card = column(4.)
        .id(ElementId::Name(card.id.clone().into()))
        .role(Role::Button)
        .aria_label(show(ui, &card.label()))
        .aria_selected(is_selected)
        .tab_index(0)
        .w_full()
        .p(px(6.))
        .rounded(px(4.))
        .border_1()
        .border_color(if is_selected { focus } else { edge(ui) })
        .hover(move |style| style.border_color(focus))
        .focus_visible(move |style| style.border_color(focus).border_2().p(px(5.)))
        .bg(ui.color("editor.background"))
        .cursor_pointer()
        .on_click(ui.act(move |controller| controller.open_org_artifact(&id)))
        .child(head)
        .child(text("title", card.title.clone()))
        .child(meta)
        .child(draw_budget(ui, &card.budget));
    reveals(card).into_any_element()
}

/// What was spent, and how much of the allowance that is.
fn draw_budget(ui: &Ui, budget: &Budget) -> impl IntoElement + use<> {
    let percent = f32::from(budget.percent.unwrap_or(0));
    let track = div().flex_1().min_w_0().h(px(4.)).rounded(px(2.)).overflow_hidden().when(budget.level != BudgetLevel::None, |track| {
        let color = budget_color(ui, budget.level);
        track.bg(fade(ui.muted(), 0.25)).child(div().h_full().w(relative(percent / 100.)).bg(color))
    });
    row(6.)
        .id("budget")
        .role(Role::Meter)
        .aria_label(show(ui, &budget.label()))
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .aria_numeric_value(f64::from(percent))
        .w_full()
        .text_size(px(SIZE * 0.82))
        .text_color(ui.muted())
        .child(track)
        .child(label(budget.amounts.clone()).flex_none().max_w_full())
}

fn budget_color(look: &Look, level: BudgetLevel) -> gpui::Rgba {
    match level {
        BudgetLevel::None | BudgetLevel::Ok => look.first(&["progressBar.background"], 0x0078d4),
        BudgetLevel::Warn => look.warning(),
        BudgetLevel::Over => look.error(),
    }
}
