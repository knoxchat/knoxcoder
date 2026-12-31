// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the pages of the Checkpoint Graph share: colours, chips and notes.

use gpui::{
    AnyElement, App, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba, Role, SharedString, Stateful, StatefulInteractiveElement, Styled,
    div, px, relative,
};
use knox_view::checkpoints::graph::LaneColor;
use knox_view::checkpoints::{Kind, Tab};
use knox_view::text::{Text, Tone};

use crate::icons::Icon;
use crate::look::{Look, fade};
use crate::ui::Ui;
pub(super) use crate::widgets::{Rows, TabItem, TabStyle, Tabs, input_color, search_box, select_box, tabs};
use crate::widgets::{Said, WhenContrast, column, label, row, spinner};

/// The colours of One Dark Pro, which these pages have in every theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hue {
    Text,
    Gray,
    Red,
    Green,
    Yellow,
    Blue,
    Purple,
    Cyan,
    Orange,
}

impl Hue {
    pub(super) fn color(self, look: &Look) -> Rgba {
        let (dark, light) = match self {
            Self::Text => return look.foreground(),
            Self::Gray => return look.muted(),
            Self::Red => (0xe06c75, 0xe45649),
            Self::Green => (0x98c379, 0x50a14f),
            Self::Yellow => (0xe5c07b, 0xc18401),
            Self::Blue => (0x61afef, 0x4078f2),
            Self::Purple => (0xc678dd, 0xa626a4),
            Self::Cyan => (0x56b6c2, 0x0184bc),
            Self::Orange => (0xd19a66, 0x986801),
        };
        gpui::rgb(if look.kind.is_light() { light } else { dark })
    }
}

impl From<Kind> for Hue {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Manual => Self::Green,
            Kind::Auto => Self::Yellow,
            Kind::Ai => Self::Purple,
            Kind::Merge => Self::Cyan,
            Kind::BranchPoint => Self::Blue,
        }
    }
}

impl From<Tone> for Hue {
    fn from(tone: Tone) -> Self {
        match tone {
            Tone::Muted => Self::Gray,
            Tone::Green => Self::Green,
            Tone::Yellow => Self::Yellow,
            Tone::Orange => Self::Orange,
            Tone::Red => Self::Red,
            Tone::Blue => Self::Blue,
            Tone::Purple => Self::Purple,
        }
    }
}

/// Of a branch: one of the theme's, or its own.
pub(super) fn lane_color(look: &Look, color: LaneColor) -> Rgba {
    const LANES: [Hue; 8] = [Hue::Blue, Hue::Green, Hue::Yellow, Hue::Red, Hue::Purple, Hue::Cyan, Hue::Orange, Hue::Text];
    match color {
        LaneColor::Theme(index) => LANES[index % LANES.len()].color(look),
        LaneColor::Custom(color) => gpui::rgb(color),
    }
}

/// The icon that `knox_view` names. A name that has none is a mistake, which the tests find.
pub(super) fn icon(name: &str) -> Option<Icon> {
    Some(match name {
        "activity" => Icon::Activity,
        "alert-triangle" => Icon::AlertTriangle,
        "bar-chart-3" => Icon::BarChart3,
        "bot" => Icon::Bot,
        "clock" => Icon::Clock,
        "database" => Icon::Database,
        "file-text" => Icon::FileText,
        "git-branch" => Icon::GitBranch,
        "hard-drive" => Icon::HardDrive,
        "history" => Icon::History,
        "info" => Icon::Info,
        "rotate-ccw" => Icon::RotateCcw,
        "settings" => Icon::Settings,
        "share-2" => Icon::Share2,
        "shield" => Icon::Shield,
        "shield-alert" => Icon::ShieldAlert,
        "shield-check" => Icon::ShieldCheck,
        "trending-up" => Icon::TrendingUp,
        "zap" => Icon::Zap,
        _ => return None,
    })
}

/// Of the theme for this kind of file, or a plain one.
pub(super) fn file_icon(ui: &Ui, path: &str, size: f32, cx: &App) -> AnyElement {
    ui.shell.file_icon(path, size, cx).unwrap_or_else(|| Icon::File.draw(size, ui.muted()).into_any_element())
}

pub(super) fn show(look: &Look, text: &Text) -> SharedString {
    text.show(look.language).into()
}

pub(super) fn card_color(look: &Look) -> Rgba {
    look.first(&["sideBar.background", "editor.background"], 0x181818)
}

/// A small text in a box of its colour.
pub(super) fn chip(look: &Look, text: impl Into<SharedString>, hue: Hue) -> Div {
    let color = hue.color(look);
    let (fill, edge) = if hue == Hue::Text { (0.06, 0.25) } else { (0.14, 0.32) };
    div()
        .flex()
        .items_center()
        .gap(px(4.))
        .flex_none()
        .max_w_full()
        .px(px(6.))
        .py(px(1.))
        .rounded(px(4.))
        .border_1()
        .border_color(fade(color, edge))
        .bg(fade(color, fill))
        .text_color(color)
        .text_size(px(10.))
        .line_height(relative(1.4))
        .font_weight(FontWeight::MEDIUM)
        .child(label(text))
}

pub(super) fn kind_chip(look: &Look, kind: Kind) -> Div {
    chip(look, look.text(kind.label_key()), kind.into())
}

/// A number beside a title or a tab.
pub(super) fn count(look: &Look, text: impl Into<SharedString>) -> Div {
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

/// The `strong` text on top of a part.
pub(super) fn heading(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>, size: f32) -> Stateful<Div> {
    let text = text.into();
    div()
        .id(id)
        .role(Role::Heading)
        .aria_label(text.clone())
        .min_w_0()
        .text_size(px(size))
        .line_height(relative(1.4))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// A pale text that a screen reader reads.
pub(super) fn note(look: &Look, id: impl Into<gpui::ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let text = text.into();
    div().said(id, text.clone()).min_w_0().text_color(look.muted()).child(text)
}

pub(super) fn separator(look: &Look) -> Div {
    div().flex_none().w_full().h(px(1.)).bg(look.border())
}

/// In the middle of a page while it loads.
pub(super) fn waiting(look: &Look, id: &'static str, text: impl Into<SharedString>) -> AnyElement {
    let text = text.into();
    column(8.)
        .id(id)
        .role(Role::Status)
        .aria_label(text.clone())
        .size_full()
        .items_center()
        .justify_center()
        .p(px(24.))
        .text_color(look.muted())
        .child(spinner(look, "spinner", 20.))
        .child(text)
        .into_any_element()
}

/// In the middle of a page that has nothing to show.
pub(super) fn empty(look: &Look, id: &'static str, icon: Icon, size: f32, title: impl Into<SharedString>, hint: Option<SharedString>) -> Stateful<Div> {
    let title = title.into();
    let color = look.muted();
    column(8.)
        .id(id)
        .role(Role::Status)
        .aria_label(title.clone())
        .w_full()
        .items_center()
        .justify_center()
        .p(px(24.))
        .text_center()
        .child(icon.draw(size, fade(color, 0.6)))
        .child(div().max_w_full().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(title))
        .children(hint.map(|hint| note(look, "hint", hint).max_w(px(448.)).text_size(px(12.))))
}

pub(super) fn card(look: &Look) -> Div {
    let border = look.contrast_border().unwrap_or(look.border());
    div().flex_none().w_full().min_w_0().rounded(px(8.)).border_1().border_color(border).bg(card_color(look))
}

/// The title of a page, with what it is for.
pub(super) fn page_title(look: &Look, icon: Option<Icon>, title: &str, subtitle: &str) -> Div {
    let title = row(6.).children(icon.map(|icon| icon.draw(16., look.foreground()))).child(heading("page-title", look.text(title), 15.));
    column(4.).flex_none().w_full().child(title).child(note(look, "page-subtitle", look.text(subtitle)).text_size(px(12.)))
}

/// A message about something that went well, wrong, or is to know.
pub(super) fn callout(look: &Look, id: impl Into<gpui::ElementId>, text: impl Into<SharedString>, hue: Hue, is_urgent: bool) -> Stateful<Div> {
    let (text, color) = (text.into(), hue.color(look));
    div()
        .id(id)
        .role(if is_urgent { Role::Alert } else { Role::Status })
        .aria_label(text.clone())
        .flex_none()
        .w_full()
        .px(px(10.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(fade(color, 0.28))
        .bg(fade(color, 0.1))
        .text_color(color)
        .text_size(px(12.))
        .child(text)
}

/// The tabs of the panel, for the bar on its top.
pub(super) fn panel_tabs(look: &Look) -> Vec<TabItem<Tab>> {
    Tab::ALL.into_iter().map(|tab| TabItem::new(tab, icon(tab.icon()), look.text(tab.label_key()))).collect()
}
