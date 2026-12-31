// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-80: work that was done once is done again without a model, or not at all (`eval/recipeGolden.test.ts`). The recipes are in a real
//! brain. That the chat replays them is tested in `knox_host`.

use anyhow::{Result, bail};
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_agent::turn::decision::{AutoReplay, Drift};
use knox_agent::turn::recipes::{DriftProbe, RecipeTurn, decide};
use knox_brain::brain::Brain;
use knox_brain::recipes::ports::{Blobs, Files, Tools};
use knox_brain::recipes::preconditions::Workspace;
use knox_brain::recipes::preview::{Advice, Preview, preview};
use knox_brain::recipes::replay::{Context, Options, Outcome, Replay, failure_context, replay_exact};
use knox_brain::recipes::slots::{self, Around};
use knox_brain::recipes::{NewRecipe, Oracle, OracleKind, Precondition, Recipe, Scope, Slot, SlotKind, Status, Step, StepKind};
use knox_brain::recipes::{feedback, intent, matcher, promotion, store};
use knox_types::protocol::turn::RecipeDecision;
use knox_util::clock;
use knox_util::crypto::sha256_hex;
use knox_util::testing::GlobalDir;
use std::collections::BTreeMap;
use std::sync::Mutex;

const BASE: &str = "export const a = 1;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;";
const RESULT: &str = "export const a = 1;\nexport const b = 2;\nexport const c = 3;\nexport const d = 4;\nexport const e = 5;";
const INTENT: &str = "add the e constant";

/// A workspace in memory, and the texts that recipes know by their hash.
struct Folder {
    files: Mutex<BTreeMap<String, String>>,
    before: Mutex<BTreeMap<String, String>>,
    blobs: Vec<String>,
    /// What the check of the recipe says when it fails.
    failure: Option<&'static str>,
}

impl Folder {
    fn of(files: &[(&str, &str)], blobs: &[&str]) -> Self {
        let files = files.iter().map(|(path, text)| (path.to_string(), text.to_string())).collect();
        Self { files: Mutex::new(files), before: Mutex::default(), blobs: blobs.iter().map(|text| text.to_string()).collect(), failure: None }
    }

    fn with(text: &str) -> Self {
        Self::of(&[("src/a.ts", text)], &[BASE, RESULT])
    }

    fn text(&self, path: &str) -> Option<String> {
        self.files.lock().unwrap().get(path).cloned()
    }

    fn change(&self, path: &str, text: Option<String>) -> Result<()> {
        let mut files = self.files.lock().unwrap();
        match text {
            Some(text) => files.insert(path.into(), text),
            None => files.remove(path),
        };
        Ok(())
    }
}

#[async_trait]
impl Blobs for Folder {
    async fn read_blob(&self, hash: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.blobs.iter().find(|text| sha256_hex(text) == hash).map(|text| text.clone().into_bytes()))
    }
}

#[async_trait]
impl Files for Folder {
    async fn current_hash(&self, path: &str) -> Result<Option<String>> {
        Ok(self.text(path).map(sha256_hex))
    }

    async fn read_current(&self, path: &str) -> Result<Option<String>> {
        Ok(self.text(path))
    }

    async fn stays_inside(&self, _: &str) -> bool {
        true
    }

    fn danger(&self, _: &str) -> Option<String> {
        None
    }
}

#[async_trait]
impl Tools for Folder {
    async fn create_checkpoint(&self, _: &str) -> Result<String> {
        *self.before.lock().unwrap() = self.files.lock().unwrap().clone();
        Ok("before".into())
    }

    async fn restore_checkpoint(&self, _: &str) -> Result<()> {
        *self.files.lock().unwrap() = self.before.lock().unwrap().clone();
        Ok(())
    }

    async fn write_file(&self, path: &str, content: &[u8]) -> Result<()> {
        self.change(path, Some(String::from_utf8(content.to_vec())?))
    }

    async fn delete_file(&self, path: &str) -> Result<()> {
        self.change(path, None)
    }

    async fn run_command(&self, command: &str) -> Result<()> {
        bail!("no recipe here has a command: {command}")
    }

    async fn verify(&self, _: &Recipe) -> Result<()> {
        self.failure.map_or(Ok(()), |failure| bail!(failure))
    }
}

#[async_trait]
impl Workspace for Folder {
    async fn root_entries(&self) -> Result<Vec<String>> {
        Ok(vec!["src".into(), "package.json".into()])
    }

    async fn read_text(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        Ok(self.text(path).is_some())
    }

    async fn dirty_paths(&self, _: &[&str]) -> Result<Option<Vec<String>>> {
        Ok(Some(Vec::new()))
    }

    fn kind(&self, _: &[String]) -> Option<String> {
        None
    }
}

#[async_trait]
impl DriftProbe for Folder {
    async fn drift(&self, recipe: &Recipe) -> Result<Drift> {
        let preview = preview(recipe, &IndexMap::new(), self).await?;
        Ok(match preview.advice() {
            _ if !preview.is_drifted => Drift::None,
            Advice::Merge => Drift::Mergeable,
            Advice::Exact | Advice::Adapt => Drift::Changed,
        })
    }
}

struct Memory {
    brain: Brain,
    _home: GlobalDir,
}

impl Memory {
    fn new() -> Self {
        let home = GlobalDir::new();
        Self { brain: Brain::of_user(), _home: home }
    }

    /// A recipe that the user accepted.
    fn learned(&self, new: NewRecipe) -> Recipe {
        let db = self.brain.db().unwrap();
        let (recipe, _) = store::create(&db, &new).unwrap();
        let (recipe, _) = promotion::accept(&db, &recipe.id, clock::now_ms()).unwrap();
        assert_eq!(recipe.status, Status::Verified);
        recipe
    }

    fn find(&self, message: &str, facts: &[(i64, f64)]) -> Vec<matcher::Match> {
        let request = matcher::Request { message, project_id: Some("p"), found_facts: facts, ..Default::default() };
        matcher::find(&self.brain.db().unwrap(), &request).unwrap()
    }

    async fn decide(&self, message: &str, folder: &Folder, auto_replay: AutoReplay) -> RecipeDecision {
        let matches = self.find(message, &[]);
        decide(&matches, &RecipeTurn { message, auto_replay, around: Around::default() }, folder, folder).await
    }

    /// What a turn does: the replay when it needs no question, and what the model hears when that failed.
    async fn turn(&self, folder: &Folder) -> (RecipeDecision, Option<Replay>, String) {
        let decision = self.decide(INTENT, folder, AutoReplay::Exact).await;
        if decision.mode != "exact" || decision.needs_confirmation {
            return (decision, None, String::new());
        }
        let recipe = store::must_get(&self.brain.db().unwrap(), &decision.recipe.as_ref().unwrap().id).unwrap();
        let replay = replay_exact(&recipe, &Options::default(), folder).await.unwrap();
        let context = failure_context(&replay, &Context::default());
        (decision, Some(replay), context)
    }
}

fn write(path: &str, before: Option<&str>, after: &str) -> Step {
    let (base_blob_hash, blob_hash) = (before.map(sha256_hex), Some(sha256_hex(after)));
    Step { kind: StepKind::WriteFile, path: Some(path.into()), blob_hash, base_blob_hash, checkpoint_id: Some("cp1".into()), ..Step::default() }
}

fn new_recipe(intent: &str, steps: Vec<Step>) -> NewRecipe {
    NewRecipe {
        project_id: "p".into(),
        title: intent.into(),
        intent_text: intent.into(),
        intent_fingerprint: intent::fingerprint(intent).key,
        steps,
        oracle: Some(Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None }),
        ..NewRecipe::default()
    }
}

/// Adds a line to `src/a.ts`.
fn add_e() -> NewRecipe {
    NewRecipe { preconditions: vec![Precondition::new("file_exists", "src/a.ts")], ..new_recipe(INTENT, vec![write("src/a.ts", Some(BASE), RESULT)]) }
}

#[tokio::test]
async fn known_work_needs_no_model() {
    let memory = Memory::new();
    memory.learned(add_e());
    let folder = Folder::with(BASE);
    let (decision, replay, told) = memory.turn(&folder).await;
    assert_eq!((decision.mode.as_str(), replay.unwrap().outcome, told.as_str()), ("exact", Outcome::Applied, ""), "{}", decision.why);
    assert_eq!(folder.text("src/a.ts").unwrap(), RESULT);
}

#[tokio::test]
async fn an_edit_elsewhere_in_the_file_is_merged_after_a_question() {
    let memory = Memory::new();
    let recipe = memory.learned(add_e());
    let edited = BASE.replace("a = 1", "a = 100");
    let folder = Folder::with(&edited);
    let (decision, replay, _) = memory.turn(&folder).await;
    assert_eq!((decision.mode.as_str(), decision.needs_confirmation, replay), ("exact", true, None), "{}", decision.why);
    assert_eq!(folder.text("src/a.ts").unwrap(), edited);
    // The user says yes.
    let shown: Preview = preview(&recipe, &IndexMap::new(), &folder).await.unwrap();
    assert!(shown.is_drifted && shown.conflicts().is_empty());
    let replay = replay_exact(&recipe, &Options { writes: shown.writes, ..Options::default() }, &folder).await.unwrap();
    assert_eq!((replay.outcome, folder.text("src/a.ts").unwrap()), (Outcome::Applied, RESULT.replace("a = 1", "a = 100")));
}

#[tokio::test]
async fn a_recipe_whose_file_is_gone_is_refused() {
    let memory = Memory::new();
    memory.learned(add_e());
    let folder = Folder::of(&[], &[BASE, RESULT]);
    let (decision, replay, _) = memory.turn(&folder).await;
    assert_eq!((decision.mode.as_str(), replay), ("suggest", None));
    assert!(re!("(?i)refused").is_match(&decision.why), "{}", decision.why);
    assert!(folder.files.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_recipe_that_fails_its_check_is_taken_back() {
    let memory = Memory::new();
    let recipe = memory.learned(add_e());
    let folder = Folder { failure: Some("tsc: error TS2304"), ..Folder::with(BASE) };
    let (_, replay, told) = memory.turn(&folder).await;
    let replay = replay.unwrap();
    assert_eq!((replay.outcome, replay.is_restored, folder.text("src/a.ts").unwrap().as_str()), (Outcome::FailedVerify, true, BASE));
    assert!(told.contains("TS2304"), "{told}");
    let after = feedback::record(&memory.brain.db().unwrap(), &replay).unwrap().unwrap();
    assert_eq!((after.id, after.stats.failed_verify), (recipe.id, 1));
}

#[tokio::test]
async fn a_replay_that_the_user_took_back_does_not_come_again() {
    let memory = Memory::new();
    let recipe = memory.learned(add_e());
    let (_, replay, _) = memory.turn(&Folder::with(BASE)).await;
    {
        let db = memory.brain.db().unwrap();
        feedback::record(&db, &replay.unwrap()).unwrap();
        assert_eq!(feedback::revert(&db, &recipe.id).unwrap().unwrap().status, Status::Quarantined);
    }
    let folder = Folder::with(BASE);
    let (decision, replay, _) = memory.turn(&folder).await;
    assert_eq!((decision.mode.as_str(), replay, folder.text("src/a.ts").unwrap().as_str()), ("generate", None, BASE));
}

#[tokio::test]
async fn an_edit_in_the_same_lines_is_not_written_over() {
    let memory = Memory::new();
    let recipe = memory.learned(add_e());
    let mine = format!("{BASE}\n// my own tail");
    let folder = Folder::with(&mine);
    assert_eq!(preview(&recipe, &IndexMap::new(), &folder).await.unwrap().conflicts(), ["src/a.ts"]);
    let decision = memory.decide(INTENT, &folder, AutoReplay::Adapt).await;
    assert_eq!((decision.mode.as_str(), decision.needs_confirmation), ("adapt", true));
    assert_eq!(memory.decide(INTENT, &folder, AutoReplay::Exact).await.mode, "suggest");
    assert_eq!(replay_exact(&recipe, &Options::default(), &folder).await.unwrap().outcome, Outcome::Drifted);
    assert_eq!(folder.text("src/a.ts").unwrap(), mine);
}

/// P1.10: the same work with another name, another path or another package.
#[tokio::test]
async fn slots_take_the_values_of_the_new_request() {
    let button = "export function Button() { return <div>Button</div>; }";
    let card = "export function Card() { return <div>Card</div>; }";
    let util = "export const util = 1;\n";
    let (lodash, zod) = (r#"{ "dependencies": { "lodash": "^4" } }"#, r#"{ "dependencies": { "zod": "^4" } }"#);
    type Case<'a> = (SlotKind, &'a str, [&'a str; 2], [&'a str; 2], [&'a str; 2], Option<&'a str>);
    let cases: [Case<'_>; 3] = [
        (
            SlotKind::Identifier,
            "Button",
            ["Create a React component Button", "Create a React component Card"],
            ["src/components/Button.tsx", "src/components/Card.tsx"],
            [button, card],
            None,
        ),
        (SlotKind::Path, "src/a/util.ts", ["create file src/a/util.ts", "create file src/b/util.ts"], ["src/a/util.ts", "src/b/util.ts"], [util, util], None),
        (SlotKind::Package, "lodash", ["install package lodash", "install package zod"], ["package.json", "package.json"], [lodash, zod], Some("{}")),
    ];
    for (kind, example, [captured, asked], [old_path, new_path], [old, new], before) in cases {
        let memory = Memory::new();
        let slot = Slot { name: "slot".into(), kind, examples: vec![example.into()], ..Slot::default() };
        let recipe = memory.learned(NewRecipe {
            slots: vec![slot],
            slot_values: IndexMap::from_iter([("slot".into(), example.into())]),
            ..new_recipe(captured, vec![write(old_path, before, old)])
        });
        let folder = Folder::of(&before.map(|text| (old_path, text)).into_iter().collect::<Vec<_>>(), &[old]);
        // The user confirms the value.
        let decision = memory.decide(asked, &folder, AutoReplay::Exact).await;
        assert_eq!((decision.mode.as_str(), decision.needs_confirmation), ("exact", true), "{asked}: {}", decision.why);

        let fill = slots::fill(&recipe.slots, asked, &Around::default());
        assert_eq!((fill.unfilled, fill.from_message), (0, 1), "{asked}");
        let applied = slots::apply(&recipe, &fill.values, &IndexMap::from_iter([(old_path.into(), old.into())])).unwrap();
        let writes = preview(&applied.recipe, &applied.texts, &folder).await.unwrap().writes;
        let replay = replay_exact(&applied.recipe, &Options { writes, ..Options::default() }, &folder).await.unwrap();
        assert_eq!((replay.outcome, folder.text(new_path).as_deref()), (Outcome::Applied, Some(new)), "{asked}: {:?}", replay.reason);

        for hostile in ["../", "/etc/passwd", "$TOKEN"] {
            let values = IndexMap::from_iter([("slot".into(), hostile.into())]);
            assert!(slots::apply(&recipe, &values, &IndexMap::from_iter([(old_path.into(), old.into())])).is_err(), "{hostile}");
        }
    }
}

/// P7.5: a fact that the recall found lifts the recipe that it describes, but not for another request.
#[tokio::test]
async fn a_found_fact_helps_the_recipe_it_describes() {
    let memory = Memory::new();
    let recipe = memory.learned(add_e());
    store::set_memory_id(&memory.brain.db().unwrap(), &recipe.id, Some(11)).unwrap();
    assert!(memory.find(INTENT, &[(11, 1.0)])[0].replayable);
    assert!(memory.find("rewrite the database layer", &[(11, 1.0)]).is_empty());
}

/// P7.5: a recipe that the language server checked has no command, and is checked again all the same.
#[tokio::test]
async fn a_recipe_without_a_command_is_checked() {
    let memory = Memory::new();
    let oracle = Oracle { kind: OracleKind::Lsp, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None };
    memory.learned(NewRecipe { oracle: Some(oracle), ..add_e() });
    let (_, replay, _) = memory.turn(&Folder::with(BASE)).await;
    assert_eq!(replay.unwrap().outcome, Outcome::Applied);
    let folder = Folder { failure: Some("src/a.ts: type error"), ..Folder::with(BASE) };
    let (_, replay, _) = memory.turn(&folder).await;
    let replay = replay.unwrap();
    assert_eq!((replay.outcome, replay.is_restored, folder.text("src/a.ts").unwrap().as_str()), (Outcome::FailedVerify, true, BASE));
}

#[tokio::test]
async fn a_file_is_deleted_again() {
    let memory = Memory::new();
    let step = Step { kind: StepKind::DeleteFile, path: Some("src/old.ts".into()), checkpoint_id: Some("cp1".into()), ..Step::default() };
    let recipe = memory.learned(new_recipe("delete src/old.ts", vec![step]));
    let folder = Folder::of(&[("src/old.ts", "x")], &[]);
    let replay = replay_exact(&recipe, &Options::default(), &folder).await.unwrap();
    assert_eq!((replay.outcome, folder.text("src/old.ts")), (Outcome::Applied, None));
}

/// P7.5.
#[tokio::test]
async fn a_recipe_for_every_project_has_to_fit_this_one() {
    let memory = Memory::new();
    let global =
        NewRecipe { project_id: "other".into(), scope: Scope::Global, preconditions: vec![Precondition::new("file_exists", "package.json")], ..add_e() };
    let recipe = memory.learned(global);
    assert_eq!(memory.find(INTENT, &[])[0].recipe.id, recipe.id);
    let folder = Folder::with(BASE);
    let (decision, replay, _) = memory.turn(&folder).await;
    assert_eq!((decision.mode.as_str(), replay, folder.text("src/a.ts").unwrap().as_str()), ("suggest", None, BASE));
    assert!(decision.why.contains("global recipe refused") && decision.why.contains("package.json"), "{}", decision.why);
}
