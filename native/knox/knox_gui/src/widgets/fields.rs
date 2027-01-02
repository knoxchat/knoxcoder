// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::rc::Rc;

use gpui::{
    App, AppContext, Div, ElementId, Entity, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, RenderOnce, Rgba, SharedString, Styled,
    Window, div, px,
};
use gpui::{Subscription, prelude::FluentBuilder};

use super::{Button, ButtonKind, label, row, text_menu};
use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::icons::Icon;
use crate::look::{Look, fade};
use crate::ui::Ui;

impl FieldStyle {
    /// Of a field in a form.
    pub fn of(look: &Look, size: f32) -> Self {
        let color = look.first(&["input.foreground", "foreground"], 0xcccccc);
        Self {
            font: gpui::font(look.font.clone()),
            size,
            line_height: (size * 1.45).round(),
            color,
            placeholder: look.first(&["input.placeholderForeground"], 0x989898),
            caret: look.first(&["editorCursor.foreground"], 0xaeafad),
            selection: look.first(&["editor.selectionBackground"], 0x264f78),
            chip: (look.accent(), fade(look.primary(), 0.15)),
        }
    }
}

/// The box around a field in a form.
pub fn input_box(look: &Rc<Look>, field: &Entity<TextField>, window: &Window, cx: &App) -> Div {
    let is_focused = field.read(cx).focus_handle(cx).is_focused(window);
    let border = if is_focused { look.first(&["focusBorder"], 0x159994) } else { look.first(&["input.border", "widget.border"], 0x454545) };
    div()
        .w_full()
        .min_w_0()
        .px(px(8.))
        .py(px(5.))
        .rounded(px(4.))
        .border_1()
        .border_color(border)
        .bg(look.first(&["input.background"], 0x313131))
        .child(text_menu(look, field, div().id("text").w_full().child(field.clone())))
}

/// A select with an edge, as wide as what it shows. `radius`: of its corners, which are those of the fields beside it.
pub fn select_box(look: &Look, radius: f32, select: impl IntoElement) -> Div {
    let edge = look.first(&["dropdown.border", "input.border"], 0x3c3c3c);
    let framed = div().min_w_0().overflow_hidden().child(select);
    // In high contrast it has the edge of every button.
    let has_edge = look.contrast_border().is_some();
    let framed = if has_edge { framed } else { framed.rounded(px(radius)).border_1().border_color(edge).bg(input_color(look)) };
    div().flex().min_w_0().max_w_full().child(framed)
}

/// The box around a field that searches.
pub fn search_box(look: &Rc<Look>, field: &Entity<TextField>, window: &Window, cx: &App) -> Div {
    let lens = div().absolute().left(px(9.)).top_0().bottom_0().flex().items_center().child(Icon::Search.draw(14., look.muted()));
    div().relative().flex_1().min_w_0().child(input_box(look, field, window, cx).pl(px(29.))).child(lens)
}

pub fn input_color(look: &Look) -> Rgba {
    look.first(&["input.background"], 0x313131)
}

type OnChange = Rc<dyn Fn(f64, &mut Window, &mut App)>;

/// A number between two buttons that change it by one step. The arrow keys do the same.
#[derive(IntoElement)]
pub struct NumberField {
    look: Rc<Look>,
    id: ElementId,
    name: SharedString,
    texts: [SharedString; 2],
    value: f64,
    range: (f64, f64),
    step: f64,
    suffix: Option<SharedString>,
    on_change: OnChange,
}

pub fn number_field(
    ui: &Ui,
    id: impl Into<ElementId>,
    name: impl Into<SharedString>,
    value: f64,
    range: (f64, f64),
    on_change: impl Fn(f64, &mut Window, &mut App) + 'static,
) -> NumberField {
    let texts = [ui.text("decreaseValue"), ui.text("increaseValue")];
    let value = if value.is_finite() { value } else { range.0 };
    NumberField { look: ui.look.clone(), id: id.into(), name: name.into(), texts, value, range, step: 1., suffix: None, on_change: Rc::new(on_change) }
}

impl NumberField {
    pub fn step(mut self, step: f64) -> Self {
        self.step = step;
        self
    }

    pub fn suffix(mut self, suffix: impl Into<SharedString>) -> Self {
        self.suffix = Some(suffix.into());
        self
    }
}

/// The nearest value that can be, without the noise of adding fractions.
fn fit(value: f64, (least, most): (f64, f64)) -> f64 {
    ((value * 1e6).round() / 1e6).clamp(least, most)
}

struct Editing {
    field: Entity<TextField>,
    /// What the last frame got. The listeners of the field live longer than that.
    value: f64,
    range: (f64, f64),
    on_change: OnChange,
    _events: Subscription,
}

impl Editing {
    /// Takes what the user typed; what is no number goes back.
    fn commit(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) {
        let typed = self.field.read(cx).text().trim().parse().ok().filter(|value: &f64| value.is_finite());
        let value = typed.map_or(self.value, |typed| fit(typed, self.range));
        self.field.update(cx, |field, cx| field.set_text(&value.to_string(), cx));
        if value != self.value {
            let on_change = self.on_change.clone();
            window.defer(cx, move |window, cx| on_change(value, window, cx));
        }
    }
}

impl RenderOnce for NumberField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { look, id, name, texts, value, range, step, suffix, on_change } = self;
        let editing = window.use_keyed_state(id.clone(), cx, |window, cx| {
            let field = cx.new(|cx| TextField::new(FieldOptions::line(name.clone()), FieldStyle::of(&look, 12.), window, cx));
            field.update(cx, |field, cx| field.set_text(&value.to_string(), cx));
            let events = cx.subscribe_in(&field, window, |editing: &mut Editing, _, event, window, cx| {
                if matches!(event, FieldEvent::Enter | FieldEvent::Blurred) {
                    editing.commit(window, cx);
                }
            });
            Editing { field, value, range, on_change: on_change.clone(), _events: events }
        });
        let field = editing.update(cx, |editing, cx| {
            if editing.value != value {
                editing.field.update(cx, |field, cx| field.set_text(&value.to_string(), cx));
            }
            (editing.value, editing.range, editing.on_change) = (value, range, on_change.clone());
            editing.field.clone()
        });
        field.update(cx, |field, cx| field.set_style(FieldStyle::of(&look, 12.), cx));
        let by = |change: f64| {
            let on_change = on_change.clone();
            move |window: &mut Window, cx: &mut App| {
                let next = fit(value + change, range);
                if next != value {
                    on_change(next, window, cx);
                }
            }
        };
        let step_button = |id: &'static str, sign: &'static str, name: SharedString, change: f64, is_disabled: bool| {
            let press = by(change);
            Button::with_look(&look, id)
                .kind(ButtonKind::Outlined)
                .label(sign)
                .title(name)
                .disabled(is_disabled)
                .on_click(move |_, window, cx| press(window, cx))
        };
        let (up, down) = (by(step), by(-step));
        let [less, more] = texts;
        row(4.)
            .id(id)
            // Before the field, for which they are keys of the caret.
            .capture_key_down(move |event: &KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "up" => up(window, cx),
                    "down" => down(window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            })
            .child(step_button("less", "−", less, -step, value <= range.0))
            .child(input_box(&look, &field, window, cx).w(px(72.)))
            .child(step_button("more", "+", more, step, value >= range.1))
            .when_some(suffix, |field, suffix| field.child(label(suffix).text_size(px(12.)).text_color(look.muted())))
    }
}
