// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the pages of the Checkpoint Graph share: colours, chips, rows of tabs, long lists.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Div, Entity, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ListAlignment, ListOffset, ListState, ParentElement,
    Pixels, Rgba, Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div, list, px, relative,
};
use knox_view::checkpoints::graph::LaneColor;
use knox_view::checkpoints::{Kind, Tab};
use knox_view::controller::Controller;
use knox_view::text::{Text, Tone};

use crate::field::TextField;
use crate::icons::Icon;
use crate::look::{Look, fade, tooltip};
use crate::ui::Ui;
use crate::widgets::{Said, WhenContrast, column, focus_ring, input_box, label, row, scrollbar, spinner};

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

/// A select with an edge, as wide as what it shows.
pub(super) fn select_box(look: &Look, select: impl IntoElement) -> Div {
    let edge = look.first(&["dropdown.border", "input.border"], 0x3c3c3c);
    let framed = div().min_w_0().overflow_hidden().child(select);
    // In high contrast it has the edge of every button.
    let has_edge = look.contrast_border().is_some();
    let framed = if has_edge { framed } else { framed.rounded(px(6.)).border_1().border_color(edge).bg(input_color(look)) };
    div().flex().min_w_0().max_w_full().child(framed)
}

pub(super) fn input_color(look: &Look) -> Rgba {
    look.first(&["input.background"], 0x313131)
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

/// The box around a field that searches.
pub(super) fn search_box(look: &Look, field: &Entity<TextField>, window: &Window, cx: &App) -> Div {
    let lens = div().absolute().left(px(9.)).top_0().bottom_0().flex().items_center().child(Icon::Search.draw(14., look.muted()));
    div().relative().flex_1().min_w_0().child(input_box(look, field, window, cx).pl(px(29.))).child(lens)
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

pub(super) struct TabItem<T> {
    pub value: T,
    pub icon: Option<Icon>,
    pub label: SharedString,
    pub count: usize,
    pub is_disabled: bool,
}

impl<T> TabItem<T> {
    pub(super) fn new(value: T, icon: Option<Icon>, label: impl Into<SharedString>) -> Self {
        Self { value, icon, label: label.into(), count: 0, is_disabled: false }
    }
}

/// How a row of tabs looks.
#[derive(Clone, Copy)]
pub(super) struct TabStyle {
    /// Else the names are only read out.
    pub shows_labels: bool,
    /// Each takes the same share of the row. Else the row scrolls.
    pub is_even: bool,
    pub size: f32,
}

pub(super) struct Tabs<T> {
    pub id: &'static str,
    pub name: SharedString,
    pub items: Vec<TabItem<T>>,
    pub current: T,
    pub style: TabStyle,
}

/// What a row of tabs keeps from frame to frame.
struct Handles {
    focus: Vec<FocusHandle>,
    scroll: ScrollHandle,
    /// The tab that was scrolled to.
    shown: Option<usize>,
}

/// A row of tabs. The arrows, Home and End go from one to the next.
pub(super) fn tabs<T: Copy + PartialEq + 'static>(
    ui: &Ui,
    tabs: Tabs<T>,
    select: impl Fn(&Arc<Controller>, T) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let Tabs { id, name, items, current, style } = tabs;
    let count = items.len();
    let at = items.iter().position(|item| item.value == current);
    let handles =
        window.use_keyed_state(id, cx, |_, cx| Handles { focus: (0..count).map(|_| cx.focus_handle()).collect(), scroll: ScrollHandle::new(), shown: None });
    let (focus, scroll) = handles.update(cx, |handles, _| {
        if handles.shown != at {
            at.iter().for_each(|at| handles.scroll.scroll_to_item(*at));
            handles.shown = at;
        }
        (handles.focus.clone(), handles.scroll.clone())
    });
    let select = Rc::new(select);
    let by_key = {
        let (controller, select, focus) = (ui.controller.clone(), select.clone(), focus.clone());
        let values: Vec<(T, bool)> = items.iter().map(|item| (item.value, item.is_disabled)).collect();
        move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let Some(at) = at else { return };
            let usable: Vec<usize> = (0..count).filter(|index| *index == at || !values[*index].1).collect();
            let place = usable.iter().position(|index| *index == at).unwrap_or(0);
            let next = match event.keystroke.key.as_str() {
                "right" => usable[(place + 1) % usable.len()],
                "left" => usable[(place + usable.len() - 1) % usable.len()],
                "home" => usable[0],
                "end" => usable[usable.len() - 1],
                _ => return,
            };
            cx.stop_propagation();
            select(&controller, values[next].0);
            window.focus(&focus[next], cx);
        }
    };
    let tab = |(index, item): (usize, TabItem<T>)| {
        let TabItem { value, icon, label: text, count: number, is_disabled } = item;
        let is_current = Some(index) == at;
        let color = if is_current { ui.accent() } else { ui.muted() };
        let (controller, select) = (ui.controller.clone(), select.clone());
        let tab = div()
            .id(("tab", index))
            .role(Role::Tab)
            .aria_label(text.clone())
            .aria_selected(is_current)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .h_full()
            .px(px(if style.is_even { 4. } else { 8. }))
            .rounded(px(8.))
            .border_1()
            .border_color(fade(color, 0.))
            .text_color(color)
            .map(|tab| if style.is_even { tab.flex_1().min_w_0() } else { tab.flex_grow(1.).flex_shrink_0() })
            .when(is_current, |tab| tab.bg(ui.color("editor.background")).shadow_sm().when_some(ui.contrast_border(), |tab, color| tab.border_color(color)))
            .children(icon.map(|icon| icon.draw(style.size + 3., color)))
            .when(style.shows_labels, |tab| tab.child(label(text.clone())))
            .when(!style.shows_labels, |tab| tab.tooltip(tooltip(text)))
            .when(number > 0, |tab| tab.child(count_of_tab(ui, number)));
        if is_disabled {
            return tab.aria_disabled(true).opacity(0.5).cursor_not_allowed();
        }
        focus_ring(ui, tab).track_focus(&focus[index].clone().tab_stop(is_current).tab_index(0)).cursor_pointer().on_click(move |_, _, cx| {
            cx.stop_propagation();
            select(&controller, value);
        })
    };
    row(2.)
        .id(id)
        .role(Role::TabList)
        .aria_label(name)
        .flex_none()
        .w_full()
        .h(px(32.))
        .p(px(2.))
        .rounded(px(8.))
        .bg(input_color(ui))
        .when_contrast(ui)
        .text_size(px(style.size))
        .font_weight(FontWeight::MEDIUM)
        .when(!style.is_even, |tabs| tabs.overflow_x_scroll().track_scroll(&scroll))
        .on_key_down(by_key)
        .children(items.into_iter().enumerate().map(tab))
}

fn count_of_tab(look: &Look, number: usize) -> Div {
    count(look, number.to_string()).text_size(px(10.))
}

/// The tabs of the panel, for the bar on its top.
pub(super) fn panel_tabs(look: &Look) -> Vec<TabItem<Tab>> {
    Tab::ALL.into_iter().map(|tab| TabItem::new(tab, icon(tab.icon()), look.text(tab.label_key()))).collect()
}

/// A long list whose rows come from `knox_view`. Only those in view are drawn.
pub(super) struct Rows {
    pub list: ListState,
    grabbed: Rc<Cell<Option<Pixels>>>,
    /// The rows that it was laid out for: where they are in memory. They are kept, so that nothing else gets their place.
    of: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

impl Default for Rows {
    fn default() -> Self {
        Self { list: ListState::new(0, ListAlignment::Top, px(400.)), grabbed: Rc::default(), of: None }
    }
}

impl Rows {
    /// Rows that were not drawn yet are as high as this, as far as the scrollbar knows.
    pub(super) fn of_height(height: f32) -> Self {
        Self { list: ListState::new(0, ListAlignment::Top, px(400.)).with_uniform_item_height(px(height)), ..Self::default() }
    }

    /// Before the list is drawn. Other rows keep the place of the list, unless `starts_over`. Returns whether the rows are others.
    pub(super) fn set<T: Send + Sync + 'static>(&mut self, rows: &Arc<Vec<T>>, more: usize, starts_over: bool) -> bool {
        let rows_of: Arc<dyn std::any::Any + Send + Sync> = rows.clone();
        let is_same = self.of.as_ref().is_some_and(|of| Arc::ptr_eq(of, &rows_of)) && self.list.item_count() == rows.len() + more;
        if is_same && !starts_over {
            return false;
        }
        let top = self.list.logical_scroll_top();
        self.list.reset(rows.len() + more);
        if !starts_over && top.item_ix < rows.len() {
            self.list.scroll_to(ListOffset { item_ix: top.item_ix, offset_in_item: top.offset_in_item });
        }
        self.of = Some(rows_of);
        true
    }

    /// For rows that all look alike, however often they are made anew.
    pub(super) fn set_count(&mut self, count: usize, starts_over: bool) {
        if starts_over || self.list.item_count() != count {
            self.list.reset(count);
        }
    }

    /// Fills the room that is left in a column.
    pub(super) fn draw(&self, look: &Look, id: &'static str, draw: impl FnMut(usize, &mut Window, &mut App) -> AnyElement + 'static) -> Stateful<Div> {
        div().id(id).relative().flex_1().min_h_0().w_full().child(list(self.list.clone(), draw).size_full()).child(scrollbar(look, &self.list, &self.grabbed))
    }
}
