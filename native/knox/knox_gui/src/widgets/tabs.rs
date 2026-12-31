// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tabs, one of which is open.

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    App, Div, FocusHandle, FontWeight, InteractiveElement, KeyDownEvent, ParentElement, Role, ScrollHandle, SharedString, Stateful, StatefulInteractiveElement,
    Styled, Window, div, px, relative,
};
use knox_view::controller::Controller;

use super::{WhenContrast, focus_ring, input_color, label, row};
use crate::icons::Icon;
use crate::look::{Look, fade, tooltip};
use crate::ui::Ui;

pub struct TabItem<T> {
    pub value: T,
    pub icon: Option<Icon>,
    pub label: SharedString,
    pub count: usize,
    pub is_disabled: bool,
}

impl<T> TabItem<T> {
    pub fn new(value: T, icon: Option<Icon>, label: impl Into<SharedString>) -> Self {
        Self { value, icon, label: label.into(), count: 0, is_disabled: false }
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
    scroll: ScrollHandle,
    /// The tab that was scrolled to.
    shown: Option<usize>,
}

#[derive(Clone, Copy, PartialEq)]
enum Place {
    /// In a box of their own.
    Box,
    /// On the page. Those that do not fit go to the next line.
    Page,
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

fn draw<T: Copy + PartialEq + 'static>(
    ui: &Ui,
    tabs: Tabs<T>,
    place: Place,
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
    let hover = ui.first(&["list.hoverBackground"], if ui.kind.is_light() { 0xf2f2f2 } else { 0x2a2d2e });
    let tab = |(index, item): (usize, TabItem<T>)| {
        let TabItem { value, icon, label: text, count: number, is_disabled } = item;
        let is_current = Some(index) == at;
        let color = match place {
            _ if is_current => ui.accent(),
            Place::Box => ui.muted(),
            Place::Page => ui.foreground(),
        };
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
            .rounded(px(8.))
            .border_1()
            .border_color(fade(color, 0.))
            .text_color(color)
            .map(|tab| match place {
                Place::Page => tab.flex_none().px(px(8.)).py(px(6.)),
                Place::Box if style.is_even => tab.flex_1().min_w_0().h_full().px(px(4.)),
                Place::Box => tab.flex_grow(1.).flex_shrink_0().h_full().px(px(8.)),
            })
            .when(is_current, |tab| tab.when_some(ui.contrast_border(), |tab, color| tab.border_color(color)))
            .map(|tab| match place {
                Place::Page if is_current => tab.bg(input_color(ui)),
                Place::Page => tab.hover(move |style| style.bg(hover)),
                Place::Box => tab.when(is_current, |tab| tab.bg(ui.color("editor.background")).shadow_sm()),
            })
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
    let bar = row(2.).id(id).role(Role::TabList).aria_label(name).flex_none().w_full().p(px(2.)).text_size(px(style.size)).font_weight(FontWeight::MEDIUM);
    let bar = match place {
        Place::Page => bar.flex_wrap().justify_center(),
        Place::Box => {
            bar.h(px(32.)).rounded(px(8.)).bg(input_color(ui)).when_contrast(ui).when(!style.is_even, |tabs| tabs.overflow_x_scroll().track_scroll(&scroll))
        }
    };
    bar.on_key_down(by_key).children(items.into_iter().enumerate().map(tab))
}

fn count_of_tab(look: &Look, number: usize) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .rounded(px(6.))
        .bg(look.first(&["button.secondaryBackground"], if look.kind.is_light() { 0xe5e5e5 } else { 0x313131 }))
        .text_color(look.first(&["button.secondaryForeground", "foreground"], 0xcccccc))
        .text_size(px(10.))
        .line_height(relative(1.5))
        .when_contrast(look)
        .child(number.to_string())
}
