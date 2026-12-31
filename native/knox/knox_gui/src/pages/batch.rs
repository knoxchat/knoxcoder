// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Edits that wait in several files: the user keeps or rejects all of them, or those that they select.

use std::ops::Range;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ListSizingBehavior, ParentElement, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, accesskit::Toggled, div, px, uniform_list,
};
use knox_types::protocol::host::PendingFile;
use knox_util::uri;
use knox_view::code_block::split_path;
use knox_view::controller::{BatchAction, Controller};
use knox_view::state::{Route, State};

use super::parts::{body, header, page};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::overlays::parts::{heading, hover_fill};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, badge, column, focus_ring, label, row, shrinks_first};

#[derive(Default)]
pub struct BatchView {
    scroll: UniformListScrollHandle,
    /// The row for Tab, from which the arrows go on.
    at: usize,
    focus: Option<FocusHandle>,
}

/// Keeps or rejects the selected files, or all when none is.
fn settle(controller: &Arc<Controller>, accept: bool) {
    let selected = controller.store.read(|state| {
        let files = state.panels.pending_files.iter().filter(|file| file.selected).map(|file| file.filepath.clone()).collect::<Vec<_>>();
        (!state.panels.batch_busy && !state.panels.pending_files.is_empty()).then_some(files)
    });
    let Some(files) = selected else { return };
    let action = match (accept, files.is_empty()) {
        (true, true) => BatchAction::AcceptAll,
        (false, true) => BatchAction::RejectAll,
        (true, false) => BatchAction::Accept(files),
        (false, false) => BatchAction::Reject(files),
    };
    controller.run(|this| async move { this.settle_pending_files(action).await });
}

fn toggle(state: &mut State, path: &str) {
    if let Some(file) = state.panels.pending_files.iter_mut().find(|file| file.filepath == path) {
        file.selected = !file.selected;
    }
}

impl KnoxView {
    /// `knox.batch.acceptSelected` and `knox.batch.rejectSelected`: only what is selected, never all.
    pub fn settle_selected_files(&mut self, accept: bool, cx: &mut Context<Self>) {
        if self.controller().store.read(|state| state.panels.pending_files.iter().any(|file| file.selected)) {
            settle(self.controller(), accept);
        }
        cx.notify();
    }
}

impl BatchView {
    pub fn draw(&mut self, ui: &Ui, cx: &mut Context<KnoxView>) -> AnyElement {
        let files = &ui.state.panels.pending_files;
        let page = page("batch").child(header(ui, "batchDiff", Route::Chat));
        if files.is_empty() {
            let text = ui.text("noPendingDiffs");
            let text = div().id("none").role(Role::Status).aria_label(text.clone()).opacity(0.8).child(text);
            return page.child(body().text_size(px(13.)).child(text)).into_any_element();
        }
        let is_busy = ui.state.panels.batch_busy;
        let selected = files.iter().filter(|file| file.selected).count();
        let changes: u32 = files.iter().map(|file| file.num_diffs).sum();
        let count = format!("{} {}, {changes} {}", files.len(), ui.text("files"), ui.text("changes"));
        let select = |id: &'static str, is_selected: bool| {
            let button = Button::new(ui, id).label(ui.text(id)).disabled(is_busy);
            button.on_click(ui.act(move |controller| {
                controller.store.update(|state| state.panels.pending_files.iter_mut().for_each(|file| file.selected = is_selected));
            }))
        };
        let head = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .border_b_1()
            .border_color(ui.border())
            .child(Icon::Package.draw(16., ui.accent()))
            .child(heading("count", count, 2).text_size(px(13.)).flex_1().min_w(px(120.)))
            .child(row(4.).flex_none().child(select("selectAll", true)).child(select("deselectAll", false)));
        let foot_text = SharedString::from(format!("{selected}/{} {}", files.len(), ui.text("selected")));
        let foot_text = label(foot_text.clone()).id("selected").role(Role::Status).aria_label(foot_text).text_color(ui.muted());
        let (reject, accept) = if selected == 0 { ("rejectAll", "acceptAll") } else { ("rejectSelected", "acceptSelected") };
        let accept = Button::new(ui, "accept").kind(ButtonKind::Filled).label(ui.text(if is_busy { "applying" } else { accept }));
        let reject = Button::new(ui, "reject").kind(ButtonKind::Outlined).label(ui.text(reject));
        let foot = div().flex().flex_wrap().items_center().gap(px(8.)).px(px(12.)).py(px(8.)).border_t_1().border_color(ui.border()).child(foot_text).child(
            row(8.)
                .flex_none()
                .ml_auto()
                .child(reject.disabled(is_busy).on_click(ui.act(|controller| settle(controller, false))))
                .child(accept.disabled(is_busy).on_click(ui.act(|controller| settle(controller, true)))),
        );
        let list = self.list(ui, files.clone(), cx);
        let panel = column(0.).flex_none().border_1().border_color(ui.border()).rounded(px(6.)).bg(ui.color("editor.background")).overflow_hidden();
        page.child(body().text_size(px(13.)).child(panel.child(head).child(list).child(foot))).into_any_element()
    }

    fn list(&mut self, ui: &Ui, files: Vec<PendingFile>, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let count = files.len();
        self.at = self.at.min(count.saturating_sub(1));
        let (at, focus) = (self.at, self.focus.get_or_insert_with(|| cx.focus_handle().tab_stop(true)).clone());
        let rows = {
            let (ui, focus, folders) = (ui.clone(), focus.clone(), vec![ui.controller.workspace()]);
            move |range: Range<usize>, _: &mut Window, _: &mut App| {
                range.filter_map(|index| Some(draw_file(&ui, &folders, index, files.get(index)?, (index == at).then_some(&focus)))).collect::<Vec<_>>()
            }
        };
        let press = cx.listener(move |view, event: &KeyDownEvent, window, cx| {
            let batch = &mut view.pages.batch;
            let next = match event.keystroke.key.as_str() {
                "down" => batch.at + 1,
                "up" => batch.at.saturating_sub(1),
                "home" => 0,
                "end" => count,
                _ => return,
            };
            batch.at = next.min(count.saturating_sub(1));
            batch.scroll.scroll_to_item(batch.at, ScrollStrategy::Nearest);
            window.focus(&focus, cx);
            cx.stop_propagation();
            cx.notify();
        });
        let list = uniform_list("rows", count, rows).with_sizing_behavior(ListSizingBehavior::Infer).track_scroll(&self.scroll).max_h(px(300.));
        div().id("files").role(Role::List).aria_label(ui.text("files")).on_key_down(press).child(list)
    }
}

/// `folders`: the URIs of the workspace, in which a path is short.
fn draw_file(ui: &Ui, folders: &[String], index: usize, file: &PendingFile, focus: Option<&FocusHandle>) -> impl IntoElement + use<> {
    let full = uri::to_path(&file.filepath).to_string_lossy().into_owned();
    let short = uri::find_in_dirs(&file.filepath, folders).ok().filter(|found| found.found_in_dir.is_some());
    let (folder, name) = split_path(short.as_ref().map_or(&full, |found| &found.relative_path_or_basename));
    let color = ui.foreground();
    let fill = if file.selected { (ui.theme)("list.inactiveSelectionBackground").unwrap_or_else(|| fade(ui.primary(), 0.16)) } else { fade(color, 0.) };
    let mark = if file.selected { Icon::SquareCheckBig } else { Icon::Square };
    let hover = hover_fill(ui);
    let path = file.filepath.clone();
    let click = ui.change(move |view, window, cx| {
        let batch = &mut view.pages.batch;
        batch.at = index;
        // The arrows go on from here.
        if let Some(focus) = &batch.focus {
            window.focus(focus, cx);
        }
        view.controller().store.update(|state| toggle(state, &path));
    });
    let changes = file.num_diffs.to_string();
    let row = focus_ring(ui, row(8.).id(("file", index)))
        .role(Role::CheckBox)
        .aria_label(format!("{name}, {changes} {}", ui.text("changes")))
        .aria_toggled(Toggled::from(file.selected))
        .w_full()
        .h(px(28.))
        .px(px(12.))
        .border_1()
        .border_color(fade(color, 0.))
        .bg(fill)
        .cursor_pointer()
        .when(!file.selected, |row| row.hover(move |style| style.bg(hover)))
        .tooltip(tooltip(full))
        .on_click(click);
    let row = match focus {
        Some(focus) => row.track_focus(focus).tab_index(0),
        None => row,
    };
    row.child(mark.draw(14., if file.selected { ui.accent() } else { ui.muted() }))
        .child(label(name))
        .child(shrinks_first(folder).flex_1().text_color(ui.muted()))
        .child(badge(ui, changes, ui.accent()))
}
