// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the pages have in common.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, Window,
    div, px, rgb,
};
use knox_view::state::Route;

use crate::icons::{Icon, Logo};
use crate::look::fade;
use crate::overlays::parts::{heading, hover_fill, input_fill};
use crate::ui::Ui;
use crate::widgets::{Button, Control, ScrollArea, column, focus_ring, reveals, row};

pub const DOCS: &str = "https://knoxos.com/docs";

/// The header and, below it, what scrolls.
pub fn page(id: &'static str) -> Stateful<Div> {
    column(0.).id(id).size_full()
}

pub fn body(area: ScrollArea) -> ScrollArea {
    area.flex().flex_col().gap(px(12.)).flex_1().min_h_0().px(px(16.)).pt(px(12.)).pb(px(16.))
}

/// The top of a page, with an arrow to the page before it.
pub fn header(ui: &Ui, title: &str, back: Route) -> impl IntoElement + use<> {
    let arrow = Button::new(ui, "back").icon(Icon::ArrowLeft, 16.).title(ui.text("backToChat"));
    let arrow = if back == Route::Chat { arrow } else { arrow.title(ui.text("addNewModel")) };
    row(8.)
        .flex_none()
        .w_full()
        .px(px(16.))
        .py(px(8.))
        .border_b_1()
        .border_color(ui.border())
        .bg(ui.color("editor.background"))
        .child(arrow.on_click(ui.act(move |controller| controller.show_page(back))))
        .child(heading("title", ui.text(title), 1).min_w_0().truncate().text_size(px(16.)))
}

/// A picture of a provider, or the first letter of its name.
pub fn logo(ui: &Ui, file: &str, name: &str, size: f32) -> AnyElement {
    match Logo::named(file) {
        Some(logo) => logo.draw(size, ui.foreground()),
        None => {
            let letter = name.chars().next().map(String::from).unwrap_or_default();
            let square = div().flex_none().flex().items_center().justify_center().size(px(size)).rounded(px(2.)).bg(fade(ui.primary(), 0.18));
            square.text_color(ui.accent()).text_size(px(size / 2.)).font_weight(FontWeight::BOLD).child(letter).into_any_element()
        }
    }
}

/// A provider or a model that a click chooses.
pub struct Card<'a> {
    pub id: &'static str,
    pub title: &'a str,
    pub description: SharedString,
    pub logo: &'a str,
    /// It asks for a key.
    pub needs_key: bool,
    pub has_docs: bool,
    pub is_disabled: bool,
}

impl Card<'_> {
    pub fn draw(self, ui: &Ui, choose: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> Control {
        let docs = self.has_docs.then(|| {
            let shell = ui.shell.clone();
            let button = Button::new(ui, "docs").icon(Icon::FolderOpen, 16.).title(ui.text("viewDocs"));
            div().absolute().top(px(8.)).right(px(8.)).child(button.on_click(move |_, window, cx| shell.open_link(DOCS, window, cx)))
        });
        let head = row(10.).when(self.has_docs, |head| head.pr(px(28.))).child(logo(ui, self.logo, self.title, 24.));
        let head = head.child(div().min_w_0().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(self.title.to_owned()));
        let tag = self.needs_key.then(|| tag(ui, "tagApiKeyRequired"));
        let card = column(8.)
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.title.to_owned())
            .aria_description(self.description.clone())
            .relative()
            .items_start()
            .w_full()
            .p(px(16.))
            .rounded(px(6.))
            .border_1()
            .border_color(ui.border())
            .bg(input_fill(ui))
            .child(head)
            .children(tag)
            .child(div().w_full().child(self.description))
            .children(docs);
        if self.is_disabled {
            return reveals(card.aria_disabled(true).opacity(0.5).cursor_not_allowed());
        }
        let color = rgb(0x189e72);
        focus_ring(ui, card).tab_index(0).cursor_pointer().hover(move |style| style.border_color(color).bg(fade(color, 0.13))).on_click(choose)
    }
}

/// A small red box, such as "API Key Required".
pub fn tag(ui: &Ui, text: &str) -> impl IntoElement + use<> {
    let color = if ui.kind.is_light() { rgb(0xb91c1c) } else { ui.foreground() };
    let border = ui.contrast_border().unwrap_or(fade(color, 0.));
    div()
        .flex_none()
        .px(px(4.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(border)
        .bg(fade(rgb(0xff0000), 0.2))
        .text_color(color)
        .text_size(px(11.))
        .child(ui.text(text))
}

/// Widths at which cards get one more column.
pub const COLUMNS: [f32; 4] = [660., 980., 1300., 1620.];

/// Cards beside each other, as many as `width` has room for.
pub fn grid(width: f32) -> Div {
    div().grid().grid_cols(1 + COLUMNS.partition_point(|limit| *limit <= width) as u16).gap(px(12.)).w_full()
}

/// One of a few, all of which show.
pub struct Segment {
    pub id: &'static str,
    pub label: SharedString,
    pub picture: Option<AnyElement>,
    pub is_selected: bool,
    pub choose: Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)>,
}

pub fn segments(ui: &Ui, id: &'static str, name: SharedString, segments: impl IntoIterator<Item = Segment>) -> Stateful<Div> {
    let hover = hover_fill(ui);
    let draw = |segment: Segment| {
        let color = if segment.is_selected { ui.accent() } else { ui.muted() };
        let line = ui.contrast_border().filter(|_| segment.is_selected).unwrap_or(fade(hover, 0.));
        focus_ring(ui, row(6.).id(segment.id))
            .role(Role::Tab)
            .aria_label(segment.label.clone())
            .aria_selected(segment.is_selected)
            .tab_index(0)
            .px(px(10.))
            .py(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(line)
            .text_color(color)
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .map(|tab| if segment.is_selected { tab.bg(fade(ui.primary(), 0.16)) } else { tab.hover(move |style| style.bg(hover)) })
            .on_click(segment.choose)
            .children(segment.picture)
            .child(crate::widgets::label(segment.label))
    };
    row(2.)
        .id(id)
        .flex_wrap()
        .role(Role::TabList)
        .aria_label(name)
        .max_w_full()
        .p(px(2.))
        .rounded(px(8.))
        .bg(input_fill(ui))
        .text_size(px(12.))
        .children(segments.into_iter().map(draw).collect::<Vec<_>>())
}
