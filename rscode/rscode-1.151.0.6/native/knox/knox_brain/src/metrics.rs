// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What memory costs and saves: the time of its operations since the window opened, and snapshots of that in the brain,
//! from which the Memory page draws its trends.

use crate::store::Db;
use anyhow::Result;
use indexmap::IndexMap;
use knox_types::protocol::brain::{MetricsSnapshot, MetricsTrend, Trend};
use knox_util::{clock, js};
use parking_lot::Mutex;
use serde::Serialize;
use std::time::{Duration, Instant};

/// More operations than this are cut to the newest half.
const KEPT_OPERATIONS: usize = 5000;
const KEPT_SNAPSHOTS: i64 = 1000;
/// The most snapshots that a trend reads.
const TREND_SNAPSHOTS: i64 = 500;

/// What the operations of one window took. Shared by everything that measures.
#[derive(Default)]
pub struct Metrics(Mutex<Kept>);

#[derive(Default)]
struct Kept {
    operations: Vec<Operation>,
    tokens_saved: u64,
    build: Option<Build>,
}

struct Operation {
    name: String,
    ms: f64,
    tokens: u64,
    success: bool,
    at: i64,
}

/// The last context that memory built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Build {
    pub tokens: u64,
    pub max_tokens: u64,
}

impl Build {
    /// How much of its budget it took, 0 to 1.
    pub fn utilization(self) -> f64 {
        (self.tokens as f64 / self.max_tokens as f64).min(1.0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Summary {
    pub total_operations: usize,
    /// 0 to 1; 1 when nothing ran.
    pub success_rate: f64,
    pub avg_response_ms: f64,
    pub p95_response_ms: f64,
    pub total_tokens_used: u64,
    pub operations_per_minute: f64,
    pub by_operation: IndexMap<String, OperationSummary>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OperationSummary {
    pub count: usize,
    pub success_rate: f64,
    pub avg_ms: f64,
    pub p95_ms: f64,
    pub total_tokens: u64,
}

impl OperationSummary {
    fn of(operations: &[&Operation]) -> Self {
        let count = operations.len();
        let mut times: Vec<f64> = operations.iter().map(|operation| operation.ms).collect();
        times.sort_by(f64::total_cmp);
        let share = |part: f64| if count == 0 { 0.0 } else { part / count as f64 };
        Self {
            count,
            success_rate: if count == 0 { 1.0 } else { share(operations.iter().filter(|operation| operation.success).count() as f64) },
            avg_ms: share(times.iter().sum()),
            p95_ms: times.get((count as f64 * 0.95) as usize).copied().unwrap_or_default(),
            total_tokens: operations.iter().map(|operation| operation.tokens).sum(),
        }
    }
}

impl Metrics {
    /// Notes an operation such as `consolidate` or `heal:vacuum`.
    pub fn record(&self, name: &str, took: Duration, tokens: u64, success: bool) {
        self.note(Operation { name: name.into(), ms: took.as_secs_f64() * 1000.0, tokens, success, at: clock::now_ms() });
    }

    fn note(&self, operation: Operation) {
        let operations = &mut self.0.lock().operations;
        operations.push(operation);
        if operations.len() > KEPT_OPERATIONS {
            operations.drain(..operations.len() - KEPT_OPERATIONS / 2);
        }
    }

    pub fn measure<T>(&self, name: &str, work: impl FnOnce() -> Result<T>) -> Result<T> {
        let start = Instant::now();
        let result = work();
        self.record(name, start.elapsed(), 0, result.is_ok());
        result
    }

    /// Tokens that a summary kept out of a prompt (MEM-30).
    pub fn note_saved(&self, tokens: u64) {
        self.0.lock().tokens_saved += tokens;
    }

    pub fn tokens_saved(&self) -> u64 {
        self.0.lock().tokens_saved
    }

    /// Notes the size of a context that was built (IMP-16). One without a budget says nothing.
    pub fn note_build(&self, build: Build) {
        if build.max_tokens > 0 {
            self.0.lock().build = Some(build);
        }
    }

    pub fn last_build(&self) -> Option<Build> {
        self.0.lock().build
    }

    pub fn summary(&self) -> Summary {
        let kept = self.0.lock();
        let mut by_name: IndexMap<&str, Vec<&Operation>> = IndexMap::new();
        for operation in &kept.operations {
            by_name.entry(&operation.name).or_default().push(operation);
        }
        let all = OperationSummary::of(&kept.operations.iter().collect::<Vec<_>>());
        let span = match kept.operations.as_slice() {
            [first, .., last] => last.at - first.at,
            _ => 60_000,
        };
        Summary {
            total_operations: all.count,
            success_rate: all.success_rate,
            avg_response_ms: all.avg_ms,
            p95_response_ms: all.p95_ms,
            total_tokens_used: all.total_tokens,
            operations_per_minute: if span > 0 { all.count as f64 / span as f64 * 60_000.0 } else { 0.0 },
            by_operation: by_name.into_iter().map(|(name, operations)| (name.to_owned(), OperationSummary::of(&operations))).collect(),
        }
    }
}

// ── Snapshots in the brain ────────────────────────────────────────────────

/// The first snapshot makes the table. Brains of old versions have one without the last columns.
fn ensure_table(db: &Db) -> Result<()> {
    db.batch(
        "CREATE TABLE IF NOT EXISTS brain_metrics_snapshots (
           id INTEGER PRIMARY KEY AUTOINCREMENT,
           timestamp DATETIME DEFAULT CURRENT_TIMESTAMP,
           total_operations INTEGER DEFAULT 0,
           success_rate REAL DEFAULT 1.0,
           avg_response_ms REAL DEFAULT 0,
           p95_response_ms REAL DEFAULT 0,
           total_tokens_used INTEGER DEFAULT 0,
           operations_per_minute REAL DEFAULT 0,
           db_size_bytes INTEGER DEFAULT 0,
           memory_count INTEGER DEFAULT 0,
           memory_tokens_saved INTEGER DEFAULT 0,
           c_addr REAL DEFAULT 0,
           c_use REAL DEFAULT 0,
           by_operation_json TEXT DEFAULT '{}'
         )",
    )?;
    let columns: Vec<String> = db.values("SELECT name FROM pragma_table_info('brain_metrics_snapshots')", [])?;
    for (column, kind) in [("memory_tokens_saved", "INTEGER"), ("c_addr", "REAL"), ("c_use", "REAL")] {
        if !columns.iter().any(|name| name == column) {
            db.batch(&format!("ALTER TABLE brain_metrics_snapshots ADD COLUMN {column} {kind} DEFAULT 0"))?;
        }
    }
    Ok(())
}

/// The state of the memory at the time of a snapshot.
#[derive(Clone, Copy, Debug, Default)]
pub struct Level {
    pub db_size_bytes: i64,
    pub memory_count: i64,
    pub tokens_saved: u64,
    /// Tokens that a question can reach.
    pub c_addr: f64,
    /// Tokens of the last context.
    pub c_use: f64,
}

pub fn store_snapshot(db: &Db, metrics: &Summary, level: Level) -> Result<()> {
    ensure_table(db)?;
    db.run(
        "INSERT INTO brain_metrics_snapshots (total_operations, success_rate, avg_response_ms, p95_response_ms, total_tokens_used, operations_per_minute,
           db_size_bytes, memory_count, memory_tokens_saved, c_addr, c_use, by_operation_json) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        rusqlite::params![
            metrics.total_operations as i64,
            metrics.success_rate,
            metrics.avg_response_ms,
            metrics.p95_response_ms,
            metrics.total_tokens_used as i64,
            metrics.operations_per_minute,
            level.db_size_bytes,
            level.memory_count,
            level.tokens_saved as i64,
            level.c_addr,
            level.c_use,
            js::stringify(&metrics.by_operation)?,
        ],
    )?;
    db.run("DELETE FROM brain_metrics_snapshots WHERE id NOT IN (SELECT id FROM brain_metrics_snapshots ORDER BY id DESC LIMIT ?)", [KEPT_SNAPSHOTS])?;
    Ok(())
}

/// The snapshots of the last hours, newest first, and where they lead: the newest third against the oldest one.
pub fn trend(db: &Db, hours: f64) -> Result<MetricsTrend> {
    ensure_table(db)?;
    let hours = if hours.is_finite() && hours >= 1.0 { hours } else { 24.0 };
    let rows: Vec<(f64, f64, f64, i64, f64, f64, f64)> = db.rows(
        "SELECT COALESCE(avg_response_ms, 0), COALESCE(success_rate, 1), COALESCE(db_size_bytes, 0), COALESCE(memory_count, 0),
                COALESCE(memory_tokens_saved, 0), COALESCE(c_addr, 0), COALESCE(c_use, 0)
           FROM brain_metrics_snapshots WHERE timestamp > datetime('now', ?) ORDER BY timestamp DESC, id DESC LIMIT ?",
        (format!("-{} hours", hours.floor()), TREND_SNAPSHOTS),
    )?;
    let sizes: Vec<f64> = rows.iter().map(|row| row.2).collect();
    let snapshots: Vec<MetricsSnapshot> = rows
        .into_iter()
        .map(|(avg_response_ms, success_rate, _, memory_count, saved, c_addr, c_use)| MetricsSnapshot {
            avg_response_ms,
            success_rate,
            memory_count: memory_count.max(0) as u64,
            c_addr: Some(c_addr),
            c_use: Some(c_use),
            memory_tokens_saved: Some(saved),
        })
        .collect();

    let third = snapshots.len() / 3;
    // (newest, oldest), or nothing when there are too few to compare.
    let compare = |values: Vec<f64>| (third > 0).then(|| (mean(&values[..third]), mean(&values[values.len() - third..])));
    let of = |value: fn(&MetricsSnapshot) -> f64| compare(snapshots.iter().map(value).collect());
    let grew = |ends: Option<(f64, f64)>, factor: f64| match ends {
        Some((new, old)) if new > old * (1.0 + factor) => Trend::Improving,
        Some((new, old)) if new < old * (1.0 - factor) => Trend::Degrading,
        _ => Trend::Stable,
    };
    let avg_response_trend = match of(|snapshot| snapshot.avg_response_ms) {
        Some((new, old)) if new < old * 0.9 => Trend::Improving,
        Some((new, old)) if new > old * 1.1 => Trend::Degrading,
        _ => Trend::Stable,
    };
    let success_rate_trend = match of(|snapshot| snapshot.success_rate) {
        Some((new, old)) if new > old + 0.02 => Trend::Improving,
        Some((new, old)) if new < old - 0.02 => Trend::Degrading,
        _ => Trend::Stable,
    };
    let growth_rate_trend = match compare(sizes).filter(|(_, old)| *old > 0.0).map(|(new, old)| new / old) {
        Some(ratio) if ratio > 1.2 => Trend::Accelerating,
        Some(ratio) if ratio > 1.02 => Trend::Growing,
        Some(ratio) if ratio < 0.98 => Trend::Shrinking,
        _ => Trend::Stable,
    };
    Ok(MetricsTrend {
        period_hours: Some(hours),
        avg_response_trend: Some(avg_response_trend),
        success_rate_trend: Some(success_rate_trend),
        growth_rate_trend: Some(growth_rate_trend),
        compression_trend: Some(grew(of(|snapshot| snapshot.memory_tokens_saved.unwrap_or_default()), 0.1)),
        addressable_memory_trend: Some(grew(of(|snapshot| snapshot.c_addr.unwrap_or_default()), 0.05)),
        snapshots,
    })
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TestBrain, fixture, json_rows, same_json};
    use serde::Deserialize;
    use serde_json::{Value, json};

    #[derive(Deserialize)]
    struct Recorded {
        operation: String,
        duration_ms: f64,
        token_count: u64,
        success: bool,
        timestamp: i64,
    }

    fn replayed(list: &Value) -> Metrics {
        let metrics = Metrics::default();
        for Recorded { operation: name, duration_ms: ms, token_count: tokens, success, timestamp: at } in Vec::<Recorded>::deserialize(list).unwrap() {
            metrics.note(Operation { name, ms, tokens, success, at });
        }
        metrics
    }

    #[test]
    fn sums_up_like_2x() {
        for case in fixture::<Value>("upkeep/metrics.json")["cases"].as_array().unwrap() {
            // The long list is a formula in the generator, which drops the oldest half on the way.
            let metrics = if case["list"].is_null() {
                let metrics = Metrics::default();
                for i in 0..6_100_u64 {
                    let (name, tokens) = if i % 2 == 1 { ("optimize", 0) } else { ("build_context_compression", i % 700) };
                    metrics.note(Operation { name: name.into(), ms: ((i * 7919) % 1_500) as f64, tokens, success: i % 50 != 0, at: 1_000 + i as i64 * 20 });
                }
                metrics
            } else {
                replayed(&case["list"])
            };
            same_json(metrics.summary(), &case["summary"], case["name"].as_str().unwrap());
        }
    }

    #[test]
    fn trends_like_2x() {
        for (at, case) in fixture::<Value>("upkeep/metrics.json")["trends"].as_array().unwrap().iter().enumerate() {
            let test = TestBrain::new();
            let db = test.db();
            ensure_table(&db).unwrap();
            let rows: Vec<[f64; 6]> = serde_json::from_value(case["rows"].clone()).unwrap();
            for (i, [ms, success, size, saved, c_addr, c_use]) in rows.iter().enumerate() {
                db.run(
                    "INSERT INTO brain_metrics_snapshots (timestamp, avg_response_ms, success_rate, db_size_bytes, memory_tokens_saved, c_addr, c_use,
                       memory_count) VALUES (datetime('now', ?), ?, ?, ?, ?, ?, ?, ?)",
                    (format!("-{} minutes", (rows.len() - i) * 10), ms, success, size, saved, c_addr, c_use, i as i64),
                )
                .unwrap();
            }
            db.run("INSERT INTO brain_metrics_snapshots (timestamp, avg_response_ms) VALUES (datetime('now', '-30 hours'), 9999)", []).unwrap();
            let mut trend = json!(trend(&db, 24.0).unwrap());
            let snapshots = trend.as_object_mut().unwrap().remove("snapshots").unwrap();
            same_json(trend, &case["trend"], &format!("trend {at}"));
            same_json(snapshots, &case["snapshots"], &format!("snapshots {at}"));
        }
    }

    #[test]
    fn stores_a_snapshot_like_2x() {
        let recorded: Value = fixture("upkeep/metrics.json");
        let some = recorded["cases"].as_array().unwrap().iter().find(|case| case["name"] == "some").unwrap();
        let test = TestBrain::new();
        let db = test.db();
        // An old brain without the last columns.
        db.batch("CREATE TABLE brain_metrics_snapshots (id INTEGER PRIMARY KEY AUTOINCREMENT, timestamp DATETIME DEFAULT CURRENT_TIMESTAMP, total_operations INTEGER, success_rate REAL, avg_response_ms REAL, p95_response_ms REAL, total_tokens_used INTEGER, operations_per_minute REAL, db_size_bytes INTEGER, memory_count INTEGER, by_operation_json TEXT)").unwrap();
        let level = Level { db_size_bytes: 4096, memory_count: 12, tokens_saved: 250, c_addr: 900.0, c_use: 80.0 };
        store_snapshot(&db, &replayed(&some["list"]).summary(), level).unwrap();
        let mut rows = json_rows(&db, "SELECT * FROM brain_metrics_snapshots");
        rows[0].as_object_mut().unwrap().remove("timestamp");
        same_json(&rows[0], &recorded["stored"], "the row");
        assert_eq!(trend(&db, f64::NAN).unwrap().snapshots.len(), 1);

        db.batch("INSERT INTO brain_metrics_snapshots (avg_response_ms) WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1100) SELECT i FROM n").unwrap();
        store_snapshot(&db, &Metrics::default().summary(), level).unwrap();
        assert_eq!(db.count("SELECT COUNT(*) FROM brain_metrics_snapshots", []).unwrap(), 1000);
        assert_eq!(trend(&db, 24.0).unwrap().snapshots.len(), 500);
    }

    /// IMP-16, MEM-30.
    #[test]
    fn notes_the_last_build_and_what_was_saved() {
        let metrics = Metrics::default();
        assert_eq!((metrics.last_build(), metrics.tokens_saved()), (None, 0));
        metrics.note_build(Build { tokens: 1500, max_tokens: 3000 });
        assert_eq!(metrics.last_build().unwrap().utilization(), 0.5);
        metrics.note_build(Build { tokens: 9, max_tokens: 0 });
        assert_eq!(metrics.last_build(), Some(Build { tokens: 1500, max_tokens: 3000 }));
        assert_eq!(Build { tokens: 20, max_tokens: 10 }.utilization(), 1.0);
        metrics.note_saved(120);
        metrics.note_saved(30);
        assert_eq!(metrics.tokens_saved(), 150);
        assert!(metrics.measure::<()>("optimize", || anyhow::bail!("full")).is_err() && metrics.measure("optimize", || Ok(1)).is_ok());
        assert_eq!(metrics.summary().by_operation["optimize"].success_rate, 0.5);
    }
}
