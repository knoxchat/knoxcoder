// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The text fields of the Department. A setting that was typed is kept in `knox_view`'s state, an answer or a comment only here.

use std::collections::HashMap;

use futures::channel::oneshot;
use gpui::{App, AppContext, Context, Entity, IntoElement, SharedString, Styled, Subscription, Window, px};
use knox_view::org::detail::Detail;
use knox_view::org::inbox::InboxItem;
use knox_view::org::settings::Field;

use super::kit::SIZE;
use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{input_box, reveals};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum FieldId {
    /// Of an item of the inbox, by its [`item_key`].
    Answer(String),
    /// On a ticket.
    Comment(String),
    Setting(Field),
}

/// Two seats can review the same change, and a change can get another head: what was typed is for one seat and one head (contract I-5).
pub(super) fn item_key(item: &InboxItem) -> String {
    format!("{} {:?}", item.id, item.buttons.first().map(|button| &button.press))
}

#[derive(Default)]
pub(super) struct Fields {
    fields: HashMap<FieldId, (Entity<TextField>, Subscription)>,
}

/// What a field shows.
pub(super) struct Shown<'a> {
    pub name: SharedString,
    pub placeholder: SharedString,
    /// `None` when nobody but the field knows its text.
    pub value: Option<&'a str>,
    pub options: FieldOptions,
}

impl Fields {
    pub(super) fn draw(&mut self, ui: &Ui, id: &FieldId, shown: Shown, window: &mut Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let Shown { name, placeholder, value, options } = shown;
        let style = FieldStyle::of(ui, SIZE);
        let (field, _) = self.fields.entry(id.clone()).or_insert_with(|| {
            let field = cx.new(|cx| TextField::new(options, style.clone(), window, cx));
            let own = id.clone();
            let events = cx.subscribe_in(&field, window, move |view, _, event, window, cx| view.department_field(&own, *event, window, cx));
            (field, events)
        });
        let field = field.clone();
        field.update(cx, |field, cx| {
            field.options.label = name;
            field.set_placeholder(placeholder, cx);
            field.set_style(style, cx);
            if let Some(value) = value.filter(|_| !field.is_composing()) {
                field.set_text(value, cx);
            }
        });
        reveals(input_box(ui, &field, window, cx).px(px(6.)).py(px(2.)).rounded(px(3.)))
    }

    /// Without the answers to what is not asked any more.
    pub(super) fn keep_answers(&mut self, asked: &[InboxItem]) {
        self.fields.retain(|id, _| !matches!(id, FieldId::Answer(key) if !asked.iter().any(|item| item_key(item) == *key)));
    }

    fn text(&self, id: &FieldId, cx: &App) -> Option<String> {
        self.fields.get(id).map(|(field, _)| field.read(cx).text().to_owned())
    }
}

impl KnoxView {
    fn department_field(&mut self, id: &FieldId, event: FieldEvent, window: &mut Window, cx: &mut Context<Self>) {
        let controller = self.controller().clone();
        match (id, event) {
            (FieldId::Comment(_), FieldEvent::Escape) => controller.close_org_artifact(),
            (_, FieldEvent::Escape) => self.escape(window, cx),
            (FieldId::Answer(_) | FieldId::Comment(_), FieldEvent::Enter) => self.send_department_text(id, cx),
            (FieldId::Setting(field), FieldEvent::Changed) => {
                let text = self.department.fields.text(id, cx).unwrap_or_default();
                controller.type_org_setting(*field, &text);
            }
            (FieldId::Setting(field), FieldEvent::Enter) => controller.enter_org_setting(*field),
            (FieldId::Setting(field), FieldEvent::Blurred) => self.department.settings.leave(&controller, *field),
            _ => {}
        }
        cx.notify();
    }

    /// Sends the answer or the comment. When it is refused, it stays in its field.
    pub(super) fn send_department_text(&mut self, id: &FieldId, cx: &mut Context<Self>) {
        let Some(text) = self.department.fields.text(id, cx) else { return };
        let controller = self.controller().clone();
        let action = controller.store.read(|state| match id {
            FieldId::Answer(key) => state.org.board.as_ref()?.inbox.iter().find(|item| item_key(item) == *key)?.answer(&text),
            FieldId::Comment(ticket) => match state.org.detail.as_deref()? {
                Detail::Ticket(shown) if shown.id == *ticket => shown.comment(&text),
                _ => None,
            },
            FieldId::Setting(_) => None,
        });
        let Some(action) = action else { return };
        let (tell, answer) = oneshot::channel();
        // An error means that the view has closed.
        controller.run(|this| async move { _ = tell.send(this.run_org_action(action).await) });
        let id = id.clone();
        cx.spawn(async move |view, cx| {
            if answer.await != Ok(true) {
                return;
            }
            _ = view.update(cx, |view, cx| {
                let field = view.department.fields.fields.get(&id).map(|(field, _)| field.clone());
                // Typed on meanwhile: the newer text stays.
                if let Some(field) = field.filter(|field| field.read(cx).text() == text) {
                    field.update(cx, |field, cx| field.set_text("", cx));
                }
            });
        })
        .detach();
    }
}
