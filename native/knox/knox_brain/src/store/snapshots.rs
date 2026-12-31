// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Snapshots of what the brain knows, and the way back to one. (They are the memory checkpoints of the Memory page. A file
//! checkpoint is something else and is made elsewhere; a snapshot may name one.)
//!
//! A snapshot is a JSON file of version 3: facts, graph, patterns, procedures, tags, topics, tasks, recipes (hashes and ids,
//! never contents), outcomes, attribution and the summary tree. Turns and sessions are not in it and are never rolled back.

use super::json_rows::{Existing, Inserter, all};
use super::{Db, LOG, audit, fts, tree};
use crate::types::{MemoryCheckpoint, MemoryKind};
use anyhow::{Context as _, Result, bail};
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use indexmap::IndexMap;
use knox_util::{clock, js, private};
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

const VERSION: i64 = 3;

struct Table {
    /// In the file.
    key: &'static str,
    name: &'static str,
    order: &'static str,
    /// Came with version 3. A file without it leaves the table alone, where an older table is emptied.
    v3: bool,
    /// Rows that are there twice are skipped.
    keep: bool,
}

const fn table(key: &'static str, name: &'static str, order: &'static str) -> Table {
    Table { key, name, order, v3: false, keep: false }
}

const fn loose(key: &'static str, name: &'static str) -> Table {
    Table { keep: true, ..table(key, name, "id") }
}

const fn v3(key: &'static str, name: &'static str, order: &'static str) -> Table {
    Table { v3: true, ..table(key, name, order) }
}

/// In an order that fills a table after those it refers to.
const TABLES: [Table; 17] = [
    table("semantic", "brain_semantic", "id"),
    table("entities", "brain_entities", "id"),
    table("patterns", "brain_learning_patterns", "id"),
    table("edges", "brain_graph_edges", "id"),
    table("procedures", "brain_procedures", "id"),
    loose("associations", "brain_associations"),
    loose("tags", "brain_tags"),
    loose("collections", "brain_collections"),
    loose("collection_items", "brain_collection_items"),
    loose("session_topics", "brain_session_topics"),
    loose("tasks", "brain_tasks"),
    v3("recipes", "brain_recipes", "id"),
    v3("recipe_steps", "brain_recipe_steps", "recipe_id, seq"),
    v3("memory_outcomes", "brain_memory_outcomes", "memory_id"),
    v3("memory_supersessions", "brain_memory_supersessions", "old_id"),
    v3("attribution", "brain_attribution", "id"),
    v3("summary_tree", "brain_summary_tree", "id"),
];

/// The file, by its keys.
pub type Snapshot = IndexMap<String, Value>;

/// The rows of a table in it; none when it has no such table.
pub fn rows<'a>(snapshot: &'a Snapshot, key: &str) -> &'a [Value] {
    snapshot.get(key).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

// ── Files ─────────────────────────────────────────────────────────────────

pub fn read(path: &Path) -> Result<Snapshot> {
    let bytes = fs::read(path).with_context(|| format!("Snapshot file not found: {}", path.display()))?;
    let read = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut text = Vec::new();
        GzDecoder::new(bytes.as_slice()).read_to_end(&mut text)?;
        serde_json::from_slice(&text)
    } else {
        serde_json::from_slice(&bytes)
    };
    read.with_context(|| format!("{} is no snapshot", path.display()))
}

fn write(path: &Path, snapshot: &Snapshot, compress: bool) -> Result<()> {
    let bytes = if compress {
        let mut packed = GzEncoder::new(Vec::new(), Compression::default());
        packed.write_all(js::stringify(snapshot)?.as_bytes())?;
        packed.finish()?
    } else {
        js::stringify_pretty(snapshot)?.into_bytes()
    };
    Ok(private::write(path, &bytes)?)
}

/// `checkpoint-<milliseconds>.json`, moved on while the name is taken.
fn new_path(dir: &Path, compress: bool) -> PathBuf {
    let extension = if compress { "json.gz" } else { "json" };
    let paths = (clock::now_ms()..).map(|ms| dir.join(format!("checkpoint-{ms}.{extension}")));
    paths.into_iter().find(|path| !path.exists()).unwrap_or_default()
}

// ── Checkpoints ───────────────────────────────────────────────────────────

/// Takes a snapshot. `workspace_checkpoint_id` is the file checkpoint of the same moment, if there is one.
pub fn create(db: &Db, label: &str, workspace_checkpoint_id: Option<&str>, compress: bool) -> Result<MemoryCheckpoint> {
    let workspace_checkpoint_id = workspace_checkpoint_id.filter(|id| !id.is_empty());
    let created_at = clock::now_iso();
    let mut snapshot = Snapshot::from_iter(
        [("version", json!(VERSION)), ("created_at", json!(created_at)), ("label", json!(label)), ("compressed", json!(compress))]
            .map(|(key, value)| (key.to_owned(), value)),
    );
    if let Some(id) = workspace_checkpoint_id {
        snapshot.insert("workspace_checkpoint_id".into(), id.into());
    }
    // One transaction, so that the tables are of one moment.
    db.atomic(|| {
        for table in &TABLES {
            snapshot.insert(table.key.into(), all(db, table.name, table.order)?.into());
        }
        Ok(())
    })?;
    let path = new_path(db.dir(), compress);
    write(&path, &snapshot, compress)?;
    let count = |key| rows(&snapshot, key).len() as i64;
    let checkpoint = MemoryCheckpoint {
        id: 0,
        label: label.into(),
        created_at,
        semantic_count: count("semantic"),
        entity_count: count("entities"),
        pattern_count: count("patterns"),
        snapshot_path: path.to_string_lossy().into_owned(),
        workspace_checkpoint_id: workspace_checkpoint_id.map(str::to_owned),
    };
    let id = db.insert(
        "INSERT INTO brain_checkpoints (label, semantic_count, entity_count, pattern_count, snapshot_path, workspace_checkpoint_id) VALUES (?, ?, ?, ?, ?, ?)",
        (label, checkpoint.semantic_count, checkpoint.entity_count, checkpoint.pattern_count, &checkpoint.snapshot_path, workspace_checkpoint_id),
    )?;
    let mut details = json!({ "label": label, "compressed": compress });
    if let Some(workspace) = workspace_checkpoint_id {
        details["workspace_checkpoint_id"] = workspace.into();
    }
    audit::record(db, "create_checkpoint", "checkpoint", id, &details);
    Ok(MemoryCheckpoint { id, ..checkpoint })
}

/// The newest checkpoints.
pub fn list(db: &Db, limit: i64) -> Result<Vec<MemoryCheckpoint>> {
    db.rows("SELECT * FROM brain_checkpoints ORDER BY created_at DESC, id DESC LIMIT ?", [limit])
}

pub fn get(db: &Db, id: i64) -> Result<Option<MemoryCheckpoint>> {
    db.row("SELECT * FROM brain_checkpoints WHERE id = ?", [id])
}

/// The newest checkpoint that was taken with a file checkpoint.
pub fn of_workspace(db: &Db, workspace_checkpoint_id: &str) -> Result<Option<MemoryCheckpoint>> {
    if js::trim(workspace_checkpoint_id).is_empty() {
        return Ok(None);
    }
    db.row("SELECT * FROM brain_checkpoints WHERE workspace_checkpoint_id = ? ORDER BY id DESC LIMIT 1", [workspace_checkpoint_id])
}

/// The last checkpoint up to a time, for a file checkpoint that was taken without one. The state that a restore replaced is
/// not what memory held afterwards.
pub fn nearest_before(db: &Db, created_at: &str) -> Result<Option<MemoryCheckpoint>> {
    db.row(
        "SELECT * FROM brain_checkpoints WHERE datetime(created_at) <= datetime(?) AND label NOT LIKE 'auto:critical:rollback:%'
          ORDER BY datetime(created_at) DESC, id DESC LIMIT 1",
        [created_at],
    )
}

/// Deletes a checkpoint and its file; whether it was there.
pub fn delete(db: &Db, id: i64) -> Result<bool> {
    let Some(checkpoint) = get(db, id)? else { return Ok(false) };
    if !checkpoint.snapshot_path.is_empty() {
        match fs::remove_file(&checkpoint.snapshot_path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(error).with_context(|| format!("cannot delete {}", checkpoint.snapshot_path));
            }
            _ => {}
        }
    }
    db.run("DELETE FROM brain_checkpoints WHERE id = ?", [id])?;
    Ok(true)
}

/// Deletes the checkpoints that were taken with a file checkpoint which is gone; how many.
pub fn delete_of_workspace(db: &Db, workspace_checkpoint_id: &str) -> Result<usize> {
    if js::trim(workspace_checkpoint_id).is_empty() {
        return Ok(0);
    }
    let ids: Vec<i64> = db.values("SELECT id FROM brain_checkpoints WHERE workspace_checkpoint_id = ?", [workspace_checkpoint_id])?;
    ids.iter().try_fold(0, |deleted, id| Ok(deleted + usize::from(delete(db, *id)?)))
}

/// The checkpoints whose file is gone.
pub fn missing(db: &Db) -> Result<Vec<i64>> {
    let files: Vec<(i64, String)> = db.rows("SELECT id, COALESCE(snapshot_path, '') FROM brain_checkpoints", [])?;
    Ok(files.into_iter().filter(|(_, path)| path.is_empty() || !Path::new(path).exists()).map(|(id, _)| id).collect())
}

/// Drops them; how many.
pub fn prune_missing(db: &Db) -> Result<u64> {
    db.run("DELETE FROM brain_checkpoints WHERE id IN (SELECT value FROM json_each(?))", [super::list(missing(db)?)])
}

// ── Rolling back ──────────────────────────────────────────────────────────

/// Points at the file checkpoint of a memory checkpoint. To restore it stays the user's decision.
pub fn linked_restore_offer(workspace_checkpoint_id: &str) -> String {
    format!(
        "Linked workspace checkpoint: {workspace_checkpoint_id}. Restore files with builtin_workspace_checkpoint action=restore \
         checkpoint_id={workspace_checkpoint_id} if you also want the disk to match this memory rewind."
    )
}

/// Replaces what the brain knows by a snapshot, all of it or nothing, and says what was restored. A verified recipe may have
/// lost the fact that describes it; the caller links those again (MEM-36). [`super::checkpoints::roll_back`] can be undone.
pub(super) fn roll_back(db: &Db, id: i64) -> Result<String> {
    let Some(checkpoint) = get(db, id)? else { bail!("Checkpoint #{id} not found") };
    let snapshot = read(Path::new(&checkpoint.snapshot_path))?;
    restore(db, &snapshot)?;
    let count = |key| rows(&snapshot, key).len();
    let recipes = if snapshot.contains_key("recipes") { format!(", {} recipes", count("recipes")) } else { String::new() };
    let mut message = format!(
        "Rolled back to checkpoint \"{}\" — restored {} semantic, {} entities, {} patterns, {} edges, {} procedures, {} associations, {} tags{recipes}",
        checkpoint.label,
        count("semantic"),
        count("entities"),
        count("patterns"),
        count("edges"),
        count("procedures"),
        count("associations"),
        count("tags")
    );
    if let Some(workspace) = &checkpoint.workspace_checkpoint_id {
        message.push('\n');
        message.push_str(&linked_restore_offer(workspace));
    }
    Ok(message)
}

fn restore(db: &Db, snapshot: &Snapshot) -> Result<()> {
    let has = |key: &str| snapshot.get(key).is_some_and(Value::is_array);
    // A recipe and its steps go together.
    let replaced = |table: &Table| !table.v3 || has(table.key) || (matches!(table.key, "recipes" | "recipe_steps") && (has("recipes") || has("recipe_steps")));
    db.atomic(|| {
        let sessions: HashSet<String> = db.values::<String>("SELECT id FROM brain_sessions", [])?.into_iter().collect();
        let known = |row: &Map<String, Value>, key: &str| row.get(key).and_then(Value::as_str).is_some_and(|session| sessions.contains(session));
        for table in TABLES.iter().rev().filter(|table| replaced(table)) {
            db.run(&format!("DELETE FROM {}", table.name), [])?;
        }
        // Every column that the table has comes back, also those of the memory model (MEM-36).
        for table in TABLES.iter().filter(|table| replaced(table)) {
            let into = Inserter::new(db, table.name, if table.keep { Existing::Keep } else { Existing::Fail })?;
            for row in rows(snapshot, table.key).iter().filter_map(Value::as_object) {
                match table.key {
                    // Sessions are not rolled back: one may be gone meanwhile.
                    "semantic" if !known(row, "source_session_id") => into.insert(row, &[("source_session_id", Sql::Null)])?,
                    "session_topics" | "tasks" if !known(row, "session_id") => false,
                    _ => into.insert(row, &[])?,
                };
            }
        }
        tree::fill_blank_nodes(db)?;
        fts::rebuild(db)?;
        fts::rebuild_recipes(db)
    })
}

// ── Erasure (MEM-73) ──────────────────────────────────────────────────────

/// Memories that were erased, and what went with them.
pub struct Forgotten<'a> {
    pub kind: MemoryKind,
    pub ids: &'a [i64],
    /// The entities that only these named, and the edges that only these showed.
    pub entities: &'a [i64],
    pub edges: &'a [i64],
}

/// Takes the content of erased memories out of every snapshot. A file that cannot be read or written is deleted: it must not
/// keep what was forgotten.
pub fn scrub(db: &Db, forgotten: &Forgotten<'_>) -> Result<()> {
    if forgotten.ids.is_empty() {
        return Ok(());
    }
    let files: Vec<(i64, String)> = db.rows("SELECT id, snapshot_path FROM brain_checkpoints WHERE snapshot_path != ''", [])?;
    for (id, path) in files {
        let file = Path::new(&path);
        if !file.exists() {
            continue;
        }
        let compress = || -> Result<bool> {
            let mut head = [0; 2];
            Ok(fs::File::open(file)?.read(&mut head)? == 2 && head == [0x1f, 0x8b])
        };
        let done = read(file).and_then(|mut snapshot| if scrub_snapshot(&mut snapshot, forgotten) { write(file, &snapshot, compress()?) } else { Ok(()) });
        if let Err(error) = done {
            LOG.warn(format_args!("the snapshot {path} is deleted, because erased memories cannot be taken out of it: {error:#}"));
            fs::remove_file(file).with_context(|| format!("cannot delete {path}"))?;
            db.run("UPDATE brain_checkpoints SET snapshot_path = '' WHERE id = ?", [id])?;
        }
    }
    Ok(())
}

fn number(row: &Map<String, Value>, key: &str) -> Option<i64> {
    let value = row.get(key)?;
    value.as_i64().or_else(|| value.as_str()?.trim().parse().ok())
}

/// Whether anything was in it.
fn scrub_snapshot(snapshot: &mut Snapshot, forgotten: &Forgotten<'_>) -> bool {
    let Forgotten { kind, ids, .. } = *forgotten;
    let now = clock::now_iso();
    let above = nodes_above(rows(snapshot, "summary_tree"), kind, ids);
    let mut changed = false;
    let mut each = |key: &str, visit: &mut dyn FnMut(&mut Map<String, Value>) -> bool| {
        if let Some(Value::Array(rows)) = snapshot.get_mut(key) {
            for row in rows.iter_mut().filter_map(Value::as_object_mut) {
                changed |= visit(row);
            }
        }
    };
    each(kind.as_str(), &mut |row| {
        if !number(row, "id").is_some_and(|id| ids.contains(&id)) {
            return false;
        }
        for text in ["title", "content", "keywords", "lex_extra", "expansion_terms"] {
            if row.contains_key(text) {
                row.insert(text.into(), "".into());
            }
        }
        // The hash of a short fact gives it away; the slot names it.
        for derived in ["minhash", "content_hash", "slot_key", "slot_single"] {
            if row.contains_key(derived) {
                row.insert(derived.into(), Value::Null);
            }
        }
        for (key, value) in [("tombstoned_at", now.as_str()), ("tombstone_reason", "forget")] {
            if row.get(key).is_none_or(Value::is_null) {
                row.insert(key.into(), value.into());
            }
        }
        true
    });
    each("summary_tree", &mut |row| {
        let is_above = number(row, "id").is_some_and(|id| above.contains(&id));
        if !is_above && !is_leaf_of(row, kind, ids) {
            return false;
        }
        // The summaries quote the leaf. A restore writes them again from what is left.
        let session = row.get("text").and_then(Value::as_str).and_then(tree::session_of_root).filter(|_| is_above);
        let text = session.map(tree::root_text).unwrap_or_default();
        row.insert("text".into(), text.into());
        row.insert("sketch_terms".into(), "[]".into());
        row.insert("token_count".into(), 0.into());
        if is_above {
            row.insert("sketch_bloom".into(), Value::Null);
        }
        true
    });
    if kind == MemoryKind::Semantic {
        each("memory_supersessions", &mut |row| {
            let named = ["old_id", "new_id"].iter().any(|key| number(row, key).is_some_and(|id| ids.contains(&id)));
            let has_reason = row.get("reason").and_then(Value::as_str).is_some_and(|reason| !reason.is_empty());
            named && has_reason && row.insert("reason".into(), "".into()).is_some()
        });
    }
    let mut drop = |key: &str, is_gone: &dyn Fn(&Map<String, Value>) -> bool| {
        if let Some(Value::Array(rows)) = snapshot.get_mut(key) {
            let before = rows.len();
            rows.retain(|row| !row.as_object().is_some_and(is_gone));
            changed |= rows.len() != before;
        }
    };
    let names = |row: &Map<String, Value>, key: &str, ids: &[i64]| number(row, key).is_some_and(|id| ids.contains(&id));
    drop("tags", &|tag| tag.get("memory_type").and_then(Value::as_str) == Some(kind.as_str()) && names(tag, "memory_id", ids));
    drop("entities", &|entity| names(entity, "id", forgotten.entities));
    drop("edges", &|edge| {
        names(edge, "id", forgotten.edges) || ["source_entity_id", "target_entity_id"].iter().any(|key| names(edge, key, forgotten.entities))
    });
    changed
}

fn is_leaf_of(row: &Map<String, Value>, kind: MemoryKind, ids: &[i64]) -> bool {
    let text = |key: &str| row.get(key).and_then(Value::as_str);
    text("kind") == Some("leaf") && text("leaf_type") == Some(kind.as_str()) && number(row, "leaf_id").is_some_and(|id| ids.contains(&id))
}

/// The nodes on the way from the leaves of these memories to their roots.
fn nodes_above(tree: &[Value], kind: MemoryKind, ids: &[i64]) -> HashSet<i64> {
    let rows = || tree.iter().filter_map(Value::as_object);
    let parents: HashMap<i64, i64> = rows().filter_map(|row| Some((number(row, "id")?, number(row, "parent_id")?))).collect();
    let mut above = HashSet::new();
    for leaf in rows().filter(|row| is_leaf_of(row, kind, ids)) {
        let mut node = number(leaf, "parent_id");
        while let Some(id) = node.filter(|id| above.insert(*id)) {
            node = parents.get(&id).copied();
        }
    }
    above
}
