// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the graph says about the open checkpoint: below its row, or at the bottom of the page.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, Div, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div, px};
use knox_view::checkpoints::Node;
use knox_view::checkpoints::graph_menu::MenuTarget;
use knox_view::checkpoints::graph_view::Compared;

use super::Checkpoints;
use super::graph::opens_menu;
use super::kit::{heading, kind_chip, note, show};
use crate::look::tooltip;
use crate::ui::Ui;
use crate::widgets::{Button, Said, column, focus_ring, label, row};

/// Of each folder that a file is in.
const INDENT: f32 = 12.;

impl Checkpoints {
    pub(super) fn draw_graph_details(&mut self, ui: &Ui) -> AnyElement {
        let graph = &ui.state.checkpoints.graph;
        let Some(node) = graph.open_node() else { return div().into_any_element() };
        let is_other = self.graph.shown_details.as_ref() != Some(&node.id);
        if is_other {
            self.graph.shown_details = Some(node.id.clone());
        }
        // The first row is what stands above the files.
        if graph.ui.shows_file_tree {
            self.graph.files.set(&graph.files.rows, 1, is_other);
        } else {
            self.graph.files.set(&graph.files.paths, 1, is_other);
        }
        let own = ui.clone();
        let list = self.graph.files.draw(ui, "graph-details", move |index, _, _| {
            let graph = &own.state.checkpoints.graph;
            let Some(node) = graph.open_node() else { return div().into_any_element() };
            match index.checked_sub(1) {
                None => head(&own, node).into_any_element(),
                Some(index) if graph.ui.shows_file_tree => tree_row(&own, node, index).unwrap_or_else(|| div().into_any_element()),
                Some(index) => graph.files.paths.get(index).map_or_else(|| div().into_any_element(), |path| list_row(&own, node, index, path)),
            }
        });
        list.role(Role::Region).aria_label(show(ui, &node.title())).text_size(px(12.)).into_any_element()
    }
}

fn head(ui: &Ui, node: &Node) -> Div {
    let graph = &ui.state.checkpoints.graph;
    let whole = |text: SharedString| div().min_w_0().max_w_full().child(text);
    let mono = |text: SharedString| whole(text).font(ui.code_font.clone());
    let line = |key: &'static str, value: String, shown: AnyElement| {
        let name = ui.text(key);
        div()
            .said(key, format!("{name}: {value}"))
            .flex()
            .gap(px(8.))
            .child(div().flex_none().w(px(76.)).text_color(ui.muted()).child(label(name)))
            .child(row(6.).flex_1().child(shown))
    };
    let title = show(ui, &node.title());
    let id: SharedString = if node.is_working_tree() { ui.text("checkpointGraph.hoverNone") } else { node.id.clone().into() };
    let kind: AnyElement = if node.is_working_tree() { label(title.clone()).into_any_element() } else { kind_chip(ui, node.kind).into_any_element() };
    let tags = if node.tags.is_empty() { ui.text("checkpointGraph.details.noTags") } else { node.tags.join(", ").into() };
    let session: SharedString = node.session_id.clone().filter(|id| !id.is_empty()).map_or_else(|| ui.text("checkpointGraph.details.noSession"), Into::into);
    let counts = [
        ("checkpointGraph.details.added", node.file_changes.added),
        ("checkpointGraph.details.modified", node.file_changes.modified),
        ("checkpointGraph.details.deleted", node.file_changes.deleted),
    ];
    let counts = counts.map(|(key, count)| ui.text_with(key, &[("count", &count)])).join(", ");
    let date = show(ui, &node.date());
    let shows_tree = graph.ui.shows_file_tree;
    let view = |id: &'static str, key: &'static str, is_tree: bool| {
        let color = if shows_tree == is_tree { ui.accent() } else { ui.foreground() };
        Button::new(ui, id)
            .color(color)
            .text_size(11.)
            .label(ui.text(key))
            .selected(shows_tree == is_tree)
            .on_click(ui.act(move |controller| controller.change_graph_ui(|ui| ui.shows_file_tree = is_tree)))
    };
    let message = match &graph.compared {
        Compared::Failed => Some("failedToCompareCheckpoints"),
        Compared::Loading => Some("checkpointGraph.loading"),
        Compared::None | Compared::Paths(_) => graph.files.paths.is_empty().then_some("checkpointGraph.details.noFiles"),
    };
    column(2.)
        .w_full()
        .px(px(12.))
        .pt(px(8.))
        .pb(px(4.))
        .child(line("checkpointGraph.details.description", title.to_string(), whole(title).into_any_element()))
        .child(line("checkpointGraph.details.id", id.to_string(), mono(id).into_any_element()))
        .child(line("checkpointGraph.details.kind", if node.is_working_tree() { String::new() } else { ui.text(node.kind.label_key()).to_string() }, kind))
        .child(line("checkpointGraph.details.tags", tags.to_string(), whole(tags).into_any_element()))
        .child(line("checkpointGraph.details.session", session.to_string(), mono(session).into_any_element()))
        .child(line("checkpointGraph.details.created", date.to_string(), whole(date).into_any_element()))
        .child(line("checkpointGraph.details.changes", counts.clone(), whole(counts.into()).into_any_element()))
        .child(
            row(8.)
                .mt(px(6.))
                .child(heading("files", ui.text("checkpointGraph.details.files"), 11.).font_weight(FontWeight::MEDIUM).text_color(ui.muted()))
                .child(view("file-list", "checkpointGraph.details.list", false))
                .child(view("file-tree", "checkpointGraph.details.tree", true)),
        )
        .children(message.map(|key| note(ui, "files-note", ui.text(key)).role(Role::Status)))
}

fn list_row(ui: &Ui, node: &Node, index: usize, path: &str) -> AnyElement {
    let shown = match node.renamed_from.get(path) {
        Some(from) => ui.text_with("renamedFrom", &[("path", &path), ("from", from)]),
        None => path.to_owned().into(),
    };
    file_row(ui, node, index, path, shown, None)
}

fn tree_row(ui: &Ui, node: &Node, index: usize) -> Option<AnyElement> {
    let files = &ui.state.checkpoints.graph.files;
    let place = *files.rows.get(index)?;
    let entry = files.tree.entries().get(place)?;
    if !entry.is_folder() {
        return Some(file_row(ui, node, index, &entry.path, entry.name.clone().into(), Some(entry.depth)));
    }
    // The next entry shows when the folder is open, because no folder is empty.
    let is_open = files.rows.get(index + 1) == Some(&(place + 1));
    let path = entry.path.clone();
    let folder = div()
        .id(("file", index))
        .role(Role::TreeItem)
        .aria_label(entry.name.clone())
        .aria_expanded(is_open)
        .tab_index(0)
        .border_1()
        .border_color(gpui::transparent_black())
        .w_full()
        .pl(px(11. + entry.depth as f32 * INDENT))
        .py(px(1.))
        .cursor_pointer()
        .text_color(ui.muted())
        .on_click(ui.act(move |controller| controller.toggle_graph_folder(&path)))
        .child(label(format!("{} {}", if is_open { '▾' } else { '▸' }, entry.name)));
    Some(focus_ring(ui, folder).into_any_element())
}

/// A file, which a click compares. `depth`: it stands in the tree.
fn file_row(ui: &Ui, node: &Node, index: usize, path: &str, shown: SharedString, depth: Option<usize>) -> AnyElement {
    let (id, opened) = (node.id.clone(), Arc::<str>::from(path));
    let from = depth.and_then(|_| node.renamed_from.get(path));
    let hint = match from {
        Some(from) => ui.text_with("renamedFrom", &[("path", &path), ("from", from)]),
        None => path.to_owned().into(),
    };
    let file = row(6.)
        .id(("file", index))
        .role(Role::Button)
        .aria_label(shown.clone())
        .tab_index(0)
        .border_1()
        .border_color(gpui::transparent_black())
        .w_full()
        .pl(px(11. + depth.unwrap_or(0) as f32 * INDENT))
        .pr(px(11.))
        .py(px(1.))
        .cursor_pointer()
        .hover(|style| style.underline())
        .tooltip(tooltip(hint))
        .on_click(ui.act(move |controller| controller.open_graph_file(&id, &opened)))
        .child(label(shown).font(ui.code_font.clone()))
        .when_some(from, |row, from| row.child(label(format!("← {from}")).text_color(ui.muted())));
    let file = focus_ring(ui, file);
    opens_menu(ui, file, MenuTarget::File { id: node.id.clone(), path: path.into() }).into_any_element()
}
