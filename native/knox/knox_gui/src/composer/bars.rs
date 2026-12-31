// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The rows around the composer: the tool that waits for permission, the messages that wait for the turn, what goes with the message, and
//! Accept and Reject.

use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, Role, Stateful, StatefulInteractiveElement, Styled, div, px};
use knox_view::chrome::{PendingDiffs, accept_reject_keys_for_width, accept_reject_shortcut, asks_permission, pending_diffs};
use knox_view::code_block::pending;
use knox_view::queue::of_session;
use knox_view::state::Route;
use knox_view::tools::names::find_tool;
use knox_view::tools::status::categorized_title;
use knox_view::transcript::current_tool_call;

use crate::attached;
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::widgets::{Button, column, label, row};

/// Deny, Always and Approve for the call that waits. It stays when the composer is hidden.
pub fn permission(ui: &Ui) -> Option<AnyElement> {
    let state = &ui.state;
    let call = current_tool_call(&state.chat.history).filter(|call| asks_permission(state, call))?;
    let title = categorized_title(&call.name, find_tool(&state.tools.tools, &call.name));
    let hint = ui.text_with("permissionForTool", &[("name", &title)]);
    let button = |id: &'static str, text: &str| -> Stateful<gpui::Div> {
        let line = ui.contrast_border().unwrap_or(fade(ui.foreground(), 0.2));
        let text = ui.text(text);
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(text.clone())
            .tab_index(0)
            .flex_1()
            .min_w_0()
            .min_h(px(32.))
            .px(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(line)
            .text_size(px(12.))
            .cursor_pointer()
            .focus_visible(|style| style.border_color(ui.primary()))
            .child(label(text))
    };
    let faint = fade(ui.foreground(), 0.07);
    let [denied, always, once] = std::array::from_fn(|_| call.id.clone());
    let buttons = row(8.)
        .id("permission")
        .role(Role::Group)
        .aria_label(hint.clone())
        .mx(px(8.))
        .mt(px(12.))
        .mb(px(8.))
        .child(button("deny", "deny").text_color(ui.muted()).hover(|style| style.bg(faint)).on_click(ui.act(move |controller| controller.deny_tool(&denied))))
        .child(
            button("always", "alwaysThisSession")
                .hover(|style| style.bg(faint))
                .tooltip(tooltip(ui.text("alwaysThisSessionHint")))
                .on_click(ui.act(move |controller| controller.approve_tool(&always, true))),
        )
        .child(
            button("approve", "approveOnce")
                .bg(ui.fill())
                .text_color(ui.on_fill())
                .hover(|style| style.opacity(0.88))
                .on_click(ui.act(move |controller| controller.approve_tool(&once, false))),
        );
    let hint =
        div().id("permission-hint").role(Role::Label).aria_label(hint.clone()).mx(px(8.)).mt(px(8.)).text_size(px(11.)).text_color(ui.muted()).child(hint);
    Some(column(4.).child(hint).child(buttons).into_any_element())
}

/// The messages that wait until the turn ends (K-042).
pub fn queue(ui: &Ui) -> Option<AnyElement> {
    let state = &ui.state;
    let mut queued = of_session(&state.chat.queue, &state.chat.session_id).peekable();
    queued.peek()?;
    let is_streaming = state.chat.is_streaming;
    let line = ui.first(&["widget.border"], 0x808080);
    let rows = queued.enumerate().map(|(index, message)| {
        let text = if message.text.is_empty() { ui.text("queuedImagesOnly") } else { message.text.clone().into() };
        let [send, remove] = [message.id.clone(), message.id.clone()];
        let (name, hint) = if is_streaming { ("queueInterruptSend", "queueInterruptSendHint") } else { ("queueSendNow", "queueSendNow") };
        row(6.)
            .id(("queued", index))
            .role(Role::ListItem)
            .aria_label(text.clone())
            .w_full()
            .px(px(6.))
            .py(px(2.))
            .border_1()
            .border_dashed()
            .border_color(line)
            .rounded(px(6.))
            .text_color(ui.muted())
            // A line break would end the row early.
            .child(label(text.replace('\n', " ")).id("text").flex_1().tooltip(tooltip(text)))
            .child(
                Button::new(ui, "send")
                    .text_size(11.)
                    .label(ui.text(name))
                    .title(ui.text(hint))
                    .name(ui.text(name))
                    .on_click(ui.act(move |controller| controller.send_queued_now(&send))),
            )
            .child(
                Button::new(ui, "remove")
                    .icon(Icon::X, 12.)
                    .title(ui.text("queueRemove"))
                    .on_click(ui.act(move |controller| controller.remove_queued(&remove))),
            )
    });
    let rows: Vec<_> = rows.collect();
    Some(
        column(2.)
            .id("queue")
            .role(Role::List)
            .aria_label(ui.text("queuedMessages"))
            .mx(px(12.))
            .mb(px(4.))
            .text_size(px(11.))
            .children(rows)
            .into_any_element(),
    )
}

/// Accept and Reject for what an edit changed, or the way to the page that shows several files.
pub fn accept_reject(ui: &Ui) -> Option<AnyElement> {
    let has_pending = pending(&ui.state.chat.apply_states).next().is_some();
    match pending_diffs(&ui.state, has_pending) {
        PendingDiffs::None => None,
        PendingDiffs::Composer => Some(accept_reject_all(ui, None)),
        PendingDiffs::BatchDiff => {
            let button = Button::new(ui, "batch-diff")
                .icon(Icon::Package, 16.)
                .label(ui.text("batchDiff"))
                .on_click(ui.act(|controller| controller.show_page(Route::BatchDiff)));
            Some(bar(ui).child(button).into_any_element())
        }
    }
}

fn bar(ui: &Ui) -> gpui::Div {
    row(8.).flex_none().w_full().justify_center().px(px(12.)).py(px(4.)).border_b_1().border_color(fade(ui.foreground(), 0.25))
}

/// Both buttons. `width`: of the room for the words when they speak of all changes; `None` names the keys instead.
pub fn accept_reject_all(ui: &Ui, width: Option<f32>) -> AnyElement {
    let is_mac = cfg!(target_os = "macos");
    let (reject, accept) = match width {
        Some(width) => accept_reject_keys_for_width(width.into()),
        None => ("reject", "accept"),
    };
    let text = |key: &str, accepts: bool| {
        if width.is_some() { ui.text(key) } else { format!("{} ({})", ui.text(key), accept_reject_shortcut(is_mac, accepts)).into() }
    };
    let is_streaming = ui.state.chat.is_streaming;
    let reject = Button::new(ui, "reject").color(ui.error()).icon(Icon::X, 16.).label(text(reject, false)).disabled(is_streaming);
    let accept = Button::new(ui, "accept").icon(Icon::Check, 16.).label(text(accept, true)).disabled(is_streaming);
    bar(ui)
        .child(reject.on_click(ui.act(|controller| controller.reject_all())))
        .child(accept.on_click(ui.act(|controller| controller.accept_all())))
        .into_any_element()
}

/// What goes with the next message, below a line that opens it.
pub fn context_peek(ui: &Ui, is_open: bool, cx: &App) -> Option<AnyElement> {
    let items: Vec<_> = ui.state.composer.context_items.iter().filter(|item| !item.hidden).collect();
    if items.is_empty() {
        return None;
    }
    let title = ui.text_with("relatedContextItems", &[("count", &items.len())]);
    let chevron = if is_open { Icon::ChevronDown } else { Icon::ChevronRight };
    let toggle = Button::new(ui, "context-peek")
        .icon(chevron, 14.)
        .label(title)
        .text_size(11.)
        .expanded(is_open)
        .on_click(ui.change(move |view, _, _| view.composer.shows_context = !is_open));
    let list = is_open
        .then(|| column(0.).id("context-list").max_h(px(320.)).overflow_y_scroll().mt(px(4.)).text_size(px(12.)).children(attached::draw(ui, &items, cx)));
    Some(column(0.).py(px(4.)).items_start().child(toggle).children(list.map(|list| list.w_full())).into_any_element())
}
