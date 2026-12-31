// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The seats by team, with what each of them does (`gui/widget/org/chart.ts`, ORG-042).

use gpui::{Div, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div, px};
use knox_view::org::chart::{Chart, Seat, Team};

use super::kit::{MONO, chip, mono, name, note, open_link, section, show, text, tone_color};
use crate::icons::Icon;
use crate::overlays::parts::hover_fill;
use crate::ui::Ui;
use crate::widgets::{column, row, spacer};

pub(super) fn draw(ui: &Ui, chart: &Chart) -> Div {
    let team = |(index, team): (usize, &Team)| {
        let title = team.name.clone().map_or_else(|| ui.text("orgLeadership"), SharedString::from);
        let seats = column(2.).id("seats").role(Role::List).aria_label(title.clone()).children(team.seats.iter().map(|seat| draw_seat(ui, seat)));
        section(("team", index), title).child(seats)
    };
    column(8.).w_full().pr(px(8.)).child(note(ui, "summary", show(ui, &chart.summary()))).children(chart.teams.iter().enumerate().map(team))
}

fn draw_seat(ui: &Ui, seat: &Seat) -> impl IntoElement + use<> {
    let hover = hover_fill(ui);
    let icon = if seat.is_human { Icon::User } else { Icon::Bot };
    let status = tone_color(ui, seat.status_tone()).unwrap_or(ui.muted());
    row(6.)
        .id(SharedString::from(seat.id.clone()))
        .role(Role::ListItem)
        .aria_label(show(ui, &seat.label()))
        .flex_wrap()
        .px(px(6.))
        .py(px(3.))
        .rounded(px(3.))
        .hover(move |style| style.bg(hover))
        .child(div().flex_none().size(px(8.)).rounded_full().bg(status))
        .child(icon.draw(12., ui.foreground()))
        .child(name(ui, "id", seat.id.clone()))
        .child(note(ui, "role", show(ui, &seat.role)))
        .child(chip(ui, "tier", show(ui, &seat.tier)))
        .child(text("status", ui.text(seat.status_key())))
        .children(seat.is_on_demand.then(|| chip(ui, "on-demand", ui.text("orgOnDemand"))))
        .children(seat.is_background.then(|| chip(ui, "background", ui.text("orgBackground"))))
        .child(spacer())
        .children(seat.ticket_id.as_ref().map(|ticket| open_link(ui, "ticket", ticket)))
        .children(seat.model.as_ref().map(|model| mono(ui, "model", model.clone()).text_size(px(MONO)).text_color(ui.muted())))
}
