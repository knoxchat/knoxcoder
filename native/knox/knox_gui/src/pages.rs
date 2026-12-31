// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The smaller pages: statistics, errors of the configuration, a new model, and edits that wait in several files.

mod batch;
mod catalog;
mod models;
mod parts;
mod sign_in;
#[cfg(test)]
mod tests;

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, px, rgb};
use knox_view::settings::sorted_errors;
use knox_view::state::Route;

use crate::icons::Icon;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Said, column, row, scrolls};

#[derive(Default)]
pub struct Pages {
    pub(crate) models: models::ModelsView,
    pub(crate) batch: batch::BatchView,
}

impl Pages {
    /// Every page that is only one. The settings are a page of the overlays, which have most of their parts.
    pub fn draw(&mut self, ui: &Ui, route: Route, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        match route {
            Route::Stats => stats(ui),
            Route::ConfigError => errors(ui),
            Route::BatchDiff => self.batch.draw(ui, cx),
            _ => self.models.draw(ui, window, cx),
        }
    }

    /// The part of the settings that adds a model.
    pub fn draw_add_model_form(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        self.models.draw_form(ui, window, cx)
    }
}

/// The provider counts tokens and money, so that there is nothing to show but this.
fn stats(ui: &Ui) -> AnyElement {
    let text = ui.text("tokenUsageKnoxChatBilling");
    let text = div().said("billing", text.clone()).w_full().max_w(px(576.)).mx_auto().p(px(24.)).text_size(px(13.)).opacity(0.8).child(text);
    parts::page("stats").child(parts::header(ui, "tokenUsageDashboard", Route::Chat)).child(parts::body(scrolls(ui, "body")).child(text)).into_any_element()
}

fn errors(ui: &Ui) -> AnyElement {
    let card = |fill: u32, color: u32, icon: Icon| {
        let icon = icon.draw(20., rgb(color));
        row(8.).items_start().p(px(16.)).rounded(px(6.)).bg(rgb(fill)).text_color(rgb(color)).child(icon)
    };
    let errors = sorted_errors(&ui.state.settings.errors);
    let hint = ui.text("pleaseResolveConfigErrors");
    let cards: Vec<_> = if errors.is_empty() {
        let text = ui.text("noConfigErrorsFound");
        vec![card(0xdcfce7, 0x15803d, Icon::CircleCheck).id("ok").role(Role::Status).aria_label(text.clone()).child(text)]
    } else {
        let error = |(index, error): (usize, &&knox_types::ConfigValidationError)| {
            let (kind, fill, color) = if error.fatal { ("fatalError", 0xfee2e2, 0x991b1b) } else { ("warning", 0xfef9c3, 0x854d0e) };
            let kind = ui.text(kind);
            let text = div().flex_1().min_w_0().child(div().font_weight(gpui::FontWeight::BOLD).child(kind.clone())).child(error.message.clone());
            card(fill, color, Icon::AlertTriangle).id(("error", index)).role(Role::Alert).aria_label(format!("{kind} {}", error.message)).child(text)
        };
        errors.iter().enumerate().map(error).collect()
    };
    let hint = (!errors.is_empty()).then(|| div().said("hint", hint.clone()).child(hint));
    let body = parts::body(scrolls(ui, "body")).text_size(px(13.)).children(hint).child(column(8.).children(cards));
    parts::page("config-errors").child(parts::header(ui, "configErrors", Route::Chat)).child(body).into_any_element()
}
