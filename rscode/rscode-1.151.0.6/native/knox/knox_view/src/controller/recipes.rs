// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The recipe card of a turn (`gui/controller/recipe.ts`): a verified recipe can answer without the model. The Recipes
//! tab adds its own operations here.

use std::sync::Arc;

use knox_types::protocol::turn::{RecipeReplayOutput, RecipeReplaySummary, RecipeSettingsGet};
use knox_util::js;
use tokio::sync::oneshot;

use super::{Controller, LOG, message};
use crate::state::State;
use crate::state::recipes::{RecipeSource, TurnRecipe, failure_note};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecipeChoice {
    Apply,
    Skip,
}

#[derive(Default)]
pub(super) struct Work {
    /// The turn that waits for the card.
    pub choice: Option<oneshot::Sender<RecipeChoice>>,
}

impl State {
    fn change_recipe(&mut self, change: impl FnOnce(&mut TurnRecipe)) {
        if let Some(recipe) = &mut self.recipes.current {
            change(recipe);
        }
    }
}

impl Controller {
    /// Apply or Skip on the card (MC-35).
    pub fn answer_recipe(self: &Arc<Self>, choice: RecipeChoice) {
        if choice == RecipeChoice::Skip
            && let Some(recipe) = self.store.read(|state| state.recipes.current.as_ref()?.decision.recipe.clone())
        {
            self.record_skipped_recipe(recipe.id, &recipe.title);
        }
        let waiting = self.work().recipes.choice.take();
        match waiting {
            // An error means that Stop ended the turn.
            Some(waiting) => _ = waiting.send(choice),
            None if choice == RecipeChoice::Skip => self.store.update(|state| {
                state.change_recipe(|recipe| {
                    if recipe.source == RecipeSource::Tab && recipe.awaiting_choice {
                        (recipe.awaiting_choice, recipe.decision.preview) = (false, None);
                    }
                });
            }),
            // Apply on a card of the Recipes tab belongs to that tab.
            None => {}
        }
    }

    /// The user filled in a slot of the card.
    pub fn set_recipe_slot(&self, name: &str, value: &str) {
        self.store.update(|state| {
            state.change_recipe(|recipe| {
                for slot in recipe.decision.slots.iter_mut().flatten().filter(|slot| slot.name == name) {
                    (slot.value, slot.filled) = (Some(value.into()), !js::trim(value).is_empty());
                }
            });
        });
    }

    /// The user checked or unchecked a file of the card.
    pub fn include_recipe_file(&self, index: usize, is_included: bool) {
        self.store.update(|state| state.change_recipe(|recipe| _ = if is_included { recipe.included.insert(index) } else { recipe.included.remove(&index) }));
    }

    /// Lets the recipe answer the turn, after a question where one is needed. `false`: the model has to.
    pub(super) async fn resolve_recipe(self: &Arc<Self>) -> bool {
        let Some(recipe) = self.store.read(|state| state.recipes.current.clone().filter(|recipe| recipe.decision.recipe.is_some())) else { return false };
        if recipe.decision.replay.as_ref().is_some_and(|replay| replay.status == "applied") {
            self.say_applied();
            return true;
        }
        if !recipe.needs_choice() {
            return false;
        }
        let (answer, answered) = oneshot::channel();
        self.work().recipes.choice = Some(answer);
        self.store.update(|state| {
            state.chat.is_gathering_context = false;
            state.change_recipe(|recipe| recipe.awaiting_choice = true);
        });
        let choice = answered.await.unwrap_or(RecipeChoice::Skip);
        let replay = self.store.update(|state| {
            let recipe = state.recipes.current.as_mut()?;
            (recipe.awaiting_choice, recipe.decision.preview) = (false, None);
            recipe.replay().filter(|_| choice == RecipeChoice::Apply && recipe.is_ready())
        });
        let Some(replay) = replay else { return false };
        let output = self.ask(replay).await.unwrap_or_else(|error| Some(RecipeReplayOutput { reason: Some(message(&error)), ..RecipeReplayOutput::default() }));
        let output = output.unwrap_or_default();
        if output.status == "applied" {
            self.store.update(|state| {
                state.change_recipe(|recipe| {
                    let it = &mut recipe.decision;
                    (it.undo_checkpoint_id, it.what_if_branch) = (output.checkpoint_id, output.what_if_branch);
                    it.replay = Some(RecipeReplaySummary { status: output.status, applied_paths: output.applied_paths, reason: None });
                });
            });
            self.say_applied();
            return true;
        }
        let reason = output.reason.unwrap_or_else(|| "unknown".into());
        let title = recipe.decision.recipe.map(|recipe| recipe.title).unwrap_or_default();
        let failed = self.text_with("recipeReplayFailed", &[("title", &title), ("reason", &reason)]);
        self.store.update(|state| state.append_to_reply(&failed));
        let note = output.failure_context.filter(|note| !note.is_empty()).unwrap_or_else(|| failure_note(&reason));
        let hint = &mut self.work().stream.recipe_hint;
        *hint = Some([Some(note), hint.take()].into_iter().flatten().collect::<Vec<_>>().join("\n\n"));
        false
    }

    /// The reply that takes the place of the model's.
    fn say_applied(&self) {
        let Some(recipe) = self.store.read(|state| state.recipes.current.clone()) else { return };
        let it = &recipe.decision;
        let title = it.recipe.as_ref().map(|recipe| recipe.title.as_str()).unwrap_or_default();
        let count = it.replay.as_ref().map_or(0, |replay| replay.applied_paths.len());
        let applied = self.text_with("recipeReplayApplied", &[("title", &title), ("count", &count)]);
        let branch = it.what_if_branch.as_ref().filter(|branch| !branch.is_empty()).map(|branch| self.text_with("recipeWhatIfBranch", &[("branch", branch)]));
        self.store.update(|state| {
            for text in [applied].into_iter().chain(branch).chain([recipe.loop_line()]) {
                state.append_to_reply(&text);
            }
        });
    }

    pub(super) async fn load_recipe_settings(&self) {
        match self.ask(RecipeSettingsGet {}).await {
            Ok(settings) => self.store.update(|state| state.recipes.settings = settings),
            Err(error) => LOG.debug(format!("No recipe settings: {error:#}")),
        }
    }
}
