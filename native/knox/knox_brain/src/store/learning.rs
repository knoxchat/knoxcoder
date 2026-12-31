// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the brain learned about ways of working: links between memories, patterns of goals, and procedures.

use super::{Db, Filter, like};
use crate::types::{AssociateInput, LearnPatternInput, LearningPattern, MemoryAssociation, MemoryKind, ProceduralMemory, StoreProcedureInput};
use anyhow::Result;
use knox_util::js;
use rusqlite::types::Value as Sql;
use serde_json::Map;

// ── Associations ──────────────────────────────────────────────────────────

pub fn associate(db: &Db, new: &AssociateInput) -> Result<i64> {
    db.insert(
        "INSERT INTO brain_associations (source_type, source_id, target_type, target_id, relationship, strength) VALUES (?, ?, ?, ?, ?, ?)",
        (new.source_type, new.source_id, new.target_type, new.target_id, &new.relationship, new.strength.unwrap_or(0.5)),
    )
}

/// The associations of a memory in either direction, strongest first.
pub fn associations_of(db: &Db, kind: MemoryKind, id: i64) -> Result<Vec<MemoryAssociation>> {
    db.rows(
        "SELECT * FROM brain_associations WHERE (source_type = ?1 AND source_id = ?2) OR (target_type = ?1 AND target_id = ?2) ORDER BY strength DESC",
        (kind, id),
    )
}

// ── Patterns ──────────────────────────────────────────────────────────────

pub fn add_pattern(db: &Db, new: &LearnPatternInput) -> Result<i64> {
    db.insert(
        "INSERT INTO brain_learning_patterns
           (goal_type, pattern_signature, description, success_count, failure_count, confidence, avg_tokens_used, metadata)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        (
            &new.goal_type,
            &new.pattern_signature,
            &new.description,
            new.success,
            !new.success,
            if new.success { 0.6 } else { 0.3 },
            new.tokens_used.unwrap_or(0.0),
            js::stringify(new.metadata.as_ref().unwrap_or(&Map::new()))?,
        ),
    )
}

pub fn find_pattern(db: &Db, goal_type: &str, signature: &str) -> Result<Option<LearningPattern>> {
    db.row("SELECT * FROM brain_learning_patterns WHERE goal_type = ? AND pattern_signature = ?", (goal_type, signature))
}

/// One more use of a pattern. Only the tokens of a success count: what a failure used says nothing about the way.
pub fn count_pattern(db: &Db, id: i64, success: bool, tokens_used: f64) -> Result<()> {
    if success {
        db.run(
            "UPDATE brain_learning_patterns SET success_count = success_count + 1, confidence = MIN(1.0, confidence + 0.05),
               avg_tokens_used = (avg_tokens_used * (success_count + failure_count) + ?) / (success_count + failure_count + 1),
               last_used_at = datetime('now')
             WHERE id = ?",
            (tokens_used, id),
        )?;
    } else {
        db.run(
            "UPDATE brain_learning_patterns SET failure_count = failure_count + 1, confidence = MAX(0.0, confidence - 0.1),
               last_used_at = datetime('now')
             WHERE id = ?",
            [id],
        )?;
    }
    Ok(())
}

/// The most trusted patterns, of one goal or of all.
pub fn patterns(db: &Db, goal_type: Option<&str>, limit: i64) -> Result<Vec<LearningPattern>> {
    db.rows(
        "SELECT * FROM brain_learning_patterns WHERE goal_type = COALESCE(?, goal_type) ORDER BY confidence DESC, success_count DESC LIMIT ?",
        (goal_type.filter(|goal| !goal.is_empty()), limit),
    )
}

// ── Procedures ────────────────────────────────────────────────────────────

pub fn add_procedure(db: &Db, new: &StoreProcedureInput) -> Result<i64> {
    db.insert(
        "INSERT INTO brain_procedures (name, description, steps, trigger_pattern, category) VALUES (?, ?, ?, ?, ?)",
        (&new.name, &new.description, js::stringify(&new.steps)?, &new.trigger_pattern, new.category.as_deref().unwrap_or("general")),
    )
}

pub fn procedure(db: &Db, id: i64) -> Result<Option<ProceduralMemory>> {
    db.row("SELECT * FROM brain_procedures WHERE id = ?", [id])
}

/// The procedures that have any word of the query, most used first; all of them for a query without words.
pub fn search_procedures(db: &Db, query: &str, limit: i64) -> Result<Vec<ProceduralMemory>> {
    let query = query.to_lowercase();
    let words = query.split(js::is_space).filter(|word| js::len(word) > 1);
    let mut filter = Filter::default();
    filter.and_any(r"(LOWER(name) LIKE ? ESCAPE '\' OR LOWER(description) LIKE ? ESCAPE '\' OR LOWER(trigger_pattern) LIKE ? ESCAPE '\')", words.map(like));
    let sql = format!("SELECT * FROM brain_procedures WHERE {} ORDER BY execution_count DESC, success_rate DESC LIMIT ?", filter.sql());
    db.rows(&sql, filter.params([limit]))
}

/// The newest procedures, of one category or of all.
pub fn procedures(db: &Db, category: Option<&str>, limit: i64) -> Result<Vec<ProceduralMemory>> {
    let mut filter = Filter::default();
    if let Some(category) = category.filter(|category| !category.is_empty()) {
        filter.and_with("category = ?", Sql::Text(category.into()));
    }
    db.rows(&format!("SELECT * FROM brain_procedures WHERE {} ORDER BY created_at DESC LIMIT ?", filter.sql()), filter.params([limit]))
}

pub fn count_execution(db: &Db, id: i64, success: bool) -> Result<()> {
    db.run(
        "UPDATE brain_procedures SET execution_count = execution_count + 1,
           success_rate = (success_rate * execution_count + ?) / (execution_count + 1), last_executed_at = datetime('now')
         WHERE id = ?",
        (f64::from(u8::from(success)), id),
    )?;
    Ok(())
}
