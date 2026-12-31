// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Looks after the stores: finds damage, repairs what can be repaired without a loss, and says how it goes
//! (`EnterpriseMonitor.ts`).
//!
//! 2.x counted errors and times in lists that nothing filled. Here they come from the audit log.

use super::CheckpointManager;
use crate::TEXTS;
use crate::engine::LOG;
use crate::engine::health::{Health, Repair, Severity};
use crate::folder::{Folder, Turn};
use crate::host::{Choice, Level};
use crate::store::audit::{self, Action, Outcome};
use crate::time::Time;
use knox_util::{clock, js};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::task::AbortHandle;

const HOUR: i64 = 60 * 60 * 1000;
const FIRST: Duration = Duration::from_secs(1);
const PERIOD: Duration = Duration::from_secs(5 * 60);

/// `SystemMetrics`. Times are in ms; errors, times and the rate are those of the last hour.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Metrics {
    pub checkpoints: usize,
    pub storage_bytes: u64,
    pub average_size: u64,
    pub sessions: usize,
    /// Changes that had to wait for another one.
    pub conflicts: usize,
    pub errors: usize,
    pub creation_time: f64,
    pub restore_time: f64,
    /// 0 to 1.
    pub success_rate: f64,
}

/// `HealthCheckResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct HealthReport {
    pub status: Severity,
    pub message: String,
    pub details: Vec<String>,
    pub recommendations: Vec<String>,
    pub metrics: Metrics,
}

impl HealthReport {
    fn new(status: Severity, metrics: Metrics) -> Self {
        Self { status, message: String::new(), details: Vec::new(), recommendations: Vec::new(), metrics }
    }

    fn add(&mut self, status: Severity, detail: String, recommendation: &str) {
        self.status = self.status.max(status);
        self.details.push(detail);
        if !recommendation.is_empty() {
            self.recommendations.push(recommendation.into());
        }
    }

    fn done(mut self) -> Self {
        let first = self.details.iter().take(2).cloned().collect::<Vec<_>>().join(", ");
        self.message = match self.status {
            Severity::Healthy => "Checkpoint system is operating normally".into(),
            Severity::Warning => format!("Checkpoint system has warnings: {first}"),
            Severity::Critical => format!("Checkpoint system has critical issues: {first}"),
        };
        self
    }

    fn describe_store(&mut self, health: &Health) {
        let severity = health.severity();
        let counted = |key: &str, count: usize| TEXTS.t_with(key, &[("count", &count)]);
        let run = |key: &str| TEXTS.t(key);
        if health.incomplete_journal {
            let id = health.journal_checkpoint_id.as_deref().unwrap_or("unknown");
            self.add(severity, TEXTS.t_with("checkpoint.monitor.incompleteJournal", &[("id", &id)]), &run("checkpoint.monitor.runJournalRecovery"));
        }
        for (key, count, recommendation) in [
            ("checkpoint.monitor.corruptManifests", health.corrupt_manifests.len(), "checkpoint.monitor.runIndexRebuild"),
            ("checkpoint.monitor.manifestsWithoutBlobs", health.manifests_without_blobs.len(), ""),
            ("checkpoint.monitor.missingBlobs", health.missing_blobs.len(), ""),
            ("checkpoint.monitor.orphanBlobs", health.orphan_blob_count, "checkpoint.monitor.runGcOrphans"),
            ("checkpoint.monitor.indexNeedsRebuild", usize::from(health.index_needs_rebuild), "checkpoint.monitor.runIndexRebuild"),
        ] {
            if count > 0 {
                self.add(severity, counted(key, count), &if recommendation.is_empty() { String::new() } else { run(recommendation) });
            }
        }
    }

    fn describe_work(&mut self, recent_conflicts: usize, sessions_are_old: bool) {
        if recent_conflicts > 10 {
            let detail = format!("High conflict rate: {recent_conflicts} conflicts in last hour");
            self.add(Severity::Warning, detail, "Review concurrent operation patterns");
        }
        if sessions_are_old {
            self.add(Severity::Healthy, "Old sessions detected".into(), "Consider session cleanup");
        }
        if self.metrics.errors > 5 {
            self.add(Severity::Warning, format!("High error rate: {} errors in last hour", self.metrics.errors), "Investigate error patterns");
        }
        if self.metrics.success_rate < 0.9 {
            let rate = js::to_fixed(self.metrics.success_rate * 100.0, 1);
            self.add(Severity::Warning, format!("Low success rate: {rate}%"), "Investigate operation failures");
        }
    }
}

/// Errors, times and the rate from the events of the last hour.
fn measure(events: &[audit::Event], since: i64) -> Metrics {
    let recent: Vec<&audit::Event> = events.iter().filter(|event| Time::parse(&event.timestamp).is_some_and(|time| time.0 >= since)).collect();
    let average = |action: Action| {
        let times: Vec<f64> = recent.iter().filter(|event| event.action == action).filter_map(|event| event.duration_ms).collect();
        if times.is_empty() { 0.0 } else { times.iter().sum::<f64>() / times.len() as f64 }
    };
    let errors = recent.iter().filter(|event| event.outcome == Outcome::Failure).count();
    let success_rate = if recent.is_empty() { 1.0 } else { 1.0 - errors as f64 / recent.len() as f64 };
    Metrics { errors, creation_time: average(Action::Create), restore_time: average(Action::Restore), success_rate, ..Metrics::default() }
}

/// What the user can do about damage (`RecoveryAction`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Journal,
    Index,
    Orphans,
    All,
    Sessions,
    Conflicts,
}

impl Recovery {
    pub const ALL: [Self; 6] = [Self::Journal, Self::Index, Self::Orphans, Self::All, Self::Sessions, Self::Conflicts];

    /// The keys of the name and the description, and how much it does.
    fn texts(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Journal => ("checkpoint.monitor.recoverJournal", "checkpoint.monitor.recoverJournalDesc", "high"),
            Self::Index => ("checkpoint.monitor.rebuildIndex", "checkpoint.monitor.rebuildIndexDesc", "high"),
            Self::Orphans => ("checkpoint.monitor.gcOrphans", "checkpoint.monitor.gcOrphansDesc", "medium"),
            Self::All => ("checkpoint.monitor.repairAll", "checkpoint.monitor.repairAllDesc", "high"),
            Self::Sessions => ("checkpoint.monitor.sessionRecovery", "checkpoint.monitor.sessionRecoveryDesc", "medium"),
            Self::Conflicts => ("checkpoint.monitor.conflictReset", "checkpoint.monitor.conflictResetDesc", "low"),
        }
    }
}

#[derive(Default)]
pub(super) struct Monitor {
    /// The last report about the active folder.
    last: Mutex<Option<HealthReport>>,
    task: Mutex<Option<AbortHandle>>,
}

impl Drop for Monitor {
    fn drop(&mut self) {
        if let Some(task) = self.task.get_mut().unwrap_or_else(PoisonError::into_inner) {
            task.abort();
        }
    }
}

impl CheckpointManager {
    /// Checks all folders soon and then from time to time, as long as there is a manager.
    pub(super) fn start_monitor(self: &Arc<Self>) {
        let manager = Arc::downgrade(self);
        let watch = async move {
            tokio::time::sleep(FIRST).await;
            loop {
                let Some(manager) = manager.upgrade() else { return };
                for folder in manager.folders() {
                    // A folder that is busy is looked at the next time.
                    if let Some(turn) = folder.try_turn("repair") {
                        manager.check(&folder, turn, true).await;
                    }
                }
                drop(manager);
                tokio::time::sleep(PERIOD).await;
            }
        };
        let task = tokio::spawn(watch).abort_handle();
        *self.monitor.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
    }

    /// Looks for damage of the active folder, and repairs it with `repair` (`performHealthCheck`).
    ///
    /// It takes a turn: 2.x looked while a restore ran, took its journal for one that was cut off and undid the restore.
    pub async fn check_health(&self, repair: bool) -> HealthReport {
        self.ready().await;
        let Some(folder) = self.active() else {
            let mut report = HealthReport::new(Severity::Healthy, Metrics { success_rate: 1.0, ..Metrics::default() });
            report.add(Severity::Critical, "Checkpoint manager is not ready".into(), "Restart checkpoint system");
            return report.done();
        };
        let turn = folder.turn("repair").await;
        self.check(&folder, turn, repair).await
    }

    /// The report of the last check of the active folder.
    pub fn last_health(&self) -> Option<HealthReport> {
        self.monitor.last.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    async fn check(&self, folder: &Arc<Folder>, turn: Turn, repair: bool) -> HealthReport {
        let now = clock::now_ms();
        let (conflicts, recent_conflicts) = (folder.waits_since(0), folder.waits_since(now - HOUR));
        let checked = folder.change_in(turn, move |engine| {
            let mut health = engine.health()?;
            if repair && health.is_fixable() {
                let damaged = !health.corrupt_manifests.is_empty();
                // A damaged checkpoint may need blobs that nothing else names.
                let garbage = health.orphan_blob_count > 0 && !damaged;
                let repaired = engine.repair(Repair { journal: health.incomplete_journal, index: health.index_needs_rebuild || damaged, garbage });
                LOG.info(format!("Repaired the checkpoint store of {}: {repaired:?}", engine.root));
                health = engine.health()?;
            }
            let events = audit::read(&engine.store).unwrap_or_else(|error| {
                LOG.debug(format!("Cannot read the checkpoint audit log: {error:#}"));
                Vec::new()
            });
            let sessions = engine.sessions();
            let is_old = |last_accessed: &str| Time::parse(last_accessed).is_some_and(|time| time.0 < now - HOUR);
            let statistics = engine.statistics();
            let metrics = Metrics {
                checkpoints: statistics.total_checkpoints,
                storage_bytes: statistics.total_storage_bytes,
                average_size: statistics.avg_checkpoint_size,
                sessions: sessions.len(),
                conflicts,
                ..measure(&events, now - HOUR)
            };
            let mut report = HealthReport::new(Severity::Healthy, metrics);
            report.describe_store(&health);
            report.describe_work(recent_conflicts, sessions.iter().any(|session| is_old(&session.last_accessed)));
            anyhow::Ok(report.done())
        });
        let report = checked.await.and_then(|report| report).unwrap_or_else(|error| {
            LOG.error(format!("Cannot check the checkpoint store: {error:#}"));
            let mut report = HealthReport::new(Severity::Healthy, Metrics { success_rate: 1.0, ..Metrics::default() });
            report.add(Severity::Warning, format!("Store health scan failed: {error:#}"), "Run checkpoint recovery");
            report.done()
        });
        if self.active().is_some_and(|active| Arc::ptr_eq(&active, folder)) {
            *self.monitor.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(report.clone());
        }
        report
    }

    /// The command that shows the health.
    pub async fn show_health(&self) {
        let report = self.check_health(true).await;
        let (level, status) = match report.status {
            Severity::Healthy => (Level::Info, "HEALTHY"),
            Severity::Warning => (Level::Warning, "WARNING"),
            Severity::Critical => (Level::Error, "CRITICAL"),
        };
        self.shared.host.notify(level, &format!("Health: {status}\n{}", report.message));
    }

    /// The command that shows the numbers.
    pub async fn show_health_metrics(&self) {
        let metrics = self.check_health(false).await.metrics;
        let info = [
            format!("Checkpoints: {}", metrics.checkpoints),
            format!("Sessions: {}", metrics.sessions),
            format!("Conflicts: {}", metrics.conflicts),
            format!("Success Rate: {}%", js::to_fixed(metrics.success_rate * 100.0, 1)),
            format!("Avg Creation Time: {}ms", js::to_fixed(metrics.creation_time, 0)),
        ];
        self.shared.host.notify(Level::Info, &TEXTS.t_with("checkpoint.monitor.checkpointMetrics", &[("info", &info.join("\n"))]));
    }

    /// Runs a recovery in the active folder and returns whether it helped.
    pub async fn recover(&self, recovery: Recovery) -> anyhow::Result<bool> {
        let repair = match recovery {
            Recovery::Journal => Repair { journal: true, index: false, garbage: false },
            Recovery::Index => Repair { journal: false, index: true, garbage: false },
            Recovery::Orphans => Repair { journal: false, index: false, garbage: true },
            Recovery::All => Repair::ALL,
            Recovery::Sessions => {
                self.clean_up_sessions(HOUR).await?;
                return Ok(true);
            }
            Recovery::Conflicts => {
                self.active_or_error()?.forget_waits();
                return Ok(true);
            }
        };
        self.change_active("repair", move |engine| {
            let before = engine.health()?;
            let repaired = engine.repair(repair);
            Ok(match recovery {
                Recovery::Journal => !before.incomplete_journal || repaired.journal_recovered,
                Recovery::Index => repaired.index_rebuilt,
                Recovery::Orphans => before.garbage_collected(&repaired, &engine.health()?),
                _ => !engine.health()?.is_fixable(),
            })
        })
        .await
    }

    /// The command that lets the user choose a recovery.
    pub async fn choose_recovery(&self) {
        let host = &self.shared.host;
        let choices = Recovery::ALL.map(|recovery| {
            let (name, description, severity) = recovery.texts();
            Choice { label: TEXTS.t(name), description: TEXTS.t(description), detail: format!("Severity: {severity}") }
        });
        let chosen = host.choose(&TEXTS.t("checkpoint.monitor.selectRecovery"), choices.into()).await;
        let Some(recovery) = chosen.and_then(|index| Recovery::ALL.get(index).copied()) else { return };
        let name = TEXTS.t(recovery.texts().0);
        host.notify(Level::Info, &TEXTS.t_with("checkpoint.monitor.executing", &[("name", &name)]));
        match self.recover(recovery).await {
            Ok(true) => host.notify(Level::Info, &TEXTS.t_with("checkpoint.monitor.recoveryCompleted", &[("name", &name)])),
            Ok(false) => host.notify(Level::Error, &TEXTS.t_with("checkpoint.monitor.recoveryFailed", &[("name", &name)])),
            Err(error) => host.notify(Level::Error, &TEXTS.t_with("checkpoint.monitor.recoveryError", &[("error", &format!("{error:#}"))])),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::health::MissingBlob;
    use crate::manager::SessionKind;
    use crate::testing::{Window, blob_names};
    use knox_util::testing::Patience;
    use std::fs;

    fn event(action: Action, outcome: Outcome, timestamp: &str, ms: f64) -> audit::Event {
        audit::Event { timestamp: timestamp.into(), duration_ms: Some(ms), ..audit::Event::new(action, outcome) }
    }

    #[test]
    fn numbers_are_those_of_the_last_hour() {
        let since = Time::parse("2026-08-17T10:00:00.000Z").unwrap().0;
        let events = [
            event(Action::Restore, Outcome::Failure, "2026-08-17T09:59:59.000Z", 9000.0),
            event(Action::Create, Outcome::Success, "2026-08-17T10:00:00.000Z", 150.0),
            event(Action::Restore, Outcome::Success, "2026-08-17T10:10:00.000Z", 300.0),
            event(Action::Restore, Outcome::Failure, "2026-08-17T10:20:00.000Z", 500.0),
            event(Action::Delete, Outcome::Success, "2026-08-17T10:30:00.000Z", 1.0),
        ];
        let metrics = measure(&events, since);
        assert_eq!((metrics.errors, metrics.creation_time, metrics.restore_time, metrics.success_rate), (1, 150.0, 400.0, 0.75));
        assert_eq!(measure(&events[..1], since).success_rate, 1.0);
    }

    #[test]
    fn reports_name_what_is_wrong() {
        let mut report = HealthReport::new(Severity::Healthy, Metrics { errors: 20, success_rate: 0.5, ..Metrics::default() });
        report.describe_work(11, true);
        let report = report.done();
        assert_eq!(report.status, Severity::Warning);
        assert_eq!(report.message, "Checkpoint system has warnings: High conflict rate: 11 conflicts in last hour, Old sessions detected");
        assert_eq!(report.details[2..], ["High error rate: 20 errors in last hour", "Low success rate: 50.0%"]);

        let mut report = HealthReport::new(Severity::Healthy, Metrics { errors: 5, success_rate: 0.9, ..Metrics::default() });
        report.describe_work(10, false);
        assert_eq!((report.status, report.details.len()), (Severity::Healthy, 0));
        let missing_blobs = vec![MissingBlob { checkpoint_id: "cp".into(), hash: "h".into() }];
        report.describe_store(&Health { missing_blobs, incomplete_journal: true, orphan_blob_count: 2, ..Health::default() });
        assert_eq!(report.status, Severity::Critical);
        assert_eq!(report.details, ["Incomplete restore journal for unknown", "1 referenced blob(s) are missing", "2 unreferenced blob(s)"]);
        assert_eq!(report.recommendations, ["Run recover incomplete restore", "Garbage-collect orphan blobs"]);
    }

    #[tokio::test]
    async fn a_check_repairs_what_it_can() {
        let window = Window::closed(&["a"], &[("a/x.ts", "1")]);
        let manager = &window.manager;
        assert_eq!(manager.check_health(true).await.details, ["Checkpoint manager is not ready"]);
        manager.open().await;
        let id = window.checkpoint("1").await;
        assert_eq!(manager.last_health(), None);
        let healthy = manager.check_health(true).await;
        assert_eq!((healthy.status, healthy.message.as_str()), (Severity::Healthy, "Checkpoint system is operating normally"));
        assert_eq!((healthy.metrics.checkpoints, healthy.metrics.errors, healthy.metrics.success_rate), (1, 0, 1.0));
        assert!(healthy.metrics.storage_bytes > 0);
        assert_eq!(manager.last_health(), Some(healthy));

        // A blob that nobody names.
        let engine = &manager.active().unwrap().engine;
        let orphan = engine.store.join("objects/aa").join("a".repeat(64));
        let write_orphan = || {
            fs::create_dir_all(orphan.parent().unwrap()).unwrap();
            fs::write(&orphan, "x").unwrap();
        };
        write_orphan();
        let report = manager.check_health(false).await;
        assert_eq!((report.status, report.details), (Severity::Warning, vec!["1 unreferenced blob(s)".into()]));
        assert!(orphan.exists());
        assert_eq!(manager.check_health(true).await.status, Severity::Healthy);
        assert!(!orphan.exists());

        // With a damaged manifest the blobs stay, because it may need them.
        window.write("a/x.ts", "2");
        window.checkpoint("2").await;
        fs::write(engine.manifest_path(&id), "{broken").unwrap();
        write_orphan();
        let blobs = blob_names(&engine.store).len();
        let report = manager.check_health(true).await;
        assert_eq!(report.status, Severity::Warning);
        assert_eq!(report.details[0], "1 corrupt checkpoint manifest(s)");
        assert_eq!(blob_names(&engine.store).len(), blobs);
    }

    #[tokio::test]
    async fn the_user_chooses_a_recovery() {
        let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
        let (manager, host) = (&window.manager, &window.host);
        // On a slow machine the check in the background would come now, and count as a conflict.
        manager.monitor.task.lock().unwrap().take().unwrap().abort();
        window.checkpoint("1").await;
        manager.use_session(SessionKind::Chat).await.unwrap();
        for recovery in Recovery::ALL {
            assert!(manager.recover(recovery).await.unwrap(), "{recovery:?}");
        }
        assert_eq!(manager.workspace_sessions().len(), 1, "the session is in use");
        manager.show_health().await;
        assert_eq!(host.take_shown(), ["Health: HEALTHY\nCheckpoint system is operating normally"]);
        manager.show_health_metrics().await;
        let shown = host.take_shown();
        assert!(shown[0].starts_with("Checkpoint Metrics:\nCheckpoints: 1\nSessions: 1\nConflicts: 0\nSuccess Rate: 100.0%\nAvg Creation Time: "), "{shown:?}");
        host.answers.lock().unwrap().push_back(3);
        manager.choose_recovery().await;
        let shown = host.take_shown();
        assert_eq!((shown.len(), shown[0].as_str()), (8, "Recover incomplete restore"));
        assert_eq!(shown[6..], ["Executing: Repair checkpoint store...", "✅ Recovery completed: Repair checkpoint store"]);
    }

    #[tokio::test]
    async fn changes_that_wait_are_counted() {
        let window = Window::open(&["a"], &[]).await;
        let folder = window.manager.active().unwrap();
        let turn = folder.turn("restore").await;
        let (waiting, other) = (
            folder.clone(),
            tokio::spawn({
                let folder = folder.clone();
                async move { drop(folder.turn("create").await) }
            }),
        );
        let patience = Patience::default();
        while waiting.waits_since(0) == 0 {
            patience.check();
            tokio::task::yield_now().await;
        }
        drop(turn);
        other.await.unwrap();
        assert_eq!((folder.waits_since(0), folder.waits_since(clock::now_ms() + 1000)), (1, 0));
        assert_eq!(window.manager.check_health(false).await.metrics.conflicts, 1);
        assert!(window.manager.recover(Recovery::Conflicts).await.unwrap());
        assert_eq!(folder.waits_since(0), 0);
    }
}
