// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A ticket with all that belongs to it, or another artifact (`widget/org/detail.ts`, ORG-044). The moves are those that the
//! core offers (`ceoTransitions`).

use std::sync::Arc;

use knox_types::protocol::org::*;
use knox_util::js;

use super::board::assigned;
use super::inbox::OrgButton;
use super::ledger::spent;
use super::{Look, Priority, Risk, format_cost, format_duration, format_time};
use crate::text::{Text, Tone};

/// Of the hash of a head.
const SHORT_HASH: usize = 12;
/// The files of a patch are open when there are no more.
const OPEN_FILES: usize = 3;
/// Moves with a button of their own. The others are in a list.
const MAIN_MOVES: [(&str, &str); 3] = [("cancelled", "orgMoveTo_cancelled"), ("done", "orgMoveTo_done"), ("ready", "orgMoveTo_ready")];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatchLineKind {
    Added,
    Removed,
    Context,
    /// `@@ -1 +1,2 @@`
    Hunk,
    /// What git says of the file.
    Meta,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchLine {
    pub kind: PatchLineKind,
    pub text: String,
}

/// What a reviewer says about a file, below its diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineFinding {
    /// `tech-lead L2`
    pub author: String,
    pub severity: String,
    pub message: String,
    pub tone: Tone,
    /// The review read an earlier head.
    pub is_stale: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PatchFile {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
    pub lines: Vec<PatchLine>,
    pub findings: Vec<InlineFinding>,
}

/// The files of a patch of git.
fn split_patch(patch: &str) -> Vec<PatchFile> {
    let mut files: Vec<PatchFile> = Vec::new();
    for line in patch.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)) {
        if let Some(head) = re!(r"^diff --git a/(.+?) b/(.+)$").captures(line) {
            files.push(PatchFile { path: head[2].into(), ..PatchFile::default() });
            continue;
        }
        let Some(file) = files.last_mut().filter(|_| !line.is_empty()) else { continue };
        let kind = if line.starts_with("@@") {
            PatchLineKind::Hunk
        } else if re!(r"^(\+\+\+|---|(index|new file|deleted file|similarity|rename|old mode|new mode|Binary files)\b)").is_match(line) {
            PatchLineKind::Meta
        } else if line.starts_with('+') {
            file.additions += 1;
            PatchLineKind::Added
        } else if line.starts_with('-') {
            file.deletions += 1;
            PatchLineKind::Removed
        } else {
            PatchLineKind::Context
        };
        file.lines.push(PatchLine { kind, text: line.into() });
    }
    files
}

fn severity_tone(severity: &str) -> Tone {
    if severity == "blocker" { Tone::Red } else { Tone::Muted }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Criterion {
    /// `ac-1: the flag works`
    pub text: String,
    pub is_met: bool,
    pub evidence: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub id: String,
    pub state: Text,
    pub branch: String,
    /// What the reviews are bound to.
    pub hash: String,
    /// `build npm test: pass`, and whether it passed. Not verified when there are none.
    pub checks: Vec<(Text, bool)>,
    /// `None` when the patch is missing, or is not the one that was reviewed.
    pub files: Option<Vec<PatchFile>>,
    /// Only the start of the patch shows.
    pub is_truncated: bool,
}

impl Change {
    fn new(change: OrgChangeRequestView, reviews: &[OrgReviewView]) -> Self {
        let mut files = change.patch.filter(|patch| !patch.is_empty()).map(|patch| split_patch(&patch));
        for file in files.iter_mut().flatten() {
            for review in reviews {
                file.findings.extend(review.findings.iter().filter(|finding| finding.file == file.path).map(|finding| InlineFinding {
                    author: finding.line.map_or(review.reviewer.clone(), |line| format!("{} L{line}", review.reviewer)),
                    severity: finding.severity.clone(),
                    message: finding.message.clone(),
                    tone: severity_tone(&finding.severity),
                    is_stale: !review.current,
                }));
            }
        }
        let check = |run: OrgOracleRun| {
            let name = run.command.filter(|command| !command.is_empty()).map_or(run.kind.clone(), |command| format!("{} {command}", run.kind));
            (Text::Joined(": ", vec![name.into(), Text::key(result_key(run.passed))]), run.passed)
        };
        Self {
            id: change.id,
            state: Text::of("orgCrState_", &change.state),
            branch: change.branch,
            hash: change.head_diff_hash,
            checks: change.oracles.into_iter().map(check).collect(),
            files,
            is_truncated: change.patch_truncated == Some(true),
        }
    }

    pub fn short_hash(&self) -> &str {
        js::truncate(&self.hash, SHORT_HASH)
    }

    /// Files are open at first when there are few.
    pub fn opens_files(&self) -> bool {
        self.files.as_ref().is_some_and(|files| files.len() <= OPEN_FILES)
    }
}

pub fn result_key(passed: bool) -> &'static str {
    if passed { "orgPass" } else { "orgFail" }
}

/// Two rounds to compare; 0 is where the ticket started (ORG-194).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rounds {
    pub from: u32,
    pub to: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Round {
    pub title: Text,
    pub seat: String,
    /// Whether its check passed.
    pub passed: Option<bool>,
    /// The seat began again from the start.
    pub is_new_attempt: bool,
    pub reviews: Vec<String>,
    /// `2 file(s) · 2026-01-05 16:30`
    pub detail: Text,
    /// The diffs that can be shown, with the texts of their buttons.
    pub diffs: Vec<(Text, Rounds)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Landing {
    pub state: Text,
    /// The change request and its checkpoint.
    pub ids: String,
    pub detail: Text,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    pub rounds: Vec<Round>,
    pub landing: Option<Landing>,
}

fn round_diff(rounds: Rounds) -> (Text, Rounds) {
    let label = if rounds.from == 0 { Text::key("orgDiffBase") } else { Text::with("orgDiffRounds", &[("from", &rounds.from), ("to", &rounds.to)]) };
    (label, rounds)
}

impl From<OrgTicketHistory> for History {
    fn from(history: OrgTicketHistory) -> Self {
        let before: Vec<Option<u32>> = std::iter::once(None).chain(history.rounds.iter().map(|round| Some(round.n))).collect();
        let round = |(round, before): (OrgRound, Option<u32>)| Round {
            title: Text::with("orgRound", &[("n", &round.n)]),
            seat: round.seat,
            passed: round.passed,
            is_new_attempt: round.attempt.is_some_and(|attempt| attempt > 0),
            reviews: round.reviews,
            detail: Text::line([Text::with("orgFiles", &[("count", &round.files)]), format_time(round.at).into()]),
            diffs: before.into_iter().chain([0]).map(|from| round_diff(Rounds { from, to: round.n })).collect(),
        };
        let landing = history.landing.map(|landing| {
            let state = if matches!(landing.status.as_str(), "reverted" | "off_tree") { &landing.status } else { "live" };
            let memory = Text::with("orgLandingMemory", &[("cited", &landing.cited), ("learned", &landing.learned)]);
            let recipe = landing.recipe.filter(|recipe| !recipe.is_empty());
            let recipe = recipe.map(|recipe| Text::key(if recipe == "replayed" { "orgRecipe_replayed" } else { "orgRecipe_captured" }));
            Landing {
                state: Text::of("orgLanding_", state),
                ids: format!("{} · {}", landing.change_request_id, landing.checkpoint_id),
                detail: Text::line([format_time(landing.at).into(), memory].into_iter().chain(recipe)),
                reason: landing.reason.filter(|reason| !reason.is_empty()),
            }
        });
        Self { rounds: history.rounds.into_iter().zip(before).map(round).collect(), landing }
    }
}

/// The diff between two rounds that is open below the history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundDiff {
    pub(crate) ticket_id: String,
    pub(crate) rounds: Rounds,
    /// The diff, why there is none, or that it loads.
    pub body: Text,
    pub is_truncated: bool,
}

impl RoundDiff {
    pub(crate) fn new(ticket_id: &str, rounds: Rounds) -> Self {
        Self { ticket_id: ticket_id.into(), rounds, body: Text::key("orgLoading"), is_truncated: false }
    }

    pub(crate) fn show(&mut self, answer: OrgTicketDiff) {
        let text = answer.error.or(answer.diff).filter(|text| !text.is_empty());
        (self.body, self.is_truncated) = (text.map_or(Text::key("orgNoDifference"), Text::Plain), answer.truncated == Some(true));
    }

    pub fn title(&self) -> Text {
        if self.rounds.from == 0 { Text::with("orgDiffBaseTitle", &[("to", &self.rounds.to)]) } else { round_diff(self.rounds).0 }
    }
}

/// A review or a test report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub id: String,
    pub seat: String,
    /// What a review decided.
    pub verdict: Option<Text>,
    /// It read an earlier head, and does not count for the current one.
    pub is_stale: bool,
    /// When a review was written.
    pub at: Option<String>,
    /// Findings, or commands that ran.
    pub lines: Vec<(Text, Tone)>,
    /// The tests that were added.
    pub note: Option<Text>,
}

impl From<OrgReviewView> for Report {
    fn from(review: OrgReviewView) -> Self {
        let finding = |finding: OrgFinding| {
            let line = finding.line.map(|line| format!(":{line}")).unwrap_or_default();
            (Text::Plain(format!("{} {}{line}: {}", finding.severity, finding.file, finding.message)), severity_tone(&finding.severity))
        };
        Self {
            id: review.id,
            seat: review.reviewer,
            verdict: Some(Text::of("orgVerdict_", &review.verdict)),
            is_stale: !review.current,
            at: Some(format_time(review.created_at)),
            lines: review.findings.into_iter().map(finding).collect(),
            note: None,
        }
    }
}

impl From<OrgTestReportView> for Report {
    fn from(report: OrgTestReportView) -> Self {
        let run = |run: OrgTestRun| {
            let duration = run.duration_ms.map(|ms| format_duration(ms).into());
            let line = Text::line([Text::key(result_key(run.passed)), run.command.into()].into_iter().chain(duration));
            (line, if run.passed { Tone::Muted } else { Tone::Red })
        };
        Self {
            id: report.id,
            seat: report.seat,
            verdict: None,
            is_stale: !report.current,
            at: None,
            lines: report.runs.into_iter().map(run).collect(),
            note: (!report.new_tests.is_empty()).then(|| Text::with("orgNewTests", &[("files", &report.new_tests.join(", "))])),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Memo {
    /// `ME-1 · qa · 2026-01-05 16:30`
    pub head: String,
    pub subject: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ticket {
    pub id: String,
    pub title: String,
    pub state: Text,
    pub priority: Priority,
    pub risk: Risk,
    pub kind: String,
    pub assignee: Text,
    pub epic_id: Option<String>,
    pub description: String,
    pub scope: Option<Text>,
    /// The tickets that this one needs, or waits for. Each can be opened.
    pub links: Vec<String>,
    /// Accept, and the moves with a button of their own.
    pub moves: Vec<OrgButton>,
    /// The moves in the list.
    pub more_moves: Vec<(Text, OrgCeoAction)>,
    pub criteria: Vec<Criterion>,
    pub change: Option<Change>,
    pub history: Option<History>,
    pub reviews: Vec<Report>,
    pub tests: Vec<Report>,
    pub ledger: Vec<Text>,
    pub handoffs: Vec<String>,
    pub memos: Vec<Memo>,
    pub timeline: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Detail {
    Ticket(Box<Ticket>),
    /// A design, a decision or another artifact, as it is stored.
    Artifact {
        kind: Text,
        json: String,
        timeline: Vec<String>,
    },
}

fn event_line(event: &OrgTimelineEntry, names_id: bool) -> String {
    let what = if names_id { format!("{} {}", event.id, event.op) } else { event.op.clone() };
    let reason = event.reason.as_deref().filter(|reason| !reason.is_empty()).map(|reason| format!(" · {reason}")).unwrap_or_default();
    format!("{} · {} · {what}{reason}", format_time(event.at), event.actor)
}

impl Detail {
    pub(crate) fn new(detail: OrgArtifactDetail) -> Arc<Self> {
        Arc::new(match detail {
            OrgArtifactDetail::Ticket(ticket) => Self::Ticket(Box::new(Ticket::from(*ticket))),
            OrgArtifactDetail::Artifact(artifact) => Self::Artifact {
                kind: Text::with("orgArtifactKind", &[("kind", &artifact.artifact_kind)]),
                json: js::stringify_pretty(&artifact.row).unwrap_or_else(|_| artifact.row.to_string()),
                timeline: artifact.timeline.iter().map(|event| event_line(event, false)).collect(),
            },
        })
    }
}

impl From<OrgTicketDetail> for Ticket {
    fn from(detail: OrgTicketDetail) -> Self {
        let ticket = detail.ticket;
        let id = ticket.id;
        let to = |state: &str| OrgCeoAction::Transition { ticket_id: id.clone(), to: state.into(), reason: None };
        let mut moves = Vec::new();
        if ticket.state == "landed" {
            moves.push(OrgButton::primary(Text::key("orgCeoAccept"), OrgCeoAction::Accept { ticket_id: id.clone() }));
        }
        let mut more_moves = Vec::new();
        for state in &detail.ceo_transitions {
            match MAIN_MOVES.iter().find(|(main, _)| main == state) {
                Some((main, key)) => {
                    moves.push(if *main == "cancelled" {
                        OrgButton { look: Look::Danger, ..OrgButton::act(Text::key(key), OrgCeoAction::Cancel { ticket_id: id.clone(), reason: None }) }
                    } else {
                        OrgButton::act(Text::key(key), to(main))
                    });
                }
                None => more_moves.push((Text::of("orgState_", state), to(state))),
            }
        }
        let criterion = |criterion: OrgAcceptance| Criterion {
            text: format!("{}: {}", criterion.id, criterion.text),
            is_met: criterion.met,
            evidence: criterion.evidence.filter(|evidence| !evidence.is_empty()),
        };
        let ledger = |row: &OrgLedgerRow| {
            let steps = Text::Joined(" ", vec![row.steps.to_string().into(), Text::key("orgSteps")]);
            let oracle = row.oracle.as_deref().filter(|oracle| !oracle.is_empty()).map(|oracle| Text::of("orgLedgerOracle_", oracle));
            let start = [format_time(row.at).into(), row.seat.as_str().into(), row.model.as_str().into(), spent(row)];
            let cost = row.cost_usd.map(|cost| format_cost(cost).into());
            Text::line(start.into_iter().chain(cost).chain([steps]).chain(oracle))
        };
        let handoff = |handoff: OrgHandoffView| {
            let to = handoff.to.filter(|to| !to.is_empty()).map(|to| format!(" → {to}")).unwrap_or_default();
            format!("{} · {}{to} ({}): {}", handoff.id, handoff.from, handoff.reason, handoff.next_step)
        };
        let memo = |memo: OrgMemoView| Memo {
            head: format!("{} · {} · {}", memo.id, memo.from, format_time(memo.created_at)),
            subject: memo.subject,
            body: memo.body,
        };
        Self {
            title: ticket.title,
            state: Text::of("orgState_", &ticket.state),
            priority: Priority::from(ticket.priority.as_str()),
            risk: Risk::from(ticket.risk.as_str()),
            kind: ticket.kind,
            assignee: assigned(ticket.assignee.as_ref().filter(|seat| !seat.is_empty())),
            epic_id: ticket.epic_id.filter(|epic| !epic.is_empty()),
            description: ticket.description,
            scope: (!ticket.scope.is_empty()).then(|| Text::with("orgScope", &[("paths", &ticket.scope.join(", "))])),
            links: ticket.deps.into_iter().chain(ticket.blocked_by.unwrap_or_default()).collect(),
            moves,
            more_moves,
            criteria: ticket.acceptance.into_iter().map(criterion).collect(),
            change: detail.change_request.map(|change| Change::new(change, &detail.reviews)),
            history: detail.history.map(History::from),
            reviews: detail.reviews.into_iter().map(Report::from).collect(),
            tests: detail.test_reports.into_iter().map(Report::from).collect(),
            ledger: detail.ledger.iter().map(ledger).collect(),
            handoffs: detail.handoffs.into_iter().map(handoff).collect(),
            memos: detail.memos.into_iter().map(memo).collect(),
            timeline: detail.timeline.iter().map(|event| event_line(event, true)).collect(),
            id,
        }
    }
}

impl Ticket {
    /// The choice in the list of priorities.
    pub fn prioritise(&self, priority: Priority) -> OrgCeoAction {
        OrgCeoAction::Reprioritise { ticket_id: self.id.clone(), priority: priority.name().into() }
    }

    /// Nothing is sent without words.
    pub fn comment(&self, text: &str) -> Option<OrgCeoAction> {
        let body = js::trim(text);
        (!body.is_empty()).then(|| OrgCeoAction::Comment { id: self.id.clone(), body: body.into() })
    }
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;
    use serde_json::{Value, json};

    use super::super::inbox::Press;
    use super::*;
    use crate::text::assert_translated;

    fn english(text: &Text) -> String {
        text.show(Language::English)
    }

    fn ticket(change: impl FnOnce(&mut Value)) -> Ticket {
        let patch = "diff --git a/src/cli/main.ts b/src/cli/main.ts\n--- a/src/cli/main.ts\n+++ b/src/cli/main.ts\n@@ -1 +1,2 @@\n const a = 1;\n+const verbose = true;\n";
        let acceptance =
            json!([{ "id": "ac-1", "text": "flag works", "met": true, "evidence": "test cli.test.ts: pass" }, { "id": "ac-2", "text": "docs", "met": false }]);
        let finding = json!({ "file": "src/cli/main.ts", "line": 2, "severity": "major", "message": "name it verbose" });
        let mut detail = json!({
            "ticket": { "id": "KX-1", "title": "Add --verbose flag", "type": "feature", "state": "landed", "priority": "P1", "risk": "L1", "assignee": "engineer-1",
                "epicId": "EP-1", "description": "Print more.", "scope": ["src/cli/**"], "deps": ["KX-7"], "blockedBy": ["KX-8"], "acceptance": acceptance },
            "ceoTransitions": ["cancelled"],
            "timeline": [{ "seq": 1, "at": 0, "actor": "product-manager", "kind": "ticket", "id": "KX-1", "op": "put", "reason": "created" }],
            "changeRequest": { "id": "CR-1", "branch": "knox/kx-1-flag", "state": "landed", "headDiffHash": "a".repeat(64), "oracles": [{ "kind": "build", "passed": true, "command": "npm test" }], "patch": patch },
            "reviews": [{ "id": "RV-1", "reviewer": "tech-lead", "verdict": "request_changes", "current": false, "findings": [finding] }],
            "testReports": [{ "id": "TR-1", "seat": "qa", "current": true, "runs": [{ "command": "npm test", "passed": true, "durationMs": 65_000 }], "newTests": ["src/cli/main.test.ts"] }],
            "ledger": [{ "id": "LG-1", "seat": "engineer-1", "model": "m", "tokensIn": 100, "tokensOut": 50, "costUsd": 0.001, "steps": 3, "oracle": "pass" }],
            "handoffs": [{ "id": "HO-1", "from": "engineer-1", "to": "engineer-2", "reason": "budget", "nextStep": "add the docs" }],
        });
        change(&mut detail);
        Ticket::from(serde_json::from_value::<OrgTicketDetail>(detail).unwrap())
    }

    /// The files are those of 2.x (`fixtures/org_patches.json`).
    #[test]
    fn patches_as_in_2x() {
        let cases: Vec<(String, Value)> = serde_json::from_str(include_str!("../../fixtures/org_patches.json")).unwrap();
        for (patch, expected) in cases {
            let kind = |kind| match kind {
                PatchLineKind::Added => "add",
                PatchLineKind::Removed => "del",
                PatchLineKind::Context => "ctx",
                PatchLineKind::Hunk => "hunk",
                PatchLineKind::Meta => "meta",
            };
            let line = |line: &PatchLine| json!({ "kind": kind(line.kind), "text": line.text });
            let file = |file: &PatchFile| json!({ "path": file.path, "additions": file.additions, "deletions": file.deletions, "lines": file.lines.iter().map(line).collect::<Vec<_>>() });
            assert_eq!(split_patch(&patch).iter().map(file).collect::<Value>(), expected, "{patch}");
        }
    }

    #[test]
    fn a_ticket_has_what_belongs_to_it() {
        let ticket = ticket(|_| {});
        assert_eq!((ticket.links.as_slice(), english(ticket.scope.as_ref().unwrap())), (&["KX-7".into(), "KX-8".into()][..], "Scope: src/cli/**".into()));
        assert_eq!(ticket.criteria[0], Criterion { text: "ac-1: flag works".into(), is_met: true, evidence: Some("test cli.test.ts: pass".into()) });
        assert!(!ticket.criteria[1].is_met);
        let change = ticket.change.as_ref().unwrap();
        assert_eq!((change.short_hash(), english(&change.checks[0].0), change.opens_files()), ("aaaaaaaaaaaa", "build npm test: pass".into(), true));
        let file = &change.files.as_ref().unwrap()[0];
        assert_eq!((file.path.as_str(), file.additions, file.deletions), ("src/cli/main.ts", 1, 0));
        let expected =
            InlineFinding { author: "tech-lead L2".into(), severity: "major".into(), message: "name it verbose".into(), tone: Tone::Muted, is_stale: true };
        assert_eq!(file.findings, [expected]);
        let review = &ticket.reviews[0];
        assert!(review.is_stale && !ticket.tests[0].is_stale);
        assert_eq!(
            (english(review.verdict.as_ref().unwrap()), english(&review.lines[0].0)),
            ("Changes requested".into(), "major src/cli/main.ts:2: name it verbose".into())
        );
        assert_eq!(
            (english(&ticket.tests[0].lines[0].0), english(ticket.tests[0].note.as_ref().unwrap())),
            ("pass · npm test · 1m 5s".into(), "New tests: src/cli/main.test.ts".into())
        );
        assert_eq!(english(&ticket.ledger[0]), " · engineer-1 · m · 150 · <$0.01 · 3 steps · green");
        assert_eq!(ticket.handoffs, ["HO-1 · engineer-1 → engineer-2 (budget): add the docs"]);
        assert_eq!(ticket.timeline, [" · product-manager · KX-1 put · created"]);
    }

    /// Contract I-2: the page offers what the core offered.
    #[test]
    fn only_the_moves_of_the_core_show() {
        let actions = |ticket: &Ticket| ticket.moves.iter().map(|button| button.press.clone()).collect::<Vec<_>>();
        let id = || "KX-1".to_string();
        let cancel = Press::Act(OrgCeoAction::Cancel { ticket_id: id(), reason: None });
        let landed = ticket(|_| {});
        assert_eq!(actions(&landed), [Press::Act(OrgCeoAction::Accept { ticket_id: id() }), cancel]);
        assert_eq!(landed.moves.iter().map(|button| button.look).collect::<Vec<_>>(), [Look::Primary, Look::Danger]);
        let ready = ticket(|detail| {
            detail["ticket"]["state"] = json!("blocked");
            detail["ceoTransitions"] = json!(["escalated", "ready"]);
        });
        let to = |to: &str| OrgCeoAction::Transition { ticket_id: id(), to: to.into(), reason: None };
        assert_eq!((actions(&ready), &ready.more_moves), (vec![Press::Act(to("ready"))], &vec![(Text::key("orgState_escalated"), to("escalated"))]));
        assert_eq!(ready.prioritise(Priority::P0), OrgCeoAction::Reprioritise { ticket_id: id(), priority: "P0".into() });
        assert_eq!((ready.comment(" \n"), ready.comment(" go ")), (None, Some(OrgCeoAction::Comment { id: id(), body: "go".into() })));
        assert_translated(MAIN_MOVES.map(|(_, key)| key));
    }

    #[test]
    fn a_change_without_its_patch_says_so() {
        let ticket = ticket(|detail| (detail["changeRequest"]["patch"], detail["changeRequest"]["oracles"]) = (Value::Null, json!([])));
        let change = ticket.change.unwrap();
        assert!(change.files.is_none() && !change.opens_files() && change.checks.is_empty());
    }

    /// ORG-194.
    #[test]
    fn the_history_compares_rounds() {
        let landing = json!({ "changeRequestId": "CR-1", "checkpointId": "cp_1", "status": "reverted", "reason": "reverted by INC-1", "cited": 1, "learned": 2, "recipe": "captured" });
        let rounds = json!([{ "n": 1, "seat": "engineer-1", "files": 1, "passed": false }, { "n": 2, "seat": "engineer-1", "files": 2, "passed": true, "attempt": 2, "reviews": ["RV-1 approve"] }]);
        let ticket = ticket(|detail| detail["history"] = json!({ "rounds": rounds, "landing": landing }));
        let history = ticket.history.unwrap();
        let diffs = |round: usize| history.rounds[round].diffs.iter().map(|(label, rounds)| (english(label), rounds.from, rounds.to)).collect::<Vec<_>>();
        assert_eq!(diffs(0), [("From the start".into(), 0, 1)]);
        assert_eq!(diffs(1), [("Round 1 to 2".into(), 1, 2), ("From the start".into(), 0, 2)]);
        assert_eq!([history.rounds[0].is_new_attempt, history.rounds[1].is_new_attempt], [false, true]);
        let landing = history.landing.unwrap();
        assert_eq!((english(&landing.state), landing.ids.as_str(), landing.reason.as_deref()), ("Reverted".into(), "CR-1 · cp_1", Some("reverted by INC-1")));
        assert_eq!(english(&landing.detail), " · memories used: 1, kept: 2 · recipe captured");

        let mut diff = RoundDiff::new("KX-1", Rounds { from: 0, to: 2 });
        assert_eq!((english(&diff.title()), english(&diff.body)), ("Start to round 2".into(), "Loading…".into()));
        diff.show(OrgTicketDiff { diff: Some(String::new()), ..OrgTicketDiff::default() });
        assert_eq!(diff.body, Text::key("orgNoDifference"));
        diff.show(OrgTicketDiff { diff: Some("+second\n".into()), truncated: Some(true), error: None });
        assert_eq!((&diff.body, diff.is_truncated), (&Text::from("+second\n"), true));
        diff.show(OrgTicketDiff { error: Some("no such round".into()), ..OrgTicketDiff::default() });
        assert_eq!(diff.body, "no such round".into());
        for (prefix, values) in [
            ("orgCrState_", "open changes_requested approved queued landed bounced abandoned"),
            ("orgVerdict_", "approve request_changes comment"),
            ("orgLanding_", "live reverted off_tree"),
            ("orgLedgerOracle_", "pass fail unverified"),
        ] {
            assert!(values.split(' ').all(|value| matches!(Text::of(prefix, value), Text::Key(..))), "{prefix}");
        }
    }

    #[test]
    fn other_artifacts_show_as_they_are_stored() {
        let artifact = json!({ "kind": "artifact", "artifactKind": "rfc", "id": "RFC-1", "row": { "id": "RFC-1" }, "timeline": [{ "at": 0, "actor": "architect", "id": "RFC-1", "op": "put" }] });
        let detail = Detail::new(serde_json::from_value(artifact).unwrap());
        let expected = Detail::Artifact {
            kind: Text::with("orgArtifactKind", &[("kind", &"rfc")]),
            json: "{\n  \"id\": \"RFC-1\"\n}".into(),
            timeline: vec![" · architect · put".into()],
        };
        assert_eq!(*detail, expected);
    }
}
