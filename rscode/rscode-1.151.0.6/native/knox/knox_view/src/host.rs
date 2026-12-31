// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the UI needs from the window it is in (`IStorageService`, `ICommandService`, `IClipboardService`).

use std::sync::Arc;

use anyhow::Result;
use async_trait::async_trait;
use knox_types::protocol::core::StreamChat;
use knox_types::{CancellationToken, ChatStream, Ide};
use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Every window of the user's profile.
    Profile,
    /// The open folder.
    Workspace,
}

/// The workbench window. The keys are the ones of 2.x (`knox.gui.*`), so its UI state carries over.
///
/// The controller calls this on Knox's runtime, so nothing here may wait for the main thread.
#[async_trait]
pub trait ViewHost: Send + Sync {
    fn stored(&self, scope: Scope, key: &str) -> Option<String>;
    /// `None` removes the key. Listeners hear of it, the caller's own too.
    fn store(&self, scope: Scope, key: &str, value: Option<&str>);
    /// `listener` returns `false` once it wants no more, for example because its view closed.
    fn on_did_store(&self, listener: Arc<dyn Fn(Scope, &str) -> bool + Send + Sync>);

    /// The editor's language, for example `zh-cn`.
    fn locale(&self) -> String;
    /// Runs a workbench or extension command and waits for its result.
    async fn execute_command(&self, id: &str, args: Vec<Value>) -> Result<Value>;
    fn copy_text(&self, text: &str);

    fn ide(&self) -> Arc<dyn Ide>;
    /// The session that the chat shows, for the views next to it. `None` without a chat.
    fn chat_session(&self) -> Option<String>;
    /// Asks a model once, without tools (`llm/streamChat`).
    async fn stream_chat(&self, request: StreamChat, cancel: CancellationToken) -> Result<ChatStream>;
}
