// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! From a row of SQLite to its struct (`mappers.ts`).
//!
//! SQLite columns take any type, and 2.x wrote what JavaScript had. A number reads from a number or its text, and NULL is
//! the empty value where the struct has no `Option`: one odd row must not hide the others.

use super::compression;
use crate::types::*;
use rusqlite::types::{FromSql, FromSqlResult, Value, ValueRef};
use rusqlite::{Result, Row};
use serde_json::Value as Json;

pub trait FromRow: Sized {
    fn from_row(row: &Row<'_>) -> Result<Self>;
}

macro_rules! tuples {
    ($(($($name:ident $index:tt),+))+) => {$(
        impl<$($name: FromSql),+> FromRow for ($($name,)+) {
            fn from_row(row: &Row<'_>) -> Result<Self> {
                Ok(($(row.get::<_, $name>($index)?,)+))
            }
        }
    )+};
}
tuples! {
    (A 0) (A 0, B 1) (A 0, B 1, C 2) (A 0, B 1, C 2, D 3) (A 0, B 1, C 2, D 3, E 4) (A 0, B 1, C 2, D 3, E 4, F 5)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6)
}

/// A BLOB column in a tuple. A rollback in 2.x wrote the text `[object Object]` where a signature or a sketch was; that is
/// none, and it is made again where it is needed.
pub struct Blob(pub Option<Vec<u8>>);

impl FromSql for Blob {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        Ok(Self(value.as_blob().ok().map(<[u8]>::to_vec)))
    }
}

/// Reads the columns of a row by name.
pub(crate) struct Columns<'a>(pub &'a Row<'a>);

impl Columns<'_> {
    pub fn int(&self, name: &str) -> Result<i64> {
        self.opt_int(name).map(Option::unwrap_or_default)
    }

    pub fn opt_int(&self, name: &str) -> Result<Option<i64>> {
        self.opt_real(name).map(|number| number.map(|number| number as i64))
    }

    pub fn real(&self, name: &str, default: f64) -> Result<f64> {
        self.opt_real(name).map(|number| number.unwrap_or(default))
    }

    pub fn opt_real(&self, name: &str) -> Result<Option<f64>> {
        Ok(match self.0.get_ref(name)? {
            ValueRef::Integer(number) => Some(number as f64),
            ValueRef::Real(number) => Some(number),
            ValueRef::Text(text) => std::str::from_utf8(text).ok().and_then(|text| text.trim().parse().ok()),
            ValueRef::Null | ValueRef::Blob(_) => None,
        })
    }

    pub fn flag(&self, name: &str) -> Result<bool> {
        self.opt_real(name).map(|number| number.is_some_and(|number| number != 0.0))
    }

    pub fn text(&self, name: &str) -> Result<String> {
        self.opt_text(name).map(Option::unwrap_or_default)
    }

    pub fn opt_text(&self, name: &str) -> Result<Option<String>> {
        Ok(match self.0.get_ref(name)? {
            ValueRef::Text(text) => Some(String::from_utf8_lossy(text).into_owned()),
            ValueRef::Integer(number) => Some(number.to_string()),
            ValueRef::Real(number) => Some(knox_util::js::number_to_string(number)),
            ValueRef::Null | ValueRef::Blob(_) => None,
        })
    }

    /// A word of a closed set; the fallback of the set when it is another one.
    pub fn word<T: FromSql + Default>(&self, name: &str) -> Result<T> {
        Ok(self.0.get_ref(name).map(T::column_result)?.unwrap_or_default())
    }

    pub fn opt_word<T: FromSql>(&self, name: &str) -> Result<Option<T>> {
        Ok(T::column_result(self.0.get_ref(name)?).ok())
    }

    pub fn blob(&self, name: &str) -> Result<Option<Vec<u8>>> {
        Ok(match self.0.get(name)? {
            Value::Blob(bytes) => Some(bytes),
            _ => None,
        })
    }
}

impl FromRow for BrainSession {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.text("id")?,
            title: row.text("title")?,
            workspace_directory: row.text("workspace_directory")?,
            project_id: row.text("project_id")?,
            created_at: row.text("created_at")?,
            updated_at: row.text("updated_at")?,
            message_count: row.int("message_count")?,
            summary: row.opt_text("summary")?,
            summary_node_id: row.opt_int("summary_node_id")?,
            is_active: row.flag("is_active")?,
        })
    }
}

impl FromRow for EpisodicMemory {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            session_id: row.text("session_id")?,
            kind: row.word("type")?,
            role: row.text("role")?,
            content: compression::decompress(row.text("content")?),
            token_count: row.int("token_count")?,
            importance_score: row.real("importance_score", 0.5)?,
            emotional_valence: row.word("emotional_valence")?,
            salience: row.real("salience", 0.5)?,
            tier: row.word("tier")?,
            metadata: row.opt_text("metadata")?,
            created_at: row.text("created_at")?,
            last_accessed_at: row.opt_text("last_accessed_at")?,
            archived_at: row.opt_text("archived_at")?,
            tombstoned_at: row.opt_text("tombstoned_at")?,
            tombstone_reason: row.opt_text("tombstone_reason")?,
            parent_id: row.opt_int("parent_id")?,
            summary_of: row.opt_text("summary_of")?,
            stability: row.opt_real("stability")?,
            difficulty: row.real("difficulty", 5.0)?,
            i0: row.opt_real("i0")?,
            helpful_count: row.real("helpful_count", 0.0)?,
            unhelpful_count: row.real("unhelpful_count", 0.0)?,
            valid_from: row.opt_text("valid_from")?,
            valid_to: row.opt_text("valid_to")?,
            src: row.opt_word("src")?,
            recorded_at: row.opt_text("recorded_at")?,
            minhash: row.blob("minhash")?,
        })
    }
}

impl FromRow for SemanticMemory {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            slot_key: row.opt_text("slot_key")?,
            category: row.word("category")?,
            title: row.text("title")?,
            content: compression::decompress(row.text("content")?),
            source_session_id: row.opt_text("source_session_id")?,
            keywords: row.text("keywords")?,
            importance_score: row.real("importance_score", 0.5)?,
            emotional_valence: row.word("emotional_valence")?,
            salience: row.real("salience", 0.5)?,
            retrieval_count: row.int("retrieval_count")?,
            inject_count: row.int("inject_count")?,
            tier: row.word("tier")?,
            created_at: row.text("created_at")?,
            last_accessed_at: row.opt_text("last_accessed_at")?,
            expires_at: row.opt_text("expires_at")?,
            topic_id: row.opt_int("topic_id")?,
            task_id: row.opt_text("task_id")?,
            mismatch_count: row.int("mismatch_count")?,
            mismatch_until: row.opt_text("mismatch_until")?,
            mismatch_topic_id: row.opt_int("mismatch_topic_id")?,
            recipe_id: None,
            archived_at: row.opt_text("archived_at")?,
            tombstoned_at: row.opt_text("tombstoned_at")?,
            tombstone_reason: row.opt_text("tombstone_reason")?,
            parent_id: row.opt_int("parent_id")?,
            summary_of: row.opt_text("summary_of")?,
            stability: row.opt_real("stability")?,
            difficulty: row.real("difficulty", 5.0)?,
            i0: row.opt_real("i0")?,
            helpful_count: row.real("helpful_count", 0.0)?,
            unhelpful_count: row.real("unhelpful_count", 0.0)?,
            valid_from: row.opt_text("valid_from")?,
            valid_to: row.opt_text("valid_to")?,
            src: row.opt_word("src")?,
            recorded_at: row.opt_text("recorded_at")?,
            minhash: row.blob("minhash")?,
            closed_at: row.opt_text("closed_at")?,
        })
    }
}

impl FromRow for MemoryAssociation {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            source_type: row.word("source_type")?,
            source_id: row.int("source_id")?,
            target_type: row.word("target_type")?,
            target_id: row.int("target_id")?,
            relationship: row.text("relationship")?,
            strength: row.real("strength", 0.0)?,
            created_at: row.text("created_at")?,
        })
    }
}

impl FromRow for GraphEntity {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            name: row.text("name")?,
            entity_type: row.text("entity_type")?,
            description: row.text("description")?,
            properties: row.text("properties")?,
            confidence: row.real("confidence", 0.0)?,
            mention_count: row.int("mention_count")?,
            created_at: row.text("created_at")?,
            updated_at: row.text("updated_at")?,
            canonical_id: row.opt_int("canonical_id")?,
            valid_from: row.opt_text("valid_from")?,
            valid_to: row.opt_text("valid_to")?,
        })
    }
}

impl FromRow for GraphEdge {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            source_entity_id: row.int("source_entity_id")?,
            target_entity_id: row.int("target_entity_id")?,
            relationship: row.text("relationship")?,
            weight: row.real("weight", 0.0)?,
            properties: row.text("properties")?,
            created_at: row.text("created_at")?,
            canonical_id: row.opt_int("canonical_id")?,
            valid_from: row.opt_text("valid_from")?,
            valid_to: row.opt_text("valid_to")?,
        })
    }
}

impl FromRow for LearningPattern {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            goal_type: row.text("goal_type")?,
            pattern_signature: row.text("pattern_signature")?,
            description: row.text("description")?,
            success_count: row.int("success_count")?,
            failure_count: row.int("failure_count")?,
            confidence: row.real("confidence", 0.0)?,
            avg_tokens_used: row.real("avg_tokens_used", 0.0)?,
            last_used_at: row.opt_text("last_used_at")?,
            created_at: row.text("created_at")?,
            metadata: row.opt_text("metadata")?,
        })
    }
}

impl FromRow for ProceduralMemory {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            name: row.text("name")?,
            description: row.text("description")?,
            steps: row.text("steps")?,
            trigger_pattern: row.text("trigger_pattern")?,
            success_rate: row.real("success_rate", 0.0)?,
            execution_count: row.int("execution_count")?,
            last_executed_at: row.opt_text("last_executed_at")?,
            created_at: row.text("created_at")?,
            category: row.text("category")?,
        })
    }
}

impl FromRow for MemoryTag {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            memory_type: row.word("memory_type")?,
            memory_id: row.int("memory_id")?,
            tag: row.text("tag")?,
            created_at: row.text("created_at")?,
        })
    }
}

/// The query counts the items as `item_count`.
impl FromRow for MemoryCollection {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            name: row.text("name")?,
            description: row.text("description")?,
            created_at: row.text("created_at")?,
            updated_at: row.text("updated_at")?,
            item_count: row.int("item_count")?,
        })
    }
}

impl FromRow for CollectionItem {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            collection_id: row.int("collection_id")?,
            memory_type: row.word("memory_type")?,
            memory_id: row.int("memory_id")?,
            added_at: row.text("added_at")?,
        })
    }
}

impl FromRow for AuditLogEntry {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            action: row.text("action")?,
            target_type: row.text("target_type")?,
            target_id: row.opt_text("target_id")?.map_or(Json::Null, Json::String),
            details: row.text("details")?,
            created_at: row.text("created_at")?,
        })
    }
}

impl FromRow for SessionTopic {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            session_id: row.text("session_id")?,
            topic: row.text("topic")?,
            keywords: row.text("keywords")?,
            message_range_start: row.int("message_range_start")?,
            message_range_end: row.int("message_range_end")?,
            confidence: row.real("confidence", 0.0)?,
            created_at: row.text("created_at")?,
        })
    }
}

impl FromRow for BrainTask {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.text("id")?,
            session_id: row.text("session_id")?,
            topic_id: row.opt_int("topic_id")?,
            title: row.text("title")?,
            opened_at: row.text("opened_at")?,
            closed_at: row.opt_text("closed_at")?,
        })
    }
}

impl FromRow for MemoryCheckpoint {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            label: row.text("label")?,
            created_at: row.text("created_at")?,
            semantic_count: row.int("semantic_count")?,
            entity_count: row.int("entity_count")?,
            pattern_count: row.int("pattern_count")?,
            snapshot_path: row.text("snapshot_path")?,
            workspace_checkpoint_id: row.opt_text("workspace_checkpoint_id")?.filter(|id| !id.is_empty()),
        })
    }
}

/// An unknown `source` is a normal turn, and features that are not three numbers are none.
impl FromRow for AttributionRow {
    fn from_row(row: &Row<'_>) -> Result<Self> {
        let row = Columns(row);
        Ok(Self {
            id: row.int("id")?,
            turn_id: row.opt_text("turn_id")?,
            session_id: row.opt_text("session_id")?,
            mem_type: row.word("mem_type")?,
            mem_id: row.text("mem_id")?,
            injected: row.flag("injected")?,
            cited: row.flag("cited")?,
            helpful: row.opt_real("helpful")?.map(|helpful| helpful != 0.0),
            channel: row.opt_text("channel")?.filter(|channel| !channel.is_empty()),
            score: row.opt_real("score")?,
            source: row.word("source")?,
            propensity: row.opt_real("propensity")?,
            scope_key: row.opt_text("scope_key")?,
            features: row.opt_text("features")?.and_then(|json| serde_json::from_str(&json).ok()),
            created_at: row.opt_text("created_at")?,
        })
    }
}
