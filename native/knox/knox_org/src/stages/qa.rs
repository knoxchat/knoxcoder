// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! QA proves that the approved head works (`stages/qa.ts`, ORG-028). The seat may add tests and nothing else, and then the new head goes
//! back to the review, because an approval never covers code that nobody read. Code runs the tests and writes the report. The seat can
//! reject what the tests passed, but its word never makes a red run green.

use crate::changes::NewHead;
use crate::crew::{Answer, Lane};
use crate::department::LOG;
use crate::outputs::{TestSummary, TestVerdict};
use crate::patch;
use crate::policy::WriteKind;
use crate::ports::VerifyPurpose;
use crate::session::Section;
use crate::store::By;
use crate::types::*;
use crate::workflow::{current_change_request, load_workflow_facts};
use anyhow::Result;
use indexmap::IndexSet;
use knox_util::js;

/// What the tests came to (`QaStageResult`).
#[derive(Clone, Debug)]
pub struct Tested {
    pub ticket: Ticket,
    pub report_id: Option<String>,
    /// Why the change goes back to its author, with the output of the tests.
    pub refused: Option<Section>,
    /// Why the stage came to nothing.
    pub problem: Option<String>,
}

fn is_test(path: &str) -> bool {
    WriteKind::of(path) == WriteKind::Tests
}

/// Why the seat rejects the change.
fn rejection(draft: &TestSummary) -> Option<Vec<String>> {
    if draft.verdict != TestVerdict::Reject {
        return None;
    }
    let cut = |text: &String| js::truncate(js::trim(text), 500).to_string();
    let mut reasons: Vec<String> = draft.reasons.iter().map(cut).filter(|reason| !reason.is_empty()).take(20).collect();
    if reasons.is_empty() {
        let summary = cut(&draft.summary);
        reasons.push(if summary.is_empty() { "QA rejected the change".into() } else { summary });
    }
    Some(reasons)
}

impl Lane<'_> {
    pub async fn qa(&self, ticket_id: &str) -> Result<Tested> {
        let mut ticket = self.ticket_in(ticket_id, &[TicketState::Approved, TicketState::Qa])?;
        let stuck = |ticket, problem: String| Ok(Tested { ticket, report_id: None, refused: None, problem: Some(problem) });
        let Some(change) = current_change_request(&self.store, ticket_id)? else { return stuck(ticket, "no change request".into()) };
        let Some(seat) = self.chart.pick_seat(&self.store, OrgRole::Qa, &[&change.author], &[])? else { return stuck(ticket, "no QA seat".into()) };
        let (seat, actor) = (seat.id(), self.actor(seat.id())?);
        if ticket.state == TicketState::Approved {
            ticket = self.advance(ticket_id, TicketState::Qa, &actor)?;
        }
        let tree = self.ports.trees.open(&ticket).await?;
        let files: Vec<String> = change.diffstat.iter().map(|(file, stat)| format!("{file} +{} -{}", stat.added, stat.removed)).collect();
        let bug = if ticket.kind == TicketType::Bug { "This is a bug fix: a test must reproduce the bug." } else { "" };
        let task = format!(
            "Test {ticket_id}. Check that tests prove each acceptance criterion; add or extend tests only where one is missing (test files only). Run them. {bug} Finish with your report."
        );
        let asked = self.crew.ask::<TestSummary>(seat, task, |request| {
            (request.ticket, request.tree) = (Some(ticket.clone()), Some(tree.clone()));
            request.sections = vec![Section::new(format!("Change under test: {}", change.id), files.join("\n"))];
        });
        let rejected = match asked.await? {
            Ok(Answer { draft, .. }) => rejection(&draft),
            Err(error) => {
                LOG.warn(format_args!("{ticket_id}: QA session failed ({error:#}); running the tests anyway"));
                None
            }
        };

        let now = self.ports.trees.capture(&tree).await?;
        if now.diff_hash != change.head_diff_hash {
            if now.files.is_empty() {
                return stuck(ticket, "QA took back the whole change".into());
            }
            let old = change.read_patch().unwrap_or_default();
            let (before, after) = (patch::sections(&old), patch::sections(&now.patch));
            let is_touched = |file: &&&str| before.get(*file) != after.get(*file) && !is_test(file);
            let touched: IndexSet<&str> = before.keys().chain(after.keys()).filter(is_touched).copied().collect();
            if !touched.is_empty() {
                // The policy lets no seat do this. If it happened, it goes no further.
                let touched: Vec<&str> = touched.into_iter().collect();
                return stuck(ticket, format!("QA changed non-test files: {}", touched.join(", ")));
            }
            let verified = self.ports.verifier.verify(&tree.target(VerifyPurpose::Worktree)).await?;
            self.crew.check_running()?;
            let head = NewHead {
                ticket: &ticket,
                author: &change.author,
                tree: &tree,
                change: &now,
                oracle: verified.oracle,
                actor: seat,
                recipe_id: None,
                attempt: None,
            };
            self.put_head(head).await?;
            let ticket = self.step(ticket_id, TicketState::InReview, &actor, "QA extended the tests; the new diff needs review")?;
            return Ok(Tested { ticket, report_id: None, refused: None, problem: None });
        }

        let run = self.ports.verifier.verify(&tree.target(VerifyPurpose::Tests)).await?;
        self.crew.check_running()?;
        let report = TestReport {
            schema_version: SCHEMA_VERSION,
            id: self.store.next_id(RowKind::TestReport)?,
            ticket_id: ticket_id.into(),
            change_request_id: Some(change.id.clone()),
            diff_hash: Some(change.head_diff_hash.clone()),
            seat: seat.into(),
            runs: run.oracle.zip(run.command).map(|(oracle, command)| TestRun { command, oracle, duration_ms: None }).into_iter().collect(),
            new_tests: change.diffstat.keys().filter(|file| is_test(file)).cloned().collect(),
            rejected,
            coverage_delta: None,
            created_at: self.store.now(),
        };
        let report = self.store.put(&report, By::because(seat, "test report"))?;
        let facts = load_workflow_facts(&self.store, ticket, &*self.env)?;
        if let Err(reason) = facts.tests_valid() {
            let ticket = self.step(ticket_id, TicketState::ChangesRequested, &actor, &reason)?;
            let words = report.rejected.as_ref().filter(|rejected| !rejected.is_empty()).map(|rejected| format!("QA: {}", rejected.join("\n")));
            let output: Vec<String> = words.into_iter().chain(Some(run.output).filter(|output| !output.is_empty())).collect();
            let body = format!("{reason}\n{}", output.join("\n"));
            let refused = Some(Section::new("QA rejected the change", js::trim(&body)));
            return Ok(Tested { ticket, report_id: Some(report.id), refused, problem: None });
        }
        let to = if facts.security_required { TicketState::SecurityReview } else { TicketState::Queued };
        let ticket = self.advance(ticket_id, to, &actor)?;
        Ok(Tested { ticket, report_id: Some(report.id), refused: None, problem: None })
    }
}
