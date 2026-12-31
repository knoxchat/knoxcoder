// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checkpoints that nobody asked for: after many changes, after a long time and before a risky tool. And the steps back and
//! forth through all checkpoints (`AutoCheckpointSystem.ts`).

use super::CheckpointManager;
use crate::TEXTS;
use crate::engine::undo::Step;
use crate::engine::{Engine, LOG};
use crate::host::Level;
use crate::settings::AutoSettings;
use crate::store::durable::UndoStack;
use chrono::Local;
use indexmap::IndexSet;
use knox_util::{clock, js};
use regex::Regex;
use serde_json::json;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::task::AbortHandle;
use tokio::time::{Instant, timeout, timeout_at};

/// Build output, version control and caches change all the time.
static NOISE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\\/](node_modules|\.git|dist|build|out|target|coverage|\.knox|\.knox-debug|__pycache__)[\\/]").expect("a constant"));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reason {
    Changes,
    Time,
    Risky,
}

impl Reason {
    fn describe(self, files: &IndexSet<String>) -> String {
        let time = Local::now().format("%H:%M");
        let names = summarize(files);
        match self {
            Self::Changes if files.len() == 1 => format!("Auto: {names} changed at {time}"),
            Self::Changes => format!("Auto: {} files changed ({names}) at {time}", files.len()),
            Self::Time if names.is_empty() => format!("Auto: Periodic checkpoint at {time}"),
            Self::Time => format!("Auto: Periodic checkpoint ({names}) at {time}"),
            Self::Risky => format!("Auto: Safety checkpoint at {time}"),
        }
    }
}

/// Up to two names, so that the checkpoint is recognized in the list.
fn summarize(files: &IndexSet<String>) -> String {
    let names: Vec<&str> = files.iter().take(2).map(|path| path.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(path)).collect();
    let extra = files.len() - names.len();
    let names = names.join(", ");
    if extra > 0 { format!("{names} +{extra} more") } else { names }
}

/// Whether it is time for a checkpoint, `since` ms after the last one with `changes` changed files.
fn due(settings: &AutoSettings, since: i64, changes: usize) -> Option<Reason> {
    let since = u64::try_from(since).unwrap_or(0);
    if !settings.enabled || since < settings.min_interval_ms || changes == 0 {
        return None;
    }
    if changes >= settings.file_change_threshold {
        return Some(Reason::Changes);
    }
    (since >= settings.max_interval_ms).then_some(Reason::Time)
}

pub(super) struct Auto {
    changed: Notify,
    /// The files that changed since the last automatic checkpoint.
    pending: Mutex<IndexSet<String>>,
    /// When the last automatic checkpoint was made. Held while one is made.
    last: tokio::sync::Mutex<i64>,
    task: Mutex<Option<AbortHandle>>,
}

impl Default for Auto {
    fn default() -> Self {
        Self { changed: Notify::new(), pending: Mutex::default(), last: tokio::sync::Mutex::new(clock::now_ms()), task: Mutex::default() }
    }
}

impl Drop for Auto {
    fn drop(&mut self) {
        if let Some(task) = self.task.get_mut().unwrap_or_else(PoisonError::into_inner) {
            task.abort();
        }
    }
}

impl Auto {
    fn pending(&self) -> MutexGuard<'_, IndexSet<String>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits until changes are over for a moment, or until the interval has passed.
    async fn wait(&self, settings: &AutoSettings) {
        let end = Instant::now() + Duration::from_millis(settings.min_interval_ms.max(1));
        let quiet = Duration::from_millis(settings.debounce_ms);
        if timeout_at(end, self.changed.notified()).await.is_ok() {
            while Instant::now() < end && timeout(quiet, self.changed.notified()).await.is_ok() {}
        }
    }
}

impl CheckpointManager {
    pub fn auto_settings(&self) -> AutoSettings {
        AutoSettings::read(&*self.shared.host)
    }

    pub async fn set_auto_enabled(&self, enabled: bool) -> anyhow::Result<()> {
        self.shared.host.set_setting("knox.checkpoints.auto.enabled", Some(json!(enabled))).await
    }

    /// The command that turns automatic checkpoints on and off.
    pub async fn toggle_auto(&self) {
        let enabled = !self.auto_settings().enabled;
        match self.set_auto_enabled(enabled).await {
            Ok(()) => {
                let status = TEXTS.t(if enabled { "checkpoint.auto.on" } else { "checkpoint.auto.off" });
                self.shared.host.notify(Level::Info, &TEXTS.t_with("checkpoint.auto.toggled", &[("status", &status)]));
            }
            Err(error) => self.shared.host.notify(Level::Error, &format!("{error:#}")),
        }
    }

    /// Looks from time to time whether a checkpoint is due, as long as there is a manager.
    pub(super) fn start_auto(self: &Arc<Self>) {
        let (manager, auto) = (Arc::downgrade(self), self.auto.clone());
        let look = async move {
            loop {
                let Some(settings) = manager.upgrade().map(|manager| manager.auto_settings()) else { return };
                auto.wait(&settings).await;
                let Some(manager) = manager.upgrade() else { return };
                manager.create_if_due().await;
            }
        };
        let task = tokio::spawn(look).abort_handle();
        *self.auto.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
    }

    /// A file changed on the disk.
    pub(super) fn note_auto_change(&self, path: &str) {
        if !NOISE.is_match(path) && self.auto_settings().enabled {
            self.auto.pending().insert(path.into());
            self.auto.changed.notify_one();
        }
    }

    /// `checkAutoCheckpointTrigger`.
    async fn create_if_due(&self) -> Option<String> {
        // T4, MC-60: the turn of the agent has its own checkpoint.
        if self.agent_session().is_some_and(|session| self.shared.host.turn_intent(&session).is_some()) {
            self.auto.pending().clear();
            return None;
        }
        let mut last = self.auto.last.lock().await;
        let changes = self.auto.pending().len();
        let reason = due(&self.auto_settings(), clock::now_ms() - *last, changes)?;
        self.create_auto(reason, &mut last).await
    }

    async fn create_auto(&self, reason: Reason, last: &mut i64) -> Option<String> {
        let files = self.auto.pending().clone();
        let description = reason.describe(&files);
        let id = match self.create_for_message(&format!("auto-{}", clock::now_ms()), Some(description.clone()), None, None, None).await {
            Ok(id) => id,
            Err(error) => {
                LOG.error(format!("Cannot make an automatic checkpoint: {error:#}"));
                return None;
            }
        };
        // Files that changed meanwhile stay for the next one. Without a checkpoint nothing was different after all.
        self.auto.pending().retain(|path| !files.contains(path));
        *last = clock::now_ms();
        if id.is_some() && self.auto_settings().show_notifications {
            self.shared.host.notify(Level::Info, &TEXTS.t_with("checkpoint.auto.created", &[("description", &description)]));
        }
        id
    }

    /// The safety checkpoint before a tool that changes files (`onBeforeRiskyOperation`). It becomes the one of the turn.
    pub async fn before_risky_tool(&self, session_id: Option<&str>, turn_id: Option<&str>) -> Option<String> {
        let turn = session_id.zip(turn_id);
        let existing = || turn.and_then(|(session, turn)| self.turn_checkpoint(session, turn));
        if let Some(id) = existing() {
            return Some(id);
        }
        let settings = self.auto_settings();
        if !settings.enabled || !settings.checkpoint_before_risky {
            return None;
        }
        let mut last = self.auto.last.lock().await;
        if let Some(id) = existing() {
            return Some(id);
        }
        if u64::try_from(clock::now_ms() - *last).unwrap_or(0) < settings.min_interval_ms {
            return None;
        }
        let id = self.create_auto(Reason::Risky, &mut last).await?;
        if let Some((session, turn)) = turn {
            self.adopt_turn_checkpoint(session, turn, &id);
        }
        Some(id)
    }

    /// The steps of the active folder.
    pub fn undo_stack(&self) -> Option<UndoStack> {
        Some(self.active()?.engine.undo_stack())
    }

    /// Goes back to the checkpoint before, and the memory with it.
    pub async fn undo(&self) -> bool {
        self.step(Engine::undo, ["checkpoint.auto.noPrevious", "checkpoint.auto.undoneTo", "checkpoint.auto.failedUndo"]).await
    }

    pub async fn redo(&self) -> bool {
        self.step(Engine::redo, ["checkpoint.auto.noRedo", "checkpoint.auto.redoneTo", "checkpoint.auto.failedRedo"]).await
    }

    /// Goes to a place of the undo stack.
    pub async fn jump(&self, index: usize) -> bool {
        self.step(move |engine| engine.jump(index), ["checkpoint.notFound", "checkpoint.auto.undoneTo", "checkpoint.auto.failedUndo"]).await
    }

    async fn step(&self, step: impl FnOnce(&Engine) -> anyhow::Result<Option<Step>> + Send + 'static, [nothing, done, failed]: [&'static str; 3]) -> bool {
        let host = &self.shared.host;
        match self.change_active("restore", step).await {
            Ok(Some(step)) => {
                if let Some(checkpoint) = self.folder_of(&step.checkpoint_id).and_then(|folder| folder.engine.find(&step.checkpoint_id)) {
                    self.announce(checkpoint, step.restored, step.removed, true).await;
                }
                host.notify(Level::Info, &TEXTS.t_with(done, &[("id", &js::truncate(&step.checkpoint_id, 8))]));
                true
            }
            Ok(None) => {
                host.notify(Level::Warning, &TEXTS.t(nothing));
                false
            }
            Err(error) => {
                LOG.error(format!("Cannot step through the checkpoints: {error:#}"));
                host.notify(Level::Error, &TEXTS.t_with(failed, &[("error", &format!("{error:#}"))]));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChangeType;
    use crate::testing::Window;

    fn files(names: &[&str]) -> IndexSet<String> {
        names.iter().map(|name| format!("/w/{name}")).collect()
    }

    /// Settings under which everything is due at once.
    async fn window(threshold: usize) -> Window {
        let window = Window::open(&["a"], &[("a/x.ts", "1"), ("a/y.ts", "1")]).await;
        let settings = [("minIntervalMs", json!(0)), ("fileChangeThreshold", json!(threshold)), ("showNotifications", json!(true))];
        for (key, value) in settings {
            window.host.set(&format!("knox.checkpoints.auto.{key}"), value);
        }
        window
    }

    fn change(window: &Window, path: &str, text: &str) {
        window.write(path, text);
        window.manager.file_changed(&window.path(path), ChangeType::Modified);
    }

    #[test]
    fn a_checkpoint_is_due_after_changes_or_time() {
        let settings = AutoSettings { min_interval_ms: 60_000, max_interval_ms: 300_000, file_change_threshold: 5, ..AutoSettings::default() };
        for (since, changes, expected) in [
            (59_999, 10, None),
            (-5, 10, None),
            (60_000, 4, None),
            (60_000, 5, Some(Reason::Changes)),
            (300_000, 1, Some(Reason::Time)),
            (300_000, 9, Some(Reason::Changes)),
            (300_000, 0, None),
        ] {
            assert_eq!(due(&settings, since, changes), expected, "{since} {changes}");
            assert_eq!(due(&AutoSettings { enabled: false, ..settings }, since, changes), None);
        }
    }

    #[test]
    fn descriptions_name_the_files() {
        let time = Regex::new(r"\d\d:\d\d$").unwrap();
        for (reason, names, expected) in [
            (Reason::Changes, &["a.ts"][..], "Auto: a.ts changed at "),
            (Reason::Changes, &["a.ts", "s/b.ts", "c.ts", "d.ts", "e.ts"], "Auto: 5 files changed (a.ts, b.ts +3 more) at "),
            (Reason::Time, &[], "Auto: Periodic checkpoint at "),
            (Reason::Time, &["a.ts", "b.ts"], "Auto: Periodic checkpoint (a.ts, b.ts) at "),
            (Reason::Risky, &["a.ts"], "Auto: Safety checkpoint at "),
        ] {
            assert_eq!(time.replace(&reason.describe(&files(names)), ""), expected);
        }
    }

    #[tokio::test]
    async fn changes_make_a_checkpoint() {
        let window = window(2).await;
        let manager = &window.manager;
        window.checkpoint("start").await;
        change(&window, "a/x.ts", "2");
        for noise in ["a/node_modules/m/i.js", "a/.git/HEAD", "a/out/x.js"] {
            manager.note_auto_change(&window.path(noise));
        }
        assert_eq!(manager.create_if_due().await, None);
        change(&window, "a/y.ts", "2");
        let id = manager.create_if_due().await.unwrap();
        let checkpoint = manager.active().unwrap().engine.find(&id).unwrap();
        assert!(checkpoint.description.starts_with("Auto: 2 files changed (x.ts, y.ts) at "), "{}", checkpoint.description);
        assert!(checkpoint.message_id.unwrap().starts_with("auto-"));
        assert_eq!(window.host.take_shown(), [format!("Auto-checkpoint created: {}", checkpoint.description)]);
        assert!(manager.auto.pending().is_empty());

        window.manager.set_auto_enabled(false).await.unwrap();
        change(&window, "a/y.ts", "3");
        assert!(manager.auto.pending().is_empty());
        manager.toggle_auto().await;
        assert!(manager.auto_settings().enabled);
        assert_eq!(window.host.take_shown(), ["Auto-checkpoints enabled"]);
    }

    #[tokio::test]
    async fn the_background_task_waits_for_quiet() {
        let window = window(2).await;
        window.host.set("knox.checkpoints.auto.minIntervalMs", json!(200));
        window.host.set("knox.checkpoints.auto.debounceMs", json!(20));
        *window.manager.auto.last.lock().await = 0;
        // The task still waits with the settings from before.
        window.manager.start_auto();
        window.checkpoint("start").await;
        change(&window, "a/x.ts", "2");
        change(&window, "a/y.ts", "2");
        for _ in 0..200 {
            if window.manager.active().unwrap().engine.history().len() == 2 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("no automatic checkpoint");
    }

    #[tokio::test]
    async fn an_agent_turn_has_only_its_own_checkpoint() {
        let window = window(1).await;
        let manager = &window.manager;
        manager.start_agent_session("s").await;
        change(&window, "a/x.ts", "2");
        assert_eq!(manager.create_if_due().await, None);
        assert!(manager.auto.pending().is_empty());

        let id = manager.before_risky_tool(Some("s"), Some("t1")).await.unwrap();
        assert_eq!(manager.turn_checkpoint("s", "t1").as_deref(), Some(id.as_str()));
        assert!(manager.active().unwrap().engine.find(&id).unwrap().description.starts_with("Auto: Safety checkpoint at "));
        assert_eq!(manager.before_risky_tool(Some("s"), Some("t1")).await, Some(id));

        window.write("a/x.ts", "3");
        window.host.set("knox.checkpoints.auto.minIntervalMs", json!(60_000));
        assert_eq!(manager.before_risky_tool(Some("s"), Some("t2")).await, None, "there was one just now");
        window.host.set("knox.checkpoints.auto.minIntervalMs", json!(0));
        window.host.set("knox.checkpoints.auto.checkpointBeforeRisky", json!(false));
        assert_eq!(manager.before_risky_tool(Some("s"), Some("t2")).await, None);
    }

    #[tokio::test]
    async fn steps_say_what_they_did() {
        let window = Window::open(&["a"], &[("a/x.ts", "1")]).await;
        let manager = &window.manager;
        assert!(!manager.undo().await && !manager.redo().await && !manager.jump(3).await);
        assert_eq!(window.host.take_shown(), ["No previous checkpoint to undo to", "No checkpoint to redo to", "Checkpoint not found"]);
        let first = window.checkpoint("1").await;
        window.write("a/x.ts", "2");
        let second = window.checkpoint("2").await;
        assert!(manager.undo().await);
        assert_eq!(window.read("a/x.ts"), "1");
        assert!(manager.redo().await);
        assert_eq!(window.read("a/x.ts"), "2");
        assert_eq!(window.host.take_shown(), [format!("Undone to checkpoint {}", &first[..8]), format!("Redone to checkpoint {}", &second[..8])]);
        let news = std::mem::take(&mut *window.host.restored.lock().unwrap());
        assert_eq!(news.iter().map(|news| (news.checkpoint_id.as_str(), news.rewind_memory)).collect::<Vec<_>>(), [(first.as_str(), true), (&second, true)]);
        assert_eq!(manager.undo_stack().unwrap().stack, [first, second]);
    }
}
