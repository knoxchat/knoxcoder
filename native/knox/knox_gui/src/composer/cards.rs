// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The code that goes with a message, each block in a card that opens.

use std::collections::HashMap;

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div, px, relative};
use knox_view::input::CodeBlock;
use knox_view::input::mutate::remove_code_block;
use knox_view::language;
use knox_view::links::ContextTarget;
use knox_view::state::Target;

use super::chips::path_icon;
use crate::code::{Code, draw_code};
use crate::icons::Icon;
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::widgets::{Button, column, label, row};

const HEIGHT: f32 = 100.;

fn key_of(block: &CodeBlock) -> String {
    let range = block.range.map(|range| format!("{}-{}", range.start, range.end)).unwrap_or_default();
    format!("{}|{}:{range}", block.item_name.as_deref().unwrap_or_default(), block.filepath.as_deref().unwrap_or_default())
}

/// The cards that the user opened or closed. Of the others, only the newest is open.
#[derive(Default)]
pub struct Cards(HashMap<String, bool>);

impl Cards {
    pub fn toggle(&mut self, key: &str, is_open: bool) {
        self.0.insert(key.to_owned(), is_open);
    }

    /// `target`: the message that a cross takes them from. `None`: it was sent.
    pub fn draw(&self, ui: &Ui, blocks: &[CodeBlock], target: Option<Target>, keys: &mut Keys, cx: &App) -> Option<AnyElement> {
        if blocks.is_empty() {
            return None;
        }
        let newest = blocks.len() - 1;
        let card = |(index, block): (usize, &CodeBlock)| {
            let key = key_of(block);
            let is_open = self.0.get(&key).copied().unwrap_or(index == newest);
            let title = block.title();
            let path = block.filepath.as_deref().unwrap_or(&title);
            let line = ui.first(&["editorWidget.border", "widget.border"], 0x7f7f7f);
            let action = block.open_action();
            let toggle = {
                let key = key.clone();
                ui.change(move |view, _, _| view.composer.cards.toggle(&key, !is_open))
            };
            let name = row(4.)
                .id("open")
                .role(Role::Button)
                .aria_label(title.clone())
                .tab_index(0)
                .cursor_pointer()
                .text_color(ui.accent())
                .hover(|style| style.underline())
                .focus_visible(|style| style.underline())
                .on_click(ui.act(move |controller| controller.open(ContextTarget::Open(action.clone()))))
                .child(path_icon(ui, path, false, 16., cx))
                .child(label(title.clone()));
            let chevron = if is_open { Icon::ChevronDown } else { Icon::ChevronRight };
            let remove = target.map(|target| {
                Button::new(ui, "remove").color(ui.error()).icon(Icon::X, 12.).title(ui.text("delete")).on_click(ui.change(move |view, window, cx| {
                    view.controller().store.update(|state| {
                        let mut doc = state.composer.doc(target).clone();
                        remove_code_block(&mut doc, index);
                        let caret = state.composer.caret.map(|caret| knox_view::input::Caret { block: caret.block.saturating_sub(1), ..caret });
                        state.composer.set_doc(target, doc, caret);
                    });
                    view.focus_editor_of(target, window, cx);
                }))
            });
            let head = row(4.)
                .id("head")
                .role(Role::Button)
                .aria_label(ui.text(if is_open { "collapse" } else { "expand" }))
                .aria_expanded(is_open)
                .tab_index(0)
                .px(px(5.))
                .py(px(6.))
                .text_size(px((ui.size() - 3.).max(1.)))
                .line_height(relative(1.3))
                .cursor_pointer()
                .hover(|style| style.opacity(0.9))
                .on_click(toggle)
                .child(chevron.draw(12., ui.accent()))
                .child(name)
                .child(div().flex_1())
                .children(remove);
            let named = block.language.as_deref().filter(|language| !language.is_empty()).or_else(|| language::of_file(path)).unwrap_or_default();
            let body = is_open.then(|| {
                let code = Code {
                    key: &format!("card:{key}"),
                    language: if named == "markdown" { "text" } else { named },
                    path: block.filepath.as_deref(),
                    code: &block.code,
                    is_plain: true,
                    ..Code::default()
                };
                div().id("code").max_h(px(HEIGHT)).overflow_y_scroll().border_t_1().border_color(line).py(px(6.)).child(draw_code(ui, keys, &code, cx))
            });
            column(0.)
                .id(SharedString::from(key))
                .overflow_hidden()
                .rounded(px(6.))
                .border_1()
                .border_color(line)
                .bg(ui.color("editor.background"))
                .child(head)
                .when_some(body, |card, body| card.child(body))
        };
        Some(column(4.).py(px(4.)).children(blocks.iter().enumerate().map(card).collect::<Vec<_>>()).into_any_element())
    }
}
