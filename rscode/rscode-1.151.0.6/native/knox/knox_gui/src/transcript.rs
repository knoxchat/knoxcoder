// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The messages of the chat.

use std::sync::Arc;

use gpui::{AnyElement, Context, FollowMode, IntoElement, ListAlignment, ListState, ParentElement, Styled, Window, div, list, px};
use knox_types::ChatRole;
use knox_view::state::HistoryItem;
use knox_view::transcript::reply_text;

use crate::markdown::{Markdown, draw_markdown};
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;

pub struct Transcript {
    list: ListState,
    session: String,
    /// As they were drawn last: a row whose message is another one now is measured again.
    items: Vec<Arc<HistoryItem>>,
}

impl Default for Transcript {
    fn default() -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        Self { list, session: String::new(), items: Vec::new() }
    }
}

impl Transcript {
    pub fn draw(&mut self, ui: &Ui, _: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        self.update(ui);
        let row = {
            let ui = ui.clone();
            cx.processor(move |view: &mut KnoxView, index: usize, window, cx| view.draw_message(&ui, index, window, cx))
        };
        div().flex_1().min_h_0().child(list(self.list.clone(), row).size_full()).into_any_element()
    }

    fn update(&mut self, ui: &Ui) {
        let chat = &ui.state.chat;
        let items = chat.history.to_vec();
        if self.session != chat.session_id {
            self.session.clone_from(&chat.session_id);
            self.list.reset(items.len());
            self.list.scroll_to_end();
        } else {
            let same = self.items.iter().zip(&items).take_while(|(old, new)| Arc::ptr_eq(old, new)).count();
            if same < self.items.len() || same < items.len() {
                self.list.splice(same..self.items.len(), items.len() - same);
            }
        }
        self.items = items;
    }
}

impl KnoxView {
    fn draw_message(&mut self, ui: &Ui, index: usize, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = ui.state.chat.history.get(index) else { return div().into_any_element() };
        let mut keys = Keys::of_row(index);
        let content = if item.role == ChatRole::User {
            self.composer.draw_message(ui, index, &mut keys, window, cx)
        } else {
            let known = ui.known.until(&ui.state, index);
            let text = reply_text(item);
            let markdown = Markdown { known: Some(&known), ..Markdown::new(&item.id, &text, ui.size()) };
            draw_markdown(ui, &mut keys, &markdown, cx).into_any_element()
        };
        div().w_full().px(px(8.)).py(px(6.)).child(content).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use gpui::TestAppContext;

    use crate::testing::{Stage, reply, user};

    #[gpui::test]
    fn the_messages_are_shown_from_the_end(cx: &mut TestAppContext) {
        let mut stage = Stage::open(cx, None);
        let mut history: Vec<_> = (0..60)
            .flat_map(|turn| [user(&format!("u{turn}"), &format!("question {turn}")), reply(&format!("a{turn}"), &format!("**answer** {turn}"))])
            .collect();
        stage.update(|state| {
            state.chat.session_id = "other".into();
            state.chat.history.set(history.clone());
        });
        assert!(stage.shows("answer 59") && !stage.shows("question 0"));
        history.push(user("last", "one more"));
        stage.update(|state| state.chat.history.set(history));
        assert!(stage.shows("one more"), "it follows what is added");
    }
}
