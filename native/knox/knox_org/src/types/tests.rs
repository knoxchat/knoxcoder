// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use serde_json::{Map, Value, json};

const T: i64 = 1_764_000_000_000;

/// One valid row of each kind: the first line of each kind in `rows.jsonl`.
fn samples() -> Vec<(RowKind, Value)> {
    let mut samples: Vec<(RowKind, Value)> = Vec::new();
    for (kind, line) in cases() {
        if samples.iter().all(|(known, _)| *known != kind) {
            samples.push((kind, line["raw"].clone()));
        }
    }
    samples
}

/// What 2.x says about rows, most of them with something wrong.
fn cases() -> impl Iterator<Item = (RowKind, Value)> {
    include_str!("../../tests/fixtures/rows.jsonl").lines().map(|line| {
        let line: Value = serde_json::from_str(line).unwrap();
        (RowKind::parse(line["kind"].as_str().unwrap()).unwrap(), line)
    })
}

fn sample(kind: RowKind) -> Value {
    samples().into_iter().find(|(known, _)| *known == kind).unwrap().1
}

/// The sample with some fields changed; `null` takes a field away.
fn with(kind: RowKind, changes: Value) -> Value {
    let mut row = sample(kind);
    for (key, value) in changes.as_object().unwrap() {
        if value.is_null() {
            row.as_object_mut().unwrap().remove(key);
        } else {
            row[key] = value.clone();
        }
    }
    row
}

#[track_caller]
fn refuses(kind: RowKind, changes: Value, message: &str) {
    let error = parse_row(kind, &with(kind, changes)).unwrap_err();
    assert!(error.contains(message), "{message}: {error}");
}

fn retyped<T: Row>(row: ParsedRow) -> Value {
    serde_json::to_value(row.into_row::<T>().unwrap()).unwrap()
}

/// The row as its Rust type writes it.
fn through_type(kind: RowKind, row: ParsedRow) -> Value {
    match kind {
        RowKind::Epic => retyped::<Epic>(row),
        RowKind::Ticket => retyped::<Ticket>(row),
        RowKind::Rfc => retyped::<Rfc>(row),
        RowKind::ChangeRequest => retyped::<ChangeRequest>(row),
        RowKind::Review => retyped::<Review>(row),
        RowKind::TestReport => retyped::<TestReport>(row),
        RowKind::Memo => retyped::<Memo>(row),
        RowKind::Decision => retyped::<DecisionRequest>(row),
        RowKind::Handoff => retyped::<Handoff>(row),
        RowKind::Incident => retyped::<Incident>(row),
        RowKind::Standup => retyped::<StandupEntry>(row),
        RowKind::Ledger => retyped::<LedgerEntry>(row),
        RowKind::ScopeChange => retyped::<ScopeChange>(row),
        RowKind::Roadmap => retyped::<Roadmap>(row),
        RowKind::Seat => retyped::<Seat>(row),
        RowKind::Team => retyped::<Team>(row),
    }
}

#[test]
fn rows_are_judged_as_2x_judges_them() {
    let mut refused = 0;
    for (kind, line) in cases() {
        let parsed = parse_row(kind, &line["raw"]);
        if let Some(error) = line["error"].as_str() {
            refused += 1;
            assert_eq!(parsed.unwrap_err(), error, "{}", line["raw"]);
            continue;
        }
        let expected = line.get("value").unwrap_or(&line["raw"]);
        let parsed = parsed.unwrap_or_else(|error| panic!("{error}: {line}"));
        assert_eq!(js::stringify(parsed.fields()).unwrap(), js::stringify(expected).unwrap());
        assert_eq!(js::stringify(&through_type(kind, parsed)).unwrap(), js::stringify(expected).unwrap(), "{kind}");
    }
    assert!(refused > 500);
}

#[test]
fn every_kind_has_a_sample_and_refuses_another_version() {
    let samples = samples();
    assert_eq!(samples.len(), RowKind::ALL.len());
    for (kind, row) in samples {
        assert!(parse_row(kind, &row).is_ok(), "{kind}");
        for version in [json!(SCHEMA_VERSION + 1), Value::Null] {
            refuses(kind, json!({"schemaVersion": version}), "schemaVersion: Invalid input: expected 1");
        }
    }
}

#[test]
fn states_are_closed_sets() {
    for state in TicketState::TEXTS {
        assert!(parse_row(RowKind::Ticket, &with(RowKind::Ticket, json!({"state": state}))).is_ok(), "{state}");
    }
    for (kind, changes) in [
        (RowKind::Ticket, json!({"state": "merged"})),
        (RowKind::Ticket, json!({"state": "DONE"})),
        (RowKind::ChangeRequest, json!({"state": "merged"})),
        (RowKind::Review, json!({"verdict": "lgtm"})),
        (RowKind::Seat, json!({"role": "intern"})),
    ] {
        let key = changes.as_object().unwrap().keys().next().unwrap().clone();
        refuses(kind, changes, &format!("{key}: Invalid option"));
    }
}

/// Contract I-2.
#[test]
fn a_criterion_is_not_met_without_passing_evidence() {
    let refused = |evidence: Value| {
        let mut criterion = json!({"id": "ac-1", "text": "valid", "met": true});
        if !evidence.is_null() {
            criterion["evidence"] = evidence;
        }
        refuses(RowKind::Ticket, json!({"acceptance": [criterion]}), "acceptance.0.evidence: a met criterion needs passing evidence");
    };
    refused(Value::Null);
    refused(json!({"kind": "oracle", "oracle": {"kind": "build", "passed": false}}));
    refused(json!({"kind": "test", "name": "x", "passed": false}));
    assert!(Evidence::Ceo { at: T }.passes());
}

#[test]
fn the_rules_about_one_row() {
    use RowKind::{Decision, Incident, Review, Rfc, Seat, Ticket};
    let criterion = json!({"id": "ac-2", "text": "Docs", "met": false});
    let blocker = json!({"file": "a.ts", "severity": "blocker", "message": "m"});
    for (kind, changes, message) in [
        (Ticket, json!({"blockedBy": null}), "a blocked ticket names its blocker"),
        (Ticket, json!({"deps": ["KX-12"]}), "a ticket cannot depend on itself"),
        (Ticket, json!({"acceptance": [criterion, criterion]}), "must be unique"),
        (Ticket, json!({"estimate": 4}), "estimate: Invalid option: expected one of 1|2|3|5|8|13"),
        (Ticket, json!({"deps": ["CR-3"]}), "deps.0: expected KX-<n>"),
        // Contract I-5.
        (Rfc, json!({"approvals": [{"seat": "architect-1", "at": T}]}), "the author cannot approve their own RFC"),
        (Rfc, json!({"decision": null}), "needs a decision and an approval"),
        (Rfc, json!({"approvals": []}), "needs a decision and an approval"),
        (Rfc, json!({"state": "superseded", "supersededBy": null}), "names its successor"),
        (Review, json!({"findings": []}), "needs at least one finding"),
        (Review, json!({"verdict": "approve", "findings": [blocker]}), "cannot approve with a blocker finding"),
        (Review, json!({"diffHash": "abc"}), "expected sha-256 hex"),
        (Decision, json!({"recommendation": "maybe"}), "recommendation must be one of the options"),
        (Decision, json!({"answer": {"optionId": "maybe", "at": T}}), "answer.optionId: answer must pick one of the options"),
        (Decision, json!({"answer": null}), "only an answered decision has an answer"),
        (Decision, json!({"state": "open"}), "only an answered decision has an answer"),
        (Decision, json!({"answer": {"at": T}}), "an answer picks an option or says something"),
        (Decision, json!({"options": [{"id": "approve", "label": "Yes"}], "recommendation": null}), "Too small"),
        (Incident, json!({"postmortem": null}), "a resolved incident has a postmortem"),
        (Seat, json!({"id": "ceo"}), "ceo is reserved for the human"),
        (Seat, json!({"memoryScope": ["anything"]}), "Invalid string: must match pattern /^(project|team:|role:|file:|ticket:)/"),
    ] {
        refuses(kind, changes, message);
    }
    for (kind, changes) in [
        (Rfc, json!({"state": "draft", "approvals": [], "decision": null})),
        (Review, json!({"verdict": "approve", "findings": []})),
        (Decision, json!({"state": "open", "answer": null})),
        (Incident, json!({"state": "open", "postmortem": null})),
    ] {
        assert!(parse_row(kind, &with(kind, changes)).is_ok());
    }
}

/// Contract I-4.
#[test]
fn scopes_stay_inside_the_workspace() {
    for path in ["/etc/passwd", "~/.ssh/id_rsa", "../outside", "src/../../x", "C:/Windows", "src\\cli", "a\0b", ""] {
        assert!(!is_scope_path(path), "{path}");
        assert!(parse_row(RowKind::Ticket, &with(RowKind::Ticket, json!({"scope": [path]}))).is_err(), "{path}");
    }
    for path in ["src/**", "README.md", "a/b..c/d", ".github/workflows/*.yml"] {
        assert!(is_scope_path(path), "{path}");
    }
}

#[test]
fn a_report_passes_only_when_every_run_passed() {
    let mut report: TestReport = parse_row(RowKind::TestReport, &sample(RowKind::TestReport)).unwrap().into_row().unwrap();
    assert!(report.passed());
    let red =
        TestRun { command: "make".into(), oracle: SoulOracle { kind: OracleKind::Build, passed: false, command: None, signature: None }, duration_ms: None };
    report.runs.push(red);
    assert!(!report.passed());
    report.runs.clear();
    assert!(!report.passed());
}

#[test]
fn ids_name_their_kind() {
    assert_eq!(format_id(RowKind::Ticket, 12).unwrap(), "KX-12");
    for (id, kind) in [
        ("KX-12", Some(RowKind::Ticket)),
        ("RFC-2", Some(RowKind::Rfc)),
        ("KX-0", None),
        ("ZZ-1", None),
        ("kx-1", None),
        ("KX-1234567890", None),
        ("KX-1-2", None),
        ("KX-+1", None),
        ("-1", None),
    ] {
        assert_eq!(artifact_kind_of(id), kind, "{id}");
    }
    assert_eq!(format_id(RowKind::Ticket, 0).unwrap_err().to_string(), "org id number out of range: 0");
    assert!(format_id(RowKind::Ticket, 1_000_000_000).is_err() && format_id(RowKind::Seat, 1).is_err());
    assert_eq!(compare_ids("CR-9", "CR-10"), std::cmp::Ordering::Less);
}

#[test]
fn junk_is_an_error() {
    for junk in [Value::Null, json!(42), json!("x"), json!([]), Value::Object(Map::new())] {
        assert!(parse_row(RowKind::Ticket, &junk).is_err());
    }
}

#[test]
fn the_command_tells_a_test_from_a_build() {
    for (command, kind) in [
        ("npm test", OracleKind::Test),
        ("go  test ./...", OracleKind::Test),
        ("cargo NEXTEST run", OracleKind::Test),
        ("make all", OracleKind::Build),
        ("latest", OracleKind::Build),
    ] {
        assert_eq!(SoulOracle::kind_of(command), kind, "{command}");
    }
}
