// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Restores with everything around them: the turn of the folder, the questions, the messages, and the news for the app
//! (`chatRestoreOps.ts`, `lifecycle.ts`).

use super::CheckpointManager;
use crate::TEXTS;
use crate::engine::format::age;
use crate::engine::restore::{FilesRestored, OnConflict, RestoreOptions, Restored};
use crate::engine::{Engine, LOG};
use crate::folder::{Folder, Turn};
use crate::host::{Choice, Level, MemoryRewind, Question, RestoredCheckpoint};
use crate::model::Checkpoint;
use anyhow::anyhow;
use knox_types::checkpoint::{RestorePreviewFile, RestoreResult, SkippedFile};
use knox_util::js;
use std::sync::Arc;

/// Options of [`CheckpointManager::restore_direct`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirectRestore {
    pub rewind_memory: bool,
    /// Shows no messages.
    pub silent: bool,
    /// Leaves files alone that the checkpoint does not have.
    pub keep_extra: bool,
}

impl CheckpointManager {
    fn folder_to_restore(&self, id: &str) -> anyhow::Result<Arc<Folder>> {
        self.folder_of(id).ok_or_else(|| anyhow!(TEXTS.t("checkpoint.notFound")))
    }

    /// A turn for a restore. While another change runs, the user can call the restore off; both other answers wait.
    async fn turn_or_cancel(&self, folder: &Arc<Folder>, options: &mut RestoreOptions) -> Option<Turn> {
        if options.on_conflict != OnConflict::Ask {
            return Some(folder.turn("restore").await);
        }
        if let Some(turn) = folder.try_turn("restore") {
            return Some(turn);
        }
        let running = folder.running().unwrap_or("create");
        let description = format!("Concurrent checkpoint operations on overlapping files ({running})");
        let question = Question {
            text: TEXTS.t_with("checkpoint.conflict.prompt", &[("description", &description)]),
            modal: true,
            buttons: ["checkpoint.conflict.continueWithBackup", "checkpoint.conflict.queueOperation", "checkpoint.conflict.cancelOperation"]
                .map(|key| TEXTS.t(key))
                .into(),
        };
        match self.shared.host.ask(question).await? {
            0 => options.backup = true,
            1 => {}
            _ => return None,
        }
        Some(folder.turn("restore").await)
    }

    /// Restores the folder that has the checkpoint. A restore that the user called off has the conflict `*`.
    pub async fn restore(&self, id: &str, mut options: RestoreOptions) -> anyhow::Result<Restored> {
        self.ready().await;
        let folder = self.folder_to_restore(id)?;
        let Some(turn) = self.turn_or_cancel(&folder, &mut options).await else {
            return Ok(Restored { conflicts: vec!["*".into()], ..Restored::default() });
        };
        let id = id.to_owned();
        folder.change_in(turn, move |engine| engine.restore(&id, &options)).await?
    }

    /// Restores single files of a checkpoint and nothing else.
    pub async fn restore_files(&self, id: &str, paths: &[String]) -> anyhow::Result<FilesRestored> {
        self.ready().await;
        let folder = self.folder_to_restore(id)?;
        let (id, paths) = (id.to_owned(), paths.to_vec());
        folder.change("restore", move |engine| engine.restore_files(&id, &paths)).await?
    }

    /// Restores without a question, as the chat and the agent do (`restoreCheckpointDirect`). Every outcome is in the result.
    pub async fn restore_direct(&self, id: &str, options: DirectRestore) -> RestoreResult {
        self.ready().await;
        let say = |level, text: String| {
            if !options.silent {
                self.shared.host.notify(level, &text);
            }
        };
        let Some((folder, checkpoint)) = self.folder_of(id).and_then(|folder| Some((folder.clone(), folder.engine.find(id)?))) else {
            return RestoreResult { message: Some(TEXTS.t("checkpoint.notFound")), ..RestoreResult::default() };
        };
        let restored = match self.restore_unless_current(&folder, id, options.keep_extra).await {
            Ok(restored) => restored,
            Err(error) => {
                let error = format!("{error:#}");
                LOG.error(format!("Cannot restore {id}: {error}"));
                say(Level::Error, TEXTS.t_with("checkpoint.failedRestoreMsg", &[("error", &error)]));
                return RestoreResult { message: Some(error), ..RestoreResult::default() };
            }
        };
        let skipped = checkpoint.skipped_files.iter().flatten().map(|file| SkippedFile { path: file.path.clone(), reason: file.reason.as_str().into() });
        let mut result = RestoreResult {
            success: restored.success,
            restored_files: restored.restored,
            failed_files: restored.failed,
            skipped_files: skipped.collect(),
            ..RestoreResult::default()
        };
        if !result.success {
            say(Level::Warning, TEXTS.t_with("checkpoint.restoreErrors", &[("count", &result.failed_files.len())]));
            result.message = Some("Partial failure".into());
            return result;
        }
        say(Level::Info, TEXTS.t_with("checkpoint.restoredFiles", &[("count", &result.restored_files.len())]));
        let memory = self.announce(checkpoint, result.restored_files.clone(), restored.removed, options.rewind_memory).await;
        (result.memory_rewound, result.memory_message) = (Some(memory.rewound), memory.message);
        result
    }

    /// Tells the app that files came back.
    pub(super) async fn announce(&self, checkpoint: Checkpoint, files: Vec<String>, removed: Vec<String>, rewind_memory: bool) -> MemoryRewind {
        let session = checkpoint.conversation_context.and_then(|context| context.session_id).filter(|id| !id.is_empty());
        let news = RestoredCheckpoint {
            checkpoint_id: checkpoint.id,
            description: checkpoint.description,
            created: checkpoint.created,
            files,
            removed,
            session_id: session.or_else(|| self.agent_session()),
            rewind_memory,
        };
        self.shared.host.checkpoint_restored(&news).await
    }

    /// A workspace that is as the checkpoint already gets no safety checkpoint.
    async fn restore_unless_current(&self, folder: &Arc<Folder>, id: &str, keep_extra: bool) -> anyhow::Result<Restored> {
        let id = id.to_owned();
        let restore = move |engine: &Engine| {
            if engine.is_at(&id) {
                return Ok(Restored { success: true, ..Restored::default() });
            }
            engine.restore(&id, &RestoreOptions { delete_extra: !keep_extra, ..RestoreOptions::default() })
        };
        folder.change("restore", restore).await?
    }

    /// Lets the user choose a checkpoint of the active folder and restores it.
    pub async fn show_list(&self) {
        self.ready().await;
        let host = &self.shared.host;
        let Some(folder) = self.active() else {
            host.notify(Level::Error, &TEXTS.t("checkpoint.systemNotInit"));
            return;
        };
        let mut history = folder.engine.history();
        if history.is_empty() {
            host.notify(Level::Info, &TEXTS.t("checkpoint.noCheckpoints"));
            return;
        }
        history.sort_by_key(|checkpoint| std::cmp::Reverse(checkpoint.created));
        let choice = |checkpoint: &Checkpoint| Choice {
            label: format!("$(history) {}", checkpoint.description),
            description: age(checkpoint.created),
            detail: format!("ID: {}...", js::truncate(&checkpoint.id, 8)),
        };
        let choices = history.iter().map(choice).collect();
        if let Some(checkpoint) = host.choose(&TEXTS.t("checkpoint.chooseRestoreMethod"), choices).await.and_then(|index| history.get(index)) {
            self.restore_with_question(checkpoint).await;
        }
    }

    /// Restores a checkpoint after the user saw what changes and agreed (`restoreCheckpointWithConfirmation`): all files, a
    /// choice of them, or the memory too.
    pub async fn restore_with_question(&self, checkpoint: &Checkpoint) {
        let host = &self.shared.host;
        let preview = self.preview_restore(&checkpoint.id).await.unwrap_or_else(|error| {
            LOG.debug(format!("Cannot preview the restore: {error:#}"));
            None
        });
        let counts = match &preview {
            Some(preview) => {
                TEXTS.t_with("checkpoint.restorePreview", &[("modified", &preview.modified), ("added", &preview.added), ("deleted", &preview.deleted)])
            }
            None => TEXTS.t("checkpoint.restorePreviewUnavailable"),
        };
        let is_same = preview.as_ref().is_some_and(|preview| preview.files.is_empty());
        let question = if is_same { "checkpoint.restorePreviewEmpty" } else { "checkpoint.restoreQuestion" };
        let question = TEXTS.t_with(question, &[("description", &checkpoint.description)]);
        let question = Question {
            text: format!("{question}\n{counts}"),
            modal: true,
            buttons: ["checkpoint.restoreAll", "checkpoint.restoreSelected", "checkpoint.restoreWithMemory", "checkpoint.cancel"]
                .map(|key| TEXTS.t(key))
                .into(),
        };
        let restored = match host.ask(question).await {
            Some(0) => self.restore_all(checkpoint, false).await,
            Some(1) => self.restore_chosen(checkpoint, preview.map(|preview| preview.files).unwrap_or_default()).await,
            Some(2) => self.restore_all(checkpoint, true).await,
            _ => Ok(()),
        };
        if let Err(error) = restored {
            LOG.error(format!("Cannot restore the checkpoint: {error:#}"));
            host.notify(Level::Error, &TEXTS.t_with("checkpoint.failedRestore", &[("error", &format!("{error:#}"))]));
        }
    }

    async fn restore_all(&self, checkpoint: &Checkpoint, rewind_memory: bool) -> anyhow::Result<()> {
        let host = &self.shared.host;
        if self.read_at(&checkpoint.id, |engine, id| Ok(engine.is_at(id))).await? {
            self.announce(checkpoint.clone(), Vec::new(), Vec::new(), rewind_memory).await;
            host.notify(Level::Info, &TEXTS.t("checkpoint.workspaceCorrectState"));
            return Ok(());
        }
        let result = self.restore(&checkpoint.id, RestoreOptions { on_conflict: OnConflict::Ask, ..RestoreOptions::default() }).await?;
        let (restored, removed, failed) = (result.restored.len(), result.removed.len(), result.failed.len());
        let removed = if removed > 0 { TEXTS.t_with("checkpoint.filesRemoved", &[("removed", &removed)]) } else { String::new() };
        if result.success {
            self.announce(checkpoint.clone(), result.restored, result.removed, rewind_memory).await;
            host.notify(Level::Info, &format!("{}{removed}.", TEXTS.t_with("checkpoint.restoredSuccessDetail", &[("restored", &restored)])));
        } else if failed > 0 && restored > 0 {
            let text = TEXTS.t_with("checkpoint.restoredWithIssues", &[("restored", &restored)]);
            host.notify(Level::Warning, &format!("{text}{removed}{}", TEXTS.t_with("checkpoint.filesFailed", &[("failed", &failed)])));
        } else if failed > 0 {
            host.notify(Level::Error, &TEXTS.t_with("checkpoint.restorationFailed", &[("failed", &failed)]));
        }
        Ok(())
    }

    /// Lets the user choose files. Those that the checkpoint does not have are not checked at first, because they are
    /// deleted; 2.x left them alone even when they were checked.
    async fn restore_chosen(&self, checkpoint: &Checkpoint, files: Vec<RestorePreviewFile>) -> anyhow::Result<()> {
        let host = &self.shared.host;
        if files.is_empty() {
            host.notify(Level::Info, &TEXTS.t("checkpoint.workspaceCorrectState"));
            return Ok(());
        }
        let row = |file: &RestorePreviewFile| Choice {
            label: file.relative_path.clone(),
            description: TEXTS.t(&format!("checkpoint.restoreAction.{}", file.action)),
            detail: TEXTS
                .t_with("checkpoint.restoreHunkDetail", &[("additions", &file.additions), ("deletions", &file.deletions), ("hunks", &file.hunk_count)]),
        };
        let checked: Vec<usize> = (0..files.len()).filter(|index| files[*index].action != "delete").collect();
        let chosen = host.choose_many(&TEXTS.t("checkpoint.restorePreviewPick"), files.iter().map(row).collect(), &checked).await;
        let paths: Vec<String> = chosen.into_iter().flatten().filter_map(|index| Some(files.get(index)?.relative_path.clone())).collect();
        if paths.is_empty() {
            return Ok(());
        }
        let result = self.restore_files(&checkpoint.id, &paths).await?;
        self.tell_restored_files(&result);
        Ok(())
    }

    pub(super) fn tell_restored_files(&self, result: &FilesRestored) {
        let host = &self.shared.host;
        if result.success {
            host.notify(Level::Info, &TEXTS.t_with("checkpoint.filesRestoredSuccess", &[("count", &result.restored.len())]));
        } else if !result.failed.is_empty() {
            host.notify(Level::Warning, &TEXTS.t_with("checkpoint.filesRestoredWithErrors", &[("count", &result.failed.len())]));
        }
    }
}
