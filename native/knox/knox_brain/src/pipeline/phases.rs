// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What each phase of the memory cycle reports (Part III, MEM-32): to the audit log, to the chat and to the Memory page.

use crate::invariants::Cycle;
use crate::store::{Db, audit};
use anyhow::Result;
use indexmap::IndexMap;
use knox_types::protocol::brain::{BrainPhase, FinishedPhase, MemoryCycle};
use knox_util::{clock, js};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Instant;

/// `PipelinePhaseResult`.
#[derive(Clone, Debug, Serialize)]
pub struct Phase {
    pub phase: BrainPhase,
    pub duration_ms: u64,
    pub success: bool,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit: Option<Value>,
}

impl Phase {
    pub fn new(phase: BrainPhase, start: Instant, detail: impl Into<String>) -> Self {
        Self { phase, duration_ms: start.elapsed().as_millis() as u64, success: true, detail: detail.into(), audit: None }
    }

    pub fn with(self, audit: Value) -> Self {
        Self { audit: Some(audit), ..self }
    }

    /// A phase that had nothing to do.
    pub fn skipped(phase: BrainPhase, detail: &str) -> Self {
        Self::new(phase, Instant::now(), detail)
    }

    /// What `work` did, or its error.
    pub fn run(phase: BrainPhase, work: impl FnOnce() -> Result<(String, Option<Value>)>) -> Self {
        let start = Instant::now();
        match work() {
            Ok((detail, audit)) => Self { audit, ..Self::new(phase, start, detail) },
            Err(error) => Self { success: false, ..Self::new(phase, start, format!("{error:#}")) },
        }
    }

    pub fn name(phase: BrainPhase) -> String {
        json!(phase).as_str().unwrap_or_default().to_owned()
    }

    /// Writes it into the audit log (IMP-01). `cycle` is the run that it is part of.
    pub fn log(&self, db: &Db, session_id: Option<&str>, cycle: Option<&str>) {
        let mut details = json!({ "duration_ms": self.duration_ms, "success": self.success, "detail": self.detail });
        if let Some(cycle) = cycle {
            details["cycle"] = json!(cycle);
        }
        if let (Some(details), Some(Value::Object(more))) = (details.as_object_mut(), &self.audit) {
            details.extend(more.clone());
        }
        audit::record(db, &format!("pipeline:{}", Self::name(self.phase)), "pipeline", session_id.unwrap_or_default(), &details);
    }
}

fn names(phases: impl Iterator<Item = BrainPhase>) -> String {
    phases.map(Phase::name).collect::<Vec<_>>().join("→")
}

/// Logs that a run is over, and whether the rules of the cycle hold.
pub fn log_cycle(db: &Db, mode: &str, phases: &[Phase], session_id: Option<&str>, cycle: &Cycle) {
    let details = json!({
        "mode": mode,
        "phase_order": names(phases.iter().map(|phase| phase.phase)),
        "phase_count": phases.len(),
        "all_succeeded": phases.iter().all(|phase| phase.success),
        "canonical_order": names(BrainPhase::ALL.into_iter()),
        "cycle_invariant_met": cycle.is_met(),
        "budget_invariant_met": cycle.budget.met,
        "reachability_invariant_met": cycle.reachability.met,
        "losslessness_invariant_met": cycle.losslessness.met,
        "freshness_invariant_met": cycle.freshness.met,
        "erasure_invariant_met": cycle.erasure.met,
    });
    audit::record(db, "pipeline:cycle_invariant", "pipeline", session_id.unwrap_or_default(), &details);
}

/// Where the cycle is.
#[derive(Clone, Debug, Default)]
pub struct Progress {
    active: Option<BrainPhase>,
    last: Option<(BrainPhase, i64)>,
    counts: IndexMap<BrainPhase, u64>,
}

impl Progress {
    pub fn begin(&mut self, phase: BrainPhase) {
        self.active = Some(phase);
    }

    pub fn finish(&mut self, phase: BrainPhase) {
        self.active = None;
        self.last = Some((phase, clock::now_ms()));
        *self.counts.entry(phase).or_default() += 1;
    }

    /// `getPhaseStatus`.
    pub fn status(&self, cycle: &Cycle, sleeps: bool) -> MemoryCycle {
        MemoryCycle {
            active_phase: self.active,
            last_completed: self.last.map(|(phase, at)| FinishedPhase { phase, at: Some(js::iso_string(at)) }),
            phase_counts: self.counts.clone(),
            cycle_invariant_met: cycle.is_met(),
            budget_invariant_met: cycle.budget.met,
            reachability_invariant_met: cycle.reachability.met,
            losslessness_invariant_met: cycle.losslessness.met,
            freshness_invariant_met: cycle.freshness.met,
            erasure_invariant_met: cycle.erasure.met,
            background_sleep_active: sleeps,
        }
    }
}
