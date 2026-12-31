// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the engine needs from the editor. The app implements [`Host`]; the engine has no windows of its own.
//!
//! The engine calls it from worker threads, where it may wait for an answer of the user.

use crate::engine::transfer::OnRecipes;
use crate::time::Time;
use async_trait::async_trait;
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Info,
    Warning,
    Error,
}

/// A warning with buttons.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub modal: bool,
    pub buttons: Vec<String>,
}

/// A row of a quick pick.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub label: String,
    pub description: String,
    pub detail: String,
}

/// A notification with a bar that the user can cancel.
pub trait Progress: Send + Sync {
    /// How much is done, 0 to 100, and what comes now.
    fn report(&self, percent: f64, message: &str);
    fn is_cancelled(&self) -> bool;
}

/// Asks Memory Brain to remember what it knew when a checkpoint was made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryPin {
    pub checkpoint_id: String,
    pub label: String,
    pub session_id: Option<String>,
    pub files: Vec<String>,
}

/// Files of the workspace came back from a checkpoint (`CheckpointRestoredPayload`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoredCheckpoint {
    pub checkpoint_id: String,
    pub description: String,
    pub created: Time,
    /// Those that were written.
    pub files: Vec<String>,
    /// Those that the checkpoint does not have, so they were deleted.
    pub removed: Vec<String>,
    /// The conversation of the checkpoint, or the one that runs now.
    pub session_id: Option<String>,
    /// The memory shall go back to the checkpoint too.
    pub rewind_memory: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryRewind {
    pub rewound: bool,
    pub message: Option<String>,
}

#[async_trait]
pub trait Host: Send + Sync {
    /// The paths of the open folders, the first one first.
    fn workspace_folders(&self) -> Vec<String>;
    /// A setting such as `knox.checkpoints.maxCheckpoints` as the editor resolves it: the default when the user set none.
    fn setting(&self, id: &str) -> Option<Value>;
    /// Changes a setting of the user; `None` removes it.
    async fn set_setting(&self, id: &str, value: Option<Value>) -> anyhow::Result<()>;
    /// The files with changes that are not saved.
    fn unsaved_files(&self) -> Vec<String>;
    /// Who acted, in the audit log.
    fn machine_id(&self) -> String;

    async fn secret(&self, id: &str) -> anyhow::Result<Option<String>>;
    async fn set_secret(&self, id: &str, value: &str) -> anyhow::Result<()>;

    fn notify(&self, level: Level, text: &str);
    /// The index of the button, or `None` when the question was closed.
    async fn ask(&self, question: Question) -> Option<usize>;
    async fn choose(&self, placeholder: &str, choices: Vec<Choice>) -> Option<usize>;

    /// Lets the user check rows; those in `checked` are at first. `None` when the list was closed, or cannot be shown.
    async fn choose_many(&self, _placeholder: &str, _choices: Vec<Choice>, _checked: &[usize]) -> Option<Vec<usize>> {
        None
    }

    /// Asks for a line of text. `None` when the user called it off, or cannot be asked.
    async fn input(&self, _prompt: &str, _placeholder: &str, _value: &str) -> Option<String> {
        None
    }

    /// Asks where to save a file. `filter` names the kind of files with these `extensions`.
    async fn save_file(&self, _suggested: &str, _filter: &str, _extensions: &[&str]) -> Option<PathBuf> {
        None
    }

    fn open_file(&self, _path: &Path) {}

    /// Shows a file or a folder in the file manager.
    fn reveal(&self, _path: &Path) {}

    fn progress(&self, title: &str) -> Box<dyn Progress>;

    /// Why the shell must not run a command that the agent chose. The app asks the policy (`detectDangerousCommand` of
    /// `core/policy`); without an answer nothing runs.
    fn refuse_command(&self, _command: &str) -> Option<String> {
        Some("commands cannot be checked here".into())
    }

    /// The numbers of recipes of the project and of all projects, for the dashboard.
    async fn recipe_counts(&self) -> Option<(usize, usize)> {
        None
    }

    /// MC-63: the verified recipes of the project, which the user may put into a shared bundle; none while recipes are off.
    async fn shareable_recipes(&self) -> Vec<Value> {
        Vec::new()
    }

    /// Takes the recipes of an imported bundle as candidates; `None` while recipes are off.
    fn import_recipes(&self) -> Option<OnRecipes> {
        None
    }

    /// The history that old versions kept outside of the store: `checkpoint-history.json` in the global storage of the
    /// extension, or the global state `knox.checkpointHistory`. Read when a folder has no store.
    fn legacy_history(&self) -> Option<Value> {
        None
    }

    /// Called on a worker thread after a checkpoint was made. A failure is only logged.
    fn pin_memory(&self, _pin: &MemoryPin) -> anyhow::Result<()> {
        Ok(())
    }

    /// The checkpoint is gone, and with it the need for its memory pins.
    fn unpin_memory(&self, _checkpoint_id: &str) -> anyhow::Result<()> {
        Ok(())
    }

    /// MC-61: what the user asked for in the current turn of a session.
    fn turn_intent(&self, _session_id: &str) -> Option<String> {
        None
    }

    /// A turn of a session has its checkpoint now.
    fn attach_turn(&self, _session_id: &str, _checkpoint_id: &str) {}

    /// Called after a restore that the user or the agent asked for. The app tells its pages, Memory Brain and the recipes
    /// (`notifyRestore.ts`), and rewinds the memory when that is wanted.
    async fn checkpoint_restored(&self, _restored: &RestoredCheckpoint) -> MemoryRewind {
        MemoryRewind::default()
    }
}
