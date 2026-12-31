// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The code blocks of replies and cards, with the buttons that apply, insert, run and copy them.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Animation, AnimationExt, AnyElement, App, Div, ElementId, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderOnce, Rgba, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Task, Window, div, px, rgb,
};
use knox_util::clock::now_ms;
use knox_view::chrome::accept_reject_shortcut;
use knox_view::code_block::{APPLIED_MS, ApplyButton, apply_button, has_file, is_open, parse_range, split_path};
use knox_view::code_diff::{DiffStats, fence_stats, first_patch_file};
use knox_view::language::is_terminal;
use knox_view::markdown::Fence;
use knox_view::state::settings::ToolbarPosition;

use super::rows::Made;
use super::{Drawing, Transcript};
use crate::code::{Code, draw_code};
use crate::icons::Icon;
use crate::look::{fade, tooltip};
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::widgets::{Button, Control, Said, chevron, copy_button, focus_ring, row, shrinks_first, spinner};

/// A block and where it comes from.
#[derive(Default)]
pub struct Block<'a> {
    /// Names what is applied of it.
    pub id: String,
    pub language: &'a str,
    pub path: Option<&'a str>,
    pub range: Option<&'a str>,
    pub code: &'a str,
    pub is_generating: bool,
    /// Its lines count only when the user wants to see them, as what a tool has read.
    pub starts_closed: bool,
    pub stats: Option<DiffStats>,
}

/// Draws the blocks of a message as the user has left them.
pub struct Blocks<'a> {
    ui: &'a Ui,
    opened: &'a HashMap<String, bool>,
    rejected: &'a HashSet<String>,
    applied: &'a Rc<RefCell<HashMap<String, i64>>>,
    width: f32,
}

impl Transcript {
    pub(super) fn blocks<'a>(&'a self, ui: &'a Ui) -> Blocks<'a> {
        Blocks { ui, opened: &self.opened, rejected: &self.rejected, applied: &self.applied, width: self.width() }
    }

    /// Of the chat. Labels are hidden where it is narrow.
    pub(super) fn width(&self) -> f32 {
        match self.scroll.width.get() {
            // Before the first frame.
            0. => 400.,
            width => width,
        }
    }
}

impl Drawing<'_, '_> {
    /// Draws a text in Markdown, whose blocks are named `key:fence:0` and so on.
    pub(super) fn markdown(&mut self, key: &str, source: &str, size: f32, color: Option<Rgba>, is_streaming: bool) -> Div {
        let known = self.ui.known.until(&self.ui.state, self.index);
        let markdown = crate::markdown::Markdown { key, source, size, color, is_streaming, known: Some(&known) };
        let blocks = self.chat.blocks(self.ui);
        let (made, cx) = (self.made.clone(), &**self.cx);
        let mut fence = |index: usize, fence: &Fence, keys: &mut Keys| {
            let id = knox_view::code_block::stream_id(key, index);
            let is_generating = is_streaming && !fence.closed;
            blocks.fence(id, index, fence, is_generating, &made, keys, cx)
        };
        crate::markdown::draw_reply(self.ui, &mut self.keys, &markdown, Some(&mut fence), cx)
    }
}

/// `+3 -1`, as the checkpoints count it.
pub fn stats(ui: &Ui, stats: DiffStats) -> Stateful<Div> {
    let (added, removed) = if ui.kind.is_light() { (0x15803d, 0xb91c1c) } else { (0x4ade80, 0xf87171) };
    let part = |sign: char, count: usize, key: &str, color: u32| {
        (count > 0).then(|| (ui.text_with(key, &[("count", &count)]), div().text_color(rgb(color)).child(SharedString::from(format!("{sign}{count}")))))
    };
    let parts = [part('+', stats.additions, "additions", added), part('-', stats.deletions, "deletions", removed)];
    let (names, parts): (Vec<_>, Vec<_>) = parts.into_iter().flatten().unzip();
    row(4.).id("stats").role(Role::Label).aria_label(names.join(", ")).flex_none().font_weight(FontWeight::SEMIBOLD).children(parts)
}

/// The path of a file, which a click opens. The lines (`range`) show where the chat has room for them.
pub fn path_button(ui: &Ui, id: impl Into<ElementId>, path: &str, range: Option<&str>, has_icon: bool, cx: &App) -> Control {
    let (folder, name) = split_path(path);
    let lines = range.and_then(parse_range).map(|lines| (lines.start + 1, lines.end + 1));
    let icon = has_icon.then(|| ui.shell.file_icon(path, 14., cx)).flatten();
    let open = {
        let path = path.to_owned();
        ui.act(move |controller| controller.show_file(&path, lines))
    };
    let link = ui.first(&["textLink.foreground"], 0x159994);
    let line = (ui.size() * 1.4).round();
    let hint = range.map_or_else(|| path.to_owned(), |range| format!("{path} {range}"));
    let name = div()
        .debug_selector(|| "path-name".into())
        .min_w_0()
        .truncate()
        .text_color(link)
        .group_hover("path", |style| style.underline())
        .child(SharedString::from(name));
    let range = range.map(|range| div().debug_selector(|| "path-lines".into()).flex_none().ml(px(4.)).opacity(0.7).child(SharedString::from(range.to_owned())));
    focus_ring(&ui.look, div().id(id))
        .group("path")
        .role(Role::Button)
        .aria_label(SharedString::from(path.to_owned()))
        .tab_index(0)
        .tooltip(tooltip(hint))
        .flex()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .rounded(px(2.))
        .border_1()
        .border_color(fade(link, 0.))
        .cursor_pointer()
        .on_click(open)
        .children(icon.map(|icon| div().flex_none().mr(px(6.)).child(icon)))
        .when(!folder.is_empty(), |button| button.child(shrinks_first(folder).opacity(0.7).text_color(ui.accent())))
        .child(
            // Lines without room for them go to a second row, which does not show.
            div().flex().flex_wrap().min_w_0().h(px(line)).line_height(px(line)).overflow_hidden().child(name).children(range),
        )
}

/// How much has arrived of a block that is being written.
fn generated(ui: &Ui, code: &str) -> AnyElement {
    let text = ui.count_text("generatedLines", code.split('\n').count());
    let label = div()
        .flex_none()
        .whitespace_nowrap()
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ui.accent())
        .child(text.clone())
        .said("generated-lines", text);
    if ui.reduces_motion {
        return label.into_any_element();
    }
    let pulse = Animation::new(Duration::from_secs(2)).repeat();
    label.with_animation("generated", pulse, |label, at| label.opacity(0.75 + 0.25 * (at * std::f32::consts::TAU).cos())).into_any_element()
}

impl Blocks<'_> {
    /// The block with this number of a text.
    fn fence(&self, id: String, index: usize, fence: &Fence, is_generating: bool, made: &Made, keys: &mut Keys, cx: &App) -> AnyElement {
        let path = fence.filepath.as_deref().filter(|path| has_file(Some(path))).or_else(|| first_patch_file(&fence.code)).or(fence.filepath.as_deref());
        // The thoughts and the reply of a message both have a first block.
        let slot = if id.contains(":thinking:") || id.contains(":reasoning:") { index + 100_000 } else { index };
        let stats = *made.get(slot, "stats", || fence_stats(fence));
        let block = Block { id, language: &fence.language, path, range: fence.range.as_deref(), code: &fence.code, is_generating, starts_closed: false, stats };
        self.draw(&block, keys, cx)
    }

    pub fn draw(&self, block: &Block, keys: &mut Keys, cx: &App) -> AnyElement {
        let first_line = block.range.and_then(parse_range).map_or(0, |lines| lines.start as usize);
        let code = |shows_end: bool| Code {
            key: &block.id,
            language: block.language,
            path: block.path,
            code: block.code,
            first_line,
            is_generating: block.is_generating,
            shows_end,
            is_plain: false,
        };
        match block.path.filter(|path| has_file(Some(path))) {
            Some(path) => self.with_file(block, path, code(false), keys, cx),
            None => self.without_file(block, code(false), keys, cx),
        }
    }

    fn with_file(&self, block: &Block, path: &str, code: Code, keys: &mut Keys, cx: &App) -> AnyElement {
        let ui = self.ui;
        let name = format!("code:{}", block.id);
        let chosen = self.opened.get(&name).copied();
        let is_open = if block.starts_closed { chosen.unwrap_or(false) } else { is_open(block.code, chosen) };
        let border = ui.contrast_border().unwrap_or_else(|| ui.first(&["commandCenter.inactiveBorder", "widget.border"], 0x3c3c3c));
        let toggle = chevron(ui, "toggle", is_open).on_click(ui.change(move |view, _, _| view.transcript.set_open(name.clone(), !is_open)));
        let file = row(4.)
            .flex_1()
            .child(toggle)
            .child(path_button(ui, "path", path, block.range, true, cx))
            .children(block.stats.filter(|stats| !stats.is_empty()).map(|count| stats(ui, count).ml(px(6.))));
        let bar = row(6.)
            .px(px(6.))
            .py(px(4.))
            .text_size(px(ui.size() - 2.))
            .when(is_open, |bar| bar.border_b_1().border_color(border))
            .child(file)
            .child(self.actions(block, path));
        div()
            .id(SharedString::from(block.id.clone()))
            .w_full()
            .my(px(6.))
            .border_1()
            .border_color(border)
            .rounded(px(6.))
            .overflow_hidden()
            .bg(ui.color("editor.background"))
            .child(bar)
            .when(is_open, |block| block.child(draw_code(ui, keys, &code, cx)))
            .into_any_element()
    }

    fn actions(&self, block: &Block, path: &str) -> Div {
        let ui = self.ui;
        let actions = row(if self.width < 330. { 6. } else { 12. }).flex_none();
        if block.is_generating {
            return if block.stats.is_none_or(DiffStats::is_empty) { actions.child(generated(ui, block.code)) } else { actions };
        }
        let text = block.code.to_owned();
        let copy = copy_button(ui, "copy", move || text.clone());
        let actions = actions.child(if self.width < 330. { copy } else { copy.label(ui.text("copyText")) });
        if is_terminal(block.language, block.code) {
            let run = Button::new(ui, "run").icon(Icon::Terminal, 14.).title(ui.text("runInTerminal")).text_size(11.).on_click(self.run(block));
            return actions.when(self.width >= 170., |actions| actions.child(if self.width < 330. { run } else { run.label(ui.text("run")) }));
        }
        actions.child(self.apply(block, Some(path)))
    }

    fn run(&self, block: &Block) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        let code = block.code.to_owned();
        self.ui.act(move |controller| controller.run_code(&code))
    }

    /// Apply, then what became of it.
    fn apply(&self, block: &Block, path: Option<&str>) -> AnyElement {
        let ui = self.ui;
        let state = ui.state.chat.apply_states.iter().find(|state| state.stream_id == block.id);
        let button = apply_button(state, self.rejected.contains(&block.id));
        if button != ApplyButton::Applied {
            self.applied.borrow_mut().remove(&block.id);
        }
        let pill = row(4.).flex_none().text_size(px(11.)).text_color(ui.accent());
        match button {
            ApplyButton::Streaming => pill
                .said("applying-changes", ui.text("applyingChanges"))
                .child(ui.text("applyingChanges"))
                .child(spinner(ui, "applying", 12.))
                .into_any_element(),
            ApplyButton::Review { diffs } => {
                let mut count = ui.count_text("diffsRemaining", diffs as usize).to_string();
                if self.width >= 460. {
                    count = format!("{count} {}", ui.text("remaining"));
                }
                let file = state.and_then(|state| state.filepath.clone()).or_else(|| path.map(Into::into)).unwrap_or_default();
                let title = |key: &str, accepts: bool| format!("{} ({})", ui.text(key), accept_reject_shortcut(cfg!(target_os = "macos"), accepts));
                let reject = {
                    let (id, file) = (block.id.clone(), file.clone());
                    ui.change(move |view, _, _| {
                        view.transcript.rejected.insert(id.clone());
                        view.controller().reject_apply(id.clone(), file.clone());
                    })
                };
                let accept = {
                    let id = block.id.clone();
                    ui.act(move |controller| controller.accept_apply(id.clone(), file.clone()))
                };
                pill.when(self.width >= 250., |pill| pill.child(count))
                    .child(Button::new(ui, "reject").color(ui.error()).icon(Icon::Cancel, 16.).title(title("rejectAll", false)).on_click(reject))
                    .child(Button::new(ui, "accept").icon(Icon::Check, 16.).title(title("acceptAll", true)).on_click(accept))
                    .into_any_element()
            }
            ApplyButton::Applied => {
                let since = *self.applied.borrow_mut().entry(block.id.clone()).or_insert_with(now_ms);
                let left = since + APPLIED_MS - now_ms();
                if left <= 0 {
                    return self.apply_action(block, path, "reApply").into_any_element();
                }
                let done = pill
                    .said("applied-changes", ui.text("applied"))
                    .when(self.width >= 330., |pill| pill.child(ui.text("applied")))
                    .child(Icon::Check.draw(14., ui.accent()));
                For { id: "applied".into(), time: Duration::from_millis(left.unsigned_abs()), content: done.into_any_element() }.into_any_element()
            }
            ApplyButton::Apply => self.apply_action(block, path, "apply").into_any_element(),
        }
    }

    fn apply_action(&self, block: &Block, path: Option<&str>, key: &str) -> Button {
        let ui = self.ui;
        let button = Button::new(ui, "apply").icon(Icon::ListPlus, 14.).title(ui.text(key)).text_size(11.).on_click(self.post_apply(block, path));
        // The name of the file needs the room more.
        if self.width < 300. { button } else { button.label(ui.text(key)) }
    }

    fn post_apply(&self, block: &Block, path: Option<&str>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        let (id, code, path) = (block.id.clone(), block.code.to_owned(), path.map(str::to_owned));
        self.ui.change(move |view, _, _| {
            view.transcript.rejected.remove(&id);
            view.controller().apply_code(id.clone(), code.clone(), path.clone());
        })
    }

    /// Without a file the buttons show only over the block.
    fn without_file(&self, block: &Block, code: Code, keys: &mut Keys, cx: &App) -> AnyElement {
        let ui = self.ui;
        let is_below = ui.state.settings.toolbar_position == ToolbarPosition::Bottom;
        let border = ui.contrast_border().unwrap_or_else(|| ui.first(&["commandCenter.inactiveBorder", "widget.border"], 0x3c3c3c));
        let frame = div()
            .id(SharedString::from(block.id.clone()))
            .group(SharedString::from(block.id.clone()))
            .relative()
            .w_full()
            .my(px(10.))
            .child(div().w_full().rounded(px(6.)).border_1().border_color(border).overflow_hidden().child(draw_code(ui, keys, &code, cx)));
        if block.is_generating {
            return frame.child(div().flex().justify_end().px(px(8.)).pt(px(2.)).pb(px(4.)).child(generated(ui, block.code))).into_any_element();
        }
        let icon = |id: &'static str, icon: Icon, key: &str| Button::new(ui, id).icon(icon, 16.).title(ui.text(key));
        let mut buttons = Vec::new();
        if is_terminal(block.language, block.code) {
            buttons.push(icon("run", Icon::Terminal, "runInTerminal").on_click(self.run(block)).into_any_element());
        }
        buttons.push(icon("apply", Icon::ListPlus, "apply").on_click(self.post_apply(block, block.path)).into_any_element());
        let text = block.code.to_owned();
        let insert = ui.act({
            let text = text.clone();
            move |controller| controller.insert_at_cursor(text.clone())
        });
        buttons.push(icon("insert", Icon::FileInput, "insert").on_click(insert).into_any_element());
        buttons.push(copy_button(ui, "copy", move || text.clone()).icon_size(16.).into_any_element());
        let bar = row(6.).px(px(4.)).py(px(2.)).bg(ui.color("editor.background")).border_1().border_color(border).children(buttons);
        frame.child(HoverBar { group: block.id.clone().into(), bar, is_below }).into_any_element()
    }
}

/// Buttons over the edge of what they are for: they show while the mouse or the keyboard is there.
#[derive(IntoElement)]
struct HoverBar {
    group: SharedString,
    bar: Div,
    is_below: bool,
}

impl RenderOnce for HoverBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { group, bar, is_below } = self;
        let focus = window.use_keyed_state("bar", cx, |_, cx| cx.focus_handle());
        let focus = focus.read(cx).clone();
        div()
            .absolute()
            .right(px(12.))
            .map(|place| if is_below { place.bottom(px(-13.)) } else { place.top(px(-13.)) })
            .track_focus(&focus)
            .opacity(if focus.contains_focused(window, cx) { 1. } else { 0. })
            .group_hover(group, |style| style.opacity(1.))
            .child(bar)
    }
}

/// Shows something for a while, then lets the view draw again.
#[derive(IntoElement)]
struct For {
    id: ElementId,
    time: Duration,
    content: AnyElement,
}

impl RenderOnce for For {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let time = self.time;
        window.use_keyed_state(self.id, cx, |_, cx| {
            cx.spawn(async move |own, cx| {
                cx.background_executor().timer(time).await;
                _ = own.update(cx, |_: &mut Task<()>, cx| cx.notify());
            })
        });
        self.content
    }
}
