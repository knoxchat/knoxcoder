// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What is around the page of a view: the tabs of the open chats, the line that says that the settings are broken, and what opens above all.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, ExternalPaths, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseUpEvent, ParentElement, Role,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, canvas, deferred, div, px, rgb,
};
use knox_view::chrome::{shows_composer, shows_fatal_banner, shows_session_tabs};
use knox_view::state::{Route, Target};

use super::Drag;
use super::images::drop_hint;
use crate::icons::Icon;
use crate::look::tooltip;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, column, dialog, label, reveals, row, scrolls};

/// Below each of these widths some of the labels go.
const WIDTHS: [f32; 4] = [170., 250., 330., 460.];

fn width_class(width: f32) -> usize {
    WIDTHS.partition_point(|limit| *limit <= width)
}

impl KnoxView {
    /// `view` is the element of the view itself.
    pub(crate) fn frame(&mut self, view: Stateful<Div>, ui: &Ui, page: AnyElement, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let measure = {
            let (view, shown) = (cx.weak_entity(), self.composer.width);
            let measure = move |bounds: gpui::Bounds<gpui::Pixels>, window: &mut Window, cx: &mut gpui::App| {
                let width = f32::from(bounds.size.width);
                if width_class(width) != width_class(shown) {
                    window.defer(cx, move |_, cx| {
                        // An error means that the view has closed.
                        _ = view.update(cx, |view, cx| {
                            view.composer.width = width;
                            cx.notify();
                        });
                    });
                }
            };
            canvas(measure, |_, (), _, _| ()).absolute().inset_0()
        };
        let state = &ui.state;
        let page = div().id("page").role(Role::Main).aria_label(ui.text("chatTranscript")).flex_1().min_h_0().w_full().child(page);
        let tabs = shows_session_tabs(state).then(|| tabs(ui));
        let banner = shows_fatal_banner(state).then(|| fatal_banner(ui));
        let milestone = state.chat.milestone_open.then(|| milestone(ui));
        let hint = (self.composer.drag == Some(Drag::Composer) && cx.has_active_drag()).then(|| deferred(drop_hint(ui)).with_priority(4));
        let dialogs = self.composer.overlays.draw_dialogs(ui, window, cx);
        // On its own page it is drawn there.
        let remember = if state.route == Route::Memory { None } else { self.memory.draw_form(ui, window, cx) };
        let remember = remember.map(|form| deferred(form).with_priority(3));
        let takes_files = shows_composer(state);
        view.role(Role::Region)
            .aria_label(ui.text("knoxGuiRegion"))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if view.root_key(event, window, cx) {
                    cx.stop_propagation();
                    window.prevent_default();
                }
            }))
            .capture_any_mouse_up(cx.listener(|_, event: &MouseUpEvent, window, cx| {
                if event.button == MouseButton::Left {
                    // First the click goes to what is below the mouse.
                    cx.defer_in(window, |view, _, _| view.released());
                }
            }))
            .when(takes_files, |view| {
                view.on_drag_move::<ExternalPaths>(cx.listener(|view, event, _, cx| view.drag_over(&Drag::Composer, event, cx))).on_drop::<ExternalPaths>(
                    cx.listener(|view, paths: &ExternalPaths, _, cx| {
                        view.composer.drag = None;
                        view.drop_files(Target::Composer, paths.paths(), cx);
                    }),
                )
            })
            .child(measure)
            .child(column(0.).size_full().children(takes_files.then(|| skip_link(ui))).children(tabs).child(page).children(banner))
            .children(milestone)
            .children(dialogs)
            .children(remember)
            .children(self.composer.images.draw_above(ui, window))
            .children(hint)
    }
}

/// For the keyboard only: past the transcript to the composer.
fn skip_link(ui: &Ui) -> impl IntoElement + use<> {
    let text = ui.text("skipToComposer");
    reveals(div().id("skip"))
        .role(Role::Button)
        .aria_label(text.clone())
        .tab_index(0)
        .absolute()
        .top(px(8.))
        .left(px(-9999.))
        .px(px(10.))
        .py(px(6.))
        .rounded(px(4.))
        .border_1()
        .border_color(ui.first(&["focusBorder"], 0x159994))
        .bg(ui.fill())
        .text_color(ui.on_fill())
        .focus_visible(|style| style.left(px(8.)))
        .on_click(ui.change(|view, window, cx| view.show_composer(window, cx)))
        .child(text)
}

impl KnoxView {
    /// Gives the keyboard to the composer, or to the view while the composer is hidden.
    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_shown = self.controller().store.read(|state| shows_composer(state) && !state.panels.composer_collapsed);
        if is_shown {
            self.focus_editor_of(Target::Composer, window, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    /// Gives the keyboard to the composer, which shows again if it was hidden.
    pub fn show_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.fold_composer(false, window, cx);
        self.focus_editor_of(Target::Composer, window, cx);
    }
}

fn tabs(ui: &Ui) -> AnyElement {
    let shown = ui.state.sessions.pruned_tabs(&ui.state.chat.session_id);
    let line = ui.contrast_border().unwrap_or_else(|| ui.first(&["tab.border", "widget.border"], 0x2b2b2b));
    let accent = ui.accent();
    let tab = |tab: &knox_view::state::sessions::SessionTab| {
        let is_active = tab.id == shown.active;
        let (color, background) = if is_active {
            (accent, ui.color("tab.activeBackground"))
        } else {
            (ui.first(&["tab.inactiveForeground", "foreground"], 0x9d9d9d), ui.color("tab.inactiveBackground"))
        };
        let (hover, hover_text) = (ui.color("tab.hoverBackground"), ui.first(&["tab.hoverForeground", "foreground"], 0xffffff));
        let (open, close) = (tab.id.clone(), tab.id.clone());
        let title = SharedString::from(tab.title.clone());
        let close = Button::new(ui, "close").color(color).icon(Icon::X, 12.).title(ui.text("close")).on_click(ui.act(move |controller| {
            let id = close.clone();
            controller.run(|this| async move { this.close_tab(&id).await });
        }));
        let close = div().flex_none().when(!is_active, |close| close.invisible().group_hover("tab", |style| style.visible())).child(close);
        reveals(row(0.).id(SharedString::from(format!("tab:{}", tab.id))))
            .group("tab")
            .role(Role::Tab)
            .aria_label(title.clone())
            .aria_selected(is_active)
            .tab_index(0)
            .flex_none()
            .w(px(120.))
            .min_w(px(80.))
            .h(px(22.))
            .pl(px(10.))
            .pr(px(5.))
            .border_t_1()
            .border_b_1()
            .border_r_1()
            .border_color(line)
            .bg(background)
            .text_color(color)
            .text_size(px(11.))
            .cursor_pointer()
            .when(is_active, |tab| tab.border_color(accent))
            .when(!is_active, |tab| tab.hover(move |style| style.bg(hover).text_color(hover_text)))
            .focus_visible(|style| style.border_color(ui.first(&["focusBorder"], 0x159994)))
            .tooltip(tooltip(title.clone()))
            .on_click(ui.act(move |controller| {
                let id = open.clone();
                controller.run(|this| async move { this.activate_tab(&id).await });
            }))
            .child(label(title).flex_1())
            .child(close)
    };
    scrolls(ui, "tabs")
        .sideways()
        .with_thin_bars()
        .flex()
        .items_center()
        .role(Role::TabList)
        .aria_label(ui.text("knoxGuiRegion"))
        .flex_none()
        .w_full()
        .bg(ui.color("tab.inactiveBackground"))
        .children(shown.tabs.iter().map(tab).collect::<Vec<_>>())
        .into_any_element()
}

fn fatal_banner(ui: &Ui) -> AnyElement {
    let (bold, text, more) = (ui.text("errorExclamation"), ui.text("failedToLoadConfiguration"), ui.text("learnMore"));
    reveals(div().id("fatal"))
        .role(Role::Alert)
        .aria_label(format!("{bold} {text} {more}"))
        .tab_index(0)
        .flex_none()
        .w_full()
        .p(px(16.))
        .bg(rgb(0xc42b2b))
        .text_color(rgb(0xffffff))
        .text_center()
        .cursor_pointer()
        .focus_visible(|style| style.opacity(0.9))
        .on_click(ui.act(|controller| controller.show_page(Route::ConfigError)))
        .child(row(4.).justify_center().flex_wrap().child(div().font_weight(FontWeight::BOLD).child(bold)).child(div().child(text)))
        .child(div().mt(px(4.)).underline().child(more))
        .into_any_element()
}

/// Shown once, after some messages.
fn milestone(ui: &Ui) -> AnyElement {
    let controller = ui.controller.clone();
    let close = move |_: &mut Window, _: &mut gpui::App| controller.store.update(|state| state.chat.milestone_open = false);
    let body = div().child(ui.text("textDialogMilestoneBody"));
    deferred(dialog(ui, "milestone", close).title(ui.text("textDialogMilestoneTitle")).child(body)).with_priority(3).into_any_element()
}
