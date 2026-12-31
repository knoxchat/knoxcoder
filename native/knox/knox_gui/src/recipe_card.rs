// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The card that asks before a recipe writes anything, in the chat and on the Memory page.

use std::collections::HashMap;

use gpui::{
    AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window, div, px, rgb,
};
use knox_types::protocol::turn::RecipeSlotPrompt;
use knox_view::controller::RecipeChoice;
use knox_view::recipe_card::RecipeCard;

use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::icons::Icon;
use crate::look::fade;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, check, column, input_box, row};

/// The fields of the values that a recipe needs, by their names.
pub(crate) type Slots = HashMap<String, (Entity<TextField>, Subscription)>;

/// What differs between the places that show the card.
pub(crate) struct Answers {
    /// Of the button that does nothing.
    pub cancel_key: &'static str,
    pub apply_icon: Option<Icon>,
    /// Something else runs, so that neither can be chosen.
    pub is_busy: bool,
}

/// `preview`: what the recipe would change, already drawn.
pub(crate) fn draw_recipe_card(
    ui: &Ui,
    card: &RecipeCard,
    slots: &mut Slots,
    preview: Option<AnyElement>,
    answers: Answers,
    window: &mut Window,
    cx: &mut Context<KnoxView>,
) -> AnyElement {
    let Answers { cancel_key, apply_icon, is_busy } = answers;
    let muted = |text: SharedString| div().text_size(px(12.)).text_color(ui.muted()).child(text.clone()).said(text.clone(), text);
    let title: SharedString = card.title.show(ui.language).into();
    let steps = card.steps.iter().map(|step| step.show(ui.language)).map(|step| div().pl(px(8.)).child(step.clone()).said(step.clone(), step));
    let files = card.files.iter().enumerate().map(|(index, file)| {
        let name: SharedString = file.label(ui.language).into();
        let is_on = file.is_included;
        check(ui, ("file", index), name.clone(), is_on, false)
            .on_click(ui.act(move |controller| controller.include_recipe_file(index, !is_on)))
            .child(div().min_w_0().child(name))
    });
    let files: Vec<_> = files.collect();
    let slots: Vec<_> = card.slots.iter().map(|slot| draw_slot(ui, slot, slots, window, cx)).collect();
    let apply = Button::new(ui, "apply").kind(ButtonKind::Filled).label(ui.text("recipeApply")).disabled(!card.is_ready || is_busy);
    let apply = if let Some(icon) = apply_icon { apply.icon(icon, 12.) } else { apply };
    let apply = apply.on_click(ui.act(|controller| controller.answer_recipe(RecipeChoice::Apply)));
    let skip = Button::new(ui, "skip")
        .kind(ButtonKind::Outlined)
        .label(ui.text(cancel_key))
        .disabled(is_busy)
        .on_click(ui.act(|controller| controller.answer_recipe(RecipeChoice::Skip)));
    column(8.)
        .id("recipe")
        .role(Role::Group)
        .aria_label(title.clone())
        .px(px(12.))
        .py(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(ui.accent())
        .bg(fade(rgb(0x159994), 0.08))
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
        .child(muted(ui.text("recipePreviewLatency")))
        .children(steps)
        .children(card.files_key.map(|key| muted(ui.text(key))))
        .children(files)
        .children((!slots.is_empty()).then(|| muted(ui.text("recipeSlotsNeedValues"))))
        .children(slots)
        .children(preview)
        .child(row(8.).flex_wrap().child(apply).child(skip))
        .into_any_element()
}

fn draw_slot(ui: &Ui, slot: &RecipeSlotPrompt, slots: &mut Slots, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
    let style = FieldStyle::of(&ui.look, ui.size());
    let value = slot.value.clone().unwrap_or_default();
    let field = match slots.get(&slot.name) {
        Some((field, _)) => field.clone(),
        None => {
            let field = cx.new(|cx| TextField::new(FieldOptions::line(slot.name.clone()), style.clone(), window, cx));
            let name = slot.name.clone();
            let changes = cx.subscribe(&field, move |view: &mut KnoxView, field, event, cx| {
                if *event == FieldEvent::Changed {
                    let text = field.read(cx).text().to_owned();
                    view.controller().set_recipe_slot(&name, &text);
                }
            });
            slots.insert(slot.name.clone(), (field.clone(), changes));
            field
        }
    };
    let example = slot.examples.as_ref().and_then(|examples| examples.first()).cloned().unwrap_or_default();
    field.update(cx, |field, cx| {
        field.set_style(style, cx);
        field.set_placeholder(example.into(), cx);
        if field.text() != value {
            field.set_text(&value, cx);
        }
    });
    column(4.).child(SharedString::from(slot.name.clone())).child(input_box(&ui.look, &field, window, cx)).into_any_element()
}
