// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Above the graph: the bar with what is going on, the search and the settings.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    deferred, div, px,
};
use knox_view::checkpoints::graph::BranchFilter;
use knox_view::checkpoints::graph_view::GraphAction;

use super::Checkpoints;
use super::fields::FieldId;
use super::kit::{note, select_box, show};
use crate::icons::Icon;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, Said, check, column, input_box, label, link, row, scrolls, select};

/// A button of the bar: its text in the colour of the page.
fn bar_button(ui: &Ui, id: &'static str, text: impl Into<SharedString>) -> Button {
    Button::new(ui, id).color(ui.foreground()).label(text)
}

fn action_button(ui: &Ui, action: GraphAction) -> Button {
    let button = bar_button(ui, action.label_key(), ui.text(action.label_key())).disabled(ui.state.checkpoints.graph.is_busy);
    button.color(ui.accent()).on_click(ui.act(move |controller| {
        controller.run(|this| async move { this.run_graph_action(action).await });
    }))
}

/// Something that is going on, with what can be done about it.
fn progress(id: &'static str, text: impl Into<SharedString>) -> gpui::Stateful<Div> {
    let text = text.into();
    row(4.).id(id).role(Role::Status).aria_label(text.clone()).max_w_full().flex_wrap().font_weight(FontWeight::MEDIUM).child(label(text))
}

impl Checkpoints {
    pub(super) fn draw_graph_bar(&self, ui: &Ui) -> Div {
        let state = &ui.state.checkpoints;
        let graph = &state.graph;
        let folders = (state.folders.len() > 1).then(|| workspace_select(ui));
        let going_on = &graph.progress;
        let detached = going_on.detached_label().map(|text| progress("detached", show(ui, &text)));
        let merge = going_on.merge.as_ref().map(|merge| {
            let conflicts = merge.conflicts_label();
            progress("merge", show(ui, &merge.label()))
                .when(!conflicts.is_empty(), |chip| {
                    chip.child(div().said("conflicts", conflicts.clone()).min_w_0().text_color(ui.muted()).child(label(conflicts)))
                })
                .child(action_button(ui, GraphAction::MergeContinue))
                .child(action_button(ui, GraphAction::MergeAbort))
        });
        let bisect = going_on.bisect.as_ref().map(|bisect| {
            let steps = [GraphAction::BisectGood, GraphAction::BisectBad, GraphAction::BisectSkip];
            progress("bisect", show(ui, &bisect.label()))
                .when(!bisect.is_found(), |chip| chip.children(steps.map(|step| action_button(ui, step))))
                .child(action_button(ui, GraphAction::BisectReset))
        });
        let stash = going_on.stash_label().map(|text| progress("stash", show(ui, &text)).child(action_button(ui, GraphAction::StashPop)));
        let compare = graph.compare_label(ui.language).map(|text| {
            let clear = bar_button(ui, "compare-clear", ui.text("checkpointGraph.compareClear"));
            progress("compare", text).child(clear.color(ui.accent()).on_click(ui.act(|controller| controller.clear_graph_compare())))
        });
        let mutes = graph.ui.mutes;
        row(4.)
            .flex_none()
            .flex_wrap()
            .w_full()
            .px(px(8.))
            .py(px(4.))
            .border_b_1()
            .border_color(ui.border())
            .children(folders)
            .child(branch_list(ui))
            .child(bar_button(ui, "refresh", ui.text("checkpointGraph.refresh")).on_click(ui.act(|controller| {
                controller.run(|this| async move { this.load_checkpoints().await });
            })))
            .children(detached)
            .children(merge)
            .children(bisect)
            .children(stash)
            .child(
                bar_button(ui, "find", ui.text("checkpointGraph.find"))
                    .expanded(graph.find.is_open)
                    .on_click(ui.act(|controller| controller.open_graph_find())),
            )
            .child(
                bar_button(ui, "mute", ui.text(if mutes { "checkpointGraph.mute" } else { "checkpointGraph.muteOff" }))
                    .selected(mutes)
                    .on_click(ui.act(move |controller| controller.change_graph_ui(|ui| ui.mutes = !mutes))),
            )
            .child(
                bar_button(ui, "settings", ui.text("checkpointGraph.settings"))
                    .expanded(graph.is_settings_open)
                    .on_click(ui.act(|controller| controller.toggle_graph_settings())),
            )
            .children(compare)
    }

    pub(super) fn draw_graph_find(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let find = &ui.state.checkpoints.graph.find;
        let name = ui.text("checkpointGraph.find");
        let field = self.fields.show(ui, FieldId::Find, name.clone(), &find.query, window, cx);
        let opens_details = find.opens_details;
        let open_details = ui.text("checkpointGraph.findOpenDetails");
        let step = |id, key, is_back| bar_button(ui, id, ui.text(key)).on_click(ui.act(move |controller| controller.step_graph_find(is_back)));
        popup(ui, row(6.))
            .id("graph-find")
            .role(Role::Search)
            .aria_label(name)
            .left(px(8.))
            .right(px(8.))
            .top(px(4.))
            .flex_wrap()
            .px(px(8.))
            .py(px(4.))
            .child(div().flex_1().min_w(px(120.)).child(input_box(ui, &field, window, cx).py(px(2.))))
            .child(note(ui, "find-count", show(ui, &find.count_label())).role(Role::Status).flex_none())
            .child(step("find-previous", "checkpointGraph.findPrevious", true))
            .child(step("find-next", "checkpointGraph.findNext", false))
            .child(
                check(ui, "find-details", open_details.clone(), opens_details, false)
                    .on_click(ui.act(move |controller| controller.set_find_opens_details(!opens_details)))
                    .child(label(open_details)),
            )
            .child(bar_button(ui, "find-close", ui.text("checkpointGraph.findClose")).on_click(ui.act(|controller| controller.close_graph_find())))
            .into_any_element()
    }

    pub(super) fn draw_graph_settings(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let graph = &ui.state.checkpoints.graph;
        let line = |key, control: AnyElement| column(2.).child(div().text_color(ui.muted()).child(ui.text(key))).child(control);
        let places = vec![(false, ui.text("checkpointGraph.detailsInline")), (true, ui.text("checkpointGraph.detailsDock"))];
        let controller = ui.controller.clone();
        let place = select(ui, "details-place", ui.text("checkpointGraph.detailsLocation"), places, &graph.ui.is_docked, move |is_docked, _, _| {
            controller.change_graph_ui(|ui| ui.is_docked = is_docked);
        });
        let styles = vec![(false, ui.text("checkpointGraph.dateRelative")), (true, ui.text("checkpointGraph.dateAbsolute"))];
        let controller = ui.controller.clone();
        let dates = select(ui, "date-style", ui.text("checkpointGraph.dateStyle"), styles, &graph.ui.has_absolute_dates, move |is_absolute, _, _| {
            controller.change_graph_ui(|ui| ui.has_absolute_dates = is_absolute);
        });
        let (mutes, mute) = (graph.ui.mutes, ui.text("checkpointGraph.mute"));
        let colors: Vec<_> = graph
            .ui
            .lane_colors
            .iter()
            .enumerate()
            .map(|(index, color)| {
                let name = format!("{} {}", ui.text("checkpointGraph.colors"), index + 1);
                let field = self.fields.show(ui, FieldId::LaneColor(index), name, color, window, cx);
                let swatch = div().flex_none().size(px(10.)).rounded(px(2.)).bg(super::kit::lane_color(ui, graph.ui.lane_color(index)));
                row(4.).w(px(116.)).child(swatch).child(input_box(ui, &field, window, cx).px(px(4.)).py(px(2.)))
            })
            .collect();
        let close = bar_button(ui, "settings-close", ui.text("checkpointGraph.findClose")).on_click(ui.act(|controller| controller.toggle_graph_settings()));
        popup(ui, column(8.))
            .id("graph-settings")
            .role(Role::Group)
            .aria_label(ui.text("checkpointGraph.settings"))
            .right(px(8.))
            .top(px(32.))
            .w(px(256.))
            .max_w(px(self.width - 16.))
            .p(px(8.))
            .child(line("checkpointGraph.detailsLocation", select_box(ui, 6., place).into_any_element()))
            .child(line("checkpointGraph.dateStyle", select_box(ui, 6., dates).into_any_element()))
            .child(
                check(ui, "settings-mute", mute.clone(), mutes, false)
                    .on_click(ui.act(move |controller| controller.change_graph_ui(|ui| ui.mutes = !mutes)))
                    .child(label(mute)),
            )
            .child(line("checkpointGraph.colors", row(4.).flex_wrap().children(colors).into_any_element()))
            .child(link(ui, "configuration", ui.text("checkpointGraph.showConfiguration")).on_click(ui.act(|controller| controller.open_checkpoint_settings())))
            .child(row(0.).justify_end().child(close))
            .into_any_element()
    }
}

/// A box above the page.
fn popup<E: Styled + InteractiveElement>(ui: &Ui, content: E) -> E {
    content
        .absolute()
        .occlude()
        .rounded(px(4.))
        .border_1()
        .border_color(ui.border())
        .bg(ui.first(&["editorWidget.background", "editor.background"], 0x202020))
        .text_size(px(12.))
        .shadow_md()
}

/// Which folder of the workspace the checkpoints are of.
pub(super) fn workspace_select(ui: &Ui) -> Div {
    let state = &ui.state.checkpoints;
    let folders = state.folders.iter().map(|folder| (folder.path.clone(), SharedString::from(folder.name.clone()))).collect();
    let controller = ui.controller.clone();
    let current = state.active_folder.clone().or_else(|| state.folders.first().map(|folder| folder.path.clone())).unwrap_or_default();
    let select = select(ui, "workspace", ui.text("checkpointGraph.workspace"), folders, &current, move |path, _, _| {
        controller.run(|this| async move { this.set_checkpoint_folder(&path).await });
    });
    select_box(ui, 6., select)
}

/// The button that opens the list of branches, and the list. It stays open while several are ticked.
fn branch_list(ui: &Ui) -> Div {
    let graph = &ui.state.checkpoints.graph;
    let filter = &graph.ui.filter;
    let is_open = graph.is_branch_list_open;
    let button = Button::new(ui, "branches")
        .color(ui.foreground())
        .label(ui.text(filter.label_key()))
        .end(Icon::ChevronDown.draw(12., ui.muted()))
        .expanded(is_open)
        .on_click(ui.act(|controller| controller.toggle_branch_list()));
    let choose = |id: &'static str, filter: BranchFilter, is_on: bool| {
        let name = ui.text(filter.label_key());
        check(ui, id, name.clone(), is_on, false).child(label(name)).on_click(ui.act(move |controller| {
            let filter = filter.clone();
            controller.run(|this| async move { this.filter_graph_branches(filter).await });
        }))
    };
    let list = is_open.then(|| {
        let branches = graph.graph.branches.iter().enumerate().map(|(index, branch)| {
            let (id, is_ticked) = (branch.id.clone(), filter.is_ticked(branch));
            check(ui, ("branch", index), branch.name.clone(), is_ticked, false).child(label(branch.name.clone())).on_click(ui.act(move |controller| {
                let id = id.clone();
                controller.run(|this| async move { this.tick_graph_branch(&id, !is_ticked).await });
            }))
        });
        let list = popup(ui, scrolls(ui, "branch-list").flex().flex_col().gap(px(4.)))
            .role(Role::Group)
            .aria_label(ui.text("checkpointGraph.branches"))
            .top(px(24.))
            .left_0()
            .w(px(192.))
            .max_h(px(260.))
            .p(px(6.))
            .child(choose("all-branches", BranchFilter::All, *filter == BranchFilter::All))
            .child(choose("active-branch", BranchFilter::Active, *filter == BranchFilter::Active))
            .children(branches);
        deferred(list).with_priority(1)
    });
    div().relative().flex_none().rounded(px(4.)).border_1().border_color(ui.border()).child(button).children(list)
}
