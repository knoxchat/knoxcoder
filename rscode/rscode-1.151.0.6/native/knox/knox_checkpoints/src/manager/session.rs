// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which session makes checkpoints: the one checkpoint of each agent turn, the files that the agent wrote, and what a session
//! did, for the dashboard.

use super::CheckpointManager;
use super::smart::Smart;
use crate::engine::LOG;
use crate::engine::filter::{is_outside, posix};
use crate::model::ConversationContext;
use crate::store::audit::{self, Action, Outcome};
use crate::time::Time;
use knox_util::{clock, js};
use serde::Serialize;
use serde_with::skip_serializing_none;
use std::collections::HashMap;
use std::sync::{MutexGuard, PoisonError};

/// How many restores of the log are looked at.
const RESTORES: usize = 1000;

#[derive(Default)]
pub(super) struct Sessions {
    agent: Option<String>,
    workspace: Option<String>,
    /// The checkpoint of a turn, by session and turn.
    turns: HashMap<(String, String), String>,
    running: Option<Running>,
}

/// The agent session that runs now.
struct Running {
    session_id: String,
    started: Time,
    /// Somebody else logged it already, with more numbers.
    recorded: bool,
    most_files: usize,
    smart: Option<Smart>,
}

/// What a session did. Written to the audit log as an `ai_session` event.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionMetrics {
    pub session_id: String,
    pub started: Time,
    pub ended: Option<Time>,
    pub files_changed: usize,
    pub lines_added: Option<usize>,
    pub lines_deleted: Option<usize>,
    pub checkpoints_created: usize,
    pub rollbacks: Option<usize>,
    pub duration_ms: i64,
}

impl SessionMetrics {
    fn event(&self) -> audit::Event {
        let mut event = audit::Event::new(Action::AiSession, Outcome::Success).resource(&self.session_id);
        event.duration_ms = Some(self.duration_ms as f64);
        let counts = [
            ("filesChanged", Some(self.files_changed)),
            ("checkpointsCreated", Some(self.checkpoints_created)),
            ("linesAdded", self.lines_added),
            ("linesDeleted", self.lines_deleted),
            ("rollbacks", self.rollbacks),
        ];
        let event = counts.into_iter().filter_map(|(name, count)| Some((name, count?))).fold(event, |event, (name, count)| event.count(name, count));
        let event = event.detail("startedAt", self.started.to_string());
        match self.ended {
            Some(ended) => event.detail("endedAt", ended.to_string()),
            None => event,
        }
    }
}

/// `getChangesetStats`.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ChangesetStats {
    pub files_tracked: usize,
    pub changes_detected: usize,
    /// `agent`, `workspace` or `fallback`.
    pub mode: &'static str,
    pub session_id: Option<String>,
    pub tracked_files: Vec<String>,
}

fn turn_key(session_id: &str, turn_id: &str) -> (String, String) {
    (session_id.into(), turn_id.into())
}

impl CheckpointManager {
    fn sessions(&self) -> MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The session that runs with smart checkpoints, and when it began.
    pub(super) fn smart_session(&self) -> Option<(String, Time)> {
        let sessions = self.sessions();
        let running = sessions.running.as_ref().filter(|running| running.smart.is_some())?;
        Some((running.session_id.clone(), running.started))
    }

    pub(super) fn with_smart<T>(&self, read: impl FnOnce(&Smart) -> T) -> Option<T> {
        self.sessions().running.as_ref()?.smart.as_ref().map(read)
    }

    pub(super) fn set_smart_session(&self, smart: Smart) {
        if let Some(running) = &mut self.sessions().running {
            running.smart.get_or_insert(smart);
        }
    }

    /// Changes who the session is. New checkpoints name the agent session, or else that of the workspace.
    fn bind(&self, change: impl FnOnce(&mut Sessions)) {
        let mut sessions = self.sessions();
        change(&mut sessions);
        self.shared.set_session(sessions.agent.clone().or_else(|| sessions.workspace.clone()));
    }

    pub fn agent_session(&self) -> Option<String> {
        self.sessions().agent.clone()
    }

    pub fn bind_workspace_session(&self, session_id: &str) {
        self.bind(|sessions| sessions.workspace = Some(session_id.into()));
    }

    /// Ends the workspace session if it is `session_id`, or whatever it is.
    pub fn clear_workspace_session(&self, session_id: Option<&str>) {
        self.bind(|sessions| {
            if session_id.is_none_or(|id| id.is_empty() || sessions.workspace.as_deref() == Some(id)) {
                sessions.workspace = None;
            }
        });
    }

    pub async fn start_agent_session(&self, session_id: &str) {
        let is_other = self.sessions().running.as_ref().is_some_and(|running| running.session_id != session_id);
        if is_other {
            self.finish_session().await;
        }
        self.bind(|sessions| {
            sessions.agent = Some(session_id.into());
            sessions.begin(session_id);
        });
        LOG.info(format!("Agent session {session_id} starts"));
    }

    pub async fn stop_agent_session(&self) {
        self.finish_session().await;
        self.bind(|sessions| sessions.agent = None);
        LOG.info("The agent session ends");
    }

    /// Logs what the session did and forgets its turns and files.
    async fn finish_session(&self) {
        let written = self.tracked_files().len();
        let (running, turns) = {
            let mut sessions = self.sessions();
            (sessions.running.take(), std::mem::take(&mut sessions.turns).len())
        };
        self.clear_ai_files();
        let Some(running) = running.filter(|running| !running.recorded) else { return };
        let files_changed = running.most_files.max(written);
        // An idle session is not worth a line.
        if turns == 0 && files_changed == 0 {
            return;
        }
        let ended = Time(clock::now_ms());
        self.log_session(&SessionMetrics {
            session_id: running.session_id,
            started: running.started,
            ended: Some(ended),
            files_changed,
            checkpoints_created: turns,
            rollbacks: Some(self.rollbacks(running.started, ended).await),
            duration_ms: (ended.0 - running.started.0).max(0),
            ..SessionMetrics::default()
        })
        .await;
    }

    /// How often files were restored between two times (`countSessionRollbacks`).
    pub async fn rollbacks(&self, started: Time, ended: Time) -> usize {
        let restores = self.audit_trail(RESTORES, Some(Action::Restore)).await;
        let during =
            |event: &&audit::Event| event.outcome != Outcome::Failure && Time::parse(&event.timestamp).is_some_and(|time| (started..=ended).contains(&time));
        restores.iter().filter(during).count()
    }

    /// Logs a session with the numbers of the caller; the ones collected here are not logged too.
    pub async fn record_session(&self, metrics: &SessionMetrics) {
        if let Some(running) = &mut self.sessions().running {
            running.recorded = true;
        }
        self.log_session(metrics).await;
    }

    async fn log_session(&self, metrics: &SessionMetrics) {
        let Some(folder) = self.active() else { return };
        let event = metrics.event();
        if let Err(error) = folder.read(move |engine| engine.audit(event)).await {
            LOG.debug(format!("Cannot log the agent session: {error:#}"));
        }
    }

    /// The checkpoint of a turn, if there is one already.
    pub fn turn_checkpoint(&self, session_id: &str, turn_id: &str) -> Option<String> {
        self.sessions().turns.get(&turn_key(session_id, turn_id)).cloned()
    }

    /// Makes a checkpoint that exists already the one of a turn, so that the turn gets no second one (T4).
    pub fn adopt_turn_checkpoint(&self, session_id: &str, turn_id: &str, checkpoint_id: &str) {
        if session_id.is_empty() || turn_id.is_empty() || checkpoint_id.is_empty() || self.turn_checkpoint(session_id, turn_id).is_some() {
            return;
        }
        self.bind(|sessions| {
            sessions.agent.get_or_insert_with(|| session_id.into());
        });
        self.keep_turn(session_id, turn_id, checkpoint_id);
    }

    fn keep_turn(&self, session_id: &str, turn_id: &str, checkpoint_id: &str) {
        self.sessions().turns.insert(turn_key(session_id, turn_id), checkpoint_id.into());
        self.shared.host.attach_turn(session_id, checkpoint_id);
    }

    /// The checkpoint before the first tool of a turn that changes something.
    pub async fn ensure_turn_checkpoint(&self, session_id: &str, turn_id: &str, tool: &str) -> anyhow::Result<Option<String>> {
        if let Some(id) = self.turn_checkpoint(session_id, turn_id) {
            return Ok(Some(id));
        }
        self.bind(|sessions| {
            let agent = sessions.agent.get_or_insert_with(|| session_id.into()).clone();
            sessions.begin(&agent);
        });
        let context = ConversationContext {
            role: "agent-turn".into(),
            message_content: format!("Before {tool}"),
            timestamp: clock::now_iso(),
            index: 0,
            session_id: Some(session_id.into()),
            allow_empty: Some(true),
        };
        let (message, description) = (format!("soul-turn-{session_id}-{turn_id}"), format!("Agent turn before {tool}"));
        let intent = self.shared.host.turn_intent(session_id);
        let created = self.create_for_message(&message, Some(description), None, Some(context), intent).await?;
        if let Some(id) = &created {
            self.keep_turn(session_id, turn_id, id);
        }
        Ok(created)
    }

    /// Files that a tool of the agent wrote. They are the ones that agent checkpoints take.
    pub fn track_ai_files(&self, paths: &[String]) {
        for path in paths.iter().map(|path| js::trim(path)).filter(|path| !path.is_empty()) {
            let Some((folder, relative)) = self.locate(path) else { continue };
            let is_inside = !relative.is_empty() && relative != "." && !is_outside(&relative);
            folder.engine.track_ai_files([if is_inside { relative } else { posix(path) }]);
        }
        let tracked = self.tracked_files().len();
        if let Some(running) = &mut self.sessions().running {
            running.most_files = running.most_files.max(tracked);
        }
    }

    pub fn clear_ai_files(&self) {
        for folder in self.folders() {
            folder.engine.clear_ai_files();
        }
    }

    fn tracked_files(&self) -> Vec<String> {
        self.folders().iter().flat_map(|folder| folder.engine.ai_files()).collect()
    }

    pub fn changeset_stats(&self) -> ChangesetStats {
        let (tracked_files, session_id) = (self.tracked_files(), self.agent_session());
        let (written, deleted) = self.active().map(|folder| folder.engine.change_counts()).unwrap_or_default();
        ChangesetStats {
            files_tracked: tracked_files.len(),
            changes_detected: written + deleted,
            mode: if session_id.is_some() {
                "agent"
            } else if self.is_ready() {
                "workspace"
            } else {
                "fallback"
            },
            session_id,
            tracked_files,
        }
    }
}

impl Sessions {
    fn begin(&mut self, session_id: &str) {
        if self.running.as_ref().is_none_or(|running| running.session_id != session_id) {
            self.running = Some(Running { session_id: session_id.into(), started: Time(clock::now_ms()), recorded: false, most_files: 0, smart: None });
        }
    }
}
