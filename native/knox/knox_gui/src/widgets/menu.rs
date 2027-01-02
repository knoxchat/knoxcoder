// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, Bounds, ClickEvent, Div, ElementId, Entity, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, RenderOnce, Rgba, Role, SharedString, Size, Stateful, StatefulInteractiveElement, Styled, Window,
    accesskit::Toggled, anchored, canvas, deferred, div, point, px, relative, size,
};

use super::{Button, Scroll, label, row};
use crate::field::TextField;
use crate::icons::Icon;
use crate::look::{Look, fade, tooltip};
use crate::ui::Ui;

type Run = Rc<dyn Fn(&mut Window, &mut App)>;

const LEAST_WIDTH: f32 = 160.;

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
    /// Below the label, small and paler: what it does.
    pub note: Option<SharedString>,
    pub icon: Option<AnyElement>,
    /// Whether it is the one that counts now; `None` when nothing is chosen but done.
    pub is_checked: Option<bool>,
    pub color: Option<Rgba>,
    pub is_disabled: bool,
    pub run: Run,
    /// It is on or off by itself, not one of several.
    is_toggle: bool,
    tooltip: Option<SharedString>,
    /// Small buttons that show at the end of the row under the mouse.
    actions: Vec<(Icon, SharedString, Rgba, Run)>,
}

impl Choice {
    pub fn new(label: impl Into<SharedString>, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self {
            label: label.into(),
            detail: None,
            note: None,
            icon: None,
            is_checked: None,
            color: None,
            is_disabled: false,
            run: Rc::new(run),
            is_toggle: false,
            tooltip: None,
            actions: Vec::new(),
        }
    }

    pub fn toggle(mut self, is_on: bool) -> Self {
        (self.is_checked, self.is_toggle) = (Some(is_on), true);
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn action(mut self, icon: Icon, title: impl Into<SharedString>, color: Rgba, run: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.actions.push((icon, title.into(), color, Rc::new(run)));
        self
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

    pub fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.note = Some(note.into());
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
    scroll: Scroll,
    /// The press that closed the list. When it was on the button, its click does not open it again.
    closed_by: Option<Point<Pixels>>,
}

impl Open {
    fn closed(cx: &mut App) -> Self {
        Self {
            is_open: false,
            trigger: Bounds::default(),
            focus: cx.focus_handle(),
            focused_before: None,
            at: None,
            scroll: Scroll::default(),
            closed_by: None,
        }
    }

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
    ends_at_button: bool,
    least_width: f32,
    starts_on_choice: bool,
    on_open: Option<Run>,
}

/// A button that opens a list. `items` is only called while it is open.
pub fn menu(ui: &Ui, id: impl Into<ElementId>, trigger: Button, items: impl FnOnce() -> Vec<MenuItem> + 'static) -> Menu {
    Menu {
        look: ui.look.clone(),
        id: id.into(),
        trigger,
        items: Box::new(items),
        is_above: false,
        ends_at_button: false,
        least_width: LEAST_WIDTH,
        starts_on_choice: false,
        on_open: None,
    }
}

impl Menu {
    /// Opens upwards when there is room, as the menus of the composer.
    pub fn above(mut self) -> Self {
        self.is_above = true;
        self
    }

    /// Its right edge is that of the button.
    pub fn at_end(mut self) -> Self {
        self.ends_at_button = true;
        self
    }

    pub fn min_width(mut self, width: f32) -> Self {
        self.least_width = width;
        self
    }

    /// The arrows start on the choice that counts now, else on the first.
    pub fn starts_on_choice(mut self) -> Self {
        self.starts_on_choice = true;
        self
    }

    pub fn on_open(mut self, on_open: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_open = Some(Rc::new(on_open));
        self
    }

    /// The list does not open.
    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.trigger.is_disabled = is_disabled;
        self
    }
}

impl RenderOnce for Menu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { look, id, trigger, items, is_above, ends_at_button, least_width, starts_on_choice, on_open } = self;
        let open: Entity<Open> = window.use_keyed_state(id.clone(), cx, |_, cx| Open::closed(cx));
        let is_open = open.read(cx).is_open;
        let items = is_open.then(items);
        if let Some(items) = items.as_ref().filter(|_| starts_on_choice && open.read(cx).at.is_none()) {
            let mut usable = items.iter().filter_map(|item| if let MenuItem::Choice(choice) = item { Some(choice) } else { None }).filter(|it| !it.is_disabled);
            let at = usable.position(|choice| choice.is_checked == Some(true)).unwrap_or(0);
            open.update(cx, |open, _| open.at = Some(at));
        }
        let show: Run = {
            let open = open.clone();
            Rc::new(move |window, cx| {
                open.update(cx, |open, cx| {
                    (open.is_open, open.at, open.focused_before) = (true, None, window.focused(cx));
                    window.focus(&open.focus, cx);
                    cx.notify();
                });
                if let Some(on_open) = &on_open {
                    on_open(window, cx);
                }
            })
        };
        let (toggle, show_by_key) = (open.clone(), show.clone());
        let is_disabled = trigger.is_disabled;
        let trigger = trigger.expanded(is_open).on_click(move |event, window, cx| {
            let opens = toggle.update(cx, |open, cx| {
                let closed_by = open.closed_by.take();
                let has_closed = matches!(event, ClickEvent::Mouse(mouse) if Some(mouse.down.position) == closed_by);
                if open.is_open {
                    open.close(window, cx);
                    return false;
                }
                !has_closed
            });
            if opens {
                show(window, cx);
            }
        });
        let measured = open.clone();
        let measure = canvas(move |bounds, _, cx| measured.update(cx, |open, _| open.trigger = bounds), |_, (), _, _| ()).absolute().inset_0();
        let list = items.map(|items| draw_list(&look, &open, items, (is_above, ends_at_button), (least_width, most(window, 300.)), cx));
        div()
            .relative()
            .min_w_0()
            .map(|menu| if trigger.can_shrink { menu } else { menu.flex_none() })
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if !is_disabled && !is_open && matches!(event.keystroke.key.as_str(), "up" | "down") && !event.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    show_by_key(window, cx);
                }
            })
            .child(measure)
            .child(trigger)
            .children(list)
    }
}

#[derive(IntoElement)]
pub struct ContextMenu {
    look: Rc<Look>,
    id: ElementId,
    area: Stateful<Div>,
    items: Rc<dyn Fn(&App) -> Vec<MenuItem>>,
    field: Option<Entity<TextField>>,
}

/// Opens a list at the mouse after a right click on `area`, unless there are no items.
pub fn context_menu(look: &Rc<Look>, id: impl Into<ElementId>, area: Stateful<Div>, items: impl Fn(&App) -> Vec<MenuItem> + 'static) -> ContextMenu {
    ContextMenu { look: look.clone(), id: id.into(), area, items: Rc::new(items), field: None }
}

/// The commands of a text field after a right click on `area`, in which the field is.
pub fn text_menu(look: &Rc<Look>, field: &Entity<TextField>, area: Stateful<Div>) -> ContextMenu {
    let texts = look.clone();
    let runs = field.clone();
    let items = move |cx: &App| {
        let item = |name: &str, command: &'static str| {
            let (field, can_run) = (runs.clone(), runs.read(cx).can_run(command));
            let run = move |window: &mut Window, cx: &mut App| _ = field.update(cx, |field, cx| field.run_command(command, window, cx));
            Choice::new(texts.text(name), run).disabled(!can_run).into()
        };
        vec![
            item("undo", "undo"),
            item("redo", "redo"),
            MenuItem::Separator,
            item("cut", "editor.action.clipboardCutAction"),
            item("copy", "editor.action.clipboardCopyAction"),
            item("paste", "editor.action.clipboardPasteAction"),
            MenuItem::Separator,
            item("selectAll", "editor.action.selectAll"),
        ]
    };
    ContextMenu { field: Some(field.clone()), ..context_menu(look, ("text-menu", field.entity_id()), area, items) }
}

impl RenderOnce for ContextMenu {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { look, id, area, items, field } = self;
        let open: Entity<Open> = window.use_keyed_state(id, cx, |_, cx| Open::closed(cx));
        let list = open.read(cx).is_open.then(|| draw_list(&look, &open, items(cx), (false, false), (LEAST_WIDTH, most(window, 300.)), cx));
        area.on_mouse_down(MouseButton::Right, move |event, window, cx| {
            if items(cx).is_empty() {
                return;
            }
            cx.stop_propagation();
            if let Some(field) = &field {
                let menu = open.read(cx).focus.clone();
                field.update(cx, |field, cx| field.open_menu(&menu, window, cx));
            }
            open.update(cx, |open, cx| {
                open.trigger = Bounds::new(event.position, Size::default());
                (open.is_open, open.at, open.focused_before) = (true, None, window.focused(cx));
                window.focus(&open.focus, cx);
                cx.notify();
            });
        })
        .children(list)
    }
}

type Items = Box<dyn FnOnce() -> Vec<MenuItem>>;

/// A list at a place that the state of a page opened, not a button.
#[derive(IntoElement)]
pub struct MenuAt {
    look: Rc<Look>,
    id: ElementId,
    at: Point<Pixels>,
    items: Items,
    close: Run,
}

/// Is drawn while the list is open. `close` runs when it should not be any more. A list at another place needs another id.
pub fn menu_at(
    ui: &Ui,
    id: impl Into<ElementId>,
    at: Point<Pixels>,
    items: impl FnOnce() -> Vec<MenuItem> + 'static,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> MenuAt {
    MenuAt { look: ui.look.clone(), id: id.into(), at, items: Box::new(items), close: Rc::new(close) }
}

impl RenderOnce for MenuAt {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { look, id, at, items, close } = self;
        let open = window.use_keyed_state(id, cx, |window, cx| {
            let open = Open { is_open: true, trigger: Bounds::new(at, Size::default()), focused_before: window.focused(cx), ..Open::closed(cx) };
            window.focus(&open.focus, cx);
            open
        });
        if open.read(cx).is_open {
            return draw_list(&look, &open, items(), (false, false), (LEAST_WIDTH, most(window, f32::MAX)), cx);
        }
        window.defer(cx, move |window, cx| close(window, cx));
        div().into_any_element()
    }
}

/// The most that a list takes, for it never leaves the window.
fn most(window: &Window, height: f32) -> Size<Pixels> {
    let room = window.viewport_size() - size(px(16.), px(16.));
    room.max(&size(px(LEAST_WIDTH), px(0.))).min(&size(px(420.), px(height)))
}

fn draw_list(
    look: &Rc<Look>,
    open: &Entity<Open>,
    items: Vec<MenuItem>,
    (is_above, is_at_end): (bool, bool),
    (least_width, most): (f32, Size<Pixels>),
    cx: &App,
) -> AnyElement {
    let Open { trigger, focus, at, scroll, .. } = open.read(cx);
    // Where the choices that can be used are among the rows.
    let places: Vec<usize> =
        items.iter().enumerate().filter(|(_, item)| matches!(item, MenuItem::Choice(choice) if !choice.is_disabled)).map(|(row, _)| row).collect();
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
    let list = scroll
        .area(look, "menu")
        .role(Role::Menu)
        .track_focus(focus)
        .occlude()
        .min_w(px(least_width))
        .max_w(most.width)
        .max_h(most.height)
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
                if let Some(row) = places.get(next) {
                    open.scroll.scroll_to_item(*row);
                }
                cx.notify();
            });
        });
    let corner = match (is_above, is_at_end) {
        (true, false) => Anchor::BottomLeft,
        (true, true) => Anchor::BottomRight,
        (false, false) => Anchor::TopLeft,
        (false, true) => Anchor::TopRight,
    };
    let x = if is_at_end { trigger.right() } else { trigger.origin.x };
    let y = if is_above { trigger.origin.y - px(4.) } else { trigger.bottom() + px(4.) };
    let place = anchored().anchor(corner).position(point(x, y)).snap_to_window_with_margin(px(8.));
    deferred(place.child(list)).with_priority(2).into_any_element()
}

fn draw_choice(look: &Rc<Look>, open: &Entity<Open>, key: usize, choice: Choice, is_current: bool) -> AnyElement {
    let Choice { label: text, detail, note, icon, is_checked, color, is_disabled, run, is_toggle, tooltip: hint, actions } = choice;
    let role = match is_checked {
        Some(_) if is_toggle => Role::MenuItemCheckBox,
        Some(_) => Role::MenuItemRadio,
        None => Role::MenuItem,
    };
    // The colours of the texts in the row stay, so its ground is only a little stronger.
    let hover = fade(look.foreground(), 0.1);
    let color = color.or_else(|| (is_checked == Some(true)).then(|| look.accent()));
    let check = is_checked.map(|is_checked| div().flex_none().size(px(12.)).when(is_checked, |slot| slot.child(Icon::Check.draw(12., look.accent()))));
    let row = row(8.)
        .id(("choice", key))
        .role(role)
        .aria_label(text.clone())
        .when_some(note.clone(), |row, note| row.aria_description(note))
        .when_some(is_checked, |row, is_checked| row.aria_toggled(Toggled::from(is_checked)))
        .px(px(8.))
        .py(px(4.))
        .rounded(px(4.))
        .line_height(relative(1.4))
        .when_some(color, |row, color| row.text_color(color))
        .children(check)
        .children(icon)
        .child(div().flex_1().min_w_0().child(label(text)).children(note.map(|note| div().text_size(px(10.)).text_color(look.muted()).child(note))))
        .children(detail.map(|detail| label(detail).text_size(px(11.)).text_color(look.muted())))
        .when_some(hint, |row, hint| row.tooltip(tooltip(hint)));
    let has_actions = !actions.is_empty();
    let actions = actions.into_iter().enumerate().map(|(index, (icon, title, color, run))| {
        let open = open.clone();
        Button::with_look(look, ("action", index)).color(color).icon(icon, 12.).title(title).on_click(move |_, window, cx| {
            open.update(cx, |open, cx| open.close(window, cx));
            run(window, cx);
        })
    });
    let actions =
        super::row(2.).flex_none().invisible().when(is_current, |actions| actions.visible()).group_hover("choice", |style| style.visible()).children(actions);
    let row = row.when(has_actions, |row| row.group("choice").child(actions));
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
    // Several of them can be in one part.
    let trigger = Button::new(ui, id.clone())
        .color(ui.foreground())
        .title(name)
        .value(shown.clone())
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
