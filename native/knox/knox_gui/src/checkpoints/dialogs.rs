// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a restore would change, and two checkpoints side by side (`checkpoints/dialogs.ts`).

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, App, Context, Div, IntoElement, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, px};
use knox_view::checkpoints::diff_view::DiffPlace;
use knox_view::checkpoints::restore::{CompareDialog, Preview, RestoreAction, RestoreDialog, RestoreFile};

use super::Checkpoints;
use super::kit::{Hue, Rows, callout, chip, file_icon, note, show, waiting};
use crate::icons::Icon;
use crate::look::tooltip;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Dialog, Said, check, column, dialog, label, row, switch};

const FILE_HEIGHT: f32 = 46.;
const LIST_HEIGHT: f32 = 256.;

/// The two lists of files of a preview.
#[derive(Default)]
pub(super) struct RestorePage {
    /// The checkpoint that they are of.
    id: String,
    writes: Rows,
    extras: Rows,
}

/// Which of the two lists.
#[derive(Clone, Copy)]
enum Files {
    Written,
    Extra,
}

impl Files {
    fn of(self, preview: &Preview) -> &[RestoreFile] {
        match self {
            Self::Written => &preview.writes,
            Self::Extra => &preview.extras,
        }
    }
}

impl Checkpoints {
    /// The restore has the place above a comparison, because it is asked for in one.
    pub(super) fn draw_dialog(&mut self, ui: &Ui, _: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let state = &ui.state.checkpoints;
        if let Some(dialog) = &state.restore {
            return Some(self.draw_restore(ui, dialog, cx).into_any_element());
        }
        Some(self.draw_compare(ui, state.compare.as_ref()?, cx).into_any_element())
    }

    fn draw_restore(&mut self, ui: &Ui, state: &RestoreDialog, cx: &mut Context<KnoxView>) -> Dialog {
        let controller = ui.controller.clone();
        let card = dialog(ui, "restore-preview", move |_, _| controller.close_checkpoint_dialog())
            .width(672.)
            .icon(Icon::RotateCcw)
            .title(ui.text("restorePreviewTitle"))
            .subtitle(show(ui, &state.subtitle()));
        let error = state.error.as_ref().map(|error| callout(ui, "restore-error", show(ui, error), Hue::Red, true));
        let starts_over = self.restore.id != state.id;
        if starts_over {
            self.restore.id.clone_from(&state.id);
        }
        let mut body = column(12.).w_full().children(error);
        if state.is_loading {
            body = body.child(div().w_full().h(px(110.)).child(waiting(ui, "restore-loading", ui.text("restorePreviewLoading"))));
        } else if let Some(preview) = &state.preview {
            body = if preview.is_empty {
                body.child(note(ui, "restore-empty", ui.text("restorePreviewEmpty")).text_size(px(13.)))
            } else {
                self.draw_preview(ui, state, preview, starts_over, body, cx)
            };
        }
        let name = ui.text("checkpointGraph.menu.restoreMemory");
        let is_on = state.rewinds_memory;
        let flip = ui.act(move |controller| controller.set_restore_rewinds_memory(!is_on));
        let memory =
            row(8.).flex_none().text_size(px(12.)).child(switch(ui, "restore-memory", name.clone(), is_on, 14.).on_click(flip)).child(div().child(name));
        let run = |restores_all: bool| {
            ui.act(move |controller| {
                controller.run(|this| async move { if restores_all { this.restore_all_files().await } else { this.restore_selected_files().await } });
            })
        };
        card.child(body.child(memory))
            .button(
                Button::new(ui, "cancel")
                    .label(ui.text("cancel"))
                    .disabled(state.is_restoring)
                    .on_click(ui.act(|controller| controller.close_checkpoint_dialog())),
            )
            .button(
                Button::new(ui, "restore-selected")
                    .kind(ButtonKind::Outlined)
                    .label(show(ui, &state.selected_label()))
                    .disabled(!state.can_restore_selected())
                    .on_click(run(false)),
            )
            .button(
                Button::new(ui, "restore-all")
                    .kind(ButtonKind::Filled)
                    .label(ui.text(state.all_label_key()))
                    .disabled(!state.can_restore_all())
                    .on_click(run(true)),
            )
    }

    fn draw_preview(&mut self, ui: &Ui, state: &RestoreDialog, preview: &Preview, starts_over: bool, body: Div, cx: &mut Context<KnoxView>) -> Div {
        let total = |id: &'static str, key: &str, count: u32, hue: Hue| {
            let text = format!("{}: {count}", ui.text(key));
            chip(ui, text.clone(), hue).said(id, text)
        };
        let totals = row(6.)
            .flex_wrap()
            .child(total("modified", "modified", preview.modified, Hue::Yellow))
            .child(total("added", "added", preview.added, Hue::Green))
            .child(total("deleted", "deleted", preview.deleted, Hue::Red));
        let (is_all, all) = (state.is_all_selected(), ui.text("selectAll"));
        let all = check(ui, "select-all", all.clone(), is_all, false)
            .on_click(ui.act(move |controller| controller.select_all_restored_files(!is_all)))
            .text_size(px(12.))
            .text_color(ui.muted())
            .child(div().child(all));
        self.restore.writes.set_count(preview.writes.len(), starts_over);
        self.restore.extras.set_count(preview.extras.len(), starts_over);
        let mut body = body
            .child(totals)
            .child(note(ui, "extras-hint", ui.text("restorePreviewExtrasHint")).text_size(px(12.)))
            .child(all)
            .when(!preview.writes.is_empty(), |body| body.child(files(ui, "written-files", "files", Files::Written, preview, &self.restore.writes)));
        if !preview.extras.is_empty() {
            let (is_on, remove) = (state.removes_extras, ui.text("restoreAlsoRemoveExtras"));
            let remove = check(ui, "remove-extras", remove.clone(), is_on, false)
                .on_click(ui.act(move |controller| controller.set_restore_removes_extras(!is_on)))
                .text_size(px(12.))
                .child(div().min_w_0().child(remove));
            body = body
                .child(note(ui, "will-delete", ui.text("restorePreviewWillDelete")).text_size(px(12.)))
                .child(files(ui, "extra-files", "restorePreviewWillDelete", Files::Extra, preview, &self.restore.extras))
                .child(remove);
        }
        if !preview.skipped.is_empty() {
            let text = format!("{}: {}", ui.text("restorePreviewSkipped"), preview.skipped);
            body = body.child(note(ui, "skipped", text).text_size(px(12.)));
        }
        let shown = if state.shows_diff { "restorePreviewHideDiff" } else { "restorePreviewShowDiff" };
        let toggle =
            Button::new(ui, "toggle-diff").icon(Icon::GitCompare, 14.).label(ui.text(shown)).expanded(state.shows_diff).on_click(ui.act(|controller| {
                controller.run(|this| async move { this.toggle_restore_diff().await });
            }));
        let width = self.width.min(672.) - 72.;
        let diff = (state.shows_diff && state.diff.is_some())
            .then(|| div().flex_none().w_full().h(px(LIST_HEIGHT.max(ui.size() * 24.))).child(self.draw_diff(ui, DiffPlace::Restore, width, cx)));
        body.child(div().flex().child(toggle)).children(diff)
    }

    fn draw_compare(&mut self, ui: &Ui, state: &CompareDialog, cx: &mut Context<KnoxView>) -> Dialog {
        let controller = ui.controller.clone();
        let card = dialog(ui, "checkpoint-compare", move |_, _| controller.close_checkpoint_dialog())
            .width(1152.)
            .tall(0.8)
            .icon(Icon::GitCompare)
            .title(ui.text("compareTwoCheckpoints"))
            .subtitle(state.subtitle());
        let body = if state.is_loading {
            waiting(ui, "compare-loading", ui.text("loadingPreviousCheckpoint"))
        } else if let Some(key) = state.error_key {
            callout(ui, "compare-error", ui.text(key), Hue::Red, true).into_any_element()
        } else {
            self.draw_diff(ui, DiffPlace::Compare, self.width.min(1152.) - 34., cx)
        };
        card.child(div().flex_1().min_h_0().w_full().child(body)).button(
            Button::new(ui, "done").kind(ButtonKind::Outlined).label(ui.text("close")).on_click(ui.act(|controller| controller.close_checkpoint_dialog())),
        )
    }
}

fn files(ui: &Ui, id: &'static str, name: &str, which: Files, preview: &Preview, rows: &Rows) -> impl IntoElement + use<> {
    let own = ui.clone();
    let list = rows.draw(ui, id, move |index, _, cx| draw_file(&own, which, index, cx).unwrap_or_else(|| div().into_any_element()));
    let height = (which.of(preview).len() as f32 * FILE_HEIGHT).min(LIST_HEIGHT);
    let list = list.role(Role::List).aria_label(ui.text(name));
    column(0.).flex_none().w_full().h(px(height + 2.)).rounded(px(6.)).border_1().border_color(ui.border()).overflow_hidden().child(list)
}

fn draw_file(ui: &Ui, which: Files, index: usize, cx: &App) -> Option<AnyElement> {
    let state = ui.state.checkpoints.restore.as_ref()?;
    let file = which.of(state.preview.as_ref()?).get(index)?;
    let (path, is_on) = (file.path.clone(), state.is_selected(&file.path));
    let color = match file.action {
        RestoreAction::Overwrite => ui.muted(),
        RestoreAction::Create => Hue::Green.color(ui),
        RestoreAction::Delete => Hue::Red.color(ui),
    };
    let action = ui.text(file.action.label_key());
    let counts = format!("+{}/-{}", file.additions, file.deletions);
    let hunks = ui.text_with("restorePreviewHunks", &[("count", &file.hunks)]);
    let told = format!("{action}, {counts}, {hunks}");
    let main = column(0.).flex_1().min_w_0().child(div().text_size(px(12.)).font(ui.code_font.clone()).child(label(path.clone()))).child(
        row(6.)
            .text_size(px(11.))
            .text_color(ui.muted())
            .child(div().flex_none().text_color(color).child(action))
            .child(div().flex_none().child(counts))
            .child(label(hunks)),
    );
    let line = check(ui, ("file", index), path.clone(), is_on, false)
        .aria_description(told)
        .tooltip(tooltip(path.clone()))
        .on_click(ui.act(move |controller| controller.select_restored_file(&path, !is_on)))
        .w_full()
        .h(px(FILE_HEIGHT))
        .px(px(8.))
        .py(px(4.))
        .when(index > 0, |line| line.border_t_1().border_color(ui.border()))
        .child(div().flex_none().pt(px(2.)).child(file_icon(ui, &file.path, 14., cx)))
        .child(main);
    Some(line.into_any_element())
}
