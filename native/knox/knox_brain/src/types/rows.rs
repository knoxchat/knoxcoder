// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Rows of the brain's tables.

use super::{EmotionalValence, EpisodicType, MemoryKind, MemoryTier, SemanticCategory, TaggedType};
use crate::provenance::MemorySrc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const fn default_difficulty() -> f64 {
    5.0
}

const fn default_salience() -> f64 {
    0.5
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BrainSession {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub workspace_directory: String,
    /// The project of `workspace_directory`: the local scope of retrieval.
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub message_count: i64,
    #[serde(default)]
    pub summary: Option<String>,
    /// MEM-05: the `brain_summary_tree` node that lists this session's original turns.
    #[serde(default)]
    pub summary_node_id: Option<i64>,
    #[serde(default)]
    pub is_active: bool,
}

/// A turn of a conversation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EpisodicMemory {
    pub id: i64,
    pub session_id: String,
    #[serde(rename = "type", default)]
    pub kind: EpisodicType,
    #[serde(default)]
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub token_count: i64,
    #[serde(default)]
    pub importance_score: f64,
    #[serde(default)]
    pub emotional_valence: EmotionalValence,
    /// 0 to 1.
    #[serde(default = "default_salience")]
    pub salience: f64,
    #[serde(default)]
    pub tier: MemoryTier,
    /// JSON.
    #[serde(default)]
    pub metadata: Option<String>,
    #[serde(default)]
    pub created_at: String,
    /// FIX-33: last useful access (a credited injection). `None`: never, and R counts from `created_at`.
    #[serde(default)]
    pub last_accessed_at: Option<String>,
    /// FIX-31: set while the user has the memory archived, which hides it from retrieval.
    #[serde(default)]
    pub archived_at: Option<String>,
    /// MEM-04, MEM-06: set only by true deletes.
    #[serde(default)]
    pub tombstoned_at: Option<String>,
    #[serde(default)]
    pub tombstone_reason: Option<String>,
    /// MEM-05: the summary this leaf was distilled into.
    #[serde(default)]
    pub parent_id: Option<i64>,
    /// MEM-05: JSON list of ids when this row is itself a summary.
    #[serde(default)]
    pub summary_of: Option<String>,
    /// MEM-12: stability S in days.
    #[serde(default)]
    pub stability: Option<f64>,
    #[serde(default = "default_difficulty")]
    pub difficulty: f64,
    /// MEM-12: initial importance I₀.
    #[serde(default)]
    pub i0: Option<f64>,
    /// MEM-13, MEM-17: attribution counts h and u.
    #[serde(default)]
    pub helpful_count: f64,
    #[serde(default)]
    pub unhelpful_count: f64,
    /// MEM-26: validity interval, open where `None`; the end is exclusive.
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
    /// MEM-47: provenance; `None` on rows from before it, read as `assistant`.
    #[serde(default)]
    pub src: Option<MemorySrc>,
    /// MEM-50: when the brain learned this row.
    #[serde(default)]
    pub recorded_at: Option<String>,
    /// MEM-58: the MinHash signature, u32 LE per permutation. It is recomputed after an import.
    #[serde(skip)]
    pub minhash: Option<Vec<u8>>,
}

/// A fact, decision, preference: anything that outlives its conversation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SemanticMemory {
    pub id: i64,
    /// NEW-03, NEW-14: `subject/attribute` of the slot this memory is a value of.
    #[serde(default)]
    pub slot_key: Option<String>,
    #[serde(default)]
    pub category: SemanticCategory,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub source_session_id: Option<String>,
    #[serde(default)]
    pub keywords: String,
    #[serde(default)]
    pub importance_score: f64,
    #[serde(default)]
    pub emotional_valence: EmotionalValence,
    #[serde(default = "default_salience")]
    pub salience: f64,
    #[serde(default)]
    pub retrieval_count: i64,
    /// MEM-16: injections, for calibration only.
    #[serde(default)]
    pub inject_count: i64,
    #[serde(default)]
    pub tier: MemoryTier,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub last_accessed_at: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    /// REL-05: the session topic this was learned under.
    #[serde(default)]
    pub topic_id: Option<i64>,
    /// REL-13: the open task this was learned under.
    #[serde(default)]
    pub task_id: Option<String>,
    /// REL-14: how often the user marked it "Not relevant".
    #[serde(default)]
    pub mismatch_count: i64,
    /// REL-14: ISO time until which it is demoted.
    #[serde(default)]
    pub mismatch_until: Option<String>,
    /// REL-14: the topic the demotion is for; `None` for all topics.
    #[serde(default)]
    pub mismatch_topic_id: Option<i64>,
    /// MC-17: set by recall when the memory describes a recipe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_id: Option<String>,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub tombstoned_at: Option<String>,
    #[serde(default)]
    pub tombstone_reason: Option<String>,
    #[serde(default)]
    pub parent_id: Option<i64>,
    #[serde(default)]
    pub summary_of: Option<String>,
    #[serde(default)]
    pub stability: Option<f64>,
    #[serde(default = "default_difficulty")]
    pub difficulty: f64,
    #[serde(default)]
    pub i0: Option<f64>,
    #[serde(default)]
    pub helpful_count: f64,
    #[serde(default)]
    pub unhelpful_count: f64,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
    #[serde(default)]
    pub src: Option<MemorySrc>,
    #[serde(default)]
    pub recorded_at: Option<String>,
    #[serde(skip)]
    pub minhash: Option<Vec<u8>>,
    /// MEM-50: when `valid_to` was set.
    #[serde(default)]
    pub closed_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryAssociation {
    pub id: i64,
    pub source_type: MemoryKind,
    pub source_id: i64,
    pub target_type: MemoryKind,
    pub target_id: i64,
    pub relationship: String,
    pub strength: f64,
    #[serde(default)]
    pub created_at: String,
}

/// A node of the knowledge graph. Models name the type, so it is any word.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphEntity {
    pub id: i64,
    pub name: String,
    pub entity_type: String,
    #[serde(default)]
    pub description: String,
    /// JSON.
    #[serde(default)]
    pub properties: String,
    pub confidence: f64,
    pub mention_count: i64,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    /// MEM-26: an alias points at the preferred entity; `None`: this one is canonical.
    #[serde(default)]
    pub canonical_id: Option<i64>,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GraphEdge {
    pub id: i64,
    pub source_entity_id: i64,
    pub target_entity_id: i64,
    pub relationship: String,
    pub weight: f64,
    /// JSON.
    #[serde(default)]
    pub properties: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub canonical_id: Option<i64>,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LearningPattern {
    pub id: i64,
    pub goal_type: String,
    pub pattern_signature: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub success_count: i64,
    #[serde(default)]
    pub failure_count: i64,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub avg_tokens_used: f64,
    #[serde(default)]
    pub last_used_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    /// JSON.
    #[serde(default)]
    pub metadata: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProceduralMemory {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// JSON list.
    pub steps: String,
    #[serde(default)]
    pub trigger_pattern: String,
    #[serde(default)]
    pub success_rate: f64,
    #[serde(default)]
    pub execution_count: i64,
    #[serde(default)]
    pub last_executed_at: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub category: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryTag {
    pub id: i64,
    pub memory_type: TaggedType,
    pub memory_id: i64,
    pub tag: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryCollection {
    pub id: i64,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub item_count: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CollectionItem {
    pub id: i64,
    pub collection_id: i64,
    pub memory_type: TaggedType,
    pub memory_id: i64,
    #[serde(default)]
    pub added_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub id: i64,
    pub action: String,
    pub target_type: String,
    /// A number, a string (a session) or null.
    #[serde(default)]
    pub target_id: Value,
    /// JSON.
    #[serde(default)]
    pub details: String,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionTopic {
    pub id: i64,
    pub session_id: String,
    pub topic: String,
    #[serde(default)]
    pub keywords: String,
    #[serde(default)]
    pub message_range_start: i64,
    #[serde(default)]
    pub message_range_end: i64,
    #[serde(default)]
    pub confidence: f64,
    #[serde(default)]
    pub created_at: String,
}

/// REL-13: what several turns work on, until the topic shifts or a new task starts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BrainTask {
    pub id: String,
    pub session_id: String,
    #[serde(default)]
    pub topic_id: Option<i64>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub opened_at: String,
    #[serde(default)]
    pub closed_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MemoryCheckpoint {
    pub id: i64,
    pub label: String,
    pub created_at: String,
    pub semantic_count: i64,
    pub entity_count: i64,
    pub pattern_count: i64,
    pub snapshot_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_checkpoint_id: Option<String>,
}
