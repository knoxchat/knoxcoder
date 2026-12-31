// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checkpoints as they are saved (`manager/types.ts`). The order of the fields is the order of the keys in the files.

use crate::time::Time;
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;
use std::collections::HashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureMode {
    /// Every tracked file.
    Baseline,
    /// The files that changed since the parent.
    Delta,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeType {
    Created,
    Modified,
    Deleted,
}

impl ChangeType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Modified => "modified",
            Self::Deleted => "deleted",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    TooLarge,
    Unreadable,
    BinaryDisabled,
    UnsafePath,
}

impl SkipReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TooLarge => "too_large",
            Self::Unreadable => "unreadable",
            Self::BinaryDisabled => "binary_disabled",
            Self::UnsafePath => "unsafe_path",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedFile {
    pub path: String,
    pub reason: SkipReason,
}

fn utf8() -> String {
    "utf8".into()
}

/// One file of a checkpoint. Its bytes are the blob `hash`.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSnapshot {
    #[serde(default)]
    pub relative_path: String,
    /// SHA-256 of the raw bytes. Schema 1 has the content instead.
    pub hash: Option<String>,
    /// `utf8`, `utf16le`, `utf16be`, or `base64` for binary: how the content is shown, not how it is stored.
    #[serde(default = "utf8")]
    pub encoding: String,
    #[serde(default)]
    pub last_modified: Time,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
    pub change_type: Option<ChangeType>,
    /// Path in the parent when this is a renamed file (CP-40).
    pub renamed_from: Option<String>,
    /// Path in the parent when this is a copy.
    pub copied_from: Option<String>,
    /// Only in manifests of schema 1.
    pub content: Option<String>,
}

impl FileSnapshot {
    pub fn is_deleted(&self) -> bool {
        self.deleted || self.change_type == Some(ChangeType::Deleted)
    }

    /// The path as every lookup spells it: 2.x on Windows once wrote backslashes.
    pub fn posix_path(&self) -> String {
        self.relative_path.replace('\\', "/")
    }
}

/// One path before a landing wrote it (ORG-181).
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LandingFileState {
    pub path: String,
    /// Unset when `absent`.
    pub hash: Option<String>,
    pub size: Option<u64>,
    /// Permission bits.
    pub mode: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub absent: bool,
}

#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConversationContext {
    pub role: String,
    pub message_content: String,
    pub timestamp: String,
    pub index: i64,
    pub session_id: Option<String>,
    pub allow_empty: Option<bool>,
}

impl From<&ConversationContext> for knox_types::protocol::host::ConversationContext {
    fn from(context: &ConversationContext) -> Self {
        Self {
            message_content: context.message_content.clone(),
            role: context.role.clone(),
            timestamp: context.timestamp.clone(),
            index: u32::try_from(context.index).unwrap_or_default(),
        }
    }
}

#[skip_serializing_none]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FileStats {
    pub total: usize,
    pub created: usize,
    pub deleted: usize,
    pub modified: usize,
    pub inventory_count: Option<usize>,
    /// Rename pairs, counted apart from created and deleted (CP-40).
    pub renamed: Option<usize>,
    pub copied: Option<usize>,
}

impl FileStats {
    pub fn of(snapshots: &[FileSnapshot], inventory_count: Option<usize>) -> Self {
        let sources: HashSet<&str> = snapshots.iter().filter_map(|snapshot| snapshot.renamed_from.as_deref()).filter(|path| !path.is_empty()).collect();
        let named = |path: &Option<String>| path.as_deref().is_some_and(|path| !path.is_empty());
        let mut stats = Self { total: snapshots.len(), inventory_count, ..Self::default() };
        let (mut renamed, mut copied) = (0, 0);
        for snapshot in snapshots {
            let (is_rename, is_copy) = (named(&snapshot.renamed_from), named(&snapshot.copied_from));
            renamed += usize::from(is_rename && !snapshot.deleted);
            copied += usize::from(is_copy && !is_rename && !snapshot.deleted);
            let created = snapshot.change_type == Some(ChangeType::Created) && !is_rename && !is_copy;
            stats.created += usize::from(created);
            if snapshot.is_deleted() {
                let moved = sources.contains(snapshot.relative_path.as_str()) || sources.contains(snapshot.posix_path().as_str());
                stats.deleted += usize::from(!moved);
            } else if !created && !is_rename && !is_copy {
                stats.modified += 1;
            }
        }
        stats.renamed = (renamed > 0).then_some(renamed);
        stats.copied = (copied > 0).then_some(copied);
        stats
    }
}

/// What the index keeps of a checkpoint; [`Manifest`] adds the files.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Checkpoint {
    pub id: String,
    pub description: String,
    pub created: Time,
    pub message_id: Option<String>,
    pub stable_id: Option<String>,
    pub workspace_path: Option<String>,
    /// Hash of the canonical workspace path (CP-10).
    pub workspace_key: Option<String>,
    pub capture_mode: Option<CaptureMode>,
    pub skipped_files: Option<Vec<SkippedFile>>,
    pub schema_version: Option<u32>,
    pub content_sha256: Option<String>,
    /// Retention never takes a pinned checkpoint.
    pub pinned: Option<bool>,
    pub tags: Option<Vec<String>>,
    /// The chat, agent or manual session (CP-31). Not in `conversation_context`, which would mark a manual checkpoint as AI.
    pub session_id: Option<String>,
    /// What the user asked for in the turn: redacted, one line, cut (MC-61).
    pub intent: Option<String>,
    /// Summary of the turn: "Add JWT middleware · 3 files in src/auth" (MC-60).
    pub label: Option<String>,
    /// The line this checkpoint belongs to (CP-24).
    pub branch_id: Option<String>,
    pub parent_checkpoint_id: Option<String>,
    /// Every parent, first one first; a merge has the target head, then the source head.
    pub parent_checkpoint_ids: Option<Vec<String>>,
    /// The first paths this checkpoint changed, for searching (CP-32).
    pub changed_paths: Option<Vec<String>>,
    pub conversation_context: Option<ConversationContext>,
    pub file_stats: Option<FileStats>,
}

impl Checkpoint {
    /// The number of files in lists: the whole tree, not only what changed.
    pub fn listed_file_count(&self) -> usize {
        self.file_stats.and_then(|stats| stats.inventory_count).unwrap_or(0)
    }

    pub fn is_pinned(&self) -> bool {
        self.pinned == Some(true)
    }

    pub fn tagged(&self, tag: &str) -> bool {
        self.tags.iter().flatten().any(|own| own == tag)
    }
}

/// A checkpoint with its files.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    #[serde(flatten)]
    pub info: Checkpoint,
    #[serde(default)]
    pub file_snapshots: Vec<FileSnapshot>,
    /// Every path of the tree that can be rebuilt; without the skipped ones.
    pub file_inventory: Option<Vec<String>>,
    /// The state of every path a landing was about to write (ORG-181).
    pub landing_files: Option<Vec<LandingFileState>>,
}

impl Manifest {
    /// The number of files in lists: the whole tree, not only what changed (`listedCheckpointFileCount`).
    pub fn listed_file_count(&self) -> usize {
        let count = self.file_inventory.as_ref().map(Vec::len).or(self.info.file_stats.and_then(|stats| stats.inventory_count));
        count.unwrap_or_else(|| self.file_snapshots.iter().filter(|file| !file.is_deleted()).count())
    }

    pub fn file_stats(&self) -> FileStats {
        let count = self.file_inventory.as_ref().map(Vec::len).or(self.info.file_stats.and_then(|stats| stats.inventory_count));
        match self.info.file_stats {
            Some(stats) if self.file_snapshots.is_empty() => {
                FileStats { inventory_count: count, renamed: stats.renamed.filter(|n| *n > 0), copied: stats.copied.filter(|n| *n > 0), ..stats }
            }
            _ => FileStats::of(&self.file_snapshots, count),
        }
    }
}

/// A named line of checkpoints (CP-24). Not git.
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Branch {
    pub id: String,
    pub name: String,
    pub head_checkpoint_id: String,
    /// Where it left its parent; never moves.
    pub base_checkpoint_id: String,
    pub parent_branch_id: Option<String>,
    pub created_at: Time,
    pub description: Option<String>,
}

/// A checked-out checkpoint that is not the head of a branch (CP-39).
#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Detached {
    pub checkpoint_id: String,
    pub previous_branch_id: Option<String>,
}

/// Message or stable id → checkpoint id, in the order of creation.
pub type IdMap = IndexMap<String, String>;
