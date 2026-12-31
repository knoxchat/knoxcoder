// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The change request of a ticket with its diff (ORG-044), and what changed between two of its rounds (ORG-194).

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Axis, InteractiveElement, IntoElement, ListHorizontalSizingBehavior, ListSizingBehavior, ParentElement, Role, SharedString,
    StatefulInteractiveElement, Styled, UniformListScrollHandle, div, px, uniform_list,
};
use knox_util::i18n::Language;
use knox_view::org::detail::{Change, Detail, History, InlineFinding, Landing, PatchFile, PatchLine, PatchLineKind, Round, RoundDiff, Ticket, result_key};
use knox_view::text::{Text, Tone};

use super::kit::{SIZE, chip, colored, edge, hint, line, mono, name, note, section, show, text, text_link};
use super::stack::{Heights, Stack};
use crate::code::changed_line;
use crate::icons::Icon;
use crate::overlays::parts::hover_fill;
use crate::ui::Ui;
use crate::widgets::{Scroll, column, focus_ring, reveals, row};

/// The most of a file that shows at once.
const HEIGHT: f32 = 360.;

/// The lines of a file, which scroll by themselves.
struct Lines {
    list: UniformListScrollHandle,
    bars: Scroll,
    /// The one that needs the most room.
    longest: usize,
}

impl Lines {
    fn new(file: &PatchFile) -> Self {
        let list = UniformListScrollHandle::new();
        let bars = Scroll::of(list.0.borrow().base_handle.clone());
        let longest = file.lines.iter().enumerate().max_by_key(|(_, line)| line.text.chars().count()).map_or(0, |(index, _)| index);
        Self { list, bars, longest }
    }
}

type TextLines = Rc<Vec<SharedString>>;

fn split(text: &str) -> TextLines {
    Rc::new(text.lines().map(|line| line.to_owned().into()).collect())
}

/// JSON or a diff, in lines that wrap.
pub(super) fn code_lines(ui: &Ui, heights: &Heights, id: &'static str, lines: TextLines) -> impl IntoElement + use<> {
    let count = lines.len();
    let draw = move |index: usize, ui: &Ui| mono(ui, ("line", index), lines[index].clone()).w_full().text_size(px(SIZE * 0.9)).into_any_element();
    div().id(id).w_full().child(Stack::numbered(ui, heights, id, count, 19., draw))
}

/// What is made once of a detail, and not in every frame.
#[derive(Default)]
pub(super) struct Patches {
    of: Option<Arc<Detail>>,
    files: HashMap<String, Lines>,
    json: Option<TextLines>,
    rounds: Option<(Text, Language, TextLines)>,
}

impl Patches {
    fn show(&mut self, detail: &Arc<Detail>) {
        if self.of.as_ref().is_none_or(|of| !Arc::ptr_eq(of, detail)) {
            *self = Self { of: Some(detail.clone()), rounds: self.rounds.take(), ..Self::default() };
        }
    }

    /// Of an artifact that is no ticket.
    pub(super) fn json(&mut self, detail: &Arc<Detail>) -> TextLines {
        self.show(detail);
        let text = || if let Detail::Artifact { json, .. } = &**detail { split(json) } else { TextLines::default() };
        self.json.get_or_insert_with(text).clone()
    }

    /// Every round that was kept, how it landed, and the diff between two of them.
    pub(super) fn draw_history(&mut self, ui: &Ui, heights: &Heights, ticket: &str, history: &History) -> impl IntoElement + use<> {
        let rounds = history.rounds.iter().enumerate().map(|(index, round)| draw_round(ui, ticket, index, round));
        let diff = ui.state.org.round_diff.as_ref().map(|diff| self.draw_round_diff(ui, heights, diff));
        let landing = history.landing.as_ref().map(|landing| draw_landing(ui, landing));
        section("history", ui.text("orgHistory")).children(rounds).children(landing).children(diff)
    }

    fn draw_round_diff(&mut self, ui: &Ui, heights: &Heights, diff: &RoundDiff) -> impl IntoElement + use<> {
        let is_known = self.rounds.as_ref().is_some_and(|(body, language, _)| *body == diff.body && *language == ui.language);
        if !is_known {
            self.rounds = Some((diff.body.clone(), ui.language, split(&diff.body.show(ui.language))));
        }
        let shown = self.rounds.as_ref().map(|(.., lines)| lines.clone()).unwrap_or_default();
        let title = show(ui, &diff.title());
        div()
            .id("rounds")
            .role(Role::Group)
            .aria_label(title.clone())
            .w_full()
            .child(mono(ui, "title", title).text_color(ui.muted()))
            .child(code_lines(ui, heights, "round-diff", shown))
            .when(diff.is_truncated, |part| part.child(note(ui, "truncated", ui.text("orgPatchTruncated"))))
    }
}

pub(super) fn draw_change(ui: &Ui, patches: &mut Patches, detail: &Arc<Detail>, ticket: &Ticket) -> impl IntoElement + use<> {
    patches.show(detail);
    let part = section("change", ui.text("orgChangeRequest"));
    let Some(change) = &ticket.change else { return part.child(note(ui, "none", ui.text("orgNoChangeRequest"))) };
    let head = line()
        .child(name(ui, "id", change.id.clone()))
        .child(chip(ui, "state", show(ui, &change.state)))
        .child(mono(ui, "branch", change.branch.clone()).text_color(ui.muted()))
        .child(hint(mono(ui, "hash", change.short_hash().to_owned()).text_color(ui.muted()), change.hash.clone()));
    let check = |(index, (words, passed)): (usize, &(Text, bool))| {
        colored(ui, chip(ui, ("check", index), show(ui, words)), if *passed { Tone::Green } else { Tone::Red })
    };
    let unverified = change.checks.is_empty().then(|| colored(ui, chip(ui, "unverified", ui.text("orgOracle_unverified")), Tone::Yellow));
    let part = part.child(head).child(line().children(unverified).children(change.checks.iter().enumerate().map(check)));
    let Some(files) = &change.files else { return part.child(note(ui, "no-patch", ui.text("orgPatchUnavailable"))) };
    let files: Vec<_> = files.iter().enumerate().map(|(index, file)| draw_file(ui, patches, detail, change, index, file)).collect();
    part.child(column(4.).w_full().children(files)).when(change.is_truncated, |part| part.child(note(ui, "truncated", ui.text("orgPatchTruncated"))))
}

fn draw_file(ui: &Ui, patches: &mut Patches, detail: &Arc<Detail>, change: &Change, index: usize, file: &PatchFile) -> impl IntoElement + use<> {
    let is_open = ui.state.org.is_file_open(change, file);
    let hover = hover_fill(ui);
    let (added, removed) = (format!("+{}", file.additions), format!("-{}", file.deletions));
    let path = file.path.clone();
    let head = row(8.)
        .id("head")
        .role(Role::Button)
        .aria_label(format!("{} {added} {removed}", file.path))
        .aria_expanded(is_open)
        .tab_index(0)
        .w_full()
        .flex_wrap()
        .px(px(6.))
        .py(px(3.))
        .border_1()
        .border_color(crate::look::fade(hover, 0.))
        .cursor_pointer()
        .hover(move |style| style.bg(hover))
        .on_click(ui.act(move |controller| controller.toggle_org_file(&path)))
        .child(if is_open { Icon::ChevronDown } else { Icon::ChevronRight }.draw(12., ui.foreground()))
        .child(mono(ui, "path", file.path.clone()))
        .child(div().text_color(ui.first(&["gitDecoration.addedResourceForeground"], 0x81b88b)).child(added))
        .child(div().text_color(ui.first(&["gitDecoration.deletedResourceForeground"], 0xc74e39)).child(removed));
    let body = is_open.then(|| {
        let lines = patches.files.entry(file.path.clone()).or_insert_with(|| Lines::new(file));
        let (ui_of, of) = (ui.clone(), detail.clone());
        let list = uniform_list("lines", file.lines.len(), move |range, _, _| {
            let file = match &*of {
                Detail::Ticket(ticket) => ticket.change.as_ref().and_then(|change| change.files.as_ref()?.get(index)),
                Detail::Artifact { .. } => None,
            };
            range.filter_map(|line| Some(draw_line(&ui_of, line, file?.lines.get(line)?))).collect::<Vec<_>>()
        });
        let list = list
            .track_scroll(&lines.list)
            .with_sizing_behavior(ListSizingBehavior::Infer)
            .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
            .with_width_from_item(Some(lines.longest))
            .w_full()
            .max_h(px(HEIGHT));
        // Around the list, which measures its lines before it has a style.
        let list = div().w_full().font(ui.code_font.clone()).text_size(px(ui.code_size)).line_height(px((ui.code_size * 1.4).round())).child(list);
        let findings = file.findings.iter().enumerate().map(|(index, finding)| draw_finding(ui, index, finding));
        let bars = [lines.bars.bar(ui, Axis::Vertical).into_any_element(), lines.bars.bar(ui, Axis::Horizontal).into_any_element()];
        div().w_full().child(div().relative().w_full().pb(px(6.)).child(list).children(bars)).children(findings)
    });
    div()
        .id(("file", index))
        .role(Role::Group)
        .aria_label(file.path.clone())
        .w_full()
        .overflow_hidden()
        .rounded(px(3.))
        .border_1()
        .border_color(edge(ui))
        .child(reveals(focus_ring(ui, head)))
        .children(body)
}

fn draw_line(ui: &Ui, index: usize, line: &PatchLine) -> AnyElement {
    let ground = match line.kind {
        PatchLineKind::Added => Some(changed_line(ui, true)),
        PatchLineKind::Removed => Some(changed_line(ui, false)),
        PatchLineKind::Context | PatchLineKind::Hunk | PatchLineKind::Meta => None,
    };
    let is_pale = matches!(line.kind, PatchLineKind::Hunk | PatchLineKind::Meta);
    // A browser draws a tab as wide as this.
    let shown = SharedString::from(line.text.replace('\t', "        "));
    text(("line", index), shown)
        .px(px(6.))
        .whitespace_nowrap()
        .when_some(ground, |line, color| line.bg(color))
        .when(is_pale, |line| line.text_color(ui.muted()))
        .into_any_element()
}

/// What a reviewer says about the file, below its diff.
fn draw_finding(ui: &Ui, index: usize, finding: &InlineFinding) -> impl IntoElement + use<> {
    let color = if finding.tone == Tone::Red { ui.error() } else { ui.warning() };
    line()
        .id(("finding", index))
        .role(Role::Group)
        .aria_label(finding.author.clone())
        .mx(px(6.))
        .mt(px(2.))
        .mb(px(6.))
        .px(px(6.))
        .py(px(4.))
        .border_l_3()
        .border_color(color)
        .bg(ui.color("editorWidget.background"))
        .when(finding.is_stale, |finding| finding.opacity(0.7))
        .child(mono(ui, "author", finding.author.clone()))
        .child(chip(ui, "severity", finding.severity.clone()))
        .child(text("message", finding.message.clone()))
}

fn draw_round(ui: &Ui, ticket: &str, index: usize, round: &Round) -> impl IntoElement + use<> {
    let result = round.passed.map(|passed| chip(ui, "result", ui.text(result_key(passed))));
    let diffs = round.diffs.iter().enumerate().map(|(index, (label, rounds))| {
        let (ticket, rounds) = (ticket.to_owned(), *rounds);
        reveals(text_link(ui, ("diff", index), show(ui, label)).on_click(ui.act(move |controller| controller.show_org_rounds(&ticket, rounds))))
    });
    let title = show(ui, &round.title);
    line()
        .id(("round", index))
        .role(Role::Group)
        .aria_label(title.clone())
        .child(name(ui, "title", title))
        .child(mono(ui, "seat", round.seat.clone()))
        .children(result)
        .children(round.is_new_attempt.then(|| chip(ui, "again", ui.text("orgStartedOver"))))
        .children(round.reviews.iter().enumerate().map(|(index, review)| chip(ui, ("review", index), review.clone())))
        .child(note(ui, "detail", show(ui, &round.detail)))
        .children(diffs)
}

fn draw_landing(ui: &Ui, landing: &Landing) -> impl IntoElement + use<> {
    let head = line().child(chip(ui, "state", show(ui, &landing.state))).child(mono(ui, "ids", landing.ids.clone())).child(note(
        ui,
        "detail",
        show(ui, &landing.detail),
    ));
    column(4.).id("landing").w_full().child(head).children(landing.reason.as_ref().map(|reason| note(ui, "reason", reason.clone())))
}
