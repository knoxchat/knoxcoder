// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Families: variants of one procedure that differ by the values of slots (Button, Card) or by the bytes (`family.ts`).
//!
//! The id of a recipe is a hash of its snapshot. The id of its family is one of the request, the slots and the paths without
//! their values, so matching and promotion look at the family, and a replay takes one variant.

use super::ports::Blobs;
use super::slots::{self, Pair, Run, RunFile};
use super::store::{self, LIVE, Query, Reach};
use super::{Recipe, Slot, SlotKind, Status, Step, StepKind, budget, intent, text_of};
use crate::brain::Brain;
use crate::store::Db;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::{crypto, js};
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::HashSet;

/// The shared part from which two captures count as the same kind of work.
const MIN_SIMILARITY: f64 = 0.5;
const EXAMPLES_MAX: usize = 8;

type Values = IndexMap<String, String>;

/// `text` with each value replaced by what `name` makes of its slot. The longest value goes first.
fn without_values(text: &str, values: &Values, name: impl Fn(&str) -> String) -> String {
    let mut values: Vec<_> = values.iter().filter(|(_, value)| !value.is_empty()).collect();
    values.sort_by_key(|(_, value)| Reverse(js::len(value)));
    values.into_iter().fold(text.to_owned(), |text, (slot, value)| text.replace(value.as_str(), &name(slot)))
}

/// `src/Button.tsx` as `src/{componentName}.tsx`.
fn path_template(path: &str, values: &Values) -> String {
    without_values(path, values, |slot| format!("{{{slot}}}"))
}

fn fingerprint(intent_text: &str, values: &Values) -> String {
    intent::fingerprint(&without_values(intent_text, values, |_| " $name ".into())).key
}

fn hash(project_id: &str, fingerprint: &str, slots: &[Slot], steps: &[Step], values: &Values) -> Result<String> {
    #[derive(Serialize)]
    struct Canonical<'a> {
        p: &'a str,
        f: &'a str,
        slots: Vec<SlotKey<'a>>,
        steps: Vec<StepKey<'a>>,
    }
    #[derive(Serialize)]
    struct SlotKey<'a> {
        n: &'a str,
        k: SlotKind,
    }
    #[derive(Serialize)]
    #[serde(untagged)]
    enum StepKey<'a> {
        Command { k: StepKind, c: &'a str },
        File { k: StepKind, p: String },
    }
    let mut slots: Vec<_> = slots.iter().map(|slot| SlotKey { n: &slot.name, k: slot.kind }).collect();
    slots.sort_by(|a, b| js::locale_compare(a.n, b.n));
    let step = |step: &'_ Step| (step.kind, path_template(step.path.as_deref().unwrap_or_default(), values));
    let steps = steps.iter().map(|it| match it.kind {
        StepKind::Command => StepKey::Command { k: it.kind, c: it.command.as_deref().unwrap_or_default() },
        StepKind::WriteFile | StepKind::DeleteFile => {
            let (k, p) = step(it);
            StepKey::File { k, p }
        }
    });
    Ok(crypto::sha256_hex(js::stringify(&Canonical { p: project_id, f: fingerprint, slots, steps: steps.collect() })?))
}

/// What the id of a family depends on.
#[derive(Clone, Copy, Debug)]
pub struct Procedure<'a> {
    pub project_id: &'a str,
    pub intent_text: &'a str,
    pub intent_fingerprint: &'a str,
    pub slots: &'a [Slot],
    pub slot_values: &'a Values,
    pub steps: &'a [Step],
}

impl<'a> From<&'a Recipe> for Procedure<'a> {
    fn from(recipe: &'a Recipe) -> Self {
        let Recipe { project_id, intent_text, intent_fingerprint, slots, slot_values, steps, .. } = recipe;
        Self { project_id, intent_text, intent_fingerprint, slots, slot_values, steps }
    }
}

pub fn family_id(of: Procedure<'_>) -> Result<String> {
    let slotted = (!of.slot_values.is_empty()).then(|| fingerprint(of.intent_text, of.slot_values));
    hash(of.project_id, slotted.as_deref().unwrap_or(of.intent_fingerprint), of.slots, of.steps, of.slot_values)
}

/// Whether the steps are of the same kinds in the same order, with the same commands. Paths may differ by a slot.
pub fn has_same_shape(a: &[Step], b: &[Step]) -> bool {
    let same =
        |(a, b): (&Step, &Step)| a.kind == b.kind && (a.is_file() || a.command.as_deref().unwrap_or_default() == b.command.as_deref().unwrap_or_default());
    a.len() == b.len() && a.iter().zip(b).all(same)
}

/// Whether two recipes can be variants of one procedure.
pub fn is_related(a: &Recipe, b: &Recipe) -> bool {
    a.project_id == b.project_id
        && a.scope == b.scope
        && has_same_shape(&a.steps, &b.steps)
        && ((a.family_id.is_some() && a.family_id == b.family_id)
            || a.intent_fingerprint == b.intent_fingerprint
            || intent::similarity(&a.intent_fingerprint, &b.intent_fingerprint) >= MIN_SIMILARITY)
}

/// The folder of a path; empty for a file at the root.
pub(super) fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// How close the files of a recipe are to the open ones: 2 for an open file, 1 for a neighbour.
fn proximity(recipe: &Recipe, open_paths: &[String]) -> usize {
    let is_below = |path: &str, folder: &str| !folder.is_empty() && path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'));
    let near = |path: &str| {
        if open_paths.iter().any(|open| open == path) {
            2
        } else {
            usize::from(open_paths.iter().any(|open| is_below(open, folder(path)) || is_below(path, folder(open))))
        }
    };
    recipe.step_paths().map(near).sum()
}

/// The track record as one number.
pub(super) fn record(recipe: &Recipe) -> i64 {
    let stats = recipe.stats;
    stats.ok * 2 - stats.reverted * 3 - stats.failed_verify * 2 + if recipe.status == Status::Verified { 5 } else { 0 }
}

/// The variant to use: the best record, then the last use, then the files that are open.
pub fn best_variant<'a>(variants: impl IntoIterator<Item = &'a Recipe>, open_paths: &[String]) -> Option<&'a Recipe> {
    variants.into_iter().min_by(|a, b| {
        record(b)
            .cmp(&record(a))
            .then_with(|| js::locale_compare(b.last_used_at(), a.last_used_at()))
            .then_with(|| proximity(b, open_paths).cmp(&proximity(a, open_paths)))
            .then_with(|| js::locale_compare(&a.id, &b.id))
    })
}

/// The values that are safe, each once whatever its case.
fn safe_examples<'a>(values: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values.into_iter().filter(|value| slots::is_safe_value(value) && seen.insert(value.to_lowercase())).take(EXAMPLES_MAX).cloned().collect()
}

/// What a recipe did, with the texts of its files as far as they are still there.
async fn run_of(recipe: &Recipe, blobs: Option<&dyn Blobs>) -> Result<Run> {
    let mut files = Vec::new();
    for step in recipe.steps.iter().filter(|step| step.file().is_some()) {
        let content = match (blobs, &step.blob_hash) {
            (Some(blobs), Some(hash)) => blobs.read_blob(hash).await?.map(text_of),
            _ => None,
        };
        files.push(RunFile { path: step.path.clone().unwrap_or_default(), content });
    }
    Ok(Run { intent_text: recipe.intent_text.clone(), files })
}

/// Puts a new capture into the family of the recipe it nearly repeats, and takes the slots from what differs. An identical
/// capture is no variant: [`store::create`] finds it by its id.
pub async fn link(brain: &Brain, recipe: Recipe, blobs: Option<&dyn Blobs>) -> Result<Recipe> {
    if !recipe.is_live() {
        return Ok(recipe);
    }
    let mut siblings = store::list_all(&*brain.db()?, &Query { reach: Reach::Project(&recipe.project_id), statuses: Some(&LIVE), ..Query::default() })?;
    siblings.retain(|other| other.id != recipe.id && is_related(other, &recipe));
    let Some(peer) = best_variant(&siblings, &[]).cloned() else { return alone(&*brain.db()?, recipe) };
    let pairs = slots::extract(&run_of(&peer, blobs).await?, &run_of(&recipe, blobs).await?);
    let db = brain.db()?;
    db.atomic(|| join(&db, recipe, &peer, &siblings, &pairs))
}

/// A family of its own.
fn alone(db: &Db, recipe: Recipe) -> Result<Recipe> {
    let family = family_id(Procedure::from(&recipe))?;
    if recipe.family_id.as_ref() == Some(&family) {
        return Ok(recipe);
    }
    store::set_family(db, &recipe.id, &family, &recipe.slots, &recipe.slot_values)
}

fn join(db: &Db, recipe: Recipe, peer: &Recipe, siblings: &[Recipe], pairs: &[Pair]) -> Result<Recipe> {
    let examples_of = |recipe: &Recipe, name: &str| recipe.slots.iter().find(|slot| slot.name == name).map(|slot| slot.examples.clone()).unwrap_or_default();
    let mut slots = if recipe.slots.is_empty() { peer.slots.clone() } else { recipe.slots.clone() };
    let (mut peer_values, mut new_values) = (peer.slot_values.clone(), recipe.slot_values.clone());
    if !pairs.is_empty() {
        slots = pairs.iter().map(|pair| pair.slot.clone()).collect();
        for (slot, pair) in slots.iter_mut().zip(pairs) {
            let known = [pair.values.to_vec(), examples_of(peer, &slot.name), examples_of(&recipe, &slot.name)].concat();
            slot.examples = safe_examples(&known);
            peer_values.insert(slot.name.clone(), pair.values[0].clone());
            new_values.insert(slot.name.clone(), pair.values[1].clone());
        }
    } else if slots.is_empty() && !peer.steps.iter().map(Step::subject).eq(recipe.steps.iter().map(Step::subject)) {
        // Other files and nothing that explains them: not a variant.
        return alone(db, recipe);
    } else {
        for slot in &mut slots {
            let known = [examples_of(peer, &slot.name), examples_of(&recipe, &slot.name)].concat();
            slot.examples = safe_examples(&known);
        }
    }

    let request = [fingerprint(&recipe.intent_text, &new_values), fingerprint(&peer.intent_text, &peer_values)];
    let request = request.into_iter().find(|key| !key.is_empty()).unwrap_or_else(|| recipe.intent_fingerprint.clone());
    let family = hash(&recipe.project_id, &request, &slots, &recipe.steps, &new_values)?;
    let is_member =
        |other: &&Recipe| other.id != peer.id && (other.family_id.is_none() || other.family_id == peer.family_id || other.family_id == recipe.family_id);
    let others = siblings.iter().filter(is_member).map(|other| (other.id.as_str(), &other.slot_values));
    for (id, values) in [(peer.id.as_str(), &peer_values), (recipe.id.as_str(), &new_values)].into_iter().chain(others) {
        let mut slots = slots.clone();
        for slot in &mut slots {
            slot.examples = safe_examples(slot.examples.iter().chain(values.get(&slot.name)));
        }
        store::set_family(db, id, &family, &slots, values)?;
    }
    budget::cap_family(db, &family)?;
    store::must_get(db, &recipe.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::{recipe, write};
    use crate::recipes::{NewRecipe, Oracle, OracleKind, Stats};
    use crate::testing::TestBrain;

    fn slot() -> Slot {
        Slot { name: "componentName".into(), kind: SlotKind::Identifier, ..Slot::default() }
    }

    fn values(value: &str) -> Values {
        IndexMap::from([("componentName".into(), value.into())])
    }

    #[test]
    fn a_family_is_the_procedure_without_its_values() {
        assert_eq!(path_template("src/components/Button.tsx", &values("Button")), "src/components/{componentName}.tsx");
        let id = |name: &str, blob: &str| {
            let steps = [write(&format!("src/{name}.tsx"), blob)];
            hash("p", "create component $name", &[slot()], &steps, &values(name)).unwrap()
        };
        assert_eq!(id("Button", "aaa"), id("Card", "bbb"));
        assert_eq!(id("Button", "aaa").len(), 64);
    }

    #[test]
    fn the_best_variant_has_the_best_record_then_the_open_file() {
        let ok = |count| Stats { replays: count, ok: count, ..Stats::default() };
        let weak = Recipe { id: "1".into(), stats: ok(1), ..recipe("x") };
        let strong = Recipe { id: "2".into(), stats: ok(4), last_replayed_at: Some("2026-02-01T00:00:00Z".into()), ..recipe("x") };
        assert_eq!(best_variant([&weak, &strong], &[]).unwrap().id, "2");
        let near = Recipe { id: "3".into(), steps: vec![write("src/Header.tsx", "c")], ..strong.clone() };
        assert_eq!(best_variant([&strong, &near], &["src/Header.tsx".into()]).unwrap().id, "3");
        assert_eq!(best_variant([&strong, &near], &["src/other.ts".into()]).unwrap().id, "3");
        assert_eq!(best_variant([], &[]), None);
    }

    #[test]
    fn variants_have_the_same_request_and_steps() {
        let made = |intent: &str, path: &str| Recipe { steps: vec![write(path, "h")], ..recipe(intent) };
        let button = made("Create a React component Button", "src/Button.tsx");
        assert!(is_related(&button, &made("Create a React component Card", "src/Card.tsx")));
        assert!(!is_related(&button, &made("add a lint script", "package.json")));
        assert!(!is_related(&button, &Recipe { steps: vec![Step::command("npm test")], ..button.clone() }));
        assert!(!is_related(&button, &Recipe { project_id: "p2".into(), ..button.clone() }));
    }

    #[tokio::test]
    async fn a_second_success_makes_the_slots() {
        let brain = TestBrain::new();
        let add = |name: &str, blob: &str| {
            let new = NewRecipe {
                project_id: "p1".into(),
                title: format!("Create {name}"),
                intent_text: format!("Create a React component {name}"),
                intent_fingerprint: intent::fingerprint(&format!("Create a React component {name}")).key,
                steps: vec![write(&format!("src/{name}.tsx"), blob)],
                oracle: Some(Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None }),
                ..NewRecipe::default()
            };
            store::create(&brain.db(), &new).unwrap().0
        };
        let (button, card) = (add("Button", "aaa"), add("Card", "bbb"));
        let linked = link(&brain.brain, card, None).await.unwrap();
        assert_eq!(linked.slots, [Slot { examples: vec!["Button".into(), "Card".into()], ..slot() }]);
        assert_eq!(linked.slot_values, values("Card"));
        let peer = store::must_get(&brain.db(), &button.id).unwrap();
        assert_eq!((&peer.family_id, &peer.slot_values), (&linked.family_id, &values("Button")));
        assert_eq!(family_id(Procedure::from(&linked)).unwrap(), linked.family_id.unwrap());
    }
}
