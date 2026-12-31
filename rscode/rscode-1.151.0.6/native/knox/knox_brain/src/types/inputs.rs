// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the store takes in. The fields are those of the memory tool, so its arguments deserialize into them.

use super::{EmotionalValence, MemoryKind, SemanticCategory};
use crate::provenance::MemorySrc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// A memory of either table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct MemoryRef {
    #[serde(rename = "type")]
    pub kind: MemoryKind,
    pub id: i64,
}

impl MemoryRef {
    pub const fn semantic(id: i64) -> Self {
        Self { kind: MemoryKind::Semantic, id }
    }

    pub const fn episodic(id: i64) -> Self {
        Self { kind: MemoryKind::Episodic, id }
    }
}

/// NEW-03: the attribute of a thing that a fact gives the value of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotInput {
    pub subject: String,
    pub attribute: String,
    /// A new value supersedes the old one. When absent, the attribute decides.
    #[serde(default)]
    pub single: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StoreInput {
    pub category: SemanticCategory,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub keywords: Option<String>,
    #[serde(default)]
    pub importance: Option<f64>,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub ttl_days: Option<f64>,
    #[serde(default)]
    pub emotional_valence: Option<EmotionalValence>,
    #[serde(default)]
    pub salience: Option<f64>,
    /// REL-05: the session's current topic when absent.
    #[serde(default)]
    pub topic_id: Option<i64>,
    /// REL-13: the session's open task when absent.
    #[serde(default)]
    pub task_id: Option<String>,
    /// MEM-05: the leaves this row summarizes.
    #[serde(default)]
    pub summary_of: Vec<MemoryRef>,
    #[serde(default)]
    pub parent_id: Option<i64>,
    /// MEM-47: `assistant` when absent. `tool` and `external` are quoted data (MEM-48).
    #[serde(default)]
    pub src: Option<MemorySrc>,
    /// ORG-080: `project`, `team:<id>`, `role:<id>`, `file:<path>`, `ticket:<id>`.
    #[serde(default)]
    pub scopes: Vec<String>,
    /// NEW-03: when absent, the rules in [`crate::slots`] look for a well-known one.
    #[serde(default)]
    pub slot: Option<SlotInput>,
    /// NEW-02: what this one was derived from. The memory takes the lowest trust among them and is forgotten when one of
    /// them is.
    #[serde(default)]
    pub derived_from: Vec<MemoryRef>,
    /// NEW-02: memories that were in the prompt without being relied on. They lower the trust of what is extracted, but
    /// forgetting one of them does not forget every fact of a turn that happened to show it.
    #[serde(default)]
    pub trust_sources: Vec<MemoryRef>,
}

/// An edit of an existing semantic row.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UpdateSemanticInput {
    pub id: i64,
    pub category: SemanticCategory,
    pub title: String,
    pub content: String,
    #[serde(default)]
    pub keywords: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssociateInput {
    pub source_type: MemoryKind,
    pub source_id: i64,
    pub target_type: MemoryKind,
    pub target_id: i64,
    pub relationship: String,
    #[serde(default)]
    pub strength: Option<f64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AddEntityInput {
    pub name: String,
    pub entity_type: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub properties: Option<Map<String, Value>>,
    #[serde(default)]
    pub confidence: Option<f64>,
    /// MEM-26: set on alias rows.
    #[serde(default)]
    pub canonical_id: Option<i64>,
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AddEdgeInput {
    pub source_entity_id: i64,
    pub target_entity_id: i64,
    pub relationship: String,
    #[serde(default)]
    pub weight: Option<f64>,
    #[serde(default)]
    pub properties: Option<Map<String, Value>>,
    /// MEM-26: now when absent.
    #[serde(default)]
    pub valid_from: Option<String>,
    #[serde(default)]
    pub valid_to: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LearnPatternInput {
    pub goal_type: String,
    pub pattern_signature: String,
    pub description: String,
    pub success: bool,
    #[serde(default)]
    pub tokens_used: Option<f64>,
    #[serde(default)]
    pub metadata: Option<Map<String, Value>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StoreProcedureInput {
    pub name: String,
    pub description: String,
    pub steps: Vec<String>,
    pub trigger_pattern: String,
    #[serde(default)]
    pub category: Option<String>,
}

/// A search over the turns and facts of past conversations.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BacklogSearchInput {
    pub query: String,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub session_ids: Option<Vec<String>>,
    /// The project of this session bounds the search when `memory_scope` is `project`.
    #[serde(default)]
    pub session_id: Option<String>,
    /// The workspace, when the session has no row yet.
    #[serde(default)]
    pub workspace_dir: Option<String>,
    #[serde(default)]
    pub date_from: Option<String>,
    #[serde(default)]
    pub date_to: Option<String>,
    #[serde(default)]
    pub roles: Option<Vec<String>>,
    #[serde(default)]
    pub include_semantic: Option<bool>,
    #[serde(default)]
    pub include_episodic: Option<bool>,
}
