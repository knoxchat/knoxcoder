// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-34, MEM-18: what happened to a replay goes back into the recipe, the fact that describes it, and the attribution log
//! (`feedback.ts`).
//!
//! A replay that passed counts as ok. One that failed its check, or that the user took back within ten minutes, counts
//! against the recipe, and a recipe that is not reliable is quarantined: a wrong replay is worse than a slow answer. How a
//! turn ended that had the recipe as a hint is counted apart (MEM-39).

use super::replay::Replay;
use super::store::{self, Query};
use super::{Recipe, Stats, Status};
use crate::store::outcomes::{self, ReplayOutcome};
use crate::store::{Db, LOG};
use crate::time;
use anyhow::Result;
use std::collections::HashSet;

pub const QUARANTINE_REVERTS: i64 = 1;
pub const QUARANTINE_FAILED_VERIFY: i64 = 2;
/// How long after a replay a change of its files counts as taking it back.
pub const REVERT_WINDOW_MS: i64 = 10 * 60 * 1000;
/// A save this soon after a replay is the one of the replay itself.
const EDIT_GRACE_MS: i64 = 2000;

fn is_unreliable(stats: Stats) -> bool {
    stats.reverted >= QUARANTINE_REVERTS || stats.failed_verify >= QUARANTINE_FAILED_VERIFY
}

/// The time since the last replay, while it can still be taken back.
fn since_replay(recipe: &Recipe, at_ms: i64) -> Option<i64> {
    let elapsed = at_ms - time::parse(recipe.last_replayed_at.as_deref()?)?;
    (0..=REVERT_WINDOW_MS).contains(&elapsed).then_some(elapsed)
}

/// The reverts of a replay that can still be taken back; later a recipe that was verified again may run again.
pub fn recent_reverts(recipe: &Recipe, at_ms: i64) -> i64 {
    if since_replay(recipe, at_ms).is_some() { recipe.stats.reverted.max(0) } else { 0 }
}

/// Writes how a replay ended. `None` when it says nothing about the recipe.
pub fn record(db: &Db, replay: &Replay) -> Result<Option<Recipe>> {
    replay.counted().map(|outcome| db.atomic(|| settle(db, store::record_replay(db, &replay.recipe_id, outcome)?, outcome))).transpose()
}

/// The user took back what a replay did. `None` when that was too long ago or the recipe is gone.
pub fn revert(db: &Db, id: &str, at_ms: i64) -> Result<Option<Recipe>> {
    db.atomic(|| match store::get(db, id)?.filter(|recipe| since_replay(recipe, at_ms).is_some()) {
        Some(recipe) => settle(db, store::record_revert(db, &recipe.id)?, ReplayOutcome::Reverted).map(Some),
        None => Ok(None),
    })
}

fn settle(db: &Db, recipe: Recipe, outcome: ReplayOutcome) -> Result<Recipe> {
    let count = match outcome {
        ReplayOutcome::Ok => recipe.stats.replays,
        ReplayOutcome::Reverted => recipe.stats.reverted,
        ReplayOutcome::FailedVerify => recipe.stats.failed_verify,
    };
    let (memory_id, session_id) = (recipe.memory_id, recipe.source_session_id.as_deref());
    if let Err(error) = outcomes::record_replay(db, &outcomes::Replay { recipe_id: &recipe.id, memory_id, session_id, outcome, count }) {
        LOG.warn(format!("The replay of recipe {} is missing in the attribution: {error:#}", recipe.short_id()));
    }
    if recipe.status == Status::Verified && is_unreliable(recipe.stats) {
        return store::transition(db, &recipe.id, Status::Quarantined);
    }
    Ok(recipe)
}

/// The recipes that wrote one of the files in a replay that can still be taken back.
fn just_wrote<'a>(recipes: &'a [Recipe], files: &[String], at_ms: i64, grace_ms: i64) -> Vec<&'a Recipe> {
    let plain = |path: &str| path.replace('\\', "/");
    let files: HashSet<String> = files.iter().map(|path| plain(path)).collect();
    let is_hit = |recipe: &&Recipe| {
        since_replay(recipe, at_ms).is_some_and(|elapsed| elapsed >= grace_ms) && recipe.step_paths().any(|path| files.contains(&plain(path)))
    };
    recipes.iter().filter(is_hit).collect()
}

fn verified(db: &Db) -> Result<Vec<Recipe>> {
    store::list_all(db, &Query { statuses: Some(&[Status::Verified]), ..Query::default() })
}

/// The workspace was restored to a checkpoint: a recipe that had just written one of these files counts as reverted.
/// Returns those recipes, for the audit log.
pub fn restored(db: &Db, files: &[String], at_ms: i64) -> Result<Vec<Recipe>> {
    let recipes = verified(db)?;
    let reverted = just_wrote(&recipes, files, at_ms, 0).into_iter().map(|recipe| revert(db, &recipe.id, at_ms));
    Ok(reverted.collect::<Result<Vec<_>>>()?.into_iter().flatten().collect())
}

/// The recipes whose files the user saved shortly after a replay. That is a correction for the self-review (P7.1), not yet a
/// revert.
pub fn edited(db: &Db, files: &[String], at_ms: i64) -> Result<Vec<Recipe>> {
    let recipes = verified(db)?;
    Ok(just_wrote(&recipes, files, at_ms, EDIT_GRACE_MS).into_iter().cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::replay::Outcome;
    use crate::recipes::store::KEPT;
    use crate::recipes::tests::{recipe, write};
    use crate::recipes::{NewRecipe, budget};
    use crate::store::attribution;
    use crate::testing::{TestBrain, fact, session};
    use knox_util::{clock, js};

    fn add(db: &Db, memory_id: Option<i64>) -> Recipe {
        let new = NewRecipe {
            project_id: "p".into(),
            intent_fingerprint: "create button".into(),
            steps: vec![write("src/a.ts", "h-new")],
            oracle: recipe("x").oracle,
            memory_id,
            ..NewRecipe::default()
        };
        store::transition(db, &store::create(db, &new).unwrap().0.id, Status::Verified).unwrap()
    }

    fn ended(db: &Db, recipe: &Recipe, outcome: Outcome) -> Option<Recipe> {
        record(db, &Replay { recipe_id: recipe.id.clone(), outcome, ..Replay::default() }).unwrap()
    }

    #[test]
    fn replays_are_counted_and_the_second_failure_quarantines() {
        let brain = TestBrain::new();
        let db = brain.db();
        let recipe = add(&db, None);
        assert_eq!(ended(&db, &recipe, Outcome::Applied).unwrap().stats.ok, 1);
        let logged: (String, String, i64) = db.row("SELECT mem_type, mem_id, helpful FROM brain_attribution WHERE mem_type = 'recipe'", []).unwrap().unwrap();
        assert_eq!(logged, ("recipe".into(), recipe.id.clone(), 1));
        assert_eq!(ended(&db, &recipe, Outcome::FailedVerify).unwrap().status, Status::Verified);
        assert_eq!(ended(&db, &recipe, Outcome::FailedVerify).unwrap().status, Status::Quarantined);
        for outcome in [Outcome::Refused, Outcome::Drifted, Outcome::FailedApply] {
            assert_eq!(ended(&db, &recipe, outcome), None);
        }
    }

    /// P7.2.
    #[test]
    fn the_fact_of_the_recipe_learns_too() {
        let brain = TestBrain::new();
        let db = brain.db();
        let id = fact(&db, "Recipe: Button", "Verified recipe: create button");
        let recipe = add(&db, Some(id));
        let counts = || -> (f64, f64) { db.row("SELECT helpful_count, unhelpful_count FROM brain_semantic WHERE id = ?", [id]).unwrap().unwrap() };
        ended(&db, &recipe, Outcome::Applied);
        assert_eq!(counts(), (1.0, 0.0));
        revert(&db, &recipe.id, clock::now_ms()).unwrap();
        assert_eq!(counts(), (1.0, 1.0));
    }

    #[test]
    fn a_revert_in_time_quarantines() {
        let brain = TestBrain::new();
        let db = brain.db();
        let recipe = add(&db, None);
        assert_eq!(revert(&db, &recipe.id, clock::now_ms()).unwrap(), None);
        ended(&db, &recipe, Outcome::Applied);
        assert_eq!(revert(&db, &recipe.id, clock::now_ms() + 60 * 60 * 1000).unwrap(), None);
        assert_eq!(store::must_get(&db, &recipe.id).unwrap().status, Status::Verified);
        let after = revert(&db, &recipe.id, clock::now_ms()).unwrap().unwrap();
        assert_eq!((after.status, after.stats), (Status::Quarantined, Stats { replays: 1, ok: 0, reverted: 1, failed_verify: 0 }));
        assert_eq!(recent_reverts(&after, clock::now_ms()), 1);
        assert_eq!(recent_reverts(&after, clock::now_ms() + 60 * 60 * 1000), 0);
        assert_eq!(recent_reverts(&recipe, clock::now_ms()), 0);
    }

    /// MEM-39.
    #[test]
    fn hints_and_replays_are_counted_apart() {
        let brain = TestBrain::new();
        let db = brain.db();
        session(&db, "s");
        let recipe = add(&db, None);
        let worth = || {
            let recipe = store::must_get(&db, &recipe.id).unwrap();
            (budget::vitals(&recipe).helpful, budget::vitals(&recipe).unhelpful, recipe.stats.ok, recipe.helpful_count.unwrap_or(0.0))
        };
        ended(&db, &recipe, Outcome::Applied);
        assert_eq!(worth(), (1.0, 0.0, 1, 0.0));
        attribution::count_recipe_use(&db, &recipe.id, 1.0, 0.0).unwrap();
        assert_eq!(worth(), (2.0, 0.0, 1, 1.0));
        revert(&db, &recipe.id, clock::now_ms()).unwrap();
        assert_eq!(worth(), (1.0, 1.0, 0, 1.0));
    }

    #[test]
    fn a_restore_finds_the_recipes_that_just_wrote_the_files() {
        const NOW: i64 = 1_767_268_800_000;
        let wrote = |id: &str, path: &str, ago_ms: Option<i64>| Recipe {
            id: id.into(),
            steps: vec![write(path, "h")],
            last_replayed_at: ago_ms.map(|ago| js::iso_string(NOW - ago)),
            ..recipe(id)
        };
        let minutes = |minutes: i64| Some(minutes * 60_000);
        let recipes = [
            wrote("hit", "src/a.ts", minutes(5)),
            wrote("old", "src/a.ts", minutes(120)),
            wrote("other", "src/b.ts", minutes(5)),
            wrote("never", "src/a.ts", None),
        ];
        let hits = |files: &[&str], grace_ms| {
            let files: Vec<String> = files.iter().map(|path| path.to_string()).collect();
            just_wrote(&recipes, &files, NOW, grace_ms).iter().map(|recipe| recipe.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!((hits(&["src/a.ts"], 0), hits(&["src\\a.ts"], 0), hits(&[], 0)), (vec!["hit".into()], vec!["hit".into()], vec![]));
        assert_eq!(hits(&["src/a.ts"], 6 * 60_000), [""; 0]);
    }

    #[test]
    fn a_restore_is_a_revert_and_a_save_is_not() {
        let brain = TestBrain::new();
        let db = brain.db();
        let recipe = add(&db, None);
        ended(&db, &recipe, Outcome::Applied);
        let files = ["src/a.ts".to_owned()];
        let now = clock::now_ms();
        assert_eq!((edited(&db, &files, now).unwrap().len(), edited(&db, &files, now + 5000).unwrap().len()), (0, 1));
        assert_eq!(restored(&db, &files, now).unwrap()[0].status, Status::Quarantined);
        assert_eq!(restored(&db, &files, now).unwrap(), []);
        assert_eq!(store::list_all(&db, &Query { statuses: Some(&KEPT), ..Query::default() }).unwrap()[0].stats.reverted, 1);
    }
}
