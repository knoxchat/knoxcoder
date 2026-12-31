// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The list of what goes with a message: files, pages and what else a provider found.

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, div, px};
use knox_view::state::AttachedContext;

use crate::look::fade;
use crate::ui::Ui;
use crate::widgets::{focus_ring, label, row};

/// An icon of the editor for context that is not a file.
fn icon_of(provider: Option<&str>) -> &'static str {
    match provider.unwrap_or_default() {
        "file" | "currentFile" | "open" => "file",
        "folder" | "tree" => "folder",
        "codebase" | "search" => "search",
        "terminal" => "terminal",
        "diff" | "problems" => "diff",
        "url" | "web" | "docs" => "globe",
        "memory" | "recipe" => "book",
        "code" => "symbol-method",
        "os" => "device-desktop",
        "clipboard" => "clippy",
        "debugger" => "debug",
        _ => "symbol-misc",
    }
}

/// A row for each, which opens what it names.
pub fn draw(ui: &Ui, items: &[&AttachedContext], cx: &App) -> Vec<AnyElement> {
    let hover = fade(ui.foreground(), 0.1);
    let line = |(index, item): (usize, &&AttachedContext)| {
        let icon = item.icon_file().and_then(|file| ui.shell.file_icon(file, 16., cx));
        let icon = icon.unwrap_or_else(|| ui.shell.codicon(icon_of(item.provider.as_deref()), 16., ui.foreground(), cx));
        let description = item.description.as_deref().unwrap_or_default();
        let description = if item.uri.is_some() { description.rsplit('/').next().unwrap_or_default() } else { description };
        let is_web = item.url.as_deref().is_some_and(|url| !url.is_empty());
        let open = {
            let item = (*item).clone();
            ui.act(move |controller| controller.open_context_item(&item))
        };
        focus_ring(&ui.look, row(8.).id(("item", index)))
            .group("item")
            .role(Role::Button)
            .aria_label(format!("{} {description}", item.name).trim().to_owned())
            .tab_index(0)
            .mr(px(8.))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(2.))
            .border_1()
            .border_color(fade(hover, 0.))
            .text_size(px(12.))
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .on_click(open)
            .child(div().flex_none().size(px(18.)).flex().items_center().justify_center().child(icon))
            .child(label(item.name.clone()).flex_none().max_w(gpui::relative(0.5)).when(is_web, |name| name.group_hover("item", |style| style.underline())))
            .child(label(description.to_owned()).flex_1().text_color(ui.accent()))
            .when(is_web, |line| {
                let arrow = ui.shell.codicon("arrow-up-right", 14., ui.accent(), cx);
                line.child(div().flex_none().opacity(0.).group_hover("item", |style| style.opacity(1.)).child(arrow))
            })
    };
    items.iter().enumerate().map(|item| line(item).into_any_element()).collect()
}
