// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Memory Brain answers about itself: the rows, counts and measures that the Memory page shows.

use crate::checkpoint::{data, snake_data};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use super::core::InjectedMemory;

macro_rules! words {
    ($($(#[$meta:meta])* pub enum $name:ident { $($(#[$variant_meta:meta])* $variant:ident),* $(,)? })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($(#[$variant_meta])* $variant),* }
    )*};
}

words! {
    /// How much of a memory the prompt gets: a colder one is compressed more.
    pub enum MemoryTier { #[default] Active, Hot, Warm, Cold, Frozen }
    pub enum HealthLevel { #[default] Healthy, Degraded, Critical }
    pub enum Trend { Improving, #[default] Stable, Degrading, Growing, Shrinking, Accelerating }
    /// The phases of the memory cycle, in their order.
    pub enum BrainPhase { #[default] SensoryInput, Encoding, WorkingMemory, Consolidation, LongTermStorage, Retrieval, SleepConsolidation, OutputGeneration }
    /// Whether a level holds what a model call reads (`Buffer`) or what stays on disk (`Store`).
    pub enum LevelRole { #[default] Buffer, Store }
    pub enum LevelLifetime { #[default] Turn, Call, Session, Stored }
}

impl MemoryTier {
    pub const ALL: [Self; 5] = [Self::Active, Self::Hot, Self::Warm, Self::Cold, Self::Frozen];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Hot => "hot",
            Self::Warm => "warm",
            Self::Cold => "cold",
            Self::Frozen => "frozen",
        }
    }
}

impl BrainPhase {
    pub const ALL: [Self; 8] = [
        Self::SensoryInput,
        Self::Encoding,
        Self::WorkingMemory,
        Self::Consolidation,
        Self::LongTermStorage,
        Self::Retrieval,
        Self::SleepConsolidation,
        Self::OutputGeneration,
    ];
}

/// A value of the memory's configuration (`brain/getConfig`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConfigValue {
    Bool(bool),
    Number(f64),
    Text(String),
}

data! {
    /// `brain/dashboard`. A part is unset when it could not be computed.
    pub struct BrainDashboard {
        pub stats: Option<MemoryTotals>,
        pub health: Option<MemoryHealth>,
        pub last_inject: Option<LastInject>,
        pub graph_stats: Option<MemoryGraphStats>,
        pub sessions: Option<Vec<MemorySession>>,
        pub health_score: Option<MemoryHealthScore>,
        pub consolidation: Option<ConsolidationHistory>,
    }

    pub struct EntityList { pub entities: Vec<MemoryEntity>, pub total: u32 }
    pub struct BrainConfig { pub config: IndexMap<String, ConfigValue> }
    pub struct ExploredGraph { pub result: Option<GraphExploration> }
    pub struct ConsolidatedMemories { pub result: Option<Consolidated> }
    pub struct FoundBacklogs { pub result: BacklogMatches }
    pub struct ReviewsDue { pub items: Vec<ReviewDue>, pub count: u32 }
}

snake_data! {
    /// The memories that the last prompt got.
    pub struct LastInject { pub at: Option<String>, pub turn_id: Option<String>, pub session_id: Option<String>, pub items: Vec<InjectedMemory> }

    pub struct MemoryTotals {
        pub total_sessions: u64,
        pub total_episodic: u64,
        pub total_semantic: u64,
        pub total_associations: u64,
        pub total_entities: u64,
        pub total_edges: u64,
        pub total_patterns: u64,
        pub total_procedures: u64,
        pub total_tags: u64,
        pub total_collections: u64,
        /// By [`MemoryTier`].
        pub tier_counts: IndexMap<String, u64>,
        pub category_counts: IndexMap<String, u64>,
        pub entity_type_counts: IndexMap<String, u64>,
        pub oldest_memory: Option<String>,
        pub newest_memory: Option<String>,
        pub db_size_bytes: u64,
    }

    pub struct MemoryHealth {
        pub status: HealthLevel,
        pub db_size_bytes: u64,
        pub total_memories: u64,
        pub fragmentation_ratio: f64,
        pub oldest_unaccessed_days: f64,
        pub issues: Vec<String>,
        pub recommendations: Vec<String>,
    }

    /// `overall`: 0 to 1. `grade`: A to F.
    pub struct MemoryHealthScore { pub overall: f64, pub dimensions: IndexMap<String, f64>, pub weights: IndexMap<String, f64>, pub grade: Option<String> }

    pub struct MemoryGraphStats {
        pub total_entities: u64,
        pub total_edges: u64,
        pub entity_types: IndexMap<String, u64>,
        pub max_entities: Option<u64>,
        pub channel_size: Option<u64>,
        pub cap_utilization: Option<f64>,
        pub at_cap: bool,
        pub is_capacity: bool,
        pub max_depth: Option<u32>,
        pub depth_decay_gamma: Option<f64>,
        pub ppr_alpha: Option<f64>,
        pub ppr_epsilon: Option<f64>,
    }

    pub struct ConsolidationHistory {
        pub total_runs: u64,
        pub last_run_at: Option<String>,
        pub last_duration_ms: f64,
        pub avg_duration_ms: f64,
        pub total_promoted: u64,
        pub total_demoted: u64,
        pub total_pruned: u64,
        pub total_distilled: u64,
        pub total_replayed: u64,
        pub total_compressed: u64,
        pub scheduler_active: bool,
        pub scheduler_interval_hours: f64,
        pub next_scheduled_at: Option<String>,
        /// What the last sleep did, by step (IMP-06).
        pub last_sub_phases: Option<IndexMap<String, u64>>,
        pub cycle_history: Vec<ConsolidationRun>,
    }
    pub struct ConsolidationRun { pub timestamp: String, pub duration_ms: f64, pub promoted: u64, pub demoted: u64, pub pruned: u64 }

    pub struct MemorySession {
        pub id: String,
        pub title: String,
        pub workspace_directory: Option<String>,
        pub project_id: Option<String>,
        pub created_at: Option<String>,
        pub updated_at: Option<String>,
        pub message_count: Option<u64>,
        pub summary: Option<String>,
        pub is_active: bool,
    }

    /// A lasting memory. `category` is open: `fact`, `decision`, `workflow` and what the agent makes up.
    pub struct MemoryRow {
        pub id: i64,
        pub category: Option<String>,
        pub title: String,
        pub content: String,
        pub keywords: Option<String>,
        pub importance_score: Option<f64>,
        pub retrieval_count: Option<u64>,
        pub tier: Option<MemoryTier>,
        pub created_at: Option<String>,
        pub last_accessed_at: Option<String>,
        pub source_session_id: Option<String>,
        pub pinned: bool,
    }

    /// A message or an event of a session.
    pub struct MemoryTurn {
        pub id: i64,
        pub session_id: Option<String>,
        #[serde(rename = "type")]
        pub kind: Option<String>,
        pub role: Option<String>,
        pub content: String,
        pub token_count: Option<u64>,
        pub tier: Option<MemoryTier>,
        pub created_at: Option<String>,
    }

    pub struct MemoryTopic { pub topic: String }

    pub struct SessionHistory {
        pub session: Option<MemorySession>,
        pub episodic: Vec<MemoryTurn>,
        pub semantic: Vec<MemoryRow>,
        pub topics: Vec<MemoryTopic>,
        pub token_estimate: Option<u64>,
        pub message_count: Option<u64>,
    }

    pub struct BacklogMatches { pub semantic: Vec<MemoryRow>, pub episodic: Vec<MemoryTurn>, pub sessions_searched: u64, pub total_matches: u64 }

    pub struct MemoryEntity {
        pub id: i64,
        pub name: String,
        /// Open, for example `file`, `library` or `concept`.
        pub entity_type: String,
        pub description: Option<String>,
        pub mention_count: u64,
        pub edge_count: Option<u64>,
    }

    pub struct MemoryEdge { pub id: i64, pub source_entity_id: i64, pub target_entity_id: i64, pub relationship: String, pub weight: Option<f64> }

    /// The surroundings of an entity in the graph.
    pub struct GraphExploration {
        pub center: Option<MemoryEntity>,
        pub entities: Vec<MemoryEntity>,
        pub edges: Vec<MemoryEdge>,
        pub depth_reached: Option<u32>,
        /// Hops from the center, by entity id.
        pub entity_depths: IndexMap<i64, u32>,
        pub activation_scores: IndexMap<i64, f64>,
    }

    pub struct Consolidated { pub promoted: u64, pub demoted: u64, pub pruned: u64, pub merged: Option<u64>, pub summaries_created: u64 }

    /// A repair. `impact`: 0 to 1.
    pub struct HealOutcome { pub action: String, pub success: bool, pub duration_ms: f64, pub details: String, pub impact: f64 }

    pub struct FinishedPhase { pub phase: BrainPhase, pub at: Option<String> }

    /// Where the memory cycle is, and whether its rules hold.
    pub struct MemoryCycle {
        pub active_phase: Option<BrainPhase>,
        pub last_completed: Option<FinishedPhase>,
        pub phase_counts: IndexMap<BrainPhase, u64>,
        pub cycle_invariant_met: bool,
        pub budget_invariant_met: bool,
        pub reachability_invariant_met: bool,
        pub losslessness_invariant_met: bool,
        pub freshness_invariant_met: bool,
        pub erasure_invariant_met: bool,
        pub background_sleep_active: bool,
    }

    /// A memory that will be forgotten unless it is used again.
    pub struct ReviewDue {
        pub memory_id: i64,
        pub category: Option<String>,
        pub title: String,
        pub importance_score: Option<f64>,
        pub retrieval_count: Option<u64>,
        pub last_accessed_at: Option<String>,
        /// 0 to 1.
        pub current_retention: Option<f64>,
        pub strength: Option<f64>,
        pub next_optimal_review: Option<String>,
        pub days_until_review: Option<f64>,
        pub overdue: bool,
    }

    /// `config`: the knobs of the forgetting curve.
    pub struct RetentionStats { pub config: IndexMap<String, f64>, pub review_due_count: u64, pub avg_retention: f64 }

    pub struct MemoryLevel {
        /// `M0` to `M5`.
        pub id: String,
        pub name: String,
        pub tokens: f64,
        pub ratio: Option<f64>,
        pub effective_tokens: Option<f64>,
        pub role: Option<LevelRole>,
        /// It counts as addressable memory.
        pub in_c_addr: Option<bool>,
        pub lifetime: Option<LevelLifetime>,
    }

    /// The sizes of the memory in tokens, and how well retrieval keeps up (MEM-07, MEM-10, MEM-41, MEM-42).
    pub struct EffectiveContext {
        /// What is stored and can be found again.
        pub c_addr: f64,
        /// What the last model call got.
        pub c_use: Option<f64>,
        /// The window of the routed model.
        pub w: Option<f64>,
        pub w_out: Option<f64>,
        pub routed_model: Option<String>,
        pub rec_rolling: Option<f64>,
        /// Days until a stored answer is found in 85 % of the cases only.
        pub h_0_85: Option<f64>,
        pub sigma: Option<f64>,
        /// `Some(None)`: measured, but it does not apply to a flat index.
        #[serde(with = "serde_with::rust::double_option")]
        pub epsilon_b: Option<Option<f64>>,
        pub epsilon_b_note: Option<String>,
        pub epsilon_s: Option<f64>,
        pub epsilon_omega: Option<f64>,
        pub rec_w: Option<f64>,
        pub theorem_held: Option<bool>,
        pub last_context_max_tokens: Option<f64>,
        /// 0 to 1.
        pub window_utilization: Option<f64>,
        /// By [`MemoryTier`].
        pub tier_tokens: IndexMap<String, f64>,
        pub memory_levels: Vec<MemoryLevel>,
        pub working_memory_tokens: Option<f64>,
        pub working_memory_budget: Option<f64>,
        pub sensory_buffer_tokens: Option<f64>,
        pub graph_entity_count: Option<u64>,
        pub graph_channel_size: Option<u64>,
        pub graph_max_depth: Option<u32>,
        pub graph_ppr_alpha: Option<f64>,
        pub graph_ppr_epsilon: Option<f64>,
        pub compression_ratios: IndexMap<String, f64>,
        pub memory_tokens_saved: Option<f64>,
    }

    pub struct MetricsSnapshot {
        pub avg_response_ms: f64,
        /// 0 to 1.
        pub success_rate: f64,
        pub memory_count: u64,
        pub c_addr: Option<f64>,
        pub c_use: Option<f64>,
        pub memory_tokens_saved: Option<f64>,
    }

    /// `snapshots`: newest first.
    pub struct MetricsTrend {
        pub snapshots: Vec<MetricsSnapshot>,
        pub period_hours: Option<f64>,
        pub avg_response_trend: Option<Trend>,
        pub success_rate_trend: Option<Trend>,
        pub growth_rate_trend: Option<Trend>,
        pub compression_trend: Option<Trend>,
        pub addressable_memory_trend: Option<Trend>,
    }
}
