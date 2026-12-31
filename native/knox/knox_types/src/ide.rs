// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The editor as the agent sees it: the `IDE` interface of `core/index.d.ts` (KN-210).
//!
//! The workbench implements `Ide` for the app, `FileSystemIde` (`knox_util`) for tests and headless runs. Methods with a
//! body are the optional ones of the TypeScript interface: `None` or [`Unsupported`] is its `undefined`.

use crate::checkpoint::*;
use crate::{CancellationToken, ContextItem};
use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Position {
    pub line: u32,
    /// UTF-16 units, as in LSP and VS Code.
    pub character: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Range {
    pub start: Position,
    pub end: Position,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeInFile {
    pub filepath: String,
    pub range: Range,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RangeInFileWithContents {
    pub filepath: String,
    pub range: Range,
    pub contents: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub filepath: String,
    pub position: Position,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProblemSeverity {
    Error,
    Warning,
    Info,
    Hint,
}

data! {
    pub struct LspSymbol {
        pub name: String,
        pub kind: u32,
        pub detail: Option<String>,
        pub filepath: Option<String>,
        pub range: Option<Range>,
        pub selection_range: Option<Range>,
        pub children: Option<Vec<LspSymbol>>,
    }

    pub struct CallHierarchyItem {
        pub name: String,
        pub kind: u32,
        pub detail: Option<String>,
        pub filepath: String,
        pub range: Range,
        pub selection_range: Range,
    }

    pub struct CallHierarchyCall {
        pub from: Option<CallHierarchyItem>,
        pub to: Option<CallHierarchyItem>,
        pub from_ranges: Vec<Range>,
    }

    pub struct Problem {
        pub filepath: String,
        pub range: Range,
        pub message: String,
        /// Unset counts as an error.
        pub severity: Option<ProblemSeverity>,
    }

    pub struct DebugThread { pub name: String, pub id: i64 }

    /// `op`: launch, attach, breakpoint, continue, step, backtrace, locals, evaluate, status or disconnect.
    pub struct DebugControlRequest {
        pub op: String,
        pub name: Option<String>,
        pub program: Option<String>,
        pub cwd: Option<String>,
        pub args: Option<Vec<String>>,
        pub target: Option<String>,
        pub port: Option<u16>,
        pub file_path: Option<String>,
        pub line: Option<u32>,
        pub enabled: Option<bool>,
        pub thread_id: Option<i64>,
        pub frame_id: Option<i64>,
        pub expression: Option<String>,
        /// `over`, `into` or `out`.
        pub step: Option<String>,
    }

    pub struct DebugStackFrame {
        pub id: i64,
        pub name: String,
        pub file: Option<String>,
        pub line: Option<u32>,
        pub column: Option<u32>,
    }

    pub struct DebugControlResult {
        pub ok: bool,
        pub content: String,
        pub session_active: Option<bool>,
        pub frames: Option<Vec<DebugStackFrame>>,
    }

    /// `op`: list, preview, apply or import_skill.
    pub struct RecipeControlRequest {
        pub op: String,
        pub query: Option<String>,
        pub recipe_id: Option<String>,
        pub confirm: Option<bool>,
        pub slot_values: Option<IndexMap<String, String>>,
        pub include_paths: Option<Vec<String>>,
        pub skill_path: Option<String>,
        pub skill_content: Option<String>,
        pub limit: Option<u32>,
    }

    pub struct RecipeControlRow { pub id: String, pub title: String, pub status: String, pub files: u32, pub slots: Vec<String> }

    /// `status`: ok, needs_confirm, refused, unavailable, applied or error.
    pub struct RecipeControlResult {
        pub content: String,
        pub status: String,
        pub recipe_id: Option<String>,
        pub title: Option<String>,
        pub preview: Option<String>,
        pub recipes: Option<Vec<RecipeControlRow>>,
    }

    pub struct IdeInfo {
        /// Always `vscode`: providers and saved data key on it.
        pub ide_type: String,
        pub name: String,
        pub version: String,
        pub remote_name: String,
        pub extension_version: String,
    }

    /// The `knoxchat.*` settings the core reads.
    pub struct IdeSettings {
        pub agent_profile: Option<crate::AgentProfile>,
        pub agent_max_steps: Option<u32>,
        pub agent_doom_loop_threshold: Option<u32>,
        pub agent_verify_command: Option<String>,
        /// The settings of the workspace have the command, and those can come with the project.
        pub is_workspace_verify_command: bool,
        pub agent_verify_mode: Option<crate::VerifyMode>,
        pub agent_verify_max_iterations: Option<u32>,
        pub jev_enabled: Option<bool>,
        pub jev_model: Option<String>,
        /// Cap on the Memory Brain database and its WAL; 0 = none.
        pub memory_brain_max_bytes: Option<u64>,
        pub memory_brain_enabled: Option<bool>,
        pub memory_brain_workspace_enabled: Option<bool>,
        /// `allow`, `deny` or `allowlist`.
        pub network_mode: Option<String>,
        pub network_allowlist: Option<Vec<String>>,
        /// `cursor` and/or `copilot`.
        pub compat_instructions: Option<Vec<String>>,
        pub defer_tools: Option<bool>,
        pub enable_composite_tools: Option<bool>,
        /// A live rust-analyzer, so the core can use LSP on `.rs` (K-082).
        pub rust_analyzer_available: Option<bool>,
        /// `auto` or `edits`.
        pub permission_default: Option<String>,
        pub org_enabled: Option<bool>,
        pub org_preset: Option<String>,
        pub org_git_hosted: Option<bool>,
        pub org_recipe_replay: Option<bool>,
    }

    pub struct FileStats { pub size: u64, pub last_modified: i64 }

    pub struct GitChangedFile {
        pub filepath: String,
        pub uri: String,
        /// `modified`, `added`, `deleted`, `renamed` or `untracked`.
        pub status: String,
        pub staged: bool,
        pub additions: Option<u32>,
        pub deletions: Option<u32>,
        pub is_binary: Option<bool>,
    }

    pub struct ClipboardContent { pub text: String, pub copied_at: String }

    pub struct CurrentFile {
        pub is_untitled: bool,
        pub path: String,
        pub contents: String,
        /// 1-based.
        pub cursor_line: Option<u32>,
    }

    pub struct TerminalOptions { pub reuse_terminal: Option<bool>, pub terminal_name: Option<String> }

    /// Options of a ripgrep search (`core/protocol/ide.ts`).
    pub struct SearchOptions {
        pub path: Option<String>,
        pub file_type: Option<String>,
        pub file_glob: Option<String>,
        /// A leading `!` is added when missing.
        pub exclude_glob: Option<String>,
        pub context_lines: Option<u32>,
        pub before_context: Option<u32>,
        pub after_context: Option<u32>,
        pub max_results: Option<u32>,
        pub offset: Option<u32>,
        pub case_sensitive: Option<bool>,
        pub whole_word: Option<bool>,
        pub multiline: Option<bool>,
        pub hidden: Option<bool>,
        pub follow: Option<bool>,
        pub fixed_strings: Option<bool>,
        pub pcre2: Option<bool>,
        /// `content`, `files_with_matches` or `count`.
        pub output_mode: Option<String>,
        pub max_filesize: Option<String>,
        pub max_columns: Option<u32>,
    }
}

/// VS Code's `FileType` bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileType {
    Unknown = 0,
    File = 1,
    Directory = 2,
    SymbolicLink = 64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToastType {
    Info,
    Error,
    Warning,
}

/// The host does not implement an optional method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unsupported(pub &'static str);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} is not available in this editor", self.0)
    }
}

impl std::error::Error for Unsupported {}

fn unsupported<T>(method: &'static str) -> Result<T> {
    Err(Unsupported(method).into())
}

/// Encryption of checkpoint data at rest (ORG-190). `seal` is `None` while encryption is off; old blobs still open.
pub trait CheckpointCipher: Send + Sync {
    fn seal(&self, bytes: &[u8]) -> Option<Result<Vec<u8>>>;
    fn open(&self, bytes: &[u8]) -> Result<Vec<u8>>;
}

pub struct PostEditVerification {
    pub tool_name: String,
    pub tool_arguments: Value,
    pub selected_model_title: String,
    pub file_path: Option<String>,
    pub cancel: CancellationToken,
}

#[async_trait]
pub trait Ide: Send + Sync {
    async fn ide_info(&self) -> Result<IdeInfo>;
    async fn ide_settings(&self) -> Result<IdeSettings>;
    async fn unique_id(&self) -> Result<String>;
    async fn workspace_dirs(&self) -> Result<Vec<String>>;

    async fn file_exists(&self, uri: &str) -> Result<bool>;
    async fn read_file(&self, uri: &str) -> Result<String>;
    async fn read_range_in_file(&self, uri: &str, range: Range) -> Result<String>;
    /// The whole text of a document that is open, with what is not saved; `None` when it is not open.
    async fn open_document_text(&self, _uri: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn write_file(&self, uri: &str, contents: &str) -> Result<()>;
    async fn save_file(&self, uri: &str) -> Result<()>;
    async fn list_dir(&self, dir: &str) -> Result<Vec<(String, FileType)>>;
    async fn file_stats(&self, files: &[String]) -> Result<IndexMap<String, FileStats>>;
    /// Undo of a create.
    async fn remove_file(&self, _path: &str) -> Result<()> {
        unsupported("removeFile")
    }

    async fn show_virtual_file(&self, title: &str, contents: &str) -> Result<()>;
    async fn open_file(&self, path: &str) -> Result<()>;
    async fn open_url(&self, url: &str) -> Result<()>;
    async fn show_lines(&self, uri: &str, start_line: u32, end_line: u32) -> Result<()>;
    async fn open_files(&self) -> Result<Vec<String>>;
    async fn current_file(&self) -> Result<Option<CurrentFile>>;
    async fn pinned_files(&self) -> Result<Vec<String>>;
    async fn clipboard_content(&self) -> Result<ClipboardContent>;
    /// Shows a message with buttons; the label of the pressed one.
    async fn show_toast(&self, kind: ToastType, message: &str, actions: &[String]) -> Result<Option<String>>;
    /// Calls `callback` with the URI of each newly active text editor.
    fn on_did_change_active_text_editor(&self, callback: Arc<dyn Fn(String) + Send + Sync>);

    async fn run_command(&self, command: &str, options: TerminalOptions) -> Result<()>;
    async fn terminal_contents(&self) -> Result<String>;
    async fn search_results(&self, query: &str, options: SearchOptions) -> Result<String>;
    /// Standard output and standard error of a shell command.
    async fn subprocess(&self, command: &str, cwd: Option<&str>) -> Result<(String, String)>;

    async fn diff(&self, include_unstaged: bool) -> Result<Vec<String>>;
    async fn git_changed_files(&self) -> Result<Vec<GitChangedFile>>;
    async fn branch(&self, dir: &str) -> Result<String>;
    async fn repo_name(&self, dir: &str) -> Result<Option<String>>;
    async fn git_root_path(&self, dir: &str) -> Result<Option<String>>;
    /// `git status -b --porcelain` from the editor's Git model; `None` = run git (KN-130).
    async fn git_status_porcelain(&self) -> Result<Option<String>> {
        Ok(None)
    }
    /// `git diff` or `git diff --cached` from the Git model; `None` = run git (KN-130).
    async fn git_diff_cached(&self, _cached: bool) -> Result<Option<Vec<String>>> {
        Ok(None)
    }

    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>>;
    async fn goto_definition(&self, location: Location) -> Result<Vec<RangeInFile>>;
    async fn goto_implementation(&self, location: Location) -> Result<Vec<RangeInFile>>;
    async fn find_references(&self, location: Location) -> Result<Vec<RangeInFile>>;
    async fn hover(&self, location: Location) -> Result<Option<String>>;
    async fn document_symbols(&self, filepath: &str) -> Result<Vec<LspSymbol>>;
    async fn workspace_symbols(&self, query: &str) -> Result<Vec<LspSymbol>>;
    async fn prepare_call_hierarchy(&self, location: Location) -> Result<Vec<CallHierarchyItem>>;
    async fn incoming_calls(&self, location: Location) -> Result<Vec<CallHierarchyCall>>;
    async fn outgoing_calls(&self, location: Location) -> Result<Vec<CallHierarchyCall>>;

    async fn debug_locals(&self, thread_index: usize) -> Result<String>;
    async fn call_stack_sources(&self, thread_index: usize, stack_depth: usize) -> Result<Vec<String>>;
    async fn available_threads(&self) -> Result<Vec<DebugThread>>;
    async fn debug_control(&self, _request: DebugControlRequest) -> Result<DebugControlResult> {
        unsupported("debugControl")
    }
    async fn recipe_control(&self, _request: RecipeControlRequest) -> Result<RecipeControlResult> {
        unsupported("recipeControl")
    }

    async fn read_secrets(&self, keys: &[String]) -> Result<IndexMap<String, String>>;
    /// An empty value deletes the secret.
    async fn write_secrets(&self, secrets: IndexMap<String, String>) -> Result<()>;

    /// Diagnostics and auto-fix after a tool wrote files; context items for the model, often none.
    async fn run_post_edit_verification(&self, _request: PostEditVerification) -> Result<Vec<ContextItem>> {
        Ok(Vec::new())
    }

    /// The workspace checkpoint engine; `None` on hosts without one.
    fn checkpoints(&self) -> Option<Arc<dyn WorkspaceCheckpoints>> {
        None
    }
}

/// The checkpoint half of `IDE`, implemented by `knox_checkpoints`. In TypeScript each method was optional on its own;
/// every host had all of them or none.
#[async_trait]
pub trait WorkspaceCheckpoints: Send + Sync {
    /// The safety checkpoint before a mutating tool, when it is on.
    async fn before_risky_tool(&self, tool_name: &str, session_id: Option<&str>, turn_id: Option<&str>) -> Result<Option<String>>;
    /// One checkpoint for the first mutating tool of a turn, whatever the auto-checkpoint interval.
    async fn ensure_turn_checkpoint(&self, session_id: &str, turn_id: &str, tool_name: &str) -> Result<Option<String>>;
    /// Snapshots the files a tool is about to change; the id for [`Self::record_after`].
    async fn capture_before(&self, tool_name: &str, args: &Value) -> Result<Option<String>>;
    /// Records the change for undo and redo; `commit` false discards the pending snapshot.
    async fn record_after(&self, tool_name: &str, args: &Value, before_id: Option<&str>, commit: bool) -> Result<()>;

    async fn list(&self, limit: Option<usize>) -> Result<Vec<CheckpointSummary>>;
    async fn create(&self, description: Option<&str>, session_id: Option<&str>) -> Result<Option<String>>;
    async fn delete(&self, checkpoint_id: &str) -> Result<CheckpointOutcome>;
    /// Names a checkpoint after the work of its turn; `false` when it is gone.
    async fn set_label(&self, _checkpoint_id: &str, _label: &str) -> Result<bool> {
        Ok(false)
    }
    async fn pin(&self, checkpoint_id: &str, pinned: bool) -> Result<CheckpointOutcome>;
    async fn restore(&self, request: RestoreRequest) -> Result<RestoreResult>;
    async fn preview_restore(&self, checkpoint_id: &str) -> Result<Option<RestorePreview>>;
    async fn diff(&self, request: DiffRequest) -> Result<Option<CheckpointDiffSummary>>;

    async fn create_branch(&self, request: CreateBranchRequest) -> Result<BranchResult>;
    async fn switch_branch(&self, branch_id: Option<&str>, name: Option<&str>) -> Result<BranchResult>;
    async fn checkout(&self, checkpoint_id: &str) -> Result<CheckoutResult>;
    async fn cherry_pick(&self, checkpoint_id: &str) -> Result<ApplyResult>;
    async fn revert(&self, checkpoint_id: &str) -> Result<ApplyResult>;
    async fn continue_merge(&self) -> Result<ApplyResult>;
    async fn abort_merge(&self) -> Result<CheckpointOutcome>;

    async fn stash(&self, message: Option<&str>) -> Result<StashResult>;
    async fn stashes(&self) -> Result<Vec<StashSummary>>;
    async fn pop_stash(&self, stash_id: Option<&str>) -> Result<ApplyResult>;

    async fn file_history(&self, path: &str, follow: bool) -> Result<Vec<FileHistoryEntry>>;
    async fn blame(&self, path: &str, at_checkpoint_id: Option<&str>) -> Result<BlameResult>;

    async fn start_bisect(&self, bad_id: &str, good_id: Option<&str>) -> Result<BisectResult>;
    async fn mark_bisect(&self, verdict: BisectVerdict) -> Result<BisectResult>;
    async fn run_bisect(&self, command: &str) -> Result<BisectResult>;
    async fn reset_bisect(&self) -> Result<CheckpointOutcome>;

    async fn export_patch(&self, checkpoint_id: &str) -> Result<PatchExport>;
    async fn apply_patch(&self, patch: &str) -> Result<ApplyResult>;

    async fn materialize_worktree(&self, checkpoint_id: &str) -> Result<WorktreeResult>;
    async fn worktrees(&self) -> Result<Vec<WorktreeSummary>>;
    async fn remove_worktree(&self, worktree_id: &str) -> Result<CheckpointOutcome>;

    /// ORG-181: covers every one of `paths` exactly, or says why it cannot. Never deduplicated, never filtered.
    async fn create_landing(&self, request: LandingCheckpointRequest) -> Result<LandingCheckpointResult>;
    /// Puts only `paths` back.
    async fn restore_landing(&self, root: &str, checkpoint_id: &str, paths: &[String]) -> Result<CheckpointOutcome>;
    /// ORG-186: keeps texts as blobs of `root`, found by their sha-256.
    async fn put_blobs(&self, root: &str, contents: &[String]) -> Result<()>;
    /// ORG-187.
    async fn read_blob(&self, root: &str, hash: &str) -> Result<Option<Vec<u8>>>;
    /// ORG-190: fails when encryption is on and the key is missing.
    async fn cipher(&self) -> Result<Option<Arc<dyn CheckpointCipher>>>;
}
