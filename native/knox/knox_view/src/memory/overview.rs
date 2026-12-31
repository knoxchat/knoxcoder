// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The cards of the Overview tab, with their numbers as text and their bars as shares from 0 to 1.

use std::cmp::Reverse;

use indexmap::IndexMap;
use knox_types::protocol::brain::*;
use knox_types::protocol::core::InjectedMemory;
use knox_util::js;

use super::browse::injection_reason;
use super::format::{self, AMBER, RED, SLATE, TEAL, count, grouped, health_grade, health_score, percent, tier_color, tier_key, time_ago, whole_percent};
use crate::state::memory::MemoryState;
use crate::text::Text;

/// Memories and sessions that a card names.
const NAMED_MEMORIES: usize = 8;
const NAMED_SESSIONS: usize = 5;
/// So that a small level still has a bar.
const MIN_SHARE: f64 = 0.025;

#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    /// 0 to 1.
    pub share: f64,
    pub color: u32,
}

/// `icon`: a Lucide icon.
#[derive(Clone, Debug, PartialEq)]
pub struct Stat {
    pub icon: &'static str,
    pub label_key: &'static str,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Overview {
    pub health: Health,
    pub context: Option<ContextCard>,
    pub stats: Vec<Stat>,
    pub injected: Vec<Injected>,
    pub reviews: Option<Reviews>,
    pub cycle: Option<Cycle>,
    /// Empty without a graph.
    pub graph: Vec<Stat>,
    pub trends: Option<Trends>,
    pub tiers: Vec<TierBar>,
    pub categories: Vec<Counted>,
    pub entity_types: Vec<Counted>,
    pub issues: Vec<String>,
    pub recommendations: Vec<String>,
    pub sessions: Vec<RecentSession>,
    pub consolidation: Option<Consolidation>,
    pub oldest: Text,
    pub newest: Text,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Health {
    pub level: HealthLevel,
    pub label_key: &'static str,
    pub color: u32,
    pub grade: String,
    /// The score, or how many memories there are.
    pub summary: Text,
}

/// What is stored, and how much of it the last model call got (MEM-10, MEM-41, MEM-42).
#[derive(Clone, Debug, PartialEq)]
pub struct ContextCard {
    pub stored: String,
    pub used: String,
    pub window: Option<String>,
    /// The used part of the window, and as text.
    pub usage: Option<(Bar, String)>,
    pub measures: Vec<(&'static str, String)>,
    pub stores: Option<Levels>,
    pub buffers: Option<Levels>,
    /// The tokens by tier, coldest last, with the total.
    pub ages: Option<(Text, Vec<AgeShare>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Levels {
    pub total: Text,
    pub rows: Vec<Level>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    pub id: String,
    pub name: String,
    pub lifetime_key: Option<&'static str>,
    pub tokens: Text,
    /// The part of the largest store.
    pub bar: Option<Bar>,
    /// The part of the working memory's budget, and as text.
    pub budget: Option<(Bar, Text)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AgeShare {
    pub label_key: &'static str,
    pub bar: Bar,
    pub tokens: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Injected {
    pub title: Text,
    pub reason: Text,
}

/// Spaced repetition: what will be forgotten soon.
#[derive(Clone, Debug, PartialEq)]
pub struct Reviews {
    pub due: String,
    pub retention: String,
    pub rows: Vec<Review>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Review {
    pub is_overdue: bool,
    pub category: Option<String>,
    pub title: String,
    /// `R=42%`
    pub retention: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cycle {
    pub status_key: &'static str,
    /// `memoryCycleSleepActive` is shown.
    pub is_sleeping: bool,
    /// The rules of the cycle, and whether each holds.
    pub invariants: [(&'static str, bool); 5],
    pub phases: Vec<Phase>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Phase {
    /// From 1.
    pub number: usize,
    pub label_key: &'static str,
    pub is_active: bool,
    pub is_last: bool,
    /// How often it ran.
    pub count: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Trends {
    /// Empty before the first snapshot.
    pub cells: Vec<TrendCell>,
    pub period: Option<Text>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrendCell {
    pub label_key: &'static str,
    pub trend_key: &'static str,
    pub color: u32,
    /// The newest value.
    pub detail: Option<Text>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TierBar {
    pub label_key: &'static str,
    pub bar: Bar,
    /// `3 (12.5%)`
    pub count: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Counted {
    pub icon: &'static str,
    pub name: String,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecentSession {
    pub title: String,
    pub messages: Text,
    pub updated: Text,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Consolidation {
    pub runs: String,
    /// Unset before the first one.
    pub last_run: Option<Text>,
    pub duration: Option<String>,
    /// What the last sleep did.
    pub steps: Vec<(String, u64)>,
}

impl Overview {
    /// Unset until the dashboard was read.
    pub fn new(state: &MemoryState, now: i64) -> Option<Self> {
        let overview = &state.overview;
        let dashboard = overview.dashboard.as_ref()?;
        let nothing = MemoryTotals::default();
        let totals = dashboard.stats.as_ref().unwrap_or(&nothing);
        let health = dashboard.health.as_ref();
        let shown_last = dashboard.last_inject.as_ref().map(|last| last.items.as_slice()).unwrap_or_default();
        Some(Self {
            health: Health::new(totals, dashboard),
            context: overview.context.as_ref().map(ContextCard::new),
            stats: stats(totals, health),
            injected: injected(if shown_last.is_empty() { &state.last_inject } else { shown_last }),
            reviews: overview.retention.as_ref().map(|retention| Reviews::new(retention, &overview.reviews)),
            cycle: overview.cycle.as_ref().map(Cycle::new),
            graph: graph(totals, dashboard.graph_stats.as_ref()),
            trends: overview.trend.as_ref().map(Trends::new),
            tiers: tiers(&totals.tier_counts),
            categories: counted(&totals.category_counts, format::category_icon),
            entity_types: counted(&totals.entity_type_counts, |_| "tag"),
            issues: health.map(|health| health.issues.clone()).unwrap_or_default(),
            recommendations: health.map(|health| health.recommendations.clone()).unwrap_or_default(),
            sessions: dashboard.sessions.as_ref().unwrap_or(&state.sessions.list).iter().take(NAMED_SESSIONS).map(|it| RecentSession::new(it, now)).collect(),
            consolidation: dashboard.consolidation.as_ref().map(|history| Consolidation::new(history, now)),
            oldest: time_ago(totals.oldest_memory.as_deref(), now),
            newest: time_ago(totals.newest_memory.as_deref(), now),
        })
    }
}

fn stats(totals: &MemoryTotals, health: Option<&MemoryHealth>) -> Vec<Stat> {
    let size = if totals.db_size_bytes > 0 { totals.db_size_bytes } else { health.map_or(0, |health| health.db_size_bytes) };
    [
        ("brain", "memorySemantic", count(totals.total_semantic)),
        ("file-text", "memoryEpisodic", count(totals.total_episodic)),
        ("link", "memoryEntities", count(totals.total_entities)),
        ("globe", "memorySessions", count(totals.total_sessions)),
        ("refresh-cw", "memoryEdges", count(totals.total_edges)),
        ("bar-chart-3", "memoryPatterns", count(totals.total_patterns)),
        ("clipboard-list", "memoryProcedures", count(totals.total_procedures)),
        ("hard-drive", "memoryDbSize", format::bytes(size)),
    ]
    .map(|(icon, label_key, value)| Stat { icon, label_key, value })
    .into()
}

fn graph(totals: &MemoryTotals, graph: Option<&MemoryGraphStats>) -> Vec<Stat> {
    let entities = graph.map_or(totals.total_entities, |graph| graph.channel_size.unwrap_or(graph.total_entities));
    if entities == 0 {
        return Vec::new();
    }
    let alpha = graph.and_then(|graph| graph.ppr_alpha).unwrap_or(0.15);
    [
        ("link", "memoryGraphEntities", entities.to_string()),
        ("refresh-cw", "memoryEdges", count(graph.map_or(totals.total_edges, |graph| graph.total_edges))),
        ("compass", "memoryGraphPprAlpha", format!("α={}", js::number_to_string(alpha))),
    ]
    .map(|(icon, label_key, value)| Stat { icon, label_key, value })
    .into()
}

fn injected(items: &[InjectedMemory]) -> Vec<Injected> {
    let title = |item: &InjectedMemory| if item.title.is_empty() { Text::key("memoryInjectedLastTurn") } else { Text::Plain(item.title.clone()) };
    let memories = items.iter().filter(|item| super::browse::is_memory(item));
    memories.take(NAMED_MEMORIES).map(|item| Injected { title: title(item), reason: injection_reason(item) }).collect()
}

fn tiers(counts: &IndexMap<String, u64>) -> Vec<TierBar> {
    let of = |tier: MemoryTier| counts.get(tier.as_str()).copied().unwrap_or(0);
    let total: u64 = MemoryTier::ALL.into_iter().map(of).sum();
    let bar = |tier| {
        let share = if total == 0 { 0. } else { of(tier) as f64 / total as f64 };
        TierBar { label_key: tier_key(tier), bar: Bar { share, color: tier_color(tier) }, count: format!("{} ({})", count(of(tier)), percent(share)) }
    };
    MemoryTier::ALL.into_iter().map(bar).collect()
}

/// The largest first.
fn counted(counts: &IndexMap<String, u64>, icon: impl Fn(&str) -> &'static str) -> Vec<Counted> {
    let mut rows: Vec<_> = counts.iter().map(|(name, count)| Counted { icon: icon(name), name: format::words(name), count: *count }).collect();
    rows.sort_by_key(|row| Reverse(row.count));
    rows
}

impl Health {
    fn new(totals: &MemoryTotals, dashboard: &BrainDashboard) -> Self {
        let level = dashboard.health.as_ref().map(|health| health.status).unwrap_or_default();
        let score = dashboard.health_score.as_ref();
        let label_key = match level {
            HealthLevel::Healthy => "memoryHealthHealthy",
            HealthLevel::Degraded => "memoryHealthDegraded",
            HealthLevel::Critical => "memoryHealthCritical",
        };
        let initial = match level {
            HealthLevel::Healthy => "H",
            HealthLevel::Degraded => "D",
            HealthLevel::Critical => "C",
        };
        let grade = score.map(|score| score.grade.clone().filter(|grade| !grade.is_empty()).unwrap_or_else(|| health_grade(score.overall).into()));
        let summary = match score {
            Some(score) => Text::with("memoryHealthScoreValue", &[("score", &health_score(score.overall))]),
            None => Text::with("memoryCountTotal", &[("count", &count(totals.total_episodic + totals.total_semantic))]),
        };
        Self { level, label_key, color: format::health_color(level), grade: grade.unwrap_or_else(|| initial.into()), summary }
    }
}

/// From 1 up it is full, from 0.85 it soon will be.
fn usage_color(share: f64) -> u32 {
    match share {
        1.0.. => RED,
        0.85.. => AMBER,
        _ => TEAL,
    }
}

fn is_store(level: &MemoryLevel) -> bool {
    match (level.in_c_addr, level.role) {
        (Some(true), _) | (_, Some(LevelRole::Store)) => true,
        (Some(false), _) | (_, Some(LevelRole::Buffer)) => false,
        _ => re!(r"(?i)^M[345]($|[^0-9])").is_match(&level.id),
    }
}

fn tokens(count: f64) -> Text {
    Text::with("memoryTokenCount", &[("count", &grouped(count))])
}

/// `365d`, `4.4d`
fn horizon(days: f64) -> String {
    let days = if days >= 10. { js::round(days) } else { js::round(days * 10.) / 10. };
    format!("{}d", js::number_to_string(days))
}

/// An error of the theorem (MEM-42), or why it has none.
fn theorem_error(value: Option<f64>, note: Option<&str>) -> String {
    match value.filter(|value| value.is_finite()) {
        Some(value) => js::to_fixed(value, 3),
        None => note.map(js::trim).filter(|note| !note.is_empty()).unwrap_or("n/a — flat FTS").into(),
    }
}

impl ContextCard {
    fn new(context: &EffectiveContext) -> Self {
        let (used, window) = (js::round(context.c_use.unwrap_or(0.)), context.w.map(js::round));
        let share = window.filter(|window| *window > 0.).map(|window| used / window).or(context.window_utilization).unwrap_or(0.);
        let shows_usage = window.is_some() || context.window_utilization.is_some_and(|share| share > 0.);
        let usage = shows_usage.then(|| (Bar { share: share.min(1.), color: usage_color(share) }, percent(share.min(1.))));
        let has_error = context.epsilon_b.is_some() || context.epsilon_b_note.as_ref().is_some_and(|note| !note.is_empty());
        let measures = [
            ("memoryRollingRec", context.rec_rolling.map(percent)),
            ("memoryAnswerableHorizon", context.h_0_85.filter(|days| *days >= 0.).map(horizon)),
            ("memorySelectivity", context.sigma.map(|sigma| js::to_fixed(sigma, 3))),
            ("memoryEpsilonB", has_error.then(|| theorem_error(context.epsilon_b.flatten(), context.epsilon_b_note.as_deref()))),
            ("memoryEpsilonS", context.epsilon_s.map(|error| theorem_error(Some(error), None))),
            ("memoryEpsilonOmega", context.epsilon_omega.map(|error| theorem_error(Some(error), None))),
        ];
        let shown = context.memory_levels.iter().filter(|level| level.role == Some(LevelRole::Buffer) || level.tokens != 0.);
        let (stores, buffers): (Vec<_>, Vec<_>) = shown.partition(|level| is_store(level));
        Self {
            stored: grouped(js::round(context.c_addr)),
            used: grouped(used),
            window: window.map(grouped),
            usage,
            measures: measures.into_iter().filter_map(|(label, value)| Some((label, value?))).collect(),
            stores: Levels::new(&stores, None),
            buffers: Levels::new(&buffers, Some(context.working_memory_budget.unwrap_or(0.))),
            ages: ages(&context.tier_tokens),
        }
    }
}

impl Levels {
    /// `budget`: of the working memory. The stores have none.
    fn new(levels: &[&MemoryLevel], budget: Option<f64>) -> Option<Self> {
        let largest = levels.iter().map(|level| level.tokens).fold(0., f64::max);
        let row = |level: &&MemoryLevel| Level {
            id: level.id.clone(),
            name: if level.name.is_empty() { level.id.clone() } else { level.name.clone() },
            lifetime_key: level.lifetime.map(|lifetime| match lifetime {
                LevelLifetime::Turn => "memoryLifetimeTurn",
                LevelLifetime::Call => "memoryLifetimeCall",
                LevelLifetime::Session => "memoryLifetimeSession",
                LevelLifetime::Stored => "memoryLifetimeStored",
            }),
            tokens: tokens(level.tokens),
            bar: budget.is_none().then(|| {
                let share = if largest > 0. && level.tokens > 0. { (level.tokens / largest).clamp(MIN_SHARE, 1.) } else { 0. };
                Bar { share, color: TEAL }
            }),
            budget: budget.filter(|budget| *budget > 0. && level.id == "M2").map(|budget| {
                let text = Text::with("memoryContextUseOfWindow", &[("use", &grouped(level.tokens)), ("w", &grouped(budget))]);
                (Bar { share: (level.tokens / budget).min(1.), color: SLATE }, text)
            }),
        };
        let total = tokens(levels.iter().map(|level| level.tokens).sum());
        (!levels.is_empty()).then(|| Self { total, rows: levels.iter().map(row).collect() })
    }
}

fn ages(counts: &IndexMap<String, f64>) -> Option<(Text, Vec<AgeShare>)> {
    let used: Vec<_> = MemoryTier::ALL.into_iter().filter_map(|tier| Some((tier, *counts.get(tier.as_str())?))).filter(|(_, count)| *count > 0.).collect();
    let total: f64 = used.iter().map(|(_, count)| count).sum();
    let share = |(tier, count): &(MemoryTier, f64)| AgeShare {
        label_key: tier_key(*tier),
        bar: Bar { share: count / total, color: tier_color(*tier) },
        tokens: grouped(*count),
    };
    (!used.is_empty()).then(|| (tokens(total), used.iter().map(share).collect()))
}

impl Reviews {
    fn new(retention: &RetentionStats, due: &[ReviewDue]) -> Self {
        let row = |item: &ReviewDue| Review {
            is_overdue: item.overdue,
            category: item.category.clone().filter(|category| !category.is_empty()),
            title: item.title.clone(),
            retention: item.current_retention.map(|retention| format!("R={}", whole_percent(retention))),
        };
        Self { due: retention.review_due_count.to_string(), retention: whole_percent(retention.avg_retention), rows: due.iter().map(row).collect() }
    }
}

pub fn phase_key(phase: BrainPhase) -> &'static str {
    match phase {
        BrainPhase::SensoryInput => "memoryPhaseSensory",
        BrainPhase::Encoding => "memoryPhaseEncoding",
        BrainPhase::WorkingMemory => "memoryPhaseWorking",
        BrainPhase::Consolidation => "memoryPhaseConsolidation",
        BrainPhase::LongTermStorage => "memoryPhaseLongTerm",
        BrainPhase::Retrieval => "memoryPhaseRetrieval",
        BrainPhase::SleepConsolidation => "memoryPhaseSleep",
        BrainPhase::OutputGeneration => "memoryPhaseOutput",
    }
}

impl Cycle {
    fn new(cycle: &MemoryCycle) -> Self {
        let last = cycle.last_completed.as_ref().map(|last| last.phase);
        let phase = |(index, phase): (usize, BrainPhase)| Phase {
            number: index + 1,
            label_key: phase_key(phase),
            is_active: cycle.active_phase == Some(phase),
            is_last: last == Some(phase),
            count: cycle.phase_counts.get(&phase).copied().filter(|count| *count > 0),
        };
        Self {
            status_key: if cycle.cycle_invariant_met { "memoryCycleInvariantMet" } else { "memoryCycleInvariantIdle" },
            is_sleeping: cycle.background_sleep_active,
            invariants: [
                ("memoryInvariantBudget", cycle.budget_invariant_met),
                ("memoryInvariantReachability", cycle.reachability_invariant_met),
                ("memoryInvariantLosslessness", cycle.losslessness_invariant_met),
                ("memoryInvariantFreshness", cycle.freshness_invariant_met),
                ("memoryInvariantErasure", cycle.erasure_invariant_met),
            ],
            phases: BrainPhase::ALL.into_iter().enumerate().map(phase).collect(),
        }
    }
}

impl Trends {
    fn new(trend: &MetricsTrend) -> Self {
        let Some(newest) = trend.snapshots.first() else { return Self { cells: Vec::new(), period: None } };
        let cells = [
            ("memoryTrendAddressable", trend.addressable_memory_trend, newest.c_addr.map(|tokens| grouped(js::round(tokens)).into())),
            ("memoryTrendResponse", trend.avg_response_trend, Some(format!("{}ms", js::to_fixed(newest.avg_response_ms, 0)).into())),
            ("memoryTrendSuccess", trend.success_rate_trend, Some(percent(newest.success_rate).into())),
            ("memoryTrendGrowth", trend.growth_rate_trend, Some(Text::with("memoryCountTotal", &[("count", &count(newest.memory_count))]))),
        ];
        let period = |hours| Text::with("memoryTrendPeriod", &[("hours", &js::number_to_string(hours)), ("count", &trend.snapshots.len())]);
        Self {
            cells: cells.into_iter().filter_map(|(key, trend, detail)| Some(TrendCell::new(key, trend?, detail))).collect(),
            period: trend.period_hours.map(period),
        }
    }
}

impl TrendCell {
    fn new(label_key: &'static str, trend: Trend, detail: Option<Text>) -> Self {
        let trend_key = match trend {
            Trend::Improving => "memoryTrendImproving",
            Trend::Stable => "memoryTrendStable",
            Trend::Degrading => "memoryTrendDegrading",
            Trend::Growing => "memoryTrendGrowing",
            Trend::Shrinking => "memoryTrendShrinking",
            Trend::Accelerating => "memoryTrendAccelerating",
        };
        Self { label_key, trend_key, color: format::trend_color(trend), detail }
    }
}

impl RecentSession {
    fn new(session: &MemorySession, now: i64) -> Self {
        let messages = session.message_count.map_or(Text::key("memoryMsgsUnknown"), |count| Text::with("memoryMsgs", &[("count", &count)]));
        let title = if session.title.is_empty() { &session.id } else { &session.title };
        Self { title: title.clone(), messages, updated: time_ago(session.updated_at.as_deref(), now) }
    }
}

/// A step of a sleep, that archives and compresses but never deletes (KN-312).
fn sleep_step(name: &str) -> &str {
    match name {
        "nrem_replay" => "NREM Replay",
        "nrem_decay_demoted" => "NREM Decay (demoted)",
        "nrem_decay_pruned" => "NREM Decay (archived)",
        "nrem_compress" => "NREM Compress",
        "rem_distill" => "REM Distill",
        "graph_strengthen" => "Graph Strengthen",
        "promote" => "Promote",
        name => name,
    }
}

impl Consolidation {
    fn new(history: &ConsolidationHistory, now: i64) -> Self {
        let steps = history.last_sub_phases.iter().flatten().filter(|(_, count)| **count > 0);
        Self {
            runs: history.total_runs.to_string(),
            last_run: history.last_run_at.as_deref().filter(|date| !date.is_empty()).map(|date| time_ago(Some(date), now)),
            duration: (history.avg_duration_ms > 0.).then(|| format!("{}ms", js::to_fixed(history.avg_duration_ms, 0))),
            steps: steps.map(|(name, count)| (sleep_step(name).into(), *count)).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use knox_util::i18n::Language;
    use serde_json::{Value, json};

    use super::*;

    /// 2026-09-28T12:00:00Z
    const NOW: i64 = 1_790_596_800_000;

    fn overview(dashboard: Value, context: Value) -> Overview {
        let mut state = MemoryState::default();
        state.overview.dashboard = Some(serde_json::from_value(dashboard).unwrap());
        state.overview.context = Some(serde_json::from_value(context).unwrap());
        Overview::new(&state, NOW).unwrap()
    }

    fn show(text: &Text) -> String {
        text.show(Language::English)
    }

    /// KN-376
    #[test]
    fn addressable_memory() {
        let level = |id: &str, name: &str, tokens: u64, role: &str, lifetime: &str| json!({ "id": id, "name": name, "tokens": tokens, "role": role, "in_c_addr": role == "store", "lifetime": lifetime });
        let context = json!({
            "c_addr": 80, "c_use": 12, "w": 4096, "rec_rolling": 0.85, "h_0_85": 365, "sigma": 0.2, "epsilon_b": null, "epsilon_b_note": "n/a — flat FTS", "epsilon_s": 0,
            "epsilon_omega": 0.05, "working_memory_budget": 5, "tier_tokens": { "cold": 10, "hot": 50, "warm": 20 },
            "memory_levels": [
                level("M1", "Sensory", 4, "buffer", "turn"), level("M2", "Working Memory", 4, "buffer", "call"),
                level("M3", "Session + tree", 20, "store", "session"), level("M4", "Semantic / episodic", 60, "store", "stored"), level("M5", "Empty", 0, "store", "stored"),
            ],
        });
        let card = overview(json!({}), context).context.unwrap();
        assert_eq!((card.stored.as_str(), card.used.as_str(), card.window.as_deref()), ("80", "12", Some("4,096")));
        assert_eq!(card.usage.unwrap().1, "0.3%");
        assert_eq!(
            card.measures.iter().map(|(label, value)| (*label, value.as_str())).collect::<Vec<_>>(),
            [
                ("memoryRollingRec", "85.0%"),
                ("memoryAnswerableHorizon", "365d"),
                ("memorySelectivity", "0.200"),
                ("memoryEpsilonB", "n/a — flat FTS"),
                ("memoryEpsilonS", "0.000"),
                ("memoryEpsilonOmega", "0.050")
            ]
        );
        let (stores, buffers) = (card.stores.unwrap(), card.buffers.unwrap());
        assert_eq!(
            stores.rows.iter().map(|row| (row.name.as_str(), row.lifetime_key, row.bar.as_ref().map(|bar| bar.share))).collect::<Vec<_>>(),
            [("Session + tree", Some("memoryLifetimeSession"), Some(20. / 60.)), ("Semantic / episodic", Some("memoryLifetimeStored"), Some(1.)),]
        );
        assert!(show(&stores.total).contains("80") && show(&buffers.total).contains('8'));
        assert_eq!(
            buffers.rows.iter().map(|row| (row.id.as_str(), row.budget.as_ref().map(|(bar, _)| bar.share))).collect::<Vec<_>>(),
            [("M1", None), ("M2", Some(0.8))]
        );
        let (total, ages) = card.ages.unwrap();
        assert!(show(&total).contains("80"));
        assert_eq!(
            ages.iter().map(|age| (age.label_key, age.bar.share)).collect::<Vec<_>>(),
            [("memoryTierHot", 0.625), ("memoryTierWarm", 0.25), ("memoryTierCold", 0.125)]
        );
        assert_eq!([365., 4.44, 10.4].map(horizon), ["365d", "4.4d", "10d"]);
    }

    #[test]
    fn a_full_window_warns() {
        let usage = |used: f64| {
            let (bar, text) = overview(json!({}), json!({ "c_use": used, "w": 100 })).context.unwrap().usage.unwrap();
            (bar.share, bar.color, text)
        };
        assert_eq!(usage(50.), (0.5, TEAL, "50.0%".into()));
        assert_eq!(usage(90.), (0.9, AMBER, "90.0%".into()));
        assert_eq!(usage(150.), (1., RED, "100.0%".into()));
        assert_eq!(overview(json!({}), json!({})).context.unwrap().usage, None);
    }

    #[test]
    fn the_dashboard() {
        let shown = overview(
            json!({
                "stats": {
                    "total_semantic": 4, "total_episodic": 2, "total_entities": 3, "tier_counts": { "hot": 1, "warm": 2, "cold": 3 }, "db_size_bytes": 2048,
                    "category_counts": { "fact": 1, "code_pattern": 3 }, "entity_type_counts": { "file": 1 }, "newest_memory": "2026-09-28T11:00:00Z",
                },
                "health": { "status": "degraded", "issues": ["full"], "recommendations": [] },
                "healthScore": { "overall": 0.9624, "grade": "A" },
                "graphStats": { "total_entities": 12, "total_edges": 8, "ppr_alpha": 0.15 },
                "sessions": [{ "id": "s1", "title": "", "message_count": 3, "updated_at": "2026-09-28T11:00:00Z" }],
                "consolidation": { "total_runs": 2, "last_run_at": "2026-09-28T11:00:00Z", "avg_duration_ms": 40, "last_sub_phases": { "promote": 2, "rem_distill": 0, "odd": 1 } },
                "lastInject": { "items": [{ "id": 7, "kind": "semantic", "title": "JWT", "reason": "lexical: jwt" }, { "id": 1, "kind": "goal", "title": "task" }] },
            }),
            json!({}),
        );
        assert_eq!((shown.health.level, shown.health.color, shown.health.grade.as_str()), (HealthLevel::Degraded, AMBER, "A"));
        assert!(show(&shown.health.summary).contains("96"));
        let values: Vec<_> = shown.stats.iter().map(|stat| stat.value.as_str()).collect();
        assert_eq!(values, ["4", "2", "3", "0", "0", "0", "0", "2.0 KB"]);
        assert_eq!(shown.graph.iter().map(|stat| stat.value.as_str()).collect::<Vec<_>>(), ["12", "8", "α=0.15"]);
        assert_eq!(shown.tiers.iter().map(|tier| tier.count.as_str()).collect::<Vec<_>>(), ["0 (0.0%)", "1 (16.7%)", "2 (33.3%)", "3 (50.0%)", "0 (0.0%)"]);
        assert_eq!(shown.categories.iter().map(|it| (it.name.as_str(), it.count)).collect::<Vec<_>>(), [("code pattern", 3), ("fact", 1)]);
        assert_eq!(
            shown.injected,
            [Injected { title: Text::Plain("JWT".into()), reason: Text::with("memoryInjectedLastTurnReason", &[("reason", &"lexical: jwt")]) }]
        );
        assert_eq!((shown.sessions[0].title.as_str(), show(&shown.newest)), ("s1", show(&shown.sessions[0].updated)));
        let sleep = shown.consolidation.unwrap();
        assert_eq!((sleep.runs.as_str(), sleep.duration.as_deref()), ("2", Some("40ms")));
        assert_eq!(sleep.steps, [("Promote".to_string(), 2), ("odd".to_string(), 1)]);
        assert_eq!((shown.reviews, shown.cycle, shown.issues), (None, None, vec!["full".to_string()]));

        let unrated = overview(json!({ "stats": { "total_semantic": 4, "total_episodic": 2 } }), json!({}));
        assert_eq!((unrated.health.grade.as_str(), unrated.health.summary), ("H", Text::with("memoryCountTotal", &[("count", &"6")])));
        assert!(unrated.graph.is_empty());
        assert_eq!(Overview::new(&MemoryState::default(), NOW), None);
    }

    #[test]
    fn reviews_cycle_and_trends() {
        let mut state = MemoryState::default();
        let it = &mut state.overview;
        it.dashboard = Some(BrainDashboard::default());
        it.retention = Some(RetentionStats { review_due_count: 1, avg_retention: 0.8, ..Default::default() });
        it.reviews = vec![ReviewDue { title: "JWT".into(), current_retention: Some(0.42), overdue: true, ..Default::default() }];
        it.cycle = Some(serde_json::from_value(json!({ "active_phase": "retrieval", "last_completed": { "phase": "encoding" }, "phase_counts": { "encoding": 2, "retrieval": 0 }, "budget_invariant_met": true })).unwrap());
        it.trend = Some(
            serde_json::from_value(json!({
                "avg_response_trend": "improving", "success_rate_trend": "stable", "period_hours": 24, "snapshots": [{ "avg_response_ms": 12, "success_rate": 1, "memory_count": 3, "c_addr": 40 }],
            }))
            .unwrap(),
        );
        let shown = Overview::new(&state, NOW).unwrap();
        let reviews = shown.reviews.unwrap();
        assert_eq!((reviews.due.as_str(), reviews.retention.as_str(), reviews.rows[0].retention.as_deref()), ("1", "80%", Some("R=42%")));
        let cycle = shown.cycle.unwrap();
        assert_eq!(cycle.phases.iter().filter(|phase| phase.is_active).map(|phase| phase.number).collect::<Vec<_>>(), [6]);
        assert_eq!(cycle.phases.iter().filter(|phase| phase.is_last).map(|phase| (phase.number, phase.count)).collect::<Vec<_>>(), [(2, Some(2))]);
        assert_eq!(cycle.invariants.map(|(_, holds)| holds), [true, false, false, false, false]);
        let trends = shown.trends.unwrap();
        let cells: Vec<_> = trends.cells.iter().map(|cell| (cell.label_key, cell.trend_key, cell.detail.as_ref().map(show))).collect();
        assert_eq!(
            cells[..],
            [("memoryTrendResponse", "memoryTrendImproving", Some("12ms".into())), ("memoryTrendSuccess", "memoryTrendStable", Some("100.0%".into()))]
        );
        assert!(show(&trends.period.unwrap()).contains("24"));
        crate::text::assert_translated(cycle.invariants.map(|(key, _)| key).into_iter().chain(cycle.phases.iter().map(|phase| phase.label_key)).chain([
            cycle.status_key,
            "memoryInvariantHolds",
            "memoryInvariantBroken",
            "memoryCycleSleepActive",
        ]));
    }
}
