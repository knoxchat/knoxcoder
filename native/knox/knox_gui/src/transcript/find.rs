// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The search in the chat.

use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, Entity, Focusable, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Subscription,
    Task, Window, div, px, rgb,
};
use knox_view::chrome::FIND_DEBOUNCE_MS;
use knox_view::find::is_invalid;
use knox_view::state::chat::Find;

use super::Transcript;
use crate::field::{FieldEvent, FieldOptions, FieldStyle, TextField};
use crate::icons::Icon;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, input_box, row};

#[derive(Default)]
pub struct FindBar {
    field: Option<(Entity<TextField>, Subscription)>,
    /// Searches when the user stops typing.
    timer: Option<Task<()>>,
    was_open: bool,
    /// [`Find::asked`] when the field got the focus.
    asked: u32,
    /// The query and the match that the chat has scrolled to.
    shown: Option<(Find, usize)>,
}

impl FindBar {
    pub fn is_open(&self) -> bool {
        self.was_open
    }

    /// Searches what the field has now.
    fn search(&mut self, view: &KnoxView, cx: &gpui::App) {
        self.timer = None;
        let Some((field, _)) = &self.field else { return };
        let query = field.read(cx).text().to_owned();
        view.controller().update_find(|find| find.query = query);
    }
}

impl KnoxView {
    fn on_find_event(&mut self, event: &FieldEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            FieldEvent::Changed => {
                let wait = cx.background_executor().timer(Duration::from_millis(FIND_DEBOUNCE_MS));
                self.transcript.find.timer = Some(cx.spawn(async move |view, cx| {
                    wait.await;
                    _ = view.update(cx, |view, cx| view.search(cx));
                }));
            }
            FieldEvent::Enter => {
                if self.transcript.find.timer.is_some() {
                    self.search(cx);
                }
                let is_back = window.modifiers().shift;
                self.controller().step_find(!is_back);
            }
            FieldEvent::Escape => self.controller().update_find(|find| find.open = false),
            _ => {}
        }
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let mut find = std::mem::take(&mut self.transcript.find);
        find.search(self, cx);
        self.transcript.find = find;
    }
}

impl Transcript {
    pub(super) fn draw_find(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let find = &ui.state.chat.find;
        if !find.open {
            if std::mem::take(&mut self.find.was_open) {
                // The keys go to the chat again.
                if let (Some((field, _)), Some(focus)) = (&self.find.field, &self.focus)
                    && field.read(cx).focus_handle(cx).is_focused(window)
                {
                    window.focus(focus, cx);
                }
                self.find.timer = None;
                self.find.shown = None;
            }
            return None;
        }
        let style = FieldStyle::of(&ui.look, 12.);
        let field = match &self.find.field {
            Some((field, _)) => field.clone(),
            None => {
                let field = cx.new(|cx| TextField::new(FieldOptions::line(ui.text("search")), style.clone(), window, cx));
                let events = cx.subscribe_in(&field, window, |view: &mut KnoxView, _, event, window, cx| view.on_find_event(event, window, cx));
                self.find.field = Some((field.clone(), events));
                field
            }
        };
        let is_streaming = ui.state.chat.is_streaming;
        let is_new = !std::mem::replace(&mut self.find.was_open, true);
        field.update(cx, |field, cx| {
            field.set_style(style, cx);
            field.is_disabled = is_streaming;
            // Another session, or the query of before.
            if is_new && field.text() != find.query {
                field.set_text(&find.query, cx);
            }
        });
        let is_asked = std::mem::replace(&mut self.find.asked, find.asked) != find.asked;
        if (is_new || is_asked) && !is_streaming {
            let focus = field.update(cx, |field, cx| {
                field.select_all(cx);
                field.focus_handle(cx)
            });
            window.focus(&focus, cx);
        }
        self.show_match(find);
        Some(self.draw_bar(ui, &field, window, cx))
    }

    /// Brings the current match into the middle when it is another one.
    fn show_match(&mut self, find: &Find) {
        let Some(message) = find.matches.get(find.current).copied() else {
            self.find.shown = None;
            return;
        };
        let now = Some((Find { matches: Vec::new(), total: 0, asked: 0, ..find.clone() }, message));
        if self.find.shown != now {
            self.find.shown = now;
            self.scroll_to_message(message);
        }
    }

    fn draw_bar(&self, ui: &Ui, field: &Entity<TextField>, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let find = &ui.state.chat.find;
        let is_streaming = ui.state.chat.is_streaming;
        let width = self.width();
        let count = match find.total {
            0 => ui.text("noResults"),
            total => ui.text_with("matchCount", &[("current", &(find.current + 1)), ("total", &total)]),
        };
        let step = |id: &'static str, icon: Icon, forward: bool| {
            Button::new(ui, id)
                .icon(icon, 16.)
                .title(ui.text(id))
                .disabled(find.total < 2 || is_streaming)
                .on_click(ui.act(move |controller| controller.step_find(forward)))
        };
        let is_wrong = is_invalid(find);
        let toggle = |id: &'static str, label: &'static str, is_on: bool, title: &str| {
            Button::new(ui, id).color(ui.foreground()).label(label).title(ui.text(title)).selected(is_on).text_size(11.).disabled(is_streaming)
        };
        let case = toggle("case", "Aa", find.case_sensitive, if find.case_sensitive { "closeCaseSensitive" } else { "openCaseSensitive" })
            .on_click(ui.act(|controller| controller.update_find(|find| find.case_sensitive = !find.case_sensitive)));
        let title = match (is_wrong, find.regex) {
            (true, _) => "invalidFindRegex",
            (_, true) => "closeRegex",
            _ => "openRegex",
        };
        let regex = toggle("regex", ".*", find.regex, title)
            .when(is_wrong, |button| button.color(ui.error()))
            .on_click(ui.act(|controller| controller.update_find(|find| find.regex = !find.regex)));
        let red = rgb(if ui.kind.is_light() { 0xb91c1c } else { 0xf87171 });
        let close = Button::new(ui, "close")
            .color(red)
            .icon(Icon::Cancel, 16.)
            .title(ui.text("close"))
            .on_click(ui.act(|controller| controller.update_find(|find| find.open = false)));
        let border = ui.contrast_border().unwrap_or(ui.border());
        row(6.)
            .id("find")
            .role(Role::Search)
            .aria_label(ui.text("search"))
            .absolute()
            .top_0()
            .right_0()
            .max_w_full()
            .occlude()
            .py(px(3.))
            .pl(px(3.))
            .pr(px(12.))
            .bg(ui.color("sideBar.background"))
            .border_b_1()
            .border_l_1()
            .border_color(border)
            .rounded_bl(px(8.))
            .shadow_md()
            .child(div().w(px(150.)).min_w(px(60.)).child(input_box(&ui.look, field, window, cx)))
            .when(width >= 250., |bar| {
                bar.child(div().id("count").role(Role::Status).aria_label(count.clone()).flex_none().text_size(px(11.)).opacity(0.8).child(count))
            })
            .when(width >= 330., |bar| bar.child(step("previousMatch", Icon::ArrowUp, false)).child(step("nextMatch", Icon::ArrowDown, true)))
            .child(case)
            .child(regex)
            .child(close)
            .into_any_element()
    }
}
