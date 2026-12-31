// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What each kind of row must look like.

use super::*;
use crate::shape::{self, Issue, Shape, Text, integer, line, list, number, object, one_of, optional, record, required, text, text_up_to};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

fn id(kind: RowKind) -> Text {
    let prefix = kind.prefix().unwrap_or_default();
    text().pattern_or(&format!(r"^{prefix}-[1-9]\d{{0,8}}$"), format!("expected {prefix}-<n>"))
}

fn ids(kind: RowKind, max: usize) -> shape::List {
    list(id(kind)).max(max)
}

/// The id of any artifact.
fn artifact() -> Text {
    text().rule(|id| artifact_kind_of(id).is_some(), "unknown artifact id")
}

/// A name such as `tech-lead-1`.
pub fn is_slug(text: &str) -> bool {
    let mut bytes = text.bytes();
    text.len() <= 48 && bytes.next().is_some_and(|first| first.is_ascii_lowercase()) && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn seat_id() -> Text {
    text().rule(is_slug, "expected a seat slug")
}

pub(crate) fn team_id() -> Text {
    text().rule(is_slug, "expected a team slug")
}

fn repo_id() -> Text {
    text().rule(is_slug, "expected a repo slug")
}

/// Whether `path` is a path or glob inside the workspace: not absolute, no drive, no `~`, no backslash and no `..`, so that no
/// scope can name a file outside it (contract I-4). The policy checks again at every write.
pub fn is_scope_path(path: &str) -> bool {
    (1..=512).contains(&path.chars().count()) && stays_inside(path)
}

fn stays_inside(path: &str) -> bool {
    let bytes = path.as_bytes();
    let has_drive = bytes.first().is_some_and(u8::is_ascii_alphabetic) && bytes.get(1) == Some(&b':');
    !path.starts_with(['/', '~']) && !has_drive && !path.contains(['\\', '\0']) && !path.split('/').any(|part| part == "..")
}

pub fn scope_path() -> Text {
    text().min(1).max(512).rule(stays_inside, "scope must be a workspace-relative path without ..")
}

fn time() -> shape::Number {
    integer().min(0)
}

fn count() -> shape::Number {
    integer().min(0)
}

pub fn estimate_points() -> Shape {
    Shape::OneNumberOf(&[1, 2, 3, 5, 8, 13])
}

fn version() -> shape::Field {
    required("schemaVersion", Shape::OneNumberOf(&[1]))
}

fn sha256() -> Text {
    text().pattern_or("^[0-9a-f]{64}$", "expected sha-256 hex")
}

fn is_true(value: &Value) -> bool {
    value.as_bool() == Some(true)
}

fn items<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map_or(&[], Vec::as_slice)
}

fn str_items<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    items(value, key).iter().filter_map(Value::as_str)
}

fn field_of<'a>(value: &'a Value, list: &str, key: &'a str) -> impl Iterator<Item = &'a str> {
    items(value, list).iter().filter_map(move |item| item[key].as_str())
}

fn has_duplicates<'a>(texts: impl Iterator<Item = &'a str>) -> bool {
    let mut seen = HashSet::new();
    let mut texts = texts;
    texts.any(|text| !seen.insert(text))
}

fn oracle() -> Shape {
    object(vec![
        required("kind", one_of(OracleKind::TEXTS)),
        required("passed", Shape::Boolean),
        optional("command", text_up_to(2_000)),
        optional("signature", text_up_to(2_000)),
    ])
    .into()
}

fn kind(name: &'static [&'static str]) -> shape::Field {
    required("kind", one_of(name))
}

fn evidence() -> Shape {
    Shape::Tagged(
        "kind",
        vec![
            ("oracle", object(vec![kind(&["oracle"]), required("oracle", oracle())]).into()),
            ("test", object(vec![kind(&["test"]), required("name", line(500)), required("passed", Shape::Boolean)]).into()),
            ("ceo", object(vec![kind(&["ceo"]), required("at", time())]).into()),
        ],
    )
}

fn criterion() -> Shape {
    let shape = object(vec![
        required("id", text().pattern(r"^ac-[1-9]\d{0,3}$")),
        required("text", line(500)),
        required("met", Shape::Boolean),
        optional("evidence", evidence()),
    ]);
    Shape::from(shape).rule(|criterion, issues| {
        let passes = serde_json::from_value::<Evidence>(criterion["evidence"].clone()).is_ok_and(|evidence| evidence.passes());
        if is_true(&criterion["met"]) && !passes {
            issues.push(Issue::at(&["evidence"], "a met criterion needs passing evidence"));
        }
    })
}

fn budget() -> shape::Object {
    object(vec![optional("tokens", integer().positive()), optional("costUsd", number().positive())])
}

fn epic() -> Shape {
    object(vec![
        version(),
        required("id", id(RowKind::Epic)),
        required("title", line(200)),
        required("intent", text_up_to(8_000).min(1)),
        optional("successMetric", text_up_to(1_000)),
        optional("budget", budget()),
        required("state", one_of(EpicState::TEXTS)),
        required("createdAt", time()),
        required("updatedAt", time()),
    ])
    .into()
}

fn ticket() -> Shape {
    let shape = object(vec![
        version(),
        required("id", id(RowKind::Ticket)),
        optional("epicId", id(RowKind::Epic)),
        required("type", one_of(TicketType::TEXTS)),
        required("title", line(200)),
        required("description", text_up_to(16_000)),
        required("acceptance", list(criterion()).max(50)),
        required("scope", list(scope_path()).max(100)),
        required("priority", one_of(Priority::TEXTS)),
        required("risk", one_of(RiskLevel::TEXTS)),
        optional("estimate", estimate_points()),
        required("state", one_of(TicketState::TEXTS)),
        required("reporter", seat_id()),
        optional("assignee", seat_id()),
        required("deps", ids(RowKind::Ticket, 50)),
        optional("blockedBy", list(artifact()).max(20)),
        optional("repo", repo_id()),
        optional("linked", ids(RowKind::Ticket, 10)),
        required("createdAt", time()),
        required("updatedAt", time()),
    ]);
    Shape::from(shape).rule(|ticket, issues| {
        let id = ticket["id"].as_str();
        if ticket["state"] == "blocked" && items(ticket, "blockedBy").is_empty() {
            issues.push(Issue::at(&["blockedBy"], "a blocked ticket names its blocker"));
        }
        if str_items(ticket, "linked").any(|linked| Some(linked) == id) {
            issues.push(Issue::at(&["linked"], "a ticket cannot be linked to itself"));
        }
        if str_items(ticket, "deps").any(|dep| Some(dep) == id) {
            issues.push(Issue::at(&["deps"], "a ticket cannot depend on itself"));
        }
        if has_duplicates(field_of(ticket, "acceptance", "id")) {
            issues.push(Issue::at(&["acceptance"], "acceptance criterion ids must be unique"));
        }
    })
}

fn rfc() -> Shape {
    let shape = object(vec![
        version(),
        required("id", id(RowKind::Rfc)),
        optional("epicId", id(RowKind::Epic)),
        optional("ticketId", id(RowKind::Ticket)),
        required("title", line(200)),
        required("author", seat_id()),
        required("risk", one_of(RiskLevel::TEXTS)),
        required("problem", text_up_to(16_000).min(1)),
        required("options", list(object(vec![required("title", line(200)), required("summary", text_up_to(4_000))])).min(1).max(8)),
        optional("decision", text_up_to(8_000)),
        optional("consequences", text_up_to(8_000)),
        optional("interfaces", list(text_up_to(2_000)).max(50)),
        required("state", one_of(RfcState::TEXTS)),
        required("approvals", list(object(vec![required("seat", seat_id()), required("at", time())])).max(10)),
        optional("adrNumber", integer().positive()),
        optional("supersededBy", id(RowKind::Rfc)),
        required("createdAt", time()),
        required("updatedAt", time()),
    ]);
    Shape::from(shape).rule(|rfc, issues| {
        let is_set = |key: &str| rfc[key].as_str().is_some_and(|text| !text.is_empty());
        if field_of(rfc, "approvals", "seat").any(|seat| rfc["author"] == seat) {
            issues.push(Issue::at(&["approvals"], "the author cannot approve their own RFC"));
        }
        if rfc["state"] == "approved" && (!is_set("decision") || items(rfc, "approvals").is_empty()) {
            issues.push(Issue::at(&["state"], "an approved RFC needs a decision and an approval"));
        }
        if rfc["state"] == "superseded" && !is_set("supersededBy") {
            issues.push(Issue::at(&["supersededBy"], "a superseded RFC names its successor"));
        }
    })
}

fn change_request() -> Shape {
    object(vec![
        version(),
        required("id", id(RowKind::ChangeRequest)),
        required("ticketId", id(RowKind::Ticket)),
        required("author", seat_id()),
        required("branch", line(255)),
        required("worktree", line(4_096)),
        required("baseCommit", text().pattern_or("^[0-9a-f]{7,64}$", "expected a commit id")),
        optional("source", one_of(TreeSource::TEXTS)),
        required("headDiffHash", sha256()),
        required("diffstat", record(scope_path(), object(vec![required("added", count()), required("removed", count())]))),
        optional("patchPath", text_up_to(4_096)),
        required("oracles", list(oracle()).max(20)),
        optional("recipeId", text_up_to(128)),
        optional("round", integer().positive()),
        optional("attempt", integer().positive().max(2)),
        required("state", one_of(ChangeRequestState::TEXTS)),
        required("createdAt", time()),
        required("updatedAt", time()),
    ])
    .into()
}

fn review() -> Shape {
    let finding = object(vec![
        required("file", scope_path()),
        optional("line", integer().positive()),
        required("severity", one_of(Severity::TEXTS)),
        required("message", line(4_000)),
    ]);
    let shape = object(vec![
        version(),
        required("id", id(RowKind::Review)),
        required("changeRequestId", id(RowKind::ChangeRequest)),
        required("diffHash", sha256()),
        required("reviewer", seat_id()),
        required("verdict", one_of(ReviewVerdict::TEXTS)),
        required("findings", list(finding).max(200)),
        required("createdAt", time()),
    ]);
    Shape::from(shape).rule(|review, issues| {
        if review["verdict"] == "request_changes" && items(review, "findings").is_empty() {
            issues.push(Issue::at(&["findings"], "request_changes needs at least one finding"));
        }
        if review["verdict"] == "approve" && field_of(review, "findings", "severity").any(|severity| severity == "blocker") {
            issues.push(Issue::at(&["verdict"], "cannot approve with a blocker finding"));
        }
    })
}

fn test_report() -> Shape {
    object(vec![
        version(),
        required("id", id(RowKind::TestReport)),
        required("ticketId", id(RowKind::Ticket)),
        optional("changeRequestId", id(RowKind::ChangeRequest)),
        optional("diffHash", sha256()),
        required("seat", seat_id()),
        required("runs", list(object(vec![required("command", line(2_000)), required("oracle", oracle()), optional("durationMs", count())])).max(50)),
        required("newTests", list(line(500)).max(200)),
        optional("rejected", list(line(500)).min(1).max(20)),
        optional("coverageDelta", number().min(-100).max(100)),
        required("createdAt", time()),
    ])
    .into()
}

fn memo() -> Shape {
    let to = Shape::Tagged(
        "kind",
        vec![
            ("seat", object(vec![kind(&["seat"]), required("seat", seat_id())]).into()),
            ("team", object(vec![kind(&["team"]), required("team", team_id())]).into()),
        ],
    );
    object(vec![
        version(),
        required("id", id(RowKind::Memo)),
        required("from", seat_id()),
        required("to", to),
        required("subject", line(200)),
        required("body", text_up_to(16_000)),
        required("links", list(artifact()).max(20)),
        required("createdAt", time()),
    ])
    .into()
}

fn decision() -> Shape {
    let option =
        object(vec![required("id", text().pattern("^[a-z0-9][a-z0-9-]{0,31}$")), required("label", line(200)), optional("consequence", text_up_to(2_000))]);
    let effect = object(vec![
        required("kind", one_of(DecisionEffectKind::TEXTS)),
        required("ref", text().min(1).max(256)),
        optional("data", record(text_up_to(64), text_up_to(16_000))),
    ]);
    let answer = object(vec![optional("optionId", text()), optional("text", text_up_to(4_000)), required("at", time())]);
    let answer = Shape::from(answer).rule(|answer, issues| {
        if answer["optionId"].is_null() && answer["text"].as_str().is_none_or(|text| js::trim(text).is_empty()) {
            issues.push(Issue::at(&[], "an answer picks an option or says something"));
        }
    });
    let shape = object(vec![
        version(),
        required("id", id(RowKind::Decision)),
        required("from", seat_id()),
        required("question", line(2_000)),
        required("options", list(option).min(2).max(6)),
        optional("recommendation", text()),
        optional("deadline", time()),
        required("blocking", ids(RowKind::Ticket, 50)),
        optional("effect", effect),
        required("state", one_of(DecisionState::TEXTS)),
        optional("answer", answer),
        required("createdAt", time()),
    ]);
    Shape::from(shape).rule(|decision, issues| {
        let has_option = |id: &Value| id.is_null() || field_of(decision, "options", "id").any(|option| id == option);
        if has_duplicates(field_of(decision, "options", "id")) {
            issues.push(Issue::at(&["options"], "option ids must be unique"));
        }
        if !has_option(&decision["recommendation"]) {
            issues.push(Issue::at(&["recommendation"], "recommendation must be one of the options"));
        }
        if !has_option(&decision["answer"]["optionId"]) {
            issues.push(Issue::at(&["answer", "optionId"], "answer must pick one of the options"));
        }
        if !decision["effect"].is_null() && !has_option(&"approve".into()) {
            issues.push(Issue::at(&["options"], "a decision with an effect offers an approve option"));
        }
        if (decision["state"] == "answered") == decision["answer"].is_null() {
            issues.push(Issue::at(&["answer"], "only an answered decision has an answer"));
        }
    })
}

fn handoff() -> Shape {
    object(vec![
        version(),
        required("id", id(RowKind::Handoff)),
        required("ticketId", id(RowKind::Ticket)),
        required("from", seat_id()),
        optional("to", seat_id()),
        required("reason", one_of(HandoffReason::TEXTS)),
        required("stateOfWork", text_up_to(8_000).min(1)),
        required("nextStep", line(2_000)),
        required("gotchas", list(line(1_000)).max(20)),
        optional("workspaceCheckpointId", text_up_to(128)),
        optional("round", integer().positive()),
        required("createdAt", time()),
    ])
    .into()
}

fn scope_change() -> Shape {
    let shape = object(vec![
        version(),
        required("id", id(RowKind::ScopeChange)),
        required("ticketId", id(RowKind::Ticket)),
        required("from", seat_id()),
        required("paths", list(scope_path()).min(1).max(20)),
        required("reason", text_up_to(4_000)),
        required("state", one_of(ScopeChangeState::TEXTS)),
        optional("decidedBy", seat_id()),
        optional("note", text_up_to(4_000)),
        optional("splitTicketId", id(RowKind::Ticket)),
        required("createdAt", time()),
        required("updatedAt", time()),
    ]);
    Shape::from(shape).rule(|change, issues| {
        let decided_by = change["decidedBy"].as_str().filter(|seat| !seat.is_empty());
        if change["state"] != "open" && decided_by.is_none() {
            issues.push(Issue::at(&["decidedBy"], "a decided request names who decided"));
        }
        if change["state"] == "split" && change["splitTicketId"].as_str().is_none_or(str::is_empty) {
            issues.push(Issue::at(&["splitTicketId"], "a split names the new ticket"));
        }
        if decided_by.is_some_and(|seat| change["from"] == seat) {
            issues.push(Issue::at(&["decidedBy"], "the requester cannot decide its own scope change"));
        }
    })
}

fn incident() -> Shape {
    let entry = object(vec![required("at", time()), required("summary", line(1_000)), optional("soulKind", text_up_to(64))]);
    let postmortem = object(vec![required("rootCause", text_up_to(8_000).min(1)), required("actionItems", ids(RowKind::Ticket, 50))]);
    let shape = object(vec![
        version(),
        required("id", id(RowKind::Incident)),
        required("trigger", line(2_000)),
        required("severity", one_of(IncidentSeverity::TEXTS)),
        required("state", one_of(IncidentState::TEXTS)),
        required("suspects", ids(RowKind::Ticket, 50)),
        optional("culprit", id(RowKind::Ticket)),
        optional("revertCheckpointId", text_up_to(128)),
        optional("fixTicket", id(RowKind::Ticket)),
        required("timeline", list(entry).max(500)),
        optional("postmortem", postmortem),
        required("createdAt", time()),
        required("updatedAt", time()),
    ]);
    Shape::from(shape).rule(|incident, issues| {
        if incident["state"] == "resolved" && incident["postmortem"].is_null() {
            issues.push(Issue::at(&["postmortem"], "a resolved incident has a postmortem"));
        }
    })
}

fn standup() -> Shape {
    let lines = || list(line(500)).max(50);
    object(vec![
        version(),
        required("id", id(RowKind::Standup)),
        required("seat", seat_id()),
        required("at", time()),
        required("done", lines()),
        required("next", lines()),
        required("blockers", lines()),
    ])
    .into()
}

fn ledger() -> Shape {
    let memories = || list(text_up_to(32)).max(100);
    object(vec![
        version(),
        required("id", id(RowKind::Ledger)),
        required("seat", seat_id()),
        optional("ticketId", id(RowKind::Ticket)),
        optional("epicId", id(RowKind::Epic)),
        required("model", line(256)),
        required("tokensIn", count()),
        required("tokensOut", count()),
        optional("costUsd", number().min(0)),
        required("wallMs", count()),
        required("steps", count()),
        optional("oracle", one_of(LedgerOracle::TEXTS)),
        optional("memory", object(vec![required("injected", memories()), required("cited", memories())])),
        required("at", time()),
    ])
    .into()
}

fn seat() -> Shape {
    let shape = object(vec![
        version(),
        required("id", seat_id()),
        required("role", one_of(OrgRole::TEXTS)),
        optional("team", team_id()),
        required("tier", one_of(SeatTier::TEXTS)),
        optional("model", text_up_to(256)),
        required("holder", one_of(Holder::TEXTS)),
        optional("budgetTokens", integer().positive()),
        required("memoryScope", list(text().pattern("^(project|team:|role:|file:|ticket:)")).max(20)),
        required("status", one_of(SeatStatus::TEXTS)),
    ]);
    Shape::from(shape).rule(|seat, issues| {
        if seat["id"] == CEO_SEAT_ID {
            issues.push(Issue::at(&["id"], "ceo is reserved for the human"));
        }
    })
}

fn team() -> Shape {
    object(vec![
        version(),
        required("id", team_id()),
        required("name", line(200)),
        optional("lead", seat_id()),
        required("ownedPaths", list(scope_path()).max(200)),
        required("seats", list(seat_id()).max(50)),
    ])
    .into()
}

fn roadmap() -> Shape {
    let item_id = || text().pattern(r"^it-[1-9]\d{0,3}$");
    let milestone_id = || text().pattern(r"^ms-[1-9]\d{0,3}$");
    let milestone = object(vec![required("id", milestone_id()), required("title", line(200)), optional("due", time())]);
    let item = object(vec![
        required("id", item_id()),
        required("milestone", milestone_id()),
        required("title", line(200)),
        required("intent", text_up_to(4_000).min(1)),
        required("deps", list(item_id()).max(20)),
        optional("epicId", id(RowKind::Epic)),
        optional("skipped", one_of(ItemSkipped::TEXTS)),
    ]);
    let shape = object(vec![
        version(),
        required("id", id(RowKind::Roadmap)),
        required("title", line(200)),
        required("goal", text_up_to(8_000).min(1)),
        required("period", object(vec![required("start", time()), required("end", time())])),
        optional("budget", budget()),
        required("milestones", list(milestone).min(1).max(20)),
        required("items", list(item).min(1).max(60)),
        required("state", one_of(RoadmapState::TEXTS)),
        required("author", seat_id()),
        optional("lastWeeklyReportAt", time()),
        required("createdAt", time()),
        required("updatedAt", time()),
    ]);
    Shape::from(shape).rule(|roadmap, issues| {
        if roadmap["period"]["end"].as_f64() <= roadmap["period"]["start"].as_f64() {
            issues.push(Issue::at(&["period"], "the period ends after it starts"));
        }
        if has_duplicates(field_of(roadmap, "milestones", "id")) {
            issues.push(Issue::at(&["milestones"], "milestone ids must be unique"));
        }
        if has_duplicates(field_of(roadmap, "items", "id")) {
            issues.push(Issue::at(&["items"], "item ids must be unique"));
        }
        if has_duplicates(field_of(roadmap, "items", "epicId").filter(|id| !id.is_empty())) {
            issues.push(Issue::at(&["items"], "an epic belongs to one item"));
        }
        let milestones: HashSet<&str> = field_of(roadmap, "milestones", "id").collect();
        let known: HashSet<&str> = field_of(roadmap, "items", "id").collect();
        let mut left: HashMap<&str, HashSet<&str>> = HashMap::new();
        for item in items(roadmap, "items") {
            let id = item["id"].as_str().unwrap_or_default();
            if !item["milestone"].as_str().is_some_and(|milestone| milestones.contains(milestone)) {
                issues.push(Issue::at(&["items"], format!("{id} names an unknown milestone")));
            }
            if str_items(item, "deps").any(|dep| dep == id || !known.contains(dep)) {
                issues.push(Issue::at(&["items"], format!("{id} depends on itself or an unknown item")));
            }
            left.insert(id, str_items(item, "deps").collect());
        }
        // Takes away the items whose dependencies are all taken away; what stays is in a cycle.
        loop {
            let free: Vec<&str> = left.iter().filter(|(_, deps)| deps.iter().all(|dep| !left.contains_key(dep))).map(|(id, _)| *id).collect();
            if free.is_empty() {
                break;
            }
            free.iter().for_each(|id| drop(left.remove(id)));
        }
        if !left.is_empty() {
            issues.push(Issue::at(&["items"], "item dependencies form a cycle"));
        }
    })
}

fn shape_of(kind: RowKind) -> &'static Shape {
    static SHAPES: LazyLock<Vec<Shape>> = LazyLock::new(|| {
        let shape = |kind: &RowKind| match kind {
            RowKind::Epic => epic(),
            RowKind::Ticket => ticket(),
            RowKind::Rfc => rfc(),
            RowKind::ChangeRequest => change_request(),
            RowKind::Review => review(),
            RowKind::TestReport => test_report(),
            RowKind::Memo => memo(),
            RowKind::Decision => decision(),
            RowKind::Handoff => handoff(),
            RowKind::Incident => incident(),
            RowKind::Standup => standup(),
            RowKind::Ledger => ledger(),
            RowKind::ScopeChange => scope_change(),
            RowKind::Roadmap => roadmap(),
            RowKind::Seat => seat(),
            RowKind::Team => team(),
        };
        RowKind::ALL.iter().map(shape).collect()
    });
    &SHAPES[kind as usize]
}

/// A row that fits its shape, with only the fields that the shape knows.
#[derive(Clone, Debug, PartialEq)]
pub struct ParsedRow(Map<String, Value>);

impl ParsedRow {
    pub fn fields(&self) -> &Map<String, Value> {
        &self.0
    }

    pub fn into_fields(self) -> Map<String, Value> {
        self.0
    }

    pub fn id(&self) -> &str {
        self.0.get("id").and_then(Value::as_str).unwrap_or_default()
    }

    pub fn into_row<T: Row>(self) -> anyhow::Result<T> {
        Ok(serde_json::from_value(Value::Object(self.0))?)
    }
}

/// Checks one row, stored or made by a model (`parseOrgRow`). The error names the kind and the first five problems.
pub fn parse_row(kind: RowKind, raw: &Value) -> Result<ParsedRow, String> {
    match shape_of(kind).parse(raw) {
        Ok(Value::Object(fields)) => Ok(ParsedRow(fields)),
        Ok(_) => Err(format!("{kind}: not an object")),
        Err(issues) => Err(format!("{kind}: {}", shape::describe(&issues, 5))),
    }
}
