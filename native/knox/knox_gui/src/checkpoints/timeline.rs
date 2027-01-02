// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoints by day, the newest first (`checkpoints/timeline.ts`).

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use knox_view::checkpoints::graph::LaneColor;
use knox_view::checkpoints::timeline::{BranchForm, TimelineRow, TimelineView};
use knox_view::checkpoints::{Kind, Node};
use knox_view::text::Text;

use super::Checkpoints;
use super::fields::FieldId;
use super::kit::{Hue, Rows, card_color, chip, count, empty, heading, input_color, lane_color, note, search_box, select_box, separator, show, waiting};
use crate::icons::Icon;
use crate::look::{fade, mix, tooltip};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, column, dialog, focus_ring, input_box, row, scrolls, select};

/// Between the days.
const DAY_GAP: f32 = 20.;
/// Below this the buttons of a checkpoint have no texts, and the search is above the kinds.
const NARROW: f32 = 352.;

#[derive(Default)]
pub(super) struct TimelinePage {
    rows: Rows,
    /// What was searched for in the last frame.
    filter: (String, Option<Kind>),
}

impl Checkpoints {
    pub(super) fn draw_timeline(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let state = &ui.state.checkpoints;
        let view = &state.timeline;
        if view.is_loading {
            return waiting(ui, "timeline-loading", ui.text("checkpointTimeline.loading"));
        }
        let title = row(8.)
            .flex_1()
            .min_w_0()
            .child(Icon::History.draw(16., ui.accent()))
            .child(heading("timeline-title", ui.text("timeline"), 14.))
            .child(count(ui, view.count.to_string()).said("timeline-count", view.count.to_string()));
        let branches = view.branch_label().map(|label| {
            let toggle = Button::new(ui, "toggle-branches").kind(ButtonKind::Outlined).icon(Icon::GitBranch, 12.).label(show(ui, &label));
            let toggle = toggle.shrinks().expanded(view.shows_branches).on_click(ui.act(|controller| controller.toggle_timeline_branches()));
            div().min_w_0().max_w(px(192.)).child(toggle)
        });
        let name = ui.text("searchCheckpoints");
        let field = self.fields.show(ui, FieldId::TimelineSearch, name, &view.query, window, cx);
        let search = search_box(ui, &field, window, cx);
        let controller = ui.controller.clone();
        let kinds = [None].into_iter().chain(Kind::ALL.map(Some));
        let kinds = kinds.map(|kind| (kind, ui.text(kind.map_or("allTypes", Kind::label_key)))).collect();
        let kinds = select(ui, "timeline-kind", ui.text("allTypes"), kinds, &view.kind, move |kind, _, _| controller.filter_timeline(kind));
        let is_narrow = self.width - 16. < NARROW;
        let toolbar = div()
            .flex()
            .gap(px(8.))
            .map(|bar| if is_narrow { bar.flex_col() } else { bar.items_center() })
            .child(search)
            .child(div().flex_none().child(select_box(ui, 6., kinds)));
        let pick = state.pick.as_ref().map(|id| {
            let text = format!("{} {}", ui.text("selectCheckpointToCompare"), short(id));
            row(8.)
                .p(px(8.))
                .rounded(px(4.))
                .bg(fade(ui.primary(), 0.1))
                .text_size(px(12.))
                .child(div().said("pick", text.clone()).flex_1().min_w_0().child(text))
                .child(Button::new(ui, "cancel-pick").label(ui.text("cancel")).on_click(ui.act(|controller| controller.cancel_compare())))
        });
        let header = column(8.)
            .flex_none()
            .w_full()
            .p(px(8.))
            .border_b_1()
            .border_color(ui.border())
            .child(row(8.).child(title).children(branches))
            .child(toolbar)
            .children(pick);
        let filter = (view.query.clone(), view.kind);
        let starts_over = self.timeline.filter != filter;
        if starts_over {
            self.timeline.filter = filter;
        }
        self.timeline.rows.set(&view.rows, 0, starts_over);
        let list = if view.rows.is_empty() {
            nothing(ui, view)
        } else {
            let own = ui.clone();
            let is_narrow = self.width - 64. < NARROW;
            let draw = move |index: usize, _: &mut Window, _: &mut gpui::App| draw_row(&own, index, is_narrow).unwrap_or_else(|| div().into_any_element());
            self.timeline.rows.draw(ui, "timeline", draw).role(Role::List).aria_label(ui.text("timeline")).into_any_element()
        };
        let total = |id: &'static str, key: &str, count: usize| note(ui, id, ui.text_with(key, &[("count", &count)]));
        let footer = row(8.)
            .flex_none()
            .w_full()
            .justify_between()
            .px(px(8.))
            .py(px(6.))
            .border_t_1()
            .border_color(ui.border())
            .bg(fade(input_color(ui), 0.3))
            .text_size(px(12.))
            .child(total("total-checkpoints", "totalCheckpoints", view.nodes.len()))
            .child(total("total-branches", "checkpointTimeline.totalBranches", view.branches.len()));
        let dialog = match (&view.deleting, &view.branching) {
            (Some(_), _) => Some(delete_dialog(ui)),
            (None, Some(form)) => Some(self.draw_branch_dialog(ui, form, window, cx)),
            (None, None) => None,
        };
        column(0.)
            .size_full()
            .child(header)
            .when(view.shows_branches && !view.branches.is_empty(), |page| page.child(branch_chips(ui, view)))
            .child(list)
            .child(footer)
            .children(dialog)
            .into_any_element()
    }

    fn draw_branch_dialog(&mut self, ui: &Ui, form: &BranchForm, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let controller = ui.controller.clone();
        let name = ui.text("enterBranchName");
        let is_new = !self.fields.has(FieldId::BranchName);
        let field = self.fields.show(ui, FieldId::BranchName, name.clone(), &form.name, window, cx);
        if is_new {
            self.fields.focus(FieldId::BranchName, window, cx);
        }
        let create = ui.act(|controller| _ = controller.run(|this| async move { this.create_timeline_branch().await }));
        dialog(ui, "timeline-branch", move |_, _| controller.ask_timeline_branch(None))
            .width(448.)
            .icon(Icon::GitBranch)
            .title(ui.text("branch"))
            .child(column(6.).child(div().text_size(px(12.)).child(name)).child(input_box(ui, &field, window, cx)))
            .button(
                Button::new(ui, "cancel")
                    .kind(ButtonKind::Outlined)
                    .label(ui.text("cancel"))
                    .on_click(ui.act(|controller| controller.ask_timeline_branch(None))),
            )
            .button(Button::new(ui, "create-branch").kind(ButtonKind::Filled).icon(Icon::GitBranch, 14.).label(ui.text("branch")).on_click(create))
            .into_any_element()
    }
}

fn short(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn delete_dialog(ui: &Ui) -> AnyElement {
    let controller = ui.controller.clone();
    let delete = ui.act(|controller| _ = controller.run(|this| async move { this.confirm_delete_in_timeline().await }));
    dialog(ui, "timeline-delete", move |_, _| controller.ask_delete_in_timeline(None))
        .width(448.)
        .title(ui.text("deleteAction"))
        .child(note(ui, "delete-question", ui.text("deleteCheckpointConfirm")).text_size(px(13.)))
        .button(
            Button::new(ui, "cancel")
                .kind(ButtonKind::Outlined)
                .label(ui.text("cancel"))
                .on_click(ui.act(|controller| controller.ask_delete_in_timeline(None))),
        )
        .button(Button::new(ui, "delete").kind(ButtonKind::Danger).label(ui.text("deleteAction")).on_click(delete))
        .into_any_element()
}

fn nothing(ui: &Ui, view: &TimelineView) -> AnyElement {
    let clear = (!view.query.is_empty())
        .then(|| crate::widgets::link(ui, "clear-search", ui.text("clearSearch")).on_click(ui.act(|controller| controller.search_timeline(""))));
    let content = empty(ui, "timeline-empty", Icon::History, 32., ui.text("noCheckpointsFound"), None);
    column(4.).flex_1().min_h_0().w_full().items_center().py(px(16.)).child(content).children(clear).into_any_element()
}

fn dot(ui: &Ui, color: LaneColor, size: f32) -> Div {
    div().flex_none().size(px(size)).rounded_full().bg(lane_color(ui, color))
}

fn branch_chips(ui: &Ui, view: &TimelineView) -> impl IntoElement + use<> {
    let chips = view.branches.iter().enumerate().map(|(index, branch)| {
        let id = branch.id.clone();
        let chip = Button::new(ui, ("branch", index)).kind(if branch.is_active { ButtonKind::Filled } else { ButtonKind::Outlined });
        let chip = chip.picture(dot(ui, branch.color, 8.)).label(branch.name.clone()).shrinks().selected(branch.is_active);
        let chip =
            if branch.name.starts_with("what-if/") { chip.title(ui.text_with("checkpointGraph.whatIfBranch", &[("branch", &branch.name)])) } else { chip };
        let chip = chip.on_click(ui.act(move |controller| {
            let id = id.clone();
            controller.run(move |this| async move { this.switch_checkpoint_branch(&id).await });
        }));
        div().flex_none().max_w(px(160.)).child(chip)
    });
    scrolls(ui, "branches")
        .sideways()
        .flex()
        .flex_none()
        .gap(px(8.))
        .w_full()
        .p(px(8.))
        .border_b_1()
        .border_color(ui.border())
        .bg(fade(input_color(ui), 0.3))
        .children(chips)
}

fn draw_row(ui: &Ui, index: usize, is_narrow: bool) -> Option<AnyElement> {
    let view = &ui.state.checkpoints.timeline;
    Some(match *view.rows.get(index)? {
        TimelineRow::Day(time) => {
            let day = time.map(|time| show(ui, &Text::Weekday(time))).unwrap_or_default();
            row(8.)
                .px(px(8.))
                .pt(px(if index == 0 { 12. } else { DAY_GAP - 12. }))
                .pb(px(8.))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(ui.muted())
                .child(Icon::Calendar.draw(12., ui.muted()))
                .child(heading(("day", index), day, 12.).flex_none())
                .child(separator(ui).flex_1())
                .into_any_element()
        }
        TimelineRow::Item { node, color, is_last } => draw_item(ui, index, view.nodes.get(node)?, (color, is_last), is_narrow),
    })
}

fn kind_icon(kind: Kind) -> Icon {
    match kind {
        Kind::Manual => Icon::GitCommit,
        Kind::Auto => Icon::Zap,
        Kind::Ai => Icon::Bot,
        Kind::Merge => Icon::GitMerge,
        Kind::BranchPoint => Icon::GitBranch,
    }
}

fn draw_item(ui: &Ui, index: usize, node: &Node, line: (LaneColor, bool), is_narrow: bool) -> AnyElement {
    let state = &ui.state.checkpoints;
    let view = &state.timeline;
    let (lane, is_last) = line;
    let is_current = view.current(state.selected.as_deref(), state.graph.graph.head.as_deref()) == Some(node.id.as_str());
    let is_picked = state.pick.as_ref() == Some(&node.id);
    let color = Hue::from(node.kind).color(ui);
    let mark = div().flex().flex_none().items_center().justify_center().size(px(20.)).mt(px(8.)).rounded_full();
    let mark = mark.border_1().border_color(fade(color, 0.4)).bg(fade(color, 0.16)).child(kind_icon(node.kind).draw(12., color));
    let rail = div().flex().flex_col().flex_none().items_center().w(px(20.)).child(mark);
    let rail = rail.when(!is_last, |rail| rail.child(div().flex_1().w(px(1.)).mt(px(4.)).bg(fade(lane_color(ui, lane), 0.5))));
    let card = card_color(ui);
    let id = node.id.clone();
    let title = node.timeline_title().to_owned();
    let card = div()
        .id(("card", index))
        .role(Role::ListItem)
        .aria_label(title)
        .aria_selected(is_current)
        .tab_index(0)
        .flex_1()
        .min_w_0()
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(if is_current { ui.accent() } else { ui.contrast_border().unwrap_or(ui.border()) })
        .bg(if is_current { mix(ui.primary(), card, 0.05) } else { card })
        .cursor_pointer()
        .hover({
            let color = mix(input_color(ui), card, 0.5);
            move |card| if is_current { card } else { card.bg(color) }
        })
        .on_click(ui.act(move |controller| controller.select_checkpoint(&id)))
        .child(card_top(ui, view, node, lane))
        .when(view.is_expanded(&node.id), |card| card.child(card_details(ui, node, is_picked, is_narrow)));
    div()
        .w_full()
        .px(px(8.))
        .pb(px(12.))
        .child(
            div()
                .flex()
                .gap(px(8.))
                .rounded(px(8.))
                .border_1()
                .border_color(if is_picked { ui.accent() } else { fade(ui.accent(), 0.) })
                .child(rail)
                .child(focus_ring(ui, card)),
        )
        .into_any_element()
}

fn card_top(ui: &Ui, view: &TimelineView, node: &Node, lane: LaneColor) -> Div {
    let title = node.timeline_title().to_owned();
    let branch = view
        .branch(node)
        .map(|branch| div().said("branch", branch.name.clone()).flex_none().pt(px(6.)).tooltip(tooltip(branch.name.clone())).child(dot(ui, lane, 6.)));
    let title = div()
        .id("title")
        .flex_1()
        .min_w_0()
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .line_height(relative(1.375))
        .line_clamp(2)
        .text_ellipsis()
        .tooltip(tooltip(title.clone()))
        .child(title);
    let changes = &node.file_changes;
    let change = |sign: char, count: u32, hue: Hue| (count > 0).then(|| div().text_color(hue.color(ui)).child(format!("{sign}{count}")));
    let age = show(ui, &node.timeline_age());
    let meta = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.))
        .text_size(px(12.))
        .text_color(ui.muted())
        .child(row(4.).child(Icon::Clock.draw(12., ui.muted())).child(div().said("age", age.clone()).child(age)))
        .child(div().said("id", short(&node.id).to_owned()).font(ui.code_font.clone()).child(short(&node.id).to_owned()))
        .children(change('+', changes.added, Hue::Green))
        .children(change('~', changes.modified, Hue::Yellow))
        .children(change('-', changes.deleted, Hue::Red))
        .children(node.is_incremental.then(|| chip(ui, "Δ", Hue::Purple).said("delta", "Δ")));
    let is_open = view.is_expanded(&node.id);
    let id = node.id.clone();
    let toggle = Button::new(ui, "toggle")
        .color(ui.muted())
        .icon(if is_open { Icon::ChevronDown } else { Icon::ChevronRight }, 12.)
        .title(ui.text(if is_open { "collapse" } else { "expand" }))
        .expanded(is_open)
        .on_click(ui.act(move |controller| controller.toggle_timeline_item(&id)));
    let main = column(6.).flex_1().min_w_0().child(div().flex().gap(px(6.)).children(branch).child(title)).child(meta);
    let tags = node.tags.iter().enumerate().map(|(index, tag)| chip(ui, tag.clone(), Hue::Gray).said(("tag", index), tag.clone()));
    let main = main.when(!node.tags.is_empty(), |main| main.child(row(4.).flex_wrap().children(tags)));
    div().flex().items_start().gap(px(6.)).child(main).child(toggle)
}

fn card_details(ui: &Ui, node: &Node, is_picked: bool, is_narrow: bool) -> Div {
    let message = node.message.as_ref().filter(|message| !message.content.is_empty()).map(|message| {
        let is_user = message.role == "user";
        let (icon, role) = if is_user { (Icon::User, "user") } else { (Icon::Bot, "ai") };
        column(4.)
            .p(px(8.))
            .rounded(px(4.))
            .bg(fade(input_color(ui), 0.5))
            .text_size(px(12.))
            .child(row(4.).text_color(ui.muted()).child(icon.draw(12., ui.muted())).child(ui.text(role)))
            .child(div().said("message", message.content.clone()).w_full().line_clamp(3).text_ellipsis().child(message.content.clone()))
    });
    let button = |id: &'static str, icon: Icon, text: &str| {
        let text = ui.text(text);
        let button = Button::new(ui, id).kind(ButtonKind::Outlined).icon(icon, 12.);
        if is_narrow { button.title(text) } else { button.label(text) }
    };
    // Each button is about this checkpoint.
    let of = |act: fn(&std::sync::Arc<knox_view::controller::Controller>, String)| {
        let id = node.id.clone();
        ui.act(move |controller| act(controller, id.clone()))
    };
    let restore = button("restore", Icon::RotateCcw, "restore")
        .on_click(of(|controller, id| _ = controller.run(move |this| async move { this.open_restore_preview(&id, false).await })));
    let recipe = (ui.state.recipes.settings.enabled && node.file_count() > 0).then(|| {
        button("save-recipe", Icon::Zap, "memoryRecipeSave")
            .on_click(of(|controller, id| _ = controller.run(move |this| async move { this.save_checkpoint_recipe(&id).await })))
    });
    let compare = button("compare", Icon::Eye, if is_picked { "selectSecond" } else { "compare" }).selected(is_picked);
    let compare = if is_picked {
        compare.kind(ButtonKind::Filled)
    } else {
        compare.on_click(of(|controller, id| _ = controller.run(move |this| async move { this.compare_checkpoint(&id).await })))
    };
    let branch = button("branch", Icon::GitBranch, "branch").on_click(of(|controller, id| controller.ask_timeline_branch(Some(&id))));
    let delete = Button::new(ui, "delete").color(ui.error()).icon(Icon::Trash2, 12.).title(ui.text("deleteAction"));
    let delete = delete.on_click(of(|controller, id| controller.ask_delete_in_timeline(Some(&id))));
    let actions = row(6.).flex_wrap().child(restore).children(recipe).child(compare).child(branch).child(delete);
    column(8.).mt(px(10.)).pt(px(10.)).border_t_1().border_color(ui.border()).children(message).child(actions)
}
