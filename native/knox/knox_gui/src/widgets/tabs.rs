// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tabs, one of which is open.

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, Div, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, ParentElement, Role, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Window, div, px,
};
use knox_view::controller::Controller;

use super::{Scroll, WhenContrast, count, focus_ring, input_color, label, reveals, row};
use crate::icons::Icon;
use crate::look::{Look, edge, fade, tooltip};
use crate::ui::Ui;

pub struct TabItem<T> {
    pub value: T,
    pub icon: Option<Icon>,
    pub label: SharedString,
    pub count: usize,
    /// What a screen reader says in the place of the label.
    pub name: Option<SharedString>,
    pub is_disabled: bool,
}

impl<T> TabItem<T> {
    pub fn new(value: T, icon: Option<Icon>, label: impl Into<SharedString>) -> Self {
        Self { value, icon, label: label.into(), count: 0, name: None, is_disabled: false }
    }
}

/// How a row of tabs looks.
#[derive(Clone, Copy)]
pub struct TabStyle {
    /// Else the names are only read out.
    pub shows_labels: bool,
    /// Each takes the same share of the row. Else the row scrolls.
    pub is_even: bool,
    pub size: f32,
}

pub struct Tabs<T> {
    pub id: &'static str,
    pub name: SharedString,
    pub items: Vec<TabItem<T>>,
    pub current: T,
    pub style: TabStyle,
}

/// What a row of tabs keeps from frame to frame.
struct Handles {
    focus: Vec<FocusHandle>,
    scroll: Scroll,
    /// The tab that was scrolled to.
    shown: Option<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// In a box of their own.
    Box,
    /// On the page. Those that do not fit go to the next line.
    Page,
    /// On a line, which is thicker below the open one.
    Line,
    /// Below each other beside a page, or in rows above it.
    Pills { is_column: bool },
}

/// A row of tabs. The arrows, Home and End go from one to the next.
pub fn tabs<T: Copy + PartialEq + 'static>(
    ui: &Ui,
    tabs: Tabs<T>,
    select: impl Fn(&Arc<Controller>, T) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    draw(ui, tabs, Place::Box, select, window, cx)
}

/// [`tabs`] without a box around them, with all of them in view. `is_even` does not count.
pub fn page_tabs<T: Copy + PartialEq + 'static>(
    ui: &Ui,
    tabs: Tabs<T>,
    select: impl Fn(&Arc<Controller>, T) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    draw(ui, tabs, Place::Page, select, window, cx)
}

/// [`tabs`] on a line. `is_even` does not count.
pub fn line_tabs<T: Copy + PartialEq + 'static>(
    ui: &Ui,
    tabs: Tabs<T>,
    select: impl Fn(&Arc<Controller>, T) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    draw(ui, tabs, Place::Line, select, window, cx)
}

/// [`tabs`] as round rows, below each other if they are a column. The arrows up and down work, too.
pub fn pill_tabs<T: Copy + PartialEq + 'static>(
    ui: &Ui,
    tabs: Tabs<T>,
    is_column: bool,
    select: impl Fn(&Arc<Controller>, T) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    draw(ui, tabs, Place::Pills { is_column }, select, window, cx)
}

fn draw<T: Copy + PartialEq + 'static>(
    ui: &Ui,
    tabs: Tabs<T>,
    place: Place,
    select: impl Fn(&Arc<Controller>, T) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let Tabs { id, name, items, current, style } = tabs;
    let all = items.len();
    let at = items.iter().position(|item| item.value == current);
    let handles =
        window.use_keyed_state(id, cx, |_, cx| Handles { focus: (0..all).map(|_| cx.focus_handle()).collect(), scroll: Scroll::default(), shown: None });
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
            let usable: Vec<usize> = (0..all).filter(|index| *index == at || !values[*index].1).collect();
            let here = usable.iter().position(|index| *index == at).unwrap_or(0);
            let key = match event.keystroke.key.as_str() {
                "down" if matches!(place, Place::Pills { .. }) => "right",
                "up" if matches!(place, Place::Pills { .. }) => "left",
                key => key,
            };
            let next = match key {
                "right" => usable[(here + 1) % usable.len()],
                "left" => usable[(here + usable.len() - 1) % usable.len()],
                "home" => usable[0],
                "end" => usable[usable.len() - 1],
                _ => return,
            };
            cx.stop_propagation();
            select(&controller, values[next].0);
            window.focus(&focus[next], cx);
        }
    };
    let hover = ui.first(&["list.hoverBackground"], if ui.kind.is_light() { 0xf2f2f2 } else { 0x2a2d2e });
    let tab = |(index, item): (usize, TabItem<T>)| {
        let TabItem { value, icon, label: text, count: number, name, is_disabled } = item;
        let is_current = Some(index) == at;
        let color = match place {
            Place::Line if is_current => ui.foreground(),
            _ if is_current => ui.accent(),
            Place::Box | Place::Line => ui.muted(),
            Place::Page | Place::Pills { .. } => ui.foreground(),
        };
        let (controller, select) = (ui.controller.clone(), select.clone());
        let tab = div()
            .id(("tab", index))
            .role(Role::Tab)
            .aria_label(name.unwrap_or_else(|| text.clone()))
            .aria_selected(is_current)
            .flex()
            .items_center()
            .gap(px(6.))
            .border_1()
            .border_color(fade(color, 0.))
            .text_color(color)
            .map(|tab| match place {
                Place::Page => tab.flex_none().justify_center().rounded(px(8.)).px(px(8.)).py(px(6.)),
                Place::Box if style.is_even => tab.flex_1().min_w_0().h_full().justify_center().rounded(px(8.)).px(px(4.)),
                Place::Box => tab.flex_grow(1.).flex_shrink_0().h_full().justify_center().rounded(px(8.)).px(px(8.)),
                Place::Line => tab.relative().flex_none().px(px(10.)).py(px(4.)),
                Place::Pills { is_column: true } => tab.gap(px(10.)).rounded_full().px(px(14.)).py(px(9.)),
                Place::Pills { is_column: false } => tab.rounded_full().px(px(10.)).py(px(4.)),
            })
            .when(is_current && place != Place::Line, |tab| tab.when_some(ui.contrast_border(), |tab, color| tab.border_color(color)))
            .map(|tab| match place {
                Place::Page if is_current => tab.bg(input_color(ui)),
                Place::Page => tab.hover(move |style| style.bg(hover)),
                Place::Box => tab.when(is_current, |tab| tab.bg(ui.color("editor.background")).shadow_sm()),
                Place::Line => tab.when(is_current, |tab| {
                    let line = ui.first(&["focusBorder"], 0x159994);
                    tab.child(div().absolute().left_0().right_0().bottom(px(-2.)).h(px(2.)).bg(line))
                }),
                Place::Pills { .. } if is_current => tab.bg(fade(ui.primary(), 0.16)),
                Place::Pills { .. } => tab.hover(move |style| style.bg(hover)),
            })
            .children(icon.map(|icon| icon.draw(style.size + 3., color)))
            .when(style.shows_labels, |tab| tab.child(label(text.clone())))
            .when(!style.shows_labels, |tab| tab.tooltip(tooltip(text)))
            .when(number > 0, |tab| tab.child(if place == Place::Line { waiting(ui, number) } else { count(ui, number.to_string()).text_size(px(10.)) }));
        if is_disabled {
            return reveals(tab.aria_disabled(true).opacity(0.5).cursor_not_allowed());
        }
        focus_ring(ui, tab).track_focus(&focus[index].clone().tab_stop(is_current).tab_index(0)).cursor_pointer().on_click(move |_, _, cx| {
            cx.stop_propagation();
            select(&controller, value);
        })
    };
    let bar = row(2.).id(id).role(Role::TabList).aria_label(name).flex_none().w_full().text_size(px(style.size));
    let bar = match place {
        Place::Page => bar.flex_wrap().justify_center().p(px(2.)).font_weight(FontWeight::MEDIUM),
        Place::Line => bar.flex_wrap().border_b_1().border_color(edge(ui)),
        Place::Pills { is_column: true } => bar.flex_col().items_stretch().gap(px(4.)),
        Place::Pills { is_column: false } => bar.flex_wrap().gap(px(4.)),
        Place::Box => {
            let bar = bar.p(px(2.)).font_weight(FontWeight::MEDIUM);
            bar.h(px(32.)).rounded(px(8.)).bg(input_color(ui)).when_contrast(ui).when(!style.is_even, |tabs| tabs.overflow_x_scroll().track_scroll(&scroll))
        }
    };
    bar.on_key_down(by_key).children(items.into_iter().enumerate().map(tab))
}

/// How many things wait there for the user.
fn waiting(look: &Look, count: usize) -> Div {
    div()
        .min_w(px(16.))
        .px(px(4.))
        .rounded(px(8.))
        .text_center()
        .text_size(px(11.))
        .bg(look.first(&["badge.background"], 0x616161))
        .text_color(look.first(&["badge.foreground"], 0xf8f8f8))
        .when_contrast(look)
        .child(count.to_string())
}
