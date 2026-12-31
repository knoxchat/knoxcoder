// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the chat does with checkpoints (`gui/controller/checkpoints.ts`). The Checkpoint Graph adds its operations here.

use std::sync::Arc;

use anyhow::Result;
use knox_types::ChatRole;
use knox_types::protocol::events::CheckpointRestored;
use knox_types::protocol::host::*;
use knox_util::{clock, js};

use super::{Controller, LOG};
use crate::state::HistoryItem;
use crate::state::chat::RestoreNotice;

/// Files that the note to the model names.
const NOTED_FILES: usize = 20;

/// What the model is told after a restore.
pub(super) fn restore_notice(restored: &CheckpointRestored) -> String {
    let id = if restored.checkpoint_id.is_empty() { "unknown" } else { &restored.checkpoint_id };
    let count = restored.restored_files.len();
    let files = match count {
        0 => "(see checkpoint details)".into(),
        _ => restored.restored_files[..count.min(NOTED_FILES)].join(", "),
    };
    let more = if count > NOTED_FILES { format!(" (+{} more)", count - NOTED_FILES) } else { String::new() };
    let memory = if restored.memory_rewound == Some(true) {
        let message = restored.memory_message.as_deref().unwrap_or_default();
        js::trim(&format!("Working memory was rewound to this checkpoint. {message}")).to_string()
    } else {
        format!(
            "Memory was not rewound. Use builtin_workspace_checkpoint action=restore checkpoint_id={id} rewind_memory=true if you also want working memory to match this disk state."
        )
    };
    let description = restored.description.as_ref().filter(|text| !text.is_empty()).map(|text| format!(" ({text})")).unwrap_or_default();
    format!(
        "## Workspace restore\nThe workspace was restored to checkpoint {id}{description}.\nRestored files: {files}{more}\n{memory}\nDo not assume later edits still exist. Re-read files before editing."
    )
}

impl Controller {
    /// Keeps the files as the newest reply left them. Without it the reply has no Restore button.
    pub(super) async fn ensure_checkpoint(&self) {
        let reply = self.store.read(|state| {
            let index = state.chat.history.iter().rposition(|item| item.role == ChatRole::Assistant)?;
            state.chat.history.get(index).filter(|item| item.checkpoint_id.is_none()).map(|item| (index, item.clone()))
        });
        let Some((index, reply)) = reply else { return };
        match self.find_checkpoint(&reply, index).await {
            Ok(None) => {}
            Ok(id) => _ = self.store.update(|state| state.chat.history.by_id(&reply.id).map(|item| item.checkpoint_id = id)),
            Err(error) => LOG.debug(format!("No checkpoint: {error:#}")),
        }
    }

    async fn find_checkpoint(&self, reply: &HistoryItem, index: usize) -> Result<Option<String>> {
        let is_set = |id: &String| !id.is_empty();
        if let Some(id) = self.ask(GetCheckpointForMessage { message_id: reply.id.clone() }).await?.checkpoint_id.filter(is_set) {
            return Ok(Some(id));
        }
        let stable_id = format!("assistant-{index}-{}", reply.id);
        if let Some(id) = self.ask(GetCheckpointForStableId { stable_id: stable_id.clone() }).await?.filter(is_set) {
            return Ok(Some(id));
        }
        let context = ConversationContext {
            message_content: js::truncate(&reply.content, 500).into(),
            role: "assistant".into(),
            timestamp: clock::now_iso(),
            index: index as u32,
        };
        let request = CreateCheckpointForMessage {
            message_id: reply.id.clone(),
            description: Some(format!("Assistant response at index {index}")),
            stable_id: Some(stable_id),
            conversation_context: Some(context),
        };
        Ok(self.ask(request).await?.filter(is_set))
    }

    /// Brings the files back to a checkpoint. The host asks first, and tells when it is done.
    pub fn restore_checkpoint(&self, id: &str, rewind_memory: bool) {
        self.post(RestoreCheckpoint { checkpoint_id: id.into(), rewind_memory: Some(rewind_memory), cleanup_extra_files: None });
    }

    /// The files changed under the chat: the next message says so to the model.
    pub(super) fn checkpoint_restored(self: &Arc<Self>, restored: &CheckpointRestored) {
        if restored.checkpoint_id.is_empty() && restored.session_id.is_none() {
            return;
        }
        let reloads = self.store.update(|state| {
            let current = &state.chat.session_id;
            let session_id = restored.session_id.clone().filter(|id| !id.is_empty()).unwrap_or_else(|| current.clone());
            let reloads = !session_id.is_empty() && session_id == *current && !state.is_dedicated();
            state.chat.restore_notice = (!session_id.is_empty()).then(|| RestoreNotice { session_id: session_id.clone(), content: restore_notice(restored) });
            reloads.then_some(session_id)
        });
        // A turn that restored the files itself goes on in the chat as it is.
        if let Some(id) = reloads.filter(|_| !self.is_turn_running()) {
            self.run(|this| async move { this.load_session(&id, false).await });
        }
    }

    /// Reads the checkpoints again, where they are shown.
    pub(super) async fn load_checkpoints(&self) {}

    /// The chat shows another session.
    pub(super) async fn chat_session_changed(&self, id: &str) {
        self.store.update_if(|state| id != std::mem::replace(&mut state.checkpoints.chat_session_id, id.into()));
        self.load_checkpoints().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notices() {
        let restored = |change: fn(&mut CheckpointRestored)| {
            let mut restored = CheckpointRestored { checkpoint_id: "cp-1".into(), restored_files: vec!["a.ts".into()], ..Default::default() };
            change(&mut restored);
            restore_notice(&restored)
        };
        let plain = restored(|it| it.description = Some("before edit".into()));
        assert!(
            plain.starts_with(
                "## Workspace restore\nThe workspace was restored to checkpoint cp-1 (before edit).\nRestored files: a.ts\nMemory was not rewound. "
            )
        );
        assert!(plain.contains("action=restore checkpoint_id=cp-1 rewind_memory=true"));
        let rewound = restored(|it| (it.memory_rewound, it.memory_message) = (Some(true), Some("Two notes went.".into())));
        assert!(rewound.contains("\nWorking memory was rewound to this checkpoint. Two notes went.\n"));
        assert!(restored(|it| it.restored_files.clear()).contains("Restored files: (see checkpoint details)\n"));
        let many = restored(|it| it.restored_files = (0..23).map(|file| format!("{file}.ts")).collect());
        assert!(many.contains(", 19.ts (+3 more)\n"));
    }
}
