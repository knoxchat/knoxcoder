// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The memories that the last question got, and what the user can do about each.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, InteractiveElement, IntoElement, ParentElement, Pixels, Role, SharedString, StatefulInteractiveElement, Styled, div, px};
use knox_view::controller::Controller;
use knox_view::panels::memories::{MemoriesPanel, MemoryIcon, MemoryLine};

use super::parts;
use crate::icons::Icon;
use crate::look::fade;
use crate::ui::Ui;
use crate::widgets::{Button, Said, column, label, row};

pub fn draw(ui: &Ui, room: Pixels) -> Option<AnyElement> {
    let panel = MemoriesPanel::new(&ui.state)?;
    let title = SharedString::from(panel.title.show(ui.language));
    let inside = [Icon::Brain.draw(12., parts::icon_color(ui)).into_any_element(), parts::title(ui, title.clone()).into_any_element()];
    let head = parts::head(ui, panel.is_open, title.clone(), inside, |controller, is_open| controller.set_memories_open(is_open));
    let dismiss = parts::dismiss(ui, "memoryInjectDismiss").on_click(ui.act(|controller| controller.dismiss_injected_memories()));
    let body = panel.is_open.then(|| {
        let lines: Vec<_> = panel.lines.iter().enumerate().map(|(index, line)| draw_line(ui, index, line)).collect();
        let more = panel.more.as_ref().map(|more| {
            let button = Button::new(ui, "more").color(ui.muted()).label(more.show(ui.language));
            row(0.).child(button.on_click(ui.act(|controller| controller.toggle_low_scores())))
        });
        let none = panel.has_no_actions.then(|| {
            let none = ui.text("memoryInjectNoActions");
            div().said("no-actions", none.clone()).text_size(px(parts::HEAD)).text_color(ui.muted()).child(none)
        });
        parts::body(ui, room).child(div().id("memories").role(Role::List).aria_label(title).children(lines)).children(more).children(none)
    });
    Some(parts::panel(ui, "injected").child(parts::head_row(head, [dismiss])).children(body).into_any_element())
}

fn draw_line(ui: &Ui, index: usize, line: &MemoryLine) -> AnyElement {
    let show = |text: &knox_view::text::Text| SharedString::from(text.show(ui.language));
    let (title, reason) = (show(&line.title), show(&line.reason));
    let small = |text: &String| div().flex_none().text_size(px(parts::HEAD)).text_color(ui.muted()).child(text.clone());
    let icon = line.icon.map(|icon| if icon == MemoryIcon::Goal { Icon::Target } else { Icon::Pin }.draw(10., parts::icon_color(ui)));
    let head = row(4.)
        .children(icon)
        .child(label(title.clone()).font_weight(gpui::FontWeight::MEDIUM))
        .children(line.category.as_ref().map(small))
        .children(line.score.as_ref().map(small));
    let chip = |word: &String| div().px(px(4.)).rounded(px(3.)).bg(fade(ui.foreground(), 0.08)).child(word.clone());
    let evidence = (!line.evidence.is_empty())
        .then(|| row(4.).flex_wrap().mt(px(2.)).text_size(px(10.)).text_color(ui.muted()).children(line.evidence.iter().map(chip).collect::<Vec<_>>()));
    let main = column(0.).flex_1().child(head).child(div().text_size(px(parts::HEAD)).text_color(ui.muted()).child(reason.clone())).children(evidence);
    row(8.)
        .id(("memory", index))
        .role(Role::ListItem)
        .aria_label([title.as_ref(), line.category.as_deref().unwrap_or_default(), reason.as_ref()].join(" ").trim().to_owned())
        .items_start()
        .p(px(4.))
        .child(main)
        .when_some(line.id, |row, id| row.child(actions(ui, line, id)))
        .into_any_element()
}

fn actions(ui: &Ui, line: &MemoryLine, id: i64) -> impl IntoElement + use<> {
    let button = |name: &'static str, icon: Icon, run: fn(&Arc<Controller>, i64, bool)| {
        let (is_pinned, text) = (line.is_pinned, ui.text(name));
        let button = Button::new(ui, name).icon(icon, 12.).title(text.clone()).name(format!("{text}: {}", line.title.show(ui.language)));
        button.disabled(line.is_busy).on_click(ui.act(move |controller| run(controller, id, is_pinned)))
    };
    let (pin, icon) = if line.is_pinned { ("memoryUnpin", Icon::PinOff) } else { ("memoryPin", Icon::Pin) };
    row(2.)
        .flex_none()
        .child(button(pin, icon, |controller, id, is_pinned| _ = controller.run(|this| async move { this.pin_injected_memory(id, !is_pinned).await })))
        .child(button("memoryNotRelevant", Icon::ThumbsDown, |controller, id, _| {
            controller.run(|this| async move { this.mismatch_injected_memory(id).await });
        }))
        .child(button("memoryForget", Icon::Trash, |controller, id, _| _ = controller.run(|this| async move { this.forget_injected_memory(id).await })))
}
