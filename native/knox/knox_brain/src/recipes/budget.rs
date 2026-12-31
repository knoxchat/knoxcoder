// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-54, MEM-35: which recipes to give up so that their number and their blobs stay in bounds.
//!
//! A recipe is worth what any memory is: Value = R · U, with the stability of a workflow. It goes when its Value is below
//! θ_arch, or when the blobs that the recipes of its project pin are over the budget. The user's pin comes last.

use super::store::{self, KEPT, Query};
use super::{Recipe, Status};
use crate::forgetting::{Leaf, Vitals};
use crate::store::Db;
use crate::types::SemanticCategory;
use crate::value::Params;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::{clock, js};
use std::collections::HashSet;

/// Bytes of distinct blobs that the recipes of one project may pin.
pub const MAX_BLOB_BYTES: u64 = 256 * 1024 * 1024;
/// Variants kept in a family.
pub const MAX_VARIANTS: usize = 8;

/// A recipe as a memory. Its replays count beside the turns that had it as a hint (MEM-18, MEM-39).
pub fn vitals(recipe: &Recipe) -> Vitals<'_> {
    let count = |count: Option<f64>| count.filter(|count| count.is_finite()).unwrap_or(0.0).max(0.0);
    Vitals {
        leaf: Leaf::Semantic(SemanticCategory::Workflow),
        helpful: count(recipe.helpful_count) + recipe.stats.ok.max(0) as f64,
        unhelpful: count(recipe.unhelpful_count) + (recipe.stats.reverted + recipe.stats.failed_verify).max(0) as f64,
        last_accessed_at: Some(recipe.last_used_at()),
        created_at: Some(&recipe.created_at),
        ..Vitals::default()
    }
}

/// Whether the Value says that the recipe can go. A pinned one stays.
pub fn is_worthless(recipe: &Recipe, params: &Params, now_ms: i64) -> bool {
    recipe.status != Status::Retired && !recipe.pinned && params.is_archived_by_value(&vitals(recipe), now_ms)
}

/// Pinned ones first, then by Value.
fn best_first(recipes: &mut [&Recipe], params: &Params, now_ms: i64) {
    let mut worth: Vec<(f64, &Recipe)> = recipes.iter().map(|recipe| (params.value_of(&vitals(recipe), now_ms), *recipe)).collect();
    worth.sort_by(|(x, a), (y, b)| b.pinned.cmp(&a.pinned).then_with(|| y.total_cmp(x)).then_with(|| js::locale_compare(&a.id, &b.id)));
    for (place, (_, recipe)) in recipes.iter_mut().zip(worth) {
        *place = recipe;
    }
}

fn by_key<'a, K: std::hash::Hash + Eq>(recipes: &'a [Recipe], key: impl Fn(&'a Recipe) -> Option<K>) -> IndexMap<K, Vec<&'a Recipe>> {
    let mut groups: IndexMap<K, Vec<&Recipe>> = IndexMap::new();
    for recipe in recipes.iter().filter(|recipe| recipe.status != Status::Retired) {
        if let Some(key) = key(recipe) {
            groups.entry(key).or_default().push(recipe);
        }
    }
    groups
}

/// The recipes that go so that each project keeps within `max_bytes`. `size` tells the bytes of a blob.
pub fn plan_eviction(recipes: &[Recipe], size: &dyn Fn(&str) -> u64, max_bytes: u64, params: &Params, now_ms: i64) -> Vec<String> {
    let mut out = Vec::new();
    for group in by_key(recipes, |recipe| Some(&recipe.project_id)).into_values() {
        let (worthless, mut kept): (Vec<_>, Vec<_>) = group.into_iter().partition(|recipe| is_worthless(recipe, params, now_ms));
        out.extend(worthless.iter().map(|recipe| recipe.id.clone()));
        best_first(&mut kept, params, now_ms);
        // A blob counts for the best recipe that has it, so the bytes only grow along the list.
        let mut seen = HashSet::new();
        let mut bytes = 0u64;
        let fits = kept.iter().take_while(|recipe| {
            bytes += recipe.blob_hashes().into_iter().filter(|hash| seen.insert(*hash)).map(size).sum::<u64>();
            bytes <= max_bytes
        });
        let fits = fits.count();
        out.extend(kept[fits..].iter().rev().map(|recipe| recipe.id.clone()));
    }
    out
}

/// The variants that go so that no family has more than `cap`.
pub fn plan_family_eviction(recipes: &[Recipe], cap: usize, params: &Params, now_ms: i64) -> Vec<String> {
    let mut out = Vec::new();
    for mut group in by_key(recipes, |recipe| recipe.family_id.as_deref().filter(|id| !id.is_empty())).into_values() {
        if group.len() > cap {
            best_first(&mut group, params, now_ms);
            out.extend(group[cap..].iter().map(|recipe| recipe.id.clone()));
        }
    }
    out
}

fn retire(db: &Db, ids: Vec<String>) -> Result<Vec<String>> {
    for id in &ids {
        store::transition(db, id, Status::Retired)?;
    }
    Ok(ids)
}

/// Keeps one family within [`MAX_VARIANTS`].
pub(super) fn cap_family(db: &Db, family_id: &str) -> Result<Vec<String>> {
    let members = store::list_all(db, &Query { family_id: Some(family_id), statuses: Some(&KEPT), ..Query::default() })?;
    retire(db, plan_family_eviction(&members, MAX_VARIANTS, &Params::from(&*db.config()), clock::now_ms()))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Maintained {
    pub retired: Vec<String>,
    /// Old rows that were deleted ([`store::purge_stale`]).
    pub purged: usize,
}

/// For sleep and the end of a session: families, Value and bytes, then the old rows.
pub fn maintain(db: &Db, size: &dyn Fn(&str) -> u64, now_ms: i64) -> Result<Maintained> {
    let params = Params::from(&*db.config());
    let kept = Query { statuses: Some(&KEPT), ..Query::default() };
    db.atomic(|| {
        let mut retired = retire(db, plan_family_eviction(&store::list_all(db, &kept)?, MAX_VARIANTS, &params, now_ms))?;
        retired.extend(retire(db, plan_eviction(&store::list_all(db, &kept)?, size, MAX_BLOB_BYTES, &params, now_ms))?);
        Ok(Maintained { retired, purged: store::purge_stale(db, store::RETIRED_DAYS, store::QUARANTINED_DAYS)? })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::{recipe, write};
    use crate::recipes::{NewRecipe, Oracle, OracleKind, Precondition, Stats, intent, matcher};
    use crate::store::outcomes::ReplayOutcome;
    use crate::testing::{TestBrain, assert_close};

    const NOW: i64 = 1_780_272_000_000;
    const DAY_MS: i64 = 86_400_000;
    const AMPLE: u64 = 1_000_000_000;

    fn aged(id: &str, days: i64) -> Recipe {
        let at = js::iso_string(NOW - days * DAY_MS);
        Recipe { id: id.repeat(64), project_id: "A".into(), created_at: at.clone(), updated_at: at, ..recipe("add eslint config") }
    }

    fn with_stats(id: &str, ok: i64, reverted: i64) -> Recipe {
        Recipe { stats: Stats { replays: ok + reverted, ok, reverted, failed_verify: 0 }, steps: vec![write(&format!("{id}.js"), id)], ..aged(id, 0) }
    }

    fn worth(recipe: &Recipe) -> f64 {
        Params::default().value_of(&vitals(recipe), NOW)
    }

    #[test]
    fn a_recipe_is_worth_what_a_workflow_is() {
        let params = Params::default();
        assert_close(worth(&aged("a", 0)), 0.5, 1e-10);
        // S = 30 days, not the one day of an episode.
        assert_close(worth(&aged("a", 31)), params.curve.retrievability(31.0, 30.0) * 0.5, 1e-8);
        assert!(worth(&aged("a", 31)) > params.value(31.0, 1.0, 0.5) && worth(&aged("a", 31)) > params.archive_threshold);
    }

    #[test]
    fn replays_and_hints_both_count() {
        let counts = |stats, helpful_count, unhelpful_count| {
            let recipe = Recipe { stats, helpful_count, unhelpful_count, ..aged("a", 0) };
            (vitals(&recipe).helpful, vitals(&recipe).unhelpful)
        };
        let replayed = Stats { replays: 4, ok: 3, reverted: 1, failed_verify: 0 };
        assert_eq!(counts(replayed, None, None), (3.0, 1.0));
        assert_eq!(counts(Stats::default(), Some(2.0), Some(4.0)), (2.0, 4.0));
        assert_eq!(counts(replayed, Some(2.0), Some(1.0)), (5.0, 2.0));
        assert!(worth(&with_stats("a", 3, 1)) > worth(&with_stats("a", 0, 1)));
    }

    #[test]
    fn a_worthless_recipe_goes_unless_pinned() {
        let params = Params::default();
        let dead = with_stats("2", 0, 80);
        assert!(is_worthless(&dead, &params, NOW) && !is_worthless(&aged("1", 0), &params, NOW));
        assert!(!is_worthless(&Recipe { pinned: true, ..dead.clone() }, &params, NOW));
        assert_eq!(plan_eviction(&[aged("1", 0), dead.clone()], &|_| 1, AMPLE, &params, NOW), [dead.id]);
        // Their number alone is no reason.
        let crowd: Vec<_> = (0..12).map(|n| with_stats(&n.to_string(), 0, 0)).collect();
        assert_eq!(plan_eviction(&crowd, &|_| 1, AMPLE, &params, NOW), [""; 0]);
    }

    #[test]
    fn the_least_valuable_goes_when_the_blobs_are_too_big() {
        let plan = |recipes: &[Recipe], max| plan_eviction(recipes, &|_| 100, max, &Params::default(), NOW);
        let (strong, weak) = (with_stats("1", 4, 0), with_stats("2", 0, 3));
        assert_eq!(plan(&[strong.clone(), weak.clone()], 100), [weak.id.as_str()]);
        assert_eq!(plan(&[strong.clone(), Recipe { pinned: true, ..weak }], 100), [strong.id.as_str()]);
        // A shared blob counts once, and other projects do not count.
        let same = |id: &str| Recipe { steps: vec![write(id, "same")], ..aged(id, 0) };
        assert_eq!(plan(&[same("3"), same("4")], 100), [""; 0]);
        assert_eq!(plan(&[strong.clone(), Recipe { project_id: "B".into(), ..with_stats("5", 0, 0) }], 100), [""; 0]);
        assert_eq!(plan(&[strong.clone()], 99), [strong.id]);
    }

    #[test]
    fn a_family_keeps_its_most_valuable_variants() {
        let family = |recipe: Recipe| Recipe { family_id: Some("fam".into()), ..recipe };
        let mut members = vec![family(with_stats("1", 5, 0))];
        members.extend((2..10).map(|n| family(aged(&n.to_string(), 0))));
        members[1].status = Status::Quarantined;
        let plan = plan_family_eviction(&members, MAX_VARIANTS, &Params::default(), NOW);
        assert!(plan.len() == 1 && plan[0] != members[0].id);
        assert_eq!(plan_family_eviction(&members[1..], MAX_VARIANTS, &Params::default(), NOW), [""; 0]);
    }

    fn new(project: &str, n: usize) -> NewRecipe {
        NewRecipe {
            project_id: project.into(),
            title: format!("r{n}"),
            intent_text: "add eslint config".into(),
            intent_fingerprint: intent::fingerprint("add eslint config").key,
            steps: vec![write(&format!("f{n}.js"), &format!("blob{n}"))],
            oracle: Some(Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None }),
            preconditions: vec![Precondition::new("file_exists", "package.json")],
            ..NewRecipe::default()
        }
    }

    fn verified(db: &Db, new: &NewRecipe) -> Recipe {
        store::transition(db, &store::create(db, new).unwrap().0.id, Status::Verified).unwrap()
    }

    #[test]
    fn a_global_recipe_is_seen_everywhere_and_a_project_one_is_not() {
        let brain = TestBrain::new();
        let db = brain.db();
        let (a, b) = (verified(&db, &new("A", 1)), verified(&db, &new("B", 2)));
        let found = |project: Option<&str>| {
            let request = matcher::Request { message: "add eslint config", project_id: project, ..matcher::Request::default() };
            matcher::find(&db, &request).unwrap().into_iter().map(|found| found.recipe.id).collect::<Vec<_>>()
        };
        assert_eq!((found(Some("B")), found(None)), (vec![b.id], vec![]));
        store::promote_to_global(&db, &a.id, true).unwrap();
        assert_eq!(found(Some("C")), [a.id.as_str()]);
        store::demote_to_project(&db, &a.id).unwrap();
        assert_eq!(found(Some("C")), [""; 0]);
    }

    #[test]
    fn maintenance_caps_families_and_drops_old_rows() {
        let brain = TestBrain::new();
        let db = brain.db();
        let variant = |n| NewRecipe { family_id: "fam-cap".into(), ..new("A", n) };
        let made: Vec<_> = (1..=20).map(|n| verified(&db, &variant(n)).id).collect();
        for _ in 0..2 {
            store::record_replay(&db, &made[0], ReplayOutcome::Ok).unwrap();
        }
        let stale = verified(&db, &new("A", 99));
        store::transition(&db, &stale.id, Status::Retired).unwrap();
        db.run("UPDATE brain_recipes SET updated_at = '2019-01-01T00:00:00.000Z' WHERE id = ?", [&stale.id]).unwrap();

        let done = maintain(&db, &|_| 100, clock::now_ms()).unwrap();
        assert_eq!((done.retired.len(), done.purged), (20 - MAX_VARIANTS, 1));
        assert_eq!(store::get(&db, &stale.id).unwrap(), None);
        let family = Query { family_id: Some("fam-cap"), statuses: Some(&[Status::Verified]), ..Query::default() };
        let live = store::list_all(&db, &family).unwrap();
        assert!(live.len() == MAX_VARIANTS && live.iter().any(|recipe| recipe.id == made[0]));
        // A retired recipe frees its blobs.
        assert_eq!(store::pinned_blobs(&db).unwrap().len(), MAX_VARIANTS);
    }

    #[test]
    fn maintenance_retires_what_only_failed() {
        let brain = TestBrain::new();
        let db = brain.db();
        let (keep, dead) = (verified(&db, &new("A", 1)), verified(&db, &new("A", 2)));
        db.run("UPDATE brain_recipes SET ok_count = 0, reverted_count = 80 WHERE id = ?", [&dead.id]).unwrap();
        assert_eq!(maintain(&db, &|_| 10, clock::now_ms()).unwrap().retired, [dead.id.as_str()]);
        assert_eq!(store::must_get(&db, &dead.id).unwrap().status, Status::Retired);
        assert_eq!(store::must_get(&db, &keep.id).unwrap().status, Status::Verified);
        // The second is over the bytes.
        verified(&db, &new("A", 3));
        assert_eq!(maintain(&db, &|_| MAX_BLOB_BYTES, clock::now_ms()).unwrap().retired.len(), 1);
    }
}
