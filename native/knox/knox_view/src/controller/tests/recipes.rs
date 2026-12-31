// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Recipes tab (T5, T13).

use super::*;
use crate::checkpoints::Tab;
use crate::controller::recipes::RecipeChoice;
use crate::memory::recipes::{Action, AutoReplay, Scope, SlotKind, Status};
use crate::recipe_card::{RecipeCard, Replayed};
use crate::state::memory::MemoryTab;
use crate::state::recipes::*;
use crate::text::Text;

fn row(id: &str, status: &str, change: Value) -> Value {
    let mut row = json!({ "id": id, "title": format!("Recipe {id}"), "status": status, "scope": "project", "uses": 1, "sourceCheckpointIds": ["cp-lint"] });
    row.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
    row
}

/// The Recipes tab. `knox/recipeSetStatus` changes the rows.
async fn tab(rows: Value) -> (Arc<Window>, Arc<Controller>) {
    let window = Window::new("file:///w");
    window.reply("getMemoryViewUiState", json!({ "activeTabId": "recipes" }));
    let rows = Arc::new(Mutex::new(rows));
    let listed = rows.clone();
    window.reply_with("knox/recipeList", move |_, _| Ok(json!({ "recipes": *locked(&listed) })));
    window.reply_with("knox/recipeSetStatus", move |_, request| {
        let mut rows = locked(&rows);
        let row = rows.as_array_mut().unwrap().iter_mut().find(|row| row["id"] == request["recipeId"]);
        row.unwrap()["status"] = request["status"].clone();
        Ok(json!({ "ok": true }))
    });
    window.reply("knox/recipePreview", json!({ "text": "1 file(s), +1 -0", "entries": [{ "path": "package.json", "action": "modify" }, { "path": "b.ts", "action": "create", "extra": true }] }));
    let view = window.open(Some(Route::Memory)).await;
    window.forget_sent();
    (window, view)
}

impl Controller {
    fn recipes<T>(&self, read: impl FnOnce(&RecipesState) -> T) -> T {
        self.store.read(|state| read(&state.recipes))
    }

    fn recipe_status(&self, id: &str) -> Option<Status> {
        self.recipes(|recipes| recipes.get(id).map(|recipe| recipe.status))
    }

    async fn act(self: &Arc<Self>, id: &str, action: Action) {
        self.run_recipe_action(id, action);
        settle().await;
    }
}

#[tokio::test(start_paused = true)]
async fn the_status_of_a_recipe() {
    let (window, view) =
        tab(json!([row("rec1", "verified", json!({})), row("rec2", "quarantined", json!({})), row("rec3", "candidate", json!({ "oracleKind": "build" }))]))
            .await;
    view.act("rec3", Action::Verify).await;
    view.act("rec2", Action::Restore).await;
    assert_eq!((view.recipe_status("rec3"), view.recipe_status("rec2")), (Some(Status::Verified), Some(Status::Candidate)));
    view.act("rec1", Action::Verify).await;
    assert_eq!(window.sent("knox/recipeSetStatus").len(), 2, "it is verified already");

    view.act("rec1", Action::Retire).await;
    assert_eq!(view.recipes(|recipes| recipes.question.clone()), Some(RecipeQuestion::Retire { id: "rec1".into() }));
    view.answer_recipe_question(false);
    settle().await;
    assert_eq!((view.recipe_status("rec1"), view.recipes(|recipes| recipes.question.clone())), (Some(Status::Verified), None));
    view.act("rec1", Action::Retire).await;
    view.answer_recipe_question(true);
    settle().await;
    assert_eq!(view.recipe_status("rec1"), Some(Status::Retired));

    window.reply("knox/recipeSetStatus", json!({ "ok": false }));
    view.act("rec3", Action::Quarantine).await;
    assert_eq!(
        view.recipes(|recipes| (recipes.error.clone(), recipes.running.clone())),
        (Some(Text::key("memoryRecipesActionFailed")), None),
        "loading the rows again keeps it"
    );
}

#[tokio::test(start_paused = true)]
async fn other_projects_need_consent() {
    let (window, view) = tab(json!([
        row("rec1", "verified", json!({ "preconditions": [{ "kind": "file_exists", "value": "package.json" }] })),
        row("rec2", "verified", json!({}))
    ]))
    .await;
    window.reply("knox/recipePatch", json!({ "ok": false, "reason": "needs_precondition" }));
    view.act("rec2", Action::ShareWithProjects).await;
    assert_eq!(view.recipes(|recipes| recipes.question.clone()), None);
    view.act("rec1", Action::ShareWithProjects).await;
    view.answer_recipe_question(true);
    settle().await;
    assert!(window.sent("knox/recipePatch").is_empty());
    view.consent_to_share(true);
    view.answer_recipe_question(true);
    settle().await;
    assert_eq!(window.sent("knox/recipePatch"), [json!({ "recipeId": "rec1", "scope": "global", "consent": true })]);
    assert_eq!(view.recipes(|recipes| recipes.error.clone()), Some(Text::key("memoryRecipeNeedsPrecondition")));
    view.act("rec1", Action::Pin).await;
    assert_eq!(window.sent("knox/recipePatch")[1], json!({ "recipeId": "rec1", "pinned": true }));
}

#[tokio::test(start_paused = true)]
async fn the_open_row() {
    let (window, view) = tab(json!([row("rec1", "verified", json!({ "notes": "n" })), row("rec2", "candidate", json!({}))])).await;
    view.open_recipe("rec1").await;
    let open = || view.recipes(|recipes| recipes.open.clone());
    assert_eq!(open().map(|open| (open.id, open.preview, open.is_loading)), Some(("rec1".into(), Some("**1 file(s), +1 -0**".into()), false)));
    window.reply("knox/recipePatch", json!({ "ok": true }));
    view.edit_recipe(|edits| (edits.title, edits.slot_name, edits.slot_kind) = ("Lint".into(), "dir".into(), SlotKind::Path));
    view.save_recipe_edits().await;
    let sent = &window.sent("knox/recipePatch")[0];
    assert_eq!((&sent["title"], &sent["notes"], &sent["slots"]), (&json!("Lint"), &json!("n"), &json!([{ "name": "dir", "kind": "path" }])));
    assert_eq!(open().unwrap().edits.slot_name, "", "it is saved");

    window.forget_sent();
    view.open_recipe("rec2").await;
    assert_eq!((open().map(|open| open.id), window.sent("knox/recipePreview").len()), (Some("rec2".into()), 0));
    view.open_recipe("rec2").await;
    assert_eq!(open(), None);
}

/// T5
#[tokio::test(start_paused = true)]
async fn a_replay_shows_what_it_changes_first() {
    let (window, view) = tab(json!([row("rec1", "verified", json!({})), row("rec2", "verified", json!({}))])).await;
    window.reply("knox/recipeReplay", json!({ "status": "applied", "recipeId": "rec1", "checkpointId": "cp1", "appliedPaths": ["package.json"] }));
    view.act("rec1", Action::Replay).await;
    let current = || view.recipes(|recipes| recipes.current.clone().unwrap());
    let card = RecipeCard::new(&current()).unwrap();
    assert_eq!(
        (card.preview.as_deref(), card.files.iter().map(|file| file.is_included).collect::<Vec<_>>()),
        (Some("**1 file(s), +1 -0**"), vec![true, false])
    );
    assert!(window.sent("knox/recipeReplay").is_empty());

    view.answer_recipe(RecipeChoice::Skip);
    assert_eq!((current().awaiting_choice, RecipeCard::new(&current())), (false, None));
    view.answer_recipe(RecipeChoice::Apply);
    settle().await;
    assert!(window.sent("knox/recipeReplay").is_empty(), "there is no card any more");

    view.act("rec1", Action::Preview).await;
    view.include_recipe_file(1, true);
    view.answer_recipe(RecipeChoice::Apply);
    settle().await;
    assert_eq!(window.sent("knox/recipeReplay"), [json!({ "recipeId": "rec1", "includePaths": ["package.json"], "approvedExtraPaths": ["b.ts"] })]);
    let text = Text::with("recipeReplayApplied", &[("title", &"Recipe rec1"), ("count", &1)]);
    assert_eq!(Replayed::new(&current()), Some(Replayed::Applied { text, what_if: None, undo: Some("cp1") }));
    assert_eq!(window.sent("knox/recipeList").len(), 1);

    // The second click on Replay applies.
    window.reply_with("knox/recipeReplay", |_, _| anyhow::bail!("drift"));
    view.act("rec2", Action::Replay).await;
    view.act("rec2", Action::Replay).await;
    let failed = Text::with("memoryRecipeReplayFailed", &[("title", &"Recipe rec2"), ("reason", &"drift")]);
    assert_eq!((Replayed::new(&current()), view.recipes(|recipes| recipes.running.clone())), (Some(Replayed::Failed(failed)), None));

    window.reply("knox/recipePreview", json!({ "text": "" }));
    view.act("rec1", Action::Preview).await;
    assert_eq!(view.recipes(|recipes| recipes.error.clone()), Some(Text::key("memoryRecipesActionFailed")));
}

/// T13
#[tokio::test(start_paused = true)]
async fn skills_checkpoints_and_memories() {
    let (window, view) =
        tab(json!([row("rec1", "verified", json!({ "skillEligible": true, "intentText": "add a lint script" })), row("rec2", "verified", json!({}))])).await;
    window.reply("knox/recipePromoteSkill", json!({ "ok": true, "path": "/tmp/skills/lint/SKILL.md" }));
    view.act("rec2", Action::SkillForAll).await;
    assert!(window.sent("knox/recipePromoteSkill").is_empty());
    view.act("rec2", Action::Preview).await;
    view.act("rec1", Action::SkillForProject).await;
    assert_eq!(window.sent("knox/recipePromoteSkill"), [json!({ "recipeId": "rec1", "scope": "project" })]);
    assert!(view.recipes(|recipes| recipes.skill_result.clone()).unwrap().contains("/tmp/skills/lint/SKILL.md"));
    assert_eq!(view.recipes(|recipes| recipes.current.clone().unwrap().decision.recipe.unwrap().id), "rec2", "the card still asks about its own recipe");

    window.reply("brain/searchMemories", json!([]));
    view.open_recipe_memory("rec1");
    settle().await;
    let sent = window.sent("brain/searchMemories");
    assert_eq!((&sent[0]["query"], &sent[0]["category"]), (&json!("add a lint script"), &json!("workflow")));
    assert_eq!(view.store.read(|state| state.memory.tab), Some(MemoryTab::Memories));

    view.open_recipe_checkpoint("cp-lint");
    settle().await;
    assert_eq!(window.commands(), ["workbench.action.knox.openCheckpointGraph"], "the page cannot leave its route");
    let chat = window.chat().await;
    chat.open_recipe_checkpoint("cp-lint");
    assert_eq!(chat.store.read(|state| (state.checkpoints.selected.clone(), state.route)), (Some("cp-lint".into()), Route::CheckpointGraph));
}

#[tokio::test(start_paused = true)]
async fn promoting_from_the_chat() {
    let window = Window::new("file:///w");
    window.reply("knox/recipePromoteSkill", json!({ "ok": false }));
    let view = window.chat().await;
    let used = RecipeRef { id: "r1".into(), skill_eligible: Some(true), ..Default::default() };
    let decision = RecipeDecision { mode: "exact".into(), recipe: Some(used), ..Default::default() };
    view.store.update(|state| state.recipes.current = Some(TurnRecipe::new(decision, RecipeSource::Turn)));
    view.promote_recipe(None, Scope::Global).await;
    view.promote_recipe(None, Scope::Global).await;
    assert_eq!(window.sent("knox/recipePromoteSkill"), [json!({ "recipeId": "r1", "scope": "global" })]);
    let result = view.recipes(|recipes| recipes.current.clone().unwrap().skill_result);
    assert_eq!(result, Some(view.text_with("recipePromoteFailed", &[("reason", &"unknown")])));
}

#[tokio::test(start_paused = true)]
async fn the_last_turn() {
    let (window, view) = tab(json!([])).await;
    window.reply("knox/recipeList", json!({ "recipes": [], "lastCapture": { "captured": true, "title": "Add lint" } }));
    window.reply("knox/recipeSave", json!({ "captured": false, "reason": "no_mutation" }));
    *locked(&window.chat_session) = Some("chat".into());
    view.save_recipe().await;
    assert_eq!(window.sent("knox/recipeSave"), [json!({ "userAccepted": true, "sessionId": "chat" })]);
    assert_eq!(view.recipes(|recipes| recipes.error.clone()), None, "the reason is shown");
    window.reply("knox/recipeSave", json!({ "captured": false }));
    view.save_recipe().await;
    assert_eq!(view.recipes(|recipes| recipes.error.clone()), Some(Text::key("memoryRecipesActionFailed")));
    window.reply("knox/recipeRefuse", json!({ "captured": false, "reason": "user_refused" }));
    view.refuse_recipe().await;
    assert_eq!(window.sent("knox/recipeRefuse").len(), 1);
    window.reply_with("knox/recipeList", |_, _| anyhow::bail!("offline"));
    view.load_recipes().await;
    assert_eq!(view.recipes(|recipes| (recipes.error.clone(), recipes.is_loading)), (Some(Text::key("memoryRecipesLoadError")), false));
}

/// "Save recipe" of a card in the timeline.
#[tokio::test(start_paused = true)]
async fn a_checkpoint_becomes_a_recipe() {
    let window = Window::new("file:///w");
    let node = |id: &str, message: Option<&str>| json!({ "id": id, "description": "step", "created": "", "type": "manual", "metadata": message.map(|content| json!({ "messageContent": content, "role": "user" })) });
    window.reply("getCheckpointGraphShell", json!({ "state": "ready", "checkpointCount": 1 }));
    window.reply("checkpointGraph", json!({ "nodes": [{ "id": "cp-0", "description": "step", "created": "", "kind": "manual" }], "branches": [] }));
    window.reply("getCheckpointTimeline", json!({ "success": true, "checkpoints": [node("cp-0", Some("Add lint")), node("cp-1", None)], "branches": [] }));
    window.reply("knox/recipeSave", json!({ "captured": true }));
    let view = window.open(Some(Route::CheckpointGraph)).await;
    view.set_checkpoint_tab(Tab::Timeline);
    settle().await;
    view.save_checkpoint_recipe("cp-0").await;
    view.save_checkpoint_recipe("cp-1").await;
    let sent: Vec<_> =
        window.sent("knox/recipeSave").iter().map(|sent| (sent["userAccepted"].clone(), sent["checkpointId"].clone(), sent["intent"].clone())).collect();
    assert_eq!(sent, [(json!(true), json!("cp-0"), json!("Add lint")), (json!(true), json!("cp-1"), json!("step"))]);
}

/// MC-72
#[tokio::test(start_paused = true)]
async fn recipe_settings() {
    let (window, view) = tab(json!([])).await;
    window.reply("knox/recipeSettingsSet", json!({ "enabled": true, "autoReplay": "exact", "selfImprove": false }));
    view.set_recipe_replay(AutoReplay::Ask).await;
    assert_eq!(window.sent("knox/recipeSettingsSet"), [json!({ "autoReplay": "ask" })]);
    let settings = || view.recipes(|recipes| (recipes.settings.enabled, recipes.settings.auto_replay.clone(), recipes.settings.self_improve));
    assert_eq!(settings(), (true, "exact".into(), false), "the host's answer counts");
    window.reply_with("knox/recipeSettingsSet", |_, _| anyhow::bail!("offline"));
    view.set_recipes_enabled(false).await;
    view.set_recipe_improvement(true).await;
    assert_eq!(settings(), (true, "exact".into(), false));
}
