// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files of a Department are those of 2.x, byte by byte: a window of 2.x may work on the same folder.
//!
//! The TypeScript made `tests/fixtures/department`: the steps of a small company with the result of each, and its files after the first
//! half (`first`) and at the end (`second`). The tests take the same steps, once from nothing and once from the files of 2.x.

use crate::audit::{self, AuditKey};
use crate::board::{DecisionEffects, EffectOutcome, apply_ceo_action, artifact_detail, events_since, ledger_summary, snapshot};
use crate::budget::enforce_epic_budget;
use crate::changes::{CapturedChange, NewHead};
use crate::chart::{OrgChart, OrgPreset, WORKSPACE_ORG_YAML};
use crate::charter::CharterSet;
use crate::checkpoint_pins::referenced_checkpoints;
use crate::department::{Department, Office, RepoPorts};
use crate::gc::collect;
use crate::handoff::{NewHandoff, write_handoff};
use crate::human_seats::{HumanReview, pending_reviews, remind, submit_review};
use crate::kill_switch::{Runs, pause, stand_down};
use crate::landing::journal::{LandingJournal, Outcome, recover};
use crate::landing::revert::RevertJournal;
use crate::landing::{Landings, NewLandedFile, NewLanding};
use crate::org_files::OrgFiles;
use crate::ownership::OwnershipMap;
use crate::patch::diff_hash;
use crate::ports::FileContents;
use crate::resume::{backlog_tickets, epics_to_continue, movable_epics};
use crate::rituals::retro;
use crate::rounds::Lane;
use crate::scorecard::TrackRecord;
use crate::store::{By, ErrorCode, MIGRATIONS, OrgStore, OrgStoreError, org_root, store_path};
use crate::testing::*;
use crate::trees::TicketTree;
use crate::types::*;
use crate::workflow::{OrgActor, Step, WorkflowEnv, transition_ticket};
use crate::{contracts, hiring, org_config, org_report, reorg, scope_changes, work};
use anyhow::{Context, Result};
use async_trait::async_trait;
use knox_types::protocol::org::OrgActionResult;
use knox_util::testing::{GlobalDir, TempDir};
use knox_util::{js, uri};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/department").join(name)
}

fn to_value(value: &(impl Serialize + ?Sized)) -> Value {
    serde_json::to_value(value).unwrap()
}

fn read<T: DeserializeOwned>(value: &Value) -> T {
    serde_json::from_value(value.clone()).unwrap_or_else(|error| panic!("{error}: {value}"))
}

fn kind_of(step: &Value) -> RowKind {
    read(&step["kind"])
}

fn text_of<'a>(step: &'a Value, key: &str) -> &'a str {
    step[key].as_str().unwrap_or_default()
}

fn by(step: &Value) -> By<'_> {
    By { actor: text_of(step, "actor"), reason: step["reason"].as_str() }
}

/// What a decision of the CEO does to the files of the workspace.
struct Effects {
    files: OrgFiles,
    charters: CharterSet,
}

#[async_trait]
impl DecisionEffects for Effects {
    async fn apply(&self, office: &Office, effect: &DecisionEffect, _: &DecisionRequest) -> Option<Result<EffectOutcome>> {
        let done = match effect.kind {
            DecisionEffectKind::SeatHire => hiring::apply_seat_hire(&self.files, &self.charters, effect),
            DecisionEffectKind::OrgChange => reorg::apply_org_change(office, &self.files, &self.charters, effect),
            DecisionEffectKind::CharterChange => retro::apply_charter_change(&self.files, &self.charters, effect),
            _ => return None,
        };
        // The TypeScript that made the fixture named the files without the folder, and with `/`.
        let root = self.files.root().join("");
        let message = |message: &str| match message.split_once(&*root.to_string_lossy()) {
            Some((before, path)) => format!("{before}{}", if cfg!(windows) { path.replace('\\', "/") } else { path.into() }),
            None => message.into(),
        };
        Some(done.map(|done| EffectOutcome { message: message(&done.message), ..done }))
    }
}

struct NothingRuns;

#[async_trait]
impl Runs for NothingRuns {
    fn abort(&self) {}

    async fn wait(&self) -> Result<()> {
        Ok(())
    }

    async fn discard(&self, _ticket_id: &str) -> Result<()> {
        Ok(())
    }
}

/// One Department that takes the steps.
struct Company {
    clock: Arc<AtomicI64>,
    department: Department,
    tree: Arc<UserTree>,
    effects: Effects,
    workspace: TempDir,
    _global: GlobalDir,
}

fn open_store(clock: &Arc<AtomicI64>) -> Arc<OrgStore> {
    let clock = Arc::clone(clock);
    Arc::new(OrgStore::open_with(WORKSPACE, Box::new(move || clock.load(Ordering::Relaxed)), MIGRATIONS).unwrap())
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().map(Result::unwrap) {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() { copy_dir(&entry.path(), &target) } else { assert!(fs::copy(entry.path(), target).is_ok()) }
    }
}

impl Company {
    /// From the files of 2.x after the first half, or from nothing.
    fn new(org_yaml: &str, from: Option<&str>) -> Self {
        let (global, workspace) = (GlobalDir::new(), TempDir::new("parity"));
        let files = OrgFiles::new(workspace.path());
        match from {
            Some(saved) => {
                copy_dir(&fixture(saved).join("store"), store_path(WORKSPACE).unwrap().parent().unwrap());
                copy_dir(&fixture(saved).join("workspace"), &workspace.path().join(".knoxcoder/org"));
            }
            None => drop(files.write_org_yaml(org_yaml).unwrap()),
        }
        let clock = Arc::new(AtomicI64::new(T));
        let charters = CharterSet::builtin();
        let (chart, _) = OrgChart::of_yaml(org_yaml, WORKSPACE_ORG_YAML, &charters, OrgPreset::Standard).unwrap();
        let ownership = OwnershipMap::new(&chart.teams, &[]);
        let tree = Arc::new(UserTree::default());
        let trees = Arc::new(MemoryTrees::new(&tree));
        let ports = RepoPorts { lander: tree.clone(), verifier: tree.clone(), trees, workspace_dir: None };
        let department = department_of(Office::new(open_store(&clock), chart, ownership), ports);
        Self { clock, department, tree, effects: Effects { files, charters }, workspace, _global: global }
    }

    fn office(&self) -> &Office {
        &self.department.office
    }

    fn store(&self) -> &OrgStore {
        &self.department.office.store
    }

    fn reopen(&mut self) {
        self.store().close();
        self.department.office.store = open_store(&self.clock);
    }

    async fn take(&mut self, step: &Value) -> Result<Value> {
        let office = self.office();
        let store = self.store();
        let ticket = || office.ticket(text_of(step, "ticket"));
        let ids = |ids: Vec<String>| to_value(&ids);
        Ok(match text_of(step, "do") {
            "put" => {
                store.put_raw(kind_of(step), &step["row"], by(step))?;
                Value::Null
            }
            "put_bad" => {
                let refused = store.put_raw(kind_of(step), &step["row"], by(step)).unwrap_err();
                assert_eq!(OrgStoreError::code_of(&refused), Some(ErrorCode::InvalidRow));
                "invalid_row".into()
            }
            "edit" => {
                let mut row = store.history(kind_of(step), text_of(step, "id"))?.pop().and_then(|event| event.row).context("no row")?;
                let fields = row.as_object_mut().unwrap();
                fields.extend(read::<Map<String, Value>>(&step["set"]));
                fields.insert("updatedAt".into(), store.now().into());
                store.put_raw(kind_of(step), &row, by(step))?;
                Value::Null
            }
            "move" => {
                let (seat, to) = (text_of(step, "seat"), read(&step["to"]));
                let actor = office.env.role_of(seat).map_or_else(OrgActor::ceo, |role| OrgActor::seat(seat, role));
                let moved = transition_ticket(store, &*office.env, &Step { reason: step["reason"].as_str(), ..Step::new(text_of(step, "ticket"), to, &actor) });
                moved.map_or_else(|error| json!({ "error": error.to_string() }), |ticket| json!({ "state": ticket.state }))
            }
            "remove" => store.remove(kind_of(step), text_of(step, "id"), by(step))?.into(),
            "erase" => {
                let erased = store.erase(kind_of(step), text_of(step, "id"), by(step))?;
                json!({ "existed": erased.existed, "scrubbed": erased.scrubbed })
            }
            "revert_to" => {
                let version = step["version"].as_u64().unwrap() as usize;
                let seq = store.history(kind_of(step), text_of(step, "id"))?[version - 1].seq;
                store.revert_to::<Ticket>(text_of(step, "id"), seq, by(step))?;
                Value::Null
            }
            "next_ids" => {
                let kinds = [RowKind::Ticket, RowKind::ChangeRequest, RowKind::Decision, RowKind::Memo, RowKind::Roadmap];
                ids(kinds.into_iter().map(|kind| store.next_id(kind)).collect::<Result<_>>()?)
            }
            "rebuild" => {
                let rebuilt = store.rebuild_projection()?;
                json!({ "rows": rebuilt.rows, "unreadable": rebuilt.unreadable })
            }
            "ceo" => {
                let action = read(&step["action"]);
                let result = apply_ceo_action(office, &self.effects, read(&step["action"])).await;
                let epics = epics_to_continue(office, &action, &result)?;
                let mut result = to_value(&result);
                result["epics"] = ids(epics);
                result
            }
            "budget" => match enforce_epic_budget(office, &ticket()?)? {
                None => json!({ "parked": false }),
                Some(parked) => json!({ "parked": true, "decisionId": parked.decision_id, "reason": parked.reason }),
            },
            "tree" => {
                *self.tree.files.lock() = read(&step["files"]);
                Value::Null
            }
            "landing_journal" => {
                read::<LandingJournal>(&step["journal"]).write(store, None)?;
                Value::Null
            }
            "recover" => {
                let name = |outcome| match outcome {
                    Outcome::Finished => "finished",
                    Outcome::Undone => "undone",
                    Outcome::Left => "left",
                };
                let settled = recover(&self.department).await?.into_iter();
                let settled: Vec<Value> = settled.map(|one| json!({ "outcome": name(one.outcome), "tickets": one.tickets, "reason": one.reason })).collect();
                json!({ "settled": settled, "tree": *self.tree.files.lock(), "left": LandingJournal::read(store, None).is_some() })
            }
            "landing" => {
                let landing = &step["landing"];
                let (cr_id, ticket_id, at) = (text_of(landing, "crId"), text_of(landing, "ticketId"), landing["at"].as_i64().unwrap());
                let file = |file: &Value| {
                    let text = |key: &str| file[key].as_str().map(str::to_string);
                    NewLandedFile { path: text("path").unwrap(), before: text("before"), after: text("after"), binary: file["binary"] == true }
                };
                let new = NewLanding {
                    cr_id: cr_id.into(),
                    ticket_id: ticket_id.into(),
                    checkpoint_id: text_of(landing, "checkpointId").into(),
                    at,
                    batch: read(&landing["batch"]),
                    files: landing["files"].as_array().unwrap().iter().map(file).collect(),
                    work: work::of_landing(store, cr_id, ticket_id, &read::<Vec<SoulOracle>>(&step["runs"]), at)?,
                };
                Landings::of(store, None).add(new)?;
                Value::Null
            }
            "post_land" => {
                let landings = Landings::of(store, None);
                let record = landings.all().into_iter().find(|record| record.ticket_id == text_of(step, "ticket")).unwrap();
                let oracle =
                    SoulOracle { kind: OracleKind::Test, passed: step["passed"] == true, command: Some(text_of(step, "command").into()), signature: None };
                landings.set_post_land(&record, Some(&oracle), store.now())?;
                Value::Null
            }
            "facts" => {
                work::record_facts(&self.department, text_of(step, "ticket"), &read::<Vec<_>>(&step["facts"]))?;
                Value::Null
            }
            "reverted" => {
                work::landing_reverted(&self.department, text_of(step, "cr"), text_of(step, "reason"));
                Value::Null
            }
            "revert_journal" => {
                let mut journal = step["journal"].clone();
                journal["version"] = 1.into();
                let journal: RevertJournal = read(&journal);
                let (before, after): (FileContents, FileContents) =
                    journal.files.iter().map(|file| ((file.path.clone(), file.before.clone()), (file.path.clone(), file.after.clone()))).unzip();
                journal.with_files(&before, &after).write(store, None)?;
                to_value(&RevertJournal::read(store, None))
            }
            "hiring" => {
                let review = hiring::review(office, &self.effects.charters)?;
                json!({ "decisions": review.decisions.iter().map(|decision| &decision.id).collect::<Vec<_>>(), "skipped": review.skipped })
            }
            "reorg" => reorg::review(office, &self.effects.files)?.decision.map_or_else(Value::from, |decision| decision.id.into()),
            "contract" => {
                let rfc = store.get::<Rfc>(text_of(step, "rfc"))?.context("no RFC")?;
                contracts::file_contract_ticket(office, &rfc)?.map_or_else(|no| no.0.into(), |new| json!([new.ticket.id, new.dependents, new.existed]))
            }
            "scope" => {
                let paths: Vec<String> = read(&step["paths"]);
                to_value(&scope_changes::file(office, &ticket()?, text_of(step, "from"), &paths, text_of(step, "reason"))?.map(|request| request.id))
            }
            "resolve_scope" => {
                let done = scope_changes::resolve(office, None, text_of(step, "ticket")).await?;
                let section = done.section.map(|section| json!({ "title": section.title, "body": section.body }));
                json!({ "approved": done.approved, "split": done.split, "denied": done.denied, "ticket": done.ticket, "section": section })
            }
            "handoff" => {
                let input = &step["input"];
                let list = |key: &str| if input[key].is_null() { Vec::new() } else { read(&input[key]) };
                let (stages, gotchas): (Vec<String>, Vec<String>) = (list("stages"), list("gotchas"));
                let new = NewHandoff {
                    stages: &stages,
                    gotchas: &gotchas,
                    last_progress: input["lastProgress"].as_str(),
                    ..NewHandoff::new(text_of(input, "ticketId"), read(&input["reason"]))
                };
                to_value(&write_handoff(office, &new)?.map(|handoff| handoff.id))
            }
            "remind" => ids(remind(office)?.into_iter().map(|memo| memo.id).collect()),
            "human_review" => {
                let input = &step["input"];
                let review = HumanReview {
                    seat: text_of(input, "seat").into(),
                    change_request_id: text_of(input, "changeRequestId").into(),
                    diff_hash: text_of(input, "diffHash").into(),
                    verdict: read(&input["verdict"]),
                    summary: input["summary"].as_str().map(str::to_string),
                    findings: if input["findings"].is_null() { Vec::new() } else { read(&input["findings"]) },
                };
                let result = match submit_review(office, review) {
                    Ok(changed) => OrgActionResult { ok: true, error: None, changed },
                    Err(error) => OrgActionResult { ok: false, error: Some(error.to_string()), changed: Vec::new() },
                };
                to_value(&result)
            }
            // The running half saves the rounds, because it has the contents. Here only the file is compared.
            "rounds" => {
                let trees = store.dir().join("trees");
                let file = fixture("first/store/trees/lanes/KX-2.json");
                let lane: Lane = serde_json::from_str(&fs::read_to_string(file)?)?;
                lane.write(&trees)?;
                assert_eq!(Lane::read(&trees, "KX-2")?, Some(lane));
                Value::Null
            }
            "org_yaml" => {
                let files = &self.effects.files;
                let text = org_config::edit(files.read_org_yaml()?.as_deref(), &read::<Vec<_>>(&step["ops"]), &self.effects.charters, OrgPreset::Standard)?;
                files.write_org_yaml(&text)?;
                Value::Null
            }
            "head" => {
                let ticket = ticket()?;
                let patch = text_of(step, "patch");
                let source = (step["source"] == "checkpoint").then_some(TreeSource::Checkpoint);
                let tree = TicketTree {
                    branch: "knox/kx-30".into(),
                    path: "/tmp/knox-fixture/wt/KX-30".into(),
                    base_commit: "a".repeat(40),
                    source,
                    ..TicketTree::default()
                };
                let change =
                    CapturedChange { patch: patch.into(), files: read(&step["files"]), diffstat: read(&step["diffstat"]), diff_hash: diff_hash(patch) };
                let head = NewHead {
                    ticket: &ticket,
                    author: text_of(step, "author"),
                    tree: &tree,
                    change: &change,
                    oracle: Some(SoulOracle { kind: OracleKind::Test, passed: step["passed"] == true, command: Some("npm test".into()), signature: None }),
                    actor: text_of(step, "author"),
                    recipe_id: step["recipe"].as_str().map(str::to_string),
                    attempt: step["attempt"].as_i64(),
                };
                let change = self.department.site(None)?.put_head(head).await?;
                let mut row = to_value(&change);
                row["patchPath"] = text_of(&row, "patchPath").replace(&*store.dir().join("").to_string_lossy(), "").replace('\\', "/").into();
                let reason = store.history(RowKind::ChangeRequest, &change.id)?.pop().and_then(|event| event.reason);
                json!({ "row": row, "reason": reason, "patch": change.read_patch() })
            }
            "patches" => {
                let names = fs::read_dir(store.dir().join("patches"))?.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned());
                to_value(&names.collect::<BTreeSet<_>>())
            }
            "pause" => to_value(&pause(office, &NothingRuns).await),
            "stand_down" => to_value(&stand_down(office, &NothingRuns, true).await?),
            "gc" => {
                // The checkouts of the script were made up.
                json!({ "worktrees": ["KX-1"], "patches": collect(&self.department).await?.patches })
            }
            "view" => self.view(step)?,
            other => panic!("no step {other}"),
        })
    }

    fn view(&self, step: &Value) -> Result<Value> {
        let (office, store) = (self.office(), self.store());
        Ok(match text_of(step, "what") {
            "board" => to_value(&snapshot(office, &[])?),
            "ledger" => to_value(&ledger_summary(store)?),
            "report" => org_report::compute(&TrackRecord::load(store)?, &office.chart.seats, store.now()).to_markdown().into(),
            "insights" => to_value(&org_config::insights(office)?),
            "events" => to_value(&events_since(store, 200, Some(20))?),
            "audit" => {
                let key = AuditKey::new(vec![7; 32]).unwrap();
                js::stringify(&audit::export(store, Some(T + 600_000 * 30), Some(T + 600_000 * 40), Some(&key))?)?.into()
            }
            "pins" => to_value(&referenced_checkpoints(&org_root())?),
            "movable" => json!({ "epics": movable_epics(office, None)?, "backlog": backlog_tickets(office)? }),
            "human" => pending_reviews(office)?.iter().map(|one| json!({ "ticket": one.ticket.id, "seat": one.seat.id(), "since": one.since })).collect(),
            "detail" => to_value(&artifact_detail(office, text_of(step, "id"))?),
            "search" => store.search(text_of(step, "query"), None, None)?.iter().map(|hit| json!([hit.kind, hit.id])).collect(),
            "verify" => {
                let verified = store.verify()?;
                json!({ "ok": verified.is_ok(), "events": verified.events, "problems": verified.problems })
            }
            other => panic!("no view {other}"),
        })
    }
}

/// Without the fields that have no value: JavaScript leaves them out.
fn without_nulls(value: Value) -> Value {
    match value {
        Value::Object(fields) => {
            fields.into_iter().filter(|(_, value)| !value.is_null()).map(|(key, value)| (key, without_nulls(value))).collect::<Map<_, _>>().into()
        }
        Value::Array(items) => items.into_iter().map(without_nulls).collect(),
        // `1.0` and `1` are one number there.
        Value::Number(number) => number.as_f64().map_or(Value::Null, Value::from),
        value => value,
    }
}

/// Where two values differ first.
fn difference(at: &str, ours: &Value, theirs: &Value) -> Option<String> {
    match (ours, theirs) {
        (Value::Object(ours), Value::Object(theirs)) => {
            let keys: BTreeSet<&String> = ours.keys().chain(theirs.keys()).collect();
            keys.into_iter().find_map(|key| difference(&format!("{at}.{key}"), ours.get(key).unwrap_or(&Value::Null), theirs.get(key).unwrap_or(&Value::Null)))
        }
        (Value::Array(ours), Value::Array(theirs)) if ours.len() == theirs.len() => {
            ours.iter().zip(theirs).enumerate().find_map(|(index, (ours, theirs))| difference(&format!("{at}[{index}]"), ours, theirs))
        }
        _ => (ours != theirs).then(|| format!("{at}: ours is {ours}, theirs is {theirs}")),
    }
}

/// Opens a closed store without a trace: SQLite leaves its log beside a file that it opens in the usual way.
fn open_saved(file: &Path) -> Connection {
    let name = format!("{}?immutable=1", uri::from_path(file));
    Connection::open_with_flags(name, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI).unwrap()
}

/// All rows of a query, as text.
fn rows(db: &Connection, sql: &str) -> Vec<String> {
    let mut query = db.prepare(sql).unwrap();
    let columns = query.column_count();
    let row = query.query_map([], |row| (0..columns).map(|at| row.get_ref(at).map(|value| format!("{value:?}"))).collect::<rusqlite::Result<Vec<_>>>());
    row.unwrap().map(|row| row.unwrap().join("|")).collect()
}

/// The schema and every row are the same. How SQLite lays them out in its pages is up to its version.
fn compare_stores(ours: &Path, theirs: &Path) {
    let (ours, theirs) = (open_saved(ours), open_saved(theirs));
    let same = |sql: &str| {
        let (ours, theirs) = (rows(&ours, sql), rows(&theirs, sql));
        for (at, (ours, theirs)) in ours.iter().zip(&theirs).enumerate() {
            assert_eq!(ours, theirs, "row {at} of {sql}");
        }
        assert_eq!(ours.len(), theirs.len(), "{sql}");
    };
    same("PRAGMA user_version");
    same("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY name");
    let tables = "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT GLOB '*_fts_*' ORDER BY name";
    let names: Vec<String> = theirs.prepare(tables).unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect();
    assert!(names.len() > 3, "{names:?}");
    for name in names {
        let with_ids = format!("SELECT rowid, * FROM \"{name}\" ORDER BY rowid");
        let has_ids = theirs.prepare(&with_ids).is_ok();
        same(&if has_ids { with_ids } else { format!("SELECT * FROM \"{name}\" ORDER BY 1, 2") });
    }
}

fn files_below(dir: &Path, at: &Path, files: &mut BTreeSet<String>) {
    for entry in fs::read_dir(at).unwrap().map(|entry| entry.unwrap().path()) {
        let name = entry.strip_prefix(dir).unwrap().to_string_lossy().into_owned();
        if entry.is_dir() {
            files_below(dir, &entry, files);
        } else if !name.starts_with("org.sqlite") {
            files.insert(name);
        }
    }
}

fn compare_files(ours: &Path, theirs: &Path) {
    let list = |dir: &Path| {
        let mut files = BTreeSet::new();
        files_below(dir, dir, &mut files);
        files
    };
    assert_eq!(list(ours), list(theirs));
    for name in list(theirs) {
        let read = |dir: &Path| String::from_utf8(fs::read(dir.join(&name)).unwrap()).unwrap();
        assert_eq!(read(ours), read(theirs), "{name}");
    }
}

/// Takes the steps after `from` and compares each result, and all files at each halt.
fn work_through(from: Option<&str>) {
    let steps = fs::read_to_string(fixture("steps.jsonl")).unwrap();
    let steps: Vec<Value> = steps.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let mut company = Company::new(text_of(&steps[0], "text"), from);
    let start = from.map_or(1, |name| 1 + steps.iter().position(|step| step["do"] == "save" && step["name"] == name).unwrap());
    for step in &steps[start..] {
        company.clock.store(step["at"].as_i64().unwrap(), Ordering::Relaxed);
        if step["do"] == "save" {
            company.store().close();
            let (dir, saved) = (company.store().dir().to_path_buf(), fixture(text_of(step, "name")));
            compare_stores(&dir.join("org.sqlite"), &saved.join("store/org.sqlite"));
            compare_files(&dir, &saved.join("store"));
            compare_files(&company.workspace.path().join(".knoxcoder/org"), &saved.join("workspace"));
            company.reopen();
            continue;
        }
        let result = block_on(company.take(step)).unwrap_or_else(|error| panic!("{error:#}\n{step}"));
        let differs = difference("result", &without_nulls(result), &without_nulls(step["result"].clone()));
        assert_eq!(differs, None, "{}", js::truncate(&step.to_string(), 200));
    }
}

#[test]
fn the_same_steps_write_the_same_files() {
    work_through(None);
}

#[test]
fn a_department_of_2x_goes_on() {
    work_through(Some("first"));
}
