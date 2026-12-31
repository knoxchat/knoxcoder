// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! When memory sleeps: a conversation once it was quiet for `consolidate_active_session_minutes`, and everything every
//! `consolidation_interval_hours`.
//!
//! FIX-21: an editor rarely stays open for a whole interval, so the schedule looks often and compares with the last full
//! cycle on record; the first look, soon after the start, catches up for the time the editor was closed.

use super::{Cycle, LOG, SleepParts, Slept, Trigger, done, last_full_cycle_at, run};
use crate::brain::Brain;
use crate::config::MemoryConfig;
use crate::llm::{Ask, MemoryModel};
use crate::session_end;
use crate::store::{audit, safety, snapshots};
use anyhow::Result;
use knox_types::CancellationToken;
use knox_util::{clock, js};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;

const FIRST_LOOK: Duration = Duration::from_secs(3 * 60);
const LOOK_EVERY: Duration = Duration::from_secs(30 * 60);
/// Another sleep was at it: come back, the run is not dropped.
const RETRY: Duration = Duration::from_secs(60);
/// A conversation that nobody used for this long is closed.
const STALE_HOURS: f64 = 24.0;

/// Puts a brain to sleep. One per window; [`Sleeper::watch`] has to run for it to happen by itself.
pub struct Sleeper {
    brain: Arc<Brain>,
    model: Arc<MemoryModel>,
    parts: Arc<dyn SleepParts>,
    cancel: CancellationToken,
    /// The conversations with a turn since their last sleep.
    used: Mutex<HashMap<String, Used>>,
    changed: Notify,
    consolidations: AtomicU64,
}

#[derive(Clone, Copy)]
struct Used {
    at: Instant,
    not_before: Instant,
}

impl Sleeper {
    /// `cancel` ends a sleep at its next step.
    pub fn new(brain: Arc<Brain>, model: Arc<MemoryModel>, parts: Arc<dyn SleepParts>, cancel: CancellationToken) -> Self {
        Self { brain, model, parts, cancel, used: Mutex::default(), changed: Notify::new(), consolidations: AtomicU64::new(0) }
    }

    fn ask(&self) -> Ask<'_> {
        Ask { brain: &self.brain, model: &self.model, cancel: &self.cancel }
    }

    /// Starts the idle time of a conversation again (`noteScopeActivity`). Call it for every turn that ended.
    pub fn note_activity(&self, session_id: &str) {
        let session_id = js::trim(session_id);
        if !session_id.is_empty() {
            let now = Instant::now();
            self.used.lock().insert(session_id.to_owned(), Used { at: now, not_before: now });
            self.changed.notify_one();
        }
    }

    /// Memory that is switched off is not opened for its settings.
    fn config(&self) -> Arc<MemoryConfig> {
        if self.brain.is_enabled() { self.ask().config() } else { self.brain.config() }
    }

    fn idle_time(&self) -> Duration {
        let minutes = self.config().consolidate_active_session_minutes;
        let minutes = if minutes.is_finite() && minutes != 0.0 { minutes.floor().max(1.0) } else { 30.0 };
        Duration::from_secs_f64((minutes * 60.0).min(1e9))
    }

    /// The conversation that goes to sleep next, and when.
    pub(crate) fn next_idle(&self) -> Option<(Instant, String)> {
        if self.used.lock().is_empty() {
            return None;
        }
        let idle = self.idle_time();
        let used = self.used.lock();
        let due = used.iter().map(|(session, used)| ((used.at + idle).max(used.not_before), session));
        due.min().map(|(at, session)| (at, session.clone()))
    }

    /// Sleeps whenever it is time, until it is dropped or cancelled. Run it once, on a task of its own.
    pub async fn watch(&self) {
        let mut look = Instant::now() + FIRST_LOOK;
        loop {
            let idle = self.next_idle();
            let next = idle.as_ref().map_or(look, |(at, _)| look.min(*at));
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => return,
                () = self.changed.notified() => continue,
                () = tokio::time::sleep_until(next) => {}
            }
            if let Some((at, session)) = idle.filter(|(at, _)| *at <= Instant::now()) {
                self.sleep_idle(&session, at).await;
            } else if look <= Instant::now() {
                if let Err(error) = self.consolidate_if_due().await {
                    LOG.warn(format_args!("the scheduled consolidation failed: {error:#}"));
                }
                look = Instant::now() + self.interval().map_or(LOOK_EVERY, |interval| interval.min(LOOK_EVERY));
            }
        }
    }

    /// The cycle of one conversation. A turn that came meanwhile starts its idle time again.
    async fn sleep_idle(&self, session_id: &str, due: Instant) {
        let slept = if self.brain.is_enabled() { run(&self.ask(), &*self.parts, Trigger::Idle, Some(session_id)).await } else { Ok(Slept::Cancelled) };
        let mut used = self.used.lock();
        let Some(entry) = used.get_mut(session_id).filter(|used| used.at <= due) else { return };
        match slept {
            Ok(Slept::Busy) => entry.not_before = Instant::now() + RETRY,
            slept => {
                used.remove(session_id);
                if let Err(error) = slept {
                    LOG.warn(format_args!("a conversation did not go to sleep: {error:#}"));
                }
            }
        }
    }

    /// `None` when the schedule is off.
    fn interval(&self) -> Option<Duration> {
        let hours = self.config().consolidation_interval_hours;
        (hours > 0.0).then(|| Duration::from_secs_f64((hours * 3600.0).min(1e9)))
    }

    /// Consolidates when the last full cycle is older than the interval (`runConsolidationIfDue`); whether it did. The
    /// conversations of yesterday are closed first, so that they get their summary although no window ever closes one.
    pub async fn consolidate_if_due(&self) -> Result<bool> {
        let Some(interval) = self.interval().filter(|_| self.brain.is_enabled()) else { return Ok(false) };
        let last = last_full_cycle_at(&*self.brain.db()?)?;
        if last.is_some_and(|last| ((clock::now_ms() - last) as f64) < interval.as_secs_f64() * 1000.0) {
            return Ok(false);
        }
        done("closing old conversations", session_end::close_stale(&self.ask(), &*self.parts, STALE_HOURS).await);
        Ok(matches!(self.consolidate().await?, Slept::Done(_)))
    }

    /// A full cycle with what belongs around it (`consolidate`): a checkpoint before it, every `auto_checkpoint_interval`th
    /// time one after it, and the limit of the size of the file.
    pub async fn consolidate(&self) -> Result<Slept> {
        done("the checkpoint before consolidating", self.parts.before_consolidation());
        let start = Instant::now();
        let slept = run(&self.ask(), &*self.parts, Trigger::Timer, None).await?;
        if let Slept::Done(cycle) = &slept {
            self.after(cycle, start.elapsed())?;
        }
        Ok(slept)
    }

    fn after(&self, cycle: &Cycle, took: Duration) -> Result<()> {
        self.parts.consolidated(cycle, took);
        let db = self.brain.db()?;
        let config = db.config();
        audit::event(
            &db,
            "consolidation:completed",
            &json!({
                "promoted": cycle.promoted, "demoted": cycle.demoted, "pruned": cycle.pruned, "replayed": cycle.replayed,
                "strengthened": cycle.strengthened, "distilled": cycle.distilled, "edges_strengthened": cycle.edges_strengthened,
                "compressed": cycle.compressed, "sub_phases": cycle.sub_phases, "duration_ms": took.as_secs_f64() * 1000.0,
            }),
        );
        if config.auto_checkpoint_interval > 0.0 {
            let count = self.consolidations.fetch_add(1, Ordering::Relaxed) + 1;
            if count as f64 % config.auto_checkpoint_interval == 0.0 {
                done("the checkpoint after consolidating", snapshots::create(&db, &format!("auto-consolidation-{count}"), None, false).map(Some));
            }
        }
        // A window that stays open for weeks keeps the limit too, not only one that starts.
        done("the limit of the size", safety::enforce_size_cap(&db, safety::max_bytes(&config)));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::tests::{Asking, Script};
    use crate::store::sessions;
    use crate::testing::{audited, session, turn};
    use serde_json::Value;
    use std::path::PathBuf;

    const MINUTE: Duration = Duration::from_secs(60);

    /// A window, which opens the brain of the test for itself.
    fn window(asking: &Asking) -> Sleeper {
        let model = Arc::new(MemoryModel::default());
        Sleeper::new(Arc::new(Brain::new(asking.test.brain.path().to_owned())), model, Arc::new(()), CancellationToken::new())
    }

    fn asking(config: &[(&str, &str)]) -> Asking {
        let asking = Asking::new(None);
        let db = asking.db();
        config.iter().for_each(|(key, value)| db.save_config(key, value).unwrap());
        session(&db, "s");
        turn(&db, "s", "user", "The gateway retries twice.");
        drop(db);
        asking
    }

    /// How many cycles started with this trigger.
    fn cycles(asking: &Asking, trigger: &str) -> usize {
        audited(&asking.db(), "sleep:start").iter().filter(|details| details["trigger"] == trigger).count()
    }

    fn lock(asking: &Asking) -> PathBuf {
        safety::beside(asking.test.brain.path(), ".sleep.lock")
    }

    /// Runs `work` while the window watches.
    async fn watched(sleeper: &Sleeper, work: impl Future<Output = ()>) {
        tokio::select! {
            () = sleeper.watch() => panic!("it stopped watching"),
            () = work => {}
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_conversation_sleeps_once_it_was_quiet_for_half_an_hour() {
        let asking = asking(&[("consolidation_interval_hours", "0")]);
        let sleeper = window(&asking);
        watched(&sleeper, async {
            sleeper.note_activity("  ");
            sleeper.note_activity("s");
            tokio::time::sleep(20 * MINUTE).await;
            sleeper.note_activity("s");
            tokio::time::sleep(20 * MINUTE).await;
            assert_eq!(cycles(&asking, "idle"), 0, "a turn starts the time again");
            tokio::time::sleep(11 * MINUTE).await;
            assert_eq!(cycles(&asking, "idle"), 1);
            tokio::time::sleep(300 * MINUTE).await;
            assert_eq!((cycles(&asking, "idle"), sleeper.next_idle()), (1, None), "once");
        })
        .await;
        assert_eq!(asking.db().value::<String>("SELECT target_id FROM brain_audit_log WHERE action = 'sleep:start'", []).unwrap().as_deref(), Some("s"));
        assert_eq!(cycles(&asking, "timer"), 0, "the schedule is off");
    }

    #[tokio::test(start_paused = true)]
    async fn a_conversation_waits_while_another_window_sleeps() {
        let asking = asking(&[("consolidation_interval_hours", "0"), ("consolidate_active_session_minutes", "10")]);
        std::fs::create_dir(lock(&asking)).unwrap();
        let sleeper = window(&asking);
        watched(&sleeper, async {
            sleeper.note_activity("s");
            tokio::time::sleep(12 * MINUTE).await;
            assert_eq!(cycles(&asking, "idle"), 0);
            std::fs::remove_dir(lock(&asking)).unwrap();
            // The next look can be a little more than a minute away.
            tokio::time::sleep(2 * MINUTE).await;
            assert_eq!(cycles(&asking, "idle"), 1);
        })
        .await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_full_cycle_runs_when_the_last_one_on_record_is_old() {
        let asking = asking(&[]);
        let sleeper = window(&asking);
        let hours_ago = |hours: i64| (clock::now_ms() - hours * 3_600_000).to_string();
        watched(&sleeper, async {
            tokio::time::sleep(2 * MINUTE).await;
            assert!(cycles(&asking, "timer") == 0 && !sleeper.brain.is_open(), "not while the window opens");
            tokio::time::sleep(2 * MINUTE).await;
            assert_eq!(cycles(&asking, "timer"), 1, "it never ran");
            asking.db().save_config("sleep_last_full_cycle_at", &hours_ago(23)).unwrap();
            tokio::time::sleep(120 * MINUTE).await;
            assert_eq!(cycles(&asking, "timer"), 1);
            asking.db().save_config("sleep_last_full_cycle_at", &hours_ago(25)).unwrap();
            tokio::time::sleep(31 * MINUTE).await;
            assert_eq!(cycles(&asking, "timer"), 2);
        })
        .await;
        sleeper.cancel.cancel();
        sleeper.watch().await;
    }

    #[tokio::test]
    async fn a_brain_that_is_switched_off_does_not_sleep() {
        let asking = asking(&[]);
        let sleeper = window(&asking);
        sleeper.brain.set_enabled(false);
        assert!(!sleeper.brain.is_enabled() && !sleeper.consolidate_if_due().await.unwrap());
        sleeper.note_activity("s");
        sleeper.sleep_idle("s", Instant::now()).await;
        assert_eq!((cycles(&asking, "idle"), cycles(&asking, "timer"), sleeper.next_idle()), (0, 0, None));
    }

    #[tokio::test]
    async fn conversations_of_yesterday_are_closed_with_a_summary() {
        let asking = asking(&[]);
        {
            let db = asking.db();
            session(&db, "old");
            turn(&db, "old", "user", "The wren importer needs the batch flag.");
            db.run("UPDATE brain_sessions SET updated_at = datetime('now', '-25 hours') WHERE id = 'old'", []).unwrap();
        }
        assert!(window(&asking).consolidate_if_due().await.unwrap());
        let db = asking.db();
        let [old, new] = ["old", "s"].map(|id| sessions::get(&db, id).unwrap().unwrap());
        assert!(!old.is_active && old.summary.unwrap().contains("wren importer"));
        assert!(new.is_active && new.summary.is_none());
    }

    #[tokio::test]
    async fn what_belongs_around_a_consolidation() {
        #[derive(Default)]
        struct Parts(Mutex<Vec<String>>);
        impl SleepParts for Parts {
            fn before_consolidation(&self) -> Result<()> {
                self.0.lock().push("before".into());
                anyhow::bail!("no space left")
            }
            fn consolidated(&self, cycle: &Cycle, _: Duration) {
                self.0.lock().push(format!("after {:?}", cycle.trigger));
            }
        }
        let asking = asking(&[("auto_checkpoint_interval", "2")]);
        let parts = Arc::new(Parts::default());
        let sleeper = Sleeper { parts: parts.clone(), ..window(&asking) };
        for _ in 0..3 {
            assert!(matches!(sleeper.consolidate().await.unwrap(), Slept::Done(_)));
        }
        assert_eq!(parts.0.lock().concat(), "beforeafter Timer".repeat(3));
        std::fs::create_dir(lock(&asking)).unwrap();
        assert!(matches!(sleeper.consolidate().await.unwrap(), Slept::Busy));
        assert!(!sleeper.consolidate_if_due().await.unwrap());

        let db = asking.db();
        let done = audited(&db, "consolidation:completed");
        assert!(done.len() == 3 && done.iter().all(|details| details["sub_phases"]["promote"].is_number() && details["duration_ms"].is_number()));
        let names: Vec<Value> = db.values::<String>("SELECT label FROM brain_checkpoints", []).unwrap().into_iter().map(Value::from).collect();
        assert_eq!(names, ["auto-consolidation-2"]);
    }

    #[tokio::test]
    async fn the_model_of_the_window_is_asked() {
        let asking = asking(&[]);
        let script = Script::new([("", Ok("[]"))]);
        let sleeper = window(&asking);
        sleeper.model.set(Some(script.clone()));
        sleeper.sleep_idle("s", Instant::now()).await;
        assert_eq!((script.asked(), cycles(&asking, "idle")), (1, 1));
    }
}
