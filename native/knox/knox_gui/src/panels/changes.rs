// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What changed in the files: uncommitted changes, the worktree of the session, and edits that wait for the user.

use std::rc::Rc;

use gpui::{
    AnyElement, App, Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ListSizingBehavior, ParentElement, Pixels, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement, Styled, UniformListScrollHandle, Window, div, px, uniform_list,
};
use knox_types::GitChangedFile;
use knox_view::panels::git::{ChangedFile, GitPanel};
use knox_view::panels::review::{LineKind, ReviewFile, ReviewPanel, WorktreePanel};
use knox_view::state::panels::{ReviewAction, WorktreeAction};

use super::parts;
use crate::look::tooltip;
use crate::overlays::parts::hover_fill;
use crate::rich_text::{Keys, RichText};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, Said, column, focus_ring, label, row};

const FILE_HEIGHT: f32 = 24.;

/// The uncommitted changes of the workspace.
#[derive(Default)]
pub struct Files {
    kept: Option<(Vec<GitChangedFile>, Option<bool>, Option<Rc<GitPanel>>)>,
    scroll: UniformListScrollHandle,
    /// The row for Tab, from which the arrows go on.
    at: usize,
    focus: Option<FocusHandle>,
}

impl Files {
    pub fn draw(&mut self, ui: &Ui, room: Pixels, _: &Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let panels = &ui.state.panels;
        if self.kept.as_ref().is_none_or(|(files, is_open, _)| *files != panels.git_files || *is_open != panels.git_open) {
            self.kept = Some((panels.git_files.clone(), panels.git_open, GitPanel::new(panels).map(Rc::new)));
        }
        let panel = self.kept.as_ref()?.2.clone()?;
        let title = SharedString::from(panel.title.show(ui.language));
        let name = format!("{title}{}", parts::counts_text(panel.additions, panel.deletions));
        let inside = [
            parts::title(ui, title.clone()).into_any_element(),
            parts::stats().children(parts::line_counts(ui, panel.additions, panel.deletions)).into_any_element(),
        ];
        let head = parts::head(ui, panel.is_open, name, inside, |controller, is_open| controller.set_git_open(is_open));
        let list = panel.is_open.then(|| self.list(ui, &panel, title, room, cx));
        Some(parts::panel(ui, "git").child(head).children(list).into_any_element())
    }

    fn list(&mut self, ui: &Ui, panel: &Rc<GitPanel>, name: SharedString, room: Pixels, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let count = panel.files.len();
        self.at = self.at.min(count.saturating_sub(1));
        let (at, focus) = (self.at, self.focus.get_or_insert_with(|| cx.focus_handle().tab_stop(true)).clone());
        let rows = {
            let (ui, panel, focus) = (ui.clone(), panel.clone(), focus.clone());
            move |range: std::ops::Range<usize>, _: &mut Window, cx: &mut App| {
                let row = |index: usize| Some(draw_file(&ui, index, panel.files.get(index)?, (index == at).then_some(&focus), cx));
                range.filter_map(row).collect::<Vec<_>>()
            }
        };
        let press = cx.listener(move |view, event: &KeyDownEvent, window, cx| {
            let files = &mut view.composer.panels.files;
            let next = match event.keystroke.key.as_str() {
                "down" => files.at + 1,
                "up" => files.at.saturating_sub(1),
                "home" => 0,
                "end" => count,
                _ => return,
            };
            files.at = next.min(count.saturating_sub(1));
            files.scroll.scroll_to_item(files.at, ScrollStrategy::Nearest);
            window.focus(&focus, cx);
            cx.stop_propagation();
            cx.notify();
        });
        let list = uniform_list("rows", count, rows).with_sizing_behavior(ListSizingBehavior::Infer).track_scroll(&self.scroll).max_h(room);
        div().id("files").role(Role::List).aria_label(name).on_key_down(press).pt(px(2.)).pb(px(4.)).child(list)
    }
}

fn draw_file(ui: &Ui, index: usize, file: &ChangedFile, focus: Option<&FocusHandle>, cx: &App) -> AnyElement {
    let hover = hover_fill(ui);
    let counts = if file.is_binary { format!(" {}", ui.text("gitDiffBinary")) } else { parts::counts_text(file.additions, file.deletions) };
    let open = {
        let (uri, is_deleted) = (file.uri.clone(), file.is_deleted);
        ui.act(move |controller| {
            let uri = uri.clone();
            controller.run(|this| async move { this.open_git_file(&uri, is_deleted).await });
        })
    };
    let row = focus_ring(&ui.look, row(6.).id(("file", index)))
        .role(Role::Button)
        .aria_label(format!("{}{counts}", file.name))
        .w_full()
        .h(px(FILE_HEIGHT))
        .px(px(8.))
        .border_1()
        .border_color(crate::look::fade(hover, 0.))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .tooltip(tooltip(file.path.clone()))
        .on_click(open)
        .child(parts::file_type(ui, &file.file_type, cx))
        .child(label(file.name.clone()).flex_1());
    let stats = parts::stats().flex_none();
    let stats = if file.is_binary {
        stats.child(div().text_color(ui.muted()).child(ui.text("gitDiffBinary")))
    } else {
        stats.children(parts::line_counts(ui, file.additions, file.deletions))
    };
    match focus {
        Some(focus) => row.track_focus(focus).tab_index(0),
        None => row,
    }
    .child(stats)
    .into_any_element()
}

/// The copy of the project that the session works in.
pub fn worktree(ui: &Ui) -> Option<AnyElement> {
    let panel = WorktreePanel::new(&ui.state)?;
    let run = |action: WorktreeAction| ui.act(move |controller| _ = controller.run(|this| async move { this.run_worktree(action).await }));
    let buttons = panel.is_active.then(|| {
        let warning = ui.first(&["editorWarning.foreground"], 0xfd7e14);
        let apply = parts::action(ui, "apply", "worktreeApply").title(ui.text("worktreeApplyHint")).name(ui.text("worktreeApply"));
        let discard = parts::action(ui, "discard", "worktreeDiscard").title(ui.text("worktreeDiscardHint")).name(ui.text("worktreeDiscard")).color(warning);
        row(4.)
            .flex_none()
            .child(apply.disabled(!panel.can_apply).on_click(run(WorktreeAction::Apply)))
            .child(discard.disabled(!panel.can_discard).on_click(run(WorktreeAction::Discard)))
    });
    let title = SharedString::from(panel.title.show(ui.language));
    let below = match (panel.error, panel.path) {
        (Some(error), _) => {
            let line = div().id("error").role(Role::Alert).aria_label(error.clone()).text_color(ui.warning());
            Some(line.child(error).into_any_element())
        }
        (None, Some(path)) => Some(parts::hinted("path", path.clone(), path).font(ui.code_font.clone()).text_color(ui.muted()).opacity(0.8).into_any_element()),
        (None, None) => None,
    };
    let head = row(8.).child(label(title.clone()).said("title", title).flex_1().text_color(ui.muted())).children(buttons);
    let panel = parts::panel(ui, "worktree").gap(px(2.)).px(px(10.)).py(px(4.)).text_size(px((ui.size() - 2.).max(9.)));
    Some(panel.child(head).children(below).into_any_element())
}

/// Edits of the agent that are not on the disk until the user applies them (K-026).
pub fn review(ui: &Ui, room: Pixels, keys: &mut Keys, cx: &App) -> Option<AnyElement> {
    let panel = ReviewPanel::new(&ui.state, &ui.controller.workspace())?;
    let run = |action: ReviewAction| ui.act(move |controller| _ = controller.run(|this| async move { this.run_review(action, None).await }));
    let title = SharedString::from(panel.title.show(ui.language));
    let inside = [parts::title(ui, title.clone()).into_any_element()];
    let head = parts::head(ui, panel.is_open, title, inside, |controller, is_open| controller.set_review_open(is_open));
    let all = |id, text: &str, hint: &str| parts::action(ui, id, text).title(ui.text(hint)).name(ui.text(text)).disabled(!panel.can_settle_all);
    let buttons = [
        all("apply-all", "reviewApplyAll", "reviewApplyHint").on_click(run(ReviewAction::Apply)),
        all("discard-all", "reviewDiscardAll", "reviewDiscardHint").on_click(run(ReviewAction::Discard)),
    ];
    let body = panel.is_open.then(|| {
        let error = panel.error.map(|error| div().id("error").role(Role::Alert).aria_label(error.clone()).text_color(ui.warning()).child(error));
        let files: Vec<_> = panel.files.iter().enumerate().map(|(index, file)| review_file(ui, index, file, panel.is_busy, keys, cx)).collect();
        parts::body(ui, room).children(error).children(files)
    });
    Some(parts::panel(ui, "review").child(parts::head_row(head, buttons)).children(body).into_any_element())
}

fn review_file(ui: &Ui, index: usize, file: &ReviewFile, is_busy: bool, keys: &mut Keys, cx: &App) -> AnyElement {
    let run = |action: ReviewAction| {
        let uri = file.uri.clone();
        ui.act(move |controller| {
            let files = Some(vec![uri.clone()]);
            controller.run(|this| async move { this.run_review(action, files).await });
        })
    };
    let is_shown = file.diff.is_some();
    let (add, remove) = (ui.first(&["gitDecoration.addedResourceForeground"], 0x3fb950), ui.first(&["gitDecoration.deletedResourceForeground"], 0xf85149));
    let open = {
        let uri = file.uri.clone();
        ui.act(move |controller| {
            let uri = uri.clone();
            controller.run(|this| async move { this.open_review(&uri).await });
        })
    };
    let name = Button::new(ui, "open").color(ui.first(&["textLink.foreground"], 0x4daafc)).text_size(parts::HEAD);
    let name = name.label(file.name.clone()).title(file.path.clone()).name(file.name.clone()).shrinks().disabled(is_busy).on_click(open);
    // Two buttons of the same name for each file need more to tell them apart.
    let button = |id: &'static str, text: &str| parts::action(ui, id, text).name(format!("{} {}", ui.text(text), file.name));
    let show = button("diff", if is_shown { "reviewHideDiff" } else { "reviewShowDiff" }).expanded(is_shown).disabled(is_busy);
    let show = if is_shown { show.on_click(ui.act(|controller| controller.close_review_diff())) } else { show.on_click(run(ReviewAction::Diff)) };
    let line = row(6.)
        .flex_wrap()
        .py(px(1.))
        .text_size(px(parts::HEAD))
        .child(div().flex_none().text_color(ui.muted()).child(ui.text(file.kind_key)))
        .child(parts::file_type(ui, &file.file_type, cx))
        .child(row(0.).flex_1().min_w(px(80.)).child(name))
        .child(div().flex_none().text_color(add).child(format!("+{}", file.added)))
        .child(div().flex_none().text_color(remove).child(format!("-{}", file.removed)))
        .child(
            row(2.)
                .flex_none()
                .child(show)
                .child(button("apply", "reviewApplyOne").disabled(!file.can_settle).on_click(run(ReviewAction::Apply)))
                .child(button("discard", "reviewDiscardOne").disabled(!file.can_settle).on_click(run(ReviewAction::Discard))),
        );
    let diff = file.diff.as_ref().map(|lines| {
        let mut text = RichText::new(parts::HEAD, (parts::HEAD * 1.5).round());
        for (index, (kind, line)) in lines.iter().enumerate() {
            let color = match kind {
                LineKind::Added => add,
                LineKind::Removed => remove,
                LineKind::Same => ui.muted(),
            };
            let end = if index + 1 < lines.len() { "\n" } else { "" };
            text.push(&format!("{line}{end}"), ui.code_font.clone(), color);
        }
        parts::text_box(ui).id("diff-text").mt(px(4.)).max_h(px(220.)).overflow_y_scroll().child(Rc::new(text).draw(keys.next(), &ui.selection))
    });
    column(0.).id(("file", index)).w_full().child(line).children(diff).into_any_element()
}
