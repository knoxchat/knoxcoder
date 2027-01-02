// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Creates the tables of a new brain and brings an older one up to them.
//!
//! Every step only adds, and `user_version` stays 1: an older Knox must be able to open the same file and ignore what it
//! does not know. The columns are added in the order of 2.x, so a migrated file is the same whichever version did it.

use super::{Db, LOG};
use crate::project;
use anyhow::Result;

/// `BRAIN_SCHEMA_VERSION`. 0 is a file from before versioning (1.138, the 2.0.0 betas); those are backed up first.
pub const VERSION: i64 = 1;

const RECIPE_COLUMNS: &[&str] = &[
    // MC-15: evidence for a promotion.
    "capture_count INTEGER NOT NULL DEFAULT 1",
    "user_accepted_at DATETIME DEFAULT NULL",
    // The id of a recipe is the hash of its content; the family groups its variants.
    "family_id TEXT NOT NULL DEFAULT ''",
    "slot_values TEXT NOT NULL DEFAULT '{}'",
    "pinned INTEGER NOT NULL DEFAULT 0",
    "notes TEXT NOT NULL DEFAULT ''",
    // MEM-39: h and u of a recipe that was only a hint.
    "helpful_count INTEGER NOT NULL DEFAULT 0",
    "unhelpful_count INTEGER NOT NULL DEFAULT 0",
];

/// Of `brain_semantic` and `brain_episodic`.
const LEAF_COLUMNS: &[&str] = &[
    "stability REAL",
    "difficulty REAL NOT NULL DEFAULT 5",
    "i0 REAL",
    "helpful_count INTEGER NOT NULL DEFAULT 0",
    "unhelpful_count INTEGER NOT NULL DEFAULT 0",
    "valid_from DATETIME",
    "valid_to DATETIME",
    "parent_id INTEGER",
    "summary_of TEXT",
    "tombstoned_at DATETIME",
    "tombstone_reason TEXT",
    // MEM-47: provenance.
    "src TEXT",
    // MEM-50: transaction time, when the brain learned it. `valid_*` is valid time.
    "recorded_at DATETIME",
    // MEM-51: the idempotency key within `scope_key`, the project of the write ('' when unknown).
    "content_hash TEXT",
    "scope_key TEXT",
    // MEM-58: the MinHash signature.
    "minhash BLOB",
    // FIX-27: the parts of the compound identifiers in the text, indexed beside it. NULL: not computed yet.
    "lex_extra TEXT",
    // NEW-03: `subject/attribute`, and whether that attribute has one value at a time. NULL: no slot.
    "slot_key TEXT",
    "slot_single INTEGER",
    // NEW-12: words a model wrote for the index only. NULL: not asked yet, '': nothing to add.
    "expansion_terms TEXT",
    // FIX-31: the user archived it. The Frozen tier is a reading of the forgetting model and stays retrievable.
    "archived_at DATETIME",
];

const ATTRIBUTION_COLUMNS: &[&str] = &[
    // MEM-18: the channel that won and the score, for the refit.
    "channel TEXT",
    "score REAL",
    // MEM-59 to MEM-62.
    "source TEXT NOT NULL DEFAULT 'turn'",
    "propensity REAL",
    "scope_key TEXT",
    "features TEXT",
];

const GRAPH_COLUMNS: &[&str] = &["valid_from DATETIME", "valid_to DATETIME", "canonical_id INTEGER"];

const FEELING_COLUMNS: &[&str] = &["emotional_valence TEXT NOT NULL DEFAULT 'neutral'", "salience REAL NOT NULL DEFAULT 0.5"];

pub(super) fn create_or_migrate(db: &Db) -> Result<()> {
    db.atomic(|| {
        db.batch(include_str!("schema/tables.sql"))?;
        db.run("INSERT OR IGNORE INTO brain_rate_limits (id, calls_this_hour, tokens_this_hour, hour_start, denied_count) VALUES (1, 0, 0, 0, 0)", [])?;

        add_columns(db, "brain_recipes", RECIPE_COLUMNS)?;
        add_columns(db, "brain_semantic", LEAF_COLUMNS)?;
        add_columns(db, "brain_episodic", LEAF_COLUMNS)?;
        // MEM-50: when `valid_to` was set.
        add_columns(db, "brain_semantic", &["closed_at DATETIME"])?;
        backfill_archived(db)?;
        // NEW-04: when a model read the turn for long-term notes. FIX-33: its last useful access.
        add_columns(db, "brain_episodic", &["extracted_at DATETIME", "last_accessed_at DATETIME"])?;
        // MEM-53: the terms under a node.
        add_columns(db, "brain_summary_tree", &["sketch_bloom BLOB", "sketch_terms TEXT"])?;
        backfill_provenance(db)?;
        add_columns(db, "brain_sessions", &["summary_node_id INTEGER"])?;
        // MEM-16: injections, for calibration only; `retrieval_count` feeds the forgetting model.
        add_columns(db, "brain_semantic", &["inject_count INTEGER NOT NULL DEFAULT 0"])?;
        add_columns(db, "brain_attribution", ATTRIBUTION_COLUMNS)?;
        add_columns(db, "brain_entities", GRAPH_COLUMNS)?;
        add_columns(db, "brain_graph_edges", GRAPH_COLUMNS)?;

        add_columns(db, "brain_episodic", FEELING_COLUMNS)?;
        add_columns(db, "brain_semantic", FEELING_COLUMNS)?;
        let topic_columns = [
            "topic_id INTEGER DEFAULT NULL",
            "task_id TEXT DEFAULT NULL",
            "mismatch_count INTEGER NOT NULL DEFAULT 0",
            "mismatch_until DATETIME DEFAULT NULL",
            "mismatch_topic_id INTEGER DEFAULT NULL",
        ];
        add_columns(db, "brain_semantic", &topic_columns)?;
        add_columns(db, "brain_sessions", &["project_id TEXT NOT NULL DEFAULT ''"])?;
        add_columns(db, "brain_checkpoints", &["workspace_checkpoint_id TEXT"])?;

        create_indexes(db)?;
        backfill_projects(db)?;
        // 3.0.0 left them, and a 2.x that is used beside this version adds more.
        project::join_aliases(db)
    })
}

/// Adds the columns that `table` does not have. Each is `name type …`.
fn add_columns(db: &Db, table: &str, columns: &[&str]) -> Result<()> {
    let present: Vec<String> = db.values("SELECT name FROM pragma_table_info(?)", [table])?;
    for column in columns {
        let name = column.split(' ').next().unwrap_or_default();
        if !present.iter().any(|present| present.eq_ignore_ascii_case(name)) {
            db.batch(&format!("ALTER TABLE {table} ADD COLUMN {column}"))?;
        }
    }
    Ok(())
}

/// FIX-31, once: a memory that was archived before `archived_at` existed is Frozen and has an archive entry in the audit log.
fn backfill_archived(db: &Db) -> Result<()> {
    if db.exists("SELECT 1 FROM brain_config WHERE key = 'archived_at_backfilled'", [])? {
        return Ok(());
    }
    for (table, kind) in [("brain_semantic", "semantic"), ("brain_episodic", "episodic")] {
        db.run(
            &format!(
                "UPDATE {table} SET archived_at = datetime('now')
                  WHERE archived_at IS NULL AND tombstoned_at IS NULL AND tier = 'frozen'
                    AND id IN (SELECT CAST(target_id AS INTEGER) FROM brain_audit_log WHERE action = 'archive' AND target_type = ?)"
            ),
            [kind],
        )?;
    }
    db.run("INSERT OR IGNORE INTO brain_config (key, value) VALUES ('archived_at_backfilled', '1')", [])?;
    Ok(())
}

/// MEM-47, MEM-50.
fn backfill_provenance(db: &Db) -> Result<()> {
    db.run("UPDATE brain_episodic SET src = CASE role WHEN 'user' THEN 'user' WHEN 'tool' THEN 'tool' ELSE 'assistant' END WHERE src IS NULL", [])?;
    db.run("UPDATE brain_semantic SET src = 'assistant' WHERE src IS NULL", [])?;
    db.run("UPDATE brain_episodic SET recorded_at = created_at WHERE recorded_at IS NULL", [])?;
    db.run("UPDATE brain_semantic SET recorded_at = created_at WHERE recorded_at IS NULL", [])?;
    Ok(())
}

/// One index that cannot be made does not close the brain: a file with two equal facts has no unique index on them, and is
/// otherwise fine.
fn create_indexes(db: &Db) -> Result<()> {
    for statement in include_str!("schema/indexes.sql").split_inclusive(';').filter(|statement| !statement.trim().is_empty()) {
        if let Err(error) = db.atomic(|| db.batch(statement)) {
            LOG.warn(format_args!("an index of the brain is missing: {error:#}"));
        }
    }
    Ok(())
}

/// IMP-25: sessions from before projects get the one of their folder.
fn backfill_projects(db: &Db) -> Result<()> {
    let sessions: Vec<(String, Option<String>)> =
        db.rows("SELECT id, workspace_directory FROM brain_sessions WHERE (project_id = '' OR project_id IS NULL) AND workspace_directory != ''", [])?;
    for (id, folder) in sessions {
        db.run("UPDATE brain_sessions SET project_id = ? WHERE id = ?", (project::path_id(&folder.unwrap_or_default()), id))?;
    }
    Ok(())
}
