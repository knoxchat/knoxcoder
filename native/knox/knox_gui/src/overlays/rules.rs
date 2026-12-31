// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The rules that the agent follows.

use gpui::{AnyElement, Div, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, deferred, div, px, relative};
use knox_view::state::settings::Rule;

use super::{parts, wide_button};
use crate::icons::Icon;
use crate::rich_text::{Keys, selectable};
use crate::ui::Ui;
use crate::widgets::{self, Button, column, row};

/// The text of the dialog comes before those of the composer.
const ROW: usize = usize::MAX / 2 - 2;
/// Of a rule in the list.
const SHOWN_LINES: usize = 3;

pub fn draw(ui: &Ui) -> Div {
    let rules: Vec<_> = ui.state.settings.rules.iter().enumerate().map(|(index, rule)| card(ui, index, rule)).collect();
    let name = format!("{} {}", ui.text("add"), ui.text("rules"));
    let add = wide_button(ui, "add", Icon::Plus, name).on_click(ui.act(|controller| controller.open_profile()));
    column(12.)
        .child(div().id("rules").role(gpui::Role::List).aria_label(ui.text("rules")).flex().flex_col().gap(px(12.)).children(rules))
        .child(row(0.).justify_center().child(add))
}

fn card(ui: &Ui, index: usize, rule: &Rule) -> impl IntoElement + use<> {
    let button = |id: &'static str, icon: Icon| Button::new(ui, id).icon(icon, 12.).title(ui.text(id)).name(format!("{}: {}", ui.text(id), rule.title));
    // A rule can be a whole document.
    let preview: String =
        rule.body.lines().filter(|line| !line.trim().is_empty()).take(SHOWN_LINES).flat_map(|line| line.chars().take(300).chain(['\n'])).collect();
    row(8.)
        .id(("rule", index))
        .role(gpui::Role::ListItem)
        .aria_label(rule.title.clone())
        .items_start()
        .px(px(8.))
        .py(px(4.))
        .border_1()
        .border_color(ui.contrast_border().unwrap_or(ui.primary()))
        .child(
            column(4.)
                .flex_1()
                .child(parts::heading("title", ui.text("locallyDefinedRule"), 4).font_weight(gpui::FontWeight::NORMAL).text_size(px(ui.size() - 2.)))
                .child(
                    div()
                        .text_size(px(ui.size() - 3.))
                        .line_height(relative(1.4))
                        .text_color(ui.accent())
                        .line_clamp(SHOWN_LINES)
                        .child(SharedString::from(preview.trim_end().to_owned())),
                ),
        )
        .child(
            row(4.)
                .flex_none()
                .child(button("expand", Icon::Maximize2).on_click(ui.change(move |view, _, _| view.composer.overlays.rule = Some(index))))
                .child(button("edit", Icon::SquarePen).on_click(ui.act(|controller| controller.open_profile()))),
        )
}

/// All of a rule.
pub fn dialog(ui: &Ui, rule: &Rule) -> AnyElement {
    let close = ui.change(|view, _, _| view.composer.overlays.rule = None);
    let mut keys = Keys::of_row(ROW);
    let size = ui.size() - 1.;
    let text = selectable(keys.next(), rule.body.clone(), gpui::font(ui.font.clone()), size, (size * 1.5).round(), ui.foreground(), &ui.selection);
    let dialog = widgets::dialog(ui, "rule-dialog", move |window, cx| close(&(), window, cx)).title(ui.text("locallyDefinedRule")).child(text);
    deferred(dialog).with_priority(3).into_any_element()
}
