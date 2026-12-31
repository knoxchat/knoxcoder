// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Export, import, and the search over past conversations.

use super::json_rows::{Existing, Inserter};
use super::{Db, Filter, filters, fts, lex_backfill, like, list, reconcile};
use crate::text::minhash;
use crate::time;
use crate::types::{BacklogSearchInput, BacklogSearchResult, MemoryExport};
use anyhow::{Context as _, Result, ensure};
use indexmap::IndexMap;
use knox_util::{atomic, clock, js};
use rusqlite::types::Value as Sql;
use serde::Serialize;
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

/// Everything but what is derived from it: indexes, signatures, summaries of the tree.
pub fn export(db: &Db) -> Result<MemoryExport> {
    let config: Vec<(String, String)> = db.rows("SELECT key, value FROM brain_config", [])?;
    db.atomic(|| {
        Ok(MemoryExport {
            version: "1.0.0".into(),
            exported_at: clock::now_iso(),
            sessions: db.rows("SELECT * FROM brain_sessions", [])?,
            semantic: db.rows("SELECT * FROM brain_semantic", [])?,
            episodic: db.rows("SELECT * FROM brain_episodic", [])?,
            associations: db.rows("SELECT * FROM brain_associations", [])?,
            entities: db.rows("SELECT * FROM brain_entities", [])?,
            edges: db.rows("SELECT * FROM brain_graph_edges", [])?,
            patterns: db.rows("SELECT * FROM brain_learning_patterns", [])?,
            procedures: db.rows("SELECT * FROM brain_procedures", [])?,
            tags: db.rows("SELECT * FROM brain_tags", [])?,
            collections: db.rows(
                "SELECT c.*, COUNT(i.id) AS item_count FROM brain_collections c LEFT JOIN brain_collection_items i ON c.id = i.collection_id GROUP BY c.id",
                [],
            )?,
            collection_items: db.rows("SELECT * FROM brain_collection_items", [])?,
            audit_log: db.rows("SELECT * FROM brain_audit_log ORDER BY id ASC", [])?,
            session_topics: db.rows("SELECT * FROM brain_session_topics ORDER BY id ASC", [])?,
            tasks: db.rows("SELECT * FROM brain_tasks ORDER BY opened_at ASC", [])?,
            config: config.into_iter().collect(),
        })
    })
}

fn object<T: Serialize>(row: &T) -> Result<Map<String, Value>> {
    match serde_json::to_value(row)? {
        Value::Object(object) => Ok(object),
        other => anyhow::bail!("{other} is no row"),
    }
}

/// Adds what an export has and the brain does not, by id; the number of rows per table. All of it or nothing. (2.x left out
/// whether a memory was forgotten or archived, how long it is valid and who said it.)
pub fn import(db: &Db, data: &MemoryExport) -> Result<IndexMap<&'static str, usize>> {
    let imported = db.atomic(|| {
        let mut imported: IndexMap<&'static str, usize> = IndexMap::new();
        macro_rules! add {
            ($key:literal, $table:literal, $rows:expr) => {{
                let into = Inserter::new(db, $table, Existing::Keep)?;
                let mut added = 0;
                for row in $rows {
                    added += usize::from(into.insert(&object(row)?, &[])?);
                }
                imported.insert($key, added);
            }};
        }
        add!("sessions", "brain_sessions", &data.sessions);
        imported.insert("semantic", import_facts(db, data)?);
        let episodic = Inserter::new(db, "brain_episodic", Existing::Keep)?;
        let signature = |text: &str| minhash::encode(text, minhash::Params::from(&*db.config())).map_or(Sql::Null, Sql::Blob);
        let mut added = 0;
        for turn in &data.episodic {
            added += usize::from(episodic.insert(&object(turn)?, &[("minhash", signature(&turn.content))])?);
        }
        imported.insert("episodic", added);
        add!("associations", "brain_associations", &data.associations);
        add!("entities", "brain_entities", &data.entities);
        add!("edges", "brain_graph_edges", &data.edges);
        add!("patterns", "brain_learning_patterns", &data.patterns);
        add!("procedures", "brain_procedures", &data.procedures);
        add!("tags", "brain_tags", &data.tags);
        add!("collections", "brain_collections", &data.collections);
        add!("collection_items", "brain_collection_items", &data.collection_items);
        add!("session_topics", "brain_session_topics", &data.session_topics);
        add!("tasks", "brain_tasks", &data.tasks);
        add!("audit_log", "brain_audit_log", &data.audit_log);
        for (key, value) in &data.config {
            db.run("INSERT OR REPLACE INTO brain_config (key, value, updated_at) VALUES (?, ?, datetime('now'))", (key, value))?;
        }
        imported.insert("config", data.config.len());
        while lex_backfill::run(db, lex_backfill::BATCH)? {}
        fts::rebuild(db)?;
        Ok(imported)
    })?;
    db.load_config()?;
    Ok(imported)
}

fn import_facts(db: &Db, data: &MemoryExport) -> Result<usize> {
    let into = Inserter::new(db, "brain_semantic", Existing::Keep)?;
    let mut added = 0;
    for fact in &data.semantic {
        if db.exists("SELECT 1 FROM brain_semantic WHERE id = ?", [fact.id])? {
            continue;
        }
        let mut derived = vec![("scope_key", Sql::Text(reconcile::scope_key(db, fact.source_session_id.as_deref())?))];
        if fact.tombstoned_at.is_none() {
            let text = format!("{} {} {}", fact.title, fact.keywords, fact.content);
            derived.push(("minhash", minhash::encode(&text, minhash::Params::from(&*db.config())).map_or(Sql::Null, Sql::Blob)));
            derived.push(("content_hash", Sql::Text(reconcile::content_hash(fact.category, &fact.content))));
        }
        let row = object(fact)?;
        // A row with the text of a fact that the project has comes in without the hash, so nothing of the export is lost.
        let new = into.insert(&row, &derived)? || {
            derived.pop();
            into.insert(&row, &derived)?
        };
        added += usize::from(new);
    }
    Ok(added)
}

/// Writes an export into `dir`; the file and what is in it.
pub fn export_to(db: &Db, dir: &Path) -> Result<(PathBuf, MemoryExport)> {
    let data = export(db)?;
    let path = dir.join(format!("brain-export-{}.json", clock::now_ms()));
    // Everything that is remembered: only for the user to read.
    atomic::write_with_mode(&path, js::stringify_pretty(&data)?.as_bytes(), Some(0o600)).with_context(|| format!("cannot write {}", path.display()))?;
    Ok((path, data))
}

/// Imports the file of an earlier export.
pub fn import_from(db: &Db, path: &Path) -> Result<IndexMap<&'static str, usize>> {
    let text = fs::read(path).with_context(|| format!("Import file not found: {}", path.display()))?;
    let data: MemoryExport = serde_json::from_slice(&text).context("Invalid export file")?;
    ensure!(!data.version.is_empty(), "Invalid export file: missing version field");
    import(db, &data)
}

/// A bound of a search in time as the tables have it. A plain day as the end means all of that day.
fn moment(text: &str, end: bool) -> String {
    match time::parse(text) {
        Some(ms) => time::to_sqlite(if end && text.trim().len() == 10 { ms + 86_399_000 } else { ms }),
        None => text.to_owned(),
    }
}

/// Turns and facts of past conversations that have a word of the query, newest first (IMP-25). `sessions` bounds it to
/// those; a project without sessions finds nothing. It is no use of what it finds (MEM-16).
pub fn search_backlog(db: &Db, input: &BacklogSearchInput, sessions: Option<&[String]>) -> Result<BacklogSearchResult> {
    if sessions.is_some_and(<[String]>::is_empty) {
        return Ok(BacklogSearchResult::default());
    }
    let limit = input.limit.unwrap_or(30) as i64;
    let query = input.query.to_lowercase();
    let words = || query.split(js::is_space).filter(|word| js::len(word) > 1).map(like);
    let bounded = |mut filter: Filter, session_column: &str| {
        if let Some(sessions) = sessions {
            filter.and_with(format!("{session_column} IN (SELECT value FROM json_each(?))"), list(sessions));
        }
        for (condition, date, end) in [("created_at >= ?", &input.date_from, false), ("created_at <= ?", &input.date_to, true)] {
            if let Some(date) = date.as_deref().filter(|date| !date.is_empty()) {
                filter.and_with(condition, moment(date, end));
            }
        }
        filter
    };

    let mut result = BacklogSearchResult::default();
    result.sessions_searched = match sessions {
        Some(sessions) => sessions.len(),
        None => db.count("SELECT COUNT(*) FROM brain_sessions", [])? as usize,
    };
    if input.include_episodic != Some(false) {
        let mut filter = Filter::new(filters::live(""));
        filter.and_any(r"LOWER(content) LIKE ? ESCAPE '\'", words());
        if let Some(roles) = input.roles.as_ref().filter(|roles| !roles.is_empty()) {
            filter.and_with("role IN (SELECT value FROM json_each(?))", list(roles));
        }
        let filter = bounded(filter, "session_id");
        result.episodic = db.rows(&format!("SELECT * FROM brain_episodic WHERE {} ORDER BY id DESC LIMIT ?", filter.sql()), filter.params([limit]))?;
    }
    if input.include_semantic != Some(false) {
        let mut filter = Filter::new(filters::live(""));
        filter.and(filters::not_expired(""));
        filter.and_any(r"(LOWER(title) LIKE ? ESCAPE '\' OR LOWER(content) LIKE ? ESCAPE '\' OR LOWER(keywords) LIKE ? ESCAPE '\')", words());
        let filter = bounded(filter, "source_session_id");
        result.semantic = db.rows(&format!("SELECT * FROM brain_semantic WHERE {} ORDER BY id DESC LIMIT ?", filter.sql()), filter.params([limit]))?;
    }
    result.total_matches = result.semantic.len() + result.episodic.len();
    Ok(result)
}
