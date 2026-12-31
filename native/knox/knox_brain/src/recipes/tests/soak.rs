// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-83 and MC-84: a thousand turns, a large repository and many recipes keep their cost.

use super::{Folder, write};
use crate::recipes::matcher::{self, Request};
use crate::recipes::preconditions::{self, Workspace};
use crate::recipes::replay::{Options, Outcome, replay_exact};
use crate::recipes::store::{self, Query, Reach};
use crate::recipes::{NewRecipe, Oracle, OracleKind, Precondition, Recipe, Status, budget, family, intent, promotion, slots};
use crate::store::outcomes::ReplayOutcome;
use crate::testing::TestBrain;
use anyhow::{Result, bail};
use async_trait::async_trait;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

const TURNS: usize = 1000;
const REQUESTS: usize = 400;
const AT: i64 = 1_780_272_000_000;
const PROJECT: &str = "soak-project";

fn request(n: usize) -> String {
    let looks = [
        "red", "blue", "green", "quick", "slow", "tiny", "huge", "calm", "bold", "dark", "pale", "warm", "cold", "sharp", "soft", "wild", "neat", "plain",
        "rich", "odd",
    ];
    let things = [
        "button", "modal", "table", "router", "parser", "cache", "queue", "logger", "form", "chart", "menu", "tabs", "badge", "toast", "avatar", "slider",
        "tooltip", "drawer", "header", "footer",
    ];
    format!("create a {} {} component", looks[n % looks.len()], things[n / looks.len() % things.len()])
}

fn new_recipe(message: &str, path: &str, blob: &str) -> NewRecipe {
    NewRecipe {
        project_id: PROJECT.into(),
        title: message.into(),
        intent_text: message.into(),
        intent_fingerprint: intent::fingerprint(message).key,
        steps: vec![write(path, blob)],
        preconditions: vec![Precondition::new("file_absent", path)],
        oracle: Some(Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: Some("npm run build".into()) }),
        ..NewRecipe::default()
    }
}

fn slowest_of_95_percent(mut times: Vec<Duration>) -> Duration {
    times.sort_unstable();
    times[(times.len() * 95 / 100).min(times.len() - 1)]
}

#[tokio::test]
async fn a_thousand_turns_stay_small_and_quick() {
    let brain = TestBrain::new();
    let folder = Folder::default();
    let mut sizes: HashMap<String, u64> = HashMap::new();
    let size_of = |sizes: &HashMap<String, u64>, hash: &str| sizes.get(hash).copied().unwrap_or(0);
    let bytes = || std::fs::metadata(brain.dir.path().join("memory/brain.sqlite")).unwrap().len();
    let live = || store::list_all(&brain.db(), &Query { statuses: Some(&store::LIVE), ..Query::default() }).unwrap();
    let (mut replays, mut matching, mut half) = (Vec::new(), Vec::new(), 0);
    for turn in 0..TURNS {
        // Some requests come often, most once or twice.
        let n = if turn % 3 == 0 { turn % 20 } else { turn * 7919 % REQUESTS };
        let message = request(n);
        let started = Instant::now();
        let found = matcher::find(&brain.db(), &Request { message: &message, project_id: Some(PROJECT), ..Request::default() }).unwrap();
        matching.push(started.elapsed());
        if let Some(best) = found.first().filter(|best| best.replayable) {
            let path = best.recipe.steps[0].path.clone().unwrap();
            crate::recipes::ports::Tools::delete_file(&folder, &path).await.unwrap();
            let started = Instant::now();
            let result = replay_exact(&best.recipe, &Options::default(), &folder).await.unwrap();
            replays.push(started.elapsed());
            assert_eq!(result.outcome, Outcome::Applied);
            store::record_replay(&brain.db(), &best.recipe.id, ReplayOutcome::Ok).unwrap();
        } else {
            let text = format!("// {message}\n{}", "x".repeat(2000 + n % 5 * 500));
            let blob = folder.add_blob(&text);
            sizes.insert(blob.clone(), text.len() as u64);
            let db = brain.db();
            let (recipe, _) = store::create(&db, &new_recipe(&message, &format!("src/{}.ts", message.replace(' ', "-")), &blob)).unwrap();
            // Work that is seen again is verified (MC-15).
            if recipe.status == Status::Candidate && recipe.capture_count >= 2 {
                store::transition(&db, &recipe.id, Status::Verified).unwrap();
            } else if recipe.status == Status::Candidate {
                store::record_capture(&db, &recipe.id, recipe.oracle.as_ref().unwrap()).unwrap();
            }
        }
        if turn % 100 == 99 {
            budget::maintain(&brain.db(), &|hash| size_of(&sizes, hash), AT).unwrap();
            assert!(live().len() <= REQUESTS + budget::MAX_VARIANTS);
            if turn + 1 == TURNS / 2 {
                half = bytes();
            }
        }
    }

    let names = [
        "Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf", "Hotel", "India", "Juliet", "Kilo", "Lima", "Mike", "November", "Oscar", "Papa",
        "Quebec", "Romeo", "Sierra", "Tango",
    ];
    for name in names {
        let blob = folder.add_blob(&format!("export function {name}() {{ return \"{name}\"; }}\n"));
        let recipe = store::create(&brain.db(), &new_recipe(&format!("create a {name} component"), &format!("src/{name}.ts"), &blob)).unwrap().0;
        let recipe = promotion::accept(&brain.db(), &recipe.id, AT).unwrap().0;
        family::link(&brain.brain, recipe, Some(&folder)).await.unwrap();
    }
    budget::maintain(&brain.db(), &|hash| size_of(&sizes, hash), AT).unwrap();
    let kept = live();
    let mut families: BTreeMap<&str, usize> = BTreeMap::new();
    for recipe in &kept {
        *families.entry(recipe.family_id.as_deref().unwrap_or(&recipe.id)).or_default() += 1;
    }
    assert!(families.values().all(|count| *count <= budget::MAX_VARIANTS), "{families:?}");

    // A variant of the family is made for a name that none of them has.
    let is_named = |recipe: &&Recipe| names.iter().any(|name| recipe.steps[0].path.as_deref() == Some(&format!("src/{name}.ts")));
    let slotted = kept.iter().filter(is_named).find(|recipe| !recipe.slots.is_empty()).expect("a recipe with a slot");
    let fill = slots::fill(&slotted.slots, "create a component named WidgetX", &slots::Around::default());
    let blob = crate::recipes::ports::Blobs::read_blob(&folder, slotted.steps[0].blob_hash.as_deref().unwrap()).await.unwrap().unwrap();
    let contents = [(slotted.steps[0].path.clone().unwrap(), String::from_utf8(blob).unwrap())].into();
    let applied = slots::apply(slotted, &fill.values, &contents).unwrap();
    let shown = crate::recipes::preview::preview(&applied.recipe, &applied.texts, &folder).await.unwrap();
    let result = replay_exact(&applied.recipe, &Options { writes: shown.writes, ..Options::default() }, &folder).await.unwrap();
    assert_eq!((result.outcome, folder.text("src/WidgetX.ts").is_some()), (Outcome::Applied, true));

    assert!(replays.len() > 100, "{}", replays.len());
    let pinned = store::pinned_blobs(&brain.db()).unwrap();
    assert!(pinned.len() <= REQUESTS + budget::MAX_VARIANTS);
    assert!(pinned.iter().map(|hash| size_of(&sizes, hash)).sum::<u64>() <= budget::MAX_BLOB_BYTES);
    let limit = Duration::from_millis(300);
    assert!(slowest_of_95_percent(replays) < limit && slowest_of_95_percent(matching) < limit);
    // The file is small, and the second half grows less than the first.
    assert!(bytes() < 16 << 20 && bytes() - half < half * 3 / 2 + (1 << 20), "{half} then {}", bytes());
}

/// A repository with half a million files, which fails on any question that a recipe does not need.
#[derive(Default)]
struct Large {
    paths: Vec<String>,
    asked: Mutex<Vec<String>>,
}

impl Large {
    fn ask(&self, what: &str, path: &str) {
        self.asked.lock().push(format!("{what} {path}"));
    }

    fn count(&self, what: &str) -> usize {
        self.asked.lock().iter().filter(|asked| asked.starts_with(what)).count()
    }
}

#[async_trait]
impl Workspace for Large {
    async fn root_entries(&self) -> Result<Vec<String>> {
        self.ask("root", "");
        Ok(["package.json", "tsconfig.json", "src", "node_modules", ".git"].map(str::to_owned).into())
    }

    async fn read_text(&self, path: &str) -> Result<Option<String>> {
        self.ask("read", path);
        match path {
            "package.json" => Ok(Some(r#"{"dependencies":{"react":"1"}}"#.into())),
            "Cargo.toml" | "requirements.txt" | "pyproject.toml" => Ok(None),
            _ => bail!("{path} is no manifest"),
        }
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        self.ask("stat", path);
        assert!(self.paths.iter().any(|known| known == path), "no recipe names {path}");
        Ok(false)
    }

    async fn dirty_paths(&self, paths: &[&str]) -> Result<Option<Vec<String>>> {
        self.ask("git", &paths.join(" "));
        assert!(paths.iter().all(|path| self.paths.iter().any(|known| known == path)));
        Ok(Some(Vec::new()))
    }

    fn kind(&self, _root_entries: &[String]) -> Option<String> {
        Some("node".into())
    }
}

#[tokio::test]
async fn a_large_repository_costs_what_a_small_one_does() {
    let paths: Vec<String> = (0..60).map(|n| format!("src/gen/file{n}.ts")).collect();
    let step = |(n, path): (usize, &String)| crate::recipes::Step { base_blob_hash: (n % 2 == 1).then(|| format!("base{n}")), ..write(path, &format!("b{n}")) };
    let steps: Vec<_> = paths.iter().enumerate().map(step).collect();
    let mut checks = preconditions::of_steps(&steps);
    checks.extend(
        [("language", "typescript"), ("framework", "react"), ("dependency", "react"), ("dependency", "lodash")]
            .map(|(kind, value)| Precondition::new(kind, value)),
    );
    let repository = Large { paths, ..Large::default() };
    assert!(!preconditions::check(&checks, &repository).await.is_empty());
    // One `git status` for all of the paths, one look at each, and every manifest once.
    assert_eq!((repository.count("root"), repository.count("git"), repository.count("read package.json")), (1, 1, 1));
    assert_eq!(repository.asked.lock().iter().find(|asked| asked.starts_with("git")).unwrap().split(' ').count(), 61);
    assert!(repository.count("stat") <= 60);

    let small = Large::default();
    assert!(preconditions::check(&[Precondition::new("language", "typescript")], &small).await.is_empty());
    assert_eq!(*small.asked.lock(), ["root "]);
}

#[test]
fn many_recipes_are_listed_with_their_steps() {
    let brain = TestBrain::new();
    let db = brain.db();
    let project = Query { reach: Reach::Project(PROJECT), ..Query::default() };
    let list = || {
        let before = db.lists.get();
        (store::list_all(&db, &project).unwrap(), db.lists.get() - before)
    };
    assert_eq!(list(), (Vec::new(), 1));
    for n in 0..150 {
        let command = crate::recipes::Step { command: Some("npm test".into()), ..Default::default() };
        let recipe = new_recipe(&format!("request number{n}x"), &format!("src/a{n}.ts"), &format!("h{n}"));
        store::create(&db, &NewRecipe { steps: vec![recipe.steps[0].clone(), command], ..recipe }).unwrap();
    }
    // One query for the recipes and one for the steps of all.
    let (listed, queries) = list();
    assert_eq!((listed.len(), queries), (150, 2));
    for recipe in listed {
        assert!(recipe.steps.len() == 2 && recipe.steps[0].path.is_some() && recipe.steps[1].command.as_deref() == Some("npm test"));
    }
}
