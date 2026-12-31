// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Answers what the chat, the checkpoint list and the graph ask about checkpoints (`graphMessages.ts`, and the handlers of
//! `VsCodeMessenger.ts` and `VsCodeExtension.ts`). Most answers are those of `knox_checkpoints`; what a page keeps, opens
//! and copies is here.

use super::{Against, LOG};
use crate::Window;
use anyhow::Result;
use knox_types::protocol::host::*;
use serde_json::Value;
use std::path::PathBuf;
use std::sync::Arc;

const UI_STATE: &str = "checkpointGraph";

/// What the buttons of the graph run; opening the stores again is the only one that is no command.
const ACTIONS: [(&str, &str); 10] = [
    ("openFolder", "workbench.action.files.openFolder"),
    ("createCheckpoint", "knox.checkpoints.create"),
    ("showConfiguration", "knox.checkpoints.showConfiguration"),
    ("stashPop", "knox.checkpoints.stashPop"),
    ("mergeContinue", "knox.checkpoints.mergeContinue"),
    ("mergeAbort", "knox.checkpoints.mergeAbort"),
    ("bisectGood", "knox.checkpoints.bisectGood"),
    ("bisectBad", "knox.checkpoints.bisectBad"),
    ("bisectSkip", "knox.checkpoints.bisectSkip"),
    ("bisectReset", "knox.checkpoints.bisectReset"),
];

/// Answers requests with the method of `Pages` that has the same meaning.
macro_rules! answer {
    ($window:ident; $($request:ident($pages:ident, $data:ident) => $answer:expr;)*) => {
        $($window.on(|window, $data: $request| async move {
            let $pages = window.checkpoints.manager.pages();
            Ok($answer)
        });)*
    };
}

pub(super) fn serve(window: &Arc<Window>) {
    answer! { window;
        GetCheckpointGraphShell(pages, _request) => pages.graph_shell();
        CheckpointGraphGet(pages, request) => pages.graph(request).await;
        GetCheckpointTimeline(pages, request) => pages.timeline(request.limit).await;
        ListCheckpoints(pages, request) => pages.list(request).await;
        GetCheckpointDetails(pages, request) => pages.details(&request.checkpoint_id).await;
        GetPreviousCheckpoint(pages, request) => pages.previous(&request.checkpoint_id).await;
        CheckpointWorkingTree(pages, _request) => pages.working_tree().await;
        ComputeCheckpointDiff(pages, request) => pages.diff(request).await;
        PreviewRestore(pages, request) => pages.preview_restore(&request.checkpoint_id).await;
        RestoreCheckpoint(pages, request) => pages.restore(request).await;
        RestoreCheckpointFiles(pages, request) => pages.restore_files(request).await;
        PinCheckpoint(pages, request) => pages.pin(request).await;
        SetCheckpointTag(pages, request) => pages.set_tag(request).await;
        DeleteCheckpoints(pages, request) => pages.delete(&request.checkpoint_ids).await;
        CreateCheckpointBranch(pages, request) => pages.create_branch(request).await;
        RenameCheckpointBranch(pages, request) => pages.rename_branch(request).await;
        DeleteCheckpointBranch(pages, request) => pages.delete_branch(&request.branch_id).await;
        SwitchCheckpointBranch(pages, request) => pages.switch_branch(&request.branch_id).await;
        MergeCheckpointBranches(pages, request) => pages.merge_branches(request).await;
        CheckoutCheckpoint(pages, request) => pages.checkout(&request.checkpoint_id).await;
        CherryPickCheckpoint(pages, request) => pages.cherry_pick(&request.checkpoint_id).await;
        RevertCheckpoint(pages, request) => pages.revert(&request.checkpoint_id).await;
        MaterializeWorktree(pages, request) => pages.materialize_worktree(&request.checkpoint_id).await;
        SetActiveCheckpointWorkspace(pages, request) => pages.activate(&request.workspace_path);
        GetPerformanceDashboard(pages, request) => pages.dashboard(request.history_days).await;
        AnalyzeCheckpoint(pages, request) => pages.analyze(&request.checkpoint_id).await;
        SuggestCheckpointGroups(pages, request) => pages.suggest_groups(request.limit).await;
        GetCheckpointConfig(pages, _request) => pages.config();
        SaveCheckpointConfig(pages, request) => pages.save_config(&request.config).await;
        ExportCheckpoint(pages, request) => pages.export(&request.checkpoint_id).await;
        ExportPatch(pages, request) => pages.export_patch(&request.checkpoint_id).await;
        ShareCheckpoints(pages, request) => pages.share(request).await;
        ImportSharedBundle(pages, request) => pages.import(request).await;
        RevealSharedBundle(pages, request) => pages.reveal_bundle(&request.file_path);
        GetSharedCheckpointBundles(pages, request) => pages.shared_bundles(request.limit).await;
        GetCheckpointForMessage(pages, request) => pages.checkpoint_for_message(&request.message_id);
        GetCheckpointForStableId(pages, request) => pages.checkpoint_for_stable_id(&request.stable_id);
        CreateCheckpointForMessage(pages, request) => pages.create_for_message(request).await;
    }
    serve_state(window);
    serve_files(window);
    serve_sessions(window);
}

/// The choices of a graph are kept for the workspace.
fn serve_state(window: &Arc<Window>) {
    window.on(|window, _: GetCheckpointGraphUiState| async move {
        let state = window.editor.page_state(UI_STATE).await?;
        // What another version wrote is not worth an error.
        Ok(state.and_then(|state| serde_json::from_value(state).ok()))
    });
    window.on(|window, request: SaveCheckpointGraphUiState| async move { window.editor.set_page_state(UI_STATE, serde_json::to_value(&request.state)?).await });
    window.on(|window, request: RunCheckpointGraphAction| async move {
        if request.action == "retryInit" {
            window.open_checkpoints().await;
            return Ok(window.checkpoints.manager.is_ready());
        }
        let Some((_, command)) = ACTIONS.iter().find(|(action, _)| *action == request.action) else { return Ok(false) };
        window.editor.run_command(command, Vec::<Value>::new()).await?;
        Ok(true)
    });
}

fn serve_files(window: &Arc<Window>) {
    window.on(|window, request: OpenCheckpointFileDiff| async move {
        let against = match request.compare_to_checkpoint_id.filter(|id| !id.is_empty()) {
            _ if request.compare_to_workspace == Some(true) => Against::Workspace,
            Some(id) => Against::Checkpoint(id),
            None => Against::Previous,
        };
        window.show_checkpoint_diff(&request.checkpoint_id, &request.relative_path, against).await
    });
    window.on(|window, request: OpenCheckpointFileAtRevision| async move { window.show_checkpoint_file(&request.checkpoint_id, &request.relative_path).await });
    window.on(|window, request: OpenCheckpointWorkingFile| async move { window.show_working_file(&request.relative_path).await });
    window.on(|window, request: CopyCheckpointFilePath| async move {
        let file = window.checkpoints.workspace_file(&request.relative_path).filter(|_| request.absolute);
        let path = file.unwrap_or_else(|| PathBuf::from(request.relative_path));
        window.editor.copy_text(&path.to_string_lossy()).await
    });
}

/// The sessions of the agent and of the chat.
fn serve_sessions(window: &Arc<Window>) {
    window.on(|window, request: SetActiveChatSession| async move {
        window.checkpoints.manager.shared.events.set_chat_session(request.session_id.as_deref());
        Ok(())
    });
    window.on(|window, request: StartAiSession| async move {
        window.checkpoints.manager.start_ai_session(&request.session_id, &request.files_to_work.unwrap_or_default()).await;
        Ok(true)
    });
    window.on(|window, request: StopAiSession| async move { Ok(created(window.checkpoints.manager.stop_ai_session(request.description.as_deref()).await)) });
    window.on(|window, request: CreateAiCheckpoint| async move {
        Ok(created(window.checkpoints.manager.create_ai_checkpoint(request.description.as_deref()).await))
    });
    window.on(|window, request: TrackAiFiles| async move {
        window.checkpoints.manager.track_smart_files(&request.file_paths);
        Ok(true)
    });
    window.on(|window, _: EnterChatMode| async move {
        window.checkpoints.manager.enter_chat_mode().await?;
        Ok(true)
    });
}

fn created(checkpoint: Result<Option<String>>) -> CreatedCheckpoint {
    match checkpoint {
        Ok(checkpoint_id) => CreatedCheckpoint { success: true, checkpoint_id },
        Err(error) => {
            LOG.error(format!("Cannot make the checkpoint of the agent: {error:#}"));
            CreatedCheckpoint::default()
        }
    }
}
