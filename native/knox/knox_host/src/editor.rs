// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox needs of the running editor.

use anyhow::{Result, bail};
use async_trait::async_trait;
use futures::future::BoxFuture;
use indexmap::IndexMap;
pub use knox_checkpoints::host::Progress;
pub use knox_checkpoints::model::ChangeType;
use knox_types::protocol::events::ApplyState;
use knox_types::{CurrentFile, DebugThread, DiffLine, IdeInfo, Location, Position, Problem, Range, TerminalOptions, ToastType, ToolSetting};
use serde_json::Value;
use std::ops;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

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
    /// The group beside the active one.
    pub beside: bool,
    /// Whether the tab is a preview; `None` leaves it to the user's settings.
    pub preview: Option<bool>,
    /// Selected and scrolled into view.
    pub selection: Option<Range>,
}

/// Lines of a document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Excerpt {
    /// The id of its language.
    pub language: String,
    pub lines: Vec<String>,
}

/// A change to show in an open document, line by line as it comes ([`crate::inline_diff`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StartDiff {
    pub uri: String,
    /// The lines it is for, counted from 0; `None` for the whole document.
    pub lines: Option<std::ops::Range<u32>>,
    /// The answer in the chat that hears how it goes.
    pub stream_id: Option<String>,
}

pub struct StartedDiff {
    pub id: u64,
    /// The document without the change that was there before.
    pub text: String,
}

/// Answers a request for a provider: the method of extHost.protocol.ts `ExtHostLanguageFeaturesShape` and its arguments, of
/// which the first is the provider's handle. Dropped when nobody waits for the answer any more.
pub type Answer = Arc<dyn Fn(&'static str, Vec<Value>) -> BoxFuture<'static, Result<Value>> + Send + Sync>;

/// The text of a document, by its URI.
pub type TextProvider = Arc<dyn Fn(String) -> BoxFuture<'static, Result<String>> + Send + Sync>;

/// Shorter texts, in bytes, say nothing. So a window does nothing for a key that is typed.
pub const MIN_INSERTED_TEXT: usize = 8;

/// Hears the URI of a document and the text that an edit put into it.
pub type InsertedText = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// A language provider, such as one of code lenses or of inline completions.
pub struct Provider {
    /// The method of `MainThreadLanguageFeaturesShape` that registers it.
    pub method: &'static str,
    /// That method's arguments after the handle.
    pub args: Vec<Value>,
    /// Its code lenses may be others when the problems of the document change.
    pub follows_problems: bool,
    pub answer: Answer,
}

/// What is selected in the active text editor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub uri: String,
    pub language: String,
    pub range: Range,
}

/// A list to choose from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pick {
    pub title: Option<String>,
    pub placeholder: String,
    pub items: Vec<PickItem>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PickItem {
    pub label: String,
    pub description: Option<String>,
    pub detail: Option<String>,
}

impl PickItem {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), ..Self::default() }
    }

    pub fn description(self, text: impl Into<String>) -> Self {
        Self { description: Some(text.into()), ..self }
    }

    pub fn detail(self, text: impl Into<String>) -> Self {
        Self { detail: Some(text.into()), ..self }
    }
}

/// A line to type.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Input {
    pub title: Option<String>,
    pub prompt: String,
    pub placeholder: Option<String>,
    pub value: String,
    pub password: bool,
    /// Stays when the focus goes elsewhere.
    pub keep_open: bool,
    /// What is wrong with `value`, which was typed before.
    pub problem: Option<String>,
}

/// A dialog of the system for a file or a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileDialog {
    pub title: Option<String>,
    pub button: Option<String>,
    /// A name and its extensions.
    pub filters: Vec<(String, Vec<String>)>,
    pub default_path: Option<PathBuf>,
    pub folder: bool,
}

impl FileDialog {
    pub fn of(kind: &str, extensions: &[&str]) -> Self {
        Self { filters: vec![(kind.into(), extensions.iter().map(|extension| extension.to_string()).collect())], ..Self::default() }
    }
}

/// Something that moved in the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowEvent {
    /// The workspace has other folders.
    Folders,
    /// Files below the folders changed on the disk. An empty list says that the watcher may see more or less than before.
    Files(Vec<(PathBuf, ChangeType)>),
    /// A document was written to the disk; its URI.
    Saved(String),
    /// The text of a document changed; its URI. Only after [`Editor::follow_edits`].
    Edited(String),
    /// The last tab of a document closed; its URI.
    Closed(String),
    /// A thread that is debugged stopped or went on, or its session ended.
    Debugger,
}

/// A round sign in the margin with a `+`, a `-` or the like, which 2.x drew as an SVG of 12 by 12 (`gutterIconPath`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sign {
    /// `0xrrggbb`.
    pub color: u32,
    /// The lengths of its two bars in twelfths; 0 for none.
    pub across: f32,
    pub down: f32,
}

/// Marks of one kind in a document. They move with the text until the next ones come.
#[derive(Clone, Debug, PartialEq)]
pub struct Marks {
    /// Names the kind. All marks of a kind look like `style`.
    pub kind: &'static str,
    /// `IDecorationRenderOptions` of the extension API.
    pub style: Value,
    /// In the margin of the first line of each mark.
    pub sign: Option<Sign>,
    /// `IDecorationOptions` of extHost.protocol.ts, with ranges that count from 1.
    pub ranges: Value,
}

/// A difference of two texts, which are named by their URIs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShowDiff {
    pub left: String,
    pub right: String,
    pub title: String,
}

/// An entry of the status bar. Its text may have icons, `$(name)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusItem {
    pub text: String,
    pub tooltip: String,
    pub command: &'static str,
}

/// The chat of the window, as far as commands ask for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChatState {
    pub has_focus: bool,
    pub has_messages: bool,
}

/// What the user has set for the agent's tools.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ToolChoices {
    pub settings: IndexMap<String, ToolSetting>,
    /// The groups whose tools are off.
    pub excluded_groups: Vec<String>,
}

/// What happened to a change in a document.
#[derive(Clone, Debug, PartialEq)]
pub enum DiffEvent {
    /// `updateApplyState` for the chat.
    State(ApplyState),
    /// The user has accepted or rejected the last of it; `accepted` when any of it was accepted.
    Settled { uri: String, accepted: bool },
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

/// A problem and who found it.
#[derive(Clone, Debug, PartialEq)]
pub struct Diagnostic {
    pub problem: Problem,
    /// `ts`, `rustc`…
    pub source: Option<String>,
    pub code: Option<String>,
}

/// Where the debugger stops.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Breakpoint {
    /// `None` for one that is not of the source, but of a function or of data.
    pub location: Option<Location>,
    pub id: String,
    pub enabled: bool,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    pub log_message: Option<String>,
}

/// A command the user ran in a terminal, once it has ended.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FinishedCommand {
    pub command: String,
    pub output: String,
    /// `None` when the shell did not tell.
    pub exit_code: Option<i32>,
}

fn cannot<T>(what: &str) -> Result<T> {
    bail!("This window cannot {what}")
}

/// URIs are written as `vscode.Uri.toString()` does ([`knox_util::uri::editor_uri`]): saved data has them in that form.
#[async_trait]
pub trait Editor: Send + Sync {
    async fn info(&self) -> Result<IdeInfo>;
    async fn machine_id(&self) -> Result<String>;
    /// The value of a setting, with its default; null for one that is unknown.
    fn setting(&self, key: &str) -> Value;
    /// Changes a setting of the user; `None` removes it.
    async fn set_setting(&self, key: &str, value: Option<Value>) -> Result<()>;
    /// Changes a setting for this workspace only. It fails where that cannot be done, because the setting of the user is for all workspaces.
    async fn set_workspace_setting(&self, _key: &str, _value: Option<Value>) -> Result<()> {
        cannot("change a setting of the workspace")
    }
    /// Whether the settings of this workspace have a value of their own for it.
    fn has_workspace_value(&self, _key: &str) -> bool {
        false
    }
    /// Calls `callback` when the value of the setting may be another.
    fn on_did_change_setting(&self, key: &'static str, callback: Arc<dyn Fn() + Send + Sync>);
    /// Whether the extension is installed and enabled.
    async fn has_extension(&self, id: &str) -> Result<bool>;
    /// Whether the extension is running.
    async fn is_extension_active(&self, id: &str) -> Result<bool>;
    /// A value Knox keeps for this workspace.
    async fn workspace_state(&self, key: &str) -> Result<Option<String>>;
    /// What a page keeps for this workspace (`workspaceState` in 2.x).
    async fn page_state(&self, key: &str) -> Result<Option<Value>>;
    async fn set_page_state(&self, key: &str, value: Value) -> Result<()>;

    /// The user trusts the workspace, so what its files say may run. Read each time it matters.
    fn is_trusted(&self) -> bool {
        false
    }
    async fn workspace_folders(&self) -> Result<Vec<PathBuf>>;
    /// Calls `callback` on the thread of the event, so it must return at once.
    fn on_window_event(&self, callback: Arc<dyn Fn(&WindowEvent) + Send + Sync>);
    /// Whether somebody needs [`WindowEvent::Edited`]. At first nobody does.
    fn follow_edits(&self, on: bool);
    /// Whether every change below the folder comes as [`WindowEvent::Files`] now.
    fn is_watched(&self, folder: &Path) -> bool;
    /// The groups' tabs, the first group first.
    async fn tabs(&self) -> Result<Vec<Vec<Tab>>>;
    /// The URIs of the files of the workspace whose path fits `query` best, as the editor's own search for a file finds them.
    async fn find_files(&self, query: &str, limit: usize) -> Result<Vec<String>>;
    async fn active_file(&self) -> Result<Option<CurrentFile>>;
    /// Calls `callback` with the URI of each newly active text editor.
    fn on_did_change_active_file(&self, callback: Arc<dyn Fn(String) + Send + Sync>);

    /// Calls `callback` when an edit put a text of [`MIN_INSERTED_TEXT`] or more into a document, several places of one edit joined. It is on
    /// the thread of the edit, so it must return at once.
    fn on_did_insert_text(&self, _callback: InsertedText) {}
    async fn selection(&self) -> Result<Option<Selection>>;
    /// Replaces what is selected in the active text editor, or inserts at its cursor.
    async fn insert_text(&self, text: &str) -> Result<()>;
    /// Marks the lines the chat is about to edit, and tells the keybindings that the edit mode is on; `None` ends both.
    async fn mark_edit(&self, lines: Option<(String, ops::Range<u32>)>) -> Result<()>;

    /// The URIs of the documents with changes that are not saved.
    async fn unsaved_documents(&self) -> Result<Vec<String>>;
    /// The URIs of the documents that the groups show.
    async fn visible_documents(&self) -> Result<Vec<String>>;
    /// Replaces parts of an open document in one step of its undo history. The ranges are those of the text before. False when
    /// it is not open or cannot be edited.
    async fn edit_document(&self, uri: &str, edits: Vec<(Range, String)>) -> Result<bool>;
    /// Draws marks on a document wherever it is shown, in the place of those of the same kinds.
    async fn mark(&self, uri: &str, marks: Vec<Marks>) -> Result<()>;
    /// Takes the marks of these kinds from all documents.
    async fn clear_marks(&self, kinds: &'static [&'static str]) -> Result<()>;
    /// The text of a document that is open; of a notebook, its cells with an empty line between.
    async fn document_text(&self, uri: &str) -> Result<Option<String>>;
    /// `lines` of a document that is open, as far as it has them; `None` when it has more than `max_chars` characters.
    async fn excerpt(&self, uri: &str, lines: ops::Range<u32>, max_chars: usize) -> Result<Option<Excerpt>>;
    /// Replaces the text of an open document and saves it; false when none is open.
    async fn write_document(&self, uri: &str, contents: &str) -> Result<bool>;
    /// Saves an open document that has changes.
    async fn save_document(&self, uri: &str) -> Result<()>;
    /// Closes the document in every group. Its unsaved changes are lost.
    async fn close_document(&self, uri: &str) -> Result<()>;
    async fn show_document(&self, request: ShowDocument) -> Result<()>;
    /// A read-only text without a file.
    async fn show_virtual_document(&self, title: &str, contents: &str) -> Result<()>;
    /// A new document without a file, as a preview.
    async fn show_new_document(&self, contents: &str, language: &str) -> Result<()>;
    /// Beside the active group, as a preview.
    async fn show_diff(&self, diff: ShowDiff) -> Result<()>;
    /// Asks `text` for the read-only documents of a URI scheme, whoever opens them.
    fn add_text_provider(&self, scheme: &'static str, text: TextProvider);

    /// Starts a change in an open document, in the place of the one that is there; `None` when it is not open.
    async fn start_diff(&self, request: StartDiff) -> Result<Option<StartedDiff>>;
    /// The next lines of a change; false once the user has settled it or closed the document.
    async fn push_diff_lines(&self, id: u64, lines: Vec<DiffLine>) -> Result<bool>;
    /// Every line has come.
    async fn finish_diff(&self, id: u64) -> Result<()>;
    /// Takes a change back that failed. The user did not settle it, so there is no [`DiffEvent::Settled`].
    async fn drop_diff(&self, id: u64) -> Result<()>;
    /// The documents with changes to accept or reject, and how many blocks each has.
    async fn pending_diffs(&self) -> Result<Vec<(String, u32)>>;
    /// Accepts or rejects the whole change of a document; false when it has none.
    async fn settle_diff(&self, uri: &str, accept: bool) -> Result<bool>;
    /// Closes the editors that compare two files, of which `modified` is the right one, without asking about it.
    async fn close_comparison(&self, _modified: &str) -> Result<()> {
        cannot("close a comparison")
    }
    fn on_diff_event(&self, callback: Arc<dyn Fn(DiffEvent) + Send + Sync>);

    /// Asks the provider from now on; its handle.
    async fn add_provider(&self, provider: Provider) -> Result<u64>;
    async fn remove_provider(&self, handle: u64) -> Result<()>;
    /// The provider would give other code lenses now.
    async fn code_lenses_changed(&self, handle: u64) -> Result<()>;

    /// A command of the window or of an extension.
    async fn run_command(&self, id: &str, args: Vec<Value>) -> Result<Value>;
    async fn open_external(&self, url: &str) -> Result<()>;
    /// The label of the button that was pressed. Without buttons it does not wait until the user closes the message.
    async fn notify(&self, kind: ToastType, message: &str, actions: &[String]) -> Result<Option<String>>;
    async fn show_log(&self) -> Result<()>;
    /// Adds a line to an output channel, which is made with its first one.
    fn append_output(&self, channel: &'static str, line: String);
    /// Shows an output channel; the focus stays where it is.
    async fn show_output(&self, channel: &'static str) -> Result<()>;
    /// The entry of the judgments at the right of the status bar.
    fn set_judgments_item(&self, item: Option<StatusItem>);
    /// Shows a message in the status bar for a while.
    async fn show_status(&self, message: &str, time: Duration) -> Result<()>;
    /// Asks in a dialog that has to be answered: the index of the button, `None` when it was closed or called off.
    async fn ask(&self, kind: ToastType, message: &str, buttons: &[String]) -> Result<Option<usize>>;
    /// A notification with a bar that the user can cancel. It goes with the value.
    fn progress(&self, title: &str) -> Box<dyn Progress>;
    /// The index of the item that was chosen; `None` when the list was closed.
    async fn pick(&self, pick: Pick) -> Result<Option<usize>>;
    /// A list with check boxes: the indices of the checked items. Those in `checked` are at first.
    async fn pick_many(&self, pick: Pick, checked: &[usize]) -> Result<Option<Vec<usize>>>;
    async fn input(&self, input: Input) -> Result<Option<String>>;
    /// Asks in a dialog that has to be answered; true for `button`.
    async fn confirm(&self, message: &str, button: &str) -> Result<bool>;
    /// [`Self::confirm`] with more text below the question, which scrolls when it is long.
    async fn confirm_with_detail(&self, message: &str, detail: &str, button: &str) -> Result<bool>;
    async fn open_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>>;
    async fn save_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>>;
    async fn copy_text(&self, text: &str) -> Result<()>;
    async fn chat_state(&self) -> Result<ChatState>;
    async fn tool_choices(&self) -> Result<ToolChoices>;
    /// Tells the exports of `vscode.knox` in the extension host something (`KnoxRequest` of extHostKnox.ts), if an extension uses them.
    fn tell_extensions(&self, request: Value);
    /// Asks them something. Dropping the future takes the question back.
    async fn ask_extensions(&self, request: Value) -> Result<Value>;

    async fn run_in_terminal(&self, command: &str, options: TerminalOptions) -> Result<()>;
    /// The active terminal from the prompt of its last command on; `None` without a terminal.
    async fn terminal_text(&self) -> Result<Option<String>>;
    /// Calls `callback` when a command that the user ran in a terminal has ended, as the integration of the shell tells it. Knox's own
    /// terminals do not count.
    fn on_did_run_command(&self, _callback: Arc<dyn Fn(FinishedCommand) + Send + Sync>) {}

    /// Diagnostics of one resource, or of all.
    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>>;
    /// The problems of one document with who found them.
    async fn diagnostics(&self, uri: &str) -> Result<Vec<Diagnostic>> {
        Ok(self.problems(Some(uri)).await?.into_iter().map(|problem| Diagnostic { problem, source: None, code: None }).collect())
    }
    /// Calls `callback` with the documents whose problems were published anew, also when they are the same as before. Without it Knox
    /// waits its longest time after every edit.
    fn on_did_change_problems(&self, _callback: Arc<dyn Fn(Vec<String>) + Send + Sync>) {}
    /// An `_execute…Provider` command on a document, which is opened for it.
    async fn language_command(&self, command: &str, uri: &str, position: Option<Position>) -> Result<Value>;
    /// `_executeProvideIncomingCalls` or `_executeProvideOutgoingCalls` on an item of `_executePrepareCallHierarchy`.
    async fn call_hierarchy(&self, command: &str, item: Value) -> Result<Value>;
    /// `IWorkspaceSymbol`s of every provider.
    async fn workspace_symbols(&self, query: &str) -> Result<Vec<Value>>;

    /// Applies an `IWorkspaceEditDto` as one step of the editor's undo, and saves the files it changes; false when they are not as they
    /// were when it was made.
    async fn apply_workspace_edit(&self, _edit: Value) -> Result<bool> {
        cannot("change several files at once")
    }

    async fn debug_session(&self) -> Result<Option<DebugSession>>;
    /// A Debug Adapter Protocol request; its body.
    async fn debug_request(&self, session_id: &str, command: &str, arguments: Value) -> Result<Value>;
    /// `configuration`: a name from `launch.json`, or a configuration.
    async fn start_debugging(&self, configuration: Value) -> Result<bool>;
    async fn stop_debugging(&self, session_id: &str) -> Result<()>;
    /// `line` counts from 1.
    async fn add_breakpoint(&self, path: &Path, line: u32) -> Result<()>;
    async fn remove_breakpoints(&self, path: &Path, line: u32) -> Result<()>;
    async fn breakpoints(&self) -> Result<Vec<Breakpoint>> {
        cannot("list the breakpoints")
    }
    /// Adds breakpoints of the source; their ids are not used.
    async fn add_breakpoints(&self, _breakpoints: Vec<Breakpoint>) -> Result<()> {
        cannot("add breakpoints with conditions")
    }

    /// Knox's own secrets in the system's keychain; an error when there is none.
    async fn secret(&self, key: &str) -> Result<Option<String>>;
    async fn set_secret(&self, key: &str, value: &str) -> Result<()>;
    /// A value Knox keeps for all windows and workspaces (`globalState` in 2.x).
    async fn global_state(&self, key: &str) -> Result<Option<Value>>;
    /// `None` deletes it.
    async fn set_global_state(&self, key: &str, value: Option<Value>) -> Result<()>;
}
