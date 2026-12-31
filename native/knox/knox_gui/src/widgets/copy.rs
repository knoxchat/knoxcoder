// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{App, ElementId, IntoElement, RenderOnce, Rgba, SharedString, Task, Window};
use knox_view::controller::Controller;

use super::Button;
use crate::icons::Icon;
use crate::look::Look;
use crate::ui::Ui;

const COPIED_FOR: Duration = Duration::from_secs(2);

/// Copies a text, and says so for two seconds.
#[derive(IntoElement)]
pub struct CopyButton {
    look: Rc<Look>,
    controller: Arc<Controller>,
    id: ElementId,
    text: Rc<dyn Fn() -> String>,
    title: SharedString,
    label: Option<SharedString>,
    color: Rgba,
    size: f32,
}

/// `text` is only called when the user copies.
pub fn copy_button(ui: &Ui, id: impl Into<ElementId>, text: impl Fn() -> String + 'static) -> CopyButton {
    let (look, controller) = (ui.look.clone(), ui.controller.clone());
    CopyButton { look, controller, id: id.into(), text: Rc::new(text), title: ui.text("copy"), label: None, color: ui.accent(), size: 14. }
}

impl CopyButton {
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = title.into();
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn color(mut self, color: Rgba) -> Self {
        self.color = color;
        self
    }

    pub fn icon_size(mut self, size: f32) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for CopyButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { look, controller, id, text, title, label, color, size } = self;
        let copied = window.use_keyed_state(id.clone(), cx, |_, _| None::<Task<()>>);
        let is_copied = copied.read(cx).is_some();
        let (icon, title) = if is_copied { (Icon::CopyCheck, look.text("copied")) } else { (Icon::Copy, title) };
        let button = Button::with_look(&look, id).color(color).icon(icon, size).title(title).text_size(11.);
        let button = match label {
            Some(_) if is_copied => button.label(look.text("copied")),
            Some(label) => button.label(label),
            None => button,
        };
        button.on_click(move |_, _, cx| {
            controller.copy_text(&text());
            copied.update(cx, |copied, cx| {
                *copied = Some(cx.spawn(async move |copied, cx| {
                    cx.background_executor().timer(COPIED_FOR).await;
                    // An error means that the button is gone.
                    _ = copied.update(cx, |copied, cx| {
                        *copied = None;
                        cx.notify();
                    });
                }));
                cx.notify();
            });
        })
    }
}
