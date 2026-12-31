// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A tree where the queue verifies changes (ORG-061): the tree of the user as it is now, with what is not committed.

use super::checkpoint::Folders;
use super::{Checkouts, InUse, TreeOptions, git, setup, write_files};
use crate::department::LOG;
use crate::ports::{QueueTree, VerifyPurpose, VerifyTarget, Writes};
use crate::types::TreeSource;
use anyhow::{Context, Result};
use async_trait::async_trait;
use knox_tools::worktree::EnterOptions;
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::runtime::Handle;
use tokio::task::spawn_blocking;

/// What is left to remove of a tree.
struct Remains {
    workspace: PathBuf,
    checkouts: Arc<Checkouts>,
    path: PathBuf,
    kind: TreeSource,
    linked: Vec<String>,
    /// The cleaning must not take a tree that is being verified (ORG-156).
    held: Arc<InUse>,
}

impl Remains {
    async fn remove(self) {
        let Self { workspace, checkouts, path, kind, linked, held } = self;
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let removed = match kind {
            TreeSource::Git => git::remove_worktree(&workspace, &path, linked, &format!("knox/{name}")).await,
            TreeSource::Checkpoint => checkouts.remove_copy(path, linked).await,
        };
        if let Err(error) = removed {
            LOG.warn(format_args!("{name} is removed later: {error:#}"));
        }
        drop(held);
    }
}

pub(super) struct Tree {
    options: Arc<TreeOptions>,
    path: PathBuf,
    /// Why it may not be runnable.
    note: Mutex<Option<String>>,
    /// `None` once it is removed.
    remains: Mutex<Option<Remains>>,
}

impl Tree {
    /// Nothing is there yet. When this is dropped, what is there by then is removed.
    pub fn new(options: &Arc<TreeOptions>, checkouts: &Arc<Checkouts>, name: &str) -> Self {
        let path = checkouts.dir.join(name);
        let remains = Remains {
            workspace: options.workspace.clone(),
            checkouts: Arc::clone(checkouts),
            path: path.clone(),
            kind: options.setup.trees.unwrap_or(TreeSource::Git),
            linked: Vec::new(),
            held: Arc::new(checkouts.hold(&path)),
        };
        Self { options: Arc::clone(options), path, note: Mutex::default(), remains: Mutex::new(Some(remains)) }
    }

    pub async fn check_out_git(&mut self) -> Result<()> {
        let name = self.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let place = EnterOptions {
            path: Some(self.path.clone()),
            branch: Some(format!("knox/{name}")),
            root: Some(self.options.workspace.clone()),
            ..EnterOptions::default()
        };
        git::check_out(&self.options, &format!("org-{name}"), place).await.context("integration tree")?;
        let known = git::tracked(&self.options.workspace).await?;
        self.furnish(known).await
    }

    pub async fn check_out_copy(&mut self) -> Result<()> {
        let Some((checkouts, held)) = self.remains.lock().as_ref().map(|remains| (Arc::clone(&remains.checkouts), Arc::clone(&remains.held))) else {
            return Ok(());
        };
        let (base, _) = checkouts.copy(&self.options.workspace, held, Vec::new(), Folders::All).await.context("integration tree")?;
        self.furnish(base.files.keys().cloned().collect()).await
    }

    async fn furnish(&self, known: Vec<String>) -> Result<()> {
        let (workspace, path, config) = (self.options.workspace.clone(), self.path.clone(), self.options.setup.clone());
        let setup::Links { linked, mut problems } = spawn_blocking(move || setup::link(&workspace, &path, &config, &known)).await?;
        if let Some(remains) = &mut *self.remains.lock() {
            remains.linked = linked;
        }
        problems.extend(setup::run(&self.path, &self.options.setup, &*self.options.runner).await);
        *self.note.lock() = Some(problems.join("\n")).filter(|note| !note.is_empty());
        Ok(())
    }
}

#[async_trait]
impl QueueTree for Tree {
    fn target(&self) -> VerifyTarget {
        VerifyTarget { root: self.path.clone(), purpose: VerifyPurpose::Integrated, note: self.note.lock().clone() }
    }

    async fn write(&self, writes: &Writes) -> Result<()> {
        let is_manifest = setup::touches_manifest(writes.texts.keys().chain(writes.bytes.keys()).map(String::as_str));
        let (path, writes) = (self.path.clone(), writes.clone());
        spawn_blocking(move || write_files(&path, &writes)).await??;
        // Links cannot give a new package.
        if is_manifest {
            let has_command = self.options.setup.setup.as_ref().is_some_and(|command| !command.is_empty());
            let problem = if has_command { setup::run(&self.path, &self.options.setup, &*self.options.runner).await } else { Some(setup::NO_SETUP.into()) };
            *self.note.lock() = problem;
        }
        Ok(())
    }

    async fn dispose(&self) {
        let remains = self.remains.lock().take();
        if let Some(remains) = remains
            && let Err(error) = tokio::spawn(remains.remove()).await
        {
            LOG.warn(format_args!("{} is removed later: {error}", self.path.display()));
        }
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        // Without a runtime, the next cleaning does it.
        if let (Some(remains), Ok(runtime)) = (self.remains.get_mut().take(), Handle::try_current()) {
            runtime.spawn(remains.remove());
        }
    }
}
