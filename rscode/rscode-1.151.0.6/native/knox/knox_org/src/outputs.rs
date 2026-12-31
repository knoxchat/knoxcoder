// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a seat gives back (ORG-020): one JSON object of the kind that its task asks for, by default the one of its charter.
//!
//! An output is a proposal. Code makes records of it, and guards decide whether a state changes (contract I-2): that the tests
//! passed, that a review is about a diff or that a criterion is met is never taken from here.
//!
//! What surrounds the object is ignored, such as a fence or some words; the object itself is checked strictly.

use crate::shape::{self, List, Shape, defaulted, integer, line, list, object, one_of, optional, required, text, text_up_to};
use crate::types::{Finding, Priority, ReviewVerdict, Severity, TicketType, estimate_points, scope_path, seat_id};
use knox_util::js;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::LazyLock;

/// The kinds of output with their type, their shape and, for the prompt, a hint.
macro_rules! outputs {
    ($($name:ident($type:ty) = $text:literal, $shape:ident, $hint:literal;)*) => {
        crate::types::texts! {
            /// Those of the charters ([`crate::charter::CharterOutput`]) and those of single tasks (`SeatOutputName`).
            OutputKind { $($name = $text),* }
        }

        #[derive(Clone, Debug, PartialEq)]
        pub enum SeatOutput { $($name($type)),* }

        impl OutputKind {
            /// The shape in one line, for the prompt.
            pub fn hint(self) -> &'static str {
                match self { $(Self::$name => $hint),* }
            }

            fn shape(self) -> &'static Shape {
                match self { $(Self::$name => {
                    static SHAPE: LazyLock<Shape> = LazyLock::new($shape);
                    &SHAPE
                }),* }
            }

            fn read(self, value: Value) -> serde_json::Result<SeatOutput> {
                match self { $(Self::$name => serde_json::from_value(value).map(SeatOutput::$name)),* }
            }
        }
    };
}

outputs! {
    Summary(Summary) = "summary", summary, r#"{"summary": string}"#;
    StatusReport(StatusReport) = "status_report", status_report, r#"{"summary": string, "risks": string[], "asks": string[]}"#;
    Plan(Plan) = "plan", plan, r#"{"tickets": [{"title": string, "type": "feature"|"bug"|"chore"|"spike"|"test"|"docs"|"contract", "description": string, "acceptance": string[] (≥1, each checkable), "scope": string[] (workspace-relative globs, include test paths), "estimate"?: 1|2|3|5|8|13, "deps"?: number[] (indexes of earlier tickets), "repo"?: string (multi-repo only), "landWith"?: number[] (indexes of tickets in other repos that must land together)}], "notes"?: string}"#;
    Rfc(RfcDraft) = "rfc", rfc, r#"{"title": string, "problem": string, "options": [{"title": string, "summary": string}], "recommendation"?: string, "interfaces"?: string[]}"#;
    ChangeRequest(ChangeSummary) = "change_request", change_request, r#"{"summary": string, "notes"?: string[], "scopeRequests"?: string[]}"#;
    Review(ReviewDraft) = "review", review, r#"{"verdict": "approve"|"request_changes"|"comment", "summary": string, "findings": [{"file": string, "line"?: number, "severity": "blocker"|"major"|"minor"|"nit", "message": string}]}"#;
    TestReport(TestSummary) = "test_report", test_report, r#"{"verdict": "pass"|"reject", "summary": string, "newTests"?: string[], "bugs"?: string[], "reasons"?: string[]}"#;
    SecurityReview(SecurityReview) = "security_review", security_review, r#"{"verdict": "approve"|"block", "summary": string, "findings": [{"file": string, "line"?: number, "severity": "critical"|"high"|"medium"|"low", "message": string (exploit sketch + fix)}], "fixTickets"?: [{"title": string, "description": string, "acceptance": string[], "scope": string[], "finding": number (index into findings)}]}"#;
    LandReport(Summary) = "land_report", short_summary, r#"{"summary": string}"#;
    Incident(IncidentReport) = "incident", incident, r#"{"summary": string, "suspects"?: string[], "rootCause"?: string}"#;
    DocsChange(DocsChange) = "docs_change", docs_change, r#"{"summary": string, "files"?: string[]}"#;
    MemoryEntries(MemoryEntries) = "memory_entries", memory_entries, r#"{"entries": [{"scope": string, "text": string, "cites": string[], "kind"?: "state"|"lesson", "supersedes"?: string (a listed [mem:semantic:<id>])}]}"#;
    Findings(ScoutFindings) = "findings", findings, r#"{"summary": string, "findings": string[]}"#;
    Intake(Intake) = "intake", intake, r#"{"title": string, "successMetric"?: string, "notes"?: string}"#;
    Staffing(Staffing) = "staffing", staffing, r#"{"tickets": [{"index": number, "estimate": 1|2|3|5|8|13, "assignee"?: string, "deps"?: number[]}]}"#;
    Acceptance(Acceptance) = "acceptance", acceptance, r#"{"criteria": [{"id": "ac-<n>", "met": boolean, "evidence"?: "ev-<n>", "note"?: string}]}"#;
    ScopeDecision(ScopeAnswers) = "scope_decision", scope_decision, r#"{"decisions": [{"id": "SC-<n>", "decision": "approve"|"split"|"deny", "note"?: string}]}"#;
    Retro(Retro) = "retro", retro, r#"{"summary": string, "actionItems": [{"title": string, "description": string, "acceptance": string[], "scope": string[], "cites": string[] (fact or ticket ids)}], "charterRules": [{"charter": string, "rule": string (one line), "cites": string[]}]}"#;
    ReleaseNotes(ReleaseNotes) = "release_notes", release_notes, r#"{"summary": string (two or three sentences for users), "highlights": string[] (≤ 8, one line each)}"#;
    Postmortem(Postmortem) = "postmortem", postmortem, r#"{"summary": string, "rootCause": string (what in the system let it through, never who), "contributingFactors": [{"text": string, "cites": string[] (fact ids)}], "actionItems": [{"title": string, "description": string, "acceptance": string[], "scope": string[], "cites": string[] (fact ids)}]}"#;
    RoadmapPlan(RoadmapPlan) = "roadmap_plan", roadmap_plan, r#"{"title": string, "milestones": [{"title": string, "dueInDays"?: number, "items": [{"title": string, "intent": string (the request one epic starts from; name the paths), "deps"?: number[] (indexes into all items, milestones in order)}]}], "notes"?: string}"#;
}

crate::types::texts! {
    TestVerdict { Pass = "pass", Reject = "reject" }
    SecurityVerdict { Approve = "approve", Block = "block" }
    /// The scale of the Security charter, and that of the reviews.
    SecuritySeverity { Critical = "critical", High = "high", Medium = "medium", Low = "low", Blocker = "blocker", Major = "major", Minor = "minor", Nit = "nit" }
    ScopeAnswer { Approve = "approve", Split = "split", Deny = "deny" }
    /// What a landing taught: about the code as it is now, or true without it (ORG-185).
    MemoryKind { State = "state", Lesson = "lesson" }
}

impl SecuritySeverity {
    /// The severity on the scale of the reviews.
    pub fn to_review(self) -> Severity {
        match self {
            Self::Critical | Self::Blocker => Severity::Blocker,
            Self::High | Self::Major => Severity::Major,
            Self::Medium | Self::Minor => Severity::Minor,
            Self::Low | Self::Nit => Severity::Nit,
        }
    }
}

macro_rules! drafts {
    ($($(#[$meta:meta])* pub struct $name:ident { $($(#[$inner:meta])* pub $field:ident: $type:ty),* $(,)? })*) => {$(
        #[derive(Clone, Debug, PartialEq, Deserialize)]
        #[serde(rename_all = "camelCase")]
        $(#[$meta])*
        pub struct $name { $($(#[$inner])* pub $field: $type),* }
    )*};
}

drafts! {
    pub struct Summary { pub summary: String }
    pub struct StatusReport { pub summary: String, pub risks: Vec<String>, pub asks: Vec<String> }
    /// The Head of Engineering names the epic.
    pub struct Intake { pub title: String, pub success_metric: Option<String>, pub notes: Option<String> }

    pub struct PlanTicket {
        pub title: String,
        #[serde(rename = "type")]
        pub kind: TicketType,
        pub description: String,
        pub acceptance: Vec<String>,
        pub scope: Vec<String>,
        pub estimate: Option<i64>,
        pub priority: Option<Priority>,
        /// Positions in this plan, from 0.
        pub deps: Vec<usize>,
        /// Where the scope is, with more than one repo (ORG-141).
        pub repo: Option<String>,
        /// Positions of tickets of other repos that must land together with it (ORG-141).
        pub land_with: Option<Vec<usize>>,
    }
    pub struct Plan { pub tickets: Vec<PlanTicket>, pub notes: Option<String> }

    pub struct StaffedTicket { pub index: usize, pub estimate: i64, pub assignee: Option<String>, pub deps: Option<Vec<usize>> }
    /// The Engineering Manager after the plan.
    pub struct Staffing { pub tickets: Vec<StaffedTicket> }

    /// Of the engineer. The diff and the oracle come from code.
    pub struct ChangeSummary {
        pub summary: String,
        pub notes: Vec<String>,
        /// Paths outside the scope that it needs (ORG-065).
        pub scope_requests: Vec<String>,
    }
    pub struct ReviewDraft { pub verdict: ReviewVerdict, pub summary: String, pub findings: Vec<Finding> }
    /// Of QA. Code runs the tests again.
    pub struct TestSummary { pub summary: String, pub new_tests: Vec<String>, pub bugs: Vec<String>, pub verdict: TestVerdict, pub reasons: Vec<String> }

    pub struct CriterionVerdict {
        pub id: String,
        pub met: bool,
        /// One of the pieces of evidence that the session was shown: `ev-<n>`.
        pub evidence: Option<String>,
        pub note: Option<String>,
    }
    pub struct Acceptance { pub criteria: Vec<CriterionVerdict> }
    pub struct ScoutFindings { pub summary: String, pub findings: Vec<String> }

    pub struct RfcOption { pub title: String, pub summary: String }
    pub struct RfcDraft { pub title: String, pub problem: String, pub options: Vec<RfcOption>, pub recommendation: Option<String>, pub interfaces: Vec<String> }

    pub struct SecurityFinding { pub file: String, pub line: Option<i64>, pub severity: SecuritySeverity, pub message: String }
    /// A problem that was there before the change; `finding` is a position in the findings.
    pub struct FixTicket { pub title: String, pub description: String, pub acceptance: Vec<String>, pub scope: Vec<String>, pub finding: usize }
    /// Code blocks on any critical or high finding (ORG-100).
    pub struct SecurityReview { pub verdict: SecurityVerdict, pub summary: String, pub findings: Vec<SecurityFinding>, pub fix_tickets: Vec<FixTicket> }

    pub struct IncidentReport { pub summary: String, pub suspects: Vec<String>, pub root_cause: Option<String> }
    pub struct DocsChange { pub summary: String, pub files: Vec<String> }

    pub struct MemoryEntry {
        pub scope: String,
        pub text: String,
        pub cites: Vec<String>,
        /// Code decides when it is missing.
        pub kind: Option<MemoryKind>,
        /// An earlier fact that this one replaces, from the list that was offered.
        pub supersedes: Option<String>,
    }
    pub struct MemoryEntries { pub entries: Vec<MemoryEntry> }

    pub struct ScopeVerdict { pub id: String, pub decision: ScopeAnswer, pub note: Option<String> }
    /// Of the manager that open scope changes were given to (ORG-065).
    pub struct ScopeAnswers { pub decisions: Vec<ScopeVerdict> }

    /// Code writes the changelog itself (ORG-110).
    pub struct ReleaseNotes { pub summary: String, pub highlights: Vec<String> }

    /// Each one cites facts that code listed.
    pub struct ActionItem { pub title: String, pub description: String, pub acceptance: Vec<String>, pub scope: Vec<String>, pub cites: Vec<String> }
    pub struct CharterRule { pub charter: String, pub rule: String, pub cites: Vec<String> }
    /// ORG-086.
    pub struct Retro { pub summary: String, pub action_items: Vec<ActionItem>, pub charter_rules: Vec<CharterRule> }

    pub struct ContributingFactor { pub text: String, pub cites: Vec<String> }
    /// ORG-112: about the system, never about who.
    pub struct Postmortem { pub summary: String, pub root_cause: String, pub contributing_factors: Vec<ContributingFactor>, pub action_items: Vec<ActionItem> }

    pub struct PlannedItem {
        pub title: String,
        pub intent: String,
        /// Positions in all items, the milestones in order, from 0.
        pub deps: Vec<usize>,
    }
    pub struct PlannedMilestone { pub title: String, pub due_in_days: Option<i64>, pub items: Vec<PlannedItem> }
    /// A goal of the CEO as milestones (ORG-140). Code checks the dependencies and numbers everything.
    pub struct RoadmapPlan { pub title: String, pub milestones: Vec<PlannedMilestone>, pub notes: Option<String> }
}

// Shapes

/// Up to `count` lines of `length` characters; none when missing.
fn lines(name: &'static str, count: usize, length: usize) -> shape::Field {
    defaulted(name, list(line(length)).max(count), json!([]))
}

fn positions(last: i64) -> List {
    list(integer().min(0).max(last))
}

fn title() -> shape::Field {
    required("title", line(200))
}

fn summary_of(max: usize) -> shape::Field {
    required("summary", text_up_to(max).min(1))
}

fn summary() -> Shape {
    object(vec![summary_of(8_000)]).into()
}

fn short_summary() -> Shape {
    object(vec![summary_of(4_000)]).into()
}

fn status_report() -> Shape {
    object(vec![summary_of(4_000), lines("risks", 20, 500), lines("asks", 10, 500)]).into()
}

fn intake() -> Shape {
    object(vec![title(), optional("successMetric", text_up_to(1_000)), optional("notes", text_up_to(4_000))]).into()
}

fn plan() -> Shape {
    let ticket = object(vec![
        title(),
        defaulted("type", one_of(TicketType::TEXTS), "feature"),
        defaulted("description", text_up_to(8_000), ""),
        required("acceptance", list(line(500)).min_or(1, "every ticket needs an acceptance criterion").max(20)),
        required("scope", list(scope_path()).min_or(1, "every ticket needs scope paths").max(50)),
        optional("estimate", estimate_points()),
        optional("priority", one_of(Priority::TEXTS)),
        defaulted("deps", positions(49).max(20), json!([])),
        optional("repo", text_up_to(48)),
        optional("landWith", positions(49).max(10)),
    ]);
    object(vec![required("tickets", list(ticket).min(1).max(30)), optional("notes", text_up_to(4_000))]).into()
}

fn staffing() -> Shape {
    let ticket = object(vec![
        required("index", integer().min(0).max(49)),
        required("estimate", estimate_points()),
        optional("assignee", seat_id()),
        optional("deps", positions(49).max(20)),
    ]);
    object(vec![required("tickets", list(ticket).min(1).max(30))]).into()
}

fn change_request() -> Shape {
    let scope = defaulted("scopeRequests", list(scope_path()).max(20), json!([]));
    object(vec![summary_of(8_000), lines("notes", 20, 500), scope]).into()
}

fn finding(severities: &'static [&'static str]) -> shape::Object {
    object(vec![
        required("file", scope_path()),
        optional("line", integer().positive()),
        required("severity", one_of(severities)),
        required("message", line(4_000)),
    ])
}

fn severities(review: &Value) -> impl Iterator<Item = &str> {
    review["findings"].as_array().into_iter().flatten().filter_map(|finding| finding["severity"].as_str())
}

fn review() -> Shape {
    let fields = object(vec![
        required("verdict", one_of(ReviewVerdict::TEXTS)),
        defaulted("summary", text_up_to(4_000), ""),
        defaulted("findings", list(finding(Severity::TEXTS)).max(200), json!([])),
    ]);
    Shape::from(fields).rule(|review, issues| {
        if review["verdict"] == "request_changes" && severities(review).next().is_none() {
            issues.push(shape::Issue::at(&["findings"], "request_changes needs a finding"));
        }
        if review["verdict"] == "approve" && severities(review).any(|severity| matches!(severity, "blocker" | "major")) {
            issues.push(shape::Issue::at(&["verdict"], "approve only when no blocker or major finding remains"));
        }
    })
}

fn test_report() -> Shape {
    object(vec![
        defaulted("summary", text_up_to(4_000), ""),
        lines("newTests", 200, 500),
        lines("bugs", 20, 500),
        defaulted("verdict", one_of(TestVerdict::TEXTS), "pass"),
        lines("reasons", 20, 500),
    ])
    .into()
}

fn acceptance() -> Shape {
    let criterion = object(vec![
        required("id", text().pattern(r"^ac-[1-9]\d{0,3}$")),
        required("met", Shape::Boolean),
        optional("evidence", text().pattern(r"^ev-[1-9]\d{0,3}$")),
        optional("note", text_up_to(1_000)),
    ]);
    object(vec![required("criteria", list(criterion).max(50))]).into()
}

fn findings() -> Shape {
    object(vec![summary_of(8_000), lines("findings", 50, 2_000)]).into()
}

fn rfc() -> Shape {
    let option = object(vec![title(), required("summary", text_up_to(4_000))]);
    object(vec![
        title(),
        required("problem", text_up_to(16_000).min(1)),
        required("options", list(option).min(1).max(8)),
        optional("recommendation", text_up_to(8_000)),
        defaulted("interfaces", list(text_up_to(2_000)).max(50), json!([])),
    ])
    .into()
}

fn security_review() -> Shape {
    let fix = object(vec![
        title(),
        defaulted("description", text_up_to(8_000), ""),
        lines("acceptance", 10, 500),
        defaulted("scope", list(scope_path()).max(20), json!([])),
        required("finding", integer().min(0).max(199)),
    ]);
    object(vec![
        required("verdict", one_of(SecurityVerdict::TEXTS)),
        defaulted("summary", text_up_to(4_000), ""),
        defaulted("findings", list(finding(SecuritySeverity::TEXTS)).max(200), json!([])),
        defaulted("fixTickets", list(fix).max(5), json!([])),
    ])
    .into()
}

fn incident() -> Shape {
    object(vec![summary_of(4_000), lines("suspects", 20, 500), optional("rootCause", text_up_to(8_000))]).into()
}

fn docs_change() -> Shape {
    object(vec![summary_of(4_000), lines("files", 50, 500)]).into()
}

fn memory_entries() -> Shape {
    let entry = object(vec![
        required("scope", line(256)),
        required("text", line(4_000)),
        lines("cites", 10, 64),
        optional("kind", one_of(MemoryKind::TEXTS)),
        optional("supersedes", text_up_to(64)),
    ]);
    object(vec![required("entries", list(entry).max(50))]).into()
}

fn scope_decision() -> Shape {
    let decision = object(vec![
        required("id", text().pattern(r"^SC-[1-9]\d{0,8}$")),
        required("decision", one_of(ScopeAnswer::TEXTS)),
        optional("note", text_up_to(2_000)),
    ]);
    object(vec![required("decisions", list(decision).max(20))]).into()
}

fn release_notes() -> Shape {
    object(vec![summary_of(4_000), lines("highlights", 8, 300)]).into()
}

fn action_items(count: usize) -> shape::Field {
    let item = object(vec![
        title(),
        defaulted("description", text_up_to(4_000), ""),
        required("acceptance", list(line(500)).min(1).max(10)),
        required("scope", list(scope_path()).min(1).max(20)),
        lines("cites", 10, 64),
    ]);
    defaulted("actionItems", list(item).max(count), json!([]))
}

fn retro() -> Shape {
    let rule = object(vec![required("charter", line(48)), required("rule", line(300)), lines("cites", 10, 64)]);
    object(vec![summary_of(4_000), action_items(10), defaulted("charterRules", list(rule).max(5), json!([]))]).into()
}

fn postmortem() -> Shape {
    let factor = object(vec![required("text", line(1_000)), lines("cites", 10, 64)]);
    object(vec![
        summary_of(4_000),
        required("rootCause", text_up_to(8_000).min(1)),
        defaulted("contributingFactors", list(factor).max(10), json!([])),
        action_items(5),
    ])
    .into()
}

fn roadmap_plan() -> Shape {
    let item = object(vec![title(), required("intent", line(4_000)), defaulted("deps", positions(59).max(20), json!([]))]);
    let milestone = object(vec![title(), optional("dueInDays", integer().min(1).max(400)), required("items", list(item).min(1).max(20))]);
    object(vec![title(), required("milestones", list(milestone).min(1).max(20)), optional("notes", text_up_to(4_000))]).into()
}

// Reading a reply

/// The end of the object that begins at `start`: its `}`.
fn balanced_end(text: &str, start: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut chars = text[start..].char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' if in_string => drop(chars.next()),
            '"' => in_string = !in_string,
            '{' if !in_string => depth += 1,
            '}' if !in_string => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(start + at);
                }
            }
            _ => {}
        }
    }
    None
}

/// The objects in a reply: those in fences from the last one, then the balanced spans from the last `{` (`extractJsonCandidates`).
fn candidates(reply: &str) -> Vec<Value> {
    let parse = |text: &str| serde_json::from_str::<Value>(text).ok().filter(Value::is_object);
    let fences: Vec<&str> = re!(r"```(?:json)?\s*\n([\s\S]*?)```").captures_iter(reply).filter_map(|fence| Some(fence.get(1)?.as_str())).collect();
    let mut found: Vec<Value> = fences.into_iter().rev().filter_map(|body| parse(js::trim(body))).collect();
    for (start, _) in reply.rmatch_indices('{') {
        if found.len() >= 8 {
            break;
        }
        found.extend(balanced_end(reply, start).and_then(|end| parse(&reply[start..=end])));
    }
    found
}

impl SeatOutput {
    /// Reads the last reply of a seat; the error is for a second try.
    pub fn parse(kind: OutputKind, reply: &str) -> Result<Self, String> {
        let found = candidates(reply);
        if found.is_empty() {
            return Err("no JSON object found in the final message".into());
        }
        // Those in fences first, then the widest.
        let fenced = found.iter().take(reply.matches("```").count() / 2);
        let mut widest: Vec<&Value> = found.iter().collect();
        widest.sort_by_cached_key(|value| std::cmp::Reverse(js::stringify(value).map_or(0, |text| js::len(&text))));
        let mut first_error = None;
        for value in fenced.chain(widest) {
            match kind.shape().parse(value) {
                Ok(value) => return kind.read(value).map_err(|error| error.to_string()),
                Err(issues) => drop(first_error.get_or_insert_with(|| shape::describe(&issues, 5))),
            }
        }
        Err(first_error.unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::charter::CharterOutput;

    fn parse(kind: OutputKind, reply: &str) -> Result<SeatOutput, String> {
        SeatOutput::parse(kind, reply)
    }

    #[test]
    fn every_charter_has_an_output_and_every_shape_its_type() {
        for name in CharterOutput::TEXTS {
            assert!(OutputKind::parse(name).is_some(), "{name}");
        }
        let item = json!({"title": "t", "acceptance": ["a"], "scope": ["src/**"]});
        let samples = json!({
            "summary": {"summary": "s"},
            "status_report": {"summary": "s"},
            "plan": {"tickets": [item]},
            "rfc": {"title": "t", "problem": "p", "options": [{"title": "o", "summary": ""}]},
            "change_request": {"summary": "s"},
            "review": {"verdict": "approve"},
            "test_report": {},
            "security_review": {"verdict": "block", "findings": [{"file": "a", "severity": "critical", "message": "m"}], "fixTickets": [{"title": "t", "finding": 0}]},
            "land_report": {"summary": "s"},
            "incident": {"summary": "s"},
            "docs_change": {"summary": "s"},
            "memory_entries": {"entries": [{"scope": "project", "text": "t"}]},
            "findings": {"summary": "s"},
            "intake": {"title": "t"},
            "staffing": {"tickets": [{"index": 0, "estimate": 3}]},
            "acceptance": {"criteria": [{"id": "ac-1", "met": true, "evidence": "ev-1"}]},
            "scope_decision": {"decisions": [{"id": "SC-1", "decision": "split"}]},
            "retro": {"summary": "s", "actionItems": [item], "charterRules": [{"charter": "qa", "rule": "r"}]},
            "release_notes": {"summary": "s"},
            "postmortem": {"summary": "s", "rootCause": "r", "contributingFactors": [{"text": "t"}], "actionItems": [item]},
            "roadmap_plan": {"title": "t", "milestones": [{"title": "m", "items": [{"title": "i", "intent": "do"}]}]},
        });
        for kind in OutputKind::ALL {
            let reply = samples[kind.as_str()].to_string();
            assert!(parse(*kind, &reply).is_ok(), "{kind}: {:?}", parse(*kind, &reply));
            assert!(kind.hint().starts_with('{') && kind.hint().ends_with('}'));
        }
    }

    #[test]
    fn a_reply_may_have_words_around_the_object() {
        let expected = Ok(SeatOutput::Summary(Summary { summary: "a } \" {".into() }));
        for reply in [
            r#"{"summary": "a } \" {"}"#,
            "Done.\n```json\n{\"summary\": \"a } \\\" {\"}\n```\nBye {not json}",
            "First {\"note\": 1} and then {\"summary\": \"a } \\\" {\", \"extra\": {\"summary\": 3}} ok",
        ] {
            assert_eq!(parse(OutputKind::Summary, reply), expected, "{reply}");
        }
        assert_eq!(parse(OutputKind::Summary, "nothing"), Err("no JSON object found in the final message".into()));
        assert!(parse(OutputKind::Summary, "{\"summary\": \"\"}").unwrap_err().starts_with("summary: "));
    }

    /// Contract I-2: an approval beside a blocker, or a refusal without a reason, is no review.
    #[test]
    fn a_review_must_agree_with_its_findings() {
        let reply = |verdict: &str, severity: Option<&str>| {
            let findings: Vec<Value> = severity.into_iter().map(|severity| json!({"file": "src/a.ts", "severity": severity, "message": "m"})).collect();
            json!({"verdict": verdict, "findings": findings}).to_string()
        };
        for (verdict, severity, is_valid) in [
            ("approve", None, true),
            ("approve", Some("nit"), true),
            ("approve", Some("major"), false),
            ("approve", Some("blocker"), false),
            ("request_changes", None, false),
            ("request_changes", Some("minor"), true),
            ("comment", None, true),
        ] {
            assert_eq!(parse(OutputKind::Review, &reply(verdict, severity)).is_ok(), is_valid, "{verdict} {severity:?}");
        }
        let outside = json!({"verdict": "comment", "findings": [{"file": "../x", "severity": "nit", "message": "m"}]}).to_string();
        assert!(parse(OutputKind::Review, &outside).unwrap_err().starts_with("findings.0.file: "));
    }
}
