// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The cards of the calls: what a tool does, what it gave, and the questions to the user before it runs.

mod ask_user;
mod file;
mod lines;
mod search;
mod subagent;
mod terminal;
mod tree;

use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Rgba, Role, SharedString, StatefulInteractiveElement,
    Styled, Window, div, px,
};
use knox_types::protocol::turn::ProjectRule;
use knox_types::{ChatRole, Tool, ToolStatus};
use knox_util::js;
use knox_view::chrome::asks_permission;
use knox_view::state::{HistoryItem, ToolCall};
use knox_view::tools::args::display_args;
use knox_view::tools::collapse::is_collapsed;
use knox_view::tools::names::{ToolKind, find_tool, kind};
use knox_view::tools::output;
use knox_view::tools::status::{self, Sentence, StatusIcon, fallback_key, intro_key, is_live, sentence, shows_body, title};

pub use self::ask_user::Answers;
use super::rows::Made;
use super::{Drawing, Transcript};
use crate::icons::Icon;
use crate::images;
use crate::look::{fade, tooltip};
use crate::rich_text::Keys;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{Button, ButtonKind, Said, chevron, column, focus_ring, label, row, scrolls, spinner};

/// The questions of subagents come after every message.
const CHILDREN: usize = usize::MAX / 16;

impl Transcript {
    /// What a subagent wants to do, for the user to allow.
    pub(super) fn draw_question_of_child(&mut self, ui: &Ui, question: usize, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let Some(call) = ui.state.chat.child_calls.get(question).cloned() else { return div().into_any_element() };
        let item = Arc::new(HistoryItem { id: format!("child:{}", call.id), ..HistoryItem::new(ChatRole::Assistant, "") });
        let keys = Keys::of_part(CHILDREN, question);
        let (index, made) = (self.rows.messages(), Rc::<Made>::default());
        let mut drawing = Drawing { ui, chat: self, index, item, text: "".into(), made, keys, window, cx };
        let card = drawing.card(&call, 0, true);
        div().id(SharedString::from(format!("child:{}", call.id))).ml(px(16.)).pb(px(6.)).child(card).into_any_element()
    }

    /// The focus of a card's head, which outlives the card when it scrolls away.
    fn head(&mut self, id: &str, cx: &App) -> gpui::FocusHandle {
        self.heads.entry(id.to_owned()).or_insert_with(|| cx.focus_handle().tab_stop(true)).clone()
    }

    /// Up and Down go from one card to the next.
    fn focus_card(&mut self, from: &str, forward: bool, window: &mut Window, cx: &mut Context<KnoxView>) -> bool {
        let calls: Vec<(usize, &str)> = self.rows.calls().collect();
        let Some(at) = calls.iter().position(|(_, id)| *id == from) else { return false };
        let next = if forward { calls.get(at + 1) } else { at.checked_sub(1).and_then(|at| calls.get(at)) };
        let Some((row, id)) = next.map(|(row, id)| (*row, (*id).to_owned())) else { return false };
        let head = self.head(&id, cx);
        self.list.scroll_to_reveal_item(row);
        window.focus(&head, cx);
        cx.notify();
        true
    }
}

/// Up to this width of the chat, the title of a card and its result share a line only if both fit.
const NARROW: f32 = 400.;

/// What the head of a card says.
struct Head {
    text: SharedString,
    /// The path that the sentence names, or the name of a tool for which the catalog has no words.
    name: Option<SharedString>,
    /// After the name.
    end: Option<SharedString>,
    args: Vec<(String, String)>,
    summary: SharedString,
}

impl Head {
    fn new(ui: &Ui, call: &ToolCall, tool: Option<&Tool>) -> Self {
        let args = display_args(call).into_iter().map(|(name, value)| (name, value.as_str().map_or_else(|| value.to_string(), str::to_owned))).collect();
        let mut head = Self { text: ui.text("agentToolUsage"), name: None, end: None, args, summary: SharedString::default() };
        if tool.is_none() && call.name.is_empty() {
            return head;
        }
        let mut words = Vec::new();
        if matches!(call.status, ToolStatus::Generating | ToolStatus::Generated) {
            words.push(ui.text("knox").to_string());
        }
        words.extend(intro_key(call.status).map(|key| ui.text(key).to_string()));
        match sentence(call, tool).filter(|sentence| *sentence != Sentence::default()) {
            Some(sentence) => {
                words.push(as_part_of_title(&sentence.text, call.status));
                head.name = sentence.badge.map(SharedString::from);
                head.end = Some(sentence.end).filter(|end| !end.is_empty()).map(SharedString::from);
            }
            None => {
                words.push(ui.text(fallback_key(call.status)).to_string());
                head.name = Some(title(&call.name, tool).into());
                head.end = Some(ui.text("tool"));
            }
        }
        head.text = words.join(" ").into();
        // What the sentence says is not said again.
        let summary = output::summary(call);
        let said = head.full();
        let parts: Vec<_> = summary.split(" · ").filter(|part| !said.contains(part)).collect();
        head.summary = parts.join(" · ").into();
        head
    }

    fn full(&self) -> String {
        [Some(&self.text), self.name.as_ref(), self.end.as_ref()].into_iter().flatten().map(SharedString::as_ref).collect::<Vec<_>>().join(" ")
    }
}

/// The catalog's sentences begin in several ways: `has read a.ts` → `Read a.ts`, `is currently running` → `Running`, and after
/// "Knox would like to" `Preparing to fetch` → `fetch`.
fn as_part_of_title(sentence: &str, status: ToolStatus) -> String {
    let (start, is_first) = match status {
        ToolStatus::Done => ("has ", true),
        ToolStatus::Calling => ("is currently ", true),
        _ => ("preparing to ", false),
    };
    let rest = sentence.get(..start.len()).filter(|found| found.eq_ignore_ascii_case(start)).map_or(sentence, |_| sentence[start.len()..].trim_start());
    let mut letters = rest.chars();
    let Some(first) = letters.next() else { return String::new() };
    let first: String = if is_first { first.to_uppercase().collect() } else { first.to_lowercase().collect() };
    first + letters.as_str()
}

impl Drawing<'_, '_> {
    pub(super) fn tool(&mut self, index: usize) -> AnyElement {
        let item = self.item.clone();
        let Some(call) = item.tool_calls.get(index) else { return div().into_any_element() };
        div().pt(px(6.)).pb(px(2.)).child(self.card(call, index, false)).into_any_element()
    }

    /// `slot` tells the calls of a message apart. `asks`: it waits for the user, whatever the settings say.
    fn card(&mut self, call: &ToolCall, slot: usize, asks: bool) -> AnyElement {
        let ui = self.ui;
        let kind = kind(&call.name);
        let is_question = kind == ToolKind::AskUser;
        let tool = find_tool(&ui.state.tools.tools, &call.name);
        let head = self.made.get(slot, "head", || Head::new(ui, call, tool));
        let is_live = is_live(call.status);
        let body = if shows_body(call, is_collapsed(call)) { self.body(call, kind, slot) } else { None };
        let is_open = body.is_some();
        let foreground = ui.foreground();
        let border = match call.status {
            ToolStatus::Errored => fade(ui.error(), 0.45),
            ToolStatus::Generated => fade(ui.primary(), 0.5),
            _ => ui.contrast_border().unwrap_or(fade(foreground, 0.12)),
        };
        let args_name = format!("args:{}", call.id);
        let has_args = !head.args.is_empty() && !is_question && !(kind == ToolKind::CreateFile && call.status == ToolStatus::Done);
        let shows_args = has_args && self.chat.is_open(&args_name).unwrap_or(false);
        let bar = self.head(call, &head, tool, is_open, has_args.then_some((args_name, shows_args)));
        let args = shows_args.then(|| {
            let font = ui.code_font.clone();
            let line = |(name, value): &(String, String)| {
                let name: SharedString = format!("{name}:").into();
                let value = SharedString::from(js::truncate(value, 2000).to_owned());
                let shown = label(SharedString::from(value.lines().next().unwrap_or_default().to_owned())).font(font.clone());
                let full = SharedString::from(format!("{name} {value}"));
                row(8.).py(px(2.)).said(name.clone(), full).tooltip(tooltip(value)).child(div().flex_none().text_color(ui.muted()).child(name)).child(shown)
            };
            let lines = head.args.iter().map(line);
            column(0.).ml(px(34.)).mr(px(10.)).mb(px(8.)).px(px(8.)).py(px(6.)).rounded(px(6.)).bg(fade(foreground, 0.05)).text_size(px(11.5)).children(lines)
        });
        let permission = (asks || asks_permission(&ui.state, call)).then(|| self.permission(call, tool));
        let error = (call.status == ToolStatus::Errored).then(|| {
            let text = output::text(call);
            let text = if js::trim(&text).is_empty() { ui.text("unknownError").to_string() } else { text };
            let text = self.plain(&text, false, 12., ui.error());
            scrolls(ui, "error").role(Role::Alert).max_h(px(200.)).px(px(10.)).pb(px(8.)).child(text)
        });
        div()
            .id(SharedString::from(format!("tool:{}", call.id)))
            .role(Role::Group)
            .aria_label(SharedString::from(head.full()))
            .w_full()
            .min_w_0()
            .rounded(px(8.))
            .border_1()
            .border_color(border)
            .bg(fade(foreground, 0.03))
            .when(!is_live && call.status != ToolStatus::Errored, |card| card.hover(move |style| style.border_color(fade(foreground, 0.2))))
            .child(bar)
            .children(args)
            .children(body.map(|body| div().px(px(8.)).pb(px(8.)).child(body)))
            .children(permission)
            .children(error)
            .into_any_element()
    }

    fn head(&mut self, call: &ToolCall, head: &Head, tool: Option<&Tool>, is_open: bool, args: Option<(String, bool)>) -> AnyElement {
        let ui = self.ui;
        let (is_live, is_question) = (is_live(call.status), status::shows_body(call, true) && !is_live(call.status));
        let can_toggle = !is_live && !is_question;
        let toggle = || {
            let id = call.id.clone();
            ui.change(move |view, _, _| {
                view.transcript.list.pause_following_tail();
                view.controller().set_call_collapsed(&id, is_open);
            })
        };
        let picture = match status::icon(call.status) {
            StatusIcon::Spinner => spinner(ui, "running", 16.).into_any_element(),
            icon => {
                let (icon, color) = match (icon, call.status) {
                    (_, ToolStatus::Canceled) => (Icon::Cancel, ui.muted()),
                    (_, ToolStatus::Errored) => (Icon::Cancel, ui.error()),
                    (StatusIcon::Check, _) => (Icon::Check, ui.accent()),
                    _ => (Icon::ArrowRight, ui.accent()),
                };
                icon.draw(14., color).into_any_element()
            }
        };
        let favicon = tool.and_then(|tool| tool.favicon_url.as_deref()).and_then(images::decode);
        let favicon = favicon.map(|image| images::small(&image, 16.).id("favicon").role(Role::Image).aria_label(ui.text("toolIcon")));
        let name = head.name.clone().map(|name| {
            let chip = div().debug_selector(|| "tool-name".into()).min_w_0().truncate().px(px(5.)).rounded(px(4.)).bg(fade(ui.foreground(), 0.1));
            let chip = chip.font(ui.code_font.clone()).text_size(px(12.)).child(name);
            // The word after the name shows only beside it. Without room it goes to a second row, which does not show.
            row(5.).flex_wrap().h(px(20.)).line_height(px(20.)).overflow_hidden().child(chip).children(head.end.clone().map(label))
        });
        let summary = (!is_open && !head.summary.is_empty()).then(|| {
            let pill = label(head.summary.clone())
                .id("result")
                .debug_selector(|| "tool-result".into())
                .max_w(px(160.))
                .px(px(8.))
                .rounded(px(10.))
                .bg(fade(ui.foreground(), 0.08));
            pill.text_size(px(11.)).line_height(px(16.)).text_color(ui.muted()).tooltip(tooltip(head.summary.clone()))
        });
        // Beside a long title a result would leave it no room in a narrow chat, so it goes to the next line there.
        let (below, beside) = if self.chat.width() <= NARROW { (summary, None) } else { (None, summary) };
        // A part that has no room goes to the next line as a whole: pieces of three words say nothing.
        let text = row(5.).flex_1().flex_wrap().gap_y(px(2.)).overflow_hidden().text_size(px(12.5));
        let text = text.child(label(head.text.clone()).debug_selector(|| "tool-words".into())).children(name).children(below);
        let args = args.map(|(name, is_open)| {
            let title = ui.text(if is_open { "hideParameters" } else { "showParameters" });
            let color = if is_open { ui.accent() } else { ui.muted() };
            let toggle = ui.change(move |view, _, _| view.transcript.set_open(name.clone(), !is_open));
            Button::new(ui, "arguments").color(color).icon(Icon::ListChevronsUpDown, 14.).title(title).selected(is_open).on_click(toggle)
        });
        let arrow = (!is_question).then(|| chevron(ui, "toggle", is_open).disabled(is_live).on_click(toggle()));
        let focus = self.chat.head(&call.id, self.cx);
        let press = {
            let id = call.id.clone();
            self.cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                let forward = match event.keystroke.key.as_str() {
                    "down" => true,
                    "up" => false,
                    _ => return,
                };
                let is_plain = !event.keystroke.modifiers.modified();
                if is_plain
                    && view.transcript.heads.get(&id).is_some_and(|head| head.is_focused(window))
                    && view.transcript.focus_card(&id, forward, window, cx)
                {
                    cx.stop_propagation();
                }
            })
        };
        let hover = fade(ui.foreground(), 0.06);
        let full = SharedString::from(head.full());
        focus_ring(&ui.look, row(10.).id("head"))
            .track_focus(&focus)
            .role(Role::Button)
            .aria_label(full.clone())
            .aria_expanded(is_open)
            .min_h(px(30.))
            .pl(px(9.))
            .pr(px(7.))
            .py(px(4.))
            .rounded(px(7.))
            .border_1()
            .border_color(fade(hover, 0.))
            .on_key_down(press)
            .when(can_toggle, |head| head.cursor_pointer().hover(move |style| style.bg(hover)).on_click(toggle()))
            .child(row(8.).flex_1().child(div().flex_none().size(px(16.)).flex().items_center().justify_center().child(picture)).children(favicon).child(text))
            .child(row(4.).flex_none().children(beside).children(args).children(arrow))
            .into_any_element()
    }

    fn body(&mut self, call: &ToolCall, kind: ToolKind, slot: usize) -> Option<AnyElement> {
        match kind {
            ToolKind::AskUser => Some(self.ask_user(call, slot)),
            ToolKind::Terminal => Some(self.terminal(call, slot)),
            ToolKind::CreateFile => self.new_file(call, slot),
            ToolKind::Subdirectory => Some(self.folder(call, slot)),
            ToolKind::RepoMap => Some(self.repo_map(call, slot)),
            ToolKind::Search => Some(self.search(call, slot)),
            ToolKind::Subagent => Some(self.subagent(call, slot)),
            ToolKind::ToolSearch => self.tool_search(call),
            ToolKind::File | ToolKind::Generic => self.code_of_tool(call, slot),
        }
    }

    /// Deny, allow for the session, allow once.
    fn permission(&self, call: &ToolCall, tool: Option<&Tool>) -> AnyElement {
        let ui = self.ui;
        let name = if tool.is_some() { status::categorized_title(&call.name, tool) } else { title(&call.name, None) };
        let hint = ui.text_with("permissionForTool", &[("name", &name)]);
        let id = || call.id.clone();
        let button = |id: &'static str, key: &str| Button::new(ui, id).kind(ButtonKind::Outlined).label(ui.text(key)).wide();
        let deny = button("deny", "deny").on_click(ui.act({
            let id = id();
            move |controller| controller.deny_tool(&id)
        }));
        let always = button("always", "alwaysThisSession").name(ui.text("alwaysThisSession")).title(ui.text("alwaysThisSessionHint")).on_click(ui.act({
            let id = id();
            move |controller| controller.approve_tool(&id, true)
        }));
        let once = button("approve", "approveOnce").kind(ButtonKind::Filled).on_click(ui.act({
            let id = id();
            move |controller| controller.approve_tool(&id, false)
        }));
        let buttons = row(8.).flex_wrap().px(px(8.)).pt(px(8.)).pb(px(8.)).child(deny).child(always).child(once);
        let rule = call.project_rule.as_ref().map(|rule| self.project_rule(&call.id, rule));
        column(0.)
            .id("permission")
            .role(Role::Group)
            .aria_label(hint.clone())
            .child(div().px(px(10.)).pt(px(4.)).text_size(px(11.)).text_color(ui.muted()).child(hint))
            .child(buttons)
            .children(rule)
            .into_any_element()
    }

    /// The rule of the project that would let the call run, and what the user can say about it.
    fn project_rule(&self, call: &str, rule: &ProjectRule) -> impl IntoElement + use<> {
        let ui = self.ui;
        let asks = ui.text_with("projectRuleAsks", &[("project", &rule.project)]);
        let answer = |allow| {
            let (call, rule) = (call.to_owned(), rule.clone());
            ui.act(move |controller| controller.answer_project_rule(&call, rule.clone(), allow))
        };
        let button = |id: &'static str, key: &str| Button::new(ui, id).kind(ButtonKind::Outlined).text_size(11.).label(ui.text(key));
        let allow = button("allow-rule", "projectRuleAllow").name(ui.text("projectRuleAllow")).title(ui.text("projectRuleAllowHint")).on_click(answer(true));
        let keep = button("keep-asking", "projectRuleKeepAsking").on_click(answer(false));
        let shown: SharedString = rule.shown.clone().into();
        column(6.)
            .id("project-rule")
            .role(Role::Group)
            .aria_label(asks.clone())
            .mx(px(8.))
            .mb(px(8.))
            .pt(px(8.))
            .border_t_1()
            .border_color(ui.border())
            .text_size(px(11.))
            .text_color(ui.muted())
            .child(div().child(asks))
            .child(div().said("rule", shown.clone()).font(ui.code_font.clone()).text_color(ui.foreground()).child(shown))
            .child(row(8.).flex_wrap().child(keep).child(allow))
    }

    /// The line above the card of a search or a tree.
    fn kind_title(&self, icon: Icon, color: Rgba, key: &str) -> gpui::Div {
        let text = div().flex_none().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(self.ui.accent()).child(self.ui.text(key));
        row(8.).flex_wrap().px(px(4.)).pb(px(8.)).child(icon.draw(16., color)).child(text)
    }

    /// The border around what a tool shows.
    fn box_color(&self) -> Rgba {
        self.ui.contrast_border().unwrap_or_else(|| self.ui.first(&["commandCenter.inactiveBorder", "widget.border"], 0x3e4451))
    }
}
