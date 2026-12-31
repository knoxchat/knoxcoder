// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::TestAppContext;
use knox_view::checkpoints::Tab;
use knox_view::checkpoints::dashboard::DashboardTab;
use serde_json::{Value, json};

use super::{labels, open, show};
use crate::testing::Stage;

fn button(stage: &mut Stage, part: &str) -> String {
    let labels = labels(stage, "Button");
    labels.iter().find(|label| label.contains(part)).unwrap_or_else(|| panic!("no button {part} in {labels:?}")).clone()
}

fn analysis(level: &str, score: f64) -> Value {
    json!({ "success": true, "analysis": {
        "checkpointId": "cp-0", "generatedDescription": "touched auth", "counts": { "changed": 1 },
        "riskAssessment": { "level": level, "score": score, "factors": [{ "category": "auth", "description": "login", "weight": 1.0, "affectedFiles": ["a.ts"] }], "recommendations": ["review"] },
        "impactAnalysis": { "affectedFeatures": [{ "name": "login", "impactLevel": "Medium", "changedFiles": ["a.ts"] }], "affectedLayers": ["src"], "scope": "Module", "linesAdded": 1, "linesDeleted": 1 },
    } })
}

/// K-09 and KN-375.
#[gpui::test]
fn the_analysis_shows_the_newest_checkpoint_and_its_groups(cx: &mut TestAppContext) {
    let mut stage = open(cx, 2);
    stage.host.reply("analyzeCheckpoint", analysis("Low", 1.));
    let group = |name: &str, kind: &str| json!({ "groupName": name, "kind": kind, "rationale": "nearby", "confidence": 0.9, "checkpointIds": ["cp-0"] });
    stage.host.reply("suggestCheckpointGroups", json!({ "success": true, "groups": [group("session s1", "session"), group("burst 2", "time")] }));
    show(&mut stage, Tab::Analysis);
    stage.draw();
    assert!(stage.shows("touched auth") && stage.shows("(1.0)") && stage.shows("review"));

    let first = button(&mut stage, "session s1");
    assert!(first.ends_with("Expand"), "{first}");
    stage.click(&first);
    stage.draw();
    assert!(button(&mut stage, "session s1").ends_with("Collapse"));
    assert!(stage.shows("touched auth"));
    stage.press("enter");
    assert!(button(&mut stage, "session s1").ends_with("Expand"));
}

/// K-15.
#[gpui::test]
fn shared_checkpoints_and_the_audit_trail(cx: &mut TestAppContext) {
    let mut stage = open(cx, 1);
    let bundle = |id: &str, exists: bool| json!({ "id": id, "description": id, "sharedAt": "2026-09-26T00:00:00.000Z", "checkpointCount": 3, "filePath": format!("/tmp/{id}.knoxbundle"), "machineId": "abcdef123456", "exists": exists });
    let record = |id: &str, action: &str, outcome: &str| json!({ "id": id, "timestamp": "2026-09-26T00:00:00.000Z", "userId": "u", "machineId": "m1", "action": action, "resourceType": "bundle", "resourceId": "b1234567890", "outcome": outcome, "details": "{\"n\":3}" });
    stage.host.reply("getSharedCheckpointBundles", json!({ "success": true, "bundles": [bundle("b1", true), bundle("b2", false)], "auditRecords": [record("a1", "share", "success"), record("a2", "restore", "failure")] }));
    show(&mut stage, Tab::Share);
    stage.draw();
    assert!(stage.shows("abcdef12") && stage.shows("/tmp/b1.knoxbundle"));
    assert_eq!(labels(&mut stage, "Button").iter().filter(|label| label.contains("Import")).count(), 1, "a missing file cannot be imported");

    let audit = labels(&mut stage, "Tab").pop().expect("a tab");
    stage.click(&audit);
    let row = button(&mut stage, "share, bundle/b1234567...");
    assert!(row.contains("OK") && button(&mut stage, "restore, ").contains("FAIL"));
    stage.click(&row);
    assert!(stage.shows("bundle / b1234567890") && stage.shows("\"n\":3"));
    stage.click(&row);
    assert!(!stage.shows("\"n\":3"));
}

const SELECT_ALL: &str = if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" };

/// K-16.
#[gpui::test]
fn the_settings_say_what_is_wrong_and_are_saved(cx: &mut TestAppContext) {
    let mut stage = open(cx, 1);
    stage.cx.simulate_resize(gpui::size(gpui::px(500.), gpui::px(2000.)));
    stage.host.reply(
        "getCheckpointConfig",
        json!({ "status": "success", "config": { "maxCheckpoints": 100, "maxStorageBytes": 1_048_576, "autoCleanup": true, "cleanupIntervalHours": 24 } }),
    );
    stage.host.reply("saveCheckpointConfig", json!({ "status": "success" }));
    show(&mut stage, Tab::Configuration);
    stage.draw();
    let save = button(&mut stage, "Save");
    assert!(stage.find(&save).is_disabled);
    let fields: Vec<_> = stage.nodes().into_iter().filter(|node| matches!(&*node.role, "TextInput" | "SpinButton" | "NumberInput")).collect();
    let field = |value: &str| fields.iter().find(|node| node.value == value).unwrap_or_else(|| panic!("{value} in {fields:#?}")).bounds.center();

    stage.click_at(field("1.0 MB"));
    stage.press(SELECT_ALL);
    stage.cx.simulate_input("lots");
    stage.settle();
    stage.draw();
    assert!(stage.find(&save).is_disabled && stage.shows("nsaved"));
    stage.press(SELECT_ALL);
    stage.cx.simulate_input("2048mb");
    stage.press("tab");
    stage.draw();
    assert!(stage.shows("2.0 GB"), "the size is shown in the largest unit when the field is left");

    stage.click_at(field("100"));
    stage.press(SELECT_ALL);
    stage.cx.simulate_input("50");
    stage.settle();
    stage.draw();
    stage.click(&save);
    stage.draw();
    let saved = &stage.host.sent("saveCheckpointConfig")[0]["config"];
    assert_eq!((&saved["maxCheckpoints"], &saved["maxStorageBytes"]), (&json!(50), &json!(2_147_483_648_u64)));
    assert!(!stage.shows("nsaved"));
}

fn dashboard() -> Value {
    let session = |index: usize| json!({ "sessionId": format!("session-{index}-xyz"), "startedAt": "2026-09-26T00:00:00.000Z", "filesChanged": index, "linesAdded": 3, "linesDeleted": 1, "checkpointsCreated": 1, "rollbacks": if index == 0 { 2 } else { 0 }, "durationSeconds": 90.0 });
    let event = |index: usize| json!({ "timestamp": "2026-09-26T00:00:00.000Z", "checkpointId": format!("checkpoint-{index}"), "success": index != 0, "durationMs": 1500.0, "filesRestored": 2, "filesFailed": 0 });
    json!({
        "currentStorage": { "totalBytes": 1_048_576, "checkpointCount": 3, "blobCount": 7 }, "storageHistory": [{ "timestamp": "2026-09-26T00:00:00.000Z", "totalBytes": 1024, "checkpointCount": 1 }],
        "creationFrequency": [{ "bucket": "2026-09-26", "count": 2 }], "restorationEvents": (0..15).map(event).collect::<Vec<_>>(), "aiSessionMetrics": (0..7).map(session).collect::<Vec<_>>(),
        "summary": { "totalCheckpointsCreated": 4, "totalRestorations": 15, "restorationSuccessRate": 80.0, "avgCreationTimeMs": 12.4, "totalAiSessions": 7, "avgChangesPerSession": 2.0, "totalRollbacks": 2 },
    })
}

/// K-14.
#[gpui::test]
fn the_dashboard_has_cards_charts_restorations_and_sessions(cx: &mut TestAppContext) {
    let mut stage = open(cx, 1);
    show(&mut stage, Tab::Dashboard);
    stage.draw();
    assert!(labels(&mut stage, "Status").iter().any(|label| label.contains("No ")), "it says that there is nothing");
    stage.host.reply("getPerformanceDashboard", dashboard());
    show(&mut stage, Tab::Graph);
    show(&mut stage, Tab::Dashboard);
    stage.draw();
    assert!(stage.shows("12ms") && stage.shows("1 MB"));
    let mut tab = |tab: DashboardTab| {
        stage.controller.set_dashboard_tab(tab);
        stage.draw();
        stage.nodes()
    };
    let storage = tab(DashboardTab::Storage);
    assert!(storage.iter().any(|node| node.label.contains("7 blobs")) && storage.iter().any(|node| node.role == "Image" && !node.label.is_empty()));
    let activity = tab(DashboardTab::Activity);
    assert!(activity.iter().any(|node| node.role == "ListItem" && node.label.contains("1.5s")));
    let sessions = tab(DashboardTab::Ai);
    assert_eq!(sessions.iter().filter(|node| node.role == "Group" && node.label.starts_with("session-")).count(), 5);
}

/// The names that a screen reader needs (`knoxGuiA11y.test.ts`): each control on each page has one.
#[gpui::test]
fn every_control_of_every_page_has_a_name(cx: &mut TestAppContext) {
    let mut stage = open(cx, 3);
    stage.host.reply("analyzeCheckpoint", analysis("Low", 1.));
    stage.host.reply("suggestCheckpointGroups", json!({ "success": true, "groups": [] }));
    stage.host.reply("getSharedCheckpointBundles", json!({ "success": true, "bundles": [], "auditRecords": [] }));
    stage.host.reply("getCheckpointConfig", json!({ "status": "success", "config": {} }));
    stage.host.reply("getPerformanceDashboard", dashboard());
    for tab in Tab::ALL {
        show(&mut stage, tab);
        stage.draw();
        let controls = ["Button", "Tab", "TabList", "CheckBox", "Switch", "TextInput", "ComboBox", "Splitter", "List", "Grid", "ListItem", "Dialog"];
        for node in stage.nodes().iter().filter(|node| controls.contains(&&*node.role)) {
            assert!(!node.label.is_empty(), "{tab:?}: {node:?}");
        }
    }
}
