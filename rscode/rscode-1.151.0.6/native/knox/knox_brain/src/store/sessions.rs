// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The conversations.

use super::erasure::{self, Erase};
use super::{Db, Filter, audit, episodic, semantic, topics, tree, turn_voids};
use crate::project;
use crate::types::{BrainSession, MemoryKind, MemoryTier, SessionHistory};
use anyhow::Result;
use indexmap::IndexMap;
use serde_json::json;

/// Creates a session, or gives the one there is a new title. It is no `INSERT OR REPLACE`, which would delete the row and
/// with it every turn (FIX-18). A session keeps the folder and the project that it has.
pub fn create(db: &Db, id: &str, title: &str, folder: &str) -> Result<()> {
    db.run(
        "INSERT INTO brain_sessions (id, title, workspace_directory, project_id, updated_at) VALUES (?, ?, ?, ?, datetime('now'))
         ON CONFLICT(id) DO UPDATE SET
           title = excluded.title,
           workspace_directory = COALESCE(NULLIF(brain_sessions.workspace_directory, ''), excluded.workspace_directory),
           project_id = COALESCE(NULLIF(brain_sessions.project_id, ''), excluded.project_id),
           updated_at = datetime('now')",
        (id, title, folder, project::resolve_id(db, folder)?),
    )?;
    Ok(())
}

/// Gives a session without a folder or a project the one it is seen in now (IMP-25).
pub fn set_folder(db: &Db, id: &str, folder: &str) -> Result<()> {
    if !folder.is_empty() {
        db.run(
            "UPDATE brain_sessions SET workspace_directory = COALESCE(NULLIF(workspace_directory, ''), ?), project_id = COALESCE(NULLIF(project_id, ''), ?),
               updated_at = datetime('now') WHERE id = ?",
            (folder, project::resolve_id(db, folder)?, id),
        )?;
    }
    Ok(())
}

pub fn get(db: &Db, id: &str) -> Result<Option<BrainSession>> {
    db.row("SELECT * FROM brain_sessions WHERE id = ?", [id])
}

/// The sessions used last, of one folder or of all.
pub fn list(db: &Db, limit: i64, folder: Option<&str>) -> Result<Vec<BrainSession>> {
    let mut filter = Filter::default();
    if let Some(folder) = folder.filter(|folder| !folder.is_empty()) {
        filter.and_with("workspace_directory = ?", folder.to_owned());
    }
    db.rows(&format!("SELECT * FROM brain_sessions WHERE {} ORDER BY updated_at DESC LIMIT ?", filter.sql()), filter.params([limit]))
}

/// What to change of a session; `None` leaves a field as it is.
#[derive(Clone, Copy, Debug, Default)]
pub struct SessionUpdate<'a> {
    pub title: Option<&'a str>,
    /// Also written into the summary tree, over the turns (MEM-05).
    pub summary: Option<&'a str>,
    pub is_active: Option<bool>,
    pub message_count: Option<i64>,
}

pub fn update(db: &Db, id: &str, new: &SessionUpdate<'_>) -> Result<()> {
    db.atomic(|| {
        db.run(
            "UPDATE brain_sessions SET title = COALESCE(?, title), summary = COALESCE(?, summary), is_active = COALESCE(?, is_active),
               message_count = COALESCE(?, message_count), updated_at = datetime('now') WHERE id = ?",
            (new.title, new.summary, new.is_active, new.message_count, id),
        )?;
        match new.summary.filter(|summary| !summary.is_empty()) {
            Some(summary) => tree::set_session_summary(db, id, summary),
            None => Ok(()),
        }
    })
}

/// The tokens of a session, estimated where no count was stored.
pub fn token_estimate(db: &Db, id: &str) -> Result<i64> {
    db.count(
        "SELECT CAST(SUM(CASE WHEN token_count > 0 THEN token_count ELSE LENGTH(content) / 4 END) AS INTEGER) FROM brain_episodic WHERE session_id = ?",
        [id],
    )
}

/// A conversation with what was learned in it (IMP-22): at most so many turns and facts.
pub fn history(db: &Db, id: &str, turns: i64, facts: i64) -> Result<SessionHistory> {
    let session = get(db, id)?;
    let episodic = episodic::of_session(db, id, turns)?;
    Ok(SessionHistory {
        message_count: session.as_ref().map_or(episodic.len() as i64, |session| session.message_count),
        semantic: semantic::of_session(db, id, facts)?,
        topics: topics::topics(db, id)?,
        token_estimate: token_estimate(db, id)?,
        session,
        episodic,
    })
}

/// The estimated tokens of each tier, without what was erased.
pub fn tier_tokens(db: &Db) -> Result<IndexMap<MemoryTier, i64>> {
    let mut tokens: IndexMap<MemoryTier, i64> = MemoryTier::ALL.iter().map(|tier| (*tier, 0)).collect();
    let rows: Vec<(String, Option<i64>)> = db.rows(
        "SELECT tier, SUM((LENGTH(title) + LENGTH(content) + LENGTH(keywords)) / 4) FROM brain_semantic WHERE tombstoned_at IS NULL GROUP BY tier
         UNION ALL
         SELECT tier, CAST(SUM(CASE WHEN token_count > 0 THEN token_count ELSE LENGTH(content) / 4 END) AS INTEGER) FROM brain_episodic WHERE tombstoned_at IS NULL GROUP BY tier",
        [],
    )?;
    for (tier, sum) in rows {
        if let Some(count) = MemoryTier::parse(&tier).and_then(|tier| tokens.get_mut(&tier)) {
            *count += sum.unwrap_or(0);
        }
    }
    Ok(tokens)
}

/// Deletes a conversation; whether it was there. Its turns are erased as `forget` erases them (FIX-15), with one entry in
/// the audit log. What was learned in it stays and keeps its project.
pub fn delete(db: &Db, id: &str) -> Result<bool> {
    let Some(session) = get(db, id)? else { return Ok(false) };
    db.atomic(|| {
        // The summary goes first, so erasing the turns does not write again what is about to be deleted.
        if let Some(node) = session.summary_node_id {
            db.run(
                "WITH RECURSIVE sub(id) AS (SELECT ? UNION SELECT c.id FROM brain_summary_tree c JOIN sub ON c.parent_id = sub.id)
                 DELETE FROM brain_summary_tree WHERE id IN (SELECT id FROM sub)",
                [node],
            )?;
        }
        let turns: Vec<i64> = db.values("SELECT id FROM brain_episodic WHERE session_id = ? AND tombstoned_at IS NULL", [id])?;
        let erased = erasure::erase(db, MemoryKind::Episodic, &turns, &Erase { audit_each: false, ..Erase::new("session deleted", "session_delete") })?;
        turn_voids::drop_of(db, id)?;
        db.run("DELETE FROM brain_sessions WHERE id = ?", [id])?;
        audit::record(db, "session:deleted", "session", 0, &json!({ "turns_erased": erased }));
        Ok(true)
    })
}

/// Drops the turns recorded after a file checkpoint that was restored; how many. The conversation before it stays.
pub fn trim_after(db: &Db, id: &str, created_at: &str) -> Result<u64> {
    db.run("DELETE FROM brain_episodic WHERE session_id = ? AND datetime(created_at) > datetime(?)", (id, created_at))
}
