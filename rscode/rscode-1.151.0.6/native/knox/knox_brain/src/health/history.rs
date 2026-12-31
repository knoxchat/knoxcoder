// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The full sleeps since the window opened.

use crate::sleep::{Cycle, SubPhases};
use indexmap::IndexMap;
use knox_types::protocol::brain::{ConsolidationHistory, ConsolidationRun};
use knox_util::{clock, js};
use parking_lot::Mutex;
use std::time::Duration;

/// Runs that are listed one by one; the totals count all.
const LISTED: usize = 50;

#[derive(Default)]
pub struct History(Mutex<Runs>);

#[derive(Default)]
struct Runs {
    totals: ConsolidationHistory,
    total_ms: f64,
}

fn by_step(steps: &SubPhases) -> IndexMap<String, u64> {
    let steps = [
        ("nrem_replay", steps.nrem_replay),
        ("nrem_decay_demoted", steps.nrem_decay_demoted),
        ("nrem_decay_pruned", steps.nrem_decay_pruned),
        ("nrem_compress", steps.nrem_compress),
        ("rem_distill", steps.rem_distill),
        ("graph_strengthen", steps.graph_strengthen),
        ("promote", steps.promote),
        ("refit", steps.refit),
    ];
    steps.into_iter().map(|(step, count)| (step.to_owned(), count as u64)).collect()
}

impl History {
    pub fn record(&self, cycle: &Cycle, took: Duration) {
        let mut runs = self.0.lock();
        let duration_ms = took.as_secs_f64() * 1000.0;
        runs.total_ms += duration_ms;
        let run = ConsolidationRun {
            timestamp: clock::now_iso(),
            duration_ms,
            promoted: cycle.promoted as u64,
            demoted: cycle.demoted as u64,
            pruned: cycle.pruned as u64,
        };
        let totals = &mut runs.totals;
        totals.total_runs += 1;
        totals.last_run_at = Some(run.timestamp.clone());
        totals.last_duration_ms = duration_ms;
        totals.total_promoted += run.promoted;
        totals.total_demoted += run.demoted;
        totals.total_pruned += run.pruned;
        totals.total_distilled += cycle.distilled as u64;
        totals.total_replayed += cycle.replayed as u64;
        totals.total_compressed += cycle.compressed as u64;
        totals.last_sub_phases = Some(by_step(&cycle.sub_phases));
        totals.cycle_history.push(run);
        if totals.cycle_history.len() > LISTED {
            totals.cycle_history.remove(0);
        }
    }

    /// `last_full_cycle` is the one on record, which may be of another window or an earlier day; `interval_hours` 0 is no
    /// schedule.
    pub fn report(&self, interval_hours: f64, last_full_cycle: Option<i64>) -> ConsolidationHistory {
        let runs = self.0.lock();
        let is_scheduled = interval_hours > 0.0;
        let now = clock::now_ms();
        // What is overdue comes at the next look.
        let next = last_full_cycle.map_or(now, |last| last.saturating_add((interval_hours * 3_600_000.0) as i64).max(now));
        ConsolidationHistory {
            last_run_at: runs.totals.last_run_at.clone().or_else(|| last_full_cycle.map(js::iso_string)),
            avg_duration_ms: if runs.totals.total_runs > 0 { runs.total_ms / runs.totals.total_runs as f64 } else { 0.0 },
            scheduler_active: is_scheduled,
            scheduler_interval_hours: interval_hours,
            next_scheduled_at: is_scheduled.then(|| js::iso_string(next)),
            ..runs.totals.clone()
        }
    }
}
