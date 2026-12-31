// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A bisect that asks a command instead of the user (CP-46, `bisectRun`). The checkpoints wait only while a candidate is
//! written, not while the command runs.

use super::CheckpointManager;
use crate::engine::LOG;
use anyhow::Context;
use knox_shell::process::{Signal, kill_tree};
use knox_types::checkpoint::{BisectResult, BisectVerdict};
use knox_util::js;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

const MOST_STEPS: u32 = 64;
const TIMEOUT: Duration = Duration::from_secs(60);

fn stopped(steps: u32, remaining: usize, message: String) -> BisectResult {
    BisectResult { steps: Some(steps), remaining: u32::try_from(remaining).unwrap_or(u32::MAX), message: Some(message), ..BisectResult::default() }
}

#[cfg(unix)]
fn login_shell(command: &str) -> Command {
    let mut shell = Command::new(knox_shell::process::shell());
    shell.arg("-lc").arg(command).process_group(0);
    shell
}

#[cfg(not(unix))]
fn login_shell(command: &str) -> Command {
    knox_shell::process::shell_command(command)
}

/// Ends a command with everything it started, also when nobody waits for it any more.
struct Running(Option<u32>);

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(leader) = self.0 {
            kill_tree(leader, Signal::Kill);
        }
    }
}

/// As `git bisect run`: 0 is good, 125 cannot be tested, all else is bad, also a command that takes too long. What it prints
/// does not matter.
async fn ask(command: &str, worktree: &Path, timeout: Duration) -> anyhow::Result<BisectVerdict> {
    let mut shell = login_shell(command);
    shell.current_dir(worktree).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // 2.x called a checkpoint bad when the shell did not even start.
    let mut child = shell.spawn().with_context(|| format!("Cannot run the command in {}", worktree.display()))?;
    let mut running = Running(child.id());
    let Ok(status) = tokio::time::timeout(timeout, child.wait()).await else {
        LOG.info("The bisect command took too long, which counts as bad");
        return Ok(BisectVerdict::Bad);
    };
    // The process is gone, and its number can be that of another one soon.
    running.0 = None;
    Ok(match status.context("Cannot wait for the command")?.code() {
        Some(0) => BisectVerdict::Good,
        Some(125) => BisectVerdict::Skip,
        _ => BisectVerdict::Bad,
    })
}

impl CheckpointManager {
    /// Tests each candidate of the bisect that runs with `command`, in the worktree of the candidate.
    pub async fn run_bisect(&self, command: &str) -> anyhow::Result<BisectResult> {
        self.run_bisect_within(command, TIMEOUT).await
    }

    pub(crate) async fn run_bisect_within(&self, command: &str, timeout: Duration) -> anyhow::Result<BisectResult> {
        let command = js::trim(command);
        if command.is_empty() {
            return Ok(stopped(0, 0, "command is required".into()));
        }
        if let Some(reason) = self.shared.host.refuse_command(command) {
            return Ok(stopped(0, 0, format!("Command refused: {reason}")));
        }
        self.ready().await;
        // Another folder can become the active one meanwhile.
        let folder = self.active_or_error()?;
        let mut steps = 0;
        loop {
            let Some(state) = folder.read(|engine| engine.bisect()).await? else {
                return Ok(stopped(steps, 0, "No bisect in progress".into()));
            };
            if state.first_bad_id.is_some() || steps == MOST_STEPS {
                let result = folder.read(move |engine| engine.describe_bisect(&state)).await?;
                return Ok(BisectResult { steps: Some(steps), ..result });
            }
            let Some(worktree) = state.worktree_path.as_deref().map(Path::new).filter(|path| path.is_dir()) else {
                return Ok(stopped(steps, state.remaining.len(), "Bisect worktree is missing".into()));
            };
            let verdict = ask(command, worktree, timeout).await?;
            let tested = state.current;
            let marked = folder.change("bisect", move |engine| {
                // The user can start another search while the command runs. The answer is not for that one.
                let is_same = engine.bisect().is_some_and(|now| now.current == tested && now.created_at == state.created_at);
                is_same.then(|| engine.mark_bisect(verdict)).transpose()
            });
            let Some(marked) = marked.await?? else {
                return Ok(stopped(steps, 0, "The bisect was changed while the command ran".into()));
            };
            steps += 1;
            if !marked.success {
                return Ok(BisectResult { steps: Some(steps), ..marked });
            }
        }
    }
}
