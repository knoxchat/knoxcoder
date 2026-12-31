// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the panels have in common: the frame, the row that opens one, and a box that stays at its end.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Pixels, Rgba, Role, ScrollEvent, ScrollHandle, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px, relative, rgb,
};
use knox_view::controller::Controller;
use knox_view::panels::git::FileType;
use knox_view::panels::meter::Progress;

use crate::icons::Icon;
use crate::look::{Look, fade, mix, tooltip};
use crate::ui::Ui;
use crate::widgets::{Button, Control, ScrollArea, column, focus_ring, label, row, scrolls};

/// Of the texts inside a panel, and of its first row.
pub const TEXT: f32 = 12.;
pub const HEAD: f32 = 11.;
/// So near to its end, a box follows what is added there.
const NEAR_END: f32 = 8.;

/// How high the part of a panel that opens can get.
pub fn room(window: &Window) -> Pixels {
    window.viewport_size().height * 0.38
}

/// The line between the panels.
fn line(ui: &Ui) -> Rgba {
    ui.contrast_border().unwrap_or_else(|| if ui.kind.is_light() { fade(ui.primary(), 0.25) } else { ui.border() })
}

pub fn added(look: &Look) -> Rgba {
    rgb(if look.kind.is_light() { 0x15803d } else { 0x98c379 })
}

pub fn removed(look: &Look) -> Rgba {
    rgb(if look.kind.is_light() { 0xb91c1c } else { 0xe06c75 })
}

/// Current, running and done.
pub fn bright(ui: &Ui) -> Rgba {
    if ui.kind.is_light() { ui.accent() } else { rgb(0x56b6c2) }
}

/// The arrow and the icon in the first row.
pub fn icon_color(ui: &Ui) -> Rgba {
    if ui.kind.is_light() { ui.accent() } else { ui.muted() }
}

pub fn panel(ui: &Ui, id: &'static str) -> Stateful<Div> {
    column(0.).id(id).w_full().border_t_1().border_color(line(ui))
}

/// The first row of a panel, which opens and closes it. `name` says all of it; `inside` is drawn after the arrow.
pub fn head(
    ui: &Ui,
    is_open: bool,
    name: impl Into<SharedString>,
    inside: impl IntoIterator<Item = AnyElement>,
    set_open: impl Fn(&Arc<Controller>, bool) + 'static,
) -> Control {
    let arrow = if is_open { Icon::ChevronDown } else { Icon::ChevronRight };
    toggle(ui, name, is_open)
        .on_click(ui.act(move |controller| set_open(controller, !is_open)))
        .child(arrow.draw(13., icon_color(ui)))
        .children(inside.into_iter().collect::<Vec<_>>())
}

/// A row that opens what is below it.
pub fn toggle(ui: &Ui, name: impl Into<SharedString>, is_open: bool) -> Control {
    focus_ring(&ui.look, row(6.).id("head"))
        .role(Role::Button)
        .aria_label(name)
        .aria_expanded(is_open)
        .tab_index(0)
        .flex_1()
        .min_h(px(28.))
        .px(px(10.))
        .border_1()
        .border_color(fade(ui.primary(), 0.))
        .cursor_pointer()
        .hover(|style| style.opacity(0.8))
}

/// The first row with the buttons at its end.
pub fn head_row(head: Control, buttons: impl IntoIterator<Item = Button>) -> Div {
    let buttons: Vec<_> = buttons.into_iter().collect();
    let end = (!buttons.is_empty()).then(|| row(2.).flex_none().pr(px(8.)).children(buttons));
    row(0.).w_full().child(head).children(end)
}

pub fn title(ui: &Ui, text: impl Into<SharedString>) -> Div {
    label(text).text_size(px(HEAD)).font_weight(FontWeight::MEDIUM).text_color(ui.foreground())
}

/// The small texts after the title.
pub fn stats() -> Div {
    row(6.).ml(px(4.)).text_size(px(10.))
}

/// The cross at the end of the first row.
pub fn dismiss(ui: &Ui, name: &str) -> Button {
    Button::new(ui, "dismiss").color(ui.muted()).icon(Icon::X, 12.).title(ui.text(name))
}

/// What opens below the first row. It scrolls when it is higher than `room`.
pub fn body(ui: &Ui, room: Pixels) -> ScrollArea {
    scrolls(ui, "body").w_full().max_h(room).px(px(8.)).pt(px(4.)).pb(px(6.)).border_t_1().border_color(fade(line(ui), 0.6))
}

/// Makes the box around a longer text of `part`.
pub fn text_box<E: Styled>(ui: &Ui, part: E) -> E {
    part.w_full().min_w_0().px(px(8.)).py(px(6.)).rounded(px(4.)).bg(fade(ui.foreground(), 0.06))
}

/// A small button in a row, without a border.
pub fn action(ui: &Ui, id: &'static str, text: &str) -> Button {
    Button::new(ui, id).color(bright(ui)).text_size(HEAD).label(ui.text(text))
}

/// The thin bar below a first row. `name`: for a screen reader, because a bar says nothing.
pub fn bar(ui: &Ui, name: SharedString, part: f32, is_warning: bool) -> Stateful<Div> {
    let fill = if is_warning { ui.first(&["charts.orange", "editorWarning.foreground"], 0xfd7e14) } else { ui.primary() };
    let track = ui.contrast_border().map_or(fade(ui.primary(), 0.16), |edge| fade(edge, 0.3));
    div()
        .id("bar")
        .role(Role::ProgressIndicator)
        .aria_label(name)
        .aria_numeric_value(f64::from(part * 100.).round())
        .aria_min_numeric_value(0.)
        .aria_max_numeric_value(100.)
        .h(px(2.))
        .mx(px(10.))
        .rounded_full()
        .overflow_hidden()
        .bg(track)
        .child(div().h_full().w(relative(part.clamp(0., 1.))).rounded_full().bg(fill))
}

pub fn limit_bar(ui: &Ui, name: SharedString, progress: Progress) -> Stateful<Div> {
    bar(ui, name, progress.percent as f32 / 100., progress.is_near_limit)
}

/// The badge of a file's type, or a gear.
pub fn file_type(ui: &Ui, file_type: &FileType, cx: &gpui::App) -> Div {
    // Some of these colours are nearly those of a theme's background.
    let color = mix(rgb(file_type.color), rgb(if ui.kind.is_light() { 0x000000 } else { 0xffffff }), 0.75);
    let badge = div().flex_none().w(px(24.)).flex().items_center().justify_center().text_size(px(9.)).font_weight(FontWeight::SEMIBOLD).text_color(color);
    if file_type.is_config { badge.child(ui.shell.codicon("settings-gear", 12., color, cx)) } else { badge.child(SharedString::from(file_type.label.clone())) }
}

/// `+3 -1`, without what is zero.
pub fn line_counts(ui: &Ui, additions: u32, deletions: u32) -> Vec<AnyElement> {
    let count = |sign: &str, count: u32, color: Rgba| (count > 0).then(|| div().text_color(color).child(format!("{sign}{count}")).into_any_element());
    [count("+", additions, added(ui)), count("-", deletions, removed(ui))].into_iter().flatten().collect()
}

pub fn counts_text(additions: u32, deletions: u32) -> String {
    let count = |sign: &str, count: u32| if count > 0 { format!(" {sign}{count}") } else { String::new() };
    count("+", additions) + &count("-", deletions)
}

/// A short text in a row whose whole length is in the tooltip.
pub fn hinted(id: &'static str, text: impl Into<SharedString>, hint: impl Into<SharedString>) -> Stateful<Div> {
    label(text).id(id).tooltip(tooltip(hint))
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Following {
    #[default]
    Yes,
    /// The user scrolled up to read.
    No,
    /// The user scrolls down again and may reach the end.
    Returning,
}

/// Keeps a box at the end of what grows in it, until the user scrolls up.
#[derive(Clone, Default)]
pub struct Follow(Rc<Cell<Following>>);

impl Follow {
    pub fn on_wheel(&self) -> impl Fn(&ScrollEvent, &mut Window, &mut gpui::App) + 'static {
        let follows = self.0.clone();
        move |event, window, _| {
            let down = -f32::from(event.delta.pixel_delta(window.line_height()).y);
            if down < 0. {
                follows.set(Following::No);
            } else if down > 0. && follows.get() == Following::No {
                follows.set(Following::Returning);
            }
        }
    }

    /// Whether the box is to be at its end in this frame. `scroll`: as the last frame left it.
    pub fn follows(&self, scroll: &ScrollHandle) -> bool {
        let is_near = f32::from(scroll.max_offset().y + scroll.offset().y) <= NEAR_END;
        if self.0.get() == Following::Returning && is_near {
            self.0.set(Following::Yes);
        }
        self.0.get() == Following::Yes
    }

    pub fn restart(&self) {
        self.0.set(Following::Yes);
    }
}
