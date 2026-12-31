// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox needs of the running editor.

use anyhow::Result;
use async_trait::async_trait;
use knox_types::{CurrentFile, DebugThread, IdeInfo, Position, Problem, Range, TerminalOptions, ToastType};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// An editor tab that shows one resource; a diff has none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub uri: String,
    pub pinned: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShowDocument {
    pub uri: String,
    /// The first editor group, unless another one shows the file already; else the active group.
    pub first_group: bool,
    /// Whether the tab is a preview; `None` leaves it to the user's settings.
    pub preview: Option<bool>,
    /// Selected and scrolled into view.
    pub selection: Option<Range>,
}

/// The debug session that has the focus.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugSession {
    pub id: String,
    pub name: String,
    /// `gdb`, `lldb`…
    pub kind: String,
    pub stopped_threads: Vec<DebugThread>,
}

/// URIs are written as `vscode.Uri.toString()` does ([`knox_util::uri::editor_uri`]): saved data has them in that form.
#[async_trait]
pub trait Editor: Send + Sync {
    async fn info(&self) -> Result<IdeInfo>;
    async fn machine_id(&self) -> Result<String>;
    /// The value of a setting, with its default; null for one that is unknown.
    fn setting(&self, key: &str) -> Value;
    /// Whether the extension is running.
    async fn is_extension_active(&self, id: &str) -> Result<bool>;
    /// A value Knox keeps for this workspace.
    async fn workspace_state(&self, key: &str) -> Result<Option<String>>;

    async fn workspace_folders(&self) -> Result<Vec<PathBuf>>;
    /// The groups' tabs, the first group first.
    async fn tabs(&self) -> Result<Vec<Vec<Tab>>>;
    async fn active_file(&self) -> Result<Option<CurrentFile>>;
    /// Calls `callback` with the URI of each newly active text editor.
    fn on_did_change_active_file(&self, callback: Arc<dyn Fn(String) + Send + Sync>);

    /// The text of a document that is open; of a notebook, its cells with an empty line between.
    async fn document_text(&self, uri: &str) -> Result<Option<String>>;
    /// Replaces the text of an open document and saves it; false when none is open.
    async fn write_document(&self, uri: &str, contents: &str) -> Result<bool>;
    /// Saves an open document that has changes.
    async fn save_document(&self, uri: &str) -> Result<()>;
    async fn show_document(&self, request: ShowDocument) -> Result<()>;
    /// A read-only text without a file.
    async fn show_virtual_document(&self, title: &str, contents: &str) -> Result<()>;
    async fn open_external(&self, url: &str) -> Result<()>;
    /// The label of the button that was pressed.
    async fn notify(&self, kind: ToastType, message: &str, actions: &[String]) -> Result<Option<String>>;
    async fn show_log(&self) -> Result<()>;

    async fn run_in_terminal(&self, command: &str, options: TerminalOptions) -> Result<()>;
    /// The active terminal from the prompt of its last command on; `None` without a terminal.
    async fn terminal_text(&self) -> Result<Option<String>>;

    /// Diagnostics of one resource, or of all.
    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>>;
    /// An `_execute…Provider` command on a document, which is opened for it.
    async fn language_command(&self, command: &str, uri: &str, position: Option<Position>) -> Result<Value>;
    /// `_executeProvideIncomingCalls` or `_executeProvideOutgoingCalls` on an item of `_executePrepareCallHierarchy`.
    async fn call_hierarchy(&self, command: &str, item: Value) -> Result<Value>;
    /// `IWorkspaceSymbol`s of every provider.
    async fn workspace_symbols(&self, query: &str) -> Result<Vec<Value>>;

    async fn debug_session(&self) -> Result<Option<DebugSession>>;
    /// A Debug Adapter Protocol request; its body.
    async fn debug_request(&self, session_id: &str, command: &str, arguments: Value) -> Result<Value>;
    /// `configuration`: a name from `launch.json`, or a configuration.
    async fn start_debugging(&self, configuration: Value) -> Result<bool>;
    async fn stop_debugging(&self, session_id: &str) -> Result<()>;
    /// `line` counts from 1.
    async fn add_breakpoint(&self, path: &Path, line: u32) -> Result<()>;
    async fn remove_breakpoints(&self, path: &Path, line: u32) -> Result<()>;

    /// Knox's own secrets in the system's keychain; an error when there is none.
    async fn secret(&self, key: &str) -> Result<Option<String>>;
    async fn set_secret(&self, key: &str, value: &str) -> Result<()>;
}
