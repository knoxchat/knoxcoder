// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files and commands in the text of a message: their icons, and what a click does.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Entity, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Role, SharedString, Size, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use knox_view::input::Inline;
use knox_view::input::doc::command_title;

use super::message::chip_run;
use super::palette::Palette;
use crate::field::{CoverChip, TextField};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::rich_text::{PICTURE_SPACE, RichText};
use crate::ui::Ui;

const ICON: f32 = 12.;

/// The icon of a path in the user's theme, else one of the editor's own.
pub fn path_icon(ui: &Ui, path: &str, is_folder: bool, size: f32, cx: &App) -> AnyElement {
    let of_theme = if is_folder { ui.shell.folder_icon(path, false, size, cx) } else { ui.shell.file_icon(path, size, cx) };
    of_theme.unwrap_or_else(|| if is_folder { Icon::Folder } else { Icon::File }.draw(size, ui.muted()).into_any_element())
}

/// The picture of a command or of a provider, by the first of the names that has one.
pub fn named_icon(names: &[Option<&str>], fallback: Icon) -> Icon {
    names.iter().flatten().find_map(|name| Icon::named(name)).unwrap_or(fallback)
}

struct Chip {
    icon: AnyElement,
    name: SharedString,
    hint: Option<SharedString>,
    /// The file that a click opens.
    opens: Option<String>,
    remove: SharedString,
}

fn describe(ui: &Ui, palette: &Palette, chip: &Inline, cx: &App) -> Option<Chip> {
    Some(match chip {
        Inline::Text { .. } => return None,
        Inline::Mention(mention) => {
            let hint = mention.tooltip();
            let opens = mention.open_uri().map(str::to_owned);
            let label = mention.chip_label();
            let icon = match &opens {
                Some(uri) => path_icon(ui, uri, mention.is_folder(), ICON, cx),
                None => named_icon(&[mention.icon.as_deref(), Some(&mention.id), Some(mention.provider_name())], Icon::AddContext)
                    .draw(ICON, palette.chip())
                    .into_any_element(),
            };
            let name = match &opens {
                Some(_) => format!("{}: {}", ui.text("mentionOpenFile"), hint.as_deref().unwrap_or(&label)),
                None => label.into_owned(),
            };
            Chip { icon, name: name.into(), hint: hint.map(Into::into), opens, remove: ui.text("mentionRemove") }
        }
        Inline::Slash { id, label, description } => {
            let name = command_title(if id.is_empty() { label } else { id });
            let icon = named_icon(&[Some(name.trim_start_matches('/'))], Icon::ScrollText).draw(ICON, palette.chip()).into_any_element();
            let hint = description.clone().filter(|text| !text.is_empty()).unwrap_or_else(|| name.clone());
            Chip { icon, name: name.into(), hint: Some(hint.into()), opens: None, remove: ui.text("slashRemove") }
        }
    })
}

/// Draws over the chips of the field.
pub fn cover(ui: &Ui, palette: &Palette, field: &Entity<TextField>) -> CoverChip {
    let (ui, palette, field) = (ui.clone(), *palette, field.downgrade());
    Rc::new(move |index: usize, value: &Inline, size: Size<Pixels>, _: &mut Window, cx: &mut App| {
        let Some(chip) = describe(&ui, &palette, value, cx) else { return div().into_any_element() };
        let (controller, field) = (ui.controller.clone(), field.clone());
        let opens = chip.opens;
        let remove = div()
            .id("remove")
            .role(Role::Button)
            .aria_label(chip.remove.clone())
            .absolute()
            .right_0()
            .top_0()
            .h_full()
            .px(px(2.))
            .flex()
            .items_center()
            .rounded_r(px(3.))
            .bg(palette.background)
            .cursor_pointer()
            .invisible()
            .group_hover("chip", |style| style.visible())
            .tooltip(tooltip(chip.remove))
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                // An error means that the view has closed.
                _ = field.update(cx, |field, cx| {
                    if let Some(range) = field.buffer.chips().get(index).map(|chip| chip.range.clone()) {
                        field.edit(cx, |buffer, now| _ = buffer.replace(Some(range), "", now));
                    }
                });
            })
            .child(Icon::X.draw(10., palette.chip()));
        div()
            .id(("chip", index))
            .group("chip")
            .role(if opens.is_some() { Role::Link } else { Role::Label })
            .aria_label(chip.name)
            .relative()
            .w(size.width)
            .h(size.height)
            .flex()
            .items_center()
            .pl(px(2.))
            .rounded(px(3.))
            .hover(|style| style.bg(fade(palette.chip(), 0.12)))
            .when_some(chip.hint, |element, hint| element.tooltip(tooltip(hint)))
            .when_some(opens, |element, uri| {
                element.cursor_pointer().on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    controller.show_file(&uri, None);
                })
            })
            .child(chip.icon)
            .child(remove)
            .into_any_element()
    })
}

/// Writes a chip into the text of a message that is not edited. `label` begins with the room for the icon.
pub fn push(text: &mut RichText, ui: &Ui, palette: &Palette, chip: &Inline, label: &str, font: &gpui::Font) {
    let start = text.text().len();
    let (icons, own, value) = (ui.clone(), *palette, chip.clone());
    let icon = move |height: f32, cx: &App| {
        let icon = describe(&icons, &own, &value, cx).map(|chip| chip.icon);
        div().h(px(height)).flex().items_center().children(icon).into_any_element()
    };
    text.push_picture(chip_run(palette, font), Rc::new(icon));
    text.push_run(label.trim_start_matches(PICTURE_SPACE), chip_run(palette, font));
    if let Inline::Mention(mention) = chip
        && let Some(uri) = mention.open_uri()
    {
        let uri = uri.to_owned();
        let hint = format!("{}: {}", ui.text("mentionOpenFile"), mention.tooltip().unwrap_or_else(|| uri.clone()));
        let open = ui.change(move |view, _, _| {
            // The click is not for the message.
            view.composer.messages.pressed = None;
            view.controller().show_file(&uri, None);
        });
        text.link_from(start, hint.into(), Rc::new(move |window, cx| open(&(), window, cx)));
    }
}
