// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The way of every tool to change files. [`commit`] checks what the change does to tests, that the call still runs, and that each
//! file is where the user allowed it, then writes all files or none.
//!
//! The policy has seen the arguments of the call; here it sees the files they turned out to mean. Checkpoint, build and events around
//! a call are in [`crate::run`].

use crate::call::locks;
use crate::context::ToolContext;
use crate::guards;
use anyhow::{Result, anyhow};
use knox_config::policy::{self, PolicyInput, paths};
use knox_config::project_path;
use knox_types::{CancellationToken, ContextItem, Ide, ToolCallError, ToolCallErrorCode};
use knox_util::i18n::t_with;
use knox_util::log::Logger;
use knox_util::uri;
use serde_json::json;
use std::sync::Arc;

const LOG: Logger = Logger("Write");

/// One file and its text before and after; `None`: there is no file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Change {
    /// The path as the model gave it, for messages.
    pub path: String,
    pub uri: String,
    pub before: Option<String>,
    pub after: Option<String>,
    /// The file moves to this path and URI, with the text after.
    pub move_to: Option<(String, String)>,
}

/// Who writes: the tool, and what it does, for `Edit file cancelled`.
#[derive(Clone, Copy, Debug)]
pub struct Writer {
    pub tool: &'static str,
    pub action: &'static str,
}

#[derive(Debug)]
pub enum Written {
    /// The files are written; the model gets these warnings too.
    Done(Vec<ContextItem>),
    /// Nothing is written; the model gets this instead of a result.
    Blocked(ContextItem),
}

/// Why nothing was written.
#[derive(Debug)]
pub enum Failure {
    /// The policy, or the user who stopped the call.
    Refused(ToolCallError),
    /// The editor or the disk. What was written before is undone.
    Disk(anyhow::Error),
}

impl Failure {
    /// The error for the model, with `explain` around that of the disk.
    pub fn explained(self, explain: impl FnOnce(&str) -> String) -> anyhow::Error {
        match self {
            Self::Refused(error) => error.into(),
            Self::Disk(error) => anyhow!(explain(&error.to_string())),
        }
    }
}

/// The URI of a file to write (`inferResolvedUriFromRelativePath`).
pub async fn target(cx: &ToolContext, path: &str) -> Result<String> {
    project_path::to_write(&*cx.ide, path).await.map_err(|error| anyhow!(t_with("failedToResolveFilePath", &[("filepath", &path), ("error", &error)])))
}

/// The disk said that the folder of a file is not there.
pub fn is_missing_folder(message: &str) -> bool {
    message.contains("ENOENT") || message.to_lowercase().contains("no such file or directory")
}

/// Shows a written file; it is written also when that fails.
pub async fn open(cx: &ToolContext, path: &str, uri: &str) {
    if let Err(error) = cx.ide.open_file(uri).await {
        LOG.warn(t_with("createdButFailedToOpen", &[("filepath", &path), ("error", &error)]));
    }
}

/// The checks before a write; warnings, or the item that blocks it.
fn guard(cx: &ToolContext, changes: &[Change]) -> Result<Vec<ContextItem>, ContextItem> {
    let mut warnings = Vec::new();
    for change in changes {
        let path = change.move_to.as_ref().map_or(&change.path, |(path, _)| path);
        let verdict = guards::check(&cx.turn, path, change.before.as_deref().unwrap_or_default(), change.after.as_deref().unwrap_or_default());
        if let Some(block) = verdict.block {
            return Err(block);
        }
        warnings.extend(verdict.warnings);
    }
    Ok(warnings)
}

/// Asks the policy again, about the file a path turned out to mean: a path may name an open file elsewhere, and a command may have
/// replaced a folder with a link since the call was allowed.
pub(crate) fn check_place(cx: &ToolContext, tool: &str, uri: &str, dirs: &[String]) -> Result<(), ToolCallError> {
    let home = paths::home_dir();
    let file = uri::to_path(uri);
    // Rules and scopes are about paths in the workspace, and a relative path means the first folder.
    let relative = dirs.first().and_then(|dir| file.strip_prefix(uri::to_path(dir)).ok());
    let path = relative.unwrap_or(&file).to_string_lossy().replace('\\', "/");
    let file = file.to_string_lossy();
    let args = json!({ "filepath": path });
    policy::assert_allowed(&PolicyInput {
        tool_name: tool,
        args: Some(&args),
        policy: cx.options.policy.as_ref(),
        workspace_dirs: dirs,
        home: Some(&home),
        narrowing: cx.options.narrowing.as_deref().map(|narrowing| narrowing as policy::Narrowing),
        ..PolicyInput::default()
    })?;
    if paths::is_outside_workspace(&file, dirs, &home) && !cx.known_outside.contains(&locks::key(&file, dirs)) {
        let message = format!("Refusing to write \"{file}\": it is outside the workspace, which the call did not say.");
        return Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, tool, message));
    }
    Ok(())
}

/// Writes the changes in this order, all or none.
pub async fn commit(cx: &ToolContext, writer: Writer, changes: Vec<Change>) -> Result<Written, Failure> {
    let warnings = match guard(cx, &changes) {
        Ok(warnings) => warnings,
        Err(block) => return Ok(Written::Blocked(block)),
    };
    let cancelled = || Failure::Refused(ToolCallError::cancelled(writer.tool, format!("{} cancelled", writer.action)));
    if cx.cancel.is_cancelled() {
        return Err(cancelled());
    }
    let dirs = match &cx.options.workspace_dirs {
        Some(dirs) => dirs.clone(),
        None => cx.ide.workspace_dirs().await.map_err(Failure::Disk)?,
    };
    for uri in changes.iter().flat_map(|change| std::iter::once(&change.uri).chain(change.move_to.as_ref().map(|(_, uri)| uri))) {
        check_place(cx, writer.tool, uri, &dirs).map_err(Failure::Refused)?;
    }
    let steps: Vec<Step> = changes.into_iter().flat_map(Step::of).collect();
    // In a task of its own: when the caller is dropped, the files are still all written or none.
    let (ide, cancel, services) = (Arc::clone(&cx.ide), cx.cancel.clone(), Arc::clone(&cx.services));
    let task = tokio::spawn(async move {
        let is_written = write_all(&*ide, &steps, &cancel).await?;
        for (step, text) in steps.iter().filter(|_| is_written).filter_map(|step| Some((step, step.after.as_deref()?))) {
            services.seen_files.note(&step.uri, text);
        }
        Ok(is_written)
    });
    match task.await.map_err(anyhow::Error::from).and_then(|result| result) {
        Ok(true) => Ok(Written::Done(warnings)),
        Ok(false) => Err(cancelled()),
        Err(error) => Err(Failure::Disk(error)),
    }
}

/// One write or removal, and the text to put back.
pub(crate) struct Step {
    pub uri: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl Step {
    fn of(change: Change) -> Vec<Self> {
        let Change { uri, before, after, move_to, .. } = change;
        match move_to {
            Some((_, target)) => vec![Self { uri: target, before: None, after }, Self { uri, before, after: None }],
            None => vec![Self { uri, before, after }],
        }
    }
}

async fn put(ide: &dyn Ide, uri: &str, text: Option<&str>) -> Result<()> {
    match text {
        Some(text) => ide.write_file(uri, text).await,
        None => ide.remove_file(uri).await,
    }
}

/// Writes all or none. `false`: stopped between two files, and undone.
pub(crate) async fn write_all(ide: &dyn Ide, steps: &[Step], cancel: &CancellationToken) -> Result<bool> {
    let mut outcome = Ok(true);
    let mut done = 0;
    for step in steps {
        if cancel.is_cancelled() {
            outcome = Ok(false);
            break;
        }
        if let Err(error) = put(ide, &step.uri, step.after.as_deref()).await {
            outcome = Err(error);
            break;
        }
        done += 1;
    }
    if !matches!(outcome, Ok(true)) {
        for step in steps[..done].iter().rev() {
            if let Err(error) = put(ide, &step.uri, step.before.as_deref()).await {
                LOG.error(format_args!("{} could not be put back: {error}", step.uri));
            }
        }
    }
    outcome
}

#[cfg(test)]
mod tests;
