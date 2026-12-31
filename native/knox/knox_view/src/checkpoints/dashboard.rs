// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Numbers and charts about the checkpoints (`checkpoints/dashboard.ts`, `common/knoxGuiCheckpoints/dashboard.ts`).

use std::collections::BTreeMap;

use knox_types::protocol::host::{AiSessionMetrics, PerformanceDashboard, RecipeMetrics, RestorationEvent};
use knox_util::{clock, js};

use super::details::format_size;
use super::{DAY, Tone};
use crate::text::Text;

/// Days that are asked for (KN-327).
pub(crate) const HISTORY_DAYS: f64 = 30.0;
const LEAST_DAYS: i64 = 14;
const MOST_DAYS: i64 = 30;
/// AI sessions that show.
const SESSIONS: usize = 5;
const SHORT_ID: usize = 8;

/// `1,234,567`
fn grouped(number: u64) -> String {
    let digits = number.to_string();
    let groups: Vec<&str> = digits.as_bytes().rchunks(3).rev().filter_map(|group| std::str::from_utf8(group).ok()).collect();
    groups.join(",")
}

/// `850ms`, `1.4s`
fn format_duration(ms: f64) -> String {
    if ms < 1000.0 { format!("{}ms", js::to_fixed(ms, 0)) } else { format!("{}s", js::to_fixed(ms / 1000.0, 1)) }
}

/// `950`, `1.5k`, `12M`
fn compact(value: f64) -> String {
    let short = |value: f64, unit: &str| format!("{}{unit}", js::to_fixed(value, usize::from(value < 10.0 && value % 1.0 != 0.0)));
    match value {
        1_000_000.0.. => short(value / 1_000_000.0, "M"),
        1000.0.. => short(value / 1000.0, "k"),
        _ => js::number_to_string(js::round(value)),
    }
}

/// The day in UTC, as days since 1970.
fn day(time: &str) -> Option<i64> {
    js::parse_date(time).map(|time| time.div_euclid(DAY))
}

/// The days of a chart: up to the last one with data, at least 14.
fn days(values: &BTreeMap<i64, f64>) -> std::ops::RangeInclusive<i64> {
    let end = values.last_key_value().map_or_else(|| clock::now_ms().div_euclid(DAY), |(day, _)| *day);
    let first = values.first_key_value().map_or(end, |(day, _)| *day);
    first.min(end - (LEAST_DAYS - 1)).max(end - MOST_DAYS)..=end
}

/// `1/20`
fn day_label(day: i64) -> String {
    let date = js::iso_string(day * DAY);
    let part = |range| date.get(range).and_then(|digits: &str| digits.parse::<u32>().ok()).unwrap_or_default();
    format!("{}/{}", part(5..7), part(8..10))
}

/// Values of the axis from 0 to `max` or above, as Recharts chooses them (`getNiceTickValues`).
fn ticks(max: f64) -> [f64; 5] {
    const STEPS: f64 = 4.0;
    let step = |step: f64| [0.0, 1.0, 2.0, 3.0, 4.0].map(|index| index * step);
    if max <= 0.0 {
        return step(1.0);
    }
    // Twelve digits hide what binary fractions add.
    let precise = |value: f64| format!("{value:.11e}").parse().unwrap_or(value);
    let rough = max / STEPS;
    let digits = rough.log10().floor() + 1.0;
    let unit = 10_f64.powf(digits);
    let scale = if digits == 1.0 { 0.1 } else { 0.05 };
    let mut correction = 0.0;
    loop {
        let size = precise((precise(rough / unit / scale).ceil() + correction) * scale * unit).ceil();
        if precise(max / size).ceil() <= STEPS {
            return step(size);
        }
        correction += 1.0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartKind {
    /// Checkpoints that were made per day.
    Created,
    /// Bytes at the end of each day.
    Storage,
}

/// Bars, one per day.
#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub kind: ChartKind,
    /// The day and its value.
    points: Vec<(String, f64)>,
    ticks: [f64; 5],
}

pub const CHART_HEIGHT: f32 = 228.0;
/// Below the bars, for the days.
const DAYS_HEIGHT: f32 = 48.0;
const TOP: f32 = 10.0;
/// On the other sides.
const MARGIN: f32 = 4.0;
const WIDEST_BAR: f32 = 18.0;
const BAR_PART: f32 = 0.44;
/// From the pointer to the tooltip.
const TIP_GAP: f32 = 10.0;

/// Where the bars of a chart are, for one width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plot {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
    /// The width of a day.
    pub band: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bar {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Plot {
    /// The day below the pointer.
    pub fn hit(&self, x: f32, y: f32) -> Option<usize> {
        let is_inside = (self.left..=self.right).contains(&x) && (self.top..=self.bottom).contains(&y) && self.band > 0.0;
        // The right edge is the last day still.
        is_inside.then(|| ((x - self.left) / self.band).min((self.right - self.left) / self.band - 0.5) as usize)
    }

    /// Where a tooltip of this size goes: beside the middle of the day and below the pointer, or on the other side.
    pub fn tooltip(&self, day: usize, y: f32, width: f32, height: f32) -> (f32, f32) {
        let place = |at: f32, size: f32, first: f32, last: f32| if at + TIP_GAP + size > last { at - size - TIP_GAP } else { at + TIP_GAP }.max(first);
        let middle = self.left + (day as f32 + 0.5) * self.band;
        (place(middle, width, self.left, self.right), place(y, height, self.top, self.bottom))
    }
}

impl Chart {
    fn new(kind: ChartKind, points: Vec<(String, f64)>) -> Self {
        let max = points.iter().map(|(_, value)| *value).fold(0.0, f64::max);
        Self { kind, points, ticks: ticks(max) }
    }

    fn created(buckets: impl Iterator<Item = (String, u32)>) -> Self {
        let mut counts = BTreeMap::new();
        for (bucket, count) in buckets {
            if let Some(day) = day(&bucket) {
                *counts.entry(day).or_default() += f64::from(count);
            }
        }
        Self::new(ChartKind::Created, days(&counts).map(|day| (day_label(day), counts.get(&day).copied().unwrap_or_default())).collect())
    }

    /// A day without a value has that of the day before.
    fn storage(mut history: Vec<(String, u64)>) -> Self {
        history.sort();
        let values: BTreeMap<i64, f64> = history.iter().filter_map(|(time, bytes)| Some((day(time)?, *bytes as f64))).collect();
        let mut last = 0.0;
        let mut value = |day| {
            last = values.get(&day).copied().unwrap_or(last);
            last
        };
        Self::new(ChartKind::Storage, days(&values).map(|day| (day_label(day), value(day))).collect())
    }

    pub fn len(&self) -> usize {
        self.points.len()
    }

    pub fn is_empty(&self) -> bool {
        self.points.is_empty()
    }

    fn format(&self, value: f64) -> String {
        match self.kind {
            ChartKind::Created => compact(value),
            ChartKind::Storage => format_size(value as u64),
        }
    }

    pub fn plot(&self, width: f32) -> Plot {
        let axis = if self.kind == ChartKind::Created { 32.0 } else { 44.0 };
        let left = MARGIN + axis;
        let right = (width - 2.0 * MARGIN).max(left + 1.0);
        Plot { left, right, top: TOP, bottom: CHART_HEIGHT - MARGIN - DAYS_HEIGHT, band: (right - left) / self.points.len().max(1) as f32 }
    }

    fn height(&self, plot: &Plot, value: f64) -> f32 {
        (value / self.ticks[4]) as f32 * (plot.bottom - plot.top)
    }

    /// The lines across, with their values.
    pub fn lines(&self, plot: &Plot) -> [(f32, String); 5] {
        self.ticks.map(|tick| (plot.bottom - self.height(plot, tick), self.format(tick)))
    }

    /// The bar of a day, unless nothing happened.
    pub fn bar(&self, plot: &Plot, day: usize) -> Option<Bar> {
        let height = self.height(plot, self.points.get(day)?.1);
        let width = WIDEST_BAR.min(plot.band * BAR_PART);
        let x = plot.left + day as f32 * plot.band + (plot.band - width) / 2.0;
        (height > 0.0).then(|| Bar { x, y: plot.bottom - height, width, height })
    }

    /// The days below the bars, about seven of them, with the middle of each.
    pub fn labels(&self, plot: &Plot) -> impl Iterator<Item = (f32, &str)> {
        let step = if self.points.len() <= 8 { 1 } else { self.points.len().div_ceil(7) };
        let (left, band) = (plot.left, plot.band);
        self.points.iter().enumerate().step_by(step).map(move |(day, (label, _))| (left + (day as f32 + 0.5) * band, label.as_str()))
    }

    /// What the tooltip says: the day, what it is, and the value. A day without checkpoints has none.
    pub fn tooltip(&self, day: usize) -> Option<(&str, &'static str, Option<String>)> {
        let (label, value) = self.points.get(day)?;
        Some(match self.kind {
            ChartKind::Created => (label, "checkpointDashboard.checkpoints", (*value > 0.0).then(|| grouped(*value as u64))),
            ChartKind::Storage => (label, "checkpointDashboard.storage", Some(self.format(*value))),
        })
    }

    pub fn days_label(&self) -> Text {
        Text::with("checkpointDashboard.lastDays", &[("count", &self.points.len())])
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DashboardTab {
    #[default]
    Overview,
    Storage,
    Activity,
    Ai,
}

impl DashboardTab {
    pub const ALL: [Self; 4] = [Self::Overview, Self::Storage, Self::Activity, Self::Ai];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::Overview => "checkpointDashboard.overview",
            Self::Storage => "checkpointDashboard.storage",
            Self::Activity => "checkpointDashboard.activity",
            Self::Ai => "checkpointDashboard.ai",
        }
    }
}

/// A number with its name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub label_key: &'static str,
    pub value: String,
    /// The name of its Lucide icon.
    pub icon: &'static str,
    pub hint: Option<Text>,
}

impl Card {
    fn new(label_key: &'static str, value: impl ToString, icon: &'static str) -> Self {
        Self { label_key, value: value.to_string(), icon, hint: None }
    }

    fn with(self, hint: Text) -> Self {
        Self { hint: Some(hint), ..self }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restoration {
    pub is_success: bool,
    pub checkpoint: String,
    pub files: u32,
    pub duration: String,
}

impl From<RestorationEvent> for Restoration {
    fn from(event: RestorationEvent) -> Self {
        let checkpoint = format!("{}...", js::truncate(&event.checkpoint_id, SHORT_ID));
        Self { is_success: event.success, checkpoint, files: event.files_restored, duration: format_duration(event.duration_ms) }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiSession {
    pub id: String,
    pub duration: String,
    pub files: u32,
    pub added: Option<u32>,
    pub deleted: Option<u32>,
    pub checkpoints: u32,
    /// `None` when there were none.
    pub rollbacks: Option<u32>,
}

impl From<AiSessionMetrics> for AiSession {
    fn from(session: AiSessionMetrics) -> Self {
        Self {
            id: format!("{}...", js::truncate(&session.session_id, SHORT_ID)),
            duration: format_duration(session.duration_seconds * 1000.0),
            files: session.files_changed,
            added: session.lines_added,
            deleted: session.lines_deleted,
            checkpoints: session.checkpoints_created,
            rollbacks: session.rollbacks.filter(|count| *count > 0),
        }
    }
}

/// What the recipes saved (MC-71), while there are any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeCards {
    pub main: [Card; 3],
    pub more: Option<[Card; 3]>,
    /// How many belong to the project, and how many to all of them.
    pub scope: Option<Text>,
}

impl RecipeCards {
    fn new(metrics: RecipeMetrics) -> Option<Self> {
        let [slots, misses, skips] = [metrics.slot_replays, metrics.near_misses, metrics.skips].map(Option::unwrap_or_default);
        let [project, global] = [metrics.project_count, metrics.global_count].map(Option::unwrap_or_default);
        if [metrics.attempts, metrics.reverted, skips, project, global] == [0; 5] {
            return None;
        }
        let wrong = metrics.wrong_apply_rate.clamp(0.0, 1.0) * 100.0;
        let main = [
            Card::new("checkpointDashboard.recipeTokensSaved", grouped(metrics.tokens_saved), "zap")
                .with(Text::key("checkpointDashboard.recipeTokensSavedHint")),
            Card::new("checkpointDashboard.recipeCallsAvoided", metrics.llm_calls_avoided, "bot")
                .with(Text::with("checkpointDashboard.recipeReplays", &[("count", &metrics.attempts)])),
            Card::new("checkpointDashboard.recipeWrongApply", format!("{}%", js::to_fixed(wrong, 1)), "activity")
                .with(Text::with("checkpointDashboard.recipeWrongApplyHint", &[("failed", &metrics.failed_verify), ("reverted", &metrics.reverted)])),
        ];
        let more = [
            Card::new("checkpointDashboard.recipeSlotReplays", slots, "zap"),
            Card::new("checkpointDashboard.recipeNearMisses", misses, "activity"),
            Card::new("checkpointDashboard.recipeSkips", skips, "bot"),
        ];
        let scope = Text::with("checkpointDashboard.recipeScopeMix", &[("project", &project), ("global", &global)]);
        Some(Self { main, more: ([slots, misses, skips] != [0; 3]).then_some(more), scope: (project + global > 0).then_some(scope) })
    }
}

#[derive(Clone, Debug)]
pub struct Dashboard {
    pub overview: [Card; 4],
    /// `None` without data.
    pub created: Option<Chart>,
    pub created_label: Text,
    pub storage: [Card; 2],
    pub storage_trend: Option<Chart>,
    /// How many restores worked, in percent, and its colour.
    pub success: (String, Tone),
    pub restorations: Vec<Restoration>,
    pub ai: [Card; 3],
    pub recipes: Option<RecipeCards>,
    pub sessions: Vec<AiSession>,
}

impl From<PerformanceDashboard> for Dashboard {
    fn from(data: PerformanceDashboard) -> Self {
        let (summary, storage) = (data.summary, data.current_storage);
        let rate = summary.restoration_success_rate;
        let rate_label = format!("{}%", js::to_fixed(rate, 0));
        let has_created = !data.creation_frequency.is_empty();
        let created = has_created.then(|| Chart::created(data.creation_frequency.into_iter().map(|bucket| (bucket.bucket, bucket.count))));
        let total: f64 = created.iter().flat_map(|chart| &chart.points).map(|(_, count)| count).sum();
        let history: Vec<_> = data.storage_history.into_iter().map(|point| (point.timestamp, point.total_bytes)).collect();
        Self {
            overview: [
                Card::new("checkpointDashboard.totalCheckpoints", summary.total_checkpoints_created, "database"),
                Card::new("checkpointDashboard.restorationRate", &rate_label, "activity"),
                Card::new("checkpointDashboard.avgCreateTime", format_duration(summary.avg_creation_time_ms), "clock"),
                Card::new("checkpointDashboard.storageUsed", format_size(storage.total_bytes), "hard-drive"),
            ],
            created_label: Text::with("checkpointDashboard.createdInRange", &[("count", &total)]),
            created,
            storage: [
                Card::new("checkpointDashboard.totalStorage", format_size(storage.total_bytes), "database"),
                Card::new("checkpointDashboard.checkpoints", storage.checkpoint_count, "hard-drive")
                    .with(Text::with("checkpointDashboard.blobs", &[("count", &storage.blob_count)])),
            ],
            storage_trend: (!history.is_empty()).then(|| Chart::storage(history)),
            success: (
                rate_label,
                if rate >= 90.0 {
                    Tone::Green
                } else if rate >= 70.0 {
                    Tone::Yellow
                } else {
                    Tone::Red
                },
            ),
            restorations: data.restoration_events.into_iter().map(Restoration::from).collect(),
            ai: [
                Card::new("checkpointDashboard.totalSessions", summary.total_ai_sessions, "bot"),
                Card::new("checkpointDashboard.avgChanges", js::to_fixed(summary.avg_changes_per_session, 1), "trending-up"),
                Card::new("checkpointDashboard.totalRollbacks", summary.total_rollbacks, "activity"),
            ],
            recipes: data.recipe_metrics.and_then(RecipeCards::new),
            sessions: data.ai_session_metrics.into_iter().take(SESSIONS).map(AiSession::from).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use knox_types::protocol::host::{CreationBucket, PerformanceSummary, StoragePoint};
    use serde_json::Value;

    use super::*;
    use crate::text::assert_translated;

    fn fixture(name: &str) -> Vec<(Value, Value)> {
        let all: Value = serde_json::from_str(include_str!("../../fixtures/checkpoint_formats.json")).unwrap();
        serde_json::from_value(all[name].clone()).unwrap()
    }

    #[test]
    fn numbers_look_like_in_2_x() {
        for (name, format) in
            [("durations", format_duration as fn(f64) -> String), ("compact", compact), ("dashboard_bytes", |bytes| format_size(bytes as u64))]
        {
            for (value, expected) in fixture(name) {
                assert_eq!(format(value.as_f64().unwrap()), expected.as_str().unwrap(), "{name} {value}");
            }
        }
        for (max, expected) in fixture("ticks") {
            let expected: Vec<f64> = serde_json::from_value(expected).unwrap();
            assert_eq!(ticks(max.as_f64().unwrap()).as_slice(), expected, "{max}");
        }
        assert_eq!([0, 999, 1000, 1_234_567].map(grouped), ["0", "999", "1,000", "1,234,567"]);
    }

    #[test]
    fn a_value_for_each_day() {
        for name in ["counts", "carried"] {
            for (points, expected) in fixture(name) {
                let points: Vec<(String, u32)> = serde_json::from_value(points).unwrap();
                let chart = if name == "counts" {
                    Chart::created(points.into_iter())
                } else {
                    Chart::storage(points.into_iter().map(|(time, value)| (time, u64::from(value))).collect())
                };
                let expected: Vec<(String, String, f64)> = serde_json::from_value(expected).unwrap();
                assert_eq!(chart.points, expected.into_iter().map(|(_, label, value)| (label, value)).collect::<Vec<_>>(), "{name}");
            }
        }
    }

    #[test]
    fn bars_and_tooltips() {
        let points = |count: u32| (0..count).map(|day| (format!("1/{day}"), f64::from(day))).collect();
        let chart = Chart::new(ChartKind::Created, points(14));
        let plot = chart.plot(324.0);
        assert_eq!((plot.left, plot.right, plot.top, plot.bottom, plot.band), (36.0, 316.0, 10.0, 176.0, 20.0));
        assert_eq!(chart.bar(&plot, 0), None);
        let bar = chart.bar(&plot, 8).unwrap();
        assert_eq!((bar.x, bar.width, bar.y + bar.height), (201.6, 8.8, 176.0));
        assert_eq!(chart.lines(&plot).map(|(_, label)| label), ["0", "4", "8", "12", "16"]);
        assert_eq!(chart.labels(&plot).map(|(_, label)| label).collect::<Vec<_>>(), ["1/0", "1/2", "1/4", "1/6", "1/8", "1/10", "1/12"]);
        assert_eq!([plot.hit(36.0, 20.0), plot.hit(316.0, 20.0), plot.hit(60.0, 200.0), plot.hit(75.9, 10.0)], [Some(0), Some(13), None, Some(1)]);
        assert_eq!((plot.tooltip(0, 20.0, 100.0, 40.0), plot.tooltip(13, 170.0, 100.0, 40.0)), ((56.0, 30.0), (196.0, 120.0)));
        assert_eq!(chart.tooltip(8), Some(("1/8", "checkpointDashboard.checkpoints", Some("8".into()))));
        assert_eq!((chart.tooltip(0).unwrap().2, chart.tooltip(14)), (None, None));
        for (count, interval) in fixture("intervals") {
            let count = count.as_u64().unwrap();
            let chart = Chart::new(ChartKind::Created, points(count as u32));
            assert_eq!(chart.labels(&plot).count() as u64, count.div_ceil(interval.as_u64().unwrap() + 1));
        }
    }

    #[test]
    fn a_dashboard() {
        let mut data = PerformanceDashboard {
            current_storage: StoragePoint { total_bytes: 1536, checkpoint_count: 3, blob_count: 7, ..Default::default() },
            creation_frequency: vec![CreationBucket { bucket: "2026-01-20".into(), count: 4 }],
            summary: PerformanceSummary { restoration_success_rate: 72.4, avg_creation_time_ms: 1449.0, ..Default::default() },
            ai_session_metrics: vec![
                AiSessionMetrics { session_id: "0123456789".into(), rollbacks: Some(0), duration_seconds: 61.25, ..Default::default() };
                7
            ],
            recipe_metrics: Some(RecipeMetrics::default()),
            ..Default::default()
        };
        let shown = Dashboard::from(data.clone());
        assert_eq!(shown.overview.clone().map(|card| card.value), ["0", "72%", "1.4s", "1.5 KB"]);
        assert_eq!((shown.success.1, shown.storage_trend, shown.recipes), (Tone::Yellow, None, None));
        assert_eq!(shown.created_label, Text::with("checkpointDashboard.createdInRange", &[("count", &4)]));
        assert_eq!(
            (shown.sessions.len(), shown.sessions[0].id.as_str(), shown.sessions[0].duration.as_str(), shown.sessions[0].rollbacks),
            (5, "01234567...", "61.3s", None)
        );

        data.recipe_metrics = Some(RecipeMetrics { attempts: 2, tokens_saved: 12_345, wrong_apply_rate: 0.125, project_count: Some(1), ..Default::default() });
        let recipes = Dashboard::from(data).recipes.unwrap();
        assert_eq!(
            (recipes.main[0].value.as_str(), recipes.main[2].value.as_str(), recipes.more.is_some(), recipes.scope.is_some()),
            ("12,345", "12.5%", false, true)
        );
        let cards = shown.overview.iter().chain(&shown.storage).chain(&shown.ai).chain(&recipes.main).map(|card| card.label_key);
        assert_translated(cards.chain(DashboardTab::ALL.map(DashboardTab::label_key)));
        assert_translated([
            "checkpointDashboard.blobs",
            "checkpointDashboard.lastDays",
            "checkpointDashboard.recipeScopeMix",
            "checkpointDashboard.recipeSkips",
        ]);
    }
}
