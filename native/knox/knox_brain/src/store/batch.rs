// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Many rows with one call. What cannot be done is reported per row and does not stop the rest.

use super::erasure::{self, Erase};
use super::reconcile;
use super::semantic;
use super::{Db, archive, audit, fts, json_rows, list, sessions};
use crate::text::words;
use crate::types::{MemoryKind, MemoryTier, StoreInput};
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fmt::Display;

crate::types::text_enum!(
    /// What [`delete`] can delete.
    Target {
        Semantic = "semantic",
        Episodic = "episodic",
        Entity = "entity",
        Pattern = "pattern",
        Procedure = "procedure",
        Edge = "edge",
        Session = "session",
    } else Semantic
);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Deleted {
    pub target_type: Target,
    pub requested: usize,
    pub deleted: usize,
    pub failed: usize,
    pub errors: Vec<String>,
}

/// Deletes the rows. Memories are forgotten for good, unless they are pinned; of the rest the audit log keeps the row, so
/// that it can be put back.
pub fn delete<Id: Display>(db: &Db, target: Target, ids: &[Id]) -> Result<Deleted> {
    let errors = db.atomic(|| match target {
        Target::Semantic => forget(db, MemoryKind::Semantic, ids),
        Target::Episodic => forget(db, MemoryKind::Episodic, ids),
        _ => {
            let mut errors = Vec::new();
            for id in ids.iter().map(Id::to_string) {
                match db.atomic(|| delete_one(db, target, &id)) {
                    Ok(true) => {}
                    Ok(false) => errors.push(format!("{target} #{id} not found")),
                    Err(error) => errors.push(format!("Failed to delete {target} #{id}: {error:#}")),
                }
            }
            Ok(errors)
        }
    })?;
    Ok(Deleted { target_type: target, requested: ids.len(), deleted: ids.len() - errors.len(), failed: errors.len(), errors })
}

/// Erases memories in one go, because each erasure goes through every snapshot. An error for each that stays or was not there.
fn forget<Id: Display>(db: &Db, kind: MemoryKind, ids: &[Id]) -> Result<Vec<String>> {
    let live: HashSet<i64> = db.values(&format!("SELECT id FROM {} WHERE tombstoned_at IS NULL", kind.table()), [])?.into_iter().collect();
    let mut known = Vec::new();
    let mut errors = Vec::new();
    for id in ids {
        match id.to_string().parse() {
            Ok(id) if !live.contains(&id) => errors.push(format!("{kind} #{id} not found")),
            Ok(id) if kind == MemoryKind::Semantic && semantic::is_pinned(db, id)? => errors.push(format!("{kind} #{id} is pinned")),
            Ok(id) => known.push(id),
            Err(_) => errors.push(format!("{kind} #{id} not found")),
        }
    }
    erasure::erase(db, kind, &known, &Erase::new(erasure::FORGET, "forget"))?;
    Ok(errors)
}

fn delete_one(db: &Db, target: Target, id: &str) -> Result<bool> {
    let table = match target {
        Target::Session => return sessions::delete(db, id),
        Target::Entity => "brain_entities",
        Target::Pattern => "brain_learning_patterns",
        Target::Procedure => "brain_procedures",
        Target::Edge => "brain_graph_edges",
        Target::Semantic | Target::Episodic => bail!("memories are erased"),
    };
    let Some(record) = json_rows::one(db, table, id)? else { return Ok(false) };
    if matches!(target, Target::Entity | Target::Procedure) {
        db.run("DELETE FROM brain_tags WHERE memory_type = ? AND memory_id = ?", (target, id))?;
    }
    db.run(&format!("DELETE FROM {table} WHERE id = ?"), [id])?;
    audit::record(db, "delete", target.as_str(), id, &json!({ "record": record }));
    Ok(true)
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct StoredMany {
    pub stored: usize,
    /// One per stored item; the id of the known fact where it said nothing new.
    pub ids: Vec<i64>,
    pub failed: usize,
    pub errors: Vec<String>,
}

/// Stores facts, each like [`reconcile::store`] does.
pub fn store(db: &Db, items: &[StoreInput]) -> Result<StoredMany> {
    let mut result = StoredMany::default();
    db.atomic(|| {
        for item in items {
            let mut item = item.clone();
            if item.keywords.as_deref().unwrap_or_default().is_empty() {
                item.keywords = Some(words::keywords(&format!("{} {}", item.title, item.content)));
            }
            match reconcile::store(db, &item) {
                Ok(stored) => {
                    let action = if stored.is_duplicate() { "deduplicate" } else { "store" };
                    audit::record(db, action, "semantic", stored.id, &json!({ "title": item.title, "category": item.category, "batch": true }));
                    result.ids.push(stored.id);
                }
                Err(error) => result.errors.push(format!("Failed to store \"{}\": {error:#}", item.title)),
            }
        }
        Ok(())
    })?;
    result.stored = result.ids.len();
    result.failed = items.len() - result.stored;
    Ok(result)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    pub action: String,
    pub target_type: String,
    /// A number or a text.
    #[serde(default)]
    pub target_id: Value,
    #[serde(default)]
    pub details: Option<Value>,
}

/// Writes entries into the audit log, all of them or none.
pub fn log(db: &Db, events: &[Event]) -> Result<()> {
    db.atomic(|| {
        for event in events {
            let id = match &event.target_id {
                Value::Null => String::new(),
                Value::String(id) => id.clone(),
                other => other.to_string(),
            };
            let details = event.details.as_ref().filter(|details| !details.is_null()).map_or_else(|| "{}".to_owned(), Value::to_string);
            db.run(
                "INSERT INTO brain_audit_log (action, target_type, target_id, details) VALUES (?, ?, ?, ?)",
                (&event.action, &event.target_type, id, details),
            )?;
        }
        Ok(())
    })
}

/// Sets the importance of facts; how many there are.
pub fn set_importance(db: &Db, importance: &[(i64, f64)]) -> Result<u64> {
    db.atomic(|| {
        importance.iter().try_fold(0, |updated, (id, importance)| {
            Ok(updated + db.run("UPDATE brain_semantic SET importance_score = ? WHERE id = ?", (importance.clamp(0.0, 1.0), id))?)
        })
    })
}

/// Moves memories to a tier; how many there are. They leave the archive.
pub fn move_to_tier(db: &Db, kind: MemoryKind, ids: &[i64], tier: MemoryTier) -> Result<u64> {
    if tier == MemoryTier::Frozen {
        return Ok(archive::archive(db, kind, ids, "move_tier")? as u64);
    }
    db.atomic(|| {
        let sql = format!("UPDATE {} SET tier = ?, archived_at = NULL WHERE id IN (SELECT value FROM json_each(?)) AND tombstoned_at IS NULL", kind.table());
        let moved = db.run(&sql, (tier, list(ids)))?;
        fts::thaw(db, kind, ids)?;
        Ok(moved)
    })
}
