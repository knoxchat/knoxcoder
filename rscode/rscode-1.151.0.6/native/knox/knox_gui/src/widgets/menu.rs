// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, Bounds, ClickEvent, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseDownEvent, ParentElement,
    Pixels, Point, RenderOnce, Rgba, Role, SharedString, StatefulInteractiveElement, Styled, Window, accesskit::Toggled, anchored, canvas, deferred, div,
    point, px, relative,
};

use super::{Button, label, row};
use crate::icons::Icon;
use crate::look::{Look, fade};
use crate::ui::Ui;

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

/// A row of a menu.
pub enum MenuItem {
    Choice(Choice),
    /// A small title above the choices of a group.
    Header(SharedString),
    Separator,
}

pub struct Choice {
    pub label: SharedString,
    /// After the label, paler.
    pub detail: Option<SharedString>,
    pub icon: Option<AnyElement>,
    /// Whether it is the one that counts now; `None` when nothing is chosen but done.
    pub is_checked: Option<bool>,
    pub color: Option<Rgba>,
    pub is_disabled: bool,
    pub run: Run,
}

impl Choice {
    pub fn new(label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self { label: label.into(), detail: None, icon: None, is_checked: None, color: None, is_disabled: false, run: Rc::new(run) }
    }

    pub fn checked(mut self, is_checked: bool) -> Self {
        self.is_checked = Some(is_checked);
        self
    }

    pub fn icon(mut self, icon: impl IntoElement) -> Self {
        self.icon = Some(icon.into_any_element());
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn color(mut self, color: Rgba) -> Self {
        self.color = Some(color);
        self
    }

    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }
}

impl From<Choice> for MenuItem {
    fn from(choice: Choice) -> Self {
        Self::Choice(choice)
    }
}

struct Open {
    is_open: bool,
    /// Where the button is.
    trigger: Bounds<Pixels>,
    focus: FocusHandle,
    focused_before: Option<FocusHandle>,
    /// The row that the arrows are on, counted among the choices that can be used.
    at: Option<usize>,
    /// The press that closed the list. When it was on the button, its click does not open it again.
    closed_by: Option<Point<Pixels>>,
}

impl Open {
    fn close(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        self.is_open = false;
        if self.focus.contains_focused(window, cx)
            && let Some(before) = self.focused_before.take()
        {
            window.focus(&before, cx);
        }
        cx.notify();
    }
}

#[derive(IntoElement)]
pub struct Menu {
    look: Rc<Look>,
    id: ElementId,
    trigger: Button,
    items: Box<dyn FnOnce() -> Vec<MenuItem>>,
    is_above: bool,
}

/// A button that opens a list. `items` is only called while it is open.
pub fn menu(ui: &Ui, id: impl Into<ElementId>, trigger: Button, items: impl FnOnce() -> Vec<MenuItem> + 'static) -> Menu {
    Menu { look: ui.look.clone(), id: id.into(), trigger, items: Box::new(items), is_above: false }
}

impl Menu {
    /// Opens upwards when there is room, as the menus of the composer.
    pub fn above(mut self) -> Self {
        self.is_above = true;
        self
    }
}

impl RenderOnce for Menu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { look, id, trigger, items, is_above } = self;
        let open: Entity<Open> = window.use_keyed_state(id.clone(), cx, |_, cx| Open {
            is_open: false,
            trigger: Bounds::default(),
            focus: cx.focus_handle(),
            focused_before: None,
            at: None,
            closed_by: None,
        });
        let toggle = open.clone();
        let trigger = trigger.on_click(move |event, window, cx| {
            toggle.update(cx, |open, cx| {
                let closed_by = open.closed_by.take();
                let has_closed = matches!(event, ClickEvent::Mouse(mouse) if Some(mouse.down.position) == closed_by);
                if open.is_open {
                    open.close(window, cx);
                } else if !has_closed {
                    (open.is_open, open.at, open.focused_before) = (true, None, window.focused(cx));
                    window.focus(&open.focus, cx);
                    cx.notify();
                }
            });
        });
        let measured = open.clone();
        let measure = canvas(move |bounds, _, cx| measured.update(cx, |open, _| open.trigger = bounds), |_, (), _, _| ()).absolute().inset_0();
        let list = open.read(cx).is_open.then(|| draw_list(&look, &open, items(), is_above, cx));
        div().relative().flex_none().child(measure).child(trigger).children(list)
    }
}

fn draw_list(look: &Rc<Look>, open: &Entity<Open>, items: Vec<MenuItem>, is_above: bool, cx: &App) -> AnyElement {
    let Open { trigger, focus, at, .. } = open.read(cx);
    let runs: Rc<Vec<Run>> = Rc::new(
        items
            .iter()
            .filter_map(|item| if let MenuItem::Choice(choice) = item { Some(choice) } else { None })
            .filter(|choice| !choice.is_disabled)
            .map(|choice| choice.run.clone())
            .collect(),
    );
    let mut index = 0;
    let rows = items.into_iter().enumerate().map(|(key, item)| match item {
        MenuItem::Separator => div().h(px(1.)).my(px(4.)).bg(fade(look.foreground(), 0.15)).into_any_element(),
        MenuItem::Header(title) => div().px(px(8.)).pt(px(6.)).pb(px(2.)).text_size(px(10.)).text_color(look.muted()).child(title).into_any_element(),
        MenuItem::Choice(choice) => {
            let is_current = !choice.is_disabled && *at == Some(index);
            index += usize::from(!choice.is_disabled);
            draw_choice(look, open, key, choice, is_current)
        }
    });
    let background = look.first(&["menu.background", "editorSuggestWidget.background"], if look.kind.is_light() { 0xffffff } else { 0x202020 });
    let (closing, keys) = (open.clone(), open.clone());
    let list = div()
        .id("menu")
        .role(Role::Menu)
        .track_focus(focus)
        .occlude()
        .min_w(px(160.))
        .max_w(px(420.))
        .max_h(px(300.))
        .overflow_y_scroll()
        .p(px(4.))
        .rounded(px(6.))
        .border_1()
        .border_color(look.border())
        .bg(background)
        .text_color(look.first(&["menu.foreground", "foreground"], 0xcccccc))
        .text_size(px(12.))
        .shadow_lg()
        .children(rows)
        .on_mouse_down_out(move |event: &MouseDownEvent, window, cx| {
            closing.update(cx, |open, cx| {
                open.closed_by = open.trigger.contains(&event.position).then_some(event.position);
                open.close(window, cx);
            });
        })
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let count = runs.len();
            let at = keys.read(cx).at;
            let next = match event.keystroke.key.as_str() {
                "down" => at.map_or(0, |at| at + 1) % count.max(1),
                "up" => at.map_or(count, |at| if at == 0 { count } else { at }).saturating_sub(1),
                "home" => 0,
                "end" => count.saturating_sub(1),
                "enter" | "space" => {
                    cx.stop_propagation();
                    if let Some(run) = at.and_then(|at| runs.get(at)) {
                        keys.update(cx, |open, cx| open.close(window, cx));
                        run(window, cx);
                    }
                    return;
                }
                "escape" | "tab" => {
                    cx.stop_propagation();
                    return keys.update(cx, |open, cx| open.close(window, cx));
                }
                _ => return,
            };
            cx.stop_propagation();
            keys.update(cx, |open, cx| {
                open.at = Some(next);
                cx.notify();
            });
        });
    let (corner, edge) = if is_above { (Anchor::BottomLeft, trigger.origin.y - px(4.)) } else { (Anchor::TopLeft, trigger.bottom() + px(4.)) };
    let place = anchored().anchor(corner).position(point(trigger.origin.x, edge)).snap_to_window_with_margin(px(8.));
    deferred(place.child(list)).with_priority(2).into_any_element()
}

fn draw_choice(look: &Rc<Look>, open: &Entity<Open>, key: usize, choice: Choice, is_current: bool) -> AnyElement {
    let Choice { label: text, detail, icon, is_checked, color, is_disabled, run } = choice;
    let role = if is_checked.is_some() { Role::MenuItemRadio } else { Role::MenuItem };
    let hover = look.first(&["menu.selectionBackground", "list.hoverBackground"], 0x094771);
    let color = color.or_else(|| (is_checked == Some(true)).then(|| look.accent()));
    let check = is_checked.map(|is_checked| div().flex_none().size(px(12.)).when(is_checked, |slot| slot.child(Icon::Check.draw(12., look.accent()))));
    let row = row(8.)
        .id(("choice", key))
        .role(role)
        .aria_label(text.clone())
        .when_some(is_checked, |row, is_checked| row.aria_toggled(Toggled::from(is_checked)))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(4.))
        .line_height(relative(1.4))
        .when_some(color, |row, color| row.text_color(color))
        .children(check)
        .children(icon)
        .child(label(text).flex_1())
        .children(detail.map(|detail| label(detail).text_size(px(11.)).text_color(look.muted())));
    if is_disabled {
        return row.aria_disabled(true).opacity(0.5).into_any_element();
    }
    let open = open.clone();
    row.when(is_current, |row| row.bg(hover))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            open.update(cx, |open, cx| open.close(window, cx));
            run(window, cx);
        })
        .into_any_element()
}

/// A field that shows one of several values and opens the list of them.
pub fn select<T: Clone + PartialEq + 'static>(
    ui: &Ui,
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    choices: Vec<(T, SharedString)>,
    current: &T,
    choose: impl Fn(T, &mut Window, &mut App) + 'static,
) -> Menu {
    let id = id.into();
    let shown = choices.iter().find(|(value, _)| value == current).map(|(_, label)| label.clone()).unwrap_or_default();
    let trigger = Button::new(ui, "select")
        .color(ui.foreground())
        .title(name)
        .picture(row(4.).child(label(shown).max_w(px(220.))).child(Icon::ChevronDown.draw(12., ui.muted())));
    let (current, choose) = (current.clone(), Rc::new(choose));
    menu(ui, id, trigger, move || {
        let item = |(value, label): (T, SharedString)| {
            let (choose, is_checked) = (choose.clone(), value == current);
            Choice::new(label, move |window, cx| choose(value.clone(), window, cx)).checked(is_checked).into()
        };
        choices.into_iter().map(item).collect()
    })
}
