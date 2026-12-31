// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One number for the health of a brain, from five.

use crate::metrics::Summary;
use crate::types::HealthStatus;
use indexmap::IndexMap;
use knox_types::protocol::brain::MemoryHealthScore;

/// From `from.1` at `from.0` to `to.1` at `to.0`, on a line.
fn between(value: f64, from: (f64, f64), to: (f64, f64)) -> f64 {
    from.1 - (value - from.0) / (to.0 - from.0) * (from.1 - to.1)
}

/// Fast operations are up to 50 ms, slow ones from a second.
fn latency(ms: f64) -> f64 {
    match ms {
        ..=50.0 => 1.0,
        ..=200.0 => between(ms, (50.0, 1.0), (200.0, 0.7)),
        ..=1000.0 => between(ms, (200.0, 0.7), (1000.0, 0.3)),
        _ => between(ms, (1000.0, 0.3), (6000.0, 0.1)).max(0.1),
    }
}

fn efficiency(tokens_per_operation: f64) -> f64 {
    match tokens_per_operation {
        ..=100.0 => 1.0,
        ..=500.0 => between(tokens_per_operation, (100.0, 1.0), (500.0, 0.7)),
        ..=2000.0 => between(tokens_per_operation, (500.0, 0.7), (2000.0, 0.4)),
        _ => between(tokens_per_operation, (2000.0, 0.4), (12_000.0, 0.2)).max(0.2),
    }
}

/// How far the file is from its limit, `max_bytes` (MEM-04); 0 is none.
fn capacity(size: i64, max_bytes: u64) -> f64 {
    match size as f64 / max_bytes as f64 {
        _ if max_bytes == 0 => 1.0,
        1.0.. => 0.2,
        ratio if ratio > 0.9 => 0.5,
        ratio if ratio > 0.75 => 0.75,
        _ => 1.0,
    }
}

/// Each part is 0 to 1, where 1 is healthy.
pub fn score(metrics: &Summary, health: &HealthStatus, max_bytes: u64) -> MemoryHealthScore {
    let tokens = if metrics.total_operations > 0 { metrics.total_tokens_used as f64 / metrics.total_operations as f64 } else { 0.0 };
    let parts = [
        ("latency", 0.2, latency(metrics.avg_response_ms)),
        ("accuracy", 0.3, metrics.success_rate),
        ("efficiency", 0.15, efficiency(tokens)),
        ("capacity", 0.25, capacity(health.db_size_bytes, max_bytes)),
        ("fragmentation", 0.1, (1.0 - health.fragmentation_ratio * 3.0).max(0.0)),
    ];
    let overall: f64 = parts.iter().map(|(_, weight, value)| weight * value).sum();
    let grade = match overall {
        0.9.. => "A",
        0.75.. => "B",
        0.6.. => "C",
        0.4.. => "D",
        _ => "F",
    };
    let named = |value: fn(&(&str, f64, f64)) -> f64| parts.iter().map(|part| (part.0.to_owned(), value(part))).collect::<IndexMap<_, _>>();
    MemoryHealthScore { overall, dimensions: named(|part| part.2), weights: named(|part| part.1), grade: Some(grade.into()) }
}
