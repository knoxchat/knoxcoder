// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, ClickEvent, ElementId, InteractiveElement, IntoElement, ParentElement, RenderOnce, Rgba, Role, SharedString, StatefulInteractiveElement,
    Styled, Window, accesskit::Toggled, div, px, relative,
};

use super::{Control, focus_ring, reveals};
use crate::icons::Icon;
use crate::look::{Look, fade, mix, tooltip};
use crate::ui::Ui;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonKind {
    /// Teal on nothing, as in the bars of the chat.
    #[default]
    Plain,
    /// The main action of a form or a dialog.
    Filled,
    /// The other actions next to a filled one.
    Outlined,
    /// Deletes something.
    Danger,
    /// The two buttons of VS Code, for a page that looks like a part of it.
    Primary,
    Secondary,
}

type OnClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A button with an icon, a text, or both.
#[derive(IntoElement)]
pub struct Button {
    look: Rc<Look>,
    id: ElementId,
    kind: ButtonKind,
    icon: Option<AnyElement>,
    /// After the label.
    end: Vec<AnyElement>,
    label: Option<SharedString>,
    title: Option<SharedString>,
    name: Option<SharedString>,
    value: Option<SharedString>,
    color: Option<Rgba>,
    is_selected: Option<bool>,
    pub(super) is_disabled: bool,
    is_expanded: Option<bool>,
    pub(super) can_shrink: bool,
    size: f32,
    is_wide: bool,
    on_click: Option<OnClick>,
}

impl Button {
    pub fn new(ui: &Ui, id: impl Into<ElementId>) -> Self {
        Self::with_look(&ui.look, id)
    }

    pub fn with_look(look: &Rc<Look>, id: impl Into<ElementId>) -> Self {
        Self {
            look: look.clone(),
            id: id.into(),
            kind: ButtonKind::Plain,
            icon: None,
            end: Vec::new(),
            label: None,
            title: None,
            name: None,
            value: None,
            color: None,
            is_selected: None,
            is_disabled: false,
            is_expanded: None,
            can_shrink: false,
            size: 12.,
            is_wide: false,
            on_click: None,
        }
    }

    /// In the colour of the text; set [`Self::color`] before.
    pub fn icon(self, icon: Icon, size: f32) -> Self {
        let color = self.text_color();
        self.picture(icon.draw(size, color))
    }

    pub fn picture(mut self, picture: impl IntoElement) -> Self {
        self.icon = Some(picture.into_any_element());
        self
    }

    /// After the label, such as the arrow of what opens a list.
    pub fn end(mut self, end: impl IntoElement) -> Self {
        self.end.push(end.into_any_element());
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    /// For a screen reader, when the title says more than the name.
    pub fn name(mut self, name: impl Into<SharedString>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// What is chosen now, for a screen reader: the button opens a list to choose from.
    pub fn value(mut self, value: impl Into<SharedString>) -> Self {
        self.value = Some(value.into());
        self
    }

    /// The tooltip, and the name for a screen reader. A button without a label needs it.
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn kind(mut self, kind: ButtonKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn color(mut self, color: Rgba) -> Self {
        self.color = Some(color);
        self
    }

    /// The button is on or off.
    pub fn selected(mut self, is_selected: bool) -> Self {
        self.is_selected = Some(is_selected);
        self
    }

    pub fn disabled(mut self, is_disabled: bool) -> Self {
        self.is_disabled = is_disabled;
        self
    }

    /// What the button opens is open.
    pub fn expanded(mut self, is_expanded: bool) -> Self {
        self.is_expanded = Some(is_expanded);
        self
    }

    /// The label ends in `…` where the room does.
    pub fn shrinks(mut self) -> Self {
        self.can_shrink = true;
        self
    }

    /// Of the text.
    pub fn text_size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }

    /// Takes its share of the row, as the answers to a question do.
    pub fn wide(mut self) -> Self {
        self.is_wide = true;
        self
    }

    pub fn on_click(mut self, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Box::new(on_click));
        self
    }

    fn text_color(&self) -> Rgba {
        self.color.unwrap_or_else(|| match self.kind {
            ButtonKind::Plain => self.look.accent(),
            ButtonKind::Filled => self.look.on_fill(),
            ButtonKind::Outlined => self.look.foreground(),
            ButtonKind::Danger => gpui::rgb(0xffffff),
            ButtonKind::Primary => self.look.first(&["button.foreground"], 0xffffff),
            ButtonKind::Secondary => self.look.first(&["button.secondaryForeground", "foreground"], 0xcccccc),
        })
    }
}

impl RenderOnce for Button {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let color = self.text_color();
        let Self { look, id, kind, icon, end, label, title, name, value, is_selected, is_disabled, is_expanded, can_shrink, size, is_wide, on_click, .. } =
            self;
        let black = gpui::rgb(0x000000);
        let (fill, hover) = match kind {
            ButtonKind::Plain => (None, fade(look.primary(), 0.12)),
            ButtonKind::Filled => (Some(look.fill()), mix(look.fill(), black, 0.86)),
            ButtonKind::Outlined => (None, fade(look.foreground(), 0.07)),
            ButtonKind::Danger => (Some(gpui::rgb(0xc72e2e)), gpui::rgb(0xa82525)),
            ButtonKind::Primary => (Some(look.color("button.background")), look.color("button.hoverBackground")),
            ButtonKind::Secondary => (Some(look.color("button.secondaryBackground")), look.color("button.secondaryHoverBackground")),
        };
        let border = match kind {
            ButtonKind::Outlined => fade(look.foreground(), 0.22),
            ButtonKind::Primary | ButtonKind::Secondary => (look.theme)("button.border").or(look.contrast_border()).unwrap_or(fade(black, 0.)),
            _ => look.contrast_border().unwrap_or(fade(black, 0.)),
        };
        let name = name.or_else(|| title.clone()).or_else(|| label.clone()).unwrap_or_default();
        let button = div()
            .id(id)
            .role(if value.is_some() { Role::ComboBox } else { Role::Button })
            .aria_label(name)
            .when_some(value, |button, value| button.aria_value(value))
            .flex()
            .map(|button| if can_shrink { button.min_w_0() } else { button.flex_none() })
            .items_center()
            .justify_center()
            .gap(px(4.))
            .border_1()
            .border_color(border)
            .line_height(relative(1.2))
            .text_size(px(size))
            .text_color(color)
            .when_some(fill, |button, fill| button.bg(fill))
            .map(|button| match kind {
                ButtonKind::Plain => button.px(px(5.)).py(px(1.)).rounded_full(),
                ButtonKind::Primary | ButtonKind::Secondary => button.px(px(8.)).py(px(2.)).rounded(px(4.)),
                _ => button.px(px(13.)).py(px(4.)).rounded(px(8.)),
            })
            .when_some(is_selected, |button, is_selected| {
                button
                    .aria_toggled(Toggled::from(is_selected))
                    // One that is filled shows it by that.
                    .when(is_selected && fill.is_none(), |button| button.bg(fade(look.primary(), 0.2)))
            })
            .when_some(is_expanded, |button, is_expanded| button.aria_expanded(is_expanded))
            .children(icon)
            .children(label.map(|label| if can_shrink { super::label(label) } else { div().whitespace_nowrap().child(label) }))
            .children(end)
            .when_some(title, |button, title| button.tooltip(tooltip(title)))
            .when(is_wide, |button| button.flex_1().min_h(px(30.)).rounded_full());
        if is_disabled {
            return reveals(button.aria_disabled(true).opacity(0.5).cursor_not_allowed());
        }
        focus_ring(&look, button).tab_index(0).cursor_pointer().hover(move |style| style.bg(hover)).when_some(on_click, |button, on_click| {
            button.on_click(move |event, window, cx| {
                cx.stop_propagation();
                on_click(event, window, cx);
            })
        })
    }
}

/// Text that acts like a button, underlined under the mouse.
pub fn link(ui: &Ui, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Control {
    let text = text.into();
    reveals(div().id(id))
        .role(Role::Button)
        .aria_label(text.clone())
        .tab_index(0)
        .cursor_pointer()
        .text_color(ui.accent())
        .hover(|style| style.text_color(gpui::rgb(0x1cc1bb)).underline())
        .focus_visible(|style| style.underline())
        .child(text)
}

/// Opens and closes what is below it.
pub fn chevron(ui: &Ui, id: impl Into<ElementId>, is_open: bool) -> Button {
    let title = ui.text(if is_open { "collapse" } else { "expand" });
    let icon = Icon::ChevronDown.draw(14., ui.accent());
    let icon = if is_open { icon } else { icon.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.75))) };
    Button::new(ui, id).picture(icon).title(title)
}

/// `size` is the height; 2.x has 12 in rows and 16 in forms.
pub fn switch(ui: &Ui, id: impl Into<ElementId>, name: impl Into<SharedString>, is_on: bool, size: f32) -> Control {
    let track = if is_on { ui.primary() } else { (ui.theme)("input.background").unwrap_or(fade(gpui::rgb(0x787878), 0.3)) };
    let thumb = if is_on { gpui::rgb(0xffffff) } else { gpui::rgb(0x6e6e77) };
    let edge = ui.contrast_border().unwrap_or(fade(ui.foreground(), 0.2));
    focus_ring(&ui.look, div().id(id))
        .role(Role::Switch)
        .aria_label(name)
        .aria_toggled(Toggled::from(is_on))
        .tab_index(0)
        .flex_none()
        .w(px(size * 2. + 2.))
        .h(px(size + 2.))
        .p(px(1.))
        .rounded_full()
        .border_1()
        .border_color(edge)
        .bg(track)
        .cursor_pointer()
        .child(div().size(px(size - 2.)).rounded_full().bg(thumb).when(is_on, |thumb| thumb.ml(px(size))))
}

/// A line with a box to tick, or with a round one where only one of several can be chosen.
pub fn check(ui: &Ui, id: impl Into<ElementId>, name: impl Into<SharedString>, is_on: bool, is_round: bool) -> Control {
    draw_check(ui, id.into(), name.into(), Toggled::from(is_on), is_round)
}

/// A box for all the rows of a list. `Toggled::Mixed`: some of them are ticked.
pub fn check_all(ui: &Ui, id: impl Into<ElementId>, name: impl Into<SharedString>, state: Toggled) -> Control {
    draw_check(ui, id.into(), name.into(), state, false)
}

fn draw_check(ui: &Ui, id: ElementId, name: SharedString, state: Toggled, is_round: bool) -> Control {
    let border = ui.contrast_border().unwrap_or(fade(ui.foreground(), 0.4));
    let color = ui.on_fill();
    let is_on = state == Toggled::True;
    let place = div()
        .flex_none()
        .size(px(14.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(if is_round { 7. } else { 3. }))
        .border_1()
        .border_color(if state == Toggled::False { border } else { ui.fill() })
        .when(is_on, |place| place.bg(ui.fill()));
    let dot = |color: Rgba| div().size(px(6.)).rounded_full().bg(color).into_any_element();
    let mark = match state {
        Toggled::False => None,
        Toggled::Mixed => Some(dot(ui.fill())),
        Toggled::True if is_round => Some(dot(color)),
        Toggled::True => Some(Icon::Check.draw(10., color).into_any_element()),
    };
    focus_ring(&ui.look, div().id(id))
        .role(if is_round { Role::RadioButton } else { Role::CheckBox })
        .aria_label(name)
        .aria_toggled(state)
        .tab_index(0)
        .flex()
        .items_start()
        .gap(px(8.))
        .min_w_0()
        .border_1()
        .border_color(fade(border, 0.))
        .cursor_pointer()
        .child(div().flex_none().h(relative(1.)).pt(px(2.)).child(place.children(mark)))
}
