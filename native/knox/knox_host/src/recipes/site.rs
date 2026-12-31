// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The workspace of a window as recipes see it (MC-30, MC-35). They read it here, and change it only with the tools of the agent, so that
//! permissions, the command guard, the review of edits and the checkpoint of the turn hold as they do for a model.

use crate::Window;
use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_agent::turn::decision::Drift;
use knox_agent::turn::recipes::DriftProbe;
use knox_brain::recipes::adapt::{Adapter, PatchOp};
use knox_brain::recipes::capture::{Changes, FileChange, Source};
use knox_brain::recipes::ports::{Blobs, Files, Tools};
use knox_brain::recipes::preconditions::Workspace;
use knox_brain::recipes::preview::{Advice, preview};
use knox_brain::recipes::replay::command_problem;
use knox_brain::recipes::{OracleKind, Recipe, StepKind, paths, text_of};
use knox_checkpoints::engine::create::CreateOptions;
use knox_checkpoints::engine::replay::Tree;
use knox_checkpoints::engine::restore::RestoreOptions;
use knox_checkpoints::folder::Folder;
use knox_checkpoints::store::blobs;
use knox_config::agent_profile::WorkspaceKind;
use knox_config::policy::command::dangerous_command;
use knox_config::{patch, tool_names};
use knox_llm::messages::content::render;
use knox_shell::build::verify::should_verify_tool;
use knox_tools::edit::patch::apply_hunks;
use knox_tools::events::{self, EventKind};
use knox_types::protocol::core::ToolsCall;
use knox_types::{CancellationToken, ChatMessage, CompletionOptions, ContextItem, FunctionCall, ModelRole, ToolCall};
use knox_util::crypto::sha256_hex;
use knox_util::log::Logger;
use knox_util::{clock, git, js};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const LOG: Logger = Logger("Recipes");

/// The checks of a recipe and its commands have to finish within this.
const COMMAND_LIMIT: Duration = Duration::from_secs(600);
const GIT_LIMIT: Duration = Duration::from_secs(5);
/// For the one answer of a model that adapts a recipe.
const MODEL_LIMIT: Duration = Duration::from_secs(90);
/// Of the output of a check that failed.
const OUTPUT_TAIL: isize = 1500;

pub(super) struct Site {
    pub window: Arc<Window>,
    /// The folder of the project.
    pub root: PathBuf,
    /// What the checkpoint after a turn is for.
    pub intent: String,
    /// MC-62: an adapted recipe gets a branch at the checkpoint before it: the recipe, and what it was asked for.
    pub what_if: Option<(String, String)>,
    pub branch: OnceLock<String>,
    /// What to capture, when it is not what happened since a checkpoint.
    pub changes: Option<Changes>,
}

fn output(items: &[ContextItem]) -> String {
    items.iter().map(|item| item.content.as_str()).collect::<Vec<_>>().join("\n")
}

/// Whether a command ended well. One that did not even start has no exit code.
fn passed(items: &[ContextItem]) -> bool {
    let code = items.iter().find_map(|item| re!(r"(?i)exited\s+(\d+)").captures(&item.description).map(|found| found[1].to_owned()));
    let fails = |kind: EventKind| matches!(kind, EventKind::BuildFail | EventKind::QemuPanic);
    code.as_deref() == Some("0") && !events::outcome(tool_names::RUN_TERMINAL_COMMAND, &output(items)).is_some_and(|event| fails(event.kind))
}

/// The files that differ between two states of a folder, by the hashes of their blobs. `None` when a changed file has no blob, as in the
/// checkpoints of old versions: a recipe has to point at one.
pub(super) fn difference(before: &Tree, after: &Tree, read: impl Fn(&str) -> Result<Vec<u8>>) -> Result<Option<Vec<FileChange>>> {
    let mut changes = Vec::new();
    for path in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        let base = before.get(path).and_then(|file| file.hash.as_deref());
        let Some(now) = after.get(path) else {
            changes.push(FileChange::new(path, base, None));
            continue;
        };
        if now.hash.is_some() && now.hash.as_deref() == base {
            continue;
        }
        let Some(hash) = &now.hash else { return Ok(None) };
        changes.push(FileChange::new(path, base, Some((hash, &read(hash)?))));
    }
    Ok(Some(changes))
}

impl Site {
    pub fn new(window: Arc<Window>, root: PathBuf) -> Self {
        Self { window, root, intent: String::new(), what_if: None, branch: OnceLock::new(), changes: None }
    }

    fn at(&self, path: &str) -> Result<PathBuf> {
        if !paths::is_safe(path) {
            bail!("path escapes workspace: {path}");
        }
        Ok(self.root.join(path))
    }

    async fn bytes(&self, path: &str) -> Result<Option<Vec<u8>>> {
        let at = self.at(path)?;
        match tokio::fs::read(&at).await {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(None),
            Err(error) => Err(error).with_context(|| format!("cannot read {}", at.display())),
        }
    }

    /// The folder of the checkpoints. The one of the window can be another one.
    fn folder(&self) -> Option<Arc<Folder>> {
        self.window.checkpoints.manager.folder_at(&self.root.to_string_lossy())
    }

    /// Makes a checkpoint of the project alone: with many folders in a window, the newest one could be of another folder.
    async fn checkpoint(&self, options: CreateOptions) -> Result<Option<(Arc<Folder>, String)>> {
        self.window.checkpoints.manager.ready().await;
        let Some(folder) = self.folder() else { return Ok(None) };
        let id = folder.change("create", move |engine| engine.create(&options)).await??;
        Ok(id.map(|id| (folder, id)))
    }

    /// Keeps the bytes of a file for a recipe, and returns their hash.
    pub async fn keep(&self, bytes: Vec<u8>) -> Result<String> {
        self.window.checkpoints.manager.ready().await;
        let folder = self.folder().context("There are no checkpoints of this folder")?;
        folder.change("create", move |engine| blobs::put(&engine.store, &bytes, &engine.put_options()?)).await?
    }

    async fn chat_model(&self) -> String {
        let config = match self.window.core() {
            Some(core) => core.config.config().await.ok(),
            None => None,
        };
        let selected = config.and_then(|config| config.settings.selected_model_by_role.get(&ModelRole::Chat).cloned().flatten());
        selected.map(|model| model.title).unwrap_or_default()
    }

    /// Runs a tool as if the model had called it.
    async fn call(&self, tool: &str, arguments: Value) -> Result<Vec<ContextItem>> {
        let function = FunctionCall { name: tool.into(), arguments: arguments.to_string() };
        let tool_call = ToolCall { id: format!("recipe-replay-{}", clock::now_ms()), kind: Default::default(), function };
        let request = ToolsCall { tool_call, selected_model_title: self.chat_model().await, ..ToolsCall::default() };
        Ok(self.window.messenger.request(request).await?.context_items)
    }

    /// Runs a command to its end. The tool itself waits only for a while, and leaves a slow command running.
    async fn command(&self, command: &str) -> Result<Vec<ContextItem>> {
        let started = Instant::now();
        let limit = u64::try_from(COMMAND_LIMIT.as_millis()).unwrap_or(u64::MAX);
        let mut items = self.call(tool_names::RUN_TERMINAL_COMMAND, json!({ "command": command, "block_until_ms": limit })).await?;
        loop {
            let running = items.iter().find_map(|item| re!(r"^Terminal command running \((.+)\)$").captures(&item.description));
            let Some(job) = running.map(|found| found[1].to_owned()) else { return Ok(items) };
            let left = COMMAND_LIMIT.saturating_sub(started.elapsed());
            if left.is_zero() {
                self.call(tool_names::AWAIT_SHELL, json!({ "job_id": job, "kill": true })).await?;
                bail!("the command did not end within {} minutes: {command}", COMMAND_LIMIT.as_secs() / 60);
            }
            items = self.call(tool_names::AWAIT_SHELL, json!({ "job_id": job, "timeout_ms": left.as_millis().max(1) as u64 })).await?;
        }
    }
}

#[async_trait]
impl Blobs for Site {
    async fn read_blob(&self, hash: &str) -> Result<Option<Vec<u8>>> {
        self.window.checkpoints.manager.read_blob(&self.root.to_string_lossy(), hash).await
    }
}

#[async_trait]
impl Files for Site {
    async fn current_hash(&self, path: &str) -> Result<Option<String>> {
        Ok(self.bytes(path).await?.map(sha256_hex))
    }

    async fn read_current(&self, path: &str) -> Result<Option<String>> {
        Ok(self.bytes(path).await?.map(text_of))
    }

    async fn stays_inside(&self, path: &str) -> bool {
        paths::stays_inside(&self.root, path)
    }

    fn danger(&self, command: &str) -> Option<String> {
        dangerous_command(command)
    }
}

#[async_trait]
impl Tools for Site {
    async fn create_checkpoint(&self, label: &str) -> Result<String> {
        let manager = &self.window.checkpoints.manager;
        // Also when nothing changed since the last one: the undo needs one of its own.
        let options = CreateOptions { description: Some(label.into()), tags: vec!["pre-replay".into()], allow_empty: true, ..CreateOptions::default() };
        let (_, id) = self.checkpoint(options).await?.context("could not create the pre-replay checkpoint")?;
        if let Some((recipe, intent)) = &self.what_if {
            match manager.create_what_if_branch(&id, recipe, Some(intent)).await {
                Ok(branch) => drop(branch.map(|branch| self.branch.set(branch.name))),
                Err(error) => LOG.warn(format_args!("An adapted recipe stays on the current branch: {error:#}")),
            }
        }
        Ok(id)
    }

    async fn restore_checkpoint(&self, id: &str) -> Result<()> {
        let restored = self.window.checkpoints.manager.restore(id, RestoreOptions::default()).await?;
        if !restored.success {
            bail!("restore reported failure for {} file(s)", restored.failed.len());
        }
        Ok(())
    }

    async fn write_file(&self, path: &str, content: &[u8]) -> Result<()> {
        self.at(path)?;
        let text = std::str::from_utf8(content).ok().filter(|text| !text.contains('\u{fffd}')).context("binary files are not replayed")?;
        self.call(tool_names::WRITE_FILE, json!({ "filepath": path, "contents": text, "openAfterWrite": false })).await?;
        // A review keeps the edit off the disk.
        if self.current_hash(path).await? != Some(sha256_hex(text)) {
            bail!("write was held for review or changed on the way; nothing was applied");
        }
        Ok(())
    }

    async fn delete_file(&self, path: &str) -> Result<()> {
        self.at(path)?;
        self.call(tool_names::DELETE_FILE, json!({ "filepath": path })).await?;
        if self.bytes(path).await?.is_some() {
            bail!("delete was held for review or the file is still on disk");
        }
        Ok(())
    }

    async fn run_command(&self, command: &str) -> Result<()> {
        let items = self.command(command).await?;
        if passed(&items) { Ok(()) } else { Err(anyhow!(output(&items))) }
    }

    async fn verify(&self, recipe: &Recipe) -> Result<()> {
        let oracle = recipe.oracle.as_ref();
        let Some(command) = oracle.and_then(|oracle| oracle.command.as_deref()).filter(|command| !command.is_empty()) else {
            if oracle.is_some_and(|oracle| matches!(oracle.kind, OracleKind::Lsp | OracleKind::User)) {
                let written = recipe.steps.iter().filter(|step| step.kind == StepKind::WriteFile).filter_map(|step| step.path.as_deref());
                let core = self.window.core().context("The window has no agent")?;
                return core.error_in(&written.collect::<Vec<_>>()).await?.map_or(Ok(()), |error| Err(anyhow!(error)));
            }
            bail!("recipe has no command to verify the replay");
        };
        if let Some(problem) = command_problem(command, &dangerous_command) {
            bail!("oracle command not run: {problem}");
        }
        let items = self.command(command).await?;
        if passed(&items) { Ok(()) } else { Err(anyhow!(js::slice(&output(&items), -OUTPUT_TAIL, None).to_owned())) }
    }
}

#[async_trait]
impl Workspace for Site {
    async fn root_entries(&self) -> Result<Vec<String>> {
        let (mut names, mut entries) = (Vec::new(), tokio::fs::read_dir(&self.root).await?);
        while let Some(entry) = entries.next_entry().await? {
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        Ok(names)
    }

    async fn read_text(&self, path: &str) -> Result<Option<String>> {
        Ok(self.bytes(path).await?.map(text_of))
    }

    async fn exists(&self, path: &str) -> Result<bool> {
        Ok(tokio::fs::try_exists(self.root.join(path)).await?)
    }

    async fn dirty_paths(&self, paths: &[&str]) -> Result<Option<Vec<String>>> {
        let dirty = tokio::time::timeout(GIT_LIMIT, git::dirty(&self.root, paths)).await;
        Ok(dirty.ok().and_then(|dirty| dirty.inspect_err(|error| LOG.debug(format_args!("The state of the files is unknown: {error:#}"))).ok()))
    }

    fn kind(&self, root_entries: &[String]) -> Option<String> {
        WorkspaceKind::detect(root_entries).map(|kind| kind.as_str().into())
    }
}

#[async_trait]
impl Source for Site {
    async fn changes_since(&self, checkpoint_id: &str) -> Result<Option<Changes>> {
        if self.changes.is_some() {
            return Ok(self.changes.clone());
        }
        let options = CreateOptions {
            description: Some("Recipe capture".into()),
            tags: vec!["recipe-capture".into()],
            intent: Some(self.intent.clone()).filter(|intent| !intent.is_empty()),
            allow_empty: true,
            ..CreateOptions::default()
        };
        let Some((folder, after)) = self.checkpoint(options).await? else { return Ok(None) };
        changes_between(&folder, checkpoint_id.to_owned(), after).await
    }

    fn writes_files(&self, tool: &str) -> bool {
        should_verify_tool(tool)
    }

    fn patch_paths(&self, text: &str) -> Vec<String> {
        patch::file_paths(text)
    }

    fn danger(&self, command: &str) -> Option<String> {
        dangerous_command(command)
    }
}

/// What changed from one checkpoint of a folder to another one.
pub(super) async fn changes_between(folder: &Arc<Folder>, before: String, after: String) -> Result<Option<Changes>> {
    let read = move |engine: &knox_checkpoints::engine::Engine| {
        let (Some(old), Some(new)) = (engine.state_at(&before)?, engine.state_at(&after)?) else { return Ok(None) };
        let key = engine.read_key()?;
        let files = difference(&old, &new, |hash| blobs::get(&engine.store, hash, key.as_ref()))?;
        Ok(files.map(|files| Changes { checkpoint_id: after, files }))
    };
    folder.read(read).await?
}

#[async_trait]
impl DriftProbe for Site {
    async fn drift(&self, recipe: &Recipe) -> Result<Drift> {
        let preview = preview(recipe, &IndexMap::new(), self).await?;
        Ok(match preview.advice() {
            _ if !preview.is_drifted => Drift::None,
            Advice::Merge => Drift::Mergeable,
            Advice::Exact | Advice::Adapt => Drift::Changed,
        })
    }
}

#[async_trait]
impl Adapter for Site {
    async fn complete(&self, prompt: &str) -> Result<String> {
        let title = self.chat_model().await;
        let core = self.window.core().filter(|_| !title.is_empty()).context("no model available for adapt")?;
        let llm = core.model(&title).await?;
        let cancel = CancellationToken::new();
        let _ends_with_this = cancel.clone().drop_guard();
        let messages = vec![ChatMessage::user(prompt)];
        let reply = tokio::time::timeout(MODEL_LIMIT, llm.chat(messages, cancel, CompletionOptions::default())).await;
        Ok(render(&reply.context("the model took too long to adapt the recipe")??).into_owned())
    }

    fn parse_patch(&self, reply: &str) -> Result<Vec<PatchOp>> {
        let op = |op: patch::PatchOp| match op {
            patch::PatchOp::Add { path, content } => PatchOp::Add { path, content },
            patch::PatchOp::Delete { path } => PatchOp::Delete { path },
            patch::PatchOp::Update { path, move_to, hunks } => {
                let of = path.clone();
                PatchOp::Update { path, moves: move_to.is_some(), edit: Box::new(move |text| apply_hunks(text, &hunks, &of)) }
            }
        };
        Ok(patch::parse(reply)?.into_iter().map(op).collect())
    }
}
