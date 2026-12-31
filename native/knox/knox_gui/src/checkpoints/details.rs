// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Everything about one checkpoint: what it is, the files that it holds, and how they differ from others (`checkpointDetails.ts`).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, Div, FontWeight, Image, InteractiveElement, IntoElement, MouseButton, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Role, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, px, relative,
};
use knox_view::checkpoints::details::{Context as Conversation, Description, Details, DetailsDialog, DetailsTab, Snapshot};
use knox_view::checkpoints::diff_view::DiffPlace;
use knox_view::text::Text;

use super::Checkpoints;
use super::code_lines::{LineColors, SideScroll, code_text, letters, line_height};
use super::diff::{binary_notice, picture_box};
use super::kit::{Hue, Rows, TabItem, TabStyle, Tabs, empty, file_icon, heading, input_color, note, select_box, separator, show, tabs, waiting};
use super::tree::{TreeList, TreeOf};
use crate::icons::Icon;
use crate::images;
use crate::look::{fade, tooltip};
use crate::rich_text::{Keys, RichText, selectable};
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, column, dialog, label, row, select, spinner};

/// Between the edge of the page and the content of the dialog, on both sides together.
const FRAME: f32 = 34.;
/// The texts of the lines of a file come after everything else on the page.
const FIRST_KEY: usize = 4 << 32;
/// Beside a file there is no room for the tree below this.
const NARROW: f32 = 640.;

/// The file that shows.
struct Viewer {
    of: Arc<Details>,
    path: String,
    wraps: bool,
    lines: Rc<Vec<String>>,
    colors: LineColors,
    texts: HashMap<usize, Rc<RichText>>,
    longest: usize,
    picture: Option<Arc<Image>>,
    rows: Rows,
    side: SideScroll,
}

#[derive(Default)]
pub(super) struct DetailsPage {
    tree: TreeList,
    details: Option<Arc<Details>>,
    viewer: Option<Viewer>,
    /// The edge of the tree is dragged.
    is_resizing: Rc<Cell<bool>>,
}

impl DetailsPage {
    pub(super) fn forget_look(&mut self) {
        self.viewer = None;
    }
}

impl Checkpoints {
    pub(super) fn draw_details(&mut self, ui: &Ui, window: &mut Window, cx: &mut Context<KnoxView>) -> Option<AnyElement> {
        let state = &ui.state.checkpoints;
        let Some((view, details)) = state.details.as_ref().and_then(|view| Some((view, view.details.clone()?))) else {
            // The texts of the files are not kept for a dialog that has closed.
            (self.details.details, self.details.viewer) = (None, None);
            return None;
        };
        let is_other = self.details.details.as_ref().is_none_or(|shown| !Arc::ptr_eq(shown, &details));
        if is_other {
            self.details.details = Some(details.clone());
        }
        let is_wide = self.width >= 460.;
        let count = details.files.len();
        let tab = |tab: DetailsTab, icon: Icon, long: &str, short: &str, count: Option<usize>| {
            let name = ui.text(if is_wide { long } else { short });
            let name = count.map_or_else(|| name.clone(), |count| format!("{name} ({count})").into());
            TabItem { is_disabled: !view.is_enabled(tab), ..TabItem::new(tab, Some(icon), name) }
        };
        let bar = Tabs {
            id: "details-tabs",
            name: ui.text("checkpointDetails"),
            items: vec![
                tab(DetailsTab::Basic, Icon::Hash, "basicInformation", "basic", None),
                tab(DetailsTab::Files, Icon::File, "fileSnapshots", "files", Some(count)),
                tab(DetailsTab::Diff, Icon::GitCompare, "compareChanges", "diff", None),
            ],
            current: view.tab,
            style: TabStyle { shows_labels: true, is_even: true, size: 12. },
        };
        let bar = tabs(ui, bar, |controller, tab| controller.set_details_tab(tab), window, cx);
        let page = match view.tab {
            DetailsTab::Basic => basic(ui, &details, is_wide),
            DetailsTab::Files => self.draw_snapshots(ui, view, &details, is_other, cx),
            DetailsTab::Diff => self.draw_details_diff(ui, view, cx),
        };
        let controller = ui.controller.clone();
        let is_restoring = state.prepares_restore(&view.id);
        let restore = |rewinds_memory: bool| {
            let id = view.id.clone();
            ui.act(move |controller| {
                let id = id.clone();
                controller.run(move |this| async move { this.open_restore_preview(&id, rewinds_memory).await });
            })
        };
        let first = Button::new(ui, "restore").kind(ButtonKind::Outlined).disabled(is_restoring).on_click(restore(false));
        let first = if is_restoring {
            first.picture(spinner(ui, "restoring", 14.)).label(ui.text("restoring"))
        } else {
            first.icon(Icon::RotateCcw, 14.).label(ui.text(if is_wide { "restoreThisCheckpoint" } else { "restore" })).name(ui.text("restoreThisCheckpoint"))
        };
        let memory = ui.text("restoreWithMemory");
        let second = Button::new(ui, "restore-memory")
            .kind(ButtonKind::Outlined)
            .icon(Icon::Brain, 14.)
            .name(memory.clone())
            .title(format!("{memory}\n{}", ui.text("restoreWithMemoryTooltip")))
            .disabled(is_restoring)
            .on_click(restore(true));
        let second = if self.width >= 330. { second.label(memory) } else { second };
        let card = dialog(ui, "checkpoint-details", move |_, _| controller.close_checkpoint_details())
            .width(10_000.)
            .tall(1.)
            .icon(Icon::Info)
            .title(ui.text("checkpointDetails"))
            .child(bar)
            .child(div().flex().flex_col().flex_1().min_h_0().w_full().child(page))
            .button(first)
            .button(second)
            .button(Button::new(ui, "done").label(ui.text("close")).on_click(ui.act(|controller| controller.close_checkpoint_details())));
        Some(card.into_any_element())
    }

    fn draw_details_diff(&mut self, ui: &Ui, view: &DetailsDialog, cx: &mut Context<KnoxView>) -> AnyElement {
        let against = ui.text("compareAgainst");
        let choices = ui.state.checkpoints.compare_choices().into_iter().map(|(target, name)| (target, show(ui, &name))).collect();
        let controller = ui.controller.clone();
        let target = select(ui, "compare-target", against.clone(), choices, &view.target, move |target, _, _| {
            controller.run(move |this| async move { this.compare_details(target).await });
        });
        let bar = row(8.)
            .flex_none()
            .flex_wrap()
            .text_size(px(12.))
            .text_color(ui.muted())
            .child(div().flex_none().child(against))
            .child(div().min_w_0().max_w(px(256.)).when(view.is_diff_loading, |target| target.opacity(0.5)).child(select_box(ui, target)));
        let content = if view.is_diff_loading {
            waiting(ui, "diff-loading", ui.text("loadingPreviousCheckpoint"))
        } else if view.diff.is_some() {
            self.draw_diff(ui, DiffPlace::Details, self.width - FRAME, cx)
        } else {
            let hint = Some(ui.text("firstCheckpointInHistory"));
            empty(ui, "no-previous", Icon::GitCompare, 48., ui.text("noPreviousCheckpoint"), hint).size_full().into_any_element()
        };
        column(8.).size_full().child(bar).child(div().flex_1().min_h_0().w_full().child(content)).into_any_element()
    }

    fn draw_snapshots(&mut self, ui: &Ui, view: &DetailsDialog, details: &Arc<Details>, is_other: bool, cx: &mut Context<KnoxView>) -> AnyElement {
        if details.files.is_empty() {
            return empty(ui, "no-files", Icon::File, 48., ui.text("noFileSnapshots"), None).size_full().into_any_element();
        }
        let (width, tree) = (self.width - FRAME, ui.state.checkpoints.file_tree);
        let is_narrow = width < NARROW;
        let toggle = |id: &'static str, icon: Icon, title: &str| {
            Button::new(ui, id).color(ui.muted()).icon(icon, 16.).title(ui.text(title)).expanded(tree.is_open).on_click(ui.act(|controller| {
                controller.toggle_checkpoint_file_tree();
            }))
        };
        let frame = div()
            .relative()
            .flex()
            .when(is_narrow, |frame| frame.flex_col())
            .size_full()
            .overflow_hidden()
            .rounded(px(8.))
            .border_1()
            .border_color(ui.border());
        if !tree.is_open {
            let rail = div()
                .flex()
                .flex_none()
                .justify_center()
                .p(px(6.))
                .bg(fade(input_color(ui), 0.3))
                .border_color(ui.border())
                .map(|rail| if is_narrow { rail.w_full().border_b_1() } else { rail.w(px(48.)).h_full().border_r_1() })
                .child(toggle("open-tree", Icon::PanelLeftOpen, "expandFileTree"));
            let viewer = match view.file() {
                Some(file) => self.draw_snapshot(ui, view, details, file, cx),
                None => nothing_open(ui, "clickPanelToExpandTree", None),
            };
            return frame.child(rail).child(viewer).into_any_element();
        }
        let count = details.files.len();
        let head = row(8.)
            .flex_none()
            .justify_between()
            .px(px(8.))
            .py(px(4.))
            .border_b_1()
            .border_color(ui.border())
            .bg(fade(input_color(ui), 0.3))
            .child(note(ui, "tree-title", format!("{} ({count} {})", ui.text("fileTree"), ui.text("files"))).text_size(px(12.)).truncate())
            .child(toggle("close-tree", Icon::PanelLeftClose, "collapseFileTree"));
        let total = note(ui, "tree-count", ui.text_with("fileCount", &[("count", &count)])).px(px(8.)).py(px(4.)).text_size(px(11.));
        let files = self.details.tree.draw(ui, TreeOf::Snapshots, is_other);
        let tree_width = tree.width as f32;
        let pane = column(0.)
            .flex_none()
            .overflow_hidden()
            .map(|pane| if is_narrow { pane.w_full().h(relative(0.4)) } else { pane.w(px(tree_width)).max_w(relative(0.6)).h_full() })
            .child(head)
            .child(total)
            .child(files);
        let viewer = match view.file() {
            Some(file) => self.draw_snapshot(ui, view, details, file, cx),
            None => nothing_open(ui, "selectFileFromTree", (!is_narrow).then(|| ui.text("resizeFileTree"))),
        };
        frame.child(pane).children(self.draw_splitter(ui, is_narrow)).child(viewer).into_any_element()
    }

    /// The edge between the tree and the file. The mouse is followed wherever it goes while it is held.
    fn draw_splitter(&self, ui: &Ui, is_narrow: bool) -> Vec<AnyElement> {
        let is_resizing = self.details.is_resizing.clone();
        let line = div().relative().flex_none().bg(ui.border());
        if is_narrow {
            return vec![line.w_full().h(px(1.)).into_any_element()];
        }
        let (color, is_held) = (ui.primary(), is_resizing.get());
        let (held, controller) = (is_resizing.clone(), ui.controller.clone());
        let follow = move |bounds: Bounds<Pixels>, (), window: &mut Window, _: &mut App| {
            window.on_mouse_event({
                let (held, controller) = (held.clone(), controller.clone());
                move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase.capture() && held.get() {
                        cx.stop_propagation();
                        controller.resize_checkpoint_file_tree((event.position.x - bounds.left()).into(), bounds.size.width.into());
                    }
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase.capture() && held.replace(false) {
                    controller.save_checkpoint_file_tree();
                }
            });
        };
        let grip = div()
            .id("splitter")
            .role(Role::Splitter)
            .aria_label(ui.text("resizeFileTree"))
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-3.))
            .w(px(9.))
            .cursor(CursorStyle::ResizeColumn)
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                cx.stop_propagation();
                is_resizing.set(true);
            });
        let line = line.w(px(4.)).h_full().when(is_held, |line| line.bg(color)).hover(move |line| line.bg(fade(color, 0.5))).child(grip);
        // The canvas has the size of the frame around the tree and the file.
        vec![line.into_any_element(), canvas(|_, _, _| (), follow).absolute().inset_0().into_any_element()]
    }

    fn draw_snapshot(&mut self, ui: &Ui, view: &DetailsDialog, details: &Arc<Details>, file: &Snapshot, cx: &mut Context<KnoxView>) -> AnyElement {
        let is_same = |viewer: &Viewer| Arc::ptr_eq(&viewer.of, details) && viewer.path == file.path && viewer.wraps == view.wraps;
        if !self.details.viewer.as_ref().is_some_and(is_same) {
            self.details.viewer = Some(Viewer::new(ui, details, file, view.wraps, cx));
        }
        let is_restoring = view.restoring.as_deref() == Some(file.path.as_str());
        let restore = Button::new(ui, "restore-file").title(ui.text("restoreThisFile")).disabled(is_restoring);
        let restore = if is_restoring { restore.picture(spinner(ui, "restoring-file", 14.)) } else { restore.icon(Icon::RotateCcw, 14.) };
        let restore = restore.on_click(ui.act(|controller| _ = controller.run(|this| async move { this.restore_details_file().await })));
        let tools = row(2.).flex_none().child(restore).when(!file.is_binary(), |tools| {
            let (wrap_icon, wrap) = if view.wraps { (Icon::Type, "disableTextWrapping") } else { (Icon::WrapText, "enableTextWrapping") };
            let color = if view.wraps { Hue::Blue.color(ui) } else { ui.foreground() };
            let wrap = Button::new(ui, "wrap").color(color).icon(wrap_icon, 14.).title(ui.text(wrap)).selected(view.wraps);
            let (copy_icon, copy, hue) =
                if view.is_copied { (Icon::Check, "copiedToClipboard", Hue::Green) } else { (Icon::Copy, "copyToClipboard", Hue::Text) };
            let copy = Button::new(ui, "copy").color(hue.color(ui)).icon(copy_icon, 14.).title(ui.text(copy));
            tools
                .child(wrap.on_click(ui.act(|controller| controller.toggle_details_wrap())))
                .child(copy.on_click(ui.act(|controller| controller.copy_details_file())))
        });
        let path = SharedString::from(file.path.clone());
        let head = row(8.)
            .flex_none()
            .px(px(12.))
            .py(px(4.))
            .border_b_1()
            .border_color(ui.border())
            .bg(fade(input_color(ui), 0.4))
            .child(file_icon(ui, &file.path, 16., cx))
            .child(
                div()
                    .said("snapshot-path", path.clone())
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .font(ui.code_font.clone())
                    .tooltip(tooltip(path.clone()))
                    .child(label(path)),
            )
            .child(tools);
        let size = format!("{}: {}", ui.text("size"), file.size_label());
        let modified = file.modified.map(|time| show(ui, &Text::Time(time))).unwrap_or_default();
        let modified = format!("{}: {modified}", ui.text("modifiedLabel"));
        let foot = row(8.)
            .flex_none()
            .flex_wrap()
            .justify_between()
            .px(px(12.))
            .py(px(4.))
            .border_t_1()
            .border_color(ui.border())
            .bg(fade(input_color(ui), 0.3))
            .child(note(ui, "kind", show(ui, &file.kind_label())))
            .child(row(8.).flex_wrap().child(note(ui, "size", size)).child(note(ui, "modified", modified)))
            .text_size(px(10.));
        let body = self.draw_content(ui, file, cx);
        column(0.).flex_1().min_w_0().min_h_0().overflow_hidden().child(head).child(body).child(foot).into_any_element()
    }

    fn draw_content(&mut self, ui: &Ui, file: &Snapshot, cx: &mut Context<KnoxView>) -> AnyElement {
        let Some(viewer) = &mut self.details.viewer else { return div().into_any_element() };
        if file.is_binary() {
            let text = show(ui, &file.binary_label());
            let content = match &viewer.picture {
                Some(picture) => {
                    column(8.).w_full().items_center().child(picture_box(ui, "picture", picture, file.path.clone())).child(note(ui, "picture-size", text))
                }
                None => div().w_full().child(binary_notice(ui, Some(text))),
            };
            return div().id("binary").flex_1().min_h_0().w_full().overflow_y_scroll().p(px(24.)).text_size(px(12.)).child(content).into_any_element();
        }
        let own = ui.clone();
        let draw = cx.processor(move |view: &mut KnoxView, index: usize, _, _| {
            let Some(viewer) = &mut view.checkpoints.details.viewer else { return div().into_any_element() };
            viewer.draw_line(&own, index).into_any_element()
        });
        let list = viewer.rows.draw(ui, "code", draw).role(Role::Group).aria_label(file.path.clone()).py(px(4.));
        if viewer.wraps {
            return list.into_any_element();
        }
        let list = viewer.side.on_wheel(list, cx.entity_id());
        column(0.).flex_1().min_h_0().w_full().child(list).child(viewer.side.bar(ui, viewer.longest, |width| width - 2. * EDGE)).into_any_element()
    }
}

/// Beside a line of a file.
const EDGE: f32 = 12.;

impl Viewer {
    fn new(ui: &Ui, details: &Arc<Details>, file: &Snapshot, wraps: bool, cx: &App) -> Self {
        let picture = file.image_mime().and_then(|mime| images::decode(&format!("data:{mime};base64,{}", file.text)));
        let lines: Vec<String> = match file.is_binary() {
            true => Vec::new(),
            false => file.text.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line).to_owned()).collect(),
        };
        let lines = Rc::new(lines);
        let mut rows = Rows::of_height(line_height(ui));
        rows.set_count(lines.len(), true);
        Self {
            of: details.clone(),
            path: file.path.clone(),
            wraps,
            colors: LineColors::of_file(ui.shell.highlighter("", Some(&file.path), cx), &lines),
            texts: HashMap::new(),
            longest: lines.iter().map(|line| letters(line)).max().unwrap_or(0),
            lines,
            picture,
            rows,
            side: SideScroll::default(),
        }
    }

    fn draw_line(&mut self, ui: &Ui, index: usize) -> Div {
        let Some(line) = self.lines.get(index) else { return div() };
        let text = self.texts.entry(index).or_insert_with(|| code_text(ui, line, self.colors.styles(index, line), (&[], ui.muted()), self.wraps));
        let text = text.draw(Keys::of_row(FIRST_KEY + index).next(), &ui.selection);
        let line = div().w_full().px(px(EDGE));
        if self.wraps { line.child(text) } else { line.child(self.side.draw_line(text).w_full()) }
    }
}

/// In the place of a file until one is chosen.
fn nothing_open(ui: &Ui, key: &str, hint: Option<SharedString>) -> AnyElement {
    let content = empty(ui, "no-file", Icon::File, 48., ui.text(key), hint);
    div().flex().flex_1().min_w_0().min_h_0().items_center().bg(fade(input_color(ui), 0.15)).child(content).into_any_element()
}

fn basic(ui: &Ui, details: &Details, is_wide: bool) -> AnyElement {
    let mut keys = Keys::of_row(0);
    let time = |time: Option<i64>| time.map(|time| show(ui, &Text::Time(time))).unwrap_or_default();
    let (font, code) = (gpui::font(ui.font.clone()), ui.code_font.clone());
    let mut value = |id: &'static str, icon: Option<Icon>, text: SharedString, font: &gpui::Font, text_size: f32| {
        let shown = selectable(keys.next(), text.as_str(), font.clone(), text_size, (text_size * 1.5).round(), ui.foreground(), &ui.selection);
        div()
            .said(id, text)
            .flex()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .p(px(8.))
            .rounded(px(4.))
            .bg(fade(input_color(ui), 0.5))
            .children(icon.map(|icon| div().flex_none().pt(px(2.)).child(icon.draw(14., ui.muted()))))
            .child(div().flex_1().min_w_0().child(shown))
            .into_any_element()
    };
    let field = |name: SharedString, value: AnyElement| {
        column(6.)
            .flex_basis(px(200.))
            .flex_grow(1.)
            .min_w_0()
            .when(!is_wide, |field| field.w_full().flex_none())
            .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(ui.muted()).child(name))
            .child(value)
    };
    let id = value("checkpoint-id", None, details.id.clone().into(), &code, 13.);
    let created = value("created", Some(Icon::Clock), time(details.created), &font, 13.);
    let description = match &details.description {
        Description::None => value("description", None, ui.text("noDescriptionAvailable"), &font, 13.),
        Description::Plain(text) => value("description", None, text.clone().into(), &font, 13.),
        Description::Json(text) => json(ui, value("description", None, text.clone().into(), &code, 12.), Icon::Hash, "formattedJson", ui.muted()),
        Description::BrokenJson(text) => {
            json(ui, value("description", None, text.clone().into(), &code, 12.), Icon::Info, "rawContentInvalidJson", Hue::Orange.color(ui))
        }
    };
    let workspace = details.workspace_path.clone().map_or_else(|| ui.text("notAvailable"), Into::into);
    let pair = || div().flex().when(!is_wide, |pair| pair.flex_col()).gap(px(14.)).w_full();
    let workspace = value("workspace", Some(Icon::FolderOpen), workspace, &code, 13.);
    let message = details.message_id.clone().map(|id| pair().child(field(ui.text("messageId"), value("message-id", None, id.into(), &code, 13.))));
    let context = details.context.as_ref().map(|context| {
        let Conversation { is_user, text, number, time: sent } = context;
        let (icon, title) = if *is_user { (Icon::User, "userContext") } else { (Icon::Bot, "aiContext") };
        let content = value("message", None, text.clone().into(), &font, 13.);
        let number = ui.text_with("messageNumber", &[("number", number)]);
        let sent = format!("{}: {}", ui.text("timestamp"), time(*sent));
        column(10.)
            .w_full()
            .child(separator(ui))
            .child(row(8.).child(icon.draw(16., ui.foreground())).child(heading("context-title", ui.text(title), 15.)))
            .child(content)
            .child(row(8.).flex_wrap().text_size(px(12.)).child(note(ui, "message-number", number)).child(note(ui, "message-time", sent)))
    });
    let fields = column(14.)
        .w_full()
        .child(pair().child(field("ID".into(), id)).child(field(ui.text("created"), created)))
        .child(pair().child(field(ui.text("description"), description)).child(field(ui.text("workspacePath"), workspace)))
        .children(message)
        .children(context);
    div().id("basic").size_full().overflow_y_scroll().pr(px(8.)).child(fields).into_any_element()
}

fn json(ui: &Ui, text: AnyElement, icon: Icon, key: &str, color: gpui::Rgba) -> AnyElement {
    let name =
        row(4.).text_size(px(11.)).text_color(color).child(icon.draw(12., color)).child(div().said("description-kind", ui.text(key)).child(ui.text(key)));
    column(4.).w_full().child(name).child(div().id("json").w_full().max_h(px(160.)).overflow_y_scroll().child(text)).into_any_element()
}
