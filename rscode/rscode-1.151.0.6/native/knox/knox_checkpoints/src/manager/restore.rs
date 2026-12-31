// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Restores with everything around them: the turn of the folder, the questions, the messages, and the news for the app
//! (`chatRestoreOps.ts`, `lifecycle.ts`).

use super::CheckpointManager;
use crate::TEXTS;
use crate::engine::format::age;
use crate::engine::restore::{FilesRestored, OnConflict, RestoreOptions, Restored};
use crate::engine::{Engine, LOG};
use crate::folder::{Folder, Turn};
use crate::host::{Choice, Level, Question, RestoredCheckpoint};
use crate::model::Checkpoint;
use anyhow::anyhow;
use knox_types::checkpoint::{RestoreResult, SkippedFile};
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
        let session = checkpoint.conversation_context.and_then(|context| context.session_id).filter(|id| !id.is_empty());
        let news = RestoredCheckpoint {
            checkpoint_id: id.into(),
            description: checkpoint.description,
            created: checkpoint.created,
            files: result.restored_files.clone(),
            session_id: session.or_else(|| self.agent_session()),
            rewind_memory: options.rewind_memory,
        };
        let memory = self.shared.host.checkpoint_restored(&news).await;
        (result.memory_rewound, result.memory_message) = (Some(memory.rewound), memory.message);
        result
    }

    /// A workspace that is as the checkpoint already gets no safety checkpoint.
    async fn restore_unless_current(&self, folder: &Arc<Folder>, id: &str, keep_extra: bool) -> anyhow::Result<Restored> {
        let id = id.to_owned();
        let restore = move |engine: &Engine| {
            match engine.preview_restore(&id) {
                Ok(Some(preview)) if preview.write_paths.is_empty() && preview.extra_paths.is_empty() => {
                    return Ok(Restored { success: true, ..Restored::default() });
                }
                Ok(_) => {}
                Err(error) => LOG.warn(format!("Cannot preview the restore of {id}: {error:#}")),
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

    /// Restores a checkpoint after the user saw what changes and agreed (`restoreCheckpointWithConfirmation`).
    pub async fn restore_with_question(&self, checkpoint: &Checkpoint) {
        let host = &self.shared.host;
        let counts = match self.preview_restore(&checkpoint.id).await {
            Ok(Some(preview)) => {
                TEXTS.t_with("checkpoint.restorePreview", &[("modified", &preview.modified), ("added", &preview.added), ("deleted", &preview.deleted)])
            }
            Ok(None) => TEXTS.t("checkpoint.restorePreviewUnavailable"),
            Err(error) => {
                LOG.debug(format!("Cannot preview the restore: {error:#}"));
                TEXTS.t("checkpoint.restorePreviewUnavailable")
            }
        };
        let question = TEXTS.t_with("checkpoint.restoreQuestion", &[("description", &checkpoint.description)]);
        let question = Question {
            text: format!("{question}\n{counts}"),
            modal: true,
            buttons: ["checkpoint.restoreAll", "checkpoint.cancel"].map(|key| TEXTS.t(key)).into(),
        };
        if host.ask(question).await != Some(0) {
            return;
        }
        match self.restore(&checkpoint.id, RestoreOptions { on_conflict: OnConflict::Ask, ..RestoreOptions::default() }).await {
            Ok(Restored { success: true, restored, .. }) => {
                host.notify(Level::Info, &TEXTS.t_with("checkpoint.restoredSuccess", &[("count", &restored.len())]));
            }
            Ok(Restored { failed, .. }) => host.notify(Level::Warning, &TEXTS.t_with("checkpoint.restoredWithErrors", &[("count", &failed.len())])),
            Err(error) => {
                LOG.error(format!("Cannot restore the checkpoint: {error:#}"));
                host.notify(Level::Error, &TEXTS.t_with("checkpoint.failedRestore", &[("error", &format!("{error:#}"))]));
            }
        }
    }
}
