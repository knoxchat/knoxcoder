// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::TestAppContext;
use knox_view::state::memory::MemoryTab;
use serde_json::{Value, json};

use super::{choose, click_last, labels, open, type_into};
use crate::testing::Stage;

fn recipe(id: &str, title: &str, status: &str, more: Value) -> Value {
    let mut recipe = json!({ "id": id, "title": title, "status": status, "scope": "project", "uses": 1, "ok": 1, "reverted": 0, "failedVerify": 0, "files": 1, "sourceCheckpointIds": [], "updatedAt": "2026-09-26T00:00:00Z" });
    if let (Some(fields), Value::Object(more)) = (recipe.as_object_mut(), more) {
        fields.extend(more);
    }
    recipe
}

fn tab(cx: &mut TestAppContext, list: Value) -> Stage {
    let settings = json!({ "enabled": true, "autoReplay": "ask", "selfImprove": false });
    let mut stage = open(cx, MemoryTab::Recipes, [("knox/recipeSettings", settings), ("knox/recipeList", list)]);
    stage.cx.simulate_resize(gpui::size(gpui::px(400.), gpui::px(2400.)));
    stage.controller.store.update(|state| state.recipes.settings.enabled = true);
    stage.draw();
    stage
}

/// The labels of the buttons in the row of a recipe.
fn buttons(stage: &mut Stage, title: &str) -> Vec<String> {
    let area = stage.nodes().into_iter().find(|node| node.role == "ListItem" && node.label == title).expect("a row").bounds;
    stage.nodes().into_iter().filter(|node| node.role == "Button" && area.contains(&node.bounds.center())).map(|node| node.label).collect()
}

/// KN-376: without recipes the tab says how one is made, and why the last turn left none.
#[gpui::test]
fn a_tab_without_recipes(cx: &mut TestAppContext) {
    let capture = json!({ "captured": false, "reason": "no_mutation", "at": "2026-09-26T00:00:00Z" });
    let found = json!({ "mode": "suggest", "why": "similar", "title": "Create Button", "score": 0.62, "replayable": false, "at": "2026-09-26T00:00:00Z" });
    let mut stage = tab(cx, json!({ "recipes": [], "lastCapture": capture, "lastMatch": found }));
    for text in ["Sending the same chat message twice does not create one", "did not edit files", "Create Button", "Save as recipe"] {
        assert!(stage.shows(text), "{text}");
    }
    assert!(!stage.shows("Don't save"));
}

/// What was captured is told here, and not in the chat.
#[gpui::test]
fn a_captured_recipe_can_be_refused(cx: &mut TestAppContext) {
    let capture = json!({ "captured": true, "title": "Add lint script", "status": "candidate", "at": "2026-09-26T00:00:00Z" });
    let mut stage = tab(cx, json!({ "recipes": [], "lastCapture": capture }));
    assert!(stage.shows("Add lint script"));
    stage.click("Don't save");
    assert_eq!(stage.host.sent("knox/recipeRefuse").len(), 1);

    let mut chat = Stage::open(cx, None);
    chat.update(|state| (state.setup_complete, state.recipes.capture) = (true, serde_json::from_value(capture).ok()));
    assert!(!chat.shows("Add lint script"));
}

#[gpui::test]
fn each_status_has_its_buttons(cx: &mut TestAppContext) {
    let list = json!([
        recipe("rec1", "Add lint script", "verified", json!({ "uses": 5, "skillEligible": true, "sourceCheckpointIds": ["abcdef1234"] })),
        recipe("rec2", "Old recipe", "retired", json!({})),
        recipe("rec3", "Lint candidate", "candidate", json!({ "oracleKind": "build" })),
        recipe("rec4", "Paused recipe", "quarantined", json!({})),
    ]);
    let mut stage = tab(cx, json!({ "recipes": list }));
    assert!(stage.shows("4 recipes"));
    let verified = buttons(&mut stage, "Add lint script");
    for label in ["Show details for \"Add lint script\"", "Pin", "Preview", "Replay", "Quarantine", "Retire", "Save as project skill"] {
        assert!(verified.iter().any(|button| button == label), "{label}: {verified:?}");
    }
    assert!(verified.iter().any(|button| button.contains("abcdef12") && !button.contains("abcdef123")));
    assert_eq!(buttons(&mut stage, "Old recipe"), ["Show details for \"Old recipe\""]);
    assert!(buttons(&mut stage, "Lint candidate").iter().any(|button| button == "Verify"));
    assert!(buttons(&mut stage, "Paused recipe").iter().any(|button| button == "Restore"));
    choose(&mut stage, "All statuses", "Candidate");
    assert_eq!(labels(&mut stage, "ListItem"), ["Lint candidate"]);
    choose(&mut stage, "All statuses: Candidate", "All statuses");
    type_into(&mut stage, "Search title, intent, or paths…", "paused");
    assert_eq!(labels(&mut stage, "ListItem"), ["Paused recipe"]);
}

fn family() -> Value {
    json!([
        recipe(
            "fam-a",
            "Create Button",
            "verified",
            json!({
                "familyId": "fam1", "slots": [{ "name": "componentName", "kind": "identifier" }], "slotValues": { "componentName": "Button" }, "intentText": "create a Button component",
                "preconditions": [{ "kind": "file_exists", "value": "package.json" }], "sourceCheckpointIds": ["abcdef1234", "bcdefa1234"], "memoryId": 7, "oracleKind": "test",
            "steps": [{ "kind": "create", "path": "src/Button.tsx" }, { "kind": "command", "command": "npm test" }], "intentFingerprint": "create|button",
            })
        ),
        recipe(
            "fam-b",
            "Create Card",
            "verified",
            json!({ "familyId": "fam1", "slots": [{ "name": "componentName", "kind": "identifier" }], "slotValues": { "componentName": "Card" } })
        ),
    ])
}

/// A row opens with what a replay would change, and its fields are saved.
#[gpui::test]
fn a_recipe_is_opened_and_changed(cx: &mut TestAppContext) {
    let mut stage = tab(cx, json!({ "recipes": family() }));
    stage
        .host
        .reply("knox/recipePreview", json!({ "recipeId": "fam-a", "allowed": true, "files": 1, "added": 12, "text": "1 file(s), +12 -0\n--- src/Button.tsx" }));
    stage.host.reply("knox/recipePatch", json!({ "ok": true }));
    assert!(stage.shows("2 variants"));
    stage.tab_to(|node| node.label == "Show details for \"Create Button\"");
    stage.press("enter");
    assert!(stage.shows("Hide details for \"Create Button\""));
    for text in ["src/Button.tsx", "Intent: create a Button component", "package.json", "npm test", "Open memory"] {
        assert!(stage.shows(text), "{text}");
    }
    type_into(&mut stage, "Title", "Create a button");
    type_into(&mut stage, "Slots", "folder");
    stage.click("Save changes");
    let sent = stage.host.sent("knox/recipePatch").pop().expect("a change");
    assert_eq!((&sent["recipeId"], &sent["title"], &sent["slots"][1]["name"]), (&json!("fam-a"), &json!("Create a button"), &json!("folder")));
}

/// The search is in the list, and goes on to take keys when it is scrolled out of view.
#[gpui::test]
fn the_search_keeps_the_keyboard(cx: &mut TestAppContext) {
    let list: Vec<_> = (0..60).map(|index| recipe(&format!("rec{index}"), &format!("Recipe {index}"), "verified", json!({}))).collect();
    let mut stage = tab(cx, json!({ "recipes": list }));
    stage.cx.simulate_resize(gpui::size(gpui::px(400.), gpui::px(600.)));
    type_into(&mut stage, "Search title, intent, or paths…", "Reci");
    let delta = gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-3000.)));
    stage.cx.simulate_event(gpui::ScrollEvent { position: gpui::point(gpui::px(200.), gpui::px(400.)), delta, ..Default::default() });
    stage.settle();
    assert!(!labels(&mut stage, "ListItem").contains(&"Recipe 0".to_owned()));
    stage.cx.simulate_input("pe 5");
    stage.settle();
    assert_eq!(stage.state(|state| state.recipes.filter.query.clone()), "Recipe 5");
}

/// A recipe leaves the project only after the user agreed, and retires only after a yes.
#[gpui::test]
fn sharing_and_retiring_ask_first(cx: &mut TestAppContext) {
    let mut stage = tab(cx, json!({ "recipes": family() }));
    stage.host.reply("knox/recipePatch", json!({ "ok": true }));
    stage.host.reply("knox/recipeSetStatus", json!({ "ok": true }));
    stage.click("Use in all projects");
    assert!(stage.shows("package.json"));
    let confirm = |stage: &mut Stage, label: &str| stage.nodes().into_iter().rfind(|node| node.role == "Button" && node.label == label).expect("a button");
    assert!(confirm(&mut stage, "Use in all projects").is_disabled);
    let consent = stage.nodes().into_iter().find(|node| node.role == "CheckBox").expect("a box").bounds.center();
    stage.click_at(consent);
    click_last(&mut stage, "Use in all projects");
    let sent = stage.host.sent("knox/recipePatch").pop().expect("a change");
    assert_eq!((&sent["scope"], &sent["consent"]), (&json!("global"), &json!(true)));

    stage.click("Retire");
    stage.press("escape");
    assert!(stage.state(|state| state.recipes.question.is_none()));
    assert!(stage.host.sent("knox/recipeSetStatus").is_empty());
    stage.click("Retire");
    click_last(&mut stage, "Retire");
    assert_eq!(stage.host.sent("knox/recipeSetStatus").pop().expect("a change")["status"], json!("retired"));
}

/// T5: Preview asks on this tab, with what would change, before anything is written.
#[gpui::test]
fn a_preview_asks_before_it_writes(cx: &mut TestAppContext) {
    let mut stage = tab(cx, json!({ "recipes": [recipe("rec1", "Add lint script", "verified", json!({}))] }));
    let text = "1 file(s), +1 -0\ncreate    src/lint.js\n\n--- /dev/null\n+++ b/src/lint.js\n+module.exports = {};";
    stage.host.reply("knox/recipePreview", json!({ "recipeId": "rec1", "allowed": true, "files": 1, "added": 1, "text": text }));
    stage.click("Preview");
    let card = stage.nodes().into_iter().find(|node| node.role == "Group" && node.label.contains("Add lint script")).expect("the card").bounds;
    let inside = |stage: &mut Stage, text: &str| {
        stage.nodes().iter().any(|node| card.contains(&node.bounds.center()) && (node.label.contains(text) || node.value.contains(text)))
    };
    assert!(inside(&mut stage, "src/lint.js") && inside(&mut stage, "Apply") && inside(&mut stage, "Cancel"));
    assert!(stage.host.sent("knox/recipeReplay").is_empty());
    stage.click("Cancel");
    assert!(!stage.shows("Apply"));
    assert!(stage.host.sent("knox/recipeReplay").is_empty());
}
