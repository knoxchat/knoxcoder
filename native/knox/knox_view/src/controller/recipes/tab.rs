// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Recipes tab (MC-70, T13): its rows, their inspector, and a replay that starts there.

use std::sync::Arc;

use anyhow::Result;
use knox_types::protocol::turn::*;
use serde_json::json;

use super::super::{Controller, LOG, message};
use crate::memory::recipes::{Action, AutoReplay, Edits, Recipe, RecipeFilter, Scope, Status};
use crate::recipe_card::to_markdown;
use crate::state::Route;
use crate::state::memory::MemoryTab;
use crate::state::recipes::{OpenRecipe, RecipeQuestion, RecipeSource, RecipeTask, TurnRecipe};
use crate::text::Text;

const FAILED: &str = "memoryRecipesActionFailed";

impl Controller {
    /// Loads the tab. When that fails, the rows of before stay.
    pub async fn load_recipes(&self) {
        self.store.update(|state| (state.recipes.is_loading, state.recipes.error) = (true, None));
        self.reload_recipes().await;
    }

    /// As [`Self::load_recipes`], but what the user just did wrong stays readable.
    async fn reload_recipes(&self) {
        let list = self.ask(RecipeListGet {}).await;
        self.store.update(|state| {
            let recipes = &mut state.recipes;
            recipes.is_loading = false;
            match list {
                Ok(list) => {
                    recipes.list = list.recipes.into_iter().filter_map(Recipe::new).collect();
                    (recipes.capture, recipes.captures, recipes.last_match) = (list.last_capture, list.last_captures.unwrap_or_default(), list.last_match);
                    // A question or an open row about a recipe that is gone.
                    let is_known = |id: &str| recipes.list.iter().any(|recipe| recipe.item.id == id);
                    recipes.open.take_if(|open| !is_known(&open.id));
                    recipes.question.take_if(|question| !is_known(question.id()));
                }
                Err(error) => {
                    LOG.debug(format!("No recipes: {error:#}"));
                    recipes.error.get_or_insert(Text::key("memoryRecipesLoadError"));
                }
            }
        });
    }

    /// Runs one change at a time, and loads the rows again. The change says what went wrong.
    async fn change_recipes(&self, task: RecipeTask, change: impl Future<Output = Result<Option<&'static str>>>) {
        let begins = self.store.update(|state| {
            let begins = state.recipes.running.is_none();
            if begins {
                (state.recipes.running, state.recipes.error) = (Some(task), None);
            }
            begins
        });
        if !begins {
            return;
        }
        let failed = change.await.unwrap_or_else(|error| {
            LOG.warn(format!("The recipe could not be changed: {error:#}"));
            Some(FAILED)
        });
        self.store.update(|state| (state.recipes.running, state.recipes.error) = (None, failed.map(Text::key)));
        self.reload_recipes().await;
    }

    /// A button of a row. What cannot be taken back asks first.
    pub fn run_recipe_action(self: &Arc<Self>, id: &str, action: Action) {
        if !self.store.read(|state| state.recipes.get(id).is_some_and(|recipe| recipe.allows(action))) {
            return;
        }
        let id = id.to_string();
        let patch = |change: fn(&mut RecipePatch)| {
            let mut patch = RecipePatch { recipe_id: id.clone(), ..Default::default() };
            change(&mut patch);
            patch
        };
        let ask = |question| self.store.update(|state| state.recipes.question = Some(question));
        match action {
            Action::Pin => self.start_patch(patch(|patch| patch.pinned = Some(true))),
            Action::Unpin => self.start_patch(patch(|patch| patch.pinned = Some(false))),
            Action::KeepInProject => self.start_patch(patch(|patch| patch.scope = Some(Scope::Project.as_str().into()))),
            Action::Verify => self.start_status(id, Status::Verified),
            Action::Restore => self.start_status(id, Status::Candidate),
            Action::Quarantine => self.start_status(id, Status::Quarantined),
            Action::Retire => ask(RecipeQuestion::Retire { id }),
            Action::ShareWithProjects => ask(RecipeQuestion::Share { id, has_consent: false }),
            Action::SkillForProject => _ = self.run(|this| async move { this.promote_recipe(Some(&id), Scope::Project).await }),
            Action::SkillForAll => _ = self.run(|this| async move { this.promote_recipe(Some(&id), Scope::Global).await }),
            Action::Preview => _ = self.run(|this| async move { this.preview_recipe(&id).await }),
            Action::Replay => _ = self.run(|this| async move { this.replay_recipe(&id).await }),
        }
    }

    fn start_status(self: &Arc<Self>, id: String, status: Status) {
        self.run(|this| async move {
            let request = RecipeSetStatus { recipe_id: id.clone(), status: status.as_str().into() };
            let change = async { Ok((!this.ask(request).await?.ok).then_some(FAILED)) };
            this.change_recipes(RecipeTask::Change { id }, change).await;
        });
    }

    fn start_patch(self: &Arc<Self>, patch: RecipePatch) {
        self.run(|this| async move {
            let task = RecipeTask::Change { id: patch.recipe_id.clone() };
            let change = async {
                let done = this.ask(patch).await?;
                Ok((!done.ok).then(|| match done.reason.as_deref() {
                    Some("needs_consent") => "memoryRecipeNeedsConsent",
                    Some("needs_precondition") => "memoryRecipeNeedsPrecondition",
                    _ => FAILED,
                }))
            };
            this.change_recipes(task, change).await;
        });
    }

    /// The box below the question whether other projects may use a recipe.
    pub fn consent_to_share(&self, consents: bool) {
        self.store.update(|state| {
            if let Some(RecipeQuestion::Share { has_consent, .. }) = &mut state.recipes.question {
                *has_consent = consents;
            }
        });
    }

    pub fn answer_recipe_question(self: &Arc<Self>, is_confirmed: bool) {
        let question = self.store.update(|state| state.recipes.question.take_if(|question| !is_confirmed || question.can_confirm())).filter(|_| is_confirmed);
        match question {
            Some(RecipeQuestion::Retire { id }) => self.start_status(id, Status::Retired),
            Some(RecipeQuestion::Share { id, .. }) => {
                self.start_patch(RecipePatch { recipe_id: id, scope: Some(Scope::Global.as_str().into()), consent: Some(true), ..Default::default() });
            }
            None => {}
        }
    }

    /// Opens or closes a row (P5.1), and loads what a replay would change (P5.2).
    pub async fn open_recipe(&self, id: &str) {
        let is_verified = self.store.update(|state| {
            let recipe = state.recipes.get(id).filter(|_| state.recipes.open.as_ref().is_none_or(|open| open.id != id));
            let is_verified = recipe.is_some_and(|recipe| recipe.status == Status::Verified);
            let open = recipe.map(|recipe| OpenRecipe { id: id.into(), edits: Edits::new(recipe), preview: None, is_loading: is_verified });
            state.recipes.open = open;
            is_verified
        });
        if !is_verified {
            return;
        }
        let preview = self.ask(RecipePreviewGet { recipe_id: id.into(), slot_values: None }).await;
        let preview = preview.inspect_err(|error| LOG.debug(format!("No preview: {error:#}"))).ok().flatten().map(|preview| to_markdown(&preview.text));
        self.store.update(|state| {
            if let Some(open) = state.recipes.open.as_mut().filter(|open| open.id == id) {
                (open.preview, open.is_loading) = (preview.filter(|preview| !preview.is_empty()), false);
            }
        });
    }

    /// The user typed in the open row.
    pub fn edit_recipe(&self, change: impl FnOnce(&mut Edits)) {
        self.store.update(|state| state.recipes.open.as_mut().map(|open| change(&mut open.edits)));
    }

    pub async fn save_recipe_edits(&self) {
        let patch = self.store.read(|state| {
            let open = state.recipes.open.as_ref()?;
            let recipe = state.recipes.get(&open.id).filter(|recipe| recipe.status != Status::Retired)?;
            Some(open.edits.patch(recipe))
        });
        let Some(patch) = patch else { return };
        let id = patch.recipe_id.clone();
        let change = async {
            let done = self.ask(patch).await?;
            Ok((!done.ok).then_some(FAILED))
        };
        self.change_recipes(RecipeTask::Change { id: id.clone() }, change).await;
        self.store.update(|state| {
            // The new slot and condition are part of the recipe now.
            let recipes = &mut state.recipes;
            if let Some(recipe) = recipes.list.iter().find(|recipe| recipe.item.id == id).filter(|_| recipes.error.is_none())
                && let Some(open) = recipes.open.as_mut().filter(|open| open.id == id)
            {
                open.edits = Edits::new(recipe);
            }
        });
    }

    /// Makes a recipe of the last turn (P3.4). The user vouches for it.
    pub async fn save_recipe(&self) {
        self.save_recipe_of(None).await;
    }

    /// Makes a recipe of what led to a checkpoint: its message says what it is for, else its description.
    pub async fn save_checkpoint_recipe(&self, id: &str) {
        let intent = self.store.read(|state| {
            // The graph does not know the messages.
            let listed = state.checkpoints.timeline.nodes.iter().find(|node| node.id == id);
            let node = listed.or_else(|| state.checkpoints.node(id))?;
            let message = node.message.as_ref().map(|message| &message.content).filter(|content| !content.is_empty());
            Some(message.unwrap_or(&node.description).clone()).filter(|intent| !intent.is_empty())
        });
        self.save_recipe_of(Some((id.into(), intent))).await;
    }

    async fn save_recipe_of(&self, checkpoint: Option<(String, Option<String>)>) {
        let (checkpoint_id, intent) = checkpoint.map_or((None, None), |(id, intent)| (Some(id), intent));
        let request = RecipeSave { user_accepted: Some(true), session_id: self.memory_session(), intent, checkpoint_id, paths: None };
        let change = async {
            let saved = self.ask(request).await?;
            let has_reason = saved.captured || saved.reason.as_ref().is_some_and(|reason| !reason.is_empty());
            self.store.update(|state| state.recipes.capture = Some(saved));
            Ok((!has_reason).then_some(FAILED))
        };
        self.change_recipes(RecipeTask::Save, change).await;
    }

    /// Forgets the recipe that the last turn left (P3.5).
    pub async fn refuse_recipe(&self) {
        let request = RecipeRefuse { session_id: self.memory_session() };
        let change = async {
            let refused = self.ask(request).await?;
            self.store.update(|state| state.recipes.capture = Some(refused));
            Ok(None)
        };
        self.change_recipes(RecipeTask::Refuse, change).await;
    }

    /// Shows the card that asks. Nothing is written.
    async fn preview_recipe(&self, id: &str) {
        if self.work().recipes.choice.is_some() {
            return;
        }
        let begins = self.store.update(|state| {
            let begins = state.recipes.running.is_none();
            if begins {
                (state.recipes.running, state.recipes.error) = (Some(RecipeTask::Change { id: id.into() }), None);
            }
            begins
        });
        if !begins {
            return;
        }
        let preview = self.ask(RecipePreviewGet { recipe_id: id.into(), slot_values: None }).await;
        let preview = preview.inspect_err(|error| LOG.warn(format!("No preview: {error:#}"))).ok().flatten().filter(|preview| !preview.text.is_empty());
        self.store.update(|state| {
            let recipes = &mut state.recipes;
            recipes.running = None;
            let Some((preview, recipe)) = preview.zip(recipes.get(id)) else {
                return recipes.error = Some(Text::key(FAILED));
            };
            let decision = RecipeDecision {
                mode: "exact".into(),
                needs_confirmation: true,
                preview: Some(preview.text),
                files: Some(preview.entries.unwrap_or_default()),
                recipe: Some(reference(recipe)),
                ..RecipeDecision::default()
            };
            recipes.current = Some(TurnRecipe { awaiting_choice: true, ..TurnRecipe::new(decision, RecipeSource::Tab) });
        });
    }

    /// The second click on Replay applies what the first one showed.
    async fn replay_recipe(&self, id: &str) {
        let is_shown = self.store.read(|state| {
            let card = state.recipes.current.as_ref().filter(|card| card.source == RecipeSource::Tab && card.awaiting_choice);
            card.and_then(|card| card.decision.recipe.as_ref()).is_some_and(|recipe| recipe.id == id)
        });
        if is_shown { self.apply_previewed_recipe().await } else { self.preview_recipe(id).await }
    }

    /// Apply on the tab's card.
    pub(super) async fn apply_previewed_recipe(&self) {
        let replay = self.store.update(|state| {
            let recipes = &mut state.recipes;
            let card = recipes.current.as_mut().filter(|card| card.source == RecipeSource::Tab && card.awaiting_choice && card.is_ready())?;
            let replay = card.replay().filter(|_| recipes.running.is_none())?;
            (card.awaiting_choice, card.decision.preview) = (false, None);
            (recipes.running, recipes.error) = (Some(RecipeTask::Change { id: replay.recipe_id.clone() }), None);
            Some(replay)
        });
        let Some(replay) = replay else { return };
        let answer = self.ask(replay).await;
        let output = answer.unwrap_or_else(|error| Some(RecipeReplayOutput { reason: Some(message(&error)), ..Default::default() })).unwrap_or_default();
        let is_applied = output.status == "applied";
        self.store.update(|state| {
            state.recipes.running = None;
            state.change_recipe(|card| {
                let it = &mut card.decision;
                if is_applied {
                    (it.undo_checkpoint_id, it.what_if_branch) = (output.checkpoint_id, output.what_if_branch);
                }
                let status = if output.status.is_empty() { "failed_apply".into() } else { output.status };
                it.replay = Some(RecipeReplaySummary { status, applied_paths: output.applied_paths, reason: output.reason });
            });
        });
        if is_applied {
            self.load_recipes().await;
        }
    }

    /// "Promote to skill" (MC-42), in the tab or, without an `id`, on the chat's notice. The choice of the place is the
    /// approval; the host overwrites nothing.
    pub async fn promote_recipe(&self, id: Option<&str>, scope: Scope) {
        let recipe = self.store.read(|state| match id {
            Some(id) => state.recipes.get(id).filter(|recipe| recipe.is_skill_eligible()).map(|recipe| recipe.item.id.clone()),
            None => {
                let current = state.recipes.current.as_ref().filter(|current| current.skill_result.is_none())?;
                current.decision.recipe.as_ref().filter(|recipe| recipe.skill_eligible == Some(true)).map(|recipe| recipe.id.clone())
            }
        });
        let Some(recipe_id) = recipe else { return };
        let failed = |reason: &str| self.text_with("recipePromoteFailed", &[("reason", &reason)]);
        let line = match self.ask(RecipePromoteSkill { recipe_id: recipe_id.clone(), scope: scope.as_str().into() }).await {
            Ok(PromotedSkill { ok: true, path, .. }) => self.text_with("recipePromoteSaved", &[("path", &path.unwrap_or_default())]),
            Ok(refused) => failed(refused.reason.as_deref().unwrap_or("unknown")),
            Err(error) => failed(&message(&error)),
        };
        self.store.update(|state| {
            if id.is_some() {
                state.recipes.skill_result = Some(line);
            } else {
                state.change_recipe(|current| {
                    if current.decision.recipe.as_ref().is_some_and(|recipe| recipe.id == recipe_id) {
                        current.skill_result = Some(line);
                    }
                });
            }
        });
    }

    /// Opens the Checkpoint Graph on a checkpoint that a recipe came from (T13).
    pub fn open_recipe_checkpoint(self: &Arc<Self>, checkpoint_id: &str) {
        if self.store.read(|state| state.is_dedicated()) {
            let argument = json!({ "checkpointId": checkpoint_id });
            self.run(|this| async move {
                if let Err(error) = this.host.execute_command("workbench.action.knox.openCheckpointGraph", vec![argument]).await {
                    LOG.warn(format!("The Checkpoint Graph did not open: {error:#}"));
                }
            });
            return;
        }
        self.store.update(|state| {
            state.checkpoints.selected = Some(checkpoint_id.into());
            state.navigate(Route::CheckpointGraph.path(), false);
        });
        self.run(|this| async move { this.load_checkpoints().await });
    }

    /// Shows the workflow memory that stands for a recipe (P5.8).
    pub fn open_recipe_memory(self: &Arc<Self>, id: &str) {
        let query = self.store.read(|state| {
            let item = &state.recipes.get(id)?.item;
            Some(item.intent_text.clone().filter(|intent| !intent.is_empty()).unwrap_or_else(|| item.title.clone()))
        });
        let Some(query) = query else { return };
        self.store.update(|state| {
            state.memory.tab = Some(MemoryTab::Memories);
            let filter = &mut state.memory.browser.filter;
            (filter.query, filter.category) = (query, Some("workflow".into()));
            state.navigate(Route::Memory.path(), false);
        });
        self.run(|this| async move { this.load_memories(false).await });
    }

    pub fn filter_recipes(&self, change: impl FnOnce(&mut RecipeFilter)) {
        self.store.update(|state| change(&mut state.recipes.filter));
    }

    pub async fn set_recipes_enabled(&self, enabled: bool) {
        self.set_recipe_settings(RecipeSettingsSet { enabled: Some(enabled), ..Default::default() }).await;
    }

    pub async fn set_recipe_replay(&self, auto_replay: AutoReplay) {
        self.set_recipe_settings(RecipeSettingsSet { auto_replay: Some(auto_replay.as_str().into()), ..Default::default() }).await;
    }

    pub async fn set_recipe_improvement(&self, self_improve: bool) {
        self.set_recipe_settings(RecipeSettingsSet { self_improve: Some(self_improve), ..Default::default() }).await;
    }

    /// Shown at once; then the host's answer counts, which checks the values (MC-72).
    async fn set_recipe_settings(&self, change: RecipeSettingsSet) {
        let before = self.store.update(|state| {
            let settings = &mut state.recipes.settings;
            let before = settings.clone();
            settings.enabled = change.enabled.unwrap_or(settings.enabled);
            settings.self_improve = change.self_improve.unwrap_or(settings.self_improve);
            if let Some(auto_replay) = &change.auto_replay {
                settings.auto_replay.clone_from(auto_replay);
            }
            before
        });
        let settings = self.ask(change).await.unwrap_or_else(|error| {
            LOG.warn(format!("The recipe settings could not be saved: {error:#}"));
            before
        });
        self.store.update(|state| state.recipes.settings = settings);
    }
}

fn reference(recipe: &Recipe) -> RecipeRef {
    let it = &recipe.item;
    RecipeRef { id: it.id.clone(), title: it.title.clone(), uses: it.uses, reverts: it.reverted, score: 1., skill_eligible: it.skill_eligible }
}
