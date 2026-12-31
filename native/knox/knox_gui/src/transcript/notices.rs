// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the chat says above and below its messages.

use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, div, px};
use knox_types::PermissionMode;
use knox_view::activity::LoadingPattern;

use crate::look::fade;
use crate::ui::Ui;
use crate::widgets::{Button, WhenContrast, column, loading, row};

/// A line with what the user can do about it.
pub fn banner(ui: &Ui, id: &'static str, text: impl Into<SharedString>, buttons: Vec<Button>) -> Stateful<gpui::Div> {
    let text = text.into();
    div()
        .flex()
        .flex_wrap()
        .items_start()
        .justify_between()
        .gap(px(8.))
        .mx(px(12.))
        .my(px(4.))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(4.))
        .bg(fade(ui.primary(), 0.12))
        .text_size(px(12.))
        .when_contrast(ui)
        .id(id)
        .role(Role::Status)
        .aria_label(text.clone())
        .child(div().flex_1().min_w(px(140.)).child(text))
        .child(row(4.).flex_none().flex_wrap().max_w_full().children(buttons))
}

/// Above the messages.
pub fn draw(ui: &Ui) -> Option<AnyElement> {
    let (state, chat) = (&ui.state, &ui.state.chat);
    let is_empty = chat.history.is_empty();
    let mut shown: Vec<AnyElement> = Vec::new();
    if chat.is_loading {
        let row = loading(ui, "loading-chat", ui.text("loadingConversation"), LoadingPattern::Drive, None);
        shown.push(div().px(px(12.)).py(px(8.)).child(row).into_any_element());
    }
    if chat.is_large {
        let hide = Button::new(ui, "hide").label(ui.text("hide")).on_click(ui.act(|controller| controller.store.update(|state| state.chat.is_large = false)));
        shown.push(banner(ui, "large", ui.text("largeSessionBanner"), vec![hide]).into_any_element());
    }
    if is_empty && chat.permission_mode == PermissionMode::FullAuto && !chat.permission_notice_dismissed {
        let dismiss = |state: &mut knox_view::state::State| state.chat.permission_notice_dismissed = true;
        let keep = Button::new(ui, "keep").label(ui.text("permissionNoticeKeep")).on_click(ui.act(move |controller| controller.store.update(dismiss)));
        let edits = Button::new(ui, "edits").label(ui.text("permissionNoticeEdits")).on_click(ui.act(move |controller| {
            controller.set_permission_mode(PermissionMode::AcceptEdits);
            controller.store.update(dismiss);
        }));
        shown.push(banner(ui, "permission", ui.text("permissionNoticeTitle"), vec![keep, edits]).into_any_element());
    }
    if is_empty && !chat.memory_notice_dismissed {
        let ok = Button::new(ui, "ok")
            .label(ui.text("memoryNoticeOk"))
            .on_click(ui.act(|controller| controller.store.update(|state| state.chat.memory_notice_dismissed = true)));
        shown.push(banner(ui, "memory", ui.text("memoryNoticeTitle"), vec![ok]).into_any_element());
    }
    if is_empty && state.models.models.is_empty() && !chat.is_streaming {
        let add = |id: &'static str| Button::new(ui, id).label(ui.text(id)).on_click(ui.act(|controller| controller.open_add_model()));
        shown.push(banner(ui, "no-model", ui.text("firstRunNoModel"), vec![add("addModel"), add("signInKnoxStudio")]).into_any_element());
    }
    (!shown.is_empty()).then(|| column(0.).flex_none().children(shown).into_any_element())
}

pub fn draw_retry(ui: &Ui) -> AnyElement {
    let Some(retry) = ui.state.chat.stream_retry else { return div().into_any_element() };
    let mut text = format!("{} ({}/{})", ui.text("retryingStream"), retry.attempt, retry.max_attempts);
    if retry.using_fallback {
        text = format!("{text}, {}", ui.text("retryingStreamFallback"));
    }
    banner(ui, "retry", text, Vec::new()).into_any_element()
}
