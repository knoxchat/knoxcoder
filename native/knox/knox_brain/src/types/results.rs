// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the store answers.

use super::{
    AuditLogEntry, BrainSession, BrainTask, CollectionItem, EpisodicMemory, GraphEdge, GraphEntity, LearningPattern, MemoryAssociation, MemoryCollection,
    MemoryTag, ProceduralMemory, SemanticMemory, SessionTopic,
};
use crate::health::Remedy;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Serialize)]
pub struct BacklogSearchResult {
    pub semantic: Vec<SemanticMemory>,
    pub episodic: Vec<EpisodicMemory>,
    pub sessions_searched: usize,
    pub total_matches: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct BrainStats {
    pub total_sessions: i64,
    pub total_episodic: i64,
    pub total_semantic: i64,
    pub total_associations: i64,
    pub total_entities: i64,
    pub total_edges: i64,
    pub total_patterns: i64,
    pub total_procedures: i64,
    pub total_tags: i64,
    pub total_collections: i64,
    pub tier_counts: IndexMap<String, i64>,
    pub category_counts: IndexMap<String, i64>,
    pub entity_type_counts: IndexMap<String, i64>,
    pub oldest_memory: Option<String>,
    pub newest_memory: Option<String>,
    pub db_size_bytes: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ConsolidationResult {
    pub promoted: usize,
    pub demoted: usize,
    pub pruned: usize,
    pub summaries_created: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SessionHistory {
    pub session: Option<BrainSession>,
    pub episodic: Vec<EpisodicMemory>,
    pub semantic: Vec<SemanticMemory>,
    pub topics: Vec<SessionTopic>,
    pub token_estimate: i64,
    pub message_count: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct HealthStatus {
    /// `healthy`, `degraded` or `critical`.
    pub status: &'static str,
    pub db_size_bytes: i64,
    pub total_memories: i64,
    pub fragmentation_ratio: f64,
    pub oldest_unaccessed_days: f64,
    pub issues: Vec<String>,
    pub recommendations: Vec<String>,
    /// What helps against the issues.
    #[serde(skip)]
    pub remedies: Vec<Remedy>,
}

#[derive(Clone, Debug, Serialize)]
pub struct GraphExploreResult {
    pub center: GraphEntity,
    pub entities: Vec<GraphEntity>,
    pub edges: Vec<GraphEdge>,
    pub depth_reached: usize,
    /// First hop from the seed, for display (IMP-11, MEM-25).
    pub entity_depths: BTreeMap<i64, usize>,
    /// Hub-damped Personalized PageRank (IMP-11, MEM-25).
    pub activation_scores: BTreeMap<i64, f64>,
}

/// The size of the graph channel (IMP-11, MEM-08, MEM-25, MEM-26): canonical entities, which have no cap and are not C_addr.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct GraphCapStatus {
    pub entity_count: i64,
    pub channel_size: i64,
    /// Always 0, like the next two: the page still shows the fields of the old cap.
    pub max_entities: i64,
    pub cap_utilization: f64,
    pub at_cap: bool,
    pub is_capacity: bool,
    pub max_depth: f64,
    pub depth_decay_gamma: f64,
    pub ppr_alpha: f64,
    pub ppr_epsilon: f64,
    pub edges: i64,
    pub entity_types: IndexMap<String, i64>,
}

/// Everything in the brain except what is derived from it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryExport {
    pub version: String,
    pub exported_at: String,
    pub sessions: Vec<BrainSession>,
    pub semantic: Vec<SemanticMemory>,
    pub episodic: Vec<EpisodicMemory>,
    pub associations: Vec<MemoryAssociation>,
    pub entities: Vec<GraphEntity>,
    pub edges: Vec<GraphEdge>,
    pub patterns: Vec<LearningPattern>,
    pub procedures: Vec<ProceduralMemory>,
    pub tags: Vec<MemoryTag>,
    pub collections: Vec<MemoryCollection>,
    pub collection_items: Vec<CollectionItem>,
    pub audit_log: Vec<AuditLogEntry>,
    pub session_topics: Vec<SessionTopic>,
    pub tasks: Vec<BrainTask>,
    pub config: IndexMap<String, String>,
}
