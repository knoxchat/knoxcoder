// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The requests of the pages, `builtin_recipe`, and what the user does with files.

use super::*;
use crate::editor::DiffEvent;
use crate::testing::eventually;
use knox_brain::store::outcomes::ReplayOutcome;
use knox_types::RecipeControlRequest;
use knox_types::protocol::Request;
use knox_types::protocol::turn::*;
use serde_json::json;
use std::collections::HashSet;

fn written(name: &str) -> Vec<Step> {
    let blob = Some(name.to_owned());
    vec![Step {
        kind: StepKind::WriteFile,
        path: Some(format!("src/{name}.ts")),
        blob_hash: blob,
        checkpoint_id: Some(format!("cp-{name}")),
        ..Step::default()
    }]
}

impl Place {
    async fn ask<R: Request>(&self, request: R) -> R::Response {
        self.window.messenger.request(request).await.unwrap()
    }

    async fn here(&self, name: &str) -> Recipe {
        self.store(&self.project().await.id, name, written(name)).await
    }

    async fn listed(&self) -> Vec<RecipeListItem> {
        self.ask(RecipeListGet {}).await.recipes
    }

    async fn status(&self, id: &str, status: &str) -> String {
        let answer = self.ask(RecipeSetStatus { recipe_id: id.into(), status: status.into() }).await;
        answer.reason.unwrap_or_else(|| answer.ok.to_string())
    }

    async fn patch(&self, id: &str, patch: RecipePatch) -> String {
        let answer = self.ask(RecipePatch { recipe_id: id.into(), ..patch }).await;
        answer.reason.unwrap_or_else(|| answer.ok.to_string())
    }

    async fn control(&self, op: &str, request: RecipeControlRequest) -> (String, String) {
        let answer = self.recipes.control(RecipeControlRequest { op: op.into(), ..request }).await;
        (answer.status, answer.content)
    }
}

#[tokio::test]
async fn the_list_has_the_recipes_of_this_project() {
    let place = Place::new().await;
    let mine = place.here("a").await;
    place.store("there", "b", written("b")).await;
    let listed = place.listed().await;
    assert_eq!(listed.iter().map(|row| &row.id).collect::<Vec<_>>(), [&mine.id]);
    let row = &listed[0];
    assert_eq!((row.status.as_str(), row.uses, row.reverted, row.files, &row.source_checkpoint_ids[..]), ("verified", 0, 0, 1, &["cp-a".to_owned()][..]));
    assert_eq!((row.skill_eligible, row.pinned, &row.notes), (Some(false), Some(false), &None));

    let id = mine.id.clone();
    place.recipes.db(move |db| (0..3).try_for_each(|_| store::record_replay(db, &id, ReplayOutcome::Ok).map(drop))).await.unwrap();
    assert_eq!(place.listed().await[0].skill_eligible, Some(true));
    let skill = place.ask(RecipePromoteSkill { recipe_id: mine.id.clone(), scope: "project".into() }).await;
    assert_eq!(skill.path.map(PathBuf::from), Some(place.dir.path().join("skills/a/SKILL.md")));
    assert_eq!(place.ask(RecipePromoteSkill { recipe_id: mine.id, scope: "project".into() }).await.reason.as_deref(), Some("exists"));
}

/// ORG-144.
#[tokio::test]
async fn proven_recipes_are_skills_for_a_team() {
    let place = Place::new().await;
    let (proven, _new) = (place.here("a").await.id, place.here("b").await.id);
    let elsewhere = place.store("there", "c", written("c")).await.id;
    let proof =
        move |db: &Db| [&proven, &elsewhere].iter().try_for_each(|id| (0..3).try_for_each(|_| store::record_replay(db, id, ReplayOutcome::Ok).map(drop)));
    place.recipes.db(proof).await.unwrap();
    let skills = place.recipes.skills().await.unwrap();
    assert_eq!(skills.iter().map(|skill| skill.path.as_str()).collect::<Vec<_>>(), ["skills/a/SKILL.md"]);
    assert!(skills[0].content.starts_with("---\nname: a\n"));
}

#[tokio::test]
async fn a_status_moves_as_the_user_says() {
    let place = Place::new().await;
    let (mine, other) = (place.here("a").await.id, place.store("there", "b", written("b")).await.id);
    assert_eq!(place.status(&mine, "quarantined").await, "true");
    assert_eq!(place.listed().await[0].status, "quarantined");
    assert_eq!(place.status(&mine, "candidate").await, "true");
    assert_eq!(place.status(&mine, "verified").await, "true");
    assert!(place.recipe(&mine).await.user_accepted_at.is_some());
    assert_eq!(place.status(&mine, "retired").await, "true");
    assert_eq!(place.status(&mine, "quarantined").await, "not_allowed");
    assert_eq!(place.status(&other, "retired").await, "not_found");
    assert_eq!((place.status("nope", "retired").await, place.status(&mine, "best").await), ("not_found".into(), "not_allowed".into()));
}

#[tokio::test]
async fn an_edit_is_stored_whole_or_not_at_all() {
    let place = Place::new().await;
    let (mine, other) = (place.here("a").await.id, place.store("there", "b", written("b")).await.id);
    let edit = RecipePatch { title: Some("Add lint".into()), pinned: Some(true), notes: Some("from chat".into()), ..Default::default() };
    assert_eq!(place.patch(&mine, edit.clone()).await, "true");
    let row = place.listed().await.remove(0);
    assert_eq!((row.title.as_str(), row.pinned, row.notes.as_deref()), ("Add lint", Some(true), Some("from chat")));
    assert_eq!(place.patch(&other, edit).await, "not_found");

    let global = |consent| RecipePatch { scope: Some("global".into()), consent, ..Default::default() };
    assert_eq!(place.patch(&mine, global(None)).await, "needs_consent");
    assert_eq!(place.patch(&mine, global(Some(true))).await, "needs_precondition");
    let checks = Some(vec![RecipePreconditionView { kind: "file_exists".into(), value: "package.json".into() }]);
    assert_eq!(place.patch(&mine, RecipePatch { user_preconditions: checks, ..Default::default() }).await, "true");
    // The title is not allowed, so the recipe does not become global either.
    assert_eq!(place.patch(&mine, RecipePatch { title: Some(" ".into()), ..global(Some(true)) }).await, "not_allowed");
    assert_eq!(place.listed().await[0].scope, "project");
    assert_eq!(place.patch(&mine, global(Some(true))).await, "true");
    assert_eq!(place.listed().await[0].scope, "global");
}

#[tokio::test]
async fn switched_off_nothing_is_offered_or_made() {
    let place = Place::new().await;
    let mine = place.here("a").await.id;
    let settings = place.ask(RecipeSettingsSet { enabled: Some(false), auto_replay: Some("always".into()), self_improve: Some(true) }).await;
    assert_eq!(settings, RecipeSettings { enabled: false, auto_replay: "off".into(), self_improve: true });
    assert_eq!(place.ask(RecipeSettingsSet { auto_replay: Some("exact".into()), ..Default::default() }).await.auto_replay, "exact");
    let turn = StartTurn { session_id: "s1".into(), user_message: "a".into(), ..Default::default() };
    let folder = place.project().await.uri;
    assert_eq!(place.recipes.turn_started(&turn, &folder).await, RecipeStart::default());
    let ended = FinishTurn { session_id: "s1".into(), user_message: "a".into(), ..Default::default() };
    assert_eq!(place.recipes.turn_ended(&ended, &folder).await, None);
    assert_eq!(place.ask(RecipeSave::default()).await.reason.as_deref(), Some("disabled"));
    assert_eq!(place.control("list", Default::default()).await.0, "unavailable");
    // What is there can still be seen.
    assert_eq!(place.listed().await.len(), 1);

    // Without memory there is no database.
    place.recipes.memory.change_switches(|now| (now.recipes, now.enabled) = (true, false));
    assert_eq!((place.listed().await.len(), place.status(&mine, "retired").await), (0, "not_found".into()));
    assert_eq!(place.ask(RecipePreviewGet { recipe_id: mine.clone(), slot_values: None }).await, None);
    assert_eq!(place.ask(RecipeReplay { recipe_id: mine, ..Default::default() }).await, None);
    assert_eq!((place.recipes.counts().await, place.recipes.shareable().await.unwrap().len()), (None, 0));
}

#[tokio::test]
async fn the_agent_applies_only_what_the_user_confirmed() {
    let place = Place::new().await;
    let recipe = place.verified("add greeting", &[("hi.ts", "hi\n")]).await;
    let of = |id: &str| RecipeControlRequest { recipe_id: Some(id.into()), ..Default::default() };
    let (status, text) = place.control("list", RecipeControlRequest { query: Some("greeting".into()), ..Default::default() }).await;
    assert!(status == "ok" && text.contains(&recipe.id), "{text}");
    let (status, text) = place.control("preview", of(&recipe.id)).await;
    assert!(status == "ok" && text.contains("create    hi.ts") && !text.contains("Nothing was written"), "{text}");
    let (status, text) = place.control("apply", of(&recipe.id)).await;
    assert!(status == "needs_confirm" && text.contains("\n\nNothing was written. Call apply again"), "{text}");
    assert_eq!(place.read("hi.ts"), None);
    let (status, text) = place.control("apply", RecipeControlRequest { confirm: Some(true), ..of(&recipe.id) }).await;
    assert!(status == "applied" && text.contains("to 1 file(s) through the replayer. Undo restores checkpoint "), "{text}");
    assert_eq!(place.read("hi.ts").as_deref(), Some("hi\n"));

    let foreign = place.store("there", "secret plan", written("b")).await.id;
    for op in ["preview", "apply"] {
        assert_eq!(place.control(op, of(&foreign)).await, ("refused".into(), format!("Recipe {foreign} not found.")));
        assert_eq!(place.control(op, Default::default()).await, ("error".into(), format!("{op} needs recipe_id.")));
    }
    assert_eq!(place.control("fly", Default::default()).await, ("error".into(), "Unknown recipe action \"fly\".".into()));
}

#[tokio::test]
async fn a_skill_becomes_a_candidate() {
    let place = Place::new().await;
    let skill = "---\nname: greeting\ndescription: Add a greeting\n---\n\n## Steps\n\n1. Create or update `hi.ts`\n2. Create or update `.env`\n3. Run `npm run lint`\n\n\
                 ## Verify\n\nRun `npm test` and confirm it passes.\n";
    place.write("skills/greeting/SKILL.md", skill);
    place.write("hi.ts", "hi\n");
    let import = |path: &str| RecipeControlRequest { skill_path: Some(path.into()), ..Default::default() };
    assert_eq!(place.control("import_skill", import("../SKILL.md")).await, ("refused".into(), "skill_path is outside the workspace.".into()));
    assert_eq!(place.control("import_skill", import("none.md")).await, ("error".into(), "Could not read none.md.".into()));
    assert_eq!(place.control("import_skill", Default::default()).await.1, "import_skill needs skill_path or skill_content.");
    let (status, text) = place.control("import_skill", import("skills/greeting/SKILL.md")).await;
    assert!(status == "ok" && text.starts_with("Imported skill \"greeting\" as candidate recipe \"Add a greeting\" id="), "{text}");
    let row = place.listed().await.remove(0);
    assert_eq!((row.status.as_str(), row.notes.as_deref()), ("candidate", Some("imported from skill greeting; candidate until verified locally")));
    let steps: Vec<_> = row.steps.unwrap().into_iter().map(|step| step.path.or(step.command).unwrap()).collect();
    assert_eq!((steps, row.preconditions.unwrap()[0].value.as_str()), (vec!["hi.ts".into(), "npm run lint".into(), "npm test".into()], "hi.ts"));
    let apply = RecipeControlRequest { recipe_id: Some(row.id.clone()), confirm: Some(true), ..Default::default() };
    assert!(place.control("apply", apply).await.1.contains("is candidate, not verified."));
    // It is known now, and what the user wrote on it stays.
    place.patch(&row.id, RecipePatch { notes: Some("mine".into()), ..Default::default() }).await;
    place.control("import_skill", import("skills/greeting/SKILL.md")).await;
    assert_eq!(place.listed().await[0].notes.as_deref(), Some("mine"));
}

#[tokio::test]
async fn a_diff_that_the_user_settles_counts() {
    let place = Place::new().await;
    let id = place.here("a").await.id;
    place.status(&id, "quarantined").await;
    place.status(&id, "candidate").await;
    let uri = knox_util::uri::editor_uri(&place.dir.path().join("src/a.ts"));
    let tell = |accepted| {
        let listeners = place.editor.diff_listeners.lock().unwrap().clone();
        listeners.iter().for_each(|listener| listener(DiffEvent::Settled { uri: uri.clone(), accepted }));
    };
    tell(true);
    for _ in 0..100 {
        if place.recipe(&id).await.status == Status::Verified {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(place.recipe(&id).await.status, Status::Verified);

    let memory = &place.recipes.memory;
    let start = knox_brain::memory::Start { session_id: "s1", title: "t", folder: "", user_message: "hi" };
    memory.memory.start_turn(&start).unwrap();
    tell(false);
    eventually(|| memory.last_event("s1").is_some()).await;
    let noted = memory.last_event("s1").unwrap();
    assert_eq!((noted.summary.clone(), noted.metadata["correction"].clone(), noted.ok), (format!("rejected diff: {uri}"), json!("rejected_diff"), false));

    // Right after a replay the save is the one of the replay itself.
    let age = |ms: i64| {
        let (at, id) = (knox_util::js::iso_string(knox_util::clock::now_ms() - ms), id.clone());
        place.recipes.db(move |db| db.run("UPDATE brain_recipes SET last_replayed_at = ? WHERE id = ?", (at, id)))
    };
    age(500).await.unwrap();
    place.recipes.saved(&uri).await.unwrap();
    assert_eq!(memory.journal.events("s1").len(), 1);
    age(5_000).await.unwrap();
    place.recipes.saved(&uri).await.unwrap();
    let noted = memory.last_event("s1").unwrap();
    assert_eq!((noted.summary.as_str(), &noted.metadata["recipeId"]), ("edited after apply: src/a.ts", &json!(id)));
}

#[tokio::test]
async fn a_bundle_brings_candidates() {
    let place = Place::new().await;
    let hash = "ab".repeat(32);
    let steps = vec![Step { kind: StepKind::WriteFile, path: Some("a.ts".into()), blob_hash: Some(hash.clone()), ..Step::default() }];
    place.store(&place.project().await.id, "shared work", steps).await;
    let shared = place.recipes.shareable().await.unwrap();
    assert_eq!((shared.len(), &shared[0]["title"]), (1, &json!("shared work")));

    let other = Place::new().await;
    let take = other.recipes.importer().unwrap();
    let recipes = [shared, vec![json!({ "title": "broken" })]].concat();
    let blobs = HashSet::from([hash]);
    tokio::task::spawn_blocking(knox_util::paths::carried(move || take(recipes, &blobs))).await.unwrap().unwrap();
    let row = other.listed().await.remove(0);
    assert_eq!((row.title.as_str(), row.status.as_str(), row.oracle_kind), ("shared work", "candidate", None));
    eventually(|| !other.editor.toasts.lock().unwrap().is_empty()).await;
    assert!(other.editor.toasts.lock().unwrap()[0].1.starts_with("Imported 1 recipe(s) as candidates"));
}
