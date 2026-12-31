// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files of a checkpoint or of a comparison in their folders. The arrows go through them, as in the explorer.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, App, Div, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Role, StatefulInteractiveElement, Styled, Window, div, px};
use knox_view::checkpoints::details::DetailsTab;
use knox_view::checkpoints::diff::DiffFile;
use knox_view::checkpoints::diff_view::{DiffPlace, DiffView};
use knox_view::checkpoints::tree::{Tree, TreeEntry};
use knox_view::controller::Controller;
use knox_view::state::checkpoints::CheckpointsState;

use super::kit::{Hue, Rows, chip, file_icon};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::ui::Ui;
use crate::widgets::{Reveals, ScrollArea, focus_ring, label, row};

const INDENT: f32 = 12.;
const ROW_HEIGHT: f32 = 24.;

/// The comparison that shows at `place`.
pub(super) fn diff_at(state: &CheckpointsState, place: DiffPlace) -> Option<&DiffView> {
    match place {
        DiffPlace::Restore => state.restore.as_ref()?.diff.as_ref(),
        DiffPlace::Compare => state.compare.as_ref()?.diff.as_ref(),
        DiffPlace::Details => state.details.as_ref()?.diff.as_ref(),
    }
}

/// Which files a tree is of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TreeOf {
    Diff(DiffPlace),
    /// Those that the checkpoint of the details has.
    Snapshots,
}

impl TreeOf {
    fn tree(self, state: &CheckpointsState) -> Option<(&Tree, &Arc<Vec<usize>>)> {
        match self {
            Self::Diff(place) => diff_at(state, place).map(|view| (&view.diff.tree, &view.tree_rows)),
            Self::Snapshots => {
                let dialog = state.details.as_ref()?;
                Some((&dialog.details.as_ref()?.tree, &dialog.tree_rows))
            }
        }
    }

    fn is_open(self, state: &CheckpointsState, path: &str) -> bool {
        match self {
            Self::Diff(place) => diff_at(state, place).is_some_and(|view| view.is_folder_open(path)),
            Self::Snapshots => state.details.as_ref().is_some_and(|dialog| dialog.is_folder_open(path)),
        }
    }

    fn is_selected(self, state: &CheckpointsState, file: usize) -> bool {
        match self {
            Self::Diff(place) => diff_at(state, place).is_some_and(|view| view.is_selected(file)),
            Self::Snapshots => state.details.as_ref().is_some_and(|dialog| dialog.tab == DetailsTab::Files && dialog.is_selected(file)),
        }
    }

    /// Shows a file; opens or closes a folder.
    fn click(self, controller: &Arc<Controller>, index: usize, entry: &TreeEntry) {
        match (self, entry.file) {
            (Self::Snapshots, _) => controller.click_details_entry(index),
            (Self::Diff(place), Some(file)) => _ = controller.run(|this| async move { this.select_diff_file(place, file).await }),
            (Self::Diff(place), None) => controller.toggle_diff_folder(place, &entry.path),
        }
    }

    fn file(self, state: &CheckpointsState, file: usize) -> Option<&DiffFile> {
        match self {
            Self::Diff(place) => diff_at(state, place)?.diff.files.get(file),
            Self::Snapshots => None,
        }
    }
}

pub(super) struct TreeList {
    rows: Rows,
    /// The entry that the arrows are on.
    at: Rc<Cell<Option<usize>>>,
}

impl Default for TreeList {
    fn default() -> Self {
        Self { rows: Rows::of_height(ROW_HEIGHT), at: Rc::default() }
    }
}

impl TreeList {
    /// Fills the room that is left in a column. `is_other`: the files are of another checkpoint than before.
    pub(super) fn draw(&mut self, ui: &Ui, of: TreeOf, is_other: bool) -> Reveals<ScrollArea> {
        let state = &ui.state.checkpoints;
        if is_other {
            self.at.set(None);
        }
        if let Some((_, rows)) = of.tree(state) {
            self.rows.set(rows, 0, is_other);
        }
        let (own, at) = (ui.clone(), self.at.clone());
        let list = self.rows.draw(ui, "files", move |index, _, cx| draw_entry(&own, of, index, &at, cx).unwrap_or_else(|| div().into_any_element()));
        let list = list.role(Role::Tree).aria_label(ui.text("fileTree")).tab_index(0).border_1().border_color(gpui::transparent_black());
        focus_ring(ui, list).on_key_down(self.keys(ui, of))
    }

    fn keys(&self, ui: &Ui, of: TreeOf) -> impl Fn(&KeyDownEvent, &mut Window, &mut App) + use<> {
        let (own, at, list) = (ui.clone(), self.at.clone(), self.rows.list.clone());
        move |event, _, cx| {
            if event.keystroke.modifiers.modified() {
                return;
            }
            let state = &own.state.checkpoints;
            let Some((tree, rows)) = of.tree(state) else { return };
            let selected = || rows.iter().position(|row| tree.entries()[*row].file.is_some_and(|file| of.is_selected(state, file)));
            let row = at.get().and_then(|entry| rows.iter().position(|row| *row == entry)).or_else(selected);
            let entry = row.map(|row| &tree.entries()[rows[row]]);
            let next = match event.keystroke.key.as_str() {
                "down" => row.map_or(0, |row| row + 1).min(rows.len().saturating_sub(1)),
                "up" => row.map_or(0, |row| row.saturating_sub(1)),
                "home" => 0,
                "end" => rows.len().saturating_sub(1),
                key @ ("left" | "right" | "enter" | "space") => {
                    let Some((row, entry)) = row.zip(entry).filter(|(_, entry)| entry.is_folder()) else { return };
                    let is_open = of.is_open(state, &entry.path);
                    if key != if is_open { "right" } else { "left" } {
                        of.click(&own.controller, rows[row], entry);
                    }
                    cx.stop_propagation();
                    return;
                }
                _ => return,
            };
            cx.stop_propagation();
            let Some(place) = rows.get(next).copied() else { return };
            at.set(Some(place));
            list.scroll_to_reveal_item(next);
            let entry = &tree.entries()[place];
            if !entry.is_folder() {
                of.click(&own.controller, place, entry);
            }
            // An error means that the view has closed.
            _ = own.view.update(cx, |_, cx| cx.notify());
        }
    }
}

fn draw_entry(ui: &Ui, of: TreeOf, index: usize, at: &Rc<Cell<Option<usize>>>, cx: &App) -> Option<AnyElement> {
    let state = &ui.state.checkpoints;
    let (tree, rows) = of.tree(state)?;
    let place = *rows.get(index)?;
    let entry = tree.entries().get(place)?;
    let is_selected = entry.file.is_some_and(|file| of.is_selected(state, file));
    let is_open = entry.is_folder() && of.is_open(state, &entry.path);
    let color = if entry.is_folder() { ui.muted() } else { ui.foreground() };
    let picture = if entry.is_folder() {
        let chevron = if is_open { Icon::ChevronDown } else { Icon::ChevronRight };
        let folder = if is_open { Icon::FolderOpen } else { Icon::Folder };
        row(4.).flex_none().child(chevron.draw(12., ui.muted())).child(folder.draw(12., ui.muted()))
    } else {
        // Below the folder's own picture.
        row(4.).flex_none().child(div().size(px(12.))).child(file_icon(ui, &entry.name, 12., cx))
    };
    let file = entry.file.and_then(|file| of.file(state, file));
    // What the marks at the end say to the eye.
    let mark = file.map(|file| if file.is_binary { ", BIN".into() } else { file.letter().map(|letter| format!(", {letter}")).unwrap_or_default() });
    let name = format!("{}{}", entry.name, mark.unwrap_or_default());
    let stats = file.map(|file| stats(ui, file));
    let (own, clicked) = (ui.clone(), at.clone());
    let shown = row(6.)
        .id(("entry", index))
        .role(Role::TreeItem)
        .aria_label(name)
        .aria_level(entry.depth + 1)
        .aria_selected(is_selected)
        .when(entry.is_folder(), |row| row.aria_expanded(is_open))
        .when(at.get() == Some(place) || at.get().is_none() && is_selected, |row| row.aria_active_descendant())
        .w_full()
        .h(px(ROW_HEIGHT))
        .pl(px(6. + entry.depth as f32 * INDENT))
        .pr(px(8.))
        .border_l_2()
        .border_color(if is_selected { ui.accent() } else { fade(ui.accent(), 0.) })
        .when(is_selected, |row| row.bg(fade(ui.primary(), 0.12)))
        .when(at.get() == Some(place) && !is_selected, |row| row.bg(fade(ui.foreground(), 0.08)))
        .hover(|style| style.bg(fade(ui.foreground(), 0.08)))
        .text_size(px(12.))
        .text_color(color)
        .cursor_pointer()
        .tooltip(tooltip(entry.path.clone()))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let state = &own.state.checkpoints;
            if let Some(entry) = of.tree(state).and_then(|(tree, _)| tree.entries().get(place)) {
                clicked.set(Some(place));
                of.click(&own.controller, place, entry);
            }
        })
        .child(picture)
        .child(label(entry.name.clone()).flex_1())
        .children(stats);
    Some(shown.into_any_element())
}

/// What happened to a file: a letter, or how many lines came and went.
fn stats(ui: &Ui, file: &DiffFile) -> Div {
    let stats = row(4.).flex_none().text_size(px(10.));
    let stats = stats.when(file.is_binary, |stats| stats.child(chip(ui, "BIN", Hue::Yellow)));
    if let Some(letter) = file.letter() {
        let hue = match letter {
            'A' => Hue::Green,
            'D' => Hue::Red,
            _ => Hue::Yellow,
        };
        return stats.child(chip(ui, letter.to_string(), hue));
    }
    let count = |sign: char, count: usize, hue: Hue| (count > 0 && !file.is_binary).then(|| div().text_color(hue.color(ui)).child(format!("{sign}{count}")));
    stats.children(count('+', file.additions, Hue::Green)).children(count('-', file.deletions, Hue::Red))
}
