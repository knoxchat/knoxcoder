// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, RenderOnce, Rgba, Role, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px, relative,
};

use super::Button;
use crate::icons::Icon;
use crate::look::Look;
use crate::ui::Ui;

type Close = Rc<dyn Fn(&mut Window, &mut App)>;

/// A card above everything else in the view. Escape, the cross and a click beside it close it. It takes the keyboard from the view, but not
/// from the rest of the window, because an error can come while the user works there.
#[derive(IntoElement)]
pub struct Dialog {
    look: Rc<Look>,
    view: FocusHandle,
    id: &'static str,
    icon: Option<Icon>,
    title: Option<SharedString>,
    subtitle: Option<SharedString>,
    close_text: SharedString,
    width: f32,
    /// Of the view, when the card is always this high.
    height: Option<f32>,
    body: Vec<AnyElement>,
    buttons: Vec<AnyElement>,
    close: Close,
}

pub fn dialog(ui: &Ui, id: &'static str, close: impl Fn(&mut Window, &mut App) + 'static) -> Dialog {
    Dialog {
        look: ui.look.clone(),
        view: ui.focus.clone(),
        id,
        icon: None,
        title: None,
        subtitle: None,
        close_text: ui.text("close"),
        width: 600.,
        height: None,
        body: Vec::new(),
        buttons: Vec::new(),
        close: Rc::new(close),
    }
}

impl Dialog {
    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Before the title.
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// A paler line below the title.
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    /// The card takes this share of the height, and what is in it scrolls by itself.
    pub fn tall(mut self, share: f32) -> Self {
        self.height = Some(share);
        self
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = width;
        self
    }

    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.body.push(child.into_any_element());
        self
    }

    /// In the row at the bottom; the main one comes last.
    pub fn button(mut self, button: Button) -> Self {
        self.buttons.push(button.into_any_element());
        self
    }
}

struct Focus {
    here: FocusHandle,
    before: Option<FocusHandle>,
}

impl RenderOnce for Dialog {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { look, view, id, icon, title, subtitle, close_text, width, height, body, buttons, close } = self;
        let focus = window.use_keyed_state(id, cx, |window, cx| {
            let before = window.focused(cx);
            let takes_it = before.is_none() || view.contains_focused(window, cx);
            let focus = Focus { here: cx.focus_handle(), before: before.filter(|_| takes_it) };
            if takes_it {
                window.focus(&focus.here, cx);
            }
            // What had the focus gets it back, unless the user went elsewhere.
            cx.on_release_in(window, |focus: &mut Focus, window, cx| {
                if let Some(before) = focus.before.take()
                    && window.focused(cx).is_none_or(|now| now == focus.here)
                {
                    window.focus(&before, cx);
                }
            })
            .detach();
            focus
        });
        let here = focus.read(cx).here.clone();
        let shade = Rgba { r: 0., g: 0., b: 0., a: if look.kind.is_light() { 0.4 } else { 0.7 } };
        let (beside, by_key, by_cross) = (close.clone(), close.clone(), close);
        let text_color = look.foreground();
        div()
            .id(id)
            .absolute()
            .inset_0()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(px(if height.is_some() { 4. } else { 16. }))
            .bg(shade)
            .on_click(move |_, window, cx| beside(window, cx))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    by_key(window, cx);
                }
            })
            .child(
                div()
                    .id("card")
                    .role(Role::Dialog)
                    .when_some(title.clone(), |card, title| card.aria_label(title))
                    .track_focus(&here)
                    .tab_group()
                    .relative()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(width))
                    .max_h_full()
                    .when_some(height, |card, share| card.h(relative(share)))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(look.border())
                    .bg(look.first(&["editorWidget.background", "editor.background"], 0x202020))
                    .text_color(text_color)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .absolute()
                            .top(px(8.))
                            .right(px(8.))
                            .child(Button::with_look(&look, "close").icon(Icon::X, 16.).title(close_text).on_click(move |_, window, cx| by_cross(window, cx))),
                    )
                    .children(title.map(|title| {
                        let icon = icon.map(|icon| div().flex_none().pt(px(2.)).child(icon.draw(16., look.accent())));
                        let subtitle =
                            subtitle.map(|subtitle| div().text_size(px(12.)).font_weight(FontWeight::NORMAL).text_color(look.muted()).child(subtitle));
                        div()
                            .flex_none()
                            .px(px(20.))
                            .pt(px(16.))
                            .pr(px(44.))
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.4))
                            .child(div().flex().gap(px(8.)).children(icon).child(div().min_w_0().child(title).children(subtitle)))
                    }))
                    .child(
                        div()
                            .id("body")
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .min_h_0()
                            .px(px(if height.is_some() { 12. } else { 20. }))
                            .py(px(14.))
                            .map(|body| if height.is_some() { body.flex_1().overflow_hidden() } else { body.overflow_y_scroll() })
                            .children(body),
                    )
                    .when(!buttons.is_empty(), |card| {
                        card.child(div().flex().flex_none().flex_wrap().justify_end().gap(px(8.)).px(px(20.)).pb(px(16.)).children(buttons))
                    }),
            )
    }
}
