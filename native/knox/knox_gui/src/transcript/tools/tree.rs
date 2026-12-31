// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The folders and files that a tool looked at.

use gpui::prelude::FluentBuilder;
use gpui::{AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, div, px, rgb};
use knox_view::state::{ToolCall, ToolOutputItem};
use knox_view::tools::ansi::{Color, Painted};
use knox_view::tools::tree::{PREVIEW_LINES, Stats, filter_badges, folder_output, paint, paint_summary, repo_map, stats};

use super::super::Drawing;
use super::lines::Lines;
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::rich_text::RichText;
use crate::widgets::{Said, chevron, column, focus_ring, label, row, shrinks_first};

struct Tree {
    lines: Lines,
    /// `None`: it is not here yet.
    stats: Option<Stats>,
    summary: Option<Lines>,
    notice: String,
}

/// The outputs of a call, also of one that has only a text.
fn outputs(call: &ToolCall) -> Vec<ToolOutputItem> {
    if !call.output_items.is_empty() {
        return call.output_items.clone();
    }
    let text = call.output.iter().filter(|text| !text.is_empty());
    text.map(|text| ToolOutputItem { name: Some("directory repo".into()), description: None, content: text.clone() }).collect()
}

fn waiting(text: &str) -> Lines {
    let mut painted = Painted::default();
    painted.push(text, Color::GRAY);
    Lines::new(painted)
}

/// What stands at the top of the card.
struct Title {
    text: SharedString,
    path: Option<SharedString>,
    is_folder: bool,
}

impl Drawing<'_, '_> {
    pub(super) fn folder(&mut self, call: &ToolCall, slot: usize) -> AnyElement {
        let ui = self.ui;
        let tree = self.made.get(slot, "tree", || {
            let items = outputs(call);
            let found = folder_output(&items);
            let is_here = !found.tree.is_empty();
            Tree {
                lines: if is_here { Lines::new(paint(found.tree)) } else { waiting(&ui.text("retrievingDirStructure")) },
                stats: is_here.then(|| stats(found.tree, found.summary)),
                summary: (!found.summary.is_empty()).then(|| Lines::new(paint_summary(found.summary))),
                notice: found.notice.to_owned(),
            }
        });
        let argument = |name: &str| call.parsed_args.get(name).and_then(|value| value.as_str()).map(str::trim).filter(|path| !path.is_empty());
        let path = argument("directory_path").or_else(|| argument("path")).unwrap_or(".");
        let name = path.split('/').rfind(|part| !part.is_empty()).unwrap_or(path);
        let badges = filter_badges(&call.parsed_args)
            .into_iter()
            .map(SharedString::from)
            .map(|badge| label(badge.clone()).said(badge.clone(), badge).text_size(px(10.)).text_color(ui.muted()));
        let title = self.kind_title(Icon::FolderTree, ui.accent(), "viewSubdirectory").children(badges);
        let head = Title { text: name.to_owned().into(), path: (path != name && path != ".").then(|| path.to_owned().into()), is_folder: true };
        let card = self.tree(call, &tree, &head, 350.);
        column(0.).child(title).child(card).into_any_element()
    }

    pub(super) fn repo_map(&mut self, call: &ToolCall, slot: usize) -> AnyElement {
        let ui = self.ui;
        let tree = self.made.get(slot, "tree", || {
            let items = outputs(call);
            let found = repo_map(&items);
            let lines = if found.is_empty() { waiting(&ui.text("retrievingRepoStructure")) } else { Lines::new(paint(found)) };
            let stats = (!found.is_empty()).then(|| stats(lines.text(), ""));
            Tree { lines, stats, summary: None, notice: String::new() }
        });
        let title = self.kind_title(Icon::FolderTree, ui.foreground(), "viewRepoStructure");
        let head = Title { text: ui.text("repositoryStructure"), path: None, is_folder: false };
        let card = self.tree(call, &tree, &head, 300.);
        column(0.).child(title).child(card).into_any_element()
    }

    fn tree(&mut self, call: &ToolCall, tree: &Tree, title: &Title, height: f32) -> AnyElement {
        let ui = self.ui;
        let (name, tab) = (format!("card:{}", call.id), format!("summary:{}", call.id));
        let is_open = self.chat.is_open(&name).unwrap_or(false);
        let shows_summary = is_open && self.chat.is_open(&tab).unwrap_or(false);
        let line = self.box_color();
        let set = |name: &str, is_open: bool| {
            let name = name.to_owned();
            ui.change(move |view, _, _| view.transcript.set_open(name.clone(), is_open))
        };
        let numbers = match &tree.stats {
            Some(stats) if stats.files + stats.folders > 0 => {
                let count = ui.text_with("foldersFolders", &[("folders", &stats.folders), ("files", &stats.files)]);
                let size = stats.size.as_ref().map(|size| format!(" • {size}")).unwrap_or_default();
                format!("• {count}{size}").into()
            }
            _ if !title.is_folder => ui.text("browsingEntireRepo"),
            _ => SharedString::default(),
        };
        let color = if title.is_folder { ui.accent() } else { ui.foreground() };
        // Beside the numbers, a narrow chat has room only for its first letters.
        let path = title.path.clone().filter(|_| self.chat.width() > super::NARROW);
        let heading = label(title.text.clone()).said("title", title.text.clone()).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(color);
        let meta = row(8.)
            .flex_1()
            .text_size(px(10.))
            .text_color(ui.muted())
            .when(title.is_folder, |meta| meta.child(Icon::Folder.draw(14., ui.accent())))
            .child(heading.when_some(title.path.clone(), |heading, path| heading.tooltip(tooltip(path))))
            .children(path.map(|path| shrinks_first(path.clone()).said("path", path).font(ui.code_font.clone())))
            .child(label(numbers.clone()).said("numbers", numbers));
        let tabs = tree.summary.as_ref().filter(|_| is_open).map(|_| {
            let hover = fade(ui.foreground(), 0.08);
            let button = |key: &'static str, is_on: bool| {
                focus_ring(&ui.look, div().id(key))
                    .role(Role::Tab)
                    .aria_label(ui.text(key))
                    .aria_selected(is_on)
                    .tab_index(0)
                    .px(px(8.))
                    .py(px(1.))
                    .border_1()
                    .border_color(fade(hover, 0.))
                    .cursor_pointer()
                    .when(is_on, |tab| tab.bg(line))
                    .hover(move |style| style.bg(hover))
                    .on_click(set(&tab, key == "summaryTab"))
                    .child(ui.text(key))
            };
            let tabs = row(0.).id("tabs").role(Role::TabList).flex_none().rounded(px(4.)).border_1().border_color(line).overflow_hidden().text_size(px(10.));
            tabs.child(button("structureTab", !shows_summary)).child(button("summaryTab", shows_summary))
        });
        let head = row(6.)
            .px(px(6.))
            .py(px(4.))
            .border_b_1()
            .border_color(line)
            .child(chevron(ui, "fold", is_open).on_click(set(&name, !is_open)))
            .child(meta)
            .children(tabs);
        let body = match &tree.summary {
            _ if !is_open => {
                let count = tree.lines.count().min(PREVIEW_LINES);
                let mut text = RichText::new(11., 15.).without_wrapping();
                tree.lines.push(ui, 0..count, ui.first(&["editor.foreground"], 0xcccccc), &mut text);
                let text = std::rc::Rc::new(text).draw(self.keys.next(), &ui.selection);
                let height = (count as f32 * 15. + 16.).min(160.);
                div().id("preview").w_full().h(px(height)).px(px(12.)).py(px(8.)).overflow_hidden().child(text).into_any_element()
            }
            Some(summary) if shows_summary => self.lines(format!("summary:{}", call.id), summary, height, 12.),
            _ => self.lines(format!("tree:{}", call.id), &tree.lines, height, 12.),
        };
        let notice = (is_open && !tree.notice.is_empty()).then(|| {
            let color = rgb(if ui.kind.is_light() { 0x8a5d00 } else { 0xe5c07b });
            let notice = div().px(px(10.)).py(px(6.)).border_t_1().border_color(line).bg(fade(color, 0.1)).text_size(px(11.)).text_color(color);
            notice.child(SharedString::from(tree.notice.clone())).said("notice", tree.notice.clone())
        });
        div()
            .w_full()
            .rounded(px(6.))
            .overflow_hidden()
            .border_1()
            .border_color(line)
            .bg(ui.color("editor.background"))
            .child(head)
            .child(body)
            .children(notice)
            .into_any_element()
    }
}
