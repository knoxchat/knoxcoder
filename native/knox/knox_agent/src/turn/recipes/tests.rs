// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use anyhow::bail;
use knox_brain::recipes::matcher::{Request, rank};
use knox_brain::recipes::{Status, Step, intent};
use serde_json::{Value, from_value, json};
use std::sync::atomic::{AtomicBool, Ordering};

const INTENT: &str = "add a lint script to package.json";

fn recipe(id: &str, intent_text: &str) -> Recipe {
    let mut recipe = Recipe {
        id: id.repeat(64),
        project_id: "p1".into(),
        status: Status::Verified,
        title: intent_text.into(),
        intent_text: intent_text.into(),
        intent_fingerprint: intent::fingerprint(intent_text).key,
        capture_count: 2,
        ..Default::default()
    };
    (recipe.stats.replays, recipe.stats.ok) = (3, 3);
    recipe
}

/// Needs `package.json`.
fn lint() -> Recipe {
    let preconditions = from_value(json!([{"kind": "file_exists", "value": "package.json"}])).unwrap();
    Recipe { preconditions, ..recipe("b", INTENT) }
}

fn with_slot(intent: &str, slot: Value, value: Option<&str>) -> Recipe {
    let slot: knox_brain::recipes::Slot = from_value(slot).unwrap();
    let slot_values = value.map(|value| (slot.name.clone(), value.to_string())).into_iter().collect();
    Recipe { slots: vec![slot], slot_values, ..recipe("b", intent) }
}

fn writes(id: &str, path: &str) -> Recipe {
    let step: Step = from_value(json!({"kind": "write_file", "path": path, "blobHash": id})).unwrap();
    Recipe { steps: vec![step], ..recipe(id, INTENT) }
}

struct Files {
    names: Vec<&'static str>,
    was_read: AtomicBool,
}

#[async_trait]
impl Workspace for Files {
    async fn root_entries(&self) -> Result<Vec<String>> {
        Ok(self.names.iter().map(|name| name.to_string()).collect())
    }
    async fn read_text(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn exists(&self, path: &str) -> Result<bool> {
        self.was_read.store(true, Ordering::Relaxed);
        Ok(self.names.contains(&path))
    }
    async fn dirty_paths(&self, _: &[&str]) -> Result<Option<Vec<String>>> {
        Ok(Some(Vec::new()))
    }
    fn kind(&self, _: &[String]) -> Option<String> {
        None
    }
}

/// `None` fails.
struct Probe {
    drift: Option<Drift>,
    was_asked: AtomicBool,
}

#[async_trait]
impl DriftProbe for Probe {
    async fn drift(&self, _: &Recipe) -> Result<Drift> {
        self.was_asked.store(true, Ordering::Relaxed);
        let Some(drift) = self.drift else { bail!("disk") };
        Ok(drift)
    }
}

struct Case<'a> {
    message: &'a str,
    auto_replay: AutoReplay,
    around: Around<'a>,
    files: Files,
    probe: Probe,
}

impl Default for Case<'_> {
    fn default() -> Self {
        Self {
            message: INTENT,
            auto_replay: AutoReplay::Exact,
            around: Around::default(),
            files: files(["package.json"]),
            probe: Probe { drift: Some(Drift::None), was_asked: AtomicBool::new(false) },
        }
    }
}

fn files<const N: usize>(names: [&'static str; N]) -> Files {
    Files { names: names.into(), was_read: AtomicBool::new(false) }
}

fn drifts(drift: Option<Drift>) -> Probe {
    Probe { drift, was_asked: AtomicBool::new(false) }
}

impl Case<'_> {
    async fn decide(&self, recipes: &[Recipe]) -> RecipeDecision {
        let matches = rank(recipes, &Request { message: self.message, project_id: Some("p1"), ..Default::default() });
        let turn = RecipeTurn { message: self.message, auto_replay: self.auto_replay, around: self.around };
        decide(&matches, &turn, &self.files, &self.probe).await
    }
}

#[tokio::test]
async fn without_a_match_a_model_writes() {
    let decision = Case::default().decide(&[]).await;
    assert_eq!((decision.mode.as_str(), decision.recipe), ("generate", None));
    let other = Recipe { project_id: "other".into(), ..lint() };
    assert_eq!(Case::default().decide(&[other]).await.mode, "generate");
}

#[tokio::test]
async fn replays_what_fits_and_is_ready() {
    let decision = Case::default().decide(&[lint()]).await;
    assert_eq!((decision.mode.as_str(), decision.needs_confirmation), ("exact", false));
    let recipe = decision.recipe.unwrap();
    assert_eq!((recipe.id, recipe.uses, recipe.reverts), ("b".repeat(64), 3, 0));

    let decision = Case { files: files([]), ..Default::default() }.decide(&[lint()]).await;
    assert_eq!(decision.mode, "suggest");
    assert!(decision.why.contains("package.json"));
}

#[tokio::test]
async fn the_workspace_is_only_read_for_a_replay() {
    let off = Case { auto_replay: AutoReplay::Off, ..Default::default() };
    assert_eq!(off.decide(&[lint()]).await.mode, "suggest");
    assert!(!off.files.was_read.load(Ordering::Relaxed));

    let missing = Case { files: files([]), ..Default::default() };
    missing.decide(&[lint()]).await;
    assert!(missing.files.was_read.load(Ordering::Relaxed));
    assert!(!missing.probe.was_asked.load(Ordering::Relaxed), "the files are compared after the preconditions hold");
}

#[tokio::test]
async fn slots_are_filled_or_asked_for() {
    let slot = json!({"name": "x", "kind": "identifier"});
    let recipe = Recipe { preconditions: lint().preconditions, ..with_slot(INTENT, slot, None) };
    let decision = Case::default().decide(&[recipe]).await;
    assert_eq!((decision.mode.as_str(), decision.needs_confirmation), ("exact", true));
    let slot = &decision.slots.unwrap()[0];
    assert_eq!((slot.name.as_str(), slot.filled), ("x", false));

    let intent = "create a React component Button";
    let component = with_slot(intent, json!({"name": "componentName", "kind": "identifier"}), None);
    assert_eq!(Case { message: intent, files: files([]), ..Default::default() }.decide(&[component]).await.mode, "exact");

    let util = with_slot("create file src/a/util.ts", json!({"name": "targetPath", "kind": "path"}), Some("src/a/util.ts"));
    let decision = Case { message: "create file src/b/util.ts", files: files([]), ..Default::default() }.decide(&[util]).await;
    assert_eq!((decision.mode.as_str(), decision.needs_confirmation), ("exact", true));
    let slot = &decision.slots.unwrap()[0];
    assert_eq!((slot.name.as_str(), slot.value.as_deref(), slot.filled), ("targetPath", Some("src/b/util.ts"), true));
}

#[tokio::test]
async fn a_slot_takes_what_the_editor_shows() {
    let component =
        with_slot("create a React component Button", json!({"name": "componentName", "kind": "identifier", "examples": ["Button"]}), Some("Button"));
    let (paths, identifiers) = (["src/Header.tsx".to_string()], ["Header".to_string()]);
    let around = Around { paths: &paths, identifiers: &identifiers, ..Default::default() };
    let decision = Case { message: "create a component", around, files: files([]), ..Default::default() }.decide(&[component]).await;
    assert_eq!((decision.mode.as_str(), decision.needs_confirmation), ("exact", true));
    assert_eq!(decision.slots.unwrap()[0].value.as_deref(), Some("Header"));
}

#[tokio::test]
async fn changed_files_are_not_overwritten_without_a_question() {
    for drift in [Some(Drift::Changed), None] {
        assert_ne!(Case { probe: drifts(drift), ..Default::default() }.decide(&[lint()]).await.mode, "exact", "{drift:?}");
    }
    let decision = Case { probe: drifts(Some(Drift::Mergeable)), ..Default::default() }.decide(&[lint()]).await;
    assert_eq!((decision.mode.as_str(), decision.needs_confirmation), ("exact", true));
    assert!(decision.why.contains("clean merge"));
}

#[tokio::test]
async fn several_recipes_need_a_question() {
    let decision = Case { files: files([]), ..Default::default() }.decide(&[writes("b", "src/Button.tsx"), writes("c", "src/Button.test.tsx")]).await;
    assert!(decision.needs_confirmation);
    assert_eq!(decision.compose.unwrap().recipes.len(), 2);
    assert!(decision.preview.unwrap().contains("Will run 2 recipes"));

    let decision = Case::default().decide(&[lint(), Recipe { id: "c".repeat(64), ..lint() }]).await;
    assert_eq!(decision.matches.unwrap().len(), 2);
    assert!(decision.needs_confirmation && decision.why.contains("2 recipes match"), "{}", decision.why);
}

#[tokio::test]
async fn a_revert_counts_for_a_while() {
    let reverted = |last: String| {
        let mut recipe = Recipe { last_replayed_at: Some(last), ..lint() };
        (recipe.stats.replays, recipe.stats.ok, recipe.stats.reverted) = (5, 4, 1);
        [recipe]
    };
    assert_eq!(Case::default().decide(&reverted("2020-01-01T00:00:00.000Z".into())).await.mode, "exact");
    assert_eq!(Case::default().decide(&reverted(js::iso_string(clock::now_ms()))).await.mode, "suggest");
}

#[tokio::test]
async fn tells_why_a_global_recipe_does_not_fit() {
    let preconditions = from_value(json!([{"kind": "framework", "value": "react"}])).unwrap();
    let decision = Case::default().decide(&[Recipe { scope: Scope::Global, preconditions, ..recipe("b", INTENT) }]).await;
    assert_eq!(decision.mode, "suggest");
    assert!(decision.why.contains("global recipe refused") && decision.why.contains("react"), "{}", decision.why);
}
