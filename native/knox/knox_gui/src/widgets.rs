// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The controls that Knox's views share. Each works with the keyboard and has a name for a screen reader.

mod button;
mod copy;
mod dialog;
mod fields;
mod loading;
mod menu;
mod rows;
mod scroll;
mod tabs;
#[cfg(test)]
mod tests;

pub use button::{Button, ButtonKind, check, check_all, chevron, link, switch};
pub use copy::{CopyButton, copy_button};
pub use dialog::{Dialog, dialog};
pub use fields::{input_box, input_color, number_field, search_box, select_box};
pub use loading::{Loading, loading, tick};
pub use menu::{Choice, MenuItem, context_menu, menu, menu_at, select, text_menu};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use rows::room_of_keyboard;
pub(crate) use rows::tab;
pub use rows::{LongList, Rows};
pub use scroll::{Control, Reveals, Scroll, ScrollArea, Shift, reveals, scrolls, scrolls_rows};
pub use tabs::{TabItem, TabStyle, Tabs, line_tabs, page_tabs, pill_tabs, tabs};

use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, div, px, relative,
};

use knox_view::state::Route;

use crate::icons::Icon;
use crate::look::{Look, fade};
use crate::ui::Ui;

/// A row of elements with this space between them, centred.
pub fn row(gap: f32) -> Div {
    div().flex().items_center().min_w_0().gap(px(gap))
}

pub fn column(gap: f32) -> Div {
    div().flex().flex_col().min_w_0().gap(px(gap))
}

/// Between things in a row, to push them apart.
pub fn spacer() -> Div {
    div().flex_1().min_w_0()
}

/// One line of text that ends in `…` where the room does.
pub fn label(text: impl Into<SharedString>) -> Div {
    div().min_w_0().truncate().child(text.into())
}

/// A label that gives its room to the others in its row, which stay whole until it has none left. The factor is so high
/// because a text that loses a hundredth of a pixel loses its last letters to an ellipsis.
pub fn shrinks_first(text: impl Into<SharedString>) -> Div {
    let mut label = label(text);
    label.style().flex_shrink = Some(1e9);
    label
}

/// A plain text in a `div` is only drawn; this names it for a screen reader, too.
pub(crate) trait Said: InteractiveElement {
    fn said(self, id: impl Into<gpui::ElementId>, text: impl Into<SharedString>) -> gpui::Stateful<Self>
    where
        gpui::Stateful<Self>: StatefulInteractiveElement,
    {
        self.id(id).role(Role::Label).aria_label(text.into())
    }
}

impl Said for Div {}

/// A text that a screen reader reads, too.
pub(crate) fn said(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div().said(id, text.clone()).min_w_0().child(text)
}

/// A pale text.
pub(crate) fn note(look: &Look, id: impl Into<gpui::ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    said(id, text).text_color(look.muted())
}

/// A control that comes into view when the keyboard goes there, and has a ring then.
pub(crate) fn focus_ring<E: InteractiveElement>(look: &Look, control: E) -> Reveals<E> {
    let color = look.first(&["focusBorder"], 0x159994);
    reveals(control.focus_visible(move |style| style.border_color(color)))
}

/// A small text in a round box.
pub fn badge(look: &Look, text: impl Into<SharedString>, color: gpui::Rgba) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded_full()
        .bg(fade(color, 0.15))
        .text_color(color)
        .text_size(px(10.))
        .line_height(relative(1.4))
        .font_weight(FontWeight::MEDIUM)
        .when_contrast(look)
        .child(text.into())
}

/// A number beside a title or a tab.
pub(crate) fn count(look: &Look, text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(6.))
        .bg(look.first(&["button.secondaryBackground"], if look.kind.is_light() { 0xe5e5e5 } else { 0x313131 }))
        .text_color(look.first(&["button.secondaryForeground", "foreground"], 0xcccccc))
        .text_size(px(11.))
        .line_height(relative(1.5))
        .font_weight(FontWeight::MEDIUM)
        .when_contrast(look)
        .child(text.into())
}

pub(crate) trait WhenContrast: Styled + Sized {
    /// A line around it in a high contrast theme, where a pale fill does not show.
    fn when_contrast(self, look: &Look) -> Self {
        match look.contrast_border() {
            Some(color) => self.border_1().border_color(color),
            None => self,
        }
    }
}

impl<E: Styled> WhenContrast for E {}

/// Runs until it is done; nothing moves when the user asked for less motion.
pub fn spinner(look: &Look, id: impl Into<gpui::ElementId>, size: f32) -> AnyElement {
    let icon = Icon::Loader2.draw(size, look.primary());
    if look.reduces_motion {
        return icon.into_any_element();
    }
    let turn = |icon: gpui::Svg, at: f32| icon.with_transformation(gpui::Transformation::rotate(gpui::percentage(at)));
    icon.with_animation(id, Animation::new(Duration::from_millis(800)).repeat(), turn).into_any_element()
}

/// A bar that is filled up to `part` of 1.
pub fn progress(look: &Look, part: f32, height: f32) -> Div {
    let part = part.clamp(0., 1.);
    let track = fade(look.foreground(), 0.12);
    div().h(px(height)).w_full().rounded_full().overflow_hidden().bg(track).child(div().h_full().w(relative(part)).rounded_full().bg(look.primary()))
}

/// The keys of a shortcut, each in a box.
pub fn keys(look: &Look, keys: &str) -> Div {
    let key = |key: &str| {
        div()
            .px(px(4.))
            .border_1()
            .border_color(look.border())
            .rounded(px(4.))
            .text_size(px(11.))
            .line_height(relative(1.3))
            .child(SharedString::from(key.to_owned()))
    };
    row(2.).flex_none().children(keys.split_whitespace().map(key))
}

/// The top of a page: an arrow back to the chat and the title.
pub fn page_header(ui: &Ui, title: impl Into<SharedString>) -> Stateful<Div> {
    let title = title.into();
    let back = ui.text("backToChat");
    row(8.)
        .id("page-header")
        .flex_none()
        .w_full()
        .py(px(8.))
        .border_b_1()
        .border_color(ui.border())
        .bg(ui.color("editor.background"))
        .cursor_pointer()
        .on_click(ui.act(|controller| controller.show_page(Route::Chat)))
        .child(div().ml(px(8.)).child(Button::new(ui, "back").icon(Icon::ArrowLeft, 12.).title(back).on_click(ui.act(|controller| {
            controller.show_page(Route::Chat);
        }))))
        .child(label(title).id("title").role(Role::Heading).font_weight(FontWeight::BOLD).text_color(ui.accent()))
}
