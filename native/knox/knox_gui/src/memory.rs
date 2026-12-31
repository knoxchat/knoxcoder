// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memory page: what Knox remembers, where it comes from, and what it does with it.

mod browser;
mod drawing;
mod fields;
mod form;
mod graph;
mod kit;
mod overview;
mod recipes;
mod sessions;
mod settings;
#[cfg(test)]
mod tests;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui::{AnyElement, Context, IntoElement, ParentElement, Styled, Window, deferred, div, px};
use knox_view::memory::browse::FormKind;
use knox_view::state::Route;
use knox_view::state::memory::MemoryTab;
use knox_view::text::Text;

use crate::icons::Icon;
use crate::overlays::parts::Width;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{TabItem, TabStyle, Tabs, column, page_tabs};
use kit::{Tone, banner, close_button, scrolling, show};

/// The widths from which something has more columns.
const WIDTHS: [f32; 2] = [overview::WIDE, sessions::SIDE_BY_SIDE];

#[derive(Default)]
pub struct Memory {
    width: Width,
    fields: fields::Fields,
    /// The form that is open, to see that another one opens.
    form: Option<FormKind>,
    /// By their keys: the long texts that are shown whole, and how tall each is.
    folds: HashMap<String, (bool, Rc<Cell<f32>>)>,
    overview: overview::OverviewTab,
    browser: browser::BrowserTab,
    sessions: sessions::SessionsTab,
    graph: graph::GraphTab,
    recipes: recipes::RecipesTab,
}

impl Memory {
    pub fn draw(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let page = div().relative().size_full().child(self.width.measure(ui, &WIDTHS));
        // Until the host has said which tab was open last.
        let Some(tab) = ui.state.memory.tab else { return page.into_any_element() };
        let notice = ui.state.memory.notice.as_ref().map(|text| {
            let (icon, tone) = if *text == Text::key("memoryActionFailed") { (Icon::X, Tone::Bad) } else { (Icon::Check, Tone::Good) };
            let close = close_button(ui, "close-notice").on_click(ui.act(|controller| controller.dismiss_memory_notice()));
            div().flex_none().px(px(16.)).pt(px(12.)).child(banner(ui, "notice", icon, show(ui, text), tone).child(close))
        });
        let content = match tab {
            MemoryTab::Overview => scrolling(ui, "overview", self.overview.draw(ui, self.width.get())).into_any_element(),
            MemoryTab::Memories => self.draw_browser(ui, window, cx),
            MemoryTab::Sessions => self.draw_sessions(ui, window, cx),
            MemoryTab::Graph => self.draw_graph(ui, cx),
            MemoryTab::Recipes => self.draw_recipes(ui, cx),
            MemoryTab::Settings => scrolling(ui, "settings", self.draw_settings(ui, window, cx)).into_any_element(),
        };
        let dialogs = [self.draw_form(ui, window, cx), self.draw_deletion(ui), self.draw_maintenance_question(ui), self.draw_recipe_question(ui)];
        let body = column(0.).size_full().child(tab_bar(ui, tab, window, cx)).children(notice);
        page.child(body.child(div().flex_1().min_h_0().w_full().child(content)))
            .children(dialogs.into_iter().flatten().map(|dialog| deferred(dialog).with_priority(3)))
            .into_any_element()
    }
}

fn tab_bar(ui: &Ui, current: MemoryTab, window: &mut Window, cx: &mut gpui::App) -> impl IntoElement + use<> {
    let items = MemoryTab::ALL.map(|tab| TabItem::new(tab, Icon::lucide(tab.icon()), ui.text(tab.label_key()))).into();
    let style = TabStyle { shows_labels: true, is_even: false, size: ui.size() - 2. };
    let tabs = Tabs { id: "memory-tabs", name: ui.text("memoryProductSettings"), items, current, style };
    let tabs = page_tabs(ui, tabs, |controller, tab| controller.show_memory_tab(tab), window, cx);
    div().flex_none().w_full().p(px(2.)).border_b_1().border_color(ui.first(&["panel.border"], 0x2b2b2b)).bg(ui.color("sideBar.background")).child(tabs)
}

impl KnoxView {
    /// Closes what is open on the Memory page, or the form that Remember opened elsewhere. `false`: nothing is.
    pub(crate) fn escape_memory(&self) -> bool {
        let controller = self.controller();
        let state = controller.store.snapshot();
        let memory = &state.memory;
        if memory.form.is_some() {
            controller.close_memory_form();
        } else if state.route != Route::Memory {
            return false;
        } else if memory.browser.deleting.is_some() {
            controller.cancel_memory_deletion();
        } else if memory.settings.asking.is_some() {
            controller.answer_maintenance(false);
        } else if state.recipes.question.is_some() {
            controller.answer_recipe_question(false);
        } else if memory.tab == Some(MemoryTab::Memories) && memory.browser.selection.is_some() {
            controller.stop_selecting_memories();
        } else {
            return false;
        }
        true
    }

    /// Whether Select All means the memories, and not a text.
    pub(crate) fn selects_memories(&self) -> bool {
        self.controller()
            .store
            .read(|state| state.route == Route::Memory && state.memory.tab == Some(MemoryTab::Memories) && state.memory.browser.selection.is_some())
    }
}
