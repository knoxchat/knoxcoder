// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the pages of the Department share (`gui/widget/org/kit.ts`). Their colours are those of the theme, and a colour never says something alone.

use gpui::prelude::FluentBuilder;
use gpui::{
    Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, Role, SharedString, Stateful, StatefulInteractiveElement, Styled, div, px,
};
use knox_view::org;
use knox_view::org::inbox::{OrgButton, Press};
use knox_view::text::{Text, Tone};

use super::stack::{Heights, Stack};
use crate::icons::Icon;
use crate::look::{Look, fade, tooltip};
use crate::overlays::parts::heading;
use crate::ui::Ui;
use crate::widgets::{Button, ButtonKind, Reveals, Said, column, link, reveals, row};

/// Of the texts.
pub(super) const SIZE: f32 = 13.;
/// Code beside other text.
pub(super) const MONO: f32 = SIZE * 0.92;
const SMALL: f32 = SIZE * 0.85;

pub(super) fn show(look: &Look, text: &Text) -> SharedString {
    text.show(look.language).into()
}

/// `None` for a text that has the colour of those around it.
pub(super) fn tone_color(look: &Look, tone: Tone) -> Option<Rgba> {
    Some(match tone {
        Tone::Green => look.first(&["testing.iconPassed", "charts.green"], 0x73c991),
        Tone::Yellow | Tone::Orange => look.warning(),
        Tone::Red => look.error(),
        Tone::Muted | Tone::Blue | Tone::Purple => return None,
    })
}

/// The icon that `knox_view` names. A name that has none is a mistake, which the tests find.
pub(super) fn icon(name: &str) -> Option<Icon> {
    Some(match name {
        "alert-circle" => Icon::AlertCircle,
        "alert-triangle" => Icon::AlertTriangle,
        "check-square" => Icon::CheckSquare,
        "circle-check" => Icon::CircleCheck,
        "circle-x" => Icon::CircleX,
        "download" => Icon::Download,
        "external-link" => Icon::ExternalLink,
        "file-text" => Icon::FileText,
        "message-circle-question" => Icon::MessageCircleQuestion,
        "minus" => Icon::Minus,
        "plus" => Icon::Plus,
        "refresh-cw" => Icon::RefreshCw,
        "square-pen" => Icon::SquarePen,
        _ => return None,
    })
}

/// Lines between the parts.
pub(super) fn edge(look: &Look) -> Rgba {
    look.contrast_border().unwrap_or_else(|| look.first(&["panel.border", "widget.border"], 0x454545))
}

/// A text that a screen reader reads, too.
pub(super) fn text(id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div().said(id, text.clone()).min_w_0().child(text)
}

/// A pale text.
pub(super) fn note(look: &Look, id: impl Into<ElementId>, words: impl Into<SharedString>) -> Stateful<Div> {
    text(id, words).text_color(look.muted())
}

pub(super) fn mono(look: &Look, id: impl Into<ElementId>, words: impl Into<SharedString>) -> Stateful<Div> {
    text(id, words).font(look.code_font.clone()).text_size(px(MONO))
}

/// Of a ticket, a seat, or another artifact.
pub(super) fn name(look: &Look, id: impl Into<ElementId>, words: impl Into<SharedString>) -> Stateful<Div> {
    text(id, words).font(look.code_font.clone()).font_weight(FontWeight::SEMIBOLD)
}

/// A few words in a box.
pub(super) fn chip(look: &Look, id: impl Into<ElementId>, words: impl Into<SharedString>) -> Stateful<Div> {
    text(id, words).max_w_full().truncate().px(px(5.)).rounded(px(3.)).border_1().border_color(edge(look)).text_size(px(SMALL))
}

/// Its box and its words have the colour.
pub(super) fn marked(look: &Look, chip: Stateful<Div>, tone: Tone) -> Stateful<Div> {
    chip.when_some(tone_color(look, tone), |chip, color| chip.border_color(color).text_color(color))
}

/// Only its words have the colour.
pub(super) fn colored(look: &Look, chip: Stateful<Div>, tone: Tone) -> Stateful<Div> {
    chip.when_some(tone_color(look, tone), |chip, color| chip.text_color(color))
}

/// A row that goes on in the next line where the room ends.
pub(super) fn line() -> Div {
    row(6.).flex_wrap()
}

pub(super) fn button(ui: &Ui, id: impl Into<ElementId>, look: org::Look) -> Button {
    let kind = if look == org::Look::Primary { ButtonKind::Primary } else { ButtonKind::Secondary };
    Button::new(ui, id).kind(kind).text_size(SIZE).when(look == org::Look::Danger, |button| button.color(ui.error()))
}

/// What the user can do as the CEO, or a look at an artifact. While an action runs, there is no other one.
pub(super) fn press_button(ui: &Ui, index: usize, shown: &OrgButton) -> impl IntoElement + use<> {
    let is_busy = ui.state.org.is_busy && matches!(shown.press, Press::Act(_));
    let press = shown.press.clone();
    let label = show(ui, &shown.label);
    let button = button(ui, ("press", index), shown.look).name(label.clone()).label(label).shrinks().disabled(is_busy);
    let button = if let Some(hint) = &shown.hint { button.title(hint.clone()) } else { button };
    reveals(button.on_click(ui.act(move |controller| controller.press_org_button(press.clone()))))
}

/// Opens a ticket beside the page.
pub(super) fn open_link(ui: &Ui, id: impl Into<ElementId>, ticket: &str) -> Reveals {
    let opened = ticket.to_owned();
    let link = text_link(ui, id, ticket.to_owned()).aria_label(ui.text_with("orgOpenTicket", &[("id", &ticket)]));
    reveals(link.on_click(ui.act(move |controller| controller.open_org_artifact(&opened))))
}

pub(super) fn text_link(ui: &Ui, id: impl Into<ElementId>, words: impl Into<SharedString>) -> Stateful<Div> {
    let color = ui.first(&["textLink.foreground"], 0x4daafc);
    link(ui, id, words).text_color(color).underline().px(px(2.)).rounded(px(3.)).border_1().border_color(fade(color, 0.)).focus_visible({
        let ring = ui.first(&["focusBorder"], 0x159994);
        move |style| style.border_color(ring)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Banner {
    Error,
    Warning,
    Notice,
}

/// A message above what it is about.
pub(super) fn banner(look: &Look, id: impl Into<ElementId>, kind: Banner, words: impl Into<SharedString>) -> Stateful<Div> {
    banner_with(look, id, kind, None, words)
}

pub(super) fn banner_with(look: &Look, id: impl Into<ElementId>, kind: Banner, icon: Option<Icon>, words: impl Into<SharedString>) -> Stateful<Div> {
    let words = words.into();
    let (role, border, ground) = match kind {
        Banner::Error => (Role::Alert, "inputValidation.errorBorder", "inputValidation.errorBackground"),
        Banner::Warning => (Role::Label, "inputValidation.warningBorder", "inputValidation.warningBackground"),
        Banner::Notice => (Role::Status, "inputValidation.infoBorder", "inputValidation.infoBackground"),
    };
    row(6.)
        .id(id)
        .role(role)
        .aria_label(words.clone())
        .flex_none()
        .w_full()
        .px(px(8.))
        .py(px(6.))
        .rounded(px(4.))
        .border_1()
        .border_color((look.theme)(border).unwrap_or_else(|| edge(look)))
        .bg(look.color(ground))
        .children(icon.map(|icon| icon.draw(12., look.foreground())))
        .child(div().min_w_0().child(words))
}

/// In the place of a page that has nothing to show.
pub(super) fn empty(look: &Look, title: Option<SharedString>, words: Option<SharedString>) -> Div {
    column(4.)
        .w_full()
        .items_center()
        .text_center()
        .px(px(12.))
        .py(px(32.))
        .children(title.map(|title| text("empty-title", title).font_weight(FontWeight::SEMIBOLD)))
        .children(words.map(|words| note(look, "empty", words)))
}

/// A part of a page that loads, or has not been found.
pub(super) fn status(look: &Look, words: impl Into<SharedString>) -> Stateful<Div> {
    note(look, "status", words).role(Role::Status)
}

/// A part with a heading.
pub(super) fn section(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Stateful<Div> {
    let title = title.into();
    column(4.).id(id).role(Role::Region).aria_label(title.clone()).flex_none().w_full().child(heading("heading", title, 3).mt(px(4.)))
}

/// Small lines, such as the events of a ticket. Only those near the view are drawn.
pub(super) fn lines(ui: &Ui, heights: &Heights, id: &'static str, count: usize, of: impl Fn(usize, &Ui) -> SharedString + 'static) -> Stateful<Div> {
    let draw = move |index: usize, ui: &Ui| {
        note(ui, ("line", index), of(index, ui)).role(Role::ListItem).w_full().py(px(1.)).text_size(px(SIZE * 0.9)).into_any_element()
    };
    div().id(id).role(Role::List).w_full().child(Stack::numbered(ui, heights, id, count, 19., draw))
}

/// A select in a frame, as the fields of these pages have it.
pub(super) fn framed(look: &Look, select: impl IntoElement) -> Reveals {
    let framed = div().min_w_0().rounded(px(3.)).bg(look.color("input.background")).child(select);
    // In high contrast it has a line of its own.
    let framed = if look.contrast_border().is_some() { framed } else { framed.border_1().border_color(look.color("input.border")) };
    reveals(div().flex().min_w_0().max_w_full().child(framed))
}

pub(super) fn hint(shown: Stateful<Div>, words: impl Into<SharedString>) -> Stateful<Div> {
    let words = words.into();
    shown.aria_description(words.clone()).tooltip(tooltip(words))
}
