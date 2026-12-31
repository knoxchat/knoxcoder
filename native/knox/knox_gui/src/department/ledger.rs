// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What each epic, seat and model spent (`gui/widget/org/ledger.ts`, ORG-047).

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Axis, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use knox_view::org::ledger::{COLUMNS, Ledger, Session, Table};

use super::kit::{MONO, SIZE, edge, empty, mono, note, open_link, section, show, status, text};
use super::stack::{Heights, Stack};
use crate::look::Look;
use crate::ui::Ui;
use crate::widgets::{Scroll, column, label, row};

/// Of the numbers in a table.
const NUMBER: f32 = 76.;
const FIRST: f32 = 120.;

pub(super) fn draw(ui: &Ui, heights: &Heights, scroll: &Scroll, window: &mut Window, cx: &mut App) -> Div {
    let Some(ledger) = ui.state.org.ledger.clone() else {
        return empty(ui, None, None).child(status(ui, ui.text("orgLoading")));
    };
    let total = |(key, value): &(&'static str, String)| {
        let name = ui.text(key);
        let value = text("value", value.clone()).text_size(px(SIZE * 1.3)).font_weight(FontWeight::SEMIBOLD);
        column(0.).id(*key).role(Role::Group).aria_label(name.clone()).child(value).child(note(ui, "name", name))
    };
    let totals = div().id("totals").flex().flex_wrap().gap(px(16.)).children(ledger.totals.iter().map(total));
    let page = column(8.).w_full().pr(px(8.)).pb(px(8.)).child(totals);
    let page = if ledger.is_empty {
        page.child(note(ui, "empty", ui.text("orgLedgerEmpty")))
    } else {
        let tables: Vec<_> = (0..ledger.tables.len()).map(|index| draw_table(ui, heights, &ledger, index, window, cx)).collect();
        let of = ledger.clone();
        let count = ledger.recent.len();
        let recent = (count > 0).then(|| {
            let rows = Stack::numbered(ui, heights, "recent", count, 21., move |index, ui| draw_session(ui, index, &of.recent[index]));
            section("recent", ui.text("orgRecentSessions")).child(div().id("sessions").role(Role::List).w_full().child(rows))
        });
        page.children(tables).children(recent)
    };
    scroll.draw(ui, "ledger", page).size_full()
}

/// The table `index` of the ledger. It goes on to the side where the page is narrow.
fn draw_table(ui: &Ui, heights: &Heights, ledger: &Arc<Ledger>, index: usize, window: &mut Window, cx: &mut App) -> impl IntoElement + use<> {
    let table = &ledger.tables[index];
    let title = ui.text(table.title_key);
    let names = std::iter::once(table.key_label).chain(COLUMNS).map(|key| ui.text(key)).collect();
    let longest = table.rows.iter().map(|row| row.key.chars().count()).max().unwrap_or(0);
    let sheet = Sheet::new(table.title_key, title.clone(), names, FIRST.max(longest as f32 * 7.5 + 12.));
    let (of, widths) = (ledger.clone(), sheet.widths.clone());
    let rows = Stack::numbered(ui, heights, table.title_key, table.rows.len(), 22., move |row, ui| draw_row(ui, &of.tables[index], &widths, row));
    section(table.title_key, title).child(sheet.draw(ui, rows, window, cx))
}

/// A table of numbers. `rows` are of [`Widths::row`], in `widths`.
pub(super) struct Sheet {
    id: &'static str,
    name: SharedString,
    columns: Vec<SharedString>,
    pub widths: Widths,
}

impl Sheet {
    pub fn new(id: &'static str, name: SharedString, columns: Vec<SharedString>, first: f32) -> Self {
        Self { widths: Widths::of(&columns, first), id, name, columns }
    }

    pub fn draw(self, ui: &Ui, rows: impl IntoElement, window: &mut Window, cx: &mut App) -> Div {
        let head = self.columns.into_iter().enumerate().map(|(index, name)| {
            let cell = self.widths.cell(index).id(("column", index)).role(Role::ColumnHeader).aria_label(name.clone());
            cell.font_weight(FontWeight::BOLD).child(label(name))
        });
        let head = table_row(ui).id("head").role(Role::Row).children(head);
        let least = self.widths.0.iter().sum::<f32>();
        let table = column(0.).id("table").role(Role::Table).aria_label(self.name).w_full().min_w(px(least)).text_size(px(MONO)).child(head).child(rows);
        let scroll = window.use_keyed_state(self.id, cx, |_, _| Scroll::default()).read(cx).clone();
        let area = scroll.area("across", Axis::Horizontal).w_full().pb(px(8.)).child(table).child(scroll.follow());
        div().relative().w_full().child(area).child(scroll.bar(ui, Axis::Horizontal))
    }
}

fn table_row(look: &Look) -> Div {
    div().flex().w_full().border_b_1().border_color(edge(look))
}

/// How wide the columns are. The first one also takes what the numbers leave.
#[derive(Clone)]
pub(super) struct Widths(Rc<[f32]>);

impl Widths {
    /// A heading stays in one line, also in Chinese.
    fn of(names: &[SharedString], first: f32) -> Self {
        let heading = |name: &SharedString| name.chars().map(|c| if c.is_ascii() { 8.5 } else { 13. }).sum::<f32>() + 12.;
        Self(names.iter().enumerate().map(|(index, name)| heading(name).max(if index == 0 { first } else { NUMBER })).collect())
    }

    fn cell(&self, index: usize) -> Div {
        let cell = div().px(px(6.)).py(px(2.)).min_w_0();
        let width = px(self.0.get(index).copied().unwrap_or(NUMBER));
        if index == 0 { cell.flex_1().min_w(width) } else { cell.flex_none().w(width).text_right() }
    }

    /// The name of the row, and its numbers.
    pub(super) fn row(&self, ui: &Ui, index: usize, name: &str, numbers: &[String], has_red: bool) -> Stateful<Div> {
        let head = self.cell(0).id("name").role(Role::RowHeader).aria_label(name.to_owned()).font(ui.code_font.clone()).font_weight(FontWeight::BOLD);
        let numbers = numbers.iter().enumerate().map(|(index, number)| {
            let is_red = has_red && index + 1 == numbers.len();
            let cell = self.cell(index + 1).id(("number", index)).role(Role::Cell).aria_label(number.clone());
            cell.when(is_red, |cell| cell.text_color(ui.error())).child(label(number.clone()))
        });
        table_row(ui).id(("row", index)).role(Role::Row).aria_label(name.to_owned()).child(head.child(label(name.to_owned()))).children(numbers)
    }
}

fn draw_row(ui: &Ui, table: &Table, widths: &Widths, index: usize) -> AnyElement {
    let row = &table.rows[index];
    widths.row(ui, index, &row.key, &row.cells, row.has_red).into_any_element()
}

fn draw_session(ui: &Ui, index: usize, session: &Session) -> AnyElement {
    row(6.)
        .id(("session", index))
        .role(Role::ListItem)
        .aria_label(format!("{} {}", session.at, session.seat))
        .flex_wrap()
        .py(px(1.))
        .text_size(px(SIZE * 0.9))
        .text_color(ui.muted())
        .child(note(ui, "at", session.at.clone()))
        .child(mono(ui, "seat", session.seat.clone()))
        .children(session.ticket_id.as_ref().map(|ticket| open_link(ui, "ticket", ticket)))
        .child(mono(ui, "model", session.model.clone()))
        .child(text("detail", show(ui, &session.detail)))
        .into_any_element()
}
