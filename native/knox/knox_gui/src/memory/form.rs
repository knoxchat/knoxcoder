// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The dialogs for memories: the form for a new or a changed one, which Remember in the chat opens too, and the question before some are deleted.

use gpui::{AnyElement, Context, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use knox_view::memory::format::category_label;

use super::Memory;
use super::fields::{FieldId, Holds};
use super::kit::{SMALL, Tone, banner, choice, note, pale, said, show};
use crate::icons::Icon;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, column, dialog, input_box};

impl Memory {
    /// The form, over the page that it was opened on.
    pub(crate) fn draw_form(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let Some(form) = ui.state.memory.form.as_ref() else {
            self.form = None;
            return None;
        };
        let is_opened = self.form.replace(form.kind) != Some(form.kind);
        let browser = &ui.state.memory.browser;
        let is_busy = browser.is_busy;
        let categories = form.categories().into_iter().map(|category| (category.to_owned(), show(ui, &category_label(category)))).collect();
        let category = choice(ui, "form-category", ui.text("memoryFieldCategory"), categories, &form.category, is_busy, |controller, category| {
            controller.change_memory_form(|form| form.category = category);
        });
        let mut text = |key: &'static str, id: FieldId, value: &str, window: &mut Window| {
            let field = self.fields.show(ui, id, Holds::new(ui.text(key), value).disabled(is_busy), window, cx);
            labelled(ui, ui.text(key), input_box(ui, &field, window, cx))
        };
        let title = text("memoryFieldTitle", FieldId::FormTitle, &form.title, window);
        let content = text("memoryFieldContent", FieldId::FormContent, &form.content, window);
        if is_opened {
            self.fields.focus(FieldId::FormTitle, window, cx);
        }
        let error = browser.error.as_ref().map(|error| banner(ui, "form-error", Icon::X, show(ui, error), Tone::Bad));
        let save = Button::new(ui, "save-memory").kind(ButtonKind::Filled).label(ui.text("memorySave")).disabled(is_busy || !form.can_save());
        let cancel = Button::new(ui, "cancel").kind(ButtonKind::Outlined).label(ui.text("cancel")).disabled(is_busy);
        let cancel = cancel.on_click(ui.act(|controller| controller.close_memory_form()));
        let controller = ui.controller.clone();
        let mut card = dialog(ui, "memory-form", move |_, _| controller.close_memory_form()).width(480.).title(ui.text(form.title_key()));
        if let Some(icon) = Icon::lucide(form.icon()) {
            card = card.icon(icon);
        }
        let fields = column(8.).children(error).child(labelled(ui, ui.text("memoryFieldCategory"), category)).child(title).child(content);
        let save = save.on_click(ui.act(|controller| {
            controller.run(|this| async move { this.save_memory_form().await });
        }));
        Some(card.child(fields).button(cancel).button(save).into_any_element())
    }

    pub(super) fn draw_deletion(&self, ui: &Ui) -> Option<AnyElement> {
        let browser = &ui.state.memory.browser;
        let [what, more] = browser.deleting.as_ref()?.lines();
        let cancel = Button::new(ui, "cancel").label(ui.text("cancel")).disabled(browser.is_busy);
        let delete = Button::new(ui, "delete").kind(ButtonKind::Danger).label(ui.text("deleteAction")).disabled(browser.is_busy);
        let controller = ui.controller.clone();
        let card = dialog(ui, "delete-memories", move |_, _| controller.cancel_memory_deletion())
            .width(384.)
            .icon(Icon::AlertTriangle)
            .title(ui.text("memoryConfirmDelete"))
            .child(said("what", show(ui, &what)).text_size(px(SMALL)).text_color(pale(ui, 0.8)))
            .child(note(ui, "more", show(ui, &more)))
            .button(cancel.kind(ButtonKind::Outlined).on_click(ui.act(|controller| controller.cancel_memory_deletion())))
            .button(delete.on_click(ui.act(|controller| {
                controller.run(|this| async move { this.delete_memories().await });
            })));
        Some(card.into_any_element())
    }
}

pub(super) fn labelled(ui: &Ui, name: SharedString, control: impl IntoElement) -> impl IntoElement {
    column(4.).w_full().text_size(px(SMALL)).child(div().text_color(pale(ui, 0.8)).child(name)).child(control)
}
