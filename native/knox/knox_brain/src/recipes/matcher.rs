// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-21: which recipes are worth reusing for a request, and why (`RecipeMatcher.ts`).
//!
//! The score is mostly the overlap of the fingerprints. A found fact and shared files lift a hit, but they cannot make one:
//! without a shared word there is no match. The track record lowers it. Only verified recipes are ever seen here.

use super::store::{self, Reach, Search};
use super::{Recipe, Scope, Stats, Status, family, inspector, intent, slots};
use crate::store::Db;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};

/// From this score a recipe may be replayed; below it is a suggestion.
pub const REPLAY_THRESHOLD: f64 = 0.85;
/// Below this a recipe is not worth a word.
pub const MIN_SCORE: f64 = 0.3;
const FINGERPRINT_WEIGHT: f64 = 0.7;
const FUSION_WEIGHT: f64 = 0.15;
const OVERLAP_WEIGHT: f64 = 0.15;
const DEFAULT_LIMIT: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    FingerprintExact,
    FingerprintSimilarFusion,
    FingerprintSimilar,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Match {
    pub recipe: Recipe,
    /// 0 to 1, with the track record.
    pub score: f64,
    pub reason: Reason,
    /// For people (MC-25).
    pub why: String,
    #[serde(rename = "fingerprintSimilarity")]
    pub similarity: f64,
    #[serde(rename = "fusionScore")]
    pub fusion: f64,
    #[serde(rename = "fileOverlap")]
    pub overlap: f64,
    pub replayable: bool,
}

/// A request and what is known around it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Request<'a> {
    pub message: &'a str,
    /// Without it only global recipes match (MC-53).
    pub project_id: Option<&'a str>,
    /// Facts that the recall found, with their scores from 0 to 1.
    pub found_facts: &'a [(i64, f64)],
    /// Open and recently edited files.
    pub open_paths: &'a [String],
    /// Other files that the request names, such as mentions.
    pub mentioned_paths: &'a [String],
    /// 5 if not set.
    pub limit: Option<usize>,
}

/// MC-82, MC-90: a recipe of a project is not used in another one, and not without a project either.
pub fn applies_in(recipe: &Recipe, project_id: Option<&str>) -> bool {
    recipe.scope != Scope::Project || project_id.is_some_and(|id| !id.is_empty() && recipe.project_id == id)
}

/// 1 for a clean record, down to 0.5 for a recipe that always failed.
pub fn track_record(stats: &Stats) -> f64 {
    let bad = (stats.reverted + stats.failed_verify) as f64;
    let total = stats.ok as f64 + bad;
    if total == 0.0 { 1.0 } else { 1.0 - 0.5 * (bad / total) }
}

fn round3(value: f64) -> f64 {
    js::round(value * 1000.0) / 1000.0
}

/// 1 when the same files appear, up to 0.5 when only their folders do.
pub fn file_overlap<'a>(recipe: impl Iterator<Item = &'a str>, evidence: impl Iterator<Item = &'a str>) -> f64 {
    let plain = |path: &str| {
        let path = path.replace('\\', "/");
        path.strip_prefix("./").unwrap_or(&path).to_lowercase()
    };
    let recipe: HashSet<String> = recipe.map(plain).filter(|path| !path.is_empty()).collect();
    let evidence: HashSet<String> = evidence.map(plain).filter(|path| !path.is_empty()).collect();
    let same = recipe.intersection(&evidence).count();
    if same > 0 {
        return (same as f64 / recipe.len().min(evidence.len()) as f64).min(1.0);
    }
    let folders: HashSet<&str> = recipe.iter().map(|path| family::folder(path)).filter(|folder| !folder.is_empty()).collect();
    let near = evidence.iter().filter(|path| folders.contains(family::folder(path))).count();
    if near == 0 { 0.0 } else { round3(0.5 * (near as f64 / evidence.len() as f64)) }
}

/// The overlap of the requests when the values of slots are taken as interchangeable.
pub fn family_similarity(fingerprint: &str, message: &str, recipe: &Recipe) -> f64 {
    let theirs = recipe.intent_fingerprint.as_str();
    let raw = if theirs == fingerprint { 1.0 } else { intent::similarity(fingerprint, theirs) };
    let mut values = HashSet::new();
    for slot in &recipe.slots {
        let known = slot.examples.iter().chain(recipe.slot_values.get(&slot.name)).cloned();
        for value in known.chain(slots::candidates(message, slot.kind)) {
            values.extend(intent::fingerprint(&value).tokens);
        }
    }
    if values.is_empty() {
        return raw;
    }
    let rest = |key: &str| key.split(' ').filter(|word| !word.is_empty() && !values.contains(*word)).map(str::to_owned).collect::<BTreeSet<String>>();
    let (ours, theirs) = (rest(fingerprint), rest(theirs));
    if ours.is_empty() || theirs.is_empty() {
        return raw;
    }
    // "create a component" is all of "create a React component Button" that is not a value of it.
    let is_part = |a: &BTreeSet<String>, b: &BTreeSet<String>| a.len() >= 2 && a.is_subset(b);
    if ours == theirs || is_part(&ours, &theirs) || is_part(&theirs, &ours) {
        return 1.0;
    }
    let shared = ours.intersection(&theirs).count();
    raw.max(shared as f64 / (ours.len() + theirs.len() - shared) as f64)
}

fn why(recipe: &Recipe, fingerprint: &str, similarity: f64, fusion: f64, overlap: f64) -> String {
    let mut out = if recipe.intent_fingerprint == fingerprint {
        "same intent as a verified recipe".to_owned()
    } else if similarity == 1.0 {
        "same kind of work as a verified recipe (parameterized)".to_owned()
    } else {
        let title = if recipe.title.is_empty() { &recipe.intent_fingerprint } else { &recipe.title };
        let percent = |part: f64| js::number_to_string(js::round(part * 100.0));
        let fusion = if fusion > 0.0 { format!(", memory match {}%", percent(fusion)) } else { String::new() };
        let files = if overlap > 0.0 { ", files overlap" } else { "" };
        format!("similar to \"{title}\", {}% overlap{fusion}{files}", percent(similarity))
    };
    let Stats { reverted, failed_verify, .. } = recipe.stats;
    if reverted + failed_verify > 0 {
        out.push_str(&format!("; has {reverted} reverts, {failed_verify} failed verifies"));
    }
    out
}

/// The recipes that fit the request, the best first, one for each family. `recipes` are the candidates of [`store::search`],
/// not the inventory.
pub fn rank(recipes: &[Recipe], request: &Request<'_>) -> Vec<Match> {
    let fingerprint = intent::fingerprint(request.message).key;
    if fingerprint.is_empty() {
        return Vec::new();
    }
    let mut facts: HashMap<i64, f64> = HashMap::new();
    for (id, score) in request.found_facts {
        let best = facts.entry(*id).or_insert(0.0);
        *best = best.max(score.clamp(0.0, 1.0));
    }
    let named = intent::mentioned_paths(request.message);
    let evidence = || named.iter().chain(request.mentioned_paths).chain(request.open_paths).map(String::as_str);

    let mut families: IndexMap<&str, Vec<Match>> = IndexMap::new();
    for recipe in recipes.iter().filter(|recipe| recipe.status == Status::Verified && applies_in(recipe, request.project_id)) {
        let similarity = family_similarity(&fingerprint, request.message, recipe);
        if similarity == 0.0 {
            continue;
        }
        let fusion = recipe.memory_id.and_then(|id| facts.get(&id)).copied().unwrap_or(0.0);
        let overlap = file_overlap(recipe.step_paths(), evidence());
        let (base, reason) = if similarity == 1.0 {
            (1.0, Reason::FingerprintExact)
        } else {
            let reason = if fusion > 0.0 { Reason::FingerprintSimilarFusion } else { Reason::FingerprintSimilar };
            (FINGERPRINT_WEIGHT * similarity + FUSION_WEIGHT * fusion + OVERLAP_WEIGHT * overlap, reason)
        };
        let tracked = base * track_record(&recipe.stats);
        let score = round3(if recipe.pinned { (tracked * inspector::PIN_BOOST).min(1.0) } else { tracked });
        if score < MIN_SCORE {
            continue;
        }
        let why = why(recipe, &fingerprint, similarity, fusion, overlap);
        let found = Match { recipe: recipe.clone(), score, reason, why, similarity, fusion, overlap, replayable: score >= REPLAY_THRESHOLD };
        families.entry(recipe.family_id.as_deref().unwrap_or(&recipe.id)).or_default().push(found);
    }

    // The family matches as well as its best member; the variant to use is the one with the best record.
    let mut out: Vec<Match> = Vec::new();
    for members in families.into_values() {
        let score = members.iter().map(|found| found.score).fold(0.0, f64::max);
        let best = family::best_variant(members.iter().map(|found| &found.recipe), request.open_paths).map(|recipe| recipe.id.clone());
        let member = members.into_iter().find(|found| Some(&found.recipe.id) == best.as_ref());
        out.extend(member.map(|found| Match { score, replayable: score >= REPLAY_THRESHOLD, ..found }));
    }
    out.sort_by(|a, b| {
        let (x, y) = (&a.recipe, &b.recipe);
        b.score
            .total_cmp(&a.score)
            .then_with(|| y.pinned.cmp(&x.pinned))
            .then_with(|| y.stats.ok.cmp(&x.stats.ok))
            .then_with(|| js::locale_compare(y.last_used_at(), x.last_used_at()))
            .then_with(|| js::locale_compare(&x.id, &y.id))
    });
    out.truncate(request.limit.unwrap_or(DEFAULT_LIMIT));
    out
}

/// MEM-34: looks the candidates up, then ranks them.
pub fn find(db: &Db, request: &Request<'_>) -> Result<Vec<Match>> {
    let facts: Vec<i64> = request.found_facts.iter().map(|(id, _)| *id).collect();
    let paths: Vec<String> = request.mentioned_paths.iter().chain(request.open_paths).cloned().collect();
    let search = Search {
        reach: Reach::VisibleIn(request.project_id.unwrap_or_default()),
        statuses: Some(&[Status::Verified]),
        query: request.message,
        memory_ids: &facts,
        paths: &paths,
        limit: None,
    };
    Ok(rank(&store::search(db, &search)?, request))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::recipe;
    use crate::recipes::{Slot, SlotKind, Step};

    fn with_fact(intent: &str, id: i64) -> Recipe {
        Recipe { memory_id: Some(id), ..recipe(intent) }
    }

    fn library() -> Vec<Recipe> {
        vec![
            with_fact("create a React component called Button", 1),
            with_fact("add eslint config", 2),
            with_fact("fix failing unit tests in src/api/user.ts", 3),
            with_fact("install axios package", 4),
            with_fact("delete the login page", 5),
        ]
    }

    fn slotted(intent: &str, value: &str) -> Recipe {
        let slot = Slot { name: "componentName".into(), kind: SlotKind::Identifier, examples: vec!["Button".into(), "Card".into()], ..Slot::default() };
        Recipe { family_id: Some("fam".into()), slots: vec![slot], slot_values: IndexMap::from([("componentName".into(), value.into())]), ..recipe(intent) }
    }

    fn rank_in(project: Option<&str>, message: &str, recipes: &[Recipe]) -> Vec<Match> {
        rank(recipes, &Request { message, project_id: project, ..Request::default() })
    }

    fn matches(message: &str, recipes: &[Recipe]) -> Vec<Match> {
        rank_in(Some("p1"), message, recipes)
    }

    #[test]
    fn the_same_request_in_any_words_is_replayable() {
        for message in ["please add a Button react component", "请帮我创建一个 React 组件 Button"] {
            let best = &matches(message, &library())[0];
            assert_eq!((best.recipe.memory_id, best.score, best.reason, best.replayable), (Some(1), 1.0, Reason::FingerprintExact, true));
            assert_eq!(best.why, "same intent as a verified recipe");
        }
    }

    #[test]
    fn only_verified_recipes_of_this_project_match() {
        const REQUEST: &str = "create Card component";
        for status in [Status::Candidate, Status::Quarantined, Status::Retired] {
            assert_eq!(matches(REQUEST, &[Recipe { status, ..recipe(REQUEST) }]), []);
        }
        let other = Recipe { project_id: "other".into(), ..recipe(REQUEST) };
        assert_eq!(matches(REQUEST, std::slice::from_ref(&other)), []);
        assert_eq!(rank_in(None, REQUEST, &[recipe(REQUEST)]), []);
        assert!(!applies_in(&other, Some("p1")) && applies_in(&other, Some("other")) && !applies_in(&other, None));
        assert!(applies_in(&Recipe { scope: Scope::Global, ..other }, Some("p1")));
    }

    #[test]
    fn another_name_is_similar_unless_it_is_a_slot() {
        const CARD: &str = "create a React component called Card";
        let best = &matches(CARD, &library())[0];
        assert_eq!((best.recipe.memory_id, best.reason, best.replayable), (Some(1), Reason::FingerprintSimilar, false));
        assert_eq!(best.why, "similar to \"create a React component called Button\", 60% overlap");
        let best = &matches(CARD, &[slotted("create a React component called Button", "Button")])[0];
        assert_eq!((best.score, best.reason, best.replayable), (1.0, Reason::FingerprintExact, true));
        assert_eq!(best.why, "same kind of work as a verified recipe (parameterized)");
    }

    #[test]
    fn a_family_answers_with_its_best_variant() {
        let ok = |count| Stats { replays: count, ok: count, ..Stats::default() };
        let weak = Recipe { stats: ok(1), ..slotted("create a React component called Button", "Button") };
        let strong = Recipe { stats: ok(4), ..slotted("create a React component called Card", "Card") };
        let found = matches("create a React component called Header", &[weak, strong.clone()]);
        assert_eq!(found.iter().map(|found| &found.recipe.id).collect::<Vec<_>>(), [&strong.id]);
        // Without a family both stay.
        assert_eq!(matches("create Card component", &[recipe("create Card component"), Recipe { id: "x".into(), ..recipe("create Card component") }]).len(), 2);
    }

    #[test]
    fn found_facts_and_files_lift_a_hit_but_make_none() {
        const CARD: &str = "create a React component called Card";
        let button = Recipe { steps: vec![Step { path: Some("src/Button.tsx".into()), ..Step::default() }], ..library().remove(0) };
        let plain = matches(CARD, std::slice::from_ref(&button))[0].score;
        let request = Request { message: CARD, project_id: Some("p1"), found_facts: &[(1, 1.0)], ..Request::default() };
        let found = &rank(std::slice::from_ref(&button), &request)[0];
        assert!(found.score > plain && !found.replayable);
        assert_eq!(found.reason, Reason::FingerprintSimilarFusion);
        let open = ["src/Button.tsx".to_owned()];
        let request = Request { open_paths: &open, found_facts: &[], ..request };
        let found = &rank(std::slice::from_ref(&button), &request)[0];
        assert!(found.overlap > 0.0 && found.score > plain && !found.replayable);
        let request = Request { message: "rewrite the database layer", found_facts: &[(1, 1.0)], ..request };
        assert_eq!(rank(&[Recipe { pinned: true, ..button }], &request), []);
    }

    #[test]
    fn overlap_of_files() {
        let overlap = |recipe: &[&str], evidence: &[&str]| file_overlap(recipe.iter().copied(), evidence.iter().copied());
        assert_eq!(overlap(&["src/a.ts", "src/b.ts"], &["./SRC\\a.ts", "x.ts"]), 0.5);
        assert_eq!(overlap(&["src/a.ts"], &["src/c.ts", "lib/x.ts", "src/d.ts"]), 0.333);
        assert_eq!((overlap(&["a.ts"], &["b.ts"]), overlap(&[], &["b.ts"])), (0.0, 0.0));
    }

    #[test]
    fn a_bad_record_lowers_the_score_and_is_told() {
        const REQUEST: &str = "create Card component";
        let bad = Recipe { id: "bad".into(), stats: Stats { replays: 4, ok: 1, reverted: 2, failed_verify: 1 }, ..recipe(REQUEST) };
        let found = matches(REQUEST, &[bad, recipe(REQUEST)]);
        assert_eq!(found[1].recipe.id, "bad");
        assert!(found[1].score < found[0].score);
        assert_eq!(found[1].why, "same intent as a verified recipe; has 2 reverts, 1 failed verifies");
    }

    #[test]
    fn the_order_is_stable() {
        const REQUEST: &str = "create Card component";
        let (a, b) = (Recipe { id: "a".into(), ..recipe(REQUEST) }, Recipe { id: "b".into(), ..recipe(REQUEST) });
        for recipes in [[a.clone(), b.clone()], [b.clone(), a.clone()]] {
            let request = Request { message: REQUEST, project_id: Some("p1"), limit: Some(1), ..Request::default() };
            assert_eq!(rank(&recipes, &request).iter().map(|found| found.recipe.id.as_str()).collect::<Vec<_>>(), ["a"]);
        }
        // A pinned one comes first among equals.
        let found = matches("create a Card component in React", &[a, Recipe { pinned: true, ..b }]);
        assert_eq!(found[0].recipe.id, "b");
        assert!(found[0].score > found[1].score);
        assert_eq!((matches("", &library()), matches("explain how closures work", &library())), (Vec::new(), Vec::new()));
    }

    #[test]
    fn replays_are_offered_for_the_right_requests() {
        let library = library();
        for (message, expected) in [
            ("create a React component called Button", Some(1)),
            ("Please make a Button React component", Some(1)),
            ("新建 Button 组件 react", Some(1)),
            ("add the eslint config", Some(2)),
            ("请添加 eslint config", Some(2)),
            ("fix failing unit tests in src/other/thing.ts", Some(3)),
            ("install the axios package", Some(4)),
            ("安装 axios 依赖", Some(4)),
            ("delete login page", Some(5)),
            ("请移除 login 页面", Some(5)),
            // Close, and not to be replayed.
            ("create a React component called Card", None),
            ("delete the Button component", None),
            ("install lodash package", None),
            ("add prettier config", None),
            ("create the login page", None),
            ("fix failing integration tests", None),
            ("explain the login page", None),
            ("rename Button component", None),
        ] {
            let best = matches(message, &library).into_iter().next().filter(|found| found.replayable);
            assert_eq!(best.and_then(|found| found.recipe.memory_id), expected, "{message}");
        }
    }
}
