// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The user's own commands, and the form for one of them.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, Div, Focusable, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    deferred, div, px,
};
use knox_types::SlashCommandDescription;
use knox_view::controller::Controller;
use knox_view::input::slash::is_bookmarked;
use knox_view::settings::sorted_prompts;
use knox_view::state::settings::PromptDraft;

use super::parts::Input;
use super::wide_button;
use crate::field::{FieldEvent, FieldOptions, FieldStyle};
use crate::icons::Icon;
use crate::look::tooltip;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, column, dialog, input_box, label, row, shrinks_first};

pub fn draw(ui: &Ui) -> Div {
    let settings = &ui.state.settings;
    let prompts = sorted_prompts(&settings.slash_commands, &settings.bookmarked_commands);
    let rows: Vec<_> = prompts.into_iter().enumerate().map(|(index, prompt)| draw_prompt(ui, index, prompt)).collect();
    let add = wide_button(ui, "add", Icon::Plus, ui.text("addPrompt"))
        .on_click(ui.act(|controller| controller.store.update(|state| state.settings.prompt_draft = Some(PromptDraft::default()))));
    let list = div().id("prompts").role(Role::List).aria_label(ui.text("prompts")).flex().flex_col().gap(px(4.)).children(rows);
    column(8.).child(list).child(row(0.).justify_center().child(add))
}

fn draw_prompt(ui: &Ui, index: usize, prompt: &SlashCommandDescription) -> impl IntoElement + use<> {
    let is_marked = is_bookmarked(&ui.state.settings.bookmarked_commands, &prompt.name);
    let edit = {
        let draft = PromptDraft::of(prompt);
        ui.act(move |controller| controller.store.update(|state| state.settings.prompt_draft = Some(draft.clone())))
    };
    let mark = {
        let name = prompt.name.clone();
        ui.act(move |controller| controller.toggle_bookmark(&name))
    };
    let name_of = |key: &str| format!("{}: {}", ui.text(key), prompt.name);
    let bookmark = if is_marked { "slashUnbookmark" } else { "slashBookmark" };
    let color = if is_marked { ui.accent() } else { ui.muted() };
    row(8.)
        .id(("prompt", index))
        .role(Role::ListItem)
        .aria_label(format!("{}, {}", prompt.name, prompt.description))
        .text_size(px(ui.size() - 3.))
        .child(
            row(8.)
                .flex_1()
                .child(label(prompt.name.clone()).flex_none().max_w_full().text_color(ui.accent()))
                .child(shrinks_first(prompt.description.clone()).id("about").tooltip(tooltip(prompt.description.clone())).text_color(ui.muted())),
        )
        .child(Button::new(ui, "edit").color(ui.muted()).icon(Icon::SquarePen, 12.).title(ui.text("edit")).name(name_of("edit")).on_click(edit))
        .child(
            Button::new(ui, "bookmark")
                .color(color)
                .selected(is_marked)
                .icon(Icon::Bookmark, 12.)
                .title(ui.text(bookmark))
                .name(name_of(bookmark))
                .on_click(mark),
        )
}

/// `false`: no form was open.
pub fn close(controller: &Arc<Controller>) -> bool {
    let mut was_open = false;
    controller.store.update_if(|state| {
        was_open = state.settings.prompt_draft.take().is_some();
        was_open
    });
    was_open
}

/// The fields while the form is open. What is typed goes to the draft in the state.
pub struct PromptForm {
    /// The command that the fields are of.
    editing: Option<String>,
    name: Input,
    description: Input,
    content: Input,
}

fn save(controller: &Arc<Controller>) {
    if controller.store.read(|state| state.settings.prompt_draft.as_ref().is_some_and(PromptDraft::is_valid)) {
        controller.save_prompt();
    }
}

impl PromptForm {
    fn new(ui: &Ui, draft: &PromptDraft, window: &mut Window, cx: &mut Context<KnoxView>) -> Self {
        let mut input = |options: FieldOptions, text: &str, set: fn(&mut PromptDraft, &str)| {
            Input::new(options, ui, text, window, cx, move |view, text, event, _, _| match event {
                FieldEvent::Changed => view.controller().store.update(|state| {
                    if let Some(draft) = &mut state.settings.prompt_draft {
                        set(draft, text);
                    }
                }),
                FieldEvent::Enter => save(view.controller()),
                FieldEvent::Escape => _ = close(view.controller()),
                _ => {}
            })
        };
        let form = Self {
            editing: draft.editing.clone(),
            name: input(FieldOptions::line(ui.text("commandName")), &draft.name, |draft, text| draft.name = text.into()),
            description: input(FieldOptions::line(ui.text("description")), &draft.description, |draft, text| draft.description = text.into()),
            content: input(FieldOptions::lines(ui.text("promptContent"), (6, 14)), &draft.content, |draft, text| draft.content = text.into()),
        };
        let first = form.name.field.focus_handle(cx);
        // After the dialog took the focus.
        window.defer(cx, move |window, cx| window.focus(&first, cx));
        form
    }

    pub fn draw(form: &mut Option<Self>, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let Some(draft) = &ui.state.settings.prompt_draft else {
            *form = None;
            return None;
        };
        if form.as_ref().is_some_and(|form| form.editing != draft.editing) {
            *form = None;
        }
        let form = form.get_or_insert_with(|| Self::new(ui, draft, window, cx));
        let is_new = draft.editing.is_none();
        let title = ui.text(if is_new { "addPrompt" } else { "editPrompt" });
        let help = ui.text("promptsCanBeUsed");
        let fields = [
            form.name.draw(ui, "commandName", "commandNameTooltip", "/command-name".into(), window, cx),
            form.description.draw(ui, "description", "descriptionTooltip", ui.text("description"), window, cx),
            form.content.draw(ui, "promptContent", "promptContentTooltip", ui.text("promptPlaceholder"), window, cx),
        ];
        let save = Button::new(ui, "save").kind(ButtonKind::Filled).label(ui.text(if is_new { "add" } else { "update" })).disabled(!draft.is_valid());
        let controller = ui.controller.clone();
        let dialog = dialog(ui, "prompt-dialog", move |_, _: &mut App| _ = close(&controller))
            .title(title)
            .child(div().said("help", help.clone()).text_size(px(12.)).text_color(ui.muted()).child(help));
        let dialog = fields.into_iter().fold(dialog, |dialog, field| dialog.child(field));
        let dialog = dialog
            .button(Button::new(ui, "cancel").kind(ButtonKind::Outlined).label(ui.text("cancel")).on_click(ui.act(|controller| _ = close(controller))))
            .button(save.on_click(ui.act(|controller| self::save(controller))));
        Some(deferred(dialog).with_priority(3).into_any_element())
    }
}

impl Input {
    /// With its label, and a hint about what belongs in it.
    fn draw(&self, ui: &Ui, name: &str, hint: &str, placeholder: SharedString, window: &Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        self.update(FieldStyle::of(&ui.look, 13.), ui.text(name), placeholder, cx);
        let hint = ui.text(hint);
        let info = div().said("info", hint.clone()).tooltip(tooltip(hint)).child(Icon::Info.draw(14., ui.muted()));
        column(4.).id(SharedString::from(name.to_owned())).child(row(6.).text_size(px(12.)).child(ui.text(name)).child(info)).child(input_box(
            ui,
            &self.field,
            window,
            cx,
        ))
    }
}
