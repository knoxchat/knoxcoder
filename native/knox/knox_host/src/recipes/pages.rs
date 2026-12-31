// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The requests of the chat and of the Memory page about recipes (`recipeList.ts`, `recipeSettings.ts`, `recipeSkill.ts`).

use super::replay::How;
use super::turn::AUTO_REPLAY;
use super::{LOG, WindowRecipes};
use crate::Window;
use crate::memory::{RECIPES, SELF_IMPROVE};
use anyhow::Result;
use knox_agent::turn::decision::AutoReplay;
use knox_brain::recipes::inspector::SlotEdit;
use knox_brain::recipes::skill::{Home, Proposal, is_eligible};
use knox_brain::recipes::store::{LIST_MAX, Query, Reach};
use knox_brain::recipes::{Precondition, Recipe, Status, memory_link, promotion, store};
use knox_types::protocol::Request;
use knox_types::protocol::turn::*;
use knox_util::{clock, paths};
use serde_json::json;
use std::sync::Arc;

fn refused(reason: &str) -> OkReason {
    OkReason { ok: false, reason: Some(reason.into()) }
}

fn number(count: i64) -> u32 {
    u32::try_from(count.max(0)).unwrap_or(u32::MAX)
}

fn row(recipe: Recipe) -> RecipeListItem {
    RecipeListItem {
        files: recipe.steps.iter().filter(|step| step.is_file()).count() as u32,
        skill_eligible: Some(is_eligible(&recipe)),
        title: recipe.title,
        status: recipe.status.to_string(),
        scope: recipe.scope.to_string(),
        uses: number(recipe.stats.replays),
        ok: number(recipe.stats.ok),
        reverted: number(recipe.stats.reverted),
        failed_verify: number(recipe.stats.failed_verify),
        oracle_kind: recipe.oracle.as_ref().map(|oracle| oracle.kind.to_string()),
        oracle_command: recipe.oracle.and_then(|oracle| oracle.command),
        source_checkpoint_ids: recipe.source_checkpoint_ids,
        last_replayed_at: recipe.last_replayed_at,
        updated_at: recipe.updated_at,
        intent_text: Some(recipe.intent_text),
        intent_fingerprint: Some(recipe.intent_fingerprint),
        family_id: recipe.family_id,
        slots: Some(
            recipe.slots.into_iter().map(|slot| RecipeSlotView { name: slot.name, kind: slot.kind.to_string(), examples: Some(slot.examples) }).collect(),
        ),
        slot_values: Some(recipe.slot_values),
        preconditions: Some(recipe.preconditions.into_iter().map(|check| RecipePreconditionView { kind: check.kind, value: check.value }).collect()),
        steps: Some(recipe.steps.into_iter().map(|step| RecipeStepView { kind: step.kind.to_string(), path: step.path, command: step.command }).collect()),
        memory_id: recipe.memory_id,
        source_session_id: recipe.source_session_id,
        pinned: Some(recipe.pinned),
        notes: Some(recipe.notes).filter(|notes| !notes.is_empty()),
        capture_count: Some(number(recipe.capture_count)),
        id: recipe.id,
    }
}

pub(super) fn serve(recipes: &Arc<WindowRecipes>, window: &Arc<Window>) {
    /// Answers `R` as long as the window is open.
    fn on<R: Request, F>(recipes: &Arc<WindowRecipes>, window: &Window, answer: impl Fn(Arc<WindowRecipes>, R) -> F + Copy + Send + Sync + 'static)
    where
        F: Future<Output = Result<R::Response>> + Send + 'static,
    {
        let recipes = Arc::downgrade(recipes);
        window.messenger.on(move |request: R| {
            let recipes = recipes.upgrade();
            async move { answer(anyhow::Context::context(recipes, "The window is closed")?, request).await }
        });
    }

    on(recipes, window, |recipes, _: RecipeListGet| async move { recipes.list().await });
    on(recipes, window, |recipes, request: RecipeSetStatus| async move { recipes.set_status(&request.recipe_id, &request.status).await });
    on(recipes, window, |recipes, request: RecipePatch| async move { recipes.patch(request).await });
    on(recipes, window, |recipes, request: RecipePromoteSkill| async move { recipes.promote(&request).await });
    on(recipes, window, |recipes, request: RecipeSave| async move { Ok(recipes.save(request).await) });
    on(recipes, window, |recipes, request: RecipeRefuse| async move { Ok(recipes.refuse(request.session_id.as_deref()).await) });
    on(recipes, window, |recipes, request: RecipePreviewGet| async move {
        if !recipes.has_memory() {
            return Ok(None);
        }
        // The user sees the recipe as it is from now on, so an approval is for that.
        recipes.state().plans.remove(&request.recipe_id);
        recipes.preview(&recipes.project().await?, &request.recipe_id, &request.slot_values.unwrap_or_default()).await
    });
    on(recipes, window, |recipes, request: RecipeReplay| async move {
        if !recipes.has_memory() {
            return Ok(None);
        }
        let RecipeReplay { recipe_id, slot_values, include_paths, approved_extra_paths, compose_ids } = request;
        let others = compose_ids.into_iter().flatten().filter(|id| !id.is_empty() && *id != recipe_id);
        let ids = std::iter::once(recipe_id.clone()).chain(others).collect();
        let how = How {
            slot_values: slot_values.unwrap_or_default(),
            include: include_paths,
            approved_extra: approved_extra_paths.unwrap_or_default(),
            adapted: true,
        };
        recipes.replay(&recipes.project().await?, ids, how).await
    });
    on(recipes, window, |recipes, _: RecipeSettingsGet| async move { Ok(recipes.settings()) });
    on(recipes, window, |recipes, request: RecipeSettingsSet| async move { recipes.change_settings(request).await });
}

impl WindowRecipes {
    fn settings(&self) -> RecipeSettings {
        let auto_replay = AutoReplay::parse(self.editor.setting(AUTO_REPLAY).as_str().unwrap_or_default());
        RecipeSettings {
            enabled: self.editor.setting(RECIPES) == true,
            auto_replay: auto_replay.as_str().into(),
            self_improve: self.editor.setting(SELF_IMPROVE) == true,
        }
    }

    async fn change_settings(&self, request: RecipeSettingsSet) -> Result<RecipeSettings> {
        let auto_replay = request.auto_replay.filter(|mode| AutoReplay::parse(mode).as_str() == mode);
        let changes = [
            (RECIPES, request.enabled.map(|enabled| json!(enabled))),
            (SELF_IMPROVE, request.self_improve.map(|enabled| json!(enabled))),
            (AUTO_REPLAY, auto_replay.map(|mode| json!(mode))),
        ];
        for (key, value) in changes {
            if value.is_some() {
                self.editor.set_setting(key, value).await?;
            }
        }
        self.read_switches();
        Ok(self.settings())
    }

    async fn list(&self) -> Result<RecipeList> {
        let mut listed = Vec::new();
        if self.has_memory() {
            let project = self.project().await?;
            let query = move |db: &_| store::list(db, &Query { reach: Reach::VisibleIn(&project.id), ..Query::default() }, LIST_MAX);
            let memories = self.memory.memory.memories();
            for recipe in self.db(query).await? {
                // A fact that is gone is stored again.
                let linked = match recipe.memory_id.filter(|_| recipe.status == Status::Verified) {
                    Some(_) => memory_link::link(self.memory.brain(), recipe.clone(), &*memories).await,
                    None => Ok(recipe.clone()),
                };
                listed.push(row(linked.unwrap_or_else(|error| {
                    LOG.debug(format_args!("Recipe {} has no fact: {error:#}", recipe.short_id()));
                    recipe
                })));
            }
        }
        let state = self.state();
        Ok(RecipeList {
            recipes: listed,
            last_capture: state.captures.back().cloned(),
            last_captures: Some(state.captures.iter().cloned().collect()),
            last_match: state.last_match.clone(),
        })
    }

    pub(super) async fn set_status(&self, id: &str, status: &str) -> Result<OkReason> {
        let Some(status) = Status::parse(status) else { return Ok(refused("not_allowed")) };
        if !self.has_memory() || self.find(&self.project().await?, id).await?.is_none() {
            return Ok(refused("not_found"));
        }
        let id = id.to_owned();
        let moved = self.db(move |db| match status {
            Status::Verified => promotion::accept(db, &id, clock::now_ms()).map(drop),
            status => store::transition(db, &id, status).map(drop),
        });
        Ok(moved.await.map_or_else(
            |error| {
                LOG.debug(format_args!("The recipe keeps its status: {error:#}"));
                refused("not_allowed")
            },
            |()| OkReason { ok: true, reason: None },
        ))
    }

    /// What the user edits on the page (P5): all of it or nothing.
    async fn patch(&self, patch: RecipePatch) -> Result<OkReason> {
        if !self.has_memory() || self.find(&self.project().await?, &patch.recipe_id).await?.is_none() {
            return Ok(refused("not_found"));
        }
        let edited = self.db(move |db| {
            let id = patch.recipe_id.as_str();
            let slots = patch.slots.map(|slots| {
                let edit = |slot: RecipeSlotView| SlotEdit { name: slot.name, kind: slot.kind, examples: slot.examples.unwrap_or_default() };
                slots.into_iter().map(edit).collect::<Vec<_>>()
            });
            let checks = patch.user_preconditions.map(|checks| checks.iter().map(|check| Precondition::new(&check.kind, &check.value)).collect::<Vec<_>>());
            db.atomic(|| {
                match patch.scope.as_deref() {
                    Some("global") => drop(store::promote_to_global(db, id, patch.consent == Some(true))?),
                    Some("project") => drop(store::demote_to_project(db, id)?),
                    _ => {}
                }
                if patch.title.is_some() || patch.notes.is_some() || patch.pinned.is_some() {
                    store::annotate(db, id, patch.title.as_deref(), patch.notes.as_deref(), patch.pinned)?;
                }
                if slots.is_some() || checks.is_some() {
                    store::edit_procedure(db, id, slots.as_deref(), checks.as_deref())?;
                }
                Ok(())
            })
        });
        let Err(error) = edited.await else { return Ok(OkReason { ok: true, reason: None }) };
        let text = format!("{error:#}").to_lowercase();
        let reasons = [("consent", "needs_consent"), ("precondition", "needs_precondition"), ("not found", "not_found")];
        Ok(refused(reasons.iter().find(|(word, _)| text.contains(word)).map_or("not_allowed", |(_, reason)| reason)))
    }

    /// MC-42: writes the skill of a recipe, after the user has chosen where. One that is there stays.
    async fn promote(&self, request: &RecipePromoteSkill) -> Result<PromotedSkill> {
        let refused = |reason: &str| Ok(PromotedSkill { ok: false, path: None, reason: Some(reason.into()) });
        if !self.has_memory() {
            return refused("not_found");
        }
        let project = self.project().await?;
        let Some(recipe) = self.find(&project, &request.recipe_id).await? else { return refused("not_found") };
        let Some(skill) = Proposal::new(&recipe) else { return refused("not_eligible") };
        let is_global = request.scope == "global";
        if !is_global && project.uri.is_empty() {
            return refused("no_workspace");
        }
        let write = move || match is_global {
            true => skill.write(Home::Global(&paths::skills())),
            false => skill.write(Home::Workspace(&project.root())),
        };
        match tokio::task::spawn_blocking(paths::carried(write)).await? {
            Ok(path) => Ok(PromotedSkill { ok: true, path: Some(path.to_string_lossy().into_owned()), reason: None }),
            Err(error) => {
                LOG.debug(format_args!("No skill was written: {error}"));
                refused(error.code())
            }
        }
    }
}
