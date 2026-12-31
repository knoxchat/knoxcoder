// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A ticket or another artifact beside the page (`gui/widget/org/detail.ts`, ORG-044).

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Role, SharedString, StatefulInteractiveElement, Styled, Window,
    div, px, relative,
};
use knox_view::org::detail::{Criterion, Detail, Report, Ticket};
use knox_view::org::inbox::Press;
use knox_view::org::{Look, Priority};
use knox_view::text::{Text, Tone};

use super::Department;
use super::fields::{FieldId, Shown};
use super::kit::{
    SIZE, button, chip, edge, hint, line, lines, marked, mono, name, note, open_link, press_button, section, select_box, show, status, text, tone_color,
};
use super::patch::{code_lines, draw_change};
use crate::field::FieldOptions;
use crate::icons::Icon;
use crate::overlays::parts::heading;
use crate::ui::Ui;
use crate::view::KnoxView;
use crate::widgets::{column, row, select, spacer};

/// It never gets wider, and never more than this part of the page.
const WIDTH: f32 = 560.;
const PART: f32 = 0.48;

impl Department {
    pub(super) fn draw_detail(&mut self, ui: &Ui, id: &str, is_wide: bool, window: &mut Window, cx: &mut Context<KnoxView>) -> impl IntoElement + use<> {
        let close = button(ui, "close", Look::Plain).icon(Icon::X, 12.).title(ui.text("close"));
        let bar = row(6.).flex_none().child(name(ui, "id", id.to_owned())).child(spacer()).child(close.on_click(ui.act(|controller| {
            controller.close_org_artifact();
        })));
        let content = match ui.state.org.detail.clone() {
            None => status(ui, show(ui, &ui.state.org.detail_message())).into_any_element(),
            Some(detail) => match &*detail {
                Detail::Ticket(ticket) => self.draw_ticket(ui, &detail, ticket, window, cx),
                Detail::Artifact { kind, timeline, .. } => {
                    let json = self.patches.json(&detail);
                    column(8.)
                        .w_full()
                        .child(note(ui, "kind", show(ui, kind)))
                        .child(code_lines(ui, &self.heights.within(&self.drawer), "json", json))
                        .child(self.draw_timeline(ui, &detail, timeline.len()))
                        .into_any_element()
                }
            },
        };
        let controller = ui.controller.clone();
        column(8.)
            .id("detail")
            .role(Role::Complementary)
            .aria_label(ui.text_with("orgDetailLabel", &[("id", &id)]))
            .h_full()
            .map(|detail| if is_wide { detail.flex_none().w(relative(PART)).max_w(px(WIDTH)).pl(px(8.)).border_l_1() } else { detail.flex_1() })
            .border_color(edge(ui))
            .py(px(8.))
            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    cx.stop_propagation();
                    controller.close_org_artifact();
                }
            })
            .child(bar)
            .child(self.drawer.area(ui, "detail-parts").w_full().flex_1().min_h_0().child(div().w_full().pr(px(8.)).child(content)))
    }

    fn draw_timeline(&self, ui: &Ui, detail: &Arc<Detail>, count: usize) -> impl IntoElement + use<> {
        let of = detail.clone();
        section("timeline", ui.text("orgTimeline")).child(lines(ui, &self.heights.within(&self.drawer), "events", count, move |index, _| {
            let events = match &*of {
                Detail::Ticket(ticket) => &ticket.timeline,
                Detail::Artifact { timeline, .. } => timeline,
            };
            events[index].clone().into()
        }))
    }

    fn draw_ticket(&mut self, ui: &Ui, detail: &Arc<Detail>, ticket: &Ticket, window: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
        let meta = line()
            .child(chip(ui, "state", show(ui, &ticket.state)))
            .child(marked(ui, chip(ui, "priority", ticket.priority.name()), ticket.priority.tone()))
            .child(hint(marked(ui, chip(ui, "risk", ticket.risk.name()), ticket.risk.tone()), show(ui, &ticket.risk.label())))
            .child(chip(ui, "type", ticket.kind.clone()))
            .child(note(ui, "assignee", show(ui, &ticket.assignee)))
            .children(ticket.epic_id.as_ref().map(|epic| mono(ui, "epic", epic.clone()).text_color(ui.muted())));
        let links = (!ticket.links.is_empty()).then(|| line().children(ticket.links.iter().enumerate().map(|(index, id)| open_link(ui, ("link", index), id))));
        let actions = draw_actions(ui, ticket);
        let comment = self.draw_comment(ui, &ticket.id, window, cx);
        let criteria = section("criteria", ui.text("orgAcceptance"))
            .children(ticket.criteria.iter().enumerate().map(|(index, criterion)| draw_criterion(ui, index, criterion)))
            .when(ticket.criteria.is_empty(), |part| part.child(none(ui)));
        let change = draw_change(ui, &mut self.patches, detail, ticket);
        let history = ticket.history.as_ref().map(|history| self.patches.draw_history(ui, &self.heights.within(&self.drawer), &ticket.id, history));
        let ledger = section("ledger", ui.text("orgTabLedger"));
        let ledger = if ticket.ledger.is_empty() {
            ledger.child(none(ui))
        } else {
            let of = detail.clone();
            ledger.child(lines(ui, &self.heights.within(&self.drawer), "spent", ticket.ledger.len(), move |index, ui| match &*of {
                Detail::Ticket(ticket) => show(ui, &ticket.ledger[index]),
                Detail::Artifact { .. } => SharedString::default(),
            }))
        };
        let handoffs = (!ticket.handoffs.is_empty()).then(|| {
            let handoffs = ticket.handoffs.iter().enumerate().map(|(index, handoff)| text(("handoff", index), handoff.clone()));
            section("handoffs", ui.text("orgHandoffs")).children(handoffs)
        });
        let memos = (!ticket.memos.is_empty()).then(|| {
            let memo = ticket.memos.iter().enumerate().map(|(index, memo)| {
                div()
                    .id(("memo", index))
                    .w_full()
                    .child(mono(ui, "head", memo.head.clone()).text_color(ui.muted()))
                    .child(text("subject", memo.subject.clone()))
                    .child(text("body", memo.body.clone()))
            });
            section("memos", ui.text("orgMemos")).children(memo)
        });
        column(8.)
            .w_full()
            .child(heading("title", ticket.title.clone(), 3).text_size(px(SIZE * 1.1)))
            .child(meta)
            .when(!ticket.description.is_empty(), |page| page.child(text("description", ticket.description.clone())))
            .children(ticket.scope.as_ref().map(|scope| mono(ui, "scope", show(ui, scope)).text_color(ui.muted())))
            .children(links)
            .child(actions)
            .child(comment)
            .child(criteria)
            .child(change)
            .children(history)
            .child(draw_reports(ui, "reviews", "orgReviews", Some("orgStaleReviewHint"), &ticket.reviews))
            .child(draw_reports(ui, "tests", "orgTestReports", None, &ticket.tests))
            .child(ledger)
            .children(handoffs)
            .children(memos)
            .child(self.draw_timeline(ui, detail, ticket.timeline.len()))
            .into_any_element()
    }

    fn draw_comment(&mut self, ui: &Ui, ticket: &str, window: &mut Window, cx: &mut Context<KnoxView>) -> Div {
        let id = FieldId::Comment(ticket.to_owned());
        let name = ui.text("orgCommentPlaceholder");
        let shown = Shown { options: FieldOptions::lines(name.clone(), (2, 8)), placeholder: name.clone(), name, value: None };
        let field = self.fields.draw(ui, &id, shown, window, cx);
        let send = button(ui, "comment", Look::Plain).label(ui.text("orgComment")).disabled(ui.state.org.is_busy);
        let send = send.on_click(ui.change(move |view, _, cx| view.send_department_text(&id, cx)));
        row(6.).items_start().w_full().child(div().flex_1().min_w_0().child(field)).child(send)
    }
}

fn none(ui: &Ui) -> impl IntoElement + use<> {
    note(ui, "none", ui.text("orgNone"))
}

/// What the user can do with the ticket: only the moves that the core offers.
fn draw_actions(ui: &Ui, ticket: &Ticket) -> Div {
    let is_busy = ui.state.org.is_busy;
    let moves = ticket.moves.iter().enumerate().map(|(index, shown)| press_button(ui, index, shown));
    let more = (!ticket.more_moves.is_empty()).then(|| {
        let name = ui.text("orgMoveTo");
        let states = ticket.more_moves.iter().enumerate().map(|(index, (state, _))| (Some(index), show(ui, state)));
        let actions: Vec<_> = ticket.more_moves.iter().map(|(_, action)| action.clone()).collect();
        let choices = std::iter::once((None, name.clone())).chain(states).collect();
        let choose = ui.controller.clone();
        let list = select(ui, "move", name, choices, &None, move |index: Option<usize>, _, _| {
            if let Some(index) = index {
                choose.press_org_button(Press::Act(actions[index].clone()));
            }
        });
        select_box(ui, 3., list.disabled(is_busy))
    });
    let priorities = Priority::ALL.map(|priority| (priority, priority.name().into())).to_vec();
    let actions = Priority::ALL.map(|priority| (priority, ticket.prioritise(priority)));
    let choose = ui.controller.clone();
    let priority = select(ui, "set-priority", ui.text("orgPriority"), priorities, &ticket.priority, move |priority, _, _| {
        if let Some((_, action)) = actions.iter().find(|(of, _)| *of == priority) {
            choose.press_org_button(Press::Act(action.clone()));
        }
    });
    line().children(moves).children(more).child(select_box(ui, 3., priority.disabled(is_busy)))
}

fn draw_criterion(ui: &Ui, index: usize, criterion: &Criterion) -> impl IntoElement + use<> {
    let (key, mark) = if criterion.is_met { ("orgCriterionMet", Icon::CheckSquare) } else { ("orgCriterionOpen", Icon::Square) };
    let color = if criterion.is_met { tone_color(ui, Tone::Green) } else { None }.unwrap_or(ui.foreground());
    line()
        .id(("criterion", index))
        .role(Role::ListItem)
        .aria_label(criterion.text.clone())
        .child(div().id("mark").role(Role::Image).aria_label(ui.text(key)).flex_none().child(mark.draw(12., color)))
        .child(text("text", criterion.text.clone()))
        .children(criterion.evidence.as_ref().map(|evidence| hint(chip(ui, "evidence", evidence.clone()), ui.text("orgEvidence"))))
}

fn draw_reports(ui: &Ui, id: &'static str, title: &str, stale_hint: Option<&str>, reports: &[Report]) -> impl IntoElement + use<> {
    let report = |(index, report): (usize, &Report)| {
        let stale = report.is_stale.then(|| {
            let chip = chip(ui, "stale", ui.text("orgStaleReview"));
            if let Some(key) = stale_hint { hint(chip, ui.text(key)) } else { chip }
        });
        let head = line()
            .child(name(ui, "id", report.id.clone()))
            .child(mono(ui, "seat", report.seat.clone()))
            .children(report.verdict.as_ref().map(|verdict| chip(ui, "verdict", show(ui, verdict))))
            .children(stale)
            .children(report.at.as_ref().map(|at| note(ui, "at", at.clone())));
        let line = |(index, (words, tone)): (usize, &(Text, Tone))| {
            let line = text(("line", index), show(ui, words));
            if *tone == Tone::Red { line.text_color(ui.error()) } else { line }
        };
        column(4.)
            .id(("report", index))
            .role(Role::Group)
            .aria_label(report.id.clone())
            .w_full()
            .py(px(4.))
            .border_t_1()
            .border_color(edge(ui))
            .when(report.is_stale, |report| report.opacity(0.7))
            .child(head)
            .child(column(0.).children(report.lines.iter().enumerate().map(line)))
            .children(report.note.as_ref().map(|words| note(ui, "note", show(ui, words))))
    };
    section(id, ui.text(title)).children(reports.iter().enumerate().map(report)).when(reports.is_empty(), |part| part.child(none(ui)))
}
