// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The page of the Department and its settings. Their content comes from the replies of the host, as in the editor.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use knox_gui::testing::Host;
use knox_types::protocol::org::OrgCeoAction;
use knox_view::controller::Controller;
use knox_view::org::OrgTab;
use knox_view::org::detail::Rounds;
use knox_view::org::settings::Item;
use knox_view::state::{Route, SettingsTab};
use serde_json::{Value, json};

use super::Scene;

const fn scene(name: &'static str) -> Scene {
    Scene { name, route: Some(Route::Department), set: |_| {}, draw: None }
}

const fn settings(name: &'static str) -> Scene {
    Scene { route: Some(Route::Config), ..scene(name) }
}

pub const SCENES: &[Scene] = &[
    scene("department-board"),
    scene("department-refused"),
    scene("department-empty"),
    scene("department-off"),
    scene("department-failed"),
    scene("department-chart"),
    scene("department-inbox"),
    scene("department-ledger"),
    scene("department-ticket"),
    scene("department-ticket-reviews"),
    scene("department-artifact"),
    settings("department-settings"),
    settings("department-settings-open"),
    settings("department-settings-problems"),
];

const HOUR: i64 = 60 * 60 * 1000;

fn ago(ms: i64) -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64) - ms
}

fn board() -> Value {
    let card = |id: u32, title: &str, state: &str, column: &str, team: &str, more: Value| {
        let mut card =
            json!({ "id": format!("KX-{id}"), "title": title, "state": state, "column": column, "priority": "P2", "risk": "L1", "team": team, "acTotal": 2 });
        if let (Some(card), Value::Object(more)) = (card.as_object_mut(), more) {
            card.extend(more);
        }
        card
    };
    let mut cards = vec![
        card(
            1,
            "Add a --verbose flag",
            "in_review",
            "in_review",
            "core",
            json!({ "priority": "P1", "estimate": 2, "assignee": "engineer-1", "epicId": "EP-1",
            "budget": { "usedTokens": 82_000, "allowanceTokens": 100_000, "costUsd": 0.42 }, "oracle": "pass", "acMet": 1 }),
        ),
        card(
            2,
            "Describe the flags in the manual, with an example for each of them",
            "blocked",
            "triaged",
            "",
            json!({ "priority": "P3", "risk": "L0", "flag": "blocked" }),
        ),
        card(
            3,
            "Retry a request that timed out",
            "in_progress",
            "in_progress",
            "core",
            json!({ "priority": "P0", "risk": "L3", "assignee": "engineer-2", "estimate": 5,
            "budget": { "usedTokens": 130_000, "allowanceTokens": 100_000 }, "oracle": "fail", "flag": "over_budget" }),
        ),
        card(
            4,
            "修复登录页面的错误提示",
            "landed",
            "landed",
            "web",
            json!({ "assignee": "engineer-3", "acMet": 2, "budget": { "usedTokens": 20_000, "allowanceTokens": 100_000 }, "oracle": "unverified" }),
        ),
        card(5, "Design the new settings page", "needs_design", "needs_design", "web", json!({ "assignee": "designer" })),
    ];
    cards.extend((10..60).map(|id| card(id, &format!("Finished work {id}"), "done", "done", "core", json!({ "acMet": 2, "assignee": "engineer-1" }))));
    let seat = |id: &str, role: &str, team: Option<&str>, tier: &str, more: Value| {
        let mut seat = json!({ "id": id, "role": role, "team": team, "tier": tier });
        if let (Some(seat), Value::Object(more)) = (seat.as_object_mut(), more) {
            seat.extend(more);
        }
        seat
    };
    json!({
        "enabled": true, "ok": true, "preset": "standard", "seq": 7,
        "teams": [{ "id": "core", "name": "Core", "lead": "tech-lead" }, { "id": "web", "name": "Web", "lead": "web-lead" }],
        "cards": cards,
        "seats": [
            seat("head-of-engineering", "head-of-engineering", None, "top", json!({ "holder": "human" })),
            seat("engineering-manager", "engineering-manager", None, "mid", json!({ "status": "waiting", "model": "fake-large" })),
            seat("tech-lead", "tech-lead", Some("core"), "top", json!({ "status": "working", "ticketId": "KX-1", "model": "fake-large" })),
            seat("engineer-1", "engineer", Some("core"), "mid", json!({ "status": "working", "ticketId": "KX-1", "model": "fake-medium-with-a-long-name" })),
            seat("engineer-2", "engineer", Some("core"), "mid", json!({ "status": "parked", "onDemand": true })),
            seat("designer", "designer", Some("web"), "mid", json!({ "background": true })),
        ],
        "epics": [{ "id": "EP-1", "title": "Better flags", "state": "open", "tickets": 2 }, { "id": "EP-2", "title": "Network", "state": "open", "tickets": 1 }],
        "inbox": [
            { "id": "DR-1", "kind": "decision", "title": "Which name should the flag have?", "from": "engineering-manager", "recommendation": "a", "blocking": ["KX-2", "KX-3"], "deadline": ago(-3 * HOUR),
              "options": [{ "id": "a", "label": "--verbose", "consequence": "Longer, but known from other tools" }, { "id": "b", "label": "-v" }] },
            { "id": "KX-1", "kind": "review", "title": "Review: Add a --verbose flag", "from": "engineer-1", "seat": "tech-lead", "changeRequestId": "CR-1", "diffHash": "0123456789abcdef" },
            { "id": "KX-4", "kind": "acceptance", "title": "修复登录页面的错误提示", "from": "engineer-3" },
        ],
    })
}

fn patch() -> String {
    let long = "x".repeat(140);
    let generated: String = (0..60).map(|line| format!("+line {line}\n")).collect();
    format!(
        "diff --git a/src/cli.rs b/src/cli.rs\nindex 1111111..2222222 100644\n--- a/src/cli.rs\n+++ b/src/cli.rs\n@@ -10,6 +10,8 @@ fn main() {{\n     let args = args();\n-    run(args);\n+    let verbose = args.has(\"--verbose\");\n+    run(args, verbose); // {long}\n }}\n\
         diff --git a/docs/flags.md b/docs/flags.md\nnew file mode 100644\n--- /dev/null\n+++ b/docs/flags.md\n@@ -0,0 +1,60 @@\n{generated}"
    )
}

fn events() -> Value {
    let event = |(index, (actor, op)): (usize, &(&str, &str))| json!({ "seq": index, "at": ago(HOUR * (9 - index as i64)), "actor": actor, "kind": "ticket", "id": "KX-1", "op": op, "reason": if index == 2 { Some("the check is green") } else { None } });
    Value::Array([("engineering-manager", "created"), ("engineer-1", "in_progress"), ("engineer-1", "in_review")].iter().enumerate().map(event).collect())
}

fn ticket() -> Value {
    json!({
        "kind": "ticket",
        "ticket": { "id": "KX-1", "title": "Add a --verbose flag", "type": "feature", "state": "in_review", "priority": "P1", "risk": "L1", "estimate": 2, "assignee": "engineer-1",
            "reporter": "engineering-manager", "epicId": "EP-1", "description": "The tool says nothing while it works.\n\nShow each step with --verbose.", "scope": ["src/cli.rs", "docs/**"],
            "deps": ["KX-2"], "blockedBy": ["KX-3"],
            "acceptance": [{ "id": "1", "text": "--verbose shows each step", "met": true, "evidence": "cargo test cli::verbose" }, { "id": "2", "text": "The manual describes the flag" }] },
        "ceoTransitions": ["accepted", "changes_requested", "blocked", "cancelled"],
        "timeline": events(),
        "changeRequest": { "id": "CR-1", "author": "engineer-1", "branch": "knox/KX-1", "state": "open", "headDiffHash": "0123456789abcdef0123456789abcdef", "patch": patch(), "patchTruncated": true,
            "diffstat": { "src/cli.rs": { "added": 2, "removed": 1 } }, "oracles": [{ "kind": "typecheck", "passed": true }, { "kind": "test", "passed": false, "command": "cargo test" }] },
        "reviews": [
            { "id": "RV-2", "reviewer": "tech-lead", "verdict": "request_changes", "current": true, "createdAt": ago(HOUR),
              "findings": [{ "file": "src/cli.rs", "line": 12, "severity": "blocker", "message": "The flag is read twice." }, { "file": "docs/flags.md", "severity": "nit", "message": "One more example would help." }] },
            { "id": "RV-1", "reviewer": "tech-lead", "verdict": "approve", "current": false, "createdAt": ago(5 * HOUR), "findings": [{ "file": "src/cli.rs", "severity": "suggestion", "message": "Name it verbose." }] },
        ],
        "testReports": [{ "id": "TR-1", "seat": "qa-engineer", "current": true, "createdAt": ago(HOUR), "newTests": ["tests/verbose.rs"],
            "runs": [{ "command": "cargo test", "passed": true, "durationMs": 1200 }, { "command": "cargo test --ignored", "passed": false, "durationMs": 64_000 }] }],
        "ledger": spent(3),
        "handoffs": [{ "id": "HO-1", "from": "engineer-2", "to": "engineer-1", "reason": "context", "nextStep": "Write the manual", "createdAt": ago(6 * HOUR) }],
        "memos": [{ "id": "ME-1", "from": "ceo", "subject": "The name", "body": "Take --verbose, as other tools do.", "createdAt": ago(4 * HOUR) }],
        "history": {
            "rounds": [
                { "n": 1, "at": ago(7 * HOUR), "seat": "engineer-1", "files": 1, "passed": false, "reviews": ["RV-1"] },
                { "n": 2, "at": ago(2 * HOUR), "seat": "engineer-1", "files": 2, "passed": true, "attempt": 2, "reviews": ["RV-2"] },
            ],
            "landing": { "changeRequestId": "CR-1", "checkpointId": "cp-01", "at": ago(HOUR), "status": "reverted", "reason": "The check was red after it landed.", "cited": 2, "learned": 1 },
        },
    })
}

fn spent(count: i64) -> Value {
    let row = |index: i64| {
        json!({ "id": format!("S-{index}"), "seat": if index % 3 == 0 { "tech-lead" } else { "engineer-1" }, "ticketId": "KX-1", "epicId": "EP-1", "model": "fake-medium", "tokensIn": 42_000 + index, "tokensOut": 1_800,
            "costUsd": 0.12, "wallMs": 95_000, "steps": 14, "oracle": if index == 1 { "fail" } else { "pass" }, "at": ago(HOUR * index) })
    };
    Value::Array((0..count).map(row).collect())
}

fn ledger() -> Value {
    let group = |key: &str, red: u32| json!({ "key": key, "tokensIn": 1_250_000, "tokensOut": 48_000, "costUsd": 3.75, "wallMs": 5_400_000, "steps": 210, "sessions": 14, "redOracles": red });
    json!({ "total": group("total", 2), "byEpic": [group("EP-1", 0), group("EP-2", 2)], "bySeat": [group("engineer-1", 2), group("tech-lead", 0)],
            "byModel": [group("fake-medium-with-a-long-name", 2)], "recent": spent(40) })
}

fn config(has_problems: bool) -> Value {
    json!({
        "workspace": "/tmp/knox-fixture",
        "problem": null,
        "errors": if has_problems { vec!["teams[0].lead: no seat has the id tech-leed"] } else { vec![] },
        "warnings": if has_problems { vec!["seats[1]: no model of the tier mid is configured"] } else { vec![] },
        "file": { "path": ".knoxcoder/org/org.yaml", "uri": "file:///tmp/knox-fixture/.knoxcoder/org/org.yaml", "exists": true, "hash": "h1" },
        "preset": "standard",
        "headcount": { "seatsInFlight": 3, "worktrees": 6, "background": 2 }, "headcountCaps": { "seatsInFlight": 8, "worktrees": 32, "background": 2 },
        "epicTokens": 2_000_000,
        "worktree": { "link": [".venv", "target"], "linkDependencies": true },
        "riskyPaths": ["src/billing/**"], "builtinRiskyPaths": [".github/**", "**/migrations/**"],
        "dependencies": { "allowLicenses": ["Zlib"], "builtinAllow": ["MIT", "Apache-2.0"], "builtinDeny": ["AGPL-*"], "auditCargo": true },
        "models": { "low": [], "mid": ["gone"], "top": [], "pins": { "engineer": "fake-medium" } },
        "teamsFromFile": true, "teams": [{ "id": "core", "name": "Core", "lead": "tech-lead", "owns": ["**"] }],
        "seatsFromFile": true,
        "seats": [{ "id": "tech-lead", "charter": "tech-lead", "team": "core" }, { "id": "engineer", "charter": "engineer", "team": "core", "count": 2 }],
        "charters": [
            { "name": "engineer", "description": "Builds what a ticket asks for", "role": "engineer", "tier": "mid", "authority": ["code.write"], "origin": "builtin", "uri": "file:///tmp/knox-fixture/engineer.md", "seats": ["engineer-1", "engineer-2"] },
            { "name": "tech-lead", "description": "Reviews each change", "role": "tech-lead", "tier": "top", "readonly": true, "authority": ["pr.approve"], "origin": "workspace", "candidate": true,
              "uri": "file:///tmp/knox-fixture/tech-lead.md", "seats": ["tech-lead"] },
        ],
        "paths": { "rolesDir": ".knoxcoder/org/roles", "globalRolesDir": "/tmp/knox-fixture/org/roles", "adrDir": ".knoxcoder/org/adr", "stateDir": "/tmp/knox-fixture/org/p" },
    })
}

fn insights() -> Value {
    let rate = |k: u32, n: u32| json!({ "k": k, "n": n });
    let score = |seat: &str| json!({ "seat": seat, "role": "engineer", "tickets": 12, "sessions": 30, "firstPass": rate(8, 12), "redOracle": rate(3, 30), "reopen": rate(0, 12), "bounces": 1, "tokens": 1_250_000 });
    let item = |id: &str, title: &str, milestone: &str, state: &str| json!({ "id": id, "title": title, "milestone": milestone, "state": state });
    json!({ "scorecards": [score("engineer-1"), score("engineer-2")], "roadmap": { "id": "RM-1", "title": "Autumn", "goal": "A tool that says what it does", "start": ago(300 * HOUR), "end": ago(-900 * HOUR),
        "budgetTokens": 9_000_000, "spentTokens": 1_300_000, "items": [item("i1", "Better flags", "M1", "in_progress"), item("i2", "Network", "M2", "planned")] } })
}

pub fn answer(scene: &str, host: &Host) {
    let Some(scene) = scene.strip_prefix("department-") else { return };
    match scene {
        "off" => host.reply("org/board", json!({ "enabled": false })),
        "failed" => host.reply("org/board", json!({ "enabled": true, "ok": false, "error": "org.yaml: teams[0].lead: no seat has the id tech-leed" })),
        "empty" => host.reply("org/board", json!({ "enabled": true, "ok": true, "preset": "solo", "warnings": ["No model is configured for the tier top."] })),
        "refused" => {
            let mut board = board();
            board["paused"] = json!(true);
            host.reply("org/board", board);
        }
        _ => host.reply("org/board", board()),
    }
    let artifact = json!({ "kind": "artifact", "artifactKind": "design_doc", "id": "DD-1", "row": { "id": "DD-1", "title": "The settings page", "options": ["tabs", "one page"], "cost": 2 }, "timeline": events() });
    host.reply("org/artifact", if scene == "artifact" { artifact } else { ticket() });
    host.reply("org/ledger", ledger());
    host.reply("org/action", json!({ "ok": false, "error": "Nothing is waiting to continue." }));
    host.reply("org/ticketDiff", json!({ "diff": "--- a/src/cli.rs\n+++ b/src/cli.rs\n@@ -1 +1 @@\n-    let v = args.has(\"-v\");\n+    let verbose = args.has(\"--verbose\");\n", "truncated": true }));
    host.reply("org/config", config(scene == "settings-problems"));
    host.reply("org/configSet", json!({ "ok": false, "error": "headcount.seatsInFlight: at most 8" }));
    host.reply("org/insights", insights());
    host.reply("knox/orgSettings", json!({ "enabled": true, "preset": "auto", "verifyCommand": "npm test" }));
}

/// Goes from the first page to what the scene shows.
pub async fn open(scene: &str, controller: &Arc<Controller>) {
    let Some(scene) = scene.strip_prefix("department-") else { return };
    let wait = async || tokio::time::sleep(Duration::from_millis(200)).await;
    match scene {
        "refused" => {
            controller.run_org_action(OrgCeoAction::Continue).await;
        }
        "chart" => controller.set_org_tab(OrgTab::Chart),
        "inbox" => controller.set_org_tab(OrgTab::Inbox),
        "ledger" => controller.set_org_tab(OrgTab::Ledger),
        "ticket" | "ticket-reviews" => {
            controller.open_org_artifact("KX-1");
            wait().await;
            controller.show_org_rounds("KX-1", Rounds { from: 1, to: 2 });
            if scene == "ticket-reviews" {
                // What is below the diff shows then.
                controller.toggle_org_file("src/cli.rs");
                controller.toggle_org_file("docs/flags.md");
            }
        }
        "artifact" => controller.open_org_artifact("DD-1"),
        "settings" | "settings-open" | "settings-problems" => {
            controller.set_settings_tab(SettingsTab::Department);
            wait().await;
            if scene == "settings-open" {
                controller.toggle_org_item(&Item::RoleModels);
                controller.toggle_org_item(&Item::BuiltinRiskyPaths);
                controller.toggle_org_item(&Item::Role("engineer".into()));
            }
        }
        _ => {}
    }
    wait().await;
}
