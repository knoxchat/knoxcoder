// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A recipe that answers or helps: what it did, or the card that asks before anything is written.

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, Window, div, px};
use knox_view::memory::recipes::Scope;
use knox_view::recipe_card::{RecipeCard, RecipeNotice};

use super::{Transcript, notices};
use crate::markdown::{Markdown, draw_markdown};
use crate::recipe_card::{self, Answers};
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, column};

const ROW: usize = usize::MAX / 8;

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
        let preview = card.preview.as_ref().map(|source| {
            let markdown = Markdown { key: "recipe", source, size: ui.size(), color: None, is_streaming: false, known: None };
            div().min_w_0().child(draw_markdown(ui, &mut keys, &markdown, cx)).into_any_element()
        });
        let answers = Answers { cancel_key: "recipeSkip", apply_icon: None, is_busy: false };
        let card = recipe_card::draw_recipe_card(ui, card, &mut self.slots, preview, answers, window, cx);
        div().px(px(12.)).py(px(8.)).child(card).into_any_element()
    }
}
