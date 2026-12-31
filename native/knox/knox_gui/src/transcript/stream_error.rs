// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The dialog that says why a turn failed, and what the user can do.

use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, px};
use knox_view::state::Overlay;
use knox_view::stream_error::ErrorKind;

use super::Transcript;
use crate::rich_text::{Keys, selectable};
use crate::ui::Ui;
use crate::widgets::{Button, ButtonKind, Said, dialog};

/// After all messages, so that a selection in the dialog is not one in the chat.
const ROW: usize = usize::MAX / 2;

impl Transcript {
    /// What stands above the whole view, the composer included.
    pub fn draw_over(&self, ui: &Ui) -> Option<AnyElement> {
        let error = ui.state.chat.stream_error.as_ref()?;
        let title: SharedString = match error.status_code {
            Some(code) => format!("{code} {}", ui.text("error")).into(),
            None => ui.text("error"),
        };
        let close = ui.act::<()>(|controller| controller.clear_error());
        let mut card = dialog(ui, "stream-error", move |window, cx| close(&(), window, cx)).title(title);
        if !error.message.is_empty() {
            let size = ui.size() * 0.9;
            let font = ui.code_font.clone();
            let text = selectable(Keys::of_row(ROW).next(), &error.message, font, size, (size * 1.4).round(), ui.foreground(), &ui.selection);
            let text = div().id("message").max_h(px(160.)).overflow_y_scroll().p(px(8.)).child(text);
            card = card.child(div().w_full().border_1().border_color(ui.border()).rounded(px(8.)).child(text));
        }
        let paragraph = |id: &'static str, text: SharedString| div().mt(px(8.)).text_size(px(12.)).child(text.clone()).said(id, text);
        if let Some(key) = error.hint_key() {
            card = card.child(paragraph("hint", ui.text(key)));
        }
        let cost = ui.text_with("errorSessionCost", &[("cost", &error.cost_label()), ("tokens", &error.tokens)]);
        card = card.child(paragraph("cost", cost).text_color(ui.muted()));
        let plain = |id: &'static str, key: &str| Button::new(ui, id).kind(ButtonKind::Outlined).label(ui.text(key));
        let report = error.diagnostic();
        card = card.button(plain("copy", "errorCopyDiagnostic").on_click(ui.act(move |controller| controller.copy_text(&report))));
        let kind = error.kind;
        if matches!(kind, ErrorKind::Unauthorized | ErrorKind::NotFound | ErrorKind::RateLimit | ErrorKind::Quota) {
            card = card.button(plain("settings", "errorOpenSettings").on_click(open(ui, Overlay::Settings)));
        }
        if ui.state.models.models.len() > 1 && kind != ErrorKind::Unauthorized {
            card = card.button(plain("models", "errorSwitchModel").on_click(open(ui, Overlay::Models)));
        }
        card = card.button(plain("dismiss", "close").on_click(ui.act(|controller| controller.clear_error())));
        if !matches!(kind, ErrorKind::Unauthorized | ErrorKind::NotFound) {
            let retry = Button::new(ui, "retry").kind(ButtonKind::Filled).label(ui.text("errorRetry"));
            card = card.button(retry.on_click(ui.act(|controller| {
                controller.clear_error();
                controller.continue_reply();
            })));
        }
        Some(card.into_any_element())
    }
}

fn open(ui: &Ui, overlay: Overlay) -> impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static {
    let is_open = ui.state.overlay == Some(overlay);
    ui.act(move |controller| {
        controller.clear_error();
        if !is_open {
            controller.toggle_overlay(Some(overlay));
        }
    })
}
