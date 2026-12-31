// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A recipe that answers or helps: what it did, or the card that asks before anything is written.

use gpui::{
    AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Window, div, px, rgb,
};
use knox_types::protocol::turn::RecipeSlotPrompt;
use knox_view::controller::RecipeChoice;
use knox_view::memory::recipes::Scope;
use knox_view::recipe_card::{RecipeCard, RecipeNotice};

use super::{Transcript, notices};
use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::look::fade;
use crate::markdown::{Markdown, draw_markdown};
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, check, column, input_box, row};

const ROW: usize = usize::MAX / 8;

/// The field of a value that a recipe needs, by the recipe and the name of the value.
pub type Slot = (Entity<TextField>, Subscription);

impl Transcript {
    /// What the state says about the recipe of the turn, here and in the Recipes tab.
    pub fn draw_recipe(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let Some(recipe) = &ui.state.recipes.current else { return div().into_any_element() };
        let notice = RecipeNotice::new(recipe).map(|notice| {
            let mut buttons = Vec::new();
            if let Some(id) = notice.undo {
                let id = id.to_owned();
                buttons
                    .push(Button::new(ui, "undo").label(ui.text("recipeUndo")).on_click(ui.act(move |controller| controller.restore_checkpoint(&id, false))));
            }
            if notice.can_promote {
                let promote = |id: &'static str, scope: Scope| {
                    Button::new(ui, id).label(ui.text(id)).on_click(ui.act(move |controller| {
                        controller.run(|this| async move { this.promote_recipe(None, scope).await });
                    }))
                };
                buttons.push(promote("recipePromoteProject", Scope::Project));
                buttons.push(promote("recipePromoteGlobal", Scope::Global));
            }
            let mut text = notice.text.show(ui.language);
            for more in [notice.what_if.map(|text| text.show(ui.language)), recipe.skill_result.clone()].into_iter().flatten() {
                text = format!("{text}\n{more}");
            }
            notices::banner(ui, "recipe-notice", text, buttons)
        });
        let card = RecipeCard::new(recipe).map(|card| self.draw_recipe_card(ui, &card, window, cx));
        column(0.).w_full().pb(px(8.)).children(notice).children(card).into_any_element()
    }

    fn draw_recipe_card(&mut self, ui: &Ui, card: &RecipeCard, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let mut keys = Keys::of_row(ROW);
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
        let slots: Vec<_> = card.slots.iter().map(|slot| self.draw_slot(ui, slot, window, cx)).collect();
        let preview = card.preview.as_ref().map(|source| {
            let markdown = Markdown { key: "recipe", source, size: ui.size(), color: None, is_streaming: false, known: None };
            div().min_w_0().child(draw_markdown(ui, &mut keys, &markdown, cx))
        });
        let apply = Button::new(ui, "apply")
            .kind(ButtonKind::Filled)
            .label(ui.text("recipeApply"))
            .disabled(!card.is_ready)
            .on_click(ui.act(|controller| controller.answer_recipe(RecipeChoice::Apply)));
        let skip = Button::new(ui, "skip")
            .kind(ButtonKind::Outlined)
            .label(ui.text("recipeSkip"))
            .on_click(ui.act(|controller| controller.answer_recipe(RecipeChoice::Skip)));
        let teal = rgb(0x159994);
        let card = column(8.)
            .id("recipe")
            .role(Role::Group)
            .aria_label(title.clone())
            .px(px(12.))
            .py(px(10.))
            .rounded(px(10.))
            .border_1()
            .border_color(ui.accent())
            .bg(fade(teal, 0.08))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(muted(ui.text("recipePreviewLatency")))
            .children(steps)
            .children(card.files_key.map(|key| muted(ui.text(key))))
            .children(files)
            .children((!slots.is_empty()).then(|| muted(ui.text("recipeSlotsNeedValues"))))
            .children(slots)
            .children(preview)
            .child(row(8.).flex_wrap().child(apply).child(skip));
        div().px(px(12.)).py(px(8.)).child(card).into_any_element()
    }

    fn draw_slot(&mut self, ui: &Ui, slot: &RecipeSlotPrompt, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let style = FieldStyle::of(&ui.look, ui.size());
        let value = slot.value.clone().unwrap_or_default();
        let field = match self.slots.get(&slot.name) {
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
                self.slots.insert(slot.name.clone(), (field.clone(), changes));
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
}
