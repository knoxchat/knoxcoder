// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The panels around the chat: jobs, worktree, staged review, hooks, git and pending edits.

use knox_types::GitChangedFile;
use knox_types::protocol::core::{HookEntry, StagedFile, WorktreeState};
use knox_types::protocol::host::PendingFile;
use knox_types::protocol::jobs::BackgroundJob;

/// The worktree that the session works in, if it has one.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Worktree {
    pub state: WorktreeState,
    pub busy: bool,
    pub error: Option<String>,
}

/// Edits of the agent that wait in the host until the user applies them (K-026).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Review {
    pub enabled: bool,
    pub busy: bool,
    pub files: Vec<StagedFile>,
    /// The file whose diff is open, and the diff.
    pub open: Option<(String, String)>,
    pub error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorktreeAction {
    Status,
    Enter,
    /// Brings its changes into the workspace.
    Apply,
    Discard,
}

impl WorktreeAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Enter => "enter",
            Self::Apply => "apply",
            Self::Discard => "discard",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewAction {
    Status,
    Enable,
    Disable,
    Diff,
    Apply,
    Discard,
}

impl ReviewAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Enable => "enable",
            Self::Disable => "disable",
            Self::Diff => "diff",
            Self::Apply => "apply",
            Self::Discard => "discard",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HooksAction {
    Status,
    /// Empties the log.
    Clear,
    Test,
}

impl HooksAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Clear => "clear",
            Self::Test => "test",
        }
    }
}

/// The configured hooks and their log (K-023).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hooks {
    pub open: bool,
    pub events: Vec<String>,
    pub entries: Vec<HookEntry>,
}

#[derive(Clone, Debug)]
pub struct PanelsState {
    pub jobs: Vec<BackgroundJob>,
    pub jobs_open: bool,
    /// Whether the user opened the list of changed files. `None` until they chose.
    pub git_open: Option<bool>,
    pub activity_open: bool,
    /// The composer is folded away, to give the transcript room.
    pub composer_collapsed: bool,
    pub worktree: Worktree,
    pub review: Review,
    pub hooks: Hooks,
    /// Uncommitted changes of the workspace.
    pub git_files: Vec<GitChangedFile>,
    pub pending_files: Vec<PendingFile>,
    /// They are being accepted or rejected.
    pub batch_busy: bool,
}

impl Default for PanelsState {
    fn default() -> Self {
        Self {
            jobs: Vec::new(),
            jobs_open: true,
            git_open: None,
            activity_open: false,
            composer_collapsed: false,
            worktree: Worktree::default(),
            review: Review::default(),
            hooks: Hooks::default(),
            git_files: Vec::new(),
            pending_files: Vec::new(),
            batch_busy: false,
        }
    }
}
