// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What recipes need of the app: the blobs of the checkpoints, the files of the workspace, and the normal tools that change
//! them, so that permissions, review, the bounds of the workspace and the checkpoint of the turn hold for a replay as they
//! do for the model. Nothing in [`recipes`](super) writes a file of the workspace itself.
//!
//! [`Workspace`](super::preconditions::Workspace) is the fourth trait, for the preconditions.

use super::Recipe;
use anyhow::Result;
use async_trait::async_trait;

#[async_trait]
pub trait Blobs: Send + Sync {
    /// The bytes of a checkpoint blob by its SHA-256, or `None` when it is no longer there.
    async fn read_blob(&self, hash: &str) -> Result<Option<Vec<u8>>>;
}

/// Reads the workspace. Paths are relative to its root and have passed [`paths::is_safe`](super::paths::is_safe).
#[async_trait]
pub trait Files: Blobs {
    /// The SHA-256 of the bytes on disk, or `None` when there is no file.
    async fn current_hash(&self, path: &str) -> Result<Option<String>>;
    /// The text on disk, or `None` when there is no file.
    async fn read_current(&self, path: &str) -> Result<Option<String>>;
    /// Whether the path still leads into the workspace when links are followed; see
    /// [`paths::stays_inside`](super::paths::stays_inside).
    async fn stays_inside(&self, path: &str) -> bool;
    /// Why the command guard refuses a command (`detectDangerousCommand`).
    fn danger(&self, command: &str) -> Option<String>;
}

/// Changes the workspace with the normal tools. An error means that the step did not happen, also when a review holds it.
#[async_trait]
pub trait Tools: Files {
    /// Saves the state before a replay and returns the id of the checkpoint.
    async fn create_checkpoint(&self, label: &str) -> Result<String>;
    async fn restore_checkpoint(&self, id: &str) -> Result<()>;
    async fn write_file(&self, path: &str, content: &[u8]) -> Result<()>;
    async fn delete_file(&self, path: &str) -> Result<()>;
    async fn run_command(&self, command: &str) -> Result<()>;
    /// Runs the check of the recipe again. The error is what it said, or empty.
    async fn verify(&self, recipe: &Recipe) -> Result<()>;
}
