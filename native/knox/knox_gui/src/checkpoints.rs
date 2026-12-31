// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Checkpoint Graph: its row of tabs, the page of each, and the dialogs above them.

mod analysis;
mod code_lines;
mod config;
mod dashboard;
mod details;
mod dialogs;
mod diff;
mod fields;
mod graph;
mod graph_bar;
mod graph_details;
mod kit;
mod list;
mod share;
#[cfg(test)]
mod tests;
mod timeline;
mod tree;

use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Role, StatefulInteractiveElement, Styled, Window, canvas, div, px,
};
use knox_view::checkpoints::Tab;
use knox_view::checkpoints::list::Shell;
use knox_view::input::keys::Key;

use crate::composer::key_press;
use crate::field;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, column};
use analysis::AnalysisPage;
use dashboard::DashboardPage;
use details::DetailsPage;
use dialogs::RestorePage;
use diff::DiffPages;
use fields::{FieldId, Fields};
use graph::GraphPage;
use kit::{Rows, TabStyle, Tabs, heading, note, panel_tabs, show, tabs};
use list::ListPage;
use timeline::TimelinePage;

#[derive(Default)]
pub struct Checkpoints {
    /// Of the page, in pixels, as of the last frame. What has no room goes.
    width: f32,
    fields: Fields,
    /// Which search field the keyboard was sent to last.
    seen_search: u64,
    graph: GraphPage,
    list: ListPage,
    timeline: TimelinePage,
    diffs: DiffPages,
    details: DetailsPage,
    restore: RestorePage,
    analysis: AnalysisPage,
    audit: Rows,
    dashboard: DashboardPage,
}

impl Checkpoints {
    /// The colours or a font changed, and with them what was kept of the code.
    pub fn forget_look(&mut self) {
        self.diffs.forget_look();
        self.details.forget_look();
    }

    pub fn draw(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        if self.width == 0. {
            self.width = window.viewport_size().width.into();
        }
        let measure = {
            let (view, shown) = (cx.weak_entity(), self.width);
            let measure = move |bounds: gpui::Bounds<gpui::Pixels>, window: &mut Window, cx: &mut gpui::App| {
                let width = f32::from(bounds.size.width);
                if (width - shown).abs() >= 1. {
                    window.defer(cx, move |_, cx| {
                        // An error means that the view has closed.
                        _ = view.update(cx, |view, cx| {
                            view.checkpoints.width = width;
                            cx.notify();
                        });
                    });
                }
            };
            canvas(measure, |_, (), _, _| ()).absolute().inset_0()
        };
        let state = &ui.state.checkpoints;
        let bar = Tabs {
            id: "checkpoint-tabs",
            name: ui.text("checkpointGraph.title"),
            items: panel_tabs(ui),
            current: state.tab,
            style: TabStyle { shows_labels: self.width >= 416., is_even: false, size: 12. },
        };
        let bar = tabs(ui, bar, |controller, tab| controller.set_checkpoint_tab(tab), window, cx);
        let page = match state.tab {
            Tab::Graph if state.shell != Shell::Ready => shell(ui),
            Tab::Graph => self.draw_graph(ui, window, cx),
            Tab::Checkpoints => self.draw_list(ui, window, cx),
            Tab::Timeline => self.draw_timeline(ui, window, cx),
            Tab::Analysis => self.draw_analysis(ui),
            Tab::Share => self.draw_share(ui, window, cx),
            Tab::Configuration => self.draw_config(ui, window, cx),
            Tab::Dashboard => self.draw_dashboard(ui, window, cx),
        };
        let id = match state.tab {
            Tab::Checkpoints => Some(FieldId::ListSearch),
            Tab::Timeline => Some(FieldId::TimelineSearch),
            _ => None,
        };
        if self.seen_search != state.search_focus {
            self.seen_search = state.search_focus;
            if let Some(id) = id {
                self.fields.focus(id, window, cx);
            }
        }
        let details = self.draw_details(ui, window, cx);
        let dialog = self.draw_dialog(ui, window, cx);
        column(0.)
            .relative()
            .size_full()
            .child(measure)
            .child(div().flex_none().w_full().p(px(2.)).border_b_1().border_color(ui.border()).child(bar))
            .child(
                div()
                    .id("checkpoint-page")
                    .role(Role::TabPanel)
                    .aria_label(ui.text(state.tab.label_key()))
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(page),
            )
            .children(details)
            .children(dialog)
            .into_any_element()
    }
}

/// In the place of the graph while there is none.
fn shell(ui: &Ui) -> AnyElement {
    let state = &ui.state.checkpoints;
    let button = state.shell.action().map(|action| {
        let label = ui.text(action.label_key());
        Button::new(ui, "shell-action").kind(ButtonKind::Filled).label(label).disabled(state.graph.is_busy).on_click(ui.act(move |controller| {
            controller.run(|this| async move { this.run_graph_action(action).await });
        }))
    });
    let message = show(ui, &state.shell_message());
    column(12.)
        .size_full()
        .items_center()
        .justify_center()
        .px(px(24.))
        .text_center()
        .child(heading("shell-title", ui.text("checkpointGraph.title"), 16.))
        .child(note(ui, "shell-message", message).role(Role::Status).max_w(px(448.)).text_size(px(14.)))
        .children(button)
        .into_any_element()
}

impl KnoxView {
    /// A key anywhere in the Checkpoint Graph. `false`: it means nothing here.
    pub(crate) fn checkpoint_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(press) = key_press(event) else { return false };
        // What the button does that has the keyboard, it does when the key comes up.
        let is_on_control = !self.focus.is_focused(window) && matches!(press.key, Key::Enter | Key::Char(' '));
        if press.alt || is_on_control || !self.controller().checkpoint_key_down(press, field::focused(window, cx).is_some()) {
            return false;
        }
        if press.key == Key::Char('f') {
            self.checkpoints.graph.focus_find_again();
        }
        cx.notify();
        true
    }
}
