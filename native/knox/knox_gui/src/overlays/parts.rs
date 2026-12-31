// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the overlays and the pages have in common.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AppContext, Bounds, Context, Entity, InteractiveElement, IntoElement, ParentElement, Pixels, Rgba, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Window, canvas, div, px,
};

use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::look::fade;
use crate::ui::Ui;
use crate::view::KnoxView;

/// How wide a part was drawn last, for what does not fit in a narrow one.
pub struct Width(Rc<Cell<f32>>);

impl Default for Width {
    fn default() -> Self {
        Self::of(400.)
    }
}

impl Width {
    /// `width` is a guess for the first frame.
    pub fn of(width: f32) -> Self {
        Self(Rc::new(Cell::new(width)))
    }

    pub fn get(&self) -> f32 {
        self.0.get()
    }

    /// Measures the box that it is a child of, which is `relative`. The view draws again when the width goes past one of `limits`.
    pub fn measure(&self, ui: &Ui, limits: &'static [f32]) -> impl IntoElement + use<> {
        self.measure_by(ui, |width| limits.partition_point(|limit| *limit <= width))
    }

    /// [`Self::measure`], but the view draws again for each pixel.
    pub fn measure_pixels(&self, ui: &Ui) -> impl IntoElement + use<> {
        self.measure_by(ui, |width| width.round() as usize)
    }

    fn measure_by<F: Fn(f32) -> usize + 'static>(&self, ui: &Ui, class: F) -> impl IntoElement + use<F> {
        let (width, view) = (self.0.clone(), ui.view.clone());
        let measure = move |bounds: Bounds<Pixels>, window: &mut Window, cx: &mut gpui::App| {
            let now = f32::from(bounds.size.width);
            if class(width.replace(now)) != class(now) {
                // An error means that the view has closed.
                window.defer(cx, move |_, cx| _ = view.update(cx, |_, cx| cx.notify()));
            }
        };
        // Without a height, because a part that scrolls counts it as its content.
        canvas(measure, |_, (), _, _| ()).absolute().top_0().left_0().right_0().h_0()
    }
}

/// A field that lives as long as the part it is in, and what it tells.
pub struct Input {
    pub field: Entity<TextField>,
    _events: Subscription,
}

impl Input {
    pub fn new(
        options: FieldOptions,
        ui: &Ui,
        text: &str,
        window: &mut Window,
        cx: &mut Context<KnoxView>,
        on_event: impl Fn(&mut KnoxView, &str, FieldEvent, &mut Window, &mut Context<KnoxView>) + 'static,
    ) -> Self {
        let field = cx.new(|cx| TextField::new(options, FieldStyle::of(&ui.look, 12.), window, cx));
        field.update(cx, |field, cx| field.set_text(text, cx));
        let events = cx.subscribe_in(&field, window, move |view, field, event, window, cx| {
            let text = field.read(cx).text().to_owned();
            on_event(view, &text, *event, window, cx);
            cx.notify();
        });
        Self { field, _events: events }
    }

    /// Colours and texts of this frame, which can change while the field is there.
    pub fn update(&self, style: FieldStyle, label: impl Into<SharedString>, placeholder: impl Into<SharedString>, cx: &mut Context<KnoxView>) {
        let (label, placeholder) = (label.into(), placeholder.into());
        self.field.update(cx, |field, cx| {
            field.set_style(style, cx);
            field.set_placeholder(placeholder, cx);
            field.options.label = label;
        });
    }

    pub fn text(&self, cx: &gpui::App) -> String {
        self.field.read(cx).text().to_owned()
    }
}

/// Behind the row that the mouse is on.
pub fn hover_fill(ui: &Ui) -> Rgba {
    (ui.theme)("list.hoverBackground").unwrap_or_else(|| fade(ui.foreground(), 0.1))
}

/// Behind a field, or a card among others.
pub fn input_fill(ui: &Ui) -> Rgba {
    (ui.theme)("input.background").unwrap_or_else(|| fade(ui.foreground(), 0.08))
}

/// A text that is a heading for a screen reader, too.
pub fn heading(id: impl Into<gpui::ElementId>, text: impl Into<SharedString>, level: usize) -> Stateful<gpui::Div> {
    let text = text.into();
    div().id(id).role(Role::Heading).aria_level(level).aria_label(text.clone()).font_weight(gpui::FontWeight::SEMIBOLD).child(text)
}

/// The text in the place of a list that has nothing in it.
pub fn empty(text: SharedString) -> impl IntoElement {
    div().id("empty").role(Role::Label).aria_label(text.clone()).p(px(8.)).opacity(0.8).child(text)
}
