// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Every tunable of memory, with its default. A row of `brain_config` overrides the default of its key.
//!
//! All numbers are `f64`: people type them on the Memory page and the refit writes them, so a count may have a fraction,
//! as it could in 2.x.

use crate::provenance::Trust;
use crate::types::{MemoryMode, MemoryScope, MemoryTier, SummaryDetail};
use knox_util::js;
use serde::Serialize;

/// A stored ceiling of 2.x, 10M tokens. It is not the window of a model (MEM-27).
pub const CONTEXT_TOKEN_CEILING: u64 = 10_000_000;

/// How the text of a `brain_config` row becomes a value.
trait Setting: Sized {
    fn read(text: &str) -> Option<Self>;
}

impl Setting for bool {
    fn read(text: &str) -> Option<Self> {
        Some(text == "true")
    }
}

impl Setting for f64 {
    /// `Number(text)`. What is no number leaves the default; 2.x put NaN into every formula that read it.
    fn read(text: &str) -> Option<Self> {
        js_number(text)
    }
}

impl Setting for String {
    fn read(text: &str) -> Option<Self> {
        Some(text.into())
    }
}

macro_rules! word_setting {
    ($($name:ident),*) => { $(impl Setting for $name { fn read(text: &str) -> Option<Self> { Self::parse(text) } })* };
}
word_setting!(MemoryMode, MemoryScope, SummaryDetail);

/// `Number(text)`, `None` for NaN.
pub(crate) fn js_number(text: &str) -> Option<f64> {
    let text = js::trim(text);
    if text.is_empty() {
        return Some(0.0);
    }
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|value| value as f64);
    }
    // Rust also reads "inf" and "nan".
    if text.contains(|c: char| c.is_ascii_alphabetic() && !matches!(c, 'e' | 'E')) {
        return None;
    }
    text.parse().ok()
}

macro_rules! memory_config {
    ($($(#[$meta:meta])* $field:ident $(as $key:literal)?: $type:ty = $default:expr;)*) => {
        #[derive(Clone, Debug, PartialEq, Serialize)]
        pub struct MemoryConfig {
            $($(#[$meta])* $(#[serde(rename = $key)])? pub $field: $type,)*
        }

        impl Default for MemoryConfig {
            fn default() -> Self { Self { $($field: $default,)* } }
        }

        impl MemoryConfig {
            /// The names of all settings.
            pub const KEYS: &'static [&'static str] = &[$(memory_config!(@key $field $($key)?)),*];

            /// Applies one `brain_config` row. False when there is no such setting.
            pub fn set(&mut self, key: &str, value: &str) -> bool {
                match key {
                    $(memory_config!(@key $field $($key)?) => {
                        if let Some(value) = Setting::read(value) { self.$field = value; }
                        true
                    })*
                    _ => false,
                }
            }
        }
    };
    (@key $field:ident) => { stringify!($field) };
    (@key $field:ident $key:literal) => { $key };
}

memory_config! {
    auto_extract_enabled: bool = true;
    auto_extract_min_importance: f64 = 0.3;
    consolidation_interval_hours: f64 = 24.0;
    max_episodic_per_session: f64 = 1000.0;
    /// Unused leftover count cap (MEM-15). Tiers come from R / Value, not a 500-hot quota.
    max_hot_memories: f64 = 500.0;
    /// Unused leftover clock (MEM-15). Tiers come from R / Value.
    hot_to_warm_hours: f64 = 24.0;
    /// Unused leftover clock (MEM-15). Tiers come from R / Value.
    warm_to_cold_days: f64 = 7.0;
    /// Unused leftover clock (MEM-15). Tiers come from R / Value.
    cold_prune_days: f64 = 90.0;
    graph_enabled: bool = true;
    learning_enabled: bool = true;
    /// Leftover stored ceiling. Live W is the routed model's window (MEM-27). Do not use this as the inject budget.
    context_max_tokens: f64 = 10_000_000.0;
    /// Leftover stored ceiling alias. Not live W (MEM-27).
    max_context_tokens: f64 = 10_000_000.0;
    /// Share of context_max_tokens reserved for C_goal.
    context_goal_budget_ratio: f64 = 0.1;
    /// How context is assembled: full, summarized (default), or selective.
    memory_mode: MemoryMode = MemoryMode::Summarized;
    /// Calibrated P(helpful) cut-off (θ) after the fused-candidate list (MEM-22).
    retrieval_threshold: f64 = 0.35;
    /// Default top-K returned after fused candidates and the θ cut-off (MEM-22).
    retrieval_top_k: f64 = 50.0;
    /// Expand continuation queries with topic + last substantial turn (REL-01).
    retrieval_continuation_expand: bool = true;
    /// AND content words in FTS5 MATCH instead of OR-all-terms (REL-01). Off (FIX-25): AND up to three words and OR from
    /// four was a cliff where one word more in a question changed which memories were found.
    fts5_use_and_for_content: bool = false;
    /// Jaccard below this vs active topic ⇒ new task (REL-01).
    topic_shift_jaccard: f64 = 0.35;
    /// REL-03 lexical/entity requirement. False = inject more (debug).
    retrieval_require_lexical: bool = true;
    /// REL-06 working-memory mismatch decay per attendTo.
    wm_mismatch_decay: f64 = 0.25;
    /// REL-06 minimum relevance to inject a WM slot.
    wm_inject_min_relevance: f64 = 0.35;
    /// REL-10 session-summary keyword overlap (non-full modes).
    summary_inject_min_overlap: f64 = 0.2;
    /// REL-10 unmatched pinned items kept when none match the query.
    pinned_unmatched_cap: f64 = 2.0;
    /// Unused leftover cap (MEM-25). Graph has no entity capacity.
    graph_max_entities: f64 = 5000.0;
    /// Explore display hop cap. Live retrieve is push-PPR, not BFS depth.
    graph_max_depth: f64 = 3.0;
    /// Scope retrieval to current workspace by default.
    memory_scope: MemoryScope = MemoryScope::Project;
    /// Optional M₁ debounce in milliseconds (MEM-33). 0 = flush only on the turn boundary. Not the theorem lifetime.
    sensory_buffer_ms: f64 = 0.0;
    /// Auto-summarize sessions on close.
    auto_summarize: bool = true;
    /// Message count before auto-summarize triggers.
    summarize_threshold: f64 = 50.0;
    /// Extract facts/concepts after turns (mirrors Knox extract_knowledge).
    enable_knowledge_extraction: bool = true;
    /// NEW-04: the model extractor reads a conversation in one batch once it is idle. False restores a model call after every turn.
    extract_on_idle: bool = true;
    /// Minimum combined turn length (chars) before post-turn extraction runs.
    post_turn_min_chars: f64 = 80.0;

    // Mode limits (multipliers × retrieval_top_k unless noted)
    mode_full_semantic_multiplier: f64 = 1.25;
    mode_full_episodic_multiplier: f64 = 2.0;
    mode_full_min_importance: f64 = 0.0;
    mode_full_episodic_snippet_len: f64 = 400.0;
    mode_summarized_semantic_multiplier: f64 = 0.75;
    mode_summarized_episodic_multiplier: f64 = 0.75;
    mode_summarized_min_importance: f64 = 0.3;
    mode_summarized_episodic_snippet_len: f64 = 150.0;
    mode_selective_semantic_multiplier: f64 = 0.5;
    mode_selective_episodic_multiplier: f64 = 0.25;
    mode_selective_min_importance: f64 = 0.7;
    mode_selective_episodic_snippet_len: f64 = 200.0;
    mode_selective_include_episodic: bool = false;
    mode_selective_include_procedures: bool = false;
    mode_selective_include_patterns: bool = false;

    // Context assembly limits
    context_graph_entity_search: f64 = 10.0;
    context_graph_entity_display: f64 = 5.0;
    context_graph_edge_per_entity: f64 = 3.0;
    context_graph_edge_budget_ratio: f64 = 0.7;
    context_procedure_limit: f64 = 5.0;
    context_pattern_limit: f64 = 3.0;
    context_pinned_limit: f64 = 10.0;
    context_session_summary_min_tokens: f64 = 200.0;
    context_line_truncate_chars: f64 = 300.0;
    context_line_compress_chars: f64 = 200.0;
    context_compress_keep_lines: f64 = 3.0;

    // Token budget ratios (base allocation)
    budget_semantic_ratio: f64 = 0.40;
    budget_episodic_ratio: f64 = 0.25;
    budget_graph_ratio: f64 = 0.15;
    budget_procedures_ratio: f64 = 0.10;
    budget_patterns_ratio: f64 = 0.10;
    budget_min_semantic_ratio: f64 = 0.15;
    budget_min_episodic_ratio: f64 = 0.10;
    budget_min_graph_ratio: f64 = 0.05;
    budget_min_procedures_ratio: f64 = 0.05;
    budget_min_patterns_ratio: f64 = 0.05;
    budget_query_procedural_boost: f64 = 0.10;
    budget_query_graph_boost: f64 = 0.10;
    budget_query_patterns_boost: f64 = 0.08;
    budget_query_episodic_long_boost: f64 = 0.08;
    budget_query_semantic_short_boost: f64 = 0.08;
    budget_query_long_threshold_chars: f64 = 500.0;
    budget_query_short_threshold_chars: f64 = 50.0;

    // Fusion retrieval
    fusion_candidate_multiplier: f64 = 5.0;
    fusion_candidate_min: f64 = 50.0;
    /// Unused leftover BFS γ (MEM-25). Live graph score is hub-damped PPR.
    graph_depth_decay_gamma: f64 = 0.7;
    /// Unused leftover additive graph boost (MEM-25). S_graph is max π.
    graph_memory_boost_factor: f64 = 0.3;
    graph_entity_search_limit: f64 = 5.0;
    graph_neighbor_limit: f64 = 10.0;
    graph_neighbor_memory_limit: f64 = 5.0;
    recency_decay_lambda: f64 = 0.004125;
    fusion_conversational_min_chars: f64 = 200.0;
    fusion_factual_max_chars: f64 = 80.0;
    fusion_default_fts5: f64 = 0.35;
    fusion_default_trigram: f64 = 0.15;
    fusion_default_graph: f64 = 0.20;
    fusion_default_recency: f64 = 0.15;
    fusion_default_importance: f64 = 0.15;
    fusion_factual_fts5: f64 = 0.50;
    fusion_factual_trigram: f64 = 0.10;
    fusion_factual_graph: f64 = 0.20;
    fusion_factual_recency: f64 = 0.10;
    fusion_factual_importance: f64 = 0.10;
    fusion_conversational_fts5: f64 = 0.40;
    fusion_conversational_trigram: f64 = 0.10;
    fusion_conversational_graph: f64 = 0.15;
    fusion_conversational_recency: f64 = 0.15;
    fusion_conversational_importance: f64 = 0.20;
    fusion_procedural_fts5: f64 = 0.30;
    fusion_procedural_trigram: f64 = 0.20;
    fusion_procedural_graph: f64 = 0.25;
    fusion_procedural_recency: f64 = 0.10;
    fusion_procedural_importance: f64 = 0.15;
    fusion_code_fts5: f64 = 0.25;
    fusion_code_trigram: f64 = 0.30;
    fusion_code_graph: f64 = 0.15;
    fusion_code_recency: f64 = 0.15;
    fusion_code_importance: f64 = 0.15;
    fusion_continuation_fts5: f64 = 0.35;
    fusion_continuation_trigram: f64 = 0.10;
    fusion_continuation_graph: f64 = 0.10;
    fusion_continuation_recency: f64 = 0.30;
    fusion_continuation_importance: f64 = 0.15;
    /// Rule-based synonym/concept expansion for fusion (no ML).
    enable_enhanced_semantic: bool = true;

    // Leftover rᵢ knobs (hidden). Not C_addr. IMP-04 asserts raw |M₃|+|M₄|+|M₅|.
    compression_ratio_active: f64 = 1.0;
    compression_ratio_hot: f64 = 0.5;
    compression_ratio_warm: f64 = 0.2;
    compression_ratio_cold: f64 = 0.1;
    compression_ratio_frozen: f64 = 0.05;

    // Working memory (M₂)
    /// UX scratchpad slot count for this call. Not W_mem.
    working_memory_max_slots: f64 = 7.0;
    /// M₂ scratchpad token cap. 0 = derive from live W × ratio. Not W_mem (inject budget) and not a 30K theorem spec (MEM-33).
    working_memory_token_budget: f64 = 0.0;
    working_memory_token_ratio: f64 = 0.125;
    working_memory_decay_rate: f64 = 0.001;
    /// Optional leftover eviction clock in seconds (MEM-33). 0 = session/call lifetime (no wall-clock TTL). Not a 30s spec.
    working_memory_ttl_seconds: f64 = 0.0;

    // Task difficulty routing (IMP-17)
    /// Model ID for easy sub-tasks (empty = use current model).
    easy_model: String = String::new();
    /// Model ID for medium sub-tasks.
    medium_model: String = String::new();
    /// Model ID for hard sub-tasks.
    hard_model: String = String::new();
    /// Max outer iterations for local autonomous loop. 0 = unlimited (stop with Cancel).
    autonomous_max_iterations: f64 = 0.0;

    // Revised theorem parameters (MEM-02). forgetting_F / forgetting_c (MEM-12), FSRS a/b/g (MEM-14), and κ / θ_arch (MEM-13) are live.
    /// Power-law F in R(t,S)=(1+F·t/S)^(-c). Theorem default 19/81.
    forgetting_f as "forgetting_F": f64 = 19.0 / 81.0;
    /// Power-law exponent c. Theorem default 0.5.
    forgetting_c: f64 = 0.5;
    /// FSRS stability-gain a (e^1.5).
    fsrs_a: f64 = 4.4816890703380645;
    /// FSRS saturation exponent b.
    fsrs_b: f64 = 0.2;
    /// FSRS spacing gain g.
    fsrs_g: f64 = 1.0;
    /// Utility prior strength κ in U=(h+κ I₀)/(h+u+κ).
    utility_kappa: f64 = 5.0;
    /// Archive when Value < θ_arch (do not DELETE).
    archive_value_threshold: f64 = 0.05;
    /// Reciprocal Rank Fusion k₀ (live in MEM-20).
    rrf_k0: f64 = 60.0;
    /// Prior modulation η_U on U (live in MEM-21).
    eta_utility: f64 = 0.5;
    /// Prior modulation η_R on retrievability R (live in MEM-21).
    eta_retrievability: f64 = 0.3;
    /// Summary-tree branching factor b.
    tree_branching_b: f64 = 8.0;
    /// Summary-tree beam width B.
    tree_beam_b as "tree_beam_B": f64 = 4.0;
    /// Submodular coverage weight λ. Live in MEM-29.
    coverage_lambda: f64 = 0.5;
    /// Local C_mem cap (tokens). Live in MEM-28 when the W remainder is larger.
    w_mem_tokens: f64 = 4096.0;
    /// Fused candidates before the calibrated θ cut-off (MEM-22).
    fusion_candidate_cutoff: f64 = 50.0;
    /// Fitted P(helpful | injected) from `brain_attribution` (MEM-18). Sleep copies this into live `retrieval_threshold` (MEM-22).
    calibrated_theta: f64 = 0.35;
    /// RRF channel weight — lexical (BM25 + trigram + synonyms).
    w_lexical: f64 = 1.0;
    /// RRF channel weight — ripgrep.
    w_ripgrep: f64 = 1.0;
    /// PPR restart α. Theorem default 0.15 (MEM-25).
    ppr_alpha: f64 = 0.15;
    /// Push-PPR residual tolerance ε. Cost is O(1/(αε)).
    ppr_epsilon: f64 = 1e-4;
    /// RRF channel weight — graph PPR.
    w_graph: f64 = 0.3;
    /// RRF channel weight — summary tree.
    w_tree: f64 = 0.3;

    // Theorem parameter block v2 (MEM-45). Declared only; behavior is wired by MEM-47 … MEM-75.
    /// S_max: stability cap in days (ten years).
    stability_max_days: f64 = 3650.0;
    /// S_min: floor after a harmful update, in days.
    stability_min_days: f64 = 0.1;
    /// ρ_max: one use can multiply S by at most this factor.
    stability_gain_cap: f64 = 10.0;
    /// Difficulty reversion toward D₀ after every update: D ← (1−r) D + r D₀.
    difficulty_reversion: f64 = 0.05;
    /// Difficulty drop on a helpful use: D ← max(1, D − step).
    difficulty_helpful_step: f64 = 0.5;
    /// D₀: the difficulty D reverts toward (MEM-62 refits it).
    difficulty_initial: f64 = 5.0;
    /// ω: fractional unhelpful evidence for an injected-but-uncited memory.
    utility_omega: f64 = 0.1;
    /// Share of calls that replace U(m) with a Thompson draw.
    explore_rate: f64 = 0.05;
    /// Share of successful turns that get an ablation probe.
    ablation_rate: f64 = 0.02;
    /// MEM-59: ablation probes cost an extra LLM call, so they are opt-in.
    ablation_enabled: bool = false;
    /// MEM-59: hard cap on probes per UTC day (regeneration cost budget).
    ablation_daily_budget: f64 = 10.0;
    /// Logged injections a scope needs before its own isotonic fit is used.
    calibration_min_injections: f64 = 200.0;
    /// Cut-off before any fit exists: top-k by score.
    calibration_fallback_top_k: f64 = 20.0;
    /// W_mem^min absolute floor in tokens. Floor is min(this, W × fraction).
    w_mem_floor_tokens: f64 = 1024.0;
    /// W_mem^min as a fraction of W.
    w_mem_floor_fraction: f64 = 0.125;
    /// Tokenizer drift safety margin on every counted size.
    tokenizer_margin: f64 = 0.05;
    /// Trust order of provenance. Only the order matters; never a fusion score term.
    trust_user: f64 = 1.0;
    trust_assistant: f64 = 0.7;
    trust_tool: f64 = 0.4;
    trust_external: f64 = 0.2;
    /// Active tier = memories of sessions touched within this many minutes.
    consolidate_active_session_minutes: f64 = 30.0;
    /// Hard time limit for the ripgrep channel.
    ripgrep_timeout_ms: f64 = 200.0;
    /// Reserved candidate slots for tree-routed leaves. 0 = derive B·b.
    tree_reserved_slots: f64 = 0.0;
    /// MinHash permutations per leaf signature.
    minhash_permutations: f64 = 128.0;
    /// MinHash shingle size (tokens).
    minhash_shingle: f64 = 3.0;

    // Leftover Ebbinghaus knobs (live R is power-law F/c + category S₀)
    /// Leftover S₀ for memoryStrength. Live S is stored stability / FSRS.
    ebbinghaus_base_strength: f64 = 1.0;
    /// Leftover exponential λ. Live R uses forgetting_F / forgetting_c.
    ebbinghaus_lambda: f64 = 0.03;
    /// Prune threshold θ_prune — memories below this retention are candidates for removal.
    ebbinghaus_prune_threshold: f64 = 0.1;
    /// Review threshold — spaced repetition surfaces memories below this retention.
    ebbinghaus_review_threshold: f64 = 0.5;
    /// α — access strengthening factor in I(m,t) = I₀·R(t)·(1+α·access_count).
    ebbinghaus_strengthening_alpha: f64 = 0.1;
    /// β — strength gain per access in S_new = S_old + β.
    ebbinghaus_repetition_beta: f64 = 0.1;
    /// Salience contribution to S(m).
    ebbinghaus_salience_weight: f64 = 0.5;
    /// Importance contribution to S(m).
    ebbinghaus_importance_weight: f64 = 0.3;

    // IDE integration timeouts
    memory_build_timeout_ms: f64 = 5000.0;
    memory_track_session_timeout_ms: f64 = 1500.0;

    // LLM-enhanced features
    llm_entity_extraction_enabled: bool = true;
    llm_summarization_enabled: bool = true;
    llm_importance_scoring_enabled: bool = true;
    llm_post_action_memory_enabled: bool = true;

    // Rate limiting for LLM memory calls
    llm_calls_per_hour_limit: f64 = 60.0;
    llm_tokens_per_hour_limit: f64 = 500000.0;

    // User preferences
    preferred_summary_detail: SummaryDetail = SummaryDetail::Detailed;
    auto_checkpoint_interval: f64 = 5.0;
    /// Cap on `brain.sqlite` (+ WAL) in bytes. `0` disables. Env `KNOX_BRAIN_MAX_BYTES` overrides.
    max_bytes: f64 = 1_073_741_824.0;
}

/// The settings that sleep refits from outcomes (MEM-62), within guard rails.
pub const REFIT_KEYS: [&str; 16] = [
    "w_mem_tokens",
    "forgetting_F",
    "forgetting_c",
    "fsrs_a",
    "fsrs_b",
    "fsrs_g",
    "difficulty_initial",
    "utility_omega",
    "w_lexical",
    "w_ripgrep",
    "w_graph",
    "w_tree",
    "eta_utility",
    "eta_retrievability",
    "retrieval_threshold",
    "coverage_lambda",
];

/// What one mode puts into a context.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModeSettings {
    pub semantic_limit: usize,
    pub episodic_limit: usize,
    pub min_importance: f64,
    pub include_episodic: bool,
    pub include_procedures: bool,
    pub include_patterns: bool,
    pub episodic_snippet_len: usize,
    pub prefer_summaries: bool,
}

impl MemoryConfig {
    pub fn mode_settings(&self, mode: MemoryMode) -> ModeSettings {
        let limit = |multiplier: f64| (self.retrieval_top_k * multiplier).ceil() as usize;
        match mode {
            MemoryMode::Full => ModeSettings {
                semantic_limit: limit(self.mode_full_semantic_multiplier),
                episodic_limit: limit(self.mode_full_episodic_multiplier),
                min_importance: self.mode_full_min_importance,
                include_episodic: true,
                include_procedures: true,
                include_patterns: true,
                episodic_snippet_len: self.mode_full_episodic_snippet_len as usize,
                prefer_summaries: false,
            },
            MemoryMode::Selective => ModeSettings {
                semantic_limit: limit(self.mode_selective_semantic_multiplier),
                episodic_limit: limit(self.mode_selective_episodic_multiplier),
                min_importance: self.mode_selective_min_importance,
                include_episodic: self.mode_selective_include_episodic,
                include_procedures: self.mode_selective_include_procedures,
                include_patterns: self.mode_selective_include_patterns,
                episodic_snippet_len: self.mode_selective_episodic_snippet_len as usize,
                prefer_summaries: false,
            },
            MemoryMode::Summarized => ModeSettings {
                semantic_limit: limit(self.mode_summarized_semantic_multiplier),
                episodic_limit: limit(self.mode_summarized_episodic_multiplier),
                min_importance: self.mode_summarized_min_importance,
                include_episodic: true,
                include_procedures: true,
                include_patterns: true,
                episodic_snippet_len: self.mode_summarized_episodic_snippet_len as usize,
                prefer_summaries: true,
            },
        }
    }

    pub const fn trust(&self) -> Trust {
        Trust { user: self.trust_user, assistant: self.trust_assistant, tool: self.trust_tool, external: self.trust_external }
    }

    /// Restart α and residual ε of the graph walk; a value outside (0, 1) reads as the default.
    pub fn ppr(&self) -> (f64, f64) {
        let inside = |value: f64, default: f64| if value > 0.0 && value < 1.0 { value } else { default };
        (inside(self.ppr_alpha, 0.15), inside(self.ppr_epsilon, 1e-4))
    }

    /// The displayed compression of a tier, 0.01 to 1. Old configs stored a divisor (2 for one half). It is not the size of
    /// addressable memory, which is never divided by it (MEM-11).
    pub fn compression_ratio(&self, tier: MemoryTier) -> f64 {
        let value = match tier {
            MemoryTier::Active => self.compression_ratio_active,
            MemoryTier::Hot => self.compression_ratio_hot,
            MemoryTier::Warm => self.compression_ratio_warm,
            MemoryTier::Cold => self.compression_ratio_cold,
            MemoryTier::Frozen => self.compression_ratio_frozen,
        };
        if value > 1.0 { 1.0 / value } else { value.max(0.01) }
    }

    /// Tokens of working memory: the configured number, else its share of the window `w`.
    pub fn working_memory_budget(&self, w: u64) -> u64 {
        let budget = self.working_memory_token_budget;
        if budget > 0.0 { budget as u64 } else { ((w as f64 * self.working_memory_token_ratio) as u64).max(1) }
    }

    /// Seconds an item stays in working memory; `None` for as long as there is room.
    pub fn working_memory_ttl(&self) -> Option<f64> {
        Some(self.working_memory_ttl_seconds).filter(|seconds| seconds.is_finite() && *seconds > 0.0)
    }

    /// The most memory one call may carry (MEM-28), in tokens. `KNOX_MEMORY_INJECT_CAP` wins from 500 on.
    pub fn inject_cap(&self) -> u64 {
        self.inject_cap_with(std::env::var("KNOX_MEMORY_INJECT_CAP").ok().as_deref())
    }

    fn inject_cap_with(&self, env: Option<&str>) -> u64 {
        let usable = |value: &f64| value.is_finite();
        if let Some(cap) = env.and_then(js_number).filter(usable).filter(|cap| *cap >= 500.0) {
            return cap as u64;
        }
        if self.w_mem_tokens.is_finite() && self.w_mem_tokens > 0.0 { self.w_mem_tokens as u64 } else { 4096 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_overlay_the_defaults() {
        let mut config = MemoryConfig::default();
        for (key, value) in [("retrieval_top_k", "12"), ("graph_enabled", "false"), ("memory_mode", "full"), ("tree_beam_B", "6"), ("forgetting_F", "0.3")] {
            assert!(config.set(key, value), "{key}");
        }
        assert!(!config.set("org_lessons_seen", "x"));
        assert_eq!((config.retrieval_top_k, config.graph_enabled, config.memory_mode), (12.0, false, MemoryMode::Full));
        assert_eq!((config.tree_beam_b, config.forgetting_f), (6.0, 0.3));
        // What is no value of the setting leaves it as it was.
        config.set("retrieval_top_k", "many");
        config.set("memory_mode", "loud");
        assert_eq!((config.retrieval_top_k, config.memory_mode), (12.0, MemoryMode::Full));
    }

    #[test]
    fn same_settings_and_defaults_as_typescript() {
        let expected: serde_json::Map<String, serde_json::Value> = crate::testing::fixture("config-defaults.json");
        let ours: serde_json::Value = serde_json::from_str(&js::stringify(&MemoryConfig::default()).unwrap()).unwrap();
        assert_eq!(ours, serde_json::Value::Object(expected.clone()));
        assert_eq!(expected.keys().map(String::as_str).collect::<std::collections::BTreeSet<_>>(), MemoryConfig::KEYS.iter().copied().collect());
        assert!(REFIT_KEYS.iter().all(|key| MemoryConfig::KEYS.contains(key)));
    }

    #[test]
    fn numbers_read_as_javascript_reads_them() {
        for (text, value) in [("", Some(0.0)), (" 1.5 ", Some(1.5)), ("1e3", Some(1000.0)), ("0x10", Some(16.0)), ("abc", None), ("inf", None), ("nan", None)] {
            assert_eq!(js_number(text), value, "{text}");
        }
    }

    #[test]
    fn derived_settings() {
        let mut config = MemoryConfig::default();
        assert_eq!((config.inject_cap_with(None), config.inject_cap_with(Some("900.7")), config.inject_cap_with(Some("200"))), (4096, 900, 4096));
        (config.ppr_alpha, config.ppr_epsilon) = (1.0, 0.0);
        assert_eq!(config.ppr(), (0.15, 1e-4));
        config.compression_ratio_warm = 4.0;
        config.compression_ratio_cold = 0.0;
        assert_eq!((config.compression_ratio(MemoryTier::Warm), config.compression_ratio(MemoryTier::Cold)), (0.25, 0.01));
        assert_eq!(config.trust(), Trust::default());
        (config.working_memory_token_budget, config.working_memory_token_ratio, config.working_memory_ttl_seconds) = (0.0, 0.25, 0.0);
        assert_eq!((config.working_memory_budget(1000), config.working_memory_budget(0), config.working_memory_ttl()), (250, 1, None));
        (config.working_memory_token_budget, config.working_memory_ttl_seconds) = (77.9, 2.5);
        assert_eq!((config.working_memory_budget(1000), config.working_memory_ttl()), (77, Some(2.5)));
        let full = config.mode_settings(MemoryMode::Full);
        let selective = config.mode_settings(MemoryMode::Selective);
        assert!(full.semantic_limit > selective.semantic_limit && !full.prefer_summaries);
        assert!(config.mode_settings(MemoryMode::Summarized).prefer_summaries);
    }
}
