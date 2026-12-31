// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Sleep (φ₇, MEM-74): what memory does with itself when nobody waits for it, on a schedule and when a conversation went
//! quiet ([`schedule`]).
//!
//! In order: read what idle conversations said that lasts, merge duplicates, close what was contradicted, grow the summary
//! tree, refresh the index, set the tiers again, distill what recurs, and refit the settings to what helped. Sleep never
//! deletes: it closes, points at and moves to colder tiers. Only a time to live that is over erases.
//!
//! It works in short transactions and lets others at the database in between, so it can be cancelled or dropped at any
//! point. A step that fails is logged and left to the next cycle. The folder `brain.sqlite.sleep.lock` beside the database
//! keeps two sleeps off it, also those of two windows; in 2.x each window only knew its own.

mod distill;
mod expansion;
mod extraction;
mod reconcile;
pub mod schedule;
#[cfg(test)]
mod tests;

pub use expansion::expand;
pub use extraction::{Extracted, extract_idle, extract_session};

use crate::calibration::{self, Refitted};
use crate::channel_refit::{self, Channel, Current, PerChannel};
use crate::invariants::StoreReport;
use crate::llm::Ask;
use crate::refit::{self, Refit};
use crate::store::{Db, attribution, audit, compression, erasure, fts, lex_backfill, safety, term_links, tiers};
use crate::summary_tree;
use crate::types::{MemoryRef, MemoryTier};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::CancellationToken;
use knox_util::lock::{LockTimeout, Options, with_file_lock};
use knox_util::{clock, js, log::Logger};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

const LOG: Logger = Logger("sleep");
/// The conversations whose trees a full cycle grows, the last used first.
const TREES_PER_CYCLE: i64 = 20;
/// Associations looked at per cycle.
const LINKS_PER_CYCLE: i64 = 200;
const LAST_FULL_CYCLE: &str = "sleep_last_full_cycle_at";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    Timer,
    Idle,
    #[default]
    Manual,
}

/// What other parts of memory add to a sleep.
#[async_trait]
pub trait SleepParts: Send + Sync {
    /// The memories in working memory, which stay in the active tier.
    fn active(&self) -> HashSet<MemoryRef> {
        HashSet::new()
    }

    /// Finishes the ablation probes that wait (MEM-59), so that the refits read their rows. Called when `ablation_enabled`.
    async fn finish_ablations(&self, _cancel: &CancellationToken) -> Result<()> {
        Ok(())
    }

    /// After the steps of a cycle, before it is recorded (MC-40).
    async fn after_cycle(&self, _cycle: &Cycle) -> Result<()> {
        Ok(())
    }

    /// Before a scheduled or asked consolidation: the place for a checkpoint of the brain.
    fn before_consolidation(&self) -> Result<()> {
        Ok(())
    }

    /// After it, for the statistics.
    fn consolidated(&self, _cycle: &Cycle, _took: Duration) {}

    /// Before a conversation that nobody used for a day is closed: its last topic is still open.
    fn before_close(&self, _session_id: &str) -> Result<()> {
        Ok(())
    }
}

/// Nothing to add.
impl SleepParts for () {}

/// The counts of the steps, as the Memory page shows them (IMP-06).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SubPhases {
    pub nrem_replay: usize,
    pub nrem_decay_demoted: usize,
    /// Always 0: sleep does not delete.
    pub nrem_decay_pruned: usize,
    pub nrem_compress: usize,
    pub rem_distill: usize,
    pub graph_strengthen: usize,
    pub promote: usize,
    pub refit: usize,
}

/// What a cycle did (`SleepCycleResult`).
#[derive(Clone, Debug, Default, Serialize)]
pub struct Cycle {
    pub promoted: usize,
    pub demoted: usize,
    pub pruned: usize,
    pub summaries_created: usize,
    pub replayed: usize,
    pub strengthened: usize,
    pub distilled: usize,
    pub edges_strengthened: usize,
    pub compressed: usize,
    /// Near duplicates that were merged.
    pub deduped: usize,
    /// Facts that were closed because a later one contradicts them.
    pub contradictions: usize,
    /// Trees whose text was written again.
    pub tree_refreshed: usize,
    pub trigger: Trigger,
    /// The conversation; `None` for a full cycle.
    pub scope: Option<String>,
    pub sub_phases: SubPhases,
    pub refit: Option<channel_refit::Refit>,
    pub calibration: Option<Refitted>,
    pub param_refit: Option<Refit>,
    pub invariants: Option<StoreReport>,
}

#[derive(Debug)]
pub enum Slept {
    Done(Box<Cycle>),
    /// Another sleep is at it, in this window or another one.
    Busy,
    /// What the steps before did stays.
    Cancelled,
}

/// The token of the caller was cancelled.
struct Cancelled;

/// Lets others at the database between two steps.
async fn rest(cancel: &CancellationToken) -> Result<(), Cancelled> {
    tokio::task::yield_now().await;
    if cancel.is_cancelled() { Err(Cancelled) } else { Ok(()) }
}

/// Runs one cycle: for one conversation, or for all (`SleepConsolidation.runCycle`).
pub async fn run(ask: &Ask<'_>, parts: &dyn SleepParts, trigger: Trigger, session_id: Option<&str>) -> Result<Slept> {
    alone(ask.brain.path(), async {
        let sleep = Sleep { ask, parts, session_id };
        sleep.cycle(trigger).await.map_or(Slept::Cancelled, |cycle| Slept::Done(Box::new(cycle)))
    })
    .await
    .map(|slept| slept.unwrap_or(Slept::Busy))
}

/// Does `work` unless another sleep holds the brain at `path`.
async fn alone<T>(path: &Path, work: impl Future<Output = T>) -> Result<Option<T>> {
    // A step on a large brain can take a while without renewing the lock. A holder that crashed is noticed at once.
    let options = Options { timeout: Duration::ZERO, stale: Duration::from_secs(5 * 60), ..Options::default() };
    match with_file_lock(&safety::beside(path, ".sleep.lock"), options, work).await {
        Ok(done) => Ok(Some(done)),
        Err(error) if error.is::<LockTimeout>() => Ok(None),
        Err(error) => Err(error),
    }
}

struct Sleep<'a> {
    ask: &'a Ask<'a>,
    parts: &'a dyn SleepParts,
    session_id: Option<&'a str>,
}

/// The result of a step, or nothing: the next cycle tries again.
fn done<T: Default>(what: &str, result: Result<T>) -> T {
    result.unwrap_or_else(|error| {
        LOG.warn(format_args!("{what} failed: {error:#}"));
        T::default()
    })
}

impl Sleep<'_> {
    /// A step that only works on the database.
    fn step<T: Default>(&self, what: &str, work: impl FnOnce(&Db) -> Result<T>) -> T {
        done(what, self.ask.brain.db().and_then(|db| work(&db)))
    }

    fn audit(&self, action: &str, details: &Value) {
        self.step("the audit log", |db| {
            audit::record(db, action, "sleep", self.session_id.unwrap_or_default(), details);
            Ok(())
        });
    }

    async fn rest(&self) -> Result<(), Cancelled> {
        rest(self.ask.cancel).await
    }

    async fn cycle(&self, trigger: Trigger) -> Result<Cycle, Cancelled> {
        let mut cycle = Cycle { trigger, scope: self.session_id.map(str::to_owned), ..Cycle::default() };
        self.audit("sleep:start", &json!({ "trigger": trigger, "order": "dedup,reconcile,tree,index,archive,refit" }));
        self.learn().await?;
        self.reconcile(&mut cycle).await?;
        self.archive(&mut cycle).await?;
        self.fit(&mut cycle).await?;
        done("the work after a cycle", self.parts.after_cycle(&cycle).await);
        self.rest().await?;
        if self.session_id.is_none() {
            // FIX-21: so the schedule survives a restart.
            self.step("recording the cycle", |db| db.save_config(LAST_FULL_CYCLE, &clock::now_ms().to_string()));
        }
        cycle.invariants = done("the check of the brain", self.ask.brain.check_invariants(true).map(Some));
        Ok(cycle)
    }

    /// Takes in what the conversations and the outcomes since the last cycle hold.
    async fn learn(&self) -> Result<(), Cancelled> {
        let full = self.session_id.is_none();
        if full {
            // FIX-20: a time to live is a promise. What was over used to be hidden only, until somebody healed the brain.
            let expired = self.step("forgetting what expired", erasure::forget_expired);
            if expired > 0 {
                self.audit("sleep:ttl", &json!({ "expired": expired }));
            }
        }
        self.rest().await?;
        // FIX-27: rows from before the parts of identifiers were indexed, a batch per cycle.
        self.step("indexing the parts of identifiers", |db| lex_backfill::run(db, lex_backfill::BATCH));
        self.rest().await?;

        // NEW-04. The cycle of a conversation is its idle timer; a full one picks up those whose timer never fired.
        let config = self.ask.config();
        if config.enable_knowledge_extraction && config.extract_on_idle && config.llm_post_action_memory_enabled {
            let extracted = match self.session_id {
                Some(session_id) => extract_session(self.ask, session_id).await,
                None => extract_idle(self.ask, config.consolidate_active_session_minutes).await,
            };
            let extracted = done("reading idle conversations", extracted);
            if extracted.turns > 0 {
                self.audit("sleep:extract", &json!(extracted));
            }
        }
        self.rest().await?;

        // NEW-12: words that lead to a memory, from the citations that helped and, in full cycles, from a model.
        let links = self.step("learning associations", |db| term_links::learn(db, LINKS_PER_CYCLE));
        if links > 0 {
            self.audit("sleep:associate", &json!({ "links": links }));
        }
        if full {
            let expanded = done("the expansion terms", expand(self.ask, expansion::PER_CYCLE).await);
            if expanded > 0 {
                self.audit("sleep:expand", &json!({ "expanded": expanded }));
            }
        }
        self.rest().await
    }

    async fn reconcile(&self, cycle: &mut Cycle) -> Result<(), Cancelled> {
        cycle.deduped = reconcile::merge_duplicates(self.ask, self.session_id).await?;
        self.audit("sleep:dedup", &json!({ "deduped": cycle.deduped }));
        self.rest().await?;

        cycle.contradictions = reconcile::close_contradicted(self.ask, self.session_id).await?;
        self.audit("sleep:reconcile", &json!({ "contradictions": cycle.contradictions }));
        self.rest().await?;

        cycle.tree_refreshed = self.grow_trees().await?;
        self.audit("sleep:tree", &json!({ "tree_refreshed": cycle.tree_refreshed }));
        self.rest().await?;

        self.step("refreshing the index", fts::rebuild);
        self.rest().await?;
        self.step("refreshing the index of the frozen memories", fts::sync_frozen);
        self.audit("sleep:index", &json!({ "ok": true }));
        self.rest().await
    }

    async fn grow_trees(&self) -> Result<usize, Cancelled> {
        let sessions = match self.session_id {
            Some(session_id) => vec![session_id.to_owned()],
            None => self.step("the summary trees", |db| db.values("SELECT id FROM brain_sessions ORDER BY updated_at DESC LIMIT ?", [TREES_PER_CYCLE])),
        };
        for session in &sessions {
            self.step("growing a summary tree", |db| summary_tree::ingest_session(db, session));
            self.rest().await?;
        }
        Ok(self.step("the text of the summary trees", |db| summary_tree::refresh_texts(db, self.session_id)))
    }

    async fn archive(&self, cycle: &mut Cycle) -> Result<(), Cancelled> {
        cycle.replayed = self.step("counting what was used", count_replayed);
        cycle.sub_phases.nrem_replay = cycle.replayed;

        let active = self.parts.active();
        let tiers = self.step("the tiers", |db| tiers::recompute(db, &active));
        (cycle.demoted, cycle.promoted) = (tiers.demoted, tiers.promoted);
        (cycle.sub_phases.nrem_decay_demoted, cycle.sub_phases.promote) = (tiers.demoted, tiers.promoted);
        self.audit("sleep:archive", &json!({ "demoted": tiers.demoted, "promoted": tiers.promoted }));
        self.rest().await?;

        for tier in [MemoryTier::Cold, MemoryTier::Frozen] {
            cycle.compressed += self.step("pointing at cold memories", |db| compression::point_at(db, &[tier]));
            self.rest().await?;
        }
        cycle.sub_phases.nrem_compress = cycle.compressed;

        cycle.distilled = distill::run(self.ask).await?;
        cycle.sub_phases.rem_distill = cycle.distilled;

        cycle.edges_strengthened = self.step("the graph", strengthen_graph);
        cycle.sub_phases.graph_strengthen = cycle.edges_strengthened;
        self.rest().await
    }

    async fn fit(&self, cycle: &mut Cycle) -> Result<(), Cancelled> {
        cycle.refit = self.step("fitting the channels", |db| fit_channels(db).map(Some));
        cycle.sub_phases.refit = cycle.refit.as_ref().map_or(0, |refit| refit.rows);
        self.rest().await?;

        if self.ask.config().ablation_enabled {
            done("the ablation probes", self.parts.finish_ablations(self.ask.cancel).await);
            self.rest().await?;
        }
        cycle.calibration = self.step("the calibration", |db| {
            let fitted = calibration::refit(db)?;
            let details = json!({ "samples": fitted.samples, "global_n": fitted.global_n, "scopes": fitted.scopes.len() });
            audit::record(db, "refit", "calibration", "", &details);
            Ok(Some(fitted))
        });
        self.rest().await?;
        cycle.param_refit = self.step("fitting the settings", |db| refit::run(db).map(Some));
        self.rest().await
    }
}

/// When the last full cycle ended, in milliseconds since 1970 (FIX-21).
pub fn last_full_cycle_at(db: &Db) -> Result<Option<i64>> {
    let at: Option<String> = db.value("SELECT value FROM brain_config WHERE key = ?", [LAST_FULL_CYCLE])?;
    Ok(at.and_then(|at| at.parse().ok()).filter(|at| *at > 0))
}

/// The memories in use of late. Only counted: strength comes from attribution alone (MEM-14, MEM-16).
fn count_replayed(db: &Db) -> Result<usize> {
    let count = db.count(
        "SELECT (SELECT COUNT(*) FROM brain_semantic
                  WHERE tombstoned_at IS NULL AND tier = 'hot' AND last_accessed_at > datetime('now', '-1 day')
                    AND (salience > 0.6 OR importance_score >= 0.7))
              + (SELECT COUNT(*) FROM brain_episodic
                  WHERE tombstoned_at IS NULL AND tier = 'hot' AND salience > 0.7 AND created_at > datetime('now', '-2 days'))",
        [],
    )?;
    Ok(usize::try_from(count)?)
}

/// Edges between things that are named often get stronger, those between things that were named once weaker. How many got
/// stronger.
fn strengthen_graph(db: &Db) -> Result<usize> {
    let change = |weight: &str, named: &str| {
        db.run(
            &format!(
                "UPDATE brain_graph_edges SET weight = {weight} WHERE id IN (
                   SELECT e.id FROM brain_graph_edges e
                     JOIN brain_entities s ON e.source_entity_id = s.id JOIN brain_entities t ON e.target_entity_id = t.id
                    WHERE {named})"
            ),
            [],
        )
    };
    db.atomic(|| {
        let stronger = change("MIN(1.0, weight + 0.05)", "s.mention_count >= 5 AND t.mention_count >= 5 AND e.weight < 0.95")?;
        change("MAX(0.1, weight - 0.02)", "s.mention_count <= 1 AND t.mention_count <= 1 AND e.weight > 0.15")?;
        Ok(usize::try_from(stronger)?)
    })
}

/// The weights of the channels from what was cited and helped (MEM-18). θ is kept for the diagnostics; the cut that counts is
/// the calibration (MEM-61), and `retrieval_threshold` belongs to [`refit`] alone.
fn fit_channels(db: &Db) -> Result<channel_refit::Refit> {
    let config = db.config();
    let weights = PerChannel { lexical: config.w_lexical, ripgrep: config.w_ripgrep, graph: config.w_graph, tree: config.w_tree };
    let fitted = channel_refit::refit(&attribution::log(db)?, &Current { theta: config.calibrated_theta, weights });
    db.atomic(|| {
        if fitted.channel_updated {
            for channel in Channel::ALL {
                db.save_config(&format!("w_{channel}"), &js::number_to_string(*fitted.channel_weights.get(*channel)))?;
            }
        }
        if fitted.theta_updated {
            db.save_config("calibrated_theta", &js::number_to_string(fitted.theta))?;
        }
        Ok(())
    })?;
    let details = json!({
        "calibration_n": fitted.calibration_n, "helpful_rate": fitted.helpful_rate, "theta": fitted.theta, "theta_updated": fitted.theta_updated,
        "channel_weights": fitted.channel_weights, "channel_updated": fitted.channel_updated,
    });
    audit::record(db, "refit", "sleep", "", &details);
    Ok(fitted)
}
