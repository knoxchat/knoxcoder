// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Workspace checkpoint requests and results, as tools, the Department and the UI see them (the `*WorkspaceCheckpoint*`
//! methods of `IDE` in `core/index.d.ts`). The engine is `knox_checkpoints`.

use serde::{Deserialize, Serialize};

/// A plain result struct: camelCase, `Option` fields left out when unset, missing fields defaulted.
macro_rules! data {
    ($($(#[$meta:meta])* pub struct $name:ident { $($(#[$field_meta:meta])* pub $field:ident: $ty:ty),* $(,)? })*) => {$(
        $(#[$meta])*
        #[serde_with::skip_serializing_none]
        #[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        pub struct $name { $($(#[$field_meta])* pub $field: $ty),* }
    )*};
}
pub(crate) use data;

/// [`data`] for shapes TypeScript spelled in snake_case (Memory Brain rows).
macro_rules! snake_data {
    ($($(#[$meta:meta])* pub struct $name:ident { $($(#[$field_meta:meta])* pub $field:ident: $ty:ty),* $(,)? })*) => {$(
        $(#[$meta])*
        #[serde_with::skip_serializing_none]
        #[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(default)]
        pub struct $name { $($(#[$field_meta])* pub $field: $ty),* }
    )*};
}
pub(crate) use snake_data;

data! {
    pub struct CheckpointSummary {
        pub id: String,
        pub description: String,
        pub created: String,
        pub session_id: Option<String>,
        pub file_count: Option<u32>,
        pub branch: Option<String>,
        pub label: Option<String>,
    }

    pub struct CheckpointConflict { pub path: String }
    pub struct FailedFile { pub path: String, pub error: String }
    pub struct SkippedFile { pub path: String, pub reason: String }

    /// The common `{ success, message }` answer.
    pub struct CheckpointOutcome { pub success: bool, pub message: Option<String> }

    pub struct LandingCheckpointRequest {
        pub root: String,
        pub description: String,
        pub tags: Vec<String>,
        pub paths: Vec<String>,
    }

    /// The checkpoint id, or the reason it cannot cover every path.
    pub struct LandingCheckpointResult { pub id: Option<String>, pub problem: Option<String> }

    pub struct CreateBranchRequest { pub name: String, pub checkpoint_id: Option<String>, pub description: Option<String> }

    pub struct BranchResult {
        pub success: bool,
        pub branch_id: Option<String>,
        pub name: Option<String>,
        pub head_checkpoint_id: Option<String>,
        pub stashed: Option<bool>,
        pub stash_id: Option<String>,
        pub message: Option<String>,
    }

    pub struct CheckoutResult {
        pub success: bool,
        pub checkpoint_id: Option<String>,
        pub detached: Option<bool>,
        pub stashed: Option<bool>,
        pub stash_id: Option<String>,
        pub message: Option<String>,
    }

    /// Cherry-pick, revert, merge continue, stash pop and patch apply.
    pub struct ApplyResult {
        pub success: bool,
        pub empty: Option<bool>,
        pub checkpoint_id: Option<String>,
        pub stash_id: Option<String>,
        pub restored_files: Vec<String>,
        pub removed_files: Vec<String>,
        pub conflicts: Vec<CheckpointConflict>,
        /// The conflicts are marked in the files: resolve them and continue, or abort.
        pub merge_in_progress: Option<bool>,
        pub message: Option<String>,
    }

    pub struct RestoreRequest { pub checkpoint_id: String, pub rewind_memory: bool }

    pub struct RestoreResult {
        pub success: bool,
        pub restored_files: Vec<String>,
        pub failed_files: Vec<FailedFile>,
        pub skipped_files: Vec<SkippedFile>,
        pub message: Option<String>,
        pub memory_rewound: Option<bool>,
        pub memory_message: Option<String>,
    }

    pub struct RestorePreviewFile {
        pub relative_path: String,
        /// `overwrite`, `create` or `delete`.
        pub action: String,
        pub additions: u32,
        pub deletions: u32,
        pub hunk_count: u32,
    }

    /// Dry run of a restore against the live workspace. The counts are restore-oriented.
    pub struct RestorePreview {
        pub checkpoint_id: String,
        pub description: String,
        pub modified: u32,
        pub added: u32,
        pub deleted: u32,
        pub files: Vec<RestorePreviewFile>,
        pub write_paths: Vec<String>,
        pub extra_paths: Vec<String>,
        pub skipped_files: Vec<SkippedFile>,
    }

    pub struct CheckpointRef { pub id: String, pub description: String, pub created: String }

    pub struct CheckpointDiffFile {
        pub relative_path: String,
        /// `added`, `deleted`, `modified`, `renamed` or `copied`.
        pub status: String,
        pub old_path: Option<String>,
        pub additions: u32,
        pub deletions: u32,
        pub hunk_count: u32,
    }

    pub struct CheckpointDiffSummary {
        pub old_checkpoint: Option<CheckpointRef>,
        pub new_checkpoint: CheckpointRef,
        pub files: Vec<CheckpointDiffFile>,
    }

    pub struct DiffRequest {
        pub checkpoint_id: String,
        pub compare_to_checkpoint_id: Option<String>,
        pub compare_to_workspace: bool,
    }

    pub struct StashResult {
        pub success: bool,
        pub empty: Option<bool>,
        pub stash_id: Option<String>,
        pub file_count: Option<u32>,
        pub message: Option<String>,
    }

    pub struct StashSummary { pub id: String, pub message: Option<String>, pub created: String, pub file_count: u32 }

    pub struct FileHistoryEntry {
        pub checkpoint_id: String,
        pub description: String,
        pub created: String,
        pub relative_path: String,
        pub hash: Option<String>,
        pub deleted: bool,
    }

    pub struct BisectResult {
        pub success: bool,
        pub done: bool,
        pub current_id: Option<String>,
        pub first_bad_id: Option<String>,
        pub remaining: u32,
        /// Set by an automatic run only.
        pub steps: Option<u32>,
        pub message: Option<String>,
    }

    pub struct PatchExport {
        pub success: bool,
        pub patch: Option<String>,
        pub checkpoint_id: Option<String>,
        pub file_count: Option<u32>,
        pub message: Option<String>,
    }

    pub struct WorktreeResult {
        pub success: bool,
        pub worktree_id: Option<String>,
        pub path: Option<String>,
        pub file_count: Option<u32>,
        pub message: Option<String>,
    }

    pub struct WorktreeSummary {
        pub id: String,
        pub path: String,
        pub checkpoint_id: String,
        pub created_at: String,
        pub file_count: u32,
    }

    pub struct BlameRange {
        pub start_line: u32,
        pub end_line: u32,
        pub checkpoint_id: Option<String>,
        pub label: Option<String>,
        pub description: Option<String>,
        pub origin_path: Option<String>,
    }

    pub struct BlameResult {
        pub relative_path: String,
        pub at_checkpoint_id: Option<String>,
        /// `binary` or `missing`.
        pub unsupported: Option<String>,
        pub ranges: Vec<BlameRange>,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BisectVerdict {
    Good,
    Bad,
    Skip,
}
