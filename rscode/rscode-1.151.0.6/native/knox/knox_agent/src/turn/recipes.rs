// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The recipe decision at the start of a turn (MC-24, `core/agent/recipeDecisionTurn.ts`): what fits the request, whether the workspace is
//! ready for it, and what the UI shows about it.

use super::decision::{self, AutoReplay, Drift, Input, SlotState};
use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_brain::recipes::matcher::Match;
use knox_brain::recipes::preconditions::{self, Workspace};
use knox_brain::recipes::slots::{self, Around};
use knox_brain::recipes::{Precondition, Recipe, Scope, compose, feedback, skill};
use knox_types::protocol::turn::{PlannedRecipe, RecipeDecision, RecipeMatchSummary, RecipePlan, RecipeRef, RecipeSlotPrompt};
use knox_util::log::Logger;
use knox_util::{clock, js};

const LOG: Logger = Logger("Recipes");

/// Compares the files that a recipe writes with the state it was captured in.
#[async_trait]
pub trait DriftProbe: Send + Sync {
    async fn drift(&self, recipe: &Recipe) -> Result<Drift>;
}

pub struct RecipeTurn<'a> {
    pub message: &'a str,
    pub auto_replay: AutoReplay,
    /// Where values for slots come from beside the message. Its `defaults` are not used: the recipe has its own.
    pub around: Around<'a>,
}

/// A request that is long and has much code in it. Of `scoreDifficulty`, that is all that a message alone can reach.
fn is_hard(message: &str) -> bool {
    js::len(message) >= 8_000 && re!(r"```[\s\S]*?```").find_iter(message).nth(4).is_some()
}

/// The preconditions with the values of this request in place of those that the recipe was captured with.
fn preconditions_for(recipe: &Recipe, values: &IndexMap<String, String>) -> Vec<Precondition> {
    let mut preconditions = recipe.preconditions.clone();
    for slot in &recipe.slots {
        if let (Some(old), Some(new)) = (recipe.slot_values.get(&slot.name), values.get(&slot.name))
            && !old.is_empty()
            && !new.is_empty()
        {
            preconditions.iter_mut().for_each(|precondition| precondition.value = precondition.value.replace(old, new));
        }
    }
    preconditions
}

/// `matches` come from [`matcher::find`](knox_brain::recipes::matcher::find), the best first (`decideRecipeForTurn`). The workspace is
/// only looked at when a replay is possible.
pub async fn decide(matches: &[Match], turn: &RecipeTurn<'_>, workspace: &dyn Workspace, probe: &dyn DriftProbe) -> RecipeDecision {
    let Some(best) = matches.first() else {
        let decision = decision::decide(&Input::default());
        return RecipeDecision { mode: decision.mode.as_str().into(), why: decision.why, ..Default::default() };
    };
    let recipe = &best.recipe;
    let mut defaults = IndexMap::new();
    for slot in &recipe.slots {
        defaults.extend(slot.examples.first().filter(|example| !example.is_empty()).map(|example| (slot.name.clone(), example.clone())));
    }
    defaults.extend(recipe.slot_values.clone());
    let fill = slots::fill(&recipe.slots, turn.message, &Around { defaults: Some(&defaults), ..turn.around });

    let mut failures = None;
    let mut drift = Drift::None;
    if turn.auto_replay != AutoReplay::Off && (best.replayable || recipe.scope == Scope::Global) {
        let preconditions = if fill.unfilled == 0 { preconditions_for(recipe, &fill.values) } else { recipe.preconditions.clone() };
        let failed = preconditions::check(&preconditions, workspace).await;
        if failed.is_empty() {
            drift = probe.drift(recipe).await.unwrap_or_else(|error| {
                LOG.warn(format_args!("Cannot compare the files of recipe {}: {error:#}", recipe.short_id()));
                Drift::Changed
            });
        }
        failures = Some(failed);
    }

    let compose = compose::plan(matches);
    let value = |name: &str| fill.values.get(name).filter(|value| !value.is_empty());
    let is_changed = |name: &str| value(name).is_some_and(|value| recipe.slot_values.get(name) != Some(value));
    let decision = decision::decide(&Input {
        matched: Some(best),
        failures: failures.as_deref(),
        is_hard: is_hard(turn.message),
        auto_replay: turn.auto_replay,
        slots: SlotState { unfilled: fill.unfilled, guessed: fill.guessed.len(), changed: recipe.slots.iter().filter(|slot| is_changed(&slot.name)).count() },
        drift,
        recent_reverts: feedback::recent_reverts(recipe, clock::now_ms()),
        replayable: if compose.is_some() { 1 } else { matches.iter().filter(|found| found.replayable).count() },
        composed: compose.as_ref().map_or(0, |plan| plan.recipes.len()),
    });

    let count = |count: i64| u32::try_from(count).unwrap_or_default();
    let slots = recipe.slots.iter().map(|slot| RecipeSlotPrompt {
        name: slot.name.clone(),
        kind: slot.kind.to_string(),
        value: value(&slot.name).cloned(),
        examples: (!slot.examples.is_empty()).then(|| slot.examples.clone()),
        filled: value(&slot.name).is_some(),
    });
    let summary =
        |found: &Match| RecipeMatchSummary { id: found.recipe.id.clone(), title: found.recipe.title.clone(), score: found.score, replayable: found.replayable };
    let compose = compose.filter(|_| decision.mode.replays());
    RecipeDecision {
        mode: decision.mode.as_str().into(),
        why: decision.why,
        needs_confirmation: decision.needs_confirmation,
        preview: compose.as_ref().map(compose::preview),
        recipe: Some(RecipeRef {
            id: recipe.id.clone(),
            title: recipe.title.clone(),
            uses: count(recipe.stats.ok),
            reverts: count(recipe.stats.reverted),
            score: best.score,
            skill_eligible: Some(skill::is_eligible(recipe)),
        }),
        matches: Some(matches.iter().map(summary).collect()),
        slots: (!recipe.slots.is_empty()).then(|| slots.collect()),
        compose: compose.map(planned),
        ..Default::default()
    }
}

fn planned(plan: compose::Plan) -> RecipePlan {
    let recipe = |child: compose::Child| PlannedRecipe { id: child.id, title: child.title, paths: child.paths };
    RecipePlan { recipes: plan.recipes.into_iter().map(recipe).collect(), why: plan.why }
}

#[cfg(test)]
mod tests;
