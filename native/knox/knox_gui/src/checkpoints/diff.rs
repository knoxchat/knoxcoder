// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Two versions of files side by side or in one column (`checkpoints/diff.ts`). Only the lines in view are drawn and coloured.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, Image, ImageSource, InteractiveElement, IntoElement, ObjectFit, ParentElement, Role, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledImage, div, img, px,
};
use knox_view::checkpoints::diff::{CheckpointDiff, DiffFile, DiffLine, DiffRow, FileLines};
use knox_view::checkpoints::diff_view::{DiffLook, DiffPlace, DiffView};

use super::Checkpoints;
use super::code_lines::{LineColors, PADDING, SideScroll, code_text, letters, line_height};
use super::kit::{Hue, Rows, file_icon, input_color, note, show};
use super::tree::{TreeList, TreeOf, diff_at};
use crate::icons::Icon;
use crate::images;
use crate::look::{Look, fade, tooltip};
use crate::rich_text::{Keys, RichText};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, Said, column, focus_ring, label, row};

const GUTTER: f32 = 44.;
const SIGN: f32 = 16.;
/// The texts of the lines come after everything else on the page, those of each place after the ones before.
const FIRST_KEY: usize = 1 << 32;

/// What was made of the lines of the file that shows.
#[derive(Default)]
struct Painted {
    of: Option<Arc<FileLines>>,
    wraps: bool,
    colors: LineColors,
    texts: HashMap<usize, Rc<RichText>>,
    /// Of the longest line, in letters.
    longest: usize,
}

struct DiffPage {
    tree: TreeList,
    rows: Rows,
    diff: Option<Arc<CheckpointDiff>>,
    painted: Painted,
    side: SideScroll,
    /// The pictures of the file that shows, by its path: the old and the new one.
    pictures: Option<(String, Vec<Option<Arc<Image>>>)>,
}

impl Default for DiffPage {
    fn default() -> Self {
        Self { tree: TreeList::default(), rows: Rows::of_height(20.), diff: None, painted: Painted::default(), side: SideScroll::default(), pictures: None }
    }
}

/// One for each place, because the restore of a checkpoint opens above its details.
#[derive(Default)]
pub(super) struct DiffPages {
    pages: [DiffPage; 3],
}

impl DiffPages {
    pub(super) fn forget_look(&mut self) {
        self.pages.iter_mut().for_each(|page| page.painted = Painted::default());
    }

    fn page(&mut self, place: DiffPlace) -> &mut DiffPage {
        &mut self.pages[place as usize]
    }
}

impl Checkpoints {
    /// The comparison at `place`, as high as its room, which is `width` wide.
    pub(super) fn draw_diff(&mut self, ui: &Ui, place: DiffPlace, width: f32, cx: &mut Context<KnoxView>) -> AnyElement {
        let Some(view) = diff_at(&ui.state.checkpoints, place) else { return div().into_any_element() };
        let Some(file) = view.file() else { return no_changes(ui) };
        let look = ui.state.checkpoints.diff_look;
        let page = self.diffs.page(place);
        let is_other = page.diff.as_ref().is_none_or(|diff| !Arc::ptr_eq(diff, &view.diff));
        if is_other {
            page.diff = Some(view.diff.clone());
            page.pictures = None;
        }
        let is_narrow = width < 560.;
        let tree = (!look.hides_tree).then(|| {
            let tree = page.tree.draw(ui, TreeOf::Diff(place), is_other);
            div()
                .flex()
                .flex_col()
                .flex_none()
                .p(px(4.))
                .border_color(ui.border())
                .map(|tree| if is_narrow { tree.w_full().h(gpui::relative(0.3)).border_b_1() } else { tree.w(px(224.)).h_full().border_r_1() })
                .child(tree)
        });
        let title = show(ui, &file.title());
        let stats = (!file.is_binary).then(|| counts(ui, file.additions, file.deletions));
        let head = row(8.)
            .id("file-head")
            .flex_none()
            .px(px(12.))
            .py(px(6.))
            .border_b_1()
            .border_color(ui.border())
            .text_size(px(12.))
            .child(file_icon(ui, &file.path, 14., cx))
            .child(div().said("diff-file", title.clone()).flex_1().min_w_0().font(ui.code_font.clone()).tooltip(tooltip(title.clone())).child(label(title)))
            .children(stats);
        let body = if file.is_binary { self.draw_binary(ui, place, file, width) } else { self.draw_lines(ui, place, view, cx) };
        let pane = column(0.).flex_1().min_h_0().overflow_hidden().child(head).child(body);
        column(0.)
            .id("diff")
            .role(Role::Group)
            .aria_label(ui.text("compareChanges"))
            .size_full()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(ui.border())
            .bg(ui.color("editor.background"))
            .child(toolbar(ui, view, look))
            .child(div().flex().when(is_narrow, |split| split.flex_col()).flex_1().min_h_0().w_full().children(tree).child(pane))
            .into_any_element()
    }

    fn draw_lines(&mut self, ui: &Ui, place: DiffPlace, view: &DiffView, cx: &mut Context<KnoxView>) -> AnyElement {
        let look = ui.state.checkpoints.diff_look;
        let Some((shown, lines)) = view.shown().and_then(|shown| Some((shown, shown.lines.as_ref()?))) else {
            return note(ui, "diff-waits", ui.text("checkpointGraph.loading")).role(Role::Status).p(px(24.)).text_center().into_any_element();
        };
        let page = self.diffs.page(place);
        let painted = &mut page.painted;
        let is_other = painted.of.as_ref().is_none_or(|of| !Arc::ptr_eq(of, lines));
        if is_other || painted.wraps != look.wraps {
            let path = view.file().map(|file| file.path.as_str());
            let colors = LineColors::alone(ui.shell.highlighter("", path, cx));
            let longest = (0..lines.lines.len()).map(|line| letters(lines.text(line))).max();
            *painted = Painted { of: Some(lines.clone()), wraps: look.wraps, colors, longest: longest.unwrap_or(0), ..Painted::default() };
            page.side.reset();
        }
        page.rows.set(&shown.rows, 0, is_other);
        let own = ui.clone();
        let draw = cx.processor(move |view: &mut KnoxView, index: usize, _, _| {
            view.checkpoints.draw_diff_row(&own, place, index).unwrap_or_else(|| div().into_any_element())
        });
        let list = page.rows.draw(ui, "diff-lines", draw).role(Role::Group).aria_label(ui.text("compareChanges"));
        if look.wraps {
            return list.into_any_element();
        }
        let list = page.side.on_wheel(list, cx.entity_id());
        let is_unified = look.is_unified;
        let room = move |width: f32| if is_unified { width - 2. * GUTTER - SIGN } else { width / 2. - GUTTER - PADDING };
        column(0.).flex_1().min_h_0().w_full().child(list).child(page.side.bar(ui, page.painted.longest, room)).into_any_element()
    }

    fn draw_diff_row(&mut self, ui: &Ui, place: DiffPlace, index: usize) -> Option<AnyElement> {
        let view = diff_at(&ui.state.checkpoints, place)?;
        let shown = view.shown()?;
        let (lines, row_of) = (shown.lines.as_ref()?, *shown.rows.get(index)?);
        let page = self.diffs.page(place);
        let muted = ui.muted();
        let mut keys = Keys::of_row(FIRST_KEY * (1 + place as usize) + index);
        let height = line_height(ui);
        let text = row_of.label().map(|text| show(ui, &text));
        let mut code = |line: usize| {
            let text = page.painted.text(ui, lines, line).draw(keys.next(), &ui.selection);
            if page.painted.wraps {
                return div().flex_1().min_w_0().pr(px(PADDING)).child(text);
            }
            page.side.draw_line(text)
        };
        let number = |number: Option<usize>| {
            let number = number.map(|number| number.to_string()).unwrap_or_default();
            div().flex_none().w(px(GUTTER)).px(px(PADDING)).text_right().text_color(fade(muted, 0.8)).child(number)
        };
        let element = match row_of {
            DiffRow::Gap { start, .. } => {
                let text = text.unwrap_or_default();
                let color = Hue::Blue.color(ui);
                let gap = row(8.)
                    .id(("gap", start))
                    .role(Role::Button)
                    .aria_label(text.clone())
                    .tab_index(0)
                    .w_full()
                    .px(px(12.))
                    .py(px(4.))
                    .border_1()
                    .border_color(fade(color, 0.))
                    .bg(fade(color, 0.06))
                    .hover(|style| style.bg(fade(color, 0.12)))
                    .text_color(muted)
                    .cursor_pointer()
                    .on_click(ui.act(move |controller| controller.open_diff_gap(place, start)))
                    .child(Icon::ChevronsUpDown.draw(12., muted))
                    .child(label(text));
                focus_ring(ui, gap).into_any_element()
            }
            DiffRow::Head { .. } => {
                let text = text.unwrap_or_default();
                div()
                    .said(("hunk", index), text.clone())
                    .w_full()
                    .px(px(12.))
                    .bg(fade(Hue::Blue.color(ui), 0.08))
                    .text_color(muted)
                    .font(ui.code_font.clone())
                    .line_height(px(height))
                    .child(label(text))
                    .into_any_element()
            }
            DiffRow::Line(line) => {
                let change = &lines.lines[line];
                let sign = if change.is_added() {
                    "+"
                } else if change.is_removed() {
                    "-"
                } else {
                    " "
                };
                let code = code(line);
                cell(ui, ("line", index), change, lines.text(line), sign)
                    .child(number(change.old_number()))
                    .child(number(change.new_number()))
                    .child(div().flex_none().w(px(SIGN)).text_center().text_color(muted).child(sign))
                    .child(code)
                    .into_any_element()
            }
            DiffRow::Pair { old, new } => {
                let mut side = |id: &'static str, line: Option<usize>, is_old: bool| {
                    let Some(line) = line else { return div().bg(fade(input_color(ui), 0.35)).into_any_element() };
                    let change = &lines.lines[line];
                    let of = if is_old { change.old_number() } else { change.new_number() };
                    let sign = if change.is_added() {
                        "+"
                    } else if change.is_removed() {
                        "-"
                    } else {
                        " "
                    };
                    let code = code(line);
                    cell(ui, (id, index), change, lines.text(line), sign).gap(px(PADDING)).child(number(of)).child(code).into_any_element()
                };
                let (old, new) = (side("old", old, true), side("new", new, false));
                let half = || div().flex().flex_col().flex_1().min_w_0();
                // Both halves are as high as the higher one.
                let old = half().border_r_1().border_color(ui.border()).child(grow(old));
                div().flex().w_full().child(old).child(half().child(grow(new))).into_any_element()
            }
        };
        let font = ui.code_font.clone();
        Some(div().w_full().text_size(px(ui.code_size)).line_height(px(height)).font(font).child(element).into_any_element())
    }

    fn draw_binary(&mut self, ui: &Ui, place: DiffPlace, file: &DiffFile, width: f32) -> AnyElement {
        let sides = file.binary_sides();
        let page = self.diffs.page(place);
        if page.pictures.as_ref().is_none_or(|(path, _)| *path != file.path) {
            // Decoded once, not for each frame.
            let decode = |(mime, data): &(&str, Arc<str>)| images::decode(&format!("data:{mime};base64,{data}"));
            page.pictures = Some((file.path.clone(), sides.iter().map(|side| side.image.as_ref().and_then(decode)).collect()));
        }
        let pictures = page.pictures.iter().flat_map(|(_, pictures)| pictures);
        let cards = sides.iter().zip(pictures).enumerate().map(|(index, (side, picture))| {
            let title = ui.text(side.title_key);
            let content = match picture {
                Some(picture) => picture_box(ui, "picture", picture, file.path.clone()),
                None => binary_notice(ui, side.size.clone().map(Into::into)),
            };
            column(12.)
                .id(("side", index))
                .role(Role::Group)
                .aria_label(title.clone())
                .flex_1()
                .min_w(px(180.))
                .p(px(16.))
                .rounded(px(10.))
                .border_1()
                .border_color(ui.border())
                .child(div().text_size(px(13.)).text_color(ui.muted()).child(title))
                .child(content)
        });
        let cards: Vec<_> = cards.collect();
        let content = div().flex().when(width < 460., |cards| cards.flex_col()).items_start().gap(px(16.)).p(px(16.)).children(cards);
        div().id("binary").flex_1().min_h_0().w_full().overflow_y_scroll().child(content).into_any_element()
    }
}

impl Painted {
    fn text(&mut self, look: &Look, lines: &FileLines, line: usize) -> Rc<RichText> {
        if let Some(text) = self.texts.get(&line) {
            return text.clone();
        }
        let content = lines.text(line);
        let content = content.strip_suffix('\r').unwrap_or(content);
        let change = &lines.lines[line];
        let (hue, amount) = if change.is_added() {
            (Hue::Green, 0.35)
        } else if change.is_removed() {
            (Hue::Red, 0.35)
        } else {
            (Hue::Yellow, 0.38)
        };
        let styles = self.colors.styles(line, content);
        let text = code_text(look, content, styles, (&change.words, fade(hue.color(look), amount)), self.wraps);
        self.texts.insert(line, text.clone());
        text
    }
}

/// Makes one half of a pair as high as the other.
fn grow(half: AnyElement) -> Div {
    div().flex().flex_col().flex_1().w_full().child(div().flex().flex_1().w_full().child(div().flex_1().min_w_0().flex().flex_col().child(half)))
}

/// A line of code in the colour of its change. A screen reader hears the sign and the text.
fn cell(ui: &Ui, id: (&'static str, usize), change: &DiffLine, text: &str, sign: &str) -> Stateful<Div> {
    let color = if change.is_added() {
        Some(Hue::Green.color(ui))
    } else if change.is_removed() {
        Some(Hue::Red.color(ui))
    } else {
        None
    };
    let line = div().said(id, format!("{sign}{text}")).relative().flex().flex_1().w_full().min_w_0();
    let Some(color) = color else { return line };
    line.bg(fade(color, 0.12)).child(div().absolute().left_0().top_0().bottom_0().w(px(3.)).bg(color))
}

pub(super) fn picture_box(ui: &Ui, id: &'static str, picture: &Arc<Image>, name: String) -> AnyElement {
    let shown = img(ImageSource::Image(picture.clone())).max_w_full().max_h(px(420.)).object_fit(ObjectFit::Contain);
    let frame = div().id(id).role(Role::Image).aria_label(name).max_w_full().rounded(px(4.)).border_1().border_color(ui.border()).overflow_hidden();
    row(0.).w_full().justify_center().child(frame.child(shown)).into_any_element()
}

/// In the place of a file that has no lines.
pub(super) fn binary_notice(ui: &Ui, size: Option<SharedString>) -> AnyElement {
    column(6.)
        .w_full()
        .items_center()
        .py(px(24.))
        .text_center()
        .child(Icon::FileWarning.draw(32., fade(ui.muted(), 0.6)))
        .child(note(ui, "binary-notice", ui.text("binaryFileNotice")).text_size(px(13.)))
        .children(size.map(|size| note(ui, "binary-size", size).text_size(px(12.))))
        .into_any_element()
}

fn no_changes(ui: &Ui) -> AnyElement {
    let text = ui.text("noChangesDetected");
    column(12.)
        .id("no-changes")
        .role(Role::Status)
        .aria_label(text.clone())
        .w_full()
        .items_center()
        .justify_center()
        .p(px(32.))
        .rounded(px(8.))
        .border_1()
        .border_color(ui.border())
        .child(Icon::CircleCheck.draw(48., fade(Hue::Green.color(ui), 0.6)))
        .child(div().text_size(px(14.)).child(text))
        .into_any_element()
}

fn counts(ui: &Ui, additions: usize, deletions: usize) -> Div {
    let count = |id: &'static str, sign: char, count: usize, hue: Hue| {
        let text = format!("{sign}{count}");
        div().said(id, text.clone()).flex_none().text_color(hue.color(ui)).child(text)
    };
    row(6.).flex_none().text_size(px(12.)).child(count("additions", '+', additions, Hue::Green)).child(count("deletions", '-', deletions, Hue::Red))
}

fn toolbar(ui: &Ui, view: &DiffView, look: DiffLook) -> Div {
    let names = [0, 1].map(|side| show(ui, &view.names[side]));
    let name = |id: &'static str, name: SharedString| div().said(id, name.clone()).min_w_0().tooltip(tooltip(name.clone())).child(label(name));
    let [old, new] = names;
    let route = row(6.)
        .flex_1()
        .min_w(px(160.))
        .text_size(px(12.))
        .text_color(ui.muted())
        .child(Icon::GitCompare.draw(14., ui.muted()))
        .child(name("old-name", old))
        .child(Icon::ChevronRight.draw(12., ui.muted()))
        .child(name("new-name", new));
    let set = |look: DiffLook| ui.act(move |controller| controller.set_diff_look(look));
    let choice = |id: &'static str, icon: Icon, text: &str, title: &str, is_on: bool, is_unified: bool| {
        let color = if is_on { ui.accent() } else { ui.foreground() };
        let button = Button::new(ui, id).color(color).icon(icon, 14.).label(ui.text(text)).title(ui.text(title)).selected(is_on);
        button.on_click(set(DiffLook { is_unified, ..look }))
    };
    let toggle = |id: &'static str, icon: Icon, title: &str, is_on: bool, next: DiffLook| {
        Button::new(ui, id).icon(icon, 14.).title(ui.text(title)).selected(is_on).on_click(set(next))
    };
    let wrap = if look.wraps { "disableTextWrapping" } else { "enableTextWrapping" };
    let (tree_icon, tree) = if look.hides_tree { (Icon::PanelLeftOpen, "showFileTree") } else { (Icon::PanelLeftClose, "hideFileTree") };
    let count = view.diff.files.len();
    let controls = row(6.)
        .flex_wrap()
        .child(note(ui, "files-changed", ui.text_with("filesChanged", &[("count", &count)])).flex_none().text_size(px(12.)))
        .child(counts(ui, view.diff.additions, view.diff.deletions))
        .child(choice("split", Icon::Columns2, "split", "splitView", !look.is_unified, false))
        .child(choice("unified", Icon::FileText, "unified", "unifiedView", look.is_unified, true))
        .child(toggle("wrap", Icon::WrapText, wrap, look.wraps, DiffLook { wraps: !look.wraps, ..look }))
        .child(toggle("tree", tree_icon, tree, !look.hides_tree, DiffLook { hides_tree: !look.hides_tree, ..look }));
    row(8.)
        .flex_none()
        .flex_wrap()
        .w_full()
        .px(px(12.))
        .py(px(6.))
        .border_b_1()
        .border_color(ui.border())
        .bg(fade(input_color(ui), 0.3))
        .child(route)
        .child(controls)
}
