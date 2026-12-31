// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The question that what shows is an answer to, at the top of the chat.

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div,
    linear_color_stop, linear_gradient, px,
};
use knox_util::js;

use super::Transcript;
use crate::composer::Composer;
use crate::look::{fade, tooltip};
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{column, focus_ring, scrolls};

/// Its own texts are not those of the message in the list.
const ROW: usize = usize::MAX / 4;

#[derive(Default)]
pub struct Pinned {
    /// Takes its place from the list.
    pub above: Option<AnyElement>,
    /// Covers the top of the list.
    pub over: Option<AnyElement>,
}

/// Lets the text end softly below the question.
fn shade(ui: &Ui) -> impl IntoElement + use<> {
    let color = ui.color("sideBar.background");
    let part = |from, to| div().h(px(20.)).w_full().bg(linear_gradient(180., linear_color_stop(from, 0.), linear_color_stop(to, 1.)));
    let middle = fade(color, 0.6);
    div().absolute().top_full().left_0().right_0().child(part(color, middle)).child(part(middle, fade(color, 0.)))
}

impl Transcript {
    /// The question above the first row that shows. While a turn runs its own question stands there, and the find bar has the same place.
    pub(super) fn question_above(&self) -> Option<usize> {
        if self.rows.floating().is_some() || self.find.is_open() || self.list.viewport_bounds().size.height <= px(0.) {
            return None;
        }
        self.rows.question_above(self.list.logical_scroll_top().item_ix)
    }

    pub(super) fn draw_pinned(&mut self, ui: &Ui, composer: &mut Composer, window: &mut Window, cx: &mut Context<KnoxView>) -> Pinned {
        if let Some(index) = self.rows.floating() {
            return Pinned { above: Some(self.draw_floating(ui, index, composer, window, cx)), over: None };
        }
        self.pinned = self.question_above();
        let over = self.pinned.map(|index| self.draw_question(ui, index, composer, window, cx));
        Pinned { above: None, over }
    }

    /// Two lines of the question that is being answered. A click makes it its editor, which shows all of it.
    fn draw_floating(&mut self, ui: &Ui, index: usize, composer: &mut Composer, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let is_open = ui.state.chat.editing_user == Some(index);
        let question = composer.draw_start(ui, index, 2, &mut Keys::of_row(ROW), window, cx);
        let scroll = self.scroll.clone();
        let measure = canvas(move |bounds, _, _| scroll.pinned.set(f32::from(bounds.size.height)), |_, (), _, _| ()).absolute().size_full();
        let content = if is_open {
            let height = (f32::from(window.viewport_size().height) * 0.4).min(320.);
            scrolls(ui, "floating").w_full().max_h(px(height)).child(question).into_any_element()
        } else {
            let content = div().id("floating").w_full().child(question);
            content.tooltip(tooltip(ui.text("expandFloatingSent"))).into_any_element()
        };
        let frame = div().w_full().px(px(8.)).pt(px(8.)).bg(ui.color("sideBar.background")).child(content);
        // The list is drawn after this one, and the shade is above it.
        div().relative().flex_none().w_full().child(frame).child(measure).child(gpui::deferred(shade(ui))).into_any_element()
    }

    /// The question of what shows. A click turns it into its editor.
    fn draw_question(&mut self, ui: &Ui, index: usize, composer: &mut Composer, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let border = ui.contrast_border().unwrap_or_else(|| ui.first(&["widget.border"], 0x454545));
        let frame = div().id("pinned").absolute().top_0().left_0().right_0().occlude().pt(px(8.)).px(px(8.)).bg(ui.color("sideBar.background"));
        let frame = frame.child(shade(ui));
        if ui.state.chat.editing_user == Some(index) {
            let mut keys = Keys::of_row(ROW);
            let height = (f32::from(window.viewport_size().height) * 0.6).min(420.);
            let editor = composer.draw_message(ui, index, &mut keys, window, cx);
            return frame.child(scrolls(ui, "editor").max_h(px(height)).child(editor)).into_any_element();
        }
        let text = self.rows.message(index).map(|message| message.made.get(0, "pinned", || first_lines(&message.item.content))).unwrap_or_default();
        let title = ui.text("expandFloatingSent");
        let line = (ui.size() * 1.45).round();
        let question = focus_ring(&ui.look, column(0.).id("question"))
            .role(Role::Button)
            .aria_label(SharedString::from(text.to_string()))
            .aria_description(title.clone())
            .aria_expanded(false)
            .tab_index(0)
            .px(px(10.))
            .py(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(border)
            .bg(ui.color("editor.background"))
            .cursor_pointer()
            .tooltip(tooltip(title))
            .on_click(ui.act(move |controller| controller.begin_edit(index)))
            .child(div().w_full().line_height(px(line)).line_clamp(2).text_ellipsis().child(SharedString::from(text.to_string())));
        frame.child(question).into_any_element()
    }

    /// Whether the row of this message is not to have the editor, because the question at the top has it.
    pub(super) fn is_edited_above(&self, ui: &Ui, index: usize) -> bool {
        self.pinned == Some(index) && ui.state.chat.editing_user == Some(index)
    }

    /// Whether the first row that shows has another question since this was drawn.
    pub(super) fn has_other_question(&self) -> bool {
        self.rows.floating().is_none() && self.question_above() != self.pinned
    }
}

/// Enough for two lines, so that a long text is not shaped.
fn first_lines(text: &str) -> String {
    let text = js::trim(text);
    if text.is_empty() {
        return "…".into();
    }
    let mut lines = text.lines();
    let start: Vec<_> = lines.by_ref().take(2).collect();
    let end = if lines.next().is_some() { "…" } else { "" };
    format!("{}{end}", js::truncate(&start.join("\n"), 600))
}
