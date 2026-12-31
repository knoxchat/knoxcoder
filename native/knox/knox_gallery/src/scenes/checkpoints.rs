// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The pages and dialogs of the Checkpoint Graph. Its content comes from the replies of the host, as in the editor.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use knox_gui::testing::Host;
use knox_util::js::iso_string;
use knox_view::State;
use knox_view::checkpoints::Tab;
use knox_view::checkpoints::dashboard::DashboardTab;
use knox_view::checkpoints::details::DetailsTab;
use knox_view::checkpoints::graph_menu::{MenuAction, MenuTarget, Prompt};
use knox_view::controller::Controller;
use knox_view::state::Route;
use serde_json::{Value, json};

use super::Scene;

const fn scene(name: &'static str) -> Scene {
    Scene { name, route: Some(Route::CheckpointGraph), set: with_recipes, draw: None }
}

pub const SCENES: &[Scene] = &[
    scene("checkpoints-graph"),
    scene("checkpoints-graph-menu"),
    scene("checkpoints-graph-details"),
    scene("checkpoints-graph-find"),
    scene("checkpoints-graph-settings"),
    scene("checkpoints-graph-prompt"),
    scene("checkpoints-graph-empty"),
    scene("checkpoints-list"),
    scene("checkpoints-list-select"),
    scene("checkpoints-list-empty"),
    scene("checkpoints-list-delete"),
    scene("checkpoints-timeline"),
    scene("checkpoints-timeline-branch"),
    scene("checkpoints-details"),
    scene("checkpoints-details-basic"),
    scene("checkpoints-details-diff"),
    scene("checkpoints-details-split"),
    scene("checkpoints-restore"),
    scene("checkpoints-restore-diff"),
    scene("checkpoints-compare"),
    scene("checkpoints-analysis"),
    scene("checkpoints-share"),
    scene("checkpoints-audit"),
    scene("checkpoints-config"),
    scene("checkpoints-dashboard"),
    scene("checkpoints-dashboard-storage"),
    scene("checkpoints-dashboard-activity"),
    scene("checkpoints-dashboard-ai"),
];

fn with_recipes(state: &mut State) {
    state.recipes.settings.enabled = true;
}

pub(super) const MINUTE: i64 = 60_000;
pub(super) const DAY: i64 = 24 * 60 * MINUTE;

pub(super) fn ago(ms: i64) -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64);
    iso_string(now - ms)
}

const STEPS: [(&str, &str, i64, &[&str], &[&str]); 9] = [
    ("Retry a request that timed out", "ai", 4 * MINUTE, &["cp-01"], &["src/net/client.rs", "src/net/retry.rs", "tests/retry.rs"]),
    ("Merge the branch with the new theme", "merge", 50 * MINUTE, &["cp-02", "cp-03"], &["src/theme/colors.css"]),
    ("Before the change of the settings page, with a description that is too long for one line", "manual", 3 * 60 * MINUTE, &["cp-04"], &["src/settings.ts"]),
    ("Try warmer colours", "branch-point", 5 * 60 * MINUTE, &["cp-04"], &["src/theme/colors.css", "assets/logo.png"]),
    ("修复登录页面的错误提示", "auto", DAY + 60 * MINUTE, &["cp-05"], &["src/login.ts"]),
    ("Split the parser", "ai", DAY + 90 * MINUTE, &["cp-06"], &["src/parser/lexer.rs", "src/parser/mod.rs"]),
    ("Remove the old build script", "manual", 3 * DAY, &["cp-07"], &["build.old.sh"]),
    ("Read the configuration once", "auto", 9 * DAY, &["cp-08"], &["src/config.rs"]),
    ("First version", "manual", 40 * DAY, &[], &["README.md", "src/main.rs"]),
];

fn id(index: usize) -> String {
    format!("cp-{index:02}")
}

fn graph() -> Value {
    let node = |(index, (description, kind, age, parents, paths)): (usize, &(&str, &str, i64, &[&str], &[&str]))| {
        json!({
            "id": id(index), "shortId": id(index), "description": description, "kind": kind, "created": ago(*age), "parents": parents,
            "changedPaths": paths, "branchId": if index == 3 { "theme" } else { "main" },
            "fileChanges": { "added": index % 2, "modified": paths.len(), "deleted": usize::from(index == 6) },
            "pinned": index == 2, "tags": if index == 5 { vec!["v1.0"] } else { vec![] }, "intent": "Make it faster", "sessionId": "session-1",
        })
    };
    json!({
        "nodes": STEPS.iter().enumerate().map(node).collect::<Vec<_>>(),
        "branches": [
            { "id": "main", "name": "main", "headCheckpointId": "cp-00", "baseCheckpointId": "cp-08", "color": "#0078d4", "isActive": true },
            { "id": "theme", "name": "warm-theme", "headCheckpointId": "cp-03", "baseCheckpointId": "cp-04", "color": "#c586c0", "isActive": false },
        ],
        "headCheckpointId": "cp-00", "hasMore": true, "stashCount": 1,
        "mergeInProgress": { "operation": "merge", "sourceName": "warm-theme", "targetName": "main", "conflictPaths": ["src/theme/colors.css"] },
    })
}

fn list() -> Value {
    let row = |(index, (description, _, age, _, paths)): (usize, &(&str, &str, i64, &[&str], &[&str]))| {
        json!({
            "id": id(index), "description": description, "dateCreated": ago(*age), "sessionId": "session-1", "pinned": index == 2,
            "tags": if index == 5 { vec!["v1.0"] } else { vec![] }, "changedPaths": paths,
            "conversationContext": { "messageContent": "Make the requests more robust: they fail when the network is slow, and then nothing is shown to the person who waits.", "timestamp": ago(DAY), "role": if index % 2 == 0 { "user" } else { "assistant" }, "sessionId": "session-1" },
            "fileStats": { "total": paths.len() + 2, "created": 2, "modified": paths.len(), "deleted": usize::from(index == 6) },
        })
    };
    let catalog = |(index, (description, _, age, ..)): (usize, &(&str, &str, i64, &[&str], &[&str]))| json!({ "id": id(index), "description": description, "dateCreated": ago(*age) });
    json!({
        "checkpoints": STEPS.iter().enumerate().map(row).collect::<Vec<_>>(), "total": 24, "hasMore": true,
        "compareCatalog": STEPS.iter().enumerate().map(catalog).collect::<Vec<_>>(),
    })
}

fn timeline() -> Value {
    let item = |(index, (description, kind, age, parents, paths)): (usize, &(&str, &str, i64, &[&str], &[&str]))| {
        json!({
            "id": id(index), "description": description, "created": ago(*age), "type": kind, "branchId": if index == 3 { "theme" } else { "main" },
            "parentId": parents.first(), "tags": if index == 5 { vec!["v1.0"] } else { vec![] }, "isIncremental": index % 2 == 0,
            "fileChanges": { "added": 2, "modified": paths.len(), "deleted": usize::from(index == 6) },
            "metadata": { "messageContent": "Make the requests more robust: they fail when the network is slow.", "role": "user" },
        })
    };
    json!({
        "success": true, "activeBranchId": "main", "checkpoints": STEPS.iter().enumerate().map(item).collect::<Vec<_>>(),
        "branches": [
            { "id": "main", "name": "main", "color": "#0078d4", "baseCheckpointId": "cp-08", "checkpoints": ["cp-00", "cp-01", "cp-02"], "isActive": true },
            { "id": "theme", "name": "warm-theme", "color": "#c586c0", "baseCheckpointId": "cp-04", "checkpoints": ["cp-03"], "isActive": false },
        ],
    })
}

const OLD: &str = "use std::time::Duration;\n\n/// Sends a request.\npub fn send(url: &str) -> Result<Reply> {\n    let client = Client::new();\n    client.get(url).send()\n}\n\nfn wait(attempt: u32) -> Duration {\n    Duration::from_millis(100)\n}\n\nfn a() {}\nfn b() {}\nfn c() {}\nfn d() {}\nfn e() {}\nfn f() {}\nfn g() {}\nfn h() {}\nfn last() -> &'static str {\n    \"the end\"\n}\n";
const NEW: &str = "use std::time::Duration;\n\n/// Sends a request, and again when it timed out. This comment is long, to see what a line does that has no room beside the numbers.\npub fn send(url: &str, attempts: u32) -> Result<Reply> {\n    let client = Client::new();\n    for attempt in 0..attempts {\n        std::thread::sleep(wait(attempt));\n        if let Ok(reply) = client.get(url).send() {\n            return Ok(reply);\n        }\n    }\n    bail!(\"no reply\")\n}\n\nfn wait(attempt: u32) -> Duration {\n    Duration::from_millis(200 * u64::from(attempt))\n}\n\nfn a() {}\nfn b() {}\nfn c() {}\nfn d() {}\nfn e() {}\nfn f() {}\nfn g() {}\nfn h() {}\nfn last() -> &'static str {\n    \"the very end\"\n}\n";
const PICTURE: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

fn diff() -> Value {
    let file = |path: &str, status: &str, old: Value, new: Value| json!({ "relativePath": path, "status": status, "oldContent": old, "newContent": new });
    let mut picture = file("assets/logo.png", "added", Value::Null, json!(PICTURE));
    picture["newEncoding"] = json!("base64");
    json!({ "success": true, "diff": {
        "oldCheckpoint": { "id": "cp-01", "description": STEPS[1].0, "created": ago(STEPS[1].2) },
        "newCheckpoint": { "id": "cp-00", "description": STEPS[0].0, "created": ago(STEPS[0].2) },
        "files": [
            file("src/net/client.rs", "modified", json!(OLD), json!(NEW)),
            file("src/net/retry.rs", "added", Value::Null, json!("pub const ATTEMPTS: u32 = 3;\n")),
            file("tests/old.rs", "deleted", json!("fn test() {}\n"), Value::Null),
            picture,
        ],
    } })
}

fn details() -> Value {
    let file =
        |path: &str, content: &str| json!({ "relativePath": path, "content": content, "encoding": "utf8", "size": content.len(), "lastModified": ago(DAY) });
    json!({ "success": true, "details": {
        "id": "cp-00", "description": STEPS[0].0, "created": ago(STEPS[0].2), "workspacePath": "/tmp/knox-fixture/project", "messageId": "message-1",
        "conversationContext": { "messageContent": "Make the requests more robust.", "timestamp": ago(DAY), "role": "user", "sessionId": "session-1" },
        "fileSnapshots": [
            file("src/net/client.rs", NEW), file("src/net/retry.rs", "pub const ATTEMPTS: u32 = 3;\n"), file("README.md", "# Fixture\n\nSome *text*.\n"),
            { "relativePath": "assets/logo.png", "content": PICTURE, "encoding": "base64", "size": 70, "lastModified": ago(DAY) },
        ],
    } })
}

fn preview() -> Value {
    let file = |path: &str, action: &str, additions: u32, deletions: u32| json!({ "relativePath": path, "action": action, "additions": additions, "deletions": deletions, "hunkCount": 2 });
    json!({ "success": true, "preview": {
        "checkpointId": "cp-02", "description": STEPS[2].0, "modified": 2, "added": 1, "deleted": 1,
        "writePaths": ["src/net/client.rs", "src/a/very/long/path/that/does/not/fit/settings.ts", "src/theme/colors.css"], "extraPaths": ["tests/retry.rs"],
        "skippedFiles": [{ "path": "assets/film.mp4", "reason": "too large" }],
        "files": [
            file("src/net/client.rs", "overwrite", 12, 4), file("src/a/very/long/path/that/does/not/fit/settings.ts", "overwrite", 1, 230),
            file("src/theme/colors.css", "create", 40, 0), file("tests/retry.rs", "delete", 0, 18),
        ],
    } })
}

fn analysis() -> Value {
    json!({ "success": true, "analysis": {
        "checkpointId": "cp-00", "generatedDescription": "Retries requests that timed out and tests it",
        "riskAssessment": { "level": "Medium", "score": 0.46, "recommendations": ["Run the tests of the network", "Review the time between two attempts"], "factors": [
            { "category": "Public interface", "description": "The signature of a public function changed", "weight": 0.4, "affectedFiles": ["src/net/client.rs"] },
            { "category": "Many lines", "description": "More than 100 lines changed in one file", "weight": 0.2, "affectedFiles": ["src/net/client.rs", "src/net/retry.rs"] },
        ] },
        "impactAnalysis": { "affectedFeatures": [
                { "name": "Network", "impactLevel": "High", "changedFiles": ["src/net/client.rs", "src/net/retry.rs"] },
                { "name": "Tests", "impactLevel": "Low", "changedFiles": ["tests/retry.rs"] },
            ], "affectedLayers": ["Network", "Tests"], "scope": "Module", "uniqueDirectories": 2, "testFilesChanged": true, "linesAdded": 120, "linesDeleted": 14 },
        "counts": { "changed": 3, "created": 1, "modified": 2, "tests": 1 },
        "groupingSuggestion": { "id": "g", "kind": "time", "groupName": "Robust requests", "rationale": "Made within ten minutes", "confidence": 0.8, "checkpointIds": ["cp-00", "cp-01"] },
    } })
}

fn shared() -> Value {
    let record = |index: i64, action: &str, outcome: &str| json!({ "id": format!("audit-{index}"), "timestamp": ago(index * 60 * MINUTE), "userId": "someone", "machineId": "fixture", "action": action, "resourceType": "checkpoint", "resourceId": id(index as usize), "outcome": outcome, "details": "{\"files\": 3}" });
    json!({ "success": true, "bundles": [
            { "id": "bundle-1", "description": "Robust requests", "sharedAt": ago(DAY), "checkpointCount": 3, "checkpointIds": ["cp-00"], "filePath": "/tmp/knox-fixture/shared/robust-requests.json", "sharedBy": "someone", "machineId": "fixture-machine", "exists": true },
            { "id": "bundle-2", "description": "Colours", "sharedAt": ago(9 * DAY), "checkpointCount": 1, "checkpointIds": ["cp-03"], "filePath": "/tmp/knox-fixture/shared/colours.json", "sharedBy": "someone", "machineId": "fixture-machine", "exists": false },
        ], "auditRecords": [record(1, "share", "success"), record(2, "import", "failure"), record(3, "restore", "denied")] })
}

fn dashboard() -> Value {
    let point = |day: i64, bytes: i64| json!({ "timestamp": ago(day * DAY), "totalBytes": bytes, "checkpointDataBytes": bytes / 2, "blobCount": 40, "checkpointCount": 24 - day });
    let bucket = |day: i64| json!({ "bucket": &ago(day * DAY)[..10], "count": (day * 7) % 11 });
    let event = |index: i64, success: bool| json!({ "timestamp": ago(index * 200 * MINUTE), "checkpointId": id(index as usize), "success": success, "durationMs": 124.4, "filesRestored": 5, "filesFailed": i64::from(!success), "error": if success { None } else { Some("The file src/main.rs is locked") } });
    let session = |index: i64| json!({ "sessionId": format!("session-{index}"), "startedAt": ago(index * DAY), "filesChanged": 4 * index, "linesAdded": 100, "linesDeleted": 20, "checkpointsCreated": 3, "rollbacks": index % 2, "durationSeconds": 754.0 });
    json!({
        "currentStorage": point(0, 48_000_000), "storageHistory": (0..14).rev().map(|day| point(day, 48_000_000 - day * 2_500_000)).collect::<Vec<_>>(),
        "creationFrequency": (0..14).rev().map(bucket).collect::<Vec<_>>(), "restorationEvents": [event(1, true), event(2, false), event(3, true)],
        "recipeMetrics": { "attempts": 12, "applied": 9, "failedVerify": 2, "reverted": 1, "llmCallsAvoided": 9, "tokensSaved": 84_000, "wrongApplyRate": 0.08, "slotReplays": 3, "nearMisses": 2, "skips": 4, "projectCount": 6, "globalCount": 2 },
        "aiSessionMetrics": [session(1), session(2), session(3)],
        "summary": { "totalCheckpointsCreated": 24, "totalRestorations": 3, "restorationSuccessRate": 66.7, "avgCreationTimeMs": 82.0, "avgRestorationTimeMs": 124.4, "totalAiSessions": 3, "avgChangesPerSession": 8.0, "totalRollbacks": 2 },
    })
}

fn config() -> Value {
    json!({ "status": "success", "config": {
        "maxCheckpoints": 100, "retentionDays": 30, "maxStorageBytes": 524_288_000, "maxFilesPerCheckpoint": 1000, "maxFileSizeBytes": 1_048_576,
        "captureBinaryFiles": true, "enableCompression": true, "encryptAtRest": false, "enableAutoCheckpoints": true, "trackedExtensions": ["rs", "ts"],
        "autoCleanup": true, "cleanupIntervalHours": 24, "autoEnabled": true, "autoMinIntervalMs": 300_000, "autoFileChangeThreshold": 5, "autoShowNotifications": false,
    } })
}

/// What the host replies. It has to be known before the page opens.
pub fn answer(scene: &str, host: &Host) {
    let is_empty = scene.ends_with("-empty");
    let folders = json!([{ "path": "/tmp/knox-fixture/project", "name": "project" }, { "path": "/tmp/knox-fixture/library", "name": "library" }]);
    let (state, count) = if is_empty { ("empty", 0) } else { ("ready", 24) };
    host.reply(
        "getCheckpointGraphShell",
        json!({ "state": state, "checkpointCount": count, "workspaceFolders": folders, "activeWorkspacePath": "/tmp/knox-fixture/project" }),
    );
    host.reply("checkpointGraph", if is_empty { json!({ "nodes": [], "branches": [] }) } else { graph() });
    host.reply("checkpointWorkingTree", if is_empty { json!([]) } else { json!(["src/net/client.rs", "src/net/new.rs"]) });
    host.reply("listCheckpoints", if is_empty { json!({ "checkpoints": [], "total": 0 }) } else { list() });
    host.reply("getCheckpointTimeline", timeline());
    host.reply("computeCheckpointDiff", diff());
    host.reply("getCheckpointDetails", details());
    host.reply("getPreviousCheckpoint", details());
    host.reply("previewRestore", preview());
    host.reply("analyzeCheckpoint", analysis());
    host.reply("suggestCheckpointGroups", json!({ "success": true, "groups": [
        { "id": "g", "kind": "session", "groupName": "Robust requests", "rationale": "Made in the same chat", "confidence": 0.8, "checkpointIds": ["cp-00", "cp-01"] },
        { "id": "h", "kind": "path", "groupName": "Theme", "rationale": "They change the same files", "confidence": 0.55, "checkpointIds": ["cp-01", "cp-03"] },
    ] }));
    host.reply("getSharedCheckpointBundles", shared());
    host.reply("getCheckpointConfig", config());
    host.reply("getPerformanceDashboard", dashboard());
}

/// Goes from the graph to what the scene shows.
pub async fn open(scene: &str, controller: &Arc<Controller>) {
    let Some(scene) = scene.strip_prefix("checkpoints-") else { return };
    let show = async |tab: Tab| {
        controller.set_checkpoint_tab(tab);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    match scene {
        "graph-menu" => controller.open_graph_menu(120., 160., MenuTarget::Row("cp-02".into())),
        "graph-details" => controller.click_graph_row("cp-00", false),
        "graph-find" => {
            controller.open_graph_find();
            controller.find_in_graph("the");
        }
        "graph-settings" => controller.toggle_graph_settings(),
        "graph-prompt" => controller.run_graph_menu(MenuAction::Ask(Prompt::CreateBranch { base: "cp-02".into() })).await,
        "list-select" | "list-delete" => {
            show(Tab::Checkpoints).await;
            controller.set_selecting_checkpoints(true);
            controller.click_checkpoint("cp-00", false);
            controller.click_checkpoint("cp-01", false);
            if scene == "list-delete" {
                controller.ask_delete_checkpoints(None);
            }
        }
        "list" | "list-empty" => show(Tab::Checkpoints).await,
        "timeline" => {
            show(Tab::Timeline).await;
            controller.toggle_timeline_branches();
            controller.toggle_timeline_item("cp-00");
        }
        "timeline-branch" => {
            show(Tab::Timeline).await;
            controller.ask_timeline_branch(Some("cp-00"));
        }
        "details" | "details-basic" | "details-diff" | "details-split" => {
            controller.open_checkpoint_details("cp-00").await;
            match scene {
                "details-basic" => controller.set_details_tab(DetailsTab::Basic),
                "details" => controller.set_details_tab(DetailsTab::Files),
                _ => controller.set_details_tab(DetailsTab::Diff),
            }
            let look = controller.store.read(|state| state.checkpoints.diff_look);
            controller.set_diff_look(knox_view::checkpoints::diff_view::DiffLook { is_unified: scene != "details-split", ..look });
        }
        "restore" => controller.open_restore_preview("cp-02", false).await,
        "restore-diff" => {
            controller.open_restore_preview("cp-02", true).await;
            controller.toggle_restore_diff().await;
        }
        "compare" => {
            controller.click_graph_row("cp-01", false);
            controller.click_graph_row("cp-00", true);
            show(Tab::Checkpoints).await;
            controller.set_selecting_checkpoints(true);
            controller.click_checkpoint("cp-00", false);
            controller.click_checkpoint("cp-01", false);
            controller.compare_selected_checkpoints().await;
        }
        "analysis" => {
            show(Tab::Analysis).await;
            controller.choose_analyzed_checkpoint("cp-00").await;
        }
        "share" => show(Tab::Share).await,
        "audit" => {
            show(Tab::Share).await;
            controller.show_share_audit(true);
            controller.toggle_audit_row("audit-1");
        }
        "config" => show(Tab::Configuration).await,
        _ => {
            let tab = match scene {
                "dashboard" => DashboardTab::Overview,
                "dashboard-storage" => DashboardTab::Storage,
                "dashboard-activity" => DashboardTab::Activity,
                "dashboard-ai" => DashboardTab::Ai,
                _ => return,
            };
            show(Tab::Dashboard).await;
            controller.set_dashboard_tab(tab);
        }
    }
}
