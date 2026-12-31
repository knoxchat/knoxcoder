// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department (`gui/widget/org/page.ts`, ORG-041 to ORG-047): the board, the chart of its seats, the inbox of the CEO and the ledger, with a
//! ticket beside them. It has a page in the settings, too (ORG-170).

mod board;
mod chart;
mod detail;
mod fields;
mod inbox;
mod kit;
mod ledger;
mod patch;
mod settings;
mod stack;
#[cfg(test)]
mod tests;

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Role, Stateful,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use knox_types::protocol::org::OrgCeoAction;
use knox_view::org::board::{Board, BoardStatus};
use knox_view::org::inbox::Press;
use knox_view::org::{self, OrgTab};

use self::fields::Fields;
use self::kit::{Banner, SIZE, banner, button, edge, empty, note, show, status};
use self::stack::Heights;
use crate::composer::key_press;
use crate::icons::Icon;
use crate::look::fade;
use crate::overlays::parts::{Width, heading};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Scroll, column, focus_ring, reveals, row, spacer};

/// On a page that is not wider, a ticket takes the place of what is beside it.
const WIDE: f32 = 720.;

#[derive(Default)]
pub struct Department {
    width: Width,
    fields: Fields,
    heights: Heights,
    /// Of each tab.
    panels: [Scroll; OrgTab::ALL.len()],
    /// The columns of the board to the side.
    columns: Scroll,
    drawer: Scroll,
    /// What the drawer was drawn for.
    opened: Option<String>,
    patches: patch::Patches,
    settings: settings::Settings,
}

impl Department {
    pub fn draw(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let page = column(8.).size_full().p(px(12.)).overflow_hidden().text_size(px(SIZE));
        let Some(board) = ui.state.org.board.clone() else {
            return page.child(empty(ui, None, None).child(status(ui, ui.text("orgLoading")))).into_any_element();
        };
        match &board.status {
            BoardStatus::Off => page.child(empty(ui, Some(ui.text("orgDisabledTitle")), Some(ui.text("orgDisabledBody")))).into_any_element(),
            BoardStatus::Failed(reason) => {
                let retry = button(ui, "retry", org::Look::Plain).label(ui.text("retry")).on_click(ui.act(|controller| {
                    controller.run(|this| async move { this.load_org_board().await });
                }));
                page.child(banner(ui, "failed", Banner::Error, show(ui, reason))).child(div().flex().child(retry)).into_any_element()
            }
            BoardStatus::Ready => page
                .relative()
                .child(div().absolute().top_0().left(px(12.)).right(px(12.)).h(px(0.)).child(self.width.measure(ui, &[WIDE + 0.5])))
                .child(draw_header(ui, &board))
                .children(draw_banners(ui, &board))
                .child(draw_tabs(ui, &board, window, cx))
                .child(self.draw_layout(ui, &board, window, cx))
                .into_any_element(),
        }
    }

    fn draw_layout(&mut self, ui: &Ui, board: &Arc<Board>, window: &mut Window, cx: &mut Context<KnoxView>) -> Div {
        let org = &ui.state.org;
        let is_wide = self.width.get() > WIDE;
        if self.opened != org.selected {
            self.opened.clone_from(&org.selected);
            self.drawer.to_start();
        }
        let panel = (is_wide || org.selected.is_none()).then(|| {
            let scroll = &self.panels[org.tab as usize];
            let part = match org.tab {
                OrgTab::Board => board::draw(ui, board, &self.heights.within(scroll), scroll, &self.columns).into_any_element(),
                OrgTab::Chart => scroll.draw(ui, "chart", chart::draw(ui, &board.chart)).size_full().into_any_element(),
                OrgTab::Inbox => scroll.draw(ui, "inbox", inbox::draw(ui, board, &mut self.fields, window, cx)).size_full().into_any_element(),
                OrgTab::Ledger => ledger::draw(ui, &self.heights.within(scroll), scroll, window, cx).into_any_element(),
            };
            div().id("panel").role(Role::TabPanel).aria_label(ui.text(org.tab.label_key())).flex_1().min_w_0().h_full().child(part)
        });
        let drawer = org.selected.clone().map(|id| self.draw_detail(ui, &id, is_wide, window, cx));
        div().flex().flex_1().min_h_0().w_full().gap(px(8.)).children(panel).children(drawer)
    }

    /// Its page in the settings.
    pub fn draw_settings(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        settings::draw(ui, &mut self.settings, &mut self.fields, window, cx)
    }
}

fn draw_header(ui: &Ui, board: &Board) -> Div {
    let is_busy = ui.state.org.is_busy;
    let act = |id: &'static str, icon: Icon, action: OrgCeoAction| {
        let label = ui.text(id);
        let button = button(ui, id, org::Look::Plain).icon(icon, 12.).name(label.clone()).label(label).disabled(is_busy);
        button.on_click(ui.act(move |controller| controller.press_org_button(Press::Act(action.clone()))))
    };
    let go_on = board.can_continue().then(|| act("orgContinue", Icon::RotateCw, OrgCeoAction::Continue).title(ui.text("orgContinueHint")));
    let pause = board.can_pause().then(|| {
        if board.is_paused {
            act("orgResume", Icon::RotateCw, OrgCeoAction::Resume { epic_id: None })
        } else {
            act("orgPause", Icon::Minus, OrgCeoAction::Pause { epic_id: None })
        }
    });
    let refresh = button(ui, "refresh", org::Look::Plain).icon(Icon::RefreshCw, 12.).title(ui.text("orgRefresh")).on_click(ui.act(|controller| {
        controller.run(|this| async move { this.refresh_org().await });
    }));
    let preset = board.preset.as_ref().map(|preset| note(ui, "preset", ui.text_with("orgPreset", &[("preset", preset)])));
    row(6.)
        .flex_none()
        .flex_wrap()
        .w_full()
        .child(heading("title", ui.text("orgTitle"), 2).text_size(px(SIZE * 1.2)))
        .children(preset)
        .child(spacer())
        .children(go_on)
        .children(pause)
        .child(refresh)
}

fn draw_banners(ui: &Ui, board: &Board) -> impl Iterator<Item = Stateful<Div>> {
    let paused = board.is_paused.then(|| banner(ui, "paused", Banner::Notice, ui.text("orgPausedBanner")));
    let refused = ui.state.org.action_error.as_ref().map(|reason| {
        let words = ui.text_with("orgActionRefused", &[("reason", reason)]);
        kit::banner_with(ui, "refused", Banner::Error, Some(Icon::AlertTriangle), words)
    });
    let warning = |(index, warning): (usize, &String)| banner(ui, ("warning", index), Banner::Warning, warning.clone());
    let warnings: Vec<_> = board.warnings.iter().enumerate().map(warning).collect();
    paused.into_iter().chain(refused).chain(warnings)
}

/// The keyboard is on one of them, and the arrows, Home and End go to the others.
fn draw_tabs(ui: &Ui, board: &Board, window: &mut Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
    let current = ui.state.org.tab;
    let focus = window.use_keyed_state("tabs-focus", cx, |_, cx| OrgTab::ALL.map(|_| cx.focus_handle())).read(cx).clone();
    let accent = ui.first(&["focusBorder"], 0x159994);
    let by_key = {
        let (controller, focus) = (ui.controller.clone(), focus.clone());
        move |event: &KeyDownEvent, window: &mut Window, cx: &mut App| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            if let Some(next) = key_press(event).and_then(|press| current.after(press.key)) {
                cx.stop_propagation();
                controller.set_org_tab(next);
                window.focus(&focus[next as usize], cx);
            }
        }
    };
    let tab = |tab: OrgTab| {
        let is_current = tab == current;
        let name = ui.text(tab.label_key());
        let count = if tab == OrgTab::Inbox { board.inbox_count() } else { 0 };
        let waiting = (count > 0).then(|| format!("{name}, {}", ui.text_with("orgInboxCount", &[("count", &count)])));
        let handle: FocusHandle = focus[tab as usize].clone().tab_stop(is_current).tab_index(0);
        let tab = div()
            .id(("tab", tab as usize))
            .role(Role::Tab)
            .aria_label(waiting.map_or_else(|| name.clone(), Into::into))
            .aria_selected(is_current)
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .py(px(4.))
            .border_1()
            .border_color(fade(accent, 0.))
            .text_color(if is_current { ui.foreground() } else { ui.muted() })
            .cursor_pointer()
            .child(name)
            .when(count > 0, |shown| shown.child(count_badge(ui, count)))
            .when(is_current, |shown| shown.child(div().absolute().left_0().right_0().bottom(px(-2.)).h(px(2.)).bg(accent)))
            .track_focus(&handle)
            .on_click(ui.act(move |controller| controller.set_org_tab(tab)));
        reveals(focus_ring(ui, tab.relative()))
    };
    row(2.)
        .id("tabs")
        .role(Role::TabList)
        .aria_label(ui.text("orgTitle"))
        .flex_none()
        .flex_wrap()
        .w_full()
        .border_b_1()
        .border_color(edge(ui))
        .on_key_down(by_key)
        .children(OrgTab::ALL.map(tab))
}

/// How many things wait for the CEO.
fn count_badge(ui: &Ui, count: usize) -> Div {
    div()
        .min_w(px(16.))
        .px(px(4.))
        .rounded(px(8.))
        .text_center()
        .text_size(px(SIZE * 0.85))
        .font_weight(FontWeight::NORMAL)
        .bg(ui.first(&["badge.background"], 0x616161))
        .text_color(ui.first(&["badge.foreground"], 0xf8f8f8))
        .when_some(ui.contrast_border(), |badge, color| badge.border_1().border_color(color))
        .child(count.to_string())
}
