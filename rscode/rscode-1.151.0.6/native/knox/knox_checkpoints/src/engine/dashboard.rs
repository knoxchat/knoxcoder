// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The numbers of the dashboard, from the audit log (CP-20, CP-35, `dashboard.ts`).

use super::Engine;
use crate::store::audit::{self, Action, Event, Outcome};
use crate::time::Time;
use indexmap::IndexMap;
use knox_types::protocol::host::{AiSessionMetrics, CreationBucket, PerformanceDashboard, PerformanceSummary, RecipeMetrics, RestorationEvent, StoragePoint};
use knox_util::js;
use serde_json::Value;
use std::collections::BTreeMap;

const DAYS: f64 = 30.0;
const DAY_MS: f64 = 86_400_000.0;

fn number(event: &Event, name: &str) -> Option<u64> {
    event.counts.get(name).and_then(Value::as_f64).map(|number| number as u64)
}

fn small(number: u64) -> u32 {
    u32::try_from(number).unwrap_or(u32::MAX)
}

fn average(values: &[f64]) -> f64 {
    if values.is_empty() { 0.0 } else { values.iter().sum::<f64>() / values.len() as f64 }
}

fn restoration(event: &Event) -> RestorationEvent {
    RestorationEvent {
        timestamp: event.timestamp.clone(),
        checkpoint_id: event.resource_id.clone().unwrap_or_default(),
        success: event.outcome == Outcome::Success,
        duration_ms: event.duration_ms.unwrap_or_default(),
        files_restored: small(number(event, "filesRestored").unwrap_or_default()),
        files_failed: small(number(event, "filesFailed").unwrap_or_default()),
        error: event.error.clone(),
    }
}

fn storage(event: &Event) -> StoragePoint {
    let count = |name| number(event, name).unwrap_or_default();
    StoragePoint {
        timestamp: event.timestamp.clone(),
        total_bytes: count("totalBytes"),
        checkpoint_data_bytes: count("checkpointDataBytes"),
        blob_count: count("blobCount"),
        checkpoint_count: count("checkpointCount"),
    }
}

fn session(event: &Event) -> AiSessionMetrics {
    let time = |name| event.details.get(name).and_then(Value::as_str).map(String::from);
    let count = |name| number(event, name).map(small);
    AiSessionMetrics {
        session_id: event.resource_id.clone().unwrap_or_default(),
        started_at: time("startedAt").unwrap_or_else(|| event.timestamp.clone()),
        ended_at: time("endedAt"),
        files_changed: count("filesChanged").unwrap_or_default(),
        lines_added: count("linesAdded"),
        lines_deleted: count("linesDeleted"),
        checkpoints_created: count("checkpointsCreated").unwrap_or_default(),
        rollbacks: count("rollbacks"),
        duration_seconds: event.duration_ms.unwrap_or_default() / 1000.0,
    }
}

/// How well recipes did (MC-71, `summarizeRecipeMetrics` of `recipes/metrics.ts`). The log is here, so the sums are too.
pub fn recipes<'a>(events: impl IntoIterator<Item = &'a Event>) -> RecipeMetrics {
    let mut sum = RecipeMetrics::default();
    let (mut slots, mut near, mut skips, mut reasons) = (0, 0, 0, IndexMap::<String, u32>::new());
    for event in events {
        let detail = |name: &str| event.details.get(name);
        let count = |name| number(event, name);
        match event.action {
            Action::RecipeReplay => {
                match detail("status").and_then(Value::as_str) {
                    Some("applied") => sum.applied += 1,
                    Some("failed_verify") => sum.failed_verify += 1,
                    // Nothing was written, so it was no attempt.
                    _ => continue,
                }
                sum.llm_calls_avoided += small(count("llmCallsAvoided").unwrap_or_default());
                sum.tokens_saved += count("tokensSaved").unwrap_or_default();
                slots += count("slotReplays").map_or_else(|| u32::from(detail("slotted") == Some(&Value::Bool(true))), small);
            }
            Action::RecipeRevert => sum.reverted += 1,
            Action::RecipeCapture if detail("captured") == Some(&Value::Bool(false)) => {
                skips += 1;
                let reason = detail("reason").and_then(Value::as_str).filter(|reason| !reason.is_empty()).unwrap_or("unknown");
                *reasons.entry(reason.into()).or_default() += 1;
            }
            Action::RecipeMatch if detail("nearMiss") == Some(&Value::Bool(true)) => near += 1,
            _ => {}
        }
    }
    sum.attempts = sum.applied + sum.failed_verify;
    if sum.attempts > 0 {
        sum.wrong_apply_rate = (f64::from(sum.failed_verify + sum.reverted) / f64::from(sum.attempts)).min(1.0);
    }
    (sum.slot_replays, sum.near_misses, sum.skips, sum.skip_reasons) = (Some(slots), Some(near), Some(skips), Some(reasons));
    (sum.project_count, sum.global_count) = (Some(0), Some(0));
    sum
}

/// The dashboard without the storage of now.
pub fn dashboard(events: &[Event]) -> PerformanceDashboard {
    let of = |action: Action| events.iter().filter(move |event| event.action == action);
    let creates: Vec<&Event> = of(Action::Create).filter(|event| event.outcome == Outcome::Success).collect();
    let restores: Vec<RestorationEvent> = of(Action::Restore).map(restoration).collect();
    let sessions: Vec<AiSessionMetrics> = of(Action::AiSession).map(session).rev().collect();
    let mut buckets: BTreeMap<String, u32> = BTreeMap::new();
    for event in &creates {
        let day = Time::parse(&event.timestamp).map(|time| format!("{}T00:00:00.000Z", js::truncate(&time.to_string(), 10)));
        *buckets.entry(day.unwrap_or_else(|| event.timestamp.clone())).or_default() += 1;
    }
    let succeeded = restores.iter().filter(|event| event.success).count();
    let durations = |events: &[&Event]| events.iter().filter_map(|event| event.duration_ms).collect::<Vec<f64>>();
    let summary = PerformanceSummary {
        total_checkpoints_created: small(creates.len() as u64),
        total_restorations: small(restores.len() as u64),
        restoration_success_rate: if restores.is_empty() { 100.0 } else { succeeded as f64 / restores.len() as f64 * 100.0 },
        avg_creation_time_ms: average(&durations(&creates)),
        avg_restoration_time_ms: average(&restores.iter().map(|event| event.duration_ms).collect::<Vec<_>>()),
        total_ai_sessions: small(sessions.len() as u64),
        avg_changes_per_session: average(&sessions.iter().map(|session| f64::from(session.files_changed)).collect::<Vec<_>>()),
        total_rollbacks: sessions.iter().filter_map(|session| session.rollbacks).sum(),
    };
    PerformanceDashboard {
        current_storage: StoragePoint::default(),
        storage_history: of(Action::StorageSnapshot).map(storage).collect(),
        creation_frequency: buckets.into_iter().map(|(bucket, count)| CreationBucket { bucket, count }).collect(),
        restoration_events: restores.into_iter().rev().collect(),
        recipe_metrics: Some(recipes(events)),
        ai_session_metrics: sessions,
        summary,
    }
}

impl Engine {
    /// What happened in the last `days`, 30 without a number that makes sense.
    pub fn dashboard(&self, days: Option<f64>) -> anyhow::Result<PerformanceDashboard> {
        let days = days.filter(|days| days.is_finite() && *days > 0.0).unwrap_or(DAYS);
        let now = Time::now();
        let since = now.0 as f64 - days * DAY_MS;
        let mut events = audit::read(&self.store)?;
        events.retain(|event| Time::parse(&event.timestamp).is_none_or(|time| time.0 as f64 >= since));
        let usage = self.storage_usage()?;
        let current_storage = StoragePoint {
            timestamp: now.to_string(),
            total_bytes: usage.total_bytes,
            checkpoint_data_bytes: usage.checkpoint_data_bytes,
            blob_count: usage.blob_count as u64,
            checkpoint_count: usage.checkpoint_count as u64,
        };
        Ok(PerformanceDashboard { current_storage, ..dashboard(&events) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Workspace, fixture};
    use serde_json::json;
    use std::fs;

    /// Numbers as `f64`, and nothing that is `null`.
    fn plain(value: &Value) -> Value {
        match value {
            Value::Object(object) => object.iter().filter(|(_, value)| !value.is_null()).map(|(key, value)| (key.clone(), plain(value))).collect(),
            Value::Array(list) => list.iter().map(plain).collect(),
            Value::Number(number) => json!(number.as_f64()),
            other => other.clone(),
        }
    }

    #[test]
    fn the_numbers_are_those_of_2_x() {
        let saved = fixture("dashboard-2x.json");
        let events: Vec<Event> = serde_json::from_value(saved["events"].clone()).unwrap();
        let mut dashboard = plain(&json!(dashboard(&events)));
        dashboard.as_object_mut().unwrap().remove("currentStorage");
        assert_eq!(dashboard, plain(&saved["dashboard"]));
        let empty = super::dashboard(&[]);
        assert_eq!((empty.summary.restoration_success_rate, empty.recipe_metrics.unwrap().wrong_apply_rate), (100.0, 0.0));
    }

    #[test]
    fn only_the_last_days_count() {
        let ws = Workspace::new(&[("a.ts", "export const n = 1;\n")]);
        let id = ws.checkpoint("audit baseline");
        ws.write("a.ts", "export const n = 2;\n");
        ws.restore(&id);
        assert!(ws.engine.set_pinned(&id, true).unwrap());
        let old = Event { timestamp: "2020-01-01T00:00:00.000Z".into(), ..Event::success(Action::Restore) };
        let log = audit::log_path(&ws.engine.store);
        fs::write(&log, format!("{}\n{}", serde_json::to_string(&old).unwrap(), fs::read_to_string(&log).unwrap())).unwrap();

        let recent = ws.engine.dashboard(Some(-1.0)).unwrap();
        let [event] = &recent.restoration_events[..] else { panic!("{recent:?}") };
        assert_eq!((event.checkpoint_id.as_str(), event.success, event.files_restored), (id.as_str(), true, 1));
        assert_eq!((recent.summary.total_checkpoints_created, recent.creation_frequency.len(), recent.storage_history.len()), (1, 1, 1));
        let now = &recent.current_storage;
        assert!(now.blob_count == 1 && now.checkpoint_count == 1 && now.total_bytes > now.checkpoint_data_bytes);
        assert_eq!(ws.engine.dashboard(Some(36_500.0)).unwrap().restoration_events.len(), 2);
    }
}
