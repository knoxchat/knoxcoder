// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::TestAppContext;
use knox_view::state::memory::MemoryTab;
use serde_json::json;

use super::{choose, click_last, open, type_into};
use crate::testing::Stage;

fn settings(cx: &mut TestAppContext) -> Stage {
    let replies = [
        ("brain/getConfig", json!({ "config": { "retrieval_top_k": 50, "wm_inject_min_relevance": 0.35, "auto_extract_enabled": true } })),
        ("knox/recipeSettings", json!({ "enabled": true, "autoReplay": "ask", "selfImprove": false })),
    ];
    let mut stage = open(cx, MemoryTab::Settings, replies);
    stage.cx.simulate_resize(gpui::size(gpui::px(400.), gpui::px(5000.)));
    stage.settle();
    stage
}

fn value(stage: &mut Stage, label: &str) -> String {
    stage.nodes().into_iter().find(|node| node.role == "TextInput" && node.label == label).unwrap_or_else(|| panic!("no field {label}")).value
}

/// M-06: the settings of the memory wait for their values, those of the recipes do not.
#[gpui::test]
fn the_settings_load(cx: &mut TestAppContext) {
    let mut stage = settings(cx);
    assert!(stage.shows("Memory Brain") && stage.shows("Inject cap"));
    stage.update(|state| (state.memory.settings.config, state.memory.settings.is_loading) = (None, true));
    assert!(stage.shows("Remember verified work") && !stage.shows("Memory Brain"));
}

/// A number that is not allowed goes back, another one is saved and says so.
#[gpui::test]
fn a_number_is_checked_and_saved(cx: &mut TestAppContext) {
    let mut stage = settings(cx);
    stage.host.reply("brain/updateConfig", json!({ "success": true }));
    type_into(&mut stage, "Inject cap", "2");
    assert_eq!(value(&mut stage, "Inject cap"), "2");
    stage.press("tab");
    assert_eq!(value(&mut stage, "Inject cap"), "50");
    assert!(stage.host.sent("brain/updateConfig").is_empty());
    type_into(&mut stage, "Inject cap", "30");
    stage.press("enter");
    assert_eq!(stage.host.sent("brain/updateConfig"), [json!({ "key": "retrieval_top_k", "value": "30" })]);
    assert_eq!(stage.state(|state| state.memory.settings.saved.clone()).as_deref(), Some("retrieval_top_k"));
    stage.press("up tab");
    assert_eq!(value(&mut stage, "Inject cap"), "31");
    assert_eq!(stage.host.sent("brain/updateConfig").len(), 2);
}

/// What only experts need is folded, and settings that no longer do anything are not there at all.
#[gpui::test]
fn the_expert_settings_are_folded(cx: &mut TestAppContext) {
    let mut stage = settings(cx);
    assert!(!stage.shows("Calibrated θ"));
    stage.click("Expert retrieval");
    assert_eq!(value(&mut stage, "Calibrated θ"), "35");
    let keys: Vec<_> = knox_view::memory::settings::EXPERT.iter().flat_map(|group| group.fields).map(|field| field.key).collect();
    for left_over in ["compression_ratio_hot", "hot_to_warm_hours", "warm_to_cold_days", "cold_prune_days"] {
        assert!(!keys.contains(&left_over), "{left_over}");
    }
}

#[gpui::test]
fn switches_and_choices(cx: &mut TestAppContext) {
    let mut stage = settings(cx);
    stage.host.reply("knox/memoryBrainSettingsSet", json!({ "enabled": false, "workspaceEnabled": true }));
    stage.click("Memory Brain");
    assert_eq!(stage.host.sent("knox/memoryBrainSettingsSet"), [json!({ "enabled": false })]);
    let switch = |stage: &mut Stage, label: &str| stage.nodes().into_iter().find(|node| node.role == "Switch" && node.label == label).expect("a switch");
    assert_eq!(switch(&mut stage, "Memory Brain").is_on, Some(false));
    stage.host.reply("knox/recipeSettingsSet", json!({ "enabled": true, "autoReplay": "exact", "selfImprove": false }));
    choose(&mut stage, "Reuse a recipe on a repeat task: Ask me first", "Automatic");
    assert_eq!(stage.host.sent("knox/recipeSettingsSet").pop().expect("a change")["autoReplay"], json!("exact"));
}

/// Purging waits for a yes.
#[gpui::test]
fn purging_asks_first(cx: &mut TestAppContext) {
    let mut stage = settings(cx);
    stage.host.reply("brain/heal", json!([]));
    stage.click("Purge Expired Memories");
    assert!(stage.shows("Confirm"));
    stage.press("escape");
    assert!(stage.state(|state| state.memory.settings.asking.is_none()));
    stage.click("Purge Expired Memories");
    assert!(stage.host.sent("brain/heal").is_empty());
    click_last(&mut stage, "Purge Expired Memories");
    assert_eq!(stage.host.sent("brain/heal"), [json!({ "action": "prune_expired" })]);
    assert!(stage.state(|state| state.memory.settings.result.as_ref().is_some_and(|result| !result.is_error)));
}

/// The passwords are not told to a screen reader, and one that was used is forgotten.
#[gpui::test]
fn a_backup_with_a_password(cx: &mut TestAppContext) {
    let mut stage = settings(cx);
    stage.host.reply("brain/export", json!({ "data": "{}", "encrypted": true }));
    let label = "Export password (optional)";
    let field = stage.nodes().into_iter().find(|node| node.role == "PasswordInput" && node.label == label).expect("a field");
    stage.click_at(field.bounds.center());
    stage.cx.simulate_input("not-a-real-one");
    stage.settle();
    assert!(!stage.shows("not-a-real-one"));
    stage.click("Export Data");
    assert_eq!(stage.host.sent("brain/export"), [json!({ "password": "not-a-real-one" })]);
    assert!(stage.state(|state| state.memory.settings.export_password.is_empty()));
}

/// The file is read when the user picked it. One that is no backup, or that cannot be read, is told.
#[gpui::test]
fn a_backup_is_picked_and_added(cx: &mut TestAppContext) {
    let mut stage = settings(cx);
    stage.host.reply("brain/import", json!({ "result": "Added 3 memories" }));
    let folder = tempfile::tempdir().expect("a folder");
    let file = folder.path().join("backup.json");
    let pick = |stage: &mut Stage, path: std::path::PathBuf| {
        stage.click("Import Data");
        stage.cx.simulate_path_prompt_response(|_| Some(vec![path]));
        // The backup is read on another thread.
        for _ in 0..100 {
            stage.settle();
            if stage.state(|state| state.memory.settings.result.is_some()) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no result");
    };
    pick(&mut stage, folder.path().join("missing.json"));
    assert!(stage.state(|state| state.memory.settings.result.as_ref().is_some_and(|result| result.is_error)));
    assert!(stage.host.sent("brain/import").is_empty());
    click_last(&mut stage, "Close");
    std::fs::write(&file, r#"{ "version": "1.0", "memories": [] }"#).expect("a file");
    pick(&mut stage, file);
    assert_eq!(stage.host.sent("brain/import").len(), 1);
    assert!(stage.shows("Added 3 memories"));
}
