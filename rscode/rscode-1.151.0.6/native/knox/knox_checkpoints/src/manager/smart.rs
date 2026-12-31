// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Sessions of an AI that another part of the editor runs: a checkpoint at the end, one between when wanted, and the numbers
//! of the session for the dashboard (`SmartCheckpointManager.ts`, CP-35).

use super::{CheckpointManager, SessionMetrics};
use crate::TEXTS;
use crate::engine::classify::is_binary_name;
use crate::engine::create::AgentOptions;
use crate::engine::diff::FileDiff;
use crate::engine::filter::CaptureFilter;
use crate::engine::preview::line_delta;
use crate::engine::{Engine, LOG};
use crate::host::Level;
use crate::settings::SmartSettings;
use crate::store::encoding::Encoding;
use crate::time::Time;
use knox_util::{clock, js};
use std::fs;
use std::path::Path;

/// A session with a final checkpoint.
#[derive(Clone, Debug)]
pub(super) struct Smart {
    /// What the numbers are compared with.
    baseline: Option<String>,
}

/// `SessionLineCounts`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Lines {
    files: usize,
    added: usize,
    deleted: usize,
}

/// Counts the changes of the files that the session wrote; of all files when it named none.
fn count_lines(files: &[FileDiff], written: &CaptureFilter) -> Lines {
    let is_binary = |encoding: &Option<String>| encoding.as_deref().is_some_and(|encoding| Encoding::parse(encoding).is_binary());
    files.iter().filter(|file| written.wants(&file.path)).fold(Lines::default(), |mut lines, file| {
        lines.files += 1;
        if !is_binary(&file.new_encoding) && !is_binary(&file.old_encoding) && !is_binary_name(&file.path) {
            let delta = line_delta(file.old_content.as_deref().unwrap_or_default(), file.new_content.as_deref().unwrap_or_default());
            lines.added += delta.additions as usize;
            lines.deleted += delta.deletions as usize;
        }
        lines
    })
}

fn measure(engine: &Engine, from: Option<&str>, to: Option<&str>) -> anyhow::Result<Option<Lines>> {
    let Some((from, to)) = from.zip(to) else { return Ok(None) };
    if from == to {
        return Ok(Some(Lines::default()));
    }
    let written = CaptureFilter::new(&engine.root, &engine.ai_files(), []);
    Ok(engine.diff(to, Some(from))?.map(|diff| count_lines(&diff.files, &written)))
}

impl CheckpointManager {
    pub fn smart_settings(&self) -> SmartSettings {
        SmartSettings::read(&*self.shared.host)
    }

    /// An AI starts to work on `files` (`onAgentStart`). Another session that still runs ends before.
    ///
    /// 2.x ended the other one after it had started this one, which ended this one too.
    pub async fn start_ai_session(&self, session_id: &str, files: &[String]) {
        self.ready().await;
        if self.smart_session().is_some_and(|(other, _)| other != session_id)
            && let Err(error) = self.finish_ai_session(None).await
        {
            LOG.warn(format!("Cannot end the AI session before: {error:#}"));
        }
        self.start_agent_session(session_id).await;
        if self.smart_settings().enabled {
            let baseline = match self.newest() {
                Some(id) => Some(id),
                None => {
                    let options = AgentOptions {
                        description: Some(format!("AI session start {session_id}")),
                        tags: vec!["smart".into(), "ai-session-start".into()],
                        session_id: Some(session_id.into()),
                        ..AgentOptions::default()
                    };
                    self.create_for_agent(options).await.unwrap_or_else(|error| {
                        LOG.error(format!("Cannot make the first checkpoint of the AI session: {error:#}"));
                        self.shared.host.notify(Level::Warning, &TEXTS.t("checkpoint.smart.failedStartSession"));
                        None
                    })
                }
            };
            self.set_smart_session(Smart { baseline });
        }
        self.track_smart_files(files);
    }

    fn newest(&self) -> Option<String> {
        self.active()?.engine.history().into_iter().max_by_key(|checkpoint| checkpoint.created).map(|checkpoint| checkpoint.id)
    }

    /// The AI is about to change these files (`onFilesAboutToChange`). Returns those that are too large to follow.
    pub fn track_smart_files(&self, files: &[String]) -> Vec<String> {
        let settings = self.smart_settings();
        let limit = settings.max_file_size_kb.saturating_mul(1024);
        let is_large = |path: &str| {
            let full = self.locate(js::trim(path)).map(|(folder, relative)| Path::new(&folder.engine.root).join(relative));
            settings.enabled && limit > 0 && full.and_then(|path| fs::metadata(path).ok()).is_some_and(|data| data.len() > limit)
        };
        let (large, tracked): (Vec<String>, Vec<String>) = files.iter().cloned().partition(|path| is_large(path));
        for path in &large {
            LOG.warn(format!("{path} is larger than {} KB, so that the AI session does not follow it", settings.max_file_size_kb));
        }
        self.track_ai_files(&tracked);
        large
    }

    /// A checkpoint of what the AI did until now, if it changed something (`onFilesChanged`).
    pub async fn create_ai_checkpoint(&self, description: Option<&str>) -> anyhow::Result<Option<String>> {
        self.ready().await;
        if self.smart_session().is_some() && self.changeset_stats().files_tracked == 0 || !self.has_changes().await? {
            return Ok(None);
        }
        self.create_smart(description.unwrap_or("AI file modifications"), "ai-changes").await
    }

    /// 2.x made only one checkpoint for a session and returned it again for the later ones.
    async fn create_smart(&self, description: &str, tag: &str) -> anyhow::Result<Option<String>> {
        let session = self.agent_session();
        let mut options = AgentOptions {
            description: Some(description.into()),
            tags: vec![tag.into()],
            message_id: Some(format!("{}-{}", session.as_deref().unwrap_or("agent"), clock::now_ms())),
            session_id: session,
            ..AgentOptions::default()
        };
        if self.smart_settings().enabled {
            options.description = Some(format!("Smart: {description}"));
            options.tags = vec!["smart".into(), "ai".into(), tag.into()];
        }
        self.create_for_agent(options).await
    }

    /// The AI is done (`onAgentComplete`): one last checkpoint, and the numbers go to the audit log.
    pub async fn stop_ai_session(&self, description: Option<&str>) -> anyhow::Result<Option<String>> {
        self.finish_ai_session(Some(description.filter(|text| !text.is_empty()).unwrap_or("AI agent task completed"))).await
    }

    /// The user goes on alone (`enterChatMode`). Without files there is no last checkpoint.
    pub async fn enter_chat_mode(&self) -> anyhow::Result<()> {
        if self.smart_session().is_some() { self.finish_ai_session(None).await.map(drop) } else { Ok(()) }
    }

    async fn finish_ai_session(&self, description: Option<&str>) -> anyhow::Result<Option<String>> {
        let Some((session_id, started)) = self.smart_session() else {
            // There is no session, or smart checkpoints are off.
            let id = match description {
                Some(description) => self.create_smart(description, "ai-complete").await?,
                None => None,
            };
            self.stop_agent_session().await;
            return Ok(id);
        };
        let files = self.changeset_stats().files_tracked;
        let last = match description {
            Some(description) => self.create_smart(description, "ai-complete").await,
            None if files > 0 => self.create_smart(&format!("Session {session_id} completed"), "ai-complete").await,
            None => Ok(None),
        };
        // The session ends, whether it has a checkpoint or not.
        if self.smart_settings().enable_metrics {
            let (baseline, end) = (self.smart_baseline(), last.as_ref().ok().cloned().flatten());
            let checkpoints_created = usize::from(end.is_some());
            let lines = self.read_active(move |engine| measure(engine, baseline.as_deref(), end.as_deref())).await.unwrap_or_else(|error| {
                LOG.debug(format!("Cannot count the lines of the AI session: {error:#}"));
                None
            });
            let ended = Time(clock::now_ms());
            let metrics = SessionMetrics {
                session_id,
                started,
                ended: Some(ended),
                files_changed: lines.map_or(files, |lines| lines.files),
                lines_added: lines.map(|lines| lines.added),
                lines_deleted: lines.map(|lines| lines.deleted),
                checkpoints_created,
                rollbacks: Some(self.rollbacks(started, ended).await),
                duration_ms: (ended.0 - started.0).max(0),
            };
            self.record_session(&metrics).await;
        }
        self.stop_agent_session().await;
        last
    }

    fn smart_baseline(&self) -> Option<String> {
        self.with_smart(|smart| smart.baseline.clone()).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::diff::Status;
    use crate::manager::DirectRestore;
    use crate::testing::Window;
    use knox_types::protocol::host::AiSessionMetrics;
    use serde_json::json;

    fn files(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|path| (*path).into()).collect()
    }

    async fn sessions(window: &Window) -> Vec<AiSessionMetrics> {
        window.manager.read_active(|engine| engine.dashboard(Some(30.0))).await.unwrap().ai_session_metrics
    }

    #[test]
    fn lines_of_the_written_files_are_counted() {
        let file = |path: &str, old: &str, new: &str| FileDiff {
            path: path.into(),
            status: Status::Modified,
            old_path: None,
            old_content: Some(old.into()),
            new_content: Some(new.into()),
            old_encoding: Some("utf8".into()),
            new_encoding: Some("utf8".into()),
        };
        let all = [
            file("a.ts", "one\n", "one\ntwo\nthree\n"),
            file("src/b.ts", "keep\ngone\n", "keep\n"),
            file("ignored.ts", "a\n", "a\nb\n"),
            file("src/i.png", "a\n", "a\nb\n"),
        ];
        let written = |paths: &[&str]| CaptureFilter::new("/w", &files(paths), []);
        assert_eq!(count_lines(&all, &written(&["a.ts", "/w/src"])), Lines { files: 3, added: 2, deleted: 1 });
        assert_eq!(count_lines(&all, &written(&[])).files, 4);
    }

    #[tokio::test]
    async fn a_session_ends_with_a_checkpoint_and_its_numbers() {
        let window = Window::open(&["a"], &[("a/a.ts", "a\n"), ("a/b.ts", "b\nkeep\n")]).await;
        let manager = &window.manager;
        window.checkpoint("before").await;
        manager.start_ai_session("two-files", &[]).await;
        assert_eq!(manager.create_ai_checkpoint(None).await.unwrap(), None, "no file is named");
        window.write("a/a.ts", "a\nextra\nmore\n");
        window.write("a/b.ts", "b\n");
        assert_eq!(manager.track_smart_files(&files(&["a.ts", " b.ts "])), files(&[]));
        let stats = manager.changeset_stats();
        assert_eq!((stats.files_tracked, stats.mode), (2, "agent"));
        let between = manager.create_ai_checkpoint(None).await.unwrap().unwrap();
        window.write("a/a.ts", "a\nextra\nmore\nand more\n");
        let last = manager.stop_ai_session(None).await.unwrap().unwrap();
        let engine = &manager.active().unwrap().engine;
        let named = [&between, &last].map(|id| engine.find(id).unwrap());
        assert_eq!(named.each_ref().map(|checkpoint| checkpoint.description.as_str()), ["Smart: AI file modifications", "Smart: AI agent task completed"]);
        assert_eq!(named[1].tags.as_deref().unwrap(), ["smart", "ai", "ai-complete"]);
        assert_eq!(manager.agent_session(), None);

        let sessions = sessions(&window).await;
        assert_eq!(sessions.len(), 1, "it is logged once");
        let session = &sessions[0];
        assert_eq!((session.files_changed, session.lines_added, session.lines_deleted), (2, Some(3), Some(1)));
        assert_eq!((session.checkpoints_created, session.rollbacks), (1, Some(0)));
    }

    #[tokio::test]
    async fn restores_during_a_session_are_rollbacks() {
        let window = Window::open(&["a"], &[("a/a.ts", "1\n")]).await;
        let manager = &window.manager;
        // Without a checkpoint the session makes one.
        manager.start_ai_session("rollback", &files(&["a.ts"])).await;
        let start = manager.newest().unwrap();
        assert_eq!(manager.active().unwrap().engine.find(&start).unwrap().description, "AI session start rollback");
        window.write("a/a.ts", "999\n");
        assert!(manager.restore_direct(&start, DirectRestore::default()).await.success);
        manager.enter_chat_mode().await.unwrap();
        manager.enter_chat_mode().await.unwrap();
        let sessions = sessions(&window).await;
        assert_eq!((sessions.len(), sessions[0].rollbacks), (1, Some(1)));
    }

    #[tokio::test]
    async fn another_session_ends_the_one_before() {
        let window = Window::open(&["a"], &[("a/a.ts", "1\n")]).await;
        let manager = &window.manager;
        window.checkpoint("before").await;
        manager.start_ai_session("one", &files(&["a.ts"])).await;
        window.write("a/a.ts", "2\n");
        manager.start_ai_session("two", &[]).await;
        assert_eq!(manager.agent_session().as_deref(), Some("two"));
        assert_eq!(manager.active().unwrap().engine.history().last().unwrap().description, "Smart: Session one completed");
        assert_eq!(sessions(&window).await.len(), 1);
    }

    #[tokio::test]
    async fn large_files_are_left_out_and_without_smart_checkpoints_nothing_is_special() {
        let window = Window::open(&["a"], &[("a/a.ts", "1\n"), ("a/big.bin", &"a".repeat(2048))]).await;
        let manager = &window.manager;
        window.host.set("knox.checkpoints.smart.maxFileSizeKB", json!(1));
        assert_eq!(manager.track_smart_files(&[window.path("a/a.ts"), window.path("a/big.bin")]), [window.path("a/big.bin")]);
        assert_eq!(manager.changeset_stats().tracked_files, ["a.ts"]);

        window.host.set("knox.checkpoints.smart.enabled", json!(false));
        assert_eq!(manager.track_smart_files(&files(&["big.bin"])), files(&[]));
        manager.start_ai_session("plain", &[]).await;
        let id = manager.stop_ai_session(Some("done")).await.unwrap().unwrap();
        let checkpoint = manager.active().unwrap().engine.find(&id).unwrap();
        assert_eq!((checkpoint.description.as_str(), checkpoint.tags.unwrap()), ("done", files(&["ai-complete"])));
    }
}
