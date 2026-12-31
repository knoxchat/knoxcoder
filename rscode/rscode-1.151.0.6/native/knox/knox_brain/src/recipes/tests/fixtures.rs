// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The results of 2.x: its functions over a list of texts, and what it captured, found, previewed and replayed in small
//! workspaces (`tests/fixtures/recipes`).

use super::{Folder, Reply};
use crate::recipes::capture::{self, FileChange, Outcome, ToolCall, Turn};
use crate::recipes::matcher::{self, Request};
use crate::recipes::preview::Advice;
use crate::recipes::replay::{self, Context, Options, Replay, replay_exact};
use crate::recipes::slots::{self, Around, Fill, Run};
use crate::recipes::store::{self, Query};
use crate::recipes::{
    NewRecipe, Recipe, SlotKind, Status, adapt, agent_view, budget, bundle, compose, feedback, hint, intent, merge3, metrics, preconditions, preview,
    promotion, self_review, skill,
};
use crate::store::Db;
use crate::testing::{TestBrain, fixture, same_json as same};
use crate::{soul, value};
use indexmap::IndexMap;
use knox_util::clock;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

fn read<T: DeserializeOwned>(value: &Value) -> T {
    T::deserialize(value).unwrap_or_else(|error| panic!("{error}: {value}"))
}

fn strings(value: &Value) -> Vec<String> {
    if value.is_null() { Vec::new() } else { read(value) }
}

#[test]
fn texts_are_read_as_in_2x() {
    let all: Value = fixture("recipes/texts.json");
    let rows = |name: &str| all[name].as_array().unwrap().iter();
    let text = |row: &Value, name: &str| row[name].as_str().unwrap().to_owned();
    for row in rows("fingerprints") {
        let message = text(row, "message");
        let found = intent::fingerprint(&message);
        assert_eq!((found.key, found.tokens), (text(row, "key"), read(&row["tokens"])), "{message:?}");
        assert_eq!(intent::mentioned_paths(&message), strings(&row["paths"]), "{message:?}");
    }
    for row in rows("similarities") {
        assert_eq!(intent::similarity(&text(row, "a"), &text(row, "b")), row["similarity"].as_f64().unwrap(), "{row}");
    }
    for row in rows("candidates") {
        // 2.x takes "named" for the name of a component that is "named Card".
        if row["kind"] == "identifier" && row["values"].as_array().unwrap().contains(&json!("named")) {
            assert!(!slots::candidates(&text(row, "text"), SlotKind::Identifier).contains(&"named".into()), "{row}");
            continue;
        }
        assert_eq!(slots::candidates(&text(row, "text"), read::<SlotKind>(&row["kind"])), strings(&row["values"]), "{row}");
    }
    for row in rows("safe") {
        assert_eq!(slots::is_safe_value(&text(row, "value")), row["safe"].as_bool().unwrap(), "{row}");
    }
    for row in rows("pairs") {
        assert_eq!(slots::extract(&read::<Run>(&row["a"]), &read::<Run>(&row["b"])), read::<Vec<slots::Pair>>(&row["pairs"]), "{row}");
    }
    for row in rows("signatures") {
        assert_eq!(self_review::signature(&text(row, "text")), text(row, "signature"), "{row}");
    }
    for row in rows("commands") {
        let danger = |_: &str| row["danger"].as_str().map(str::to_owned);
        assert_eq!(replay::command_problem(&text(row, "command"), &danger).as_deref(), row["problem"].as_str(), "{row}");
    }
}

#[test]
fn files_are_merged_as_in_2x() {
    let all: Value = fixture("recipes/texts.json");
    for row in all["merges"].as_array().unwrap() {
        let text = |name: &str| row[name].as_str().unwrap();
        let merged = merge3::merge3(text("base"), text("current"), text("result"));
        let expected = &row["merged"];
        assert_eq!(merged.as_deref().ok(), expected["text"].as_str(), "{row}");
        assert_eq!(merged.err().map(|error| error.to_string()).as_deref(), expected["reason"].as_str(), "{row}");
    }
    for row in all["diffs"].as_array().unwrap() {
        let (before, after) = (row["before"].as_str(), row["after"].as_str());
        assert_eq!(merge3::unified("src/a.ts", before, after, read(&row["max"])), row["diff"].as_str().unwrap(), "{row}");
        assert_eq!(serde_json::to_value(merge3::delta(before.unwrap_or_default(), after.unwrap_or_default())).unwrap(), row["delta"], "{row}");
    }
}

/// A bundle is untrusted, whatever is in it.
#[test]
fn bundles_are_read_as_in_2x() {
    let all: Value = fixture("recipes/shared.json");
    for row in all["bundles"].as_array().unwrap() {
        let blobs = strings(&row["blobs"]).into_iter().collect();
        let (taken, rejected) = bundle::receive(row.get("recipes"), &blobs, "mine");
        let whole = |field: &str| row[field].as_array().unwrap().clone();
        assert_eq!(taken, whole("inputs").iter().map(read::<NewRecipe>).collect::<Vec<_>>());
        let rejected = rejected.into_iter().map(|entry| json!({ "index": entry.index.map_or(-1, |index| index as i64), "reason": entry.reason }));
        assert_eq!(rejected.collect::<Vec<_>>(), whole("rejected"));
    }
}

/// The audit log of 2.x is counted as 2.x did, and the events are the same.
#[test]
fn metrics_are_counted_as_in_2x() {
    let all: Value = fixture("recipes/shared.json");
    let rows = |name: &str| all[name].as_array().unwrap().iter();
    let check = |event: &metrics::Event, expected: &Value| {
        assert_eq!((event.action.as_str(), event.is_success), (expected["action"].as_str().unwrap(), expected["outcome"] == "success"), "{expected}");
        assert_eq!(event.resource_id.as_deref(), expected["resourceId"].as_str());
        same(&event.counts, expected.get("counts").unwrap_or(&json!({})), "counts");
        same(&event.details, &expected["details"], "details");
    };
    for row in rows("replays") {
        let written = strings(&row["written"]);
        let written: Vec<_> = written.iter().map(String::as_str).collect();
        let run = metrics::Run { written: &written, adapt_reply: row["reply"].as_str(), is_slotted: row["slotted"] == true };
        let event = metrics::replay("r", read(&row["status"]), read(&row["files"]), &run);
        assert_eq!(event.is_none(), row["event"].is_null());
        event.iter().for_each(|event| check(event, &row["event"]));
    }
    for row in rows("captures") {
        check(&metrics::capture(row["recipeId"].as_str(), row["reason"].as_str()), &row["event"]);
    }
    for row in rows("matches") {
        let best = row["title"].as_str().zip(row["score"].as_f64());
        check(&metrics::matched(row["replayable"] == true, best), &row["event"]);
    }
    rows("reverts").for_each(|row| check(&metrics::revert("r"), &row["event"]));
    let none = Map::new();
    for row in rows("summaries") {
        let logged = row["events"].as_array().unwrap().iter().map(|event| metrics::Logged {
            action: event["action"].as_str().unwrap(),
            counts: event["counts"].as_object().unwrap_or(&none),
            details: event["details"].as_object().unwrap_or(&none),
        });
        same(metrics::summarize(logged), &row["summary"], "summary");
    }
}

#[derive(Deserialize)]
struct Workspace {
    name: String,
    files: Texts,
    steps: Vec<Map<String, Value>>,
    rows: Value,
    live: Vec<String>,
    drafts: Vec<Value>,
}

type Texts = IndexMap<String, String>;

fn changed(files: &Texts, edits: &Value) -> Texts {
    let mut out = files.clone();
    for (path, text) in edits.as_object().into_iter().flatten() {
        match text.as_str() {
            Some(text) => out.insert(path.clone(), text.into()),
            None => out.shift_remove(path),
        };
    }
    out
}

/// A folder with these files, and with every blob that the workspace ever had.
fn folder(files: &Texts, blobs: &[String]) -> Folder {
    let files: Vec<_> = files.iter().map(|(path, text)| (path.as_str(), text.as_str())).collect();
    let texts: Vec<_> = blobs.iter().map(String::as_str).chain(files.iter().map(|(_, text)| *text)).collect();
    Folder::of(&files).with_blobs(&texts)
}

/// The time of a step in the fixture.
fn time_of(step: usize, before: usize) -> i64 {
    1_780_272_000_000 + 60_000 * (before + step + 1) as i64
}

struct Case<'a> {
    brain: &'a TestBrain,
    blobs: Vec<String>,
    files: Texts,
    previous: Texts,
}

async fn turn(case: &mut Case<'_>, step: &Map<String, Value>, at: &str, now_ms: i64) {
    let input = &step["turn"];
    if input["reset"] == true {
        case.files = case.previous.clone();
    }
    let before = case.files.clone();
    let after = changed(&before, &input["edits"]);
    let hash = |text: &String| knox_util::crypto::sha256_hex(text);
    let mut paths: Vec<_> = before.keys().chain(after.keys()).collect();
    paths.sort_unstable();
    paths.dedup();
    let change = |path: &&String| {
        let (old, new) = (before.get(*path), after.get(*path));
        let hashes = (old.map(hash), new.map(hash));
        (old != new).then(|| FileChange::new(path, hashes.0.as_deref(), hashes.1.as_deref().zip(new.map(String::as_bytes))))
    };
    let changes: Vec<_> = paths.iter().filter_map(change).collect();
    case.blobs.extend(after.values().cloned());

    // 2.x kept the command beside the metadata.
    let mut events: Vec<soul::Recorded> = read(&step["events"]);
    for (event, raw) in events.iter_mut().zip(step["events"].as_array().unwrap()) {
        event.event.metadata.extend(raw.get("command").map(|command| ("command".to_owned(), command.clone())));
    }
    let tool = |tool: &Value| ToolCall { name: read(&tool["name"]), args: tool["args"].clone(), is_done: tool["status"] == "done" };
    let tools: Vec<_> = input["tools"].as_array().into_iter().flatten().map(tool).collect();
    let include = strings(&input["include"]);
    let turn = Turn {
        project_id: "p1",
        session_id: "s1",
        message: input["message"].as_str().unwrap(),
        events: &events,
        mark: step["mark"].as_i64(),
        start_checkpoint_id: input["start"].as_str(),
        tools: &tools,
        allows_commands: input["allowsCommands"] == true,
        include: &include,
        verify_command: input["verifyCommand"].as_str().unwrap_or_default(),
    };
    let source = folder(&after, &case.blobs).changed(changes);
    let result = capture::capture(&case.brain.brain, &turn, &source, None, now_ms).await.unwrap();
    let expected = &step["result"];
    match result {
        Outcome::Skipped(skip) => same(skip, &expected["reason"], at),
        Outcome::Captured { recipe, is_new, is_promoted } => {
            same(&recipe, &expected["recipe"], at);
            assert_eq!((json!(is_new), json!(is_promoted)), (expected["created"].clone(), expected["promoted"].clone()), "{at}");
            if input["accept"] == true {
                let (accepted, _) = promotion::accept(&case.brain.db(), &recipe.id, now_ms).unwrap();
                same(accepted.status, &step["accepted"]["recipe"]["status"], at);
            }
        }
    }
    if input["keep"] != false {
        case.previous = std::mem::replace(&mut case.files, after);
    }
}

fn replay_value(replay: &Replay) -> Value {
    let mut out = json!({
        "status": replay.outcome, "recipeId": replay.recipe_id, "restored": replay.is_restored, "appliedPaths": replay.applied_paths, "driftedPaths": replay.drifted_paths,
    });
    let more = [("checkpointId", &replay.checkpoint_id), ("reason", &replay.reason)];
    for (name, value) in more.into_iter().filter_map(|(name, value)| Some((name, value.as_ref()?))) {
        out[name] = json!(value);
    }
    if let Some(outcome) = replay.counted() {
        out["outcome"] = json!(if outcome == crate::store::outcomes::ReplayOutcome::Ok { "ok" } else { "failedVerify" });
    }
    out
}

fn entries(preview: &preview::Preview) -> Value {
    let mut entries = serde_json::to_value(&preview.entries).unwrap();
    for entry in entries.as_array_mut().unwrap() {
        // 2.x left it out.
        if entry["needsApproval"] == false {
            entry.as_object_mut().unwrap().remove("needsApproval");
        }
    }
    entries
}

async fn ask(case: &mut Case<'_>, step: &Map<String, Value>, at: &str, now_ms: i64) {
    let input = &step["ask"];
    let start = changed(if input["reset"] == true { &case.previous } else { &case.files }, &input["files"]);
    same(&start, &step["files"], at);
    let message = input["message"].as_str().unwrap();
    let (open, mentioned) = (strings(&input["open"]), strings(&input["mentioned"]));
    let project_id = input.get("project").map_or(Some("p1"), Value::as_str);
    let request = Request { message, project_id, open_paths: &open, mentioned_paths: &mentioned, ..Request::default() };
    let matches = matcher::find(&case.brain.db(), &request).unwrap();
    same(&matches, &step["matches"], at);
    same(compose::plan(&matches).map(|plan| compose::preview(&plan)), &step["compose"], at);
    let rows: Vec<_> = matches.iter().map(|found| agent_view::Row::from(&found.recipe)).collect();
    same(agent_view::list(&rows, None), &step["list"], at);
    let found = agent_view::search(&case.brain.db(), "p1", message, 8, &[Status::Verified, Status::Candidate]).unwrap();
    same(found.iter().map(|recipe| &recipe.id).collect::<Vec<_>>(), &step["found"], at);
    let Some(best) = matches.first() else { return };
    let (recipe, why) = (&best.recipe, Some(best.why.as_str()));

    let mut disk = folder(&start, &case.blobs).dirty(&strings(&input["dirty"]).iter().map(String::as_str).collect::<Vec<_>>());
    if let Some(fail) = input["fail"].as_str() {
        disk = disk.failing(fail, "it failed");
    }
    same(hint::build(recipe, why, &disk, Some(&disk), hint::MAX_CHARS).await.unwrap(), &step["hint"], at);
    same(hint::stub(recipe, why).unwrap(), &step["stub"], at);
    same(agent_view::details(recipe, why, None).unwrap(), &step["meta"], at);
    let now = value::Params::default().value_of(&budget::vitals(recipe), now_ms);
    crate::testing::assert_close(now, step["value"].as_f64().unwrap(), 1e-9);
    same(bundle::share(recipe), &step["shared"], at);
    let mut proven = recipe.clone();
    proven.stats.ok = proven.stats.ok.max(skill::MIN_REPLAYS);
    if let (Some(skill), Value::Object(theirs)) = (skill::Proposal::new(&proven), &step["skill"]) {
        assert_eq!(skill.name(), theirs["name"], "{at}");
        let theirs = theirs["content"].as_str().unwrap().replace(&format!("Verified {} time", recipe.stats.ok), &format!("Verified {} time", proven.stats.ok));
        assert_eq!(skill.content(), theirs, "{at}");
    }
    let failures = preconditions::check(&recipe.preconditions, &disk).await;
    same(preconditions::summary(&failures), &step["checks"]["summary"], at);

    let fill = slots::fill(&recipe.slots, message, &Around { paths: &open, ..Around::default() });
    assert_eq!(fill, read::<Fill>(&step["fill"]), "{at}");
    let mut contents = Texts::new();
    for (path, hash) in recipe.steps.iter().filter_map(|step| step.file().zip(step.blob_hash.as_deref())) {
        let blob = super::Blobs::read_blob(&disk, hash).await.unwrap().unwrap();
        contents.insert(path.into(), String::from_utf8(blob).unwrap());
    }
    let expected = &step["applied"];
    match slots::apply(recipe, &fill.values, &contents) {
        Err(error) => same(error.to_string(), expected, at),
        Ok(applied) => {
            same(&applied.recipe.steps, &expected["steps"], at);
            same(&applied.recipe.preconditions, &expected["preconditions"], at);
            // Without a change there is nothing to write in place of the blobs.
            same(if applied.texts.is_empty() { &contents } else { &applied.texts }, &expected["texts"], at);
            let result = run(&applied, &disk, input, step, at).await;
            if input["record"] == true {
                feedback::record(&case.brain.db(), &result).unwrap();
                same(store::must_get(&case.brain.db(), &recipe.id).unwrap(), &step["recorded"], at);
                case.files = disk.files().into_iter().collect();
            }
        }
    }
    if let Some(reply) = input["reply"].as_str() {
        let disk = folder(&start, &case.blobs);
        run_adapted(recipe, &disk, &Reply::new(reply), input, &step["adapt"], at).await;
    }
}

async fn run(applied: &slots::Applied, disk: &Folder, input: &Value, step: &Map<String, Value>, at: &str) -> Replay {
    let preview = preview::preview(&applied.recipe, &applied.texts, disk).await.unwrap();
    let expected = &step["preview"];
    same(entries(&preview), &expected["entries"], at);
    same(&preview.commands, &expected["commands"], at);
    same(preview.is_drifted, &expected["drifted"], at);
    same(preview.conflicts(), &expected["conflicts"], at);
    let (files, delta) = preview.totals();
    same(json!({ "files": files, "added": delta.added, "removed": delta.removed }), &expected["totals"], at);
    let advice = match preview.advice() {
        Advice::Exact => "exact",
        Advice::Merge => "merge",
        Advice::Adapt => "adapt",
    };
    same(advice, &expected["action"], at);
    let text = preview.text();
    same(&text, &expected["text"], at);

    let include = input["include"].is_array().then(|| strings(&input["include"]));
    let options = Options { writes: preview.writes, include: include.as_deref(), ..Options::default() };
    let result = replay_exact(&applied.recipe, &options, disk).await.unwrap();
    let expected = &step["replay"];
    same(replay_value(&result), &expected["result"], at);
    same(disk.files(), &expected["files"], at);
    same(disk.log(), &expected["log"], at);
    same(replay::failure_context(&result, &Context { preview: Some(&text), ..Context::default() }), &expected["context"], at);
    result
}

async fn run_adapted(recipe: &Recipe, disk: &Folder, model: &Reply, input: &Value, expected: &Value, at: &str) {
    let plan = adapt::plan(recipe, input["message"].as_str().unwrap(), disk, model).await;
    if let Some(prompt) = expected["prompt"].as_str() {
        assert_eq!(model.prompts.lock()[0], prompt, "{at}");
    }
    let plan = match plan {
        Ok(plan) => plan,
        Err(error) => {
            // The words after the colon are those of the patch parser.
            let start = |text: &str| text.split_once(": ").map_or(text, |(start, _)| start).to_owned();
            let reason = expected["reason"].as_str().unwrap();
            assert!(start(&error.to_string()) == start(reason) || reason.starts_with("Patch hunk"), "{at}: {error} is not {reason}");
            return;
        }
    };
    let preview = adapt::preview(recipe, &plan, disk).await.unwrap();
    same(entries(&preview), &expected["entries"], at);
    same(preview.text(), &expected["text"], at);
    let approved = strings(&input["approve"]);
    let extra = plan.extra.into_iter().filter(|(path, _)| approved.contains(path)).collect();
    let label = adapt::label(recipe);
    let options = Options { label: Some(&label), writes: preview.writes, extra, ..Options::default() };
    same(replay_value(&replay_exact(recipe, &options, disk).await.unwrap()), &expected["result"], at);
    same(disk.files(), &expected["files"], at);
    same(disk.log(), &expected["log"], at);
}

fn rows(db: &Db, sql: &str) -> Vec<Value> {
    let mut statement = db.connection().prepare(sql).unwrap();
    let names: Vec<String> = statement.column_names().into_iter().map(str::to_owned).collect();
    let row = |row: &rusqlite::Row<'_>| {
        let cell = |at: usize| -> rusqlite::Result<Value> {
            match row.get(at)? {
                rusqlite::types::Value::Null => Ok(Value::Null),
                rusqlite::types::Value::Integer(number) => Ok(json!(number)),
                // JavaScript has one kind of number.
                rusqlite::types::Value::Real(number) if number.fract() == 0.0 => Ok(json!(number as i64)),
                rusqlite::types::Value::Real(number) => Ok(json!(number)),
                rusqlite::types::Value::Text(text) => Ok(json!(text)),
                rusqlite::types::Value::Blob(_) => panic!("a blob"),
            }
        };
        names.iter().enumerate().map(|(at, name)| Ok((name.clone(), cell(at)?))).collect::<rusqlite::Result<Map<_, _>>>().map(Value::Object)
    };
    statement.query_map([], row).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Captures, matches, fills, previews, merges, adapts and replays as 2.x did, and leaves the same rows.
#[tokio::test]
async fn workspaces_go_as_in_2x() {
    let workspaces: Vec<Workspace> = fixture("recipes/workspaces.json");
    let mut done = 0;
    for workspace in &workspaces {
        let brain = TestBrain::new();
        let blobs = workspace.files.values().cloned().collect();
        let mut case = Case { brain: &brain, blobs, files: workspace.files.clone(), previous: workspace.files.clone() };
        for (at, step) in workspace.steps.iter().enumerate() {
            let now_ms = time_of(at, done);
            clock::set_for_test(Some(now_ms));
            let name = format!("{} {at}", workspace.name);
            if step.contains_key("turn") { turn(&mut case, step, &name, now_ms).await } else { ask(&mut case, step, &name, now_ms).await }
        }
        done += workspace.steps.len();
        clock::set_for_test(None);

        let db = brain.db();
        same(rows(&db, "SELECT * FROM brain_recipe_steps ORDER BY rowid"), &workspace.rows["steps"], &workspace.name);
        same(rows(&db, "SELECT * FROM brain_recipes ORDER BY rowid"), &workspace.rows["recipes"], &workspace.name);
        let live = store::list_all(&db, &Query { statuses: Some(&store::LIVE), ..Query::default() }).unwrap();
        same(live.iter().map(|recipe| &recipe.id).collect::<Vec<_>>(), &json!(workspace.live), &workspace.name);
        let drafts: Vec<_> = workspace.drafts.iter().map(|draft| strings(&draft["recipeIds"])).collect();
        assert_eq!(self_review::drafts(&live).into_iter().map(|draft| draft.recipe_ids).collect::<Vec<_>>(), drafts);
    }
}

/// A brain that 2.x wrote before some of the columns were there.
#[test]
fn recipes_of_an_older_brain_are_read() {
    for date in ["2026-10-13", "2026-10-28", "2026-12-29"] {
        let brain = TestBrain::of_fixture(&format!("db/{date}.sqlite"));
        let db = brain.db();
        let recipe = store::must_get(&db, "r1").unwrap();
        assert_eq!((recipe.title.as_str(), recipe.status, recipe.steps.len(), recipe.is_live()), ("Add button", Status::Candidate, 1, true), "{date}");
        assert_eq!(recipe.steps[0].path.as_deref(), Some("src/Button.tsx"));
        let found = agent_view::search(&db, "", "add button", 8, &store::LIVE).unwrap();
        assert_eq!(found, [recipe.clone()], "{date}");
        // Without bytes and a checkpoint there is nothing to replay.
        assert!(replay::refusal(&recipe, &|_| None).is_some());
        budget::maintain(&db, &|_| 0, 1_788_300_000_000).unwrap();
        assert_eq!(store::must_get(&db, "r1").unwrap(), recipe, "{date}");
    }
}
