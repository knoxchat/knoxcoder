// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What waits for the user as the CEO: decisions, designs, budgets, reviews and landed tickets (`gui/widget/org/inbox.ts`, ORG-043, ORG-145).

use gpui::{Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window, div, px};
use knox_view::org::Look;
use knox_view::org::board::Board;
use knox_view::org::inbox::InboxItem;

use super::fields::{FieldId, Fields, Shown, item_key};
use super::kit::{button, chip, edge, empty, line, name, note, open_link, press_button, show, text};
use crate::field::FieldOptions;
use crate::icons::Icon;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{column, row, spacer};

pub(super) fn draw(ui: &Ui, board: &Board, fields: &mut Fields, window: &mut Window, cx: &mut Context<KnoxView>) -> Div {
    fields.keep_answers(&board.inbox);
    if board.inbox.is_empty() {
        return empty(ui, Some(ui.text("orgInboxEmpty")), None);
    }
    let items: Vec<_> = board.inbox.iter().map(|item| draw_item(ui, item, fields, window, cx)).collect();
    let name = ui.text_with("orgInboxCount", &[("count", &board.inbox.len())]);
    div().w_full().child(column(8.).id("items").role(Role::List).aria_label(name).w_full().pr(px(8.)).children(items))
}

fn draw_item(ui: &Ui, item: &InboxItem, fields: &mut Fields, window: &mut Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
    let id = item_key(item);
    let head = line()
        .w_full()
        .children(Icon::lucide(item.kind.icon()).map(|icon| icon.draw(14., ui.foreground())))
        .child(chip(ui, "kind", ui.text(item.kind.label_key())))
        .child(name(ui, "id", item.id.clone()))
        .child(note(ui, "from", show(ui, &item.from)))
        .child(spacer())
        .children(item.deadline.as_ref().map(|deadline| note(ui, "deadline", show(ui, deadline))));
    let blocking = (!item.blocking.is_empty()).then(|| {
        let links = item.blocking.iter().enumerate().map(|(index, ticket)| open_link(ui, ("blocking", index), ticket));
        row(4.).flex_wrap().child(note(ui, "blocks", ui.text("orgBlocking"))).children(links)
    });
    let buttons = item.buttons.iter().enumerate().map(|(index, shown)| press_button(ui, index, shown));
    let buttons = (!item.buttons.is_empty()).then(|| line().children(buttons));
    let words = item.words.map(|words| {
        let field = FieldId::Answer(id.clone());
        let name = ui.text(words.placeholder_key);
        let shown = Shown { options: FieldOptions::line(name.clone()), placeholder: name.clone(), name, value: None };
        let input = fields.draw(ui, &field, shown, window, cx);
        let send = button(ui, "send", Look::Plain).label(ui.text(words.button_key)).disabled(ui.state.org.is_busy);
        let send = send.on_click(ui.change(move |view, _, cx| view.send_department_text(&field, cx)));
        row(6.).items_start().w_full().child(div().flex_1().min_w_0().child(input)).child(send)
    });
    column(6.)
        .id(SharedString::from(id))
        .role(Role::ListItem)
        .aria_label(item.title.clone())
        .w_full()
        .p(px(8.))
        .rounded(px(4.))
        .border_1()
        .border_color(edge(ui))
        .child(head)
        .child(text("title", item.title.clone()).font_weight(FontWeight::SEMIBOLD))
        .children(blocking)
        .children(buttons)
        .children(words)
}
