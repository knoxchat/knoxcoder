// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the tabs of the Memory page share: cards, badges, bars, banners, and what is kept from frame to frame.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, Role, SharedString, Stateful, StatefulInteractiveElement,
    Styled, canvas, div, px, relative, rgb,
};
use knox_util::clock::now_ms;
use knox_util::i18n::Language;
use knox_view::controller::Controller;
use knox_view::memory::format::{AMBER, BLUE, GRAY, GREEN, RED, SLATE, TEAL, VIOLET};
use knox_view::memory::overview::Bar;
use knox_view::state::State;
use knox_view::text::Text;

use crate::icons::Icon;
use crate::look::{Look, fade, mix};
use crate::markdown::{Markdown, draw_markdown};
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::widgets::{Button, Said, WhenContrast, column, input_color, label, row, select, select_box, spinner};

/// Of the tab's texts.
pub(super) const TEXT: f32 = 13.;
pub(super) const SMALL: f32 = 12.;
pub(super) const TINY: f32 = 10.;

/// What was made from a part of the state, until that part changes.
pub(super) struct Kept<T> {
    /// The state of the last frame, the language, and the minute when the texts tell how long ago something was.
    of: Option<(Arc<State>, Language, i64)>,
    value: Option<Rc<T>>,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self { of: None, value: None }
    }
}

impl<T> Kept<T> {
    /// `is_same` compares what `make` reads.
    pub fn get(&mut self, ui: &Ui, is_same: impl Fn(&State, &State) -> bool, make: impl FnOnce(i64) -> T) -> Rc<T> {
        let now = now_ms();
        let minute = now / 60_000;
        let is_kept = self
            .of
            .as_ref()
            .is_some_and(|(state, language, at)| (*language, *at) == (ui.language, minute) && (Arc::ptr_eq(state, &ui.state) || is_same(state, &ui.state)));
        self.of = Some((ui.state.clone(), ui.language, minute));
        match &self.value {
            Some(value) if is_kept => value.clone(),
            _ => self.value.insert(Rc::new(make(now))).clone(),
        }
    }
}

/// A colour that `knox_view` names, for a text or an icon. On a light ground it is darker.
pub(super) fn ink(look: &Look, color: u32) -> Rgba {
    if !look.kind.is_light() {
        return if color == TEAL { look.accent() } else { rgb(color) };
    }
    match color {
        TEAL => look.accent(),
        RED => rgb(0xb91c1c),
        AMBER => rgb(0x92400e),
        GREEN => rgb(0x15803d),
        BLUE => rgb(0x1d4ed8),
        VIOLET => rgb(0x6b21a8),
        SLATE | GRAY => rgb(0x4b5563),
        color => mix(rgb(color), rgb(0x000000), 0.6),
    }
}

pub(super) fn show(look: &Look, text: &Text) -> SharedString {
    text.show(look.language).into()
}

pub(super) fn pale(look: &Look, amount: f32) -> Rgba {
    // A pale text would not have the contrast that these themes are for.
    if look.contrast_border().is_some() { look.foreground() } else { fade(look.foreground(), amount) }
}

/// The edge of a card and of what is in it.
pub(super) fn edge(look: &Look) -> Rgba {
    look.contrast_border().unwrap_or_else(|| look.first(&["panel.border", "widget.border"], 0x454545))
}

/// A text of its own that a screen reader reads.
pub(super) fn said(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div().said(id, text.clone()).min_w_0().child(text)
}

/// A pale line, such as what a setting is for.
pub(super) fn note(look: &Look, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    said(id, text).text_size(px(SMALL)).text_color(pale(look, 0.6))
}

pub(super) fn card(look: &Look) -> Div {
    column(0.).flex_none().w_full().p(px(12.)).rounded(px(10.)).border_1().border_color(edge(look))
}

pub(super) fn heading(id: impl Into<ElementId>, text: impl Into<SharedString>, size: f32) -> Stateful<Div> {
    let text = text.into();
    div().id(id).role(Role::Heading).aria_label(text.clone()).min_w_0().text_size(px(size)).font_weight(FontWeight::SEMIBOLD).child(text)
}

pub(super) fn card_title(look: &Look, icon: Icon, key: &'static str) -> Div {
    row(6.).child(icon.draw(14., look.foreground())).child(heading(key, look.text(key), 14.))
}

/// A card with its title.
pub(super) fn section(look: &Look, icon: Icon, key: &'static str) -> Stateful<Div> {
    card(look).id(key).child(card_title(look, icon, key).mb(px(8.)))
}

/// A line above a part of a card.
pub(super) fn divided(look: &Look, gap: f32) -> Div {
    column(gap).w_full().mt(px(12.)).pt(px(12.)).border_t_1().border_color(edge(look))
}

/// Two texts at the ends of a row.
pub(super) fn between(gap: f32) -> Div {
    row(gap).w_full().justify_between()
}

/// In the colours that the theme has for a count.
pub(super) fn badge(look: &Look, text: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .max_w_full()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(look.first(&["badge.background"], if look.kind.is_light() { 0xcccccc } else { 0x4d4d4d }))
        .text_color(look.first(&["badge.foreground"], if look.kind.is_light() { 0x3b3b3b } else { 0xffffff }))
        .text_size(px(SMALL))
        .line_height(relative(1.2))
        .when_contrast(look)
        .child(label(text))
}

/// A small text on its own colour.
pub(super) fn tinted(look: &Look, text: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex_none()
        .max_w_full()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(fade(color, 0.15))
        .text_color(color)
        .text_size(px(SMALL))
        .line_height(relative(1.3))
        .when_contrast(look)
        .child(label(text))
}

/// A dot in the legend of a chart.
pub(super) fn dot(color: u32, size: f32) -> Div {
    div().flex_none().size(px(size)).rounded_full().bg(rgb(color))
}

/// How much of something is used or there.
pub(super) fn meter(look: &Look, bar: &Bar, height: f32) -> Div {
    let share = bar.share.clamp(0., 1.) as f32;
    let fill = div().h_full().w(relative(share)).rounded_full().bg(rgb(bar.color));
    div().flex_none().w_full().h(px(height)).rounded_full().overflow_hidden().bg(input_color(look)).when_contrast(look).child(fill)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Tone {
    Good,
    Bad,
    Info,
}

/// A message above a tab. The caller adds what closes it.
pub(super) fn banner(look: &Look, id: &'static str, icon: Icon, text: SharedString, tone: Tone) -> Stateful<Div> {
    let (color, text_color) = match tone {
        Tone::Good => (rgb(GREEN), ink(look, GREEN)),
        Tone::Bad => (rgb(RED), ink(look, RED)),
        Tone::Info => (rgb(TEAL), ink(look, TEAL)),
    };
    row(8.)
        .id(id)
        .role(if tone == Tone::Bad { Role::Alert } else { Role::Status })
        .aria_label(text.clone())
        .flex_none()
        .w_full()
        .p(px(10.))
        .rounded(px(10.))
        .border_1()
        .border_color(look.contrast_border().unwrap_or(color))
        .bg(fade(color, 0.1))
        .text_color(text_color)
        .text_size(px(SMALL))
        .child(icon.draw(14., text_color))
        .child(div().flex_1().min_w_0().child(text))
}

pub(super) fn close_button(ui: &Ui, id: &'static str) -> Button {
    Button::new(ui, id).color(ui.foreground()).icon(Icon::X, 12.).title(ui.text("close"))
}

/// The panel of a list, with its head.
pub(super) fn panel(look: &Look, head: impl IntoElement) -> Div {
    let head = div().flex_none().w_full().px(px(12.)).py(px(8.)).border_b_1().border_color(edge(look)).text_size(px(SMALL)).child(head);
    column(0.).w_full().rounded(px(10.)).border_1().border_color(edge(look)).overflow_hidden().child(head)
}

/// In the place of what there is none of.
pub(super) fn nothing(look: &Look, id: &'static str, text: SharedString) -> Stateful<Div> {
    said(id, text).w_full().py(px(32.)).px(px(12.)).text_center().text_size(px(TEXT)).text_color(pale(look, 0.6))
}

/// In the place of what is on its way.
pub(super) fn loading(look: &Look, id: &'static str, size: f32, text: Option<SharedString>) -> Stateful<Div> {
    let name = text.clone().unwrap_or_else(|| look.text("loading"));
    column(8.)
        .id(id)
        .role(Role::Status)
        .aria_label(name)
        .w_full()
        .items_center()
        .py(px(32.))
        .child(spinner(look, (id, 0usize), size))
        .children(text.map(|text| div().text_size(px(TEXT)).text_color(pale(look, 0.6)).child(text)))
}

/// Markdown that shows its first lines until the user opens it.
pub(super) struct Folded<'a> {
    pub key: &'a str,
    pub source: &'a str,
    pub max_height: f32,
    pub is_open: bool,
    /// How high all of it was in the last frame.
    pub height: Rc<Cell<f32>>,
}

/// `toggle` opens and closes it.
pub(super) fn folded(
    ui: &Ui,
    keys: &mut Keys,
    folded: Folded,
    toggle: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
    cx: &gpui::App,
) -> AnyElement {
    let Folded { key, source, max_height, is_open, height } = folded;
    let is_long = height.get() > max_height + 4.;
    let measured = {
        let view = ui.view.clone();
        let measure = move |bounds: gpui::Bounds<gpui::Pixels>, window: &mut gpui::Window, cx: &mut gpui::App| {
            let now = f32::from(bounds.size.height);
            let was_long = height.replace(now) > max_height + 4.;
            if was_long != (now > max_height + 4.) {
                // An error means that the view has closed.
                window.defer(cx, move |_, cx| _ = view.update(cx, |_, cx| cx.notify()));
            }
        };
        canvas(measure, |_, (), _, _| ()).absolute().inset_0()
    };
    let markdown = Markdown::new(key, source, SMALL);
    let text = div().relative().flex_none().w_full().child(measured).child(draw_markdown(ui, keys, &markdown, cx));
    let text = div().flex().flex_col().w_full().overflow_hidden().line_height(relative(1.55)).when(!is_open, |text| text.max_h(px(max_height))).child(text);
    let more = is_long.then(|| {
        let icon = if is_open {
            Icon::ChevronDown.draw(12., ui.muted()).with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5)))
        } else {
            Icon::ChevronDown.draw(12., ui.muted())
        };
        let button = Button::new(ui, SharedString::from(format!("{key}-more"))).picture(icon).title(ui.text(if is_open { "collapse" } else { "expand" }));
        div().flex().w_full().justify_center().child(button.expanded(is_open).on_click(toggle))
    });
    column(2.).w_full().child(text).children(more).into_any_element()
}

/// A select with an edge. A screen reader hears what it is for, and what is chosen.
pub(super) fn choice<T: Clone + PartialEq + 'static>(
    ui: &Ui,
    id: impl Into<ElementId>,
    name: SharedString,
    choices: Vec<(T, SharedString)>,
    current: &T,
    is_disabled: bool,
    choose: impl Fn(&Arc<Controller>, T) + 'static,
) -> Div {
    let shown = choices.iter().find(|(value, _)| value == current).map(|(_, label)| label.clone()).unwrap_or_default();
    let name = if shown == name { name } else { format!("{name}: {shown}").into() };
    let controller = ui.controller.clone();
    let select = select(ui, id, name, choices, current, move |value, _, _| choose(&controller, value));
    select_box(ui, select.starts_on_choice().disabled(is_disabled))
}

/// The choices of a filter, below one that takes everything.
pub(super) fn or_all<T>(ui: &Ui, key: &'static str, choices: impl IntoIterator<Item = (T, SharedString)>) -> Vec<(Option<T>, SharedString)> {
    std::iter::once((None, ui.text(key))).chain(choices.into_iter().map(|(value, label)| (Some(value), label))).collect()
}

/// A tab whose page scrolls as a whole.
pub(super) fn scrolling(id: &'static str, content: impl IntoElement) -> Stateful<Div> {
    div().id(id).size_full().overflow_y_scroll().px(px(16.)).py(px(16.)).child(content)
}

/// Two colours for a mark: on a dark ground and on a light one.
#[derive(Clone, Copy)]
pub(super) struct Mark(pub u32, pub u32);

impl Mark {
    pub fn color(self, look: &Look) -> Rgba {
        rgb(if look.kind.is_light() { self.1 } else { self.0 })
    }
}

/// A card with a line of its colour on the left.
pub(super) fn marked_card(look: &Look, color: Rgba, is_selected: bool, content: impl IntoElement) -> Div {
    let ground = look.first(&["editorWidget.background", "editor.background"], 0x202020);
    div()
        .flex()
        .w_full()
        .min_w_0()
        .rounded(px(4.))
        .overflow_hidden()
        .border_1()
        .border_color(if is_selected { look.accent() } else { edge(look) })
        .bg(ground)
        .child(div().flex_none().w(px(3.)).bg(color))
        .child(div().flex_1().min_w_0().px(px(10.)).py(px(8.)).text_size(px(SMALL)).child(content))
}

/// A word in capitals, such as who wrote something.
pub(super) fn capitals(look: &Look, text: &str, color: Rgba) -> Div {
    let text = text.to_uppercase();
    tinted(look, text, color).rounded_full().text_size(px(TINY)).font_weight(FontWeight::SEMIBOLD)
}
