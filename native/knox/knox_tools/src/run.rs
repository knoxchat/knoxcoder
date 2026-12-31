// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A call of the agent loop, with what belongs around it (`core/tools/mutatingToolHooks.ts`): the checkpoint of the turn, the state of
//! the files for undo, the check after an edit, and the event for the Memory Brain.

use crate::args;
use crate::call::{call_builtin, call_tool};
use crate::context::{CallOptions, ToolContext};
use crate::events::{self, EventKind, ToolEvent, Verdict};
use crate::registry;
use crate::tool::{Args, Effect, text};
use crate::verify;
use knox_config::permissions::turn_writes;
use knox_config::tool_names;
use knox_shell::build::verify::{BuildVerifier, PostEditCheck};
use knox_shell::jobs::SHELL_WAIT_HARD_CAP_MS;
use knox_types::{ContextItem, PostEditVerification, ToastType, Tool, ToolCallError, ToolCallErrorCode, VerifyMode, WorkspaceCheckpoints};
use knox_util::i18n::t_with;
use knox_util::js;
use knox_util::log::Logger;
use serde_json::{Map, Value, json};
use std::sync::{Arc, Mutex, PoisonError};

const LOG: Logger = Logger("Tools");

/// How edits are checked, as the settings and the workspace say.
#[derive(Clone, Debug, Default)]
pub struct Verification {
    pub mode: Option<VerifyMode>,
    /// The build that checks an edit; empty: the language server does.
    pub command: String,
    /// Equal failures of the build before it pauses; 0: the default.
    pub max_iterations: u32,
    /// rust-analyzer runs, so it can check Rust.
    pub has_rust_analyzer: bool,
    /// The model that may fix what the language server finds.
    pub model_title: String,
}

/// Runs a call of the agent loop, whose permission is settled. `raw` is what the model sent.
pub async fn run_tool(tool: &Tool, raw: &Value, verification: &Verification, cx: &ToolContext) -> Result<Vec<ContextItem>, ToolCallError> {
    let name = tool_names::resolve(&tool.function.name);
    let name = if name.is_empty() { tool.function.name.as_str() } else { &*name };
    let work = async {
        let mut items = call_tool(tool, raw, cx).await?;
        if tool.favicon_url.is_some() {
            items.iter_mut().for_each(|item| item.icon.clone_from(&tool.favicon_url));
        }
        if let Some(notice) = cx.staged.as_ref().and_then(|staged| staged.disk_notice(name)) {
            items.push(ContextItem::new("Staged edits", "staged review notice", notice));
        }
        Ok(items)
    };
    let call = Call::new(name, raw, cx);
    call.run(verification, work, |command| run_check(command, cx)).await
}

/// The build after an edit runs in the terminal tool, under the policy of the user. It has to end: a build in the background would look
/// green while it still runs.
async fn run_check(command: String, cx: &ToolContext) -> anyhow::Result<Vec<ContextItem>> {
    let options = CallOptions { has_time_limit: false, retries: 0, circuit_breaker: false, hooks: None, narrowing: None, ..(*cx.options).clone() };
    let cx = ToolContext { options: Arc::new(options), on_partial_output: None, ..cx.clone() };
    let args = json!({"command": command, "block_until_ms": SHELL_WAIT_HARD_CAP_MS});
    Ok(call_builtin(tool_names::RUN_TERMINAL_COMMAND, &args, &cx).await?)
}

struct Call<'a> {
    name: &'a str,
    args: Args,
    effect: Effect,
    /// What it writes, when it edits files.
    paths: Vec<String>,
    cx: &'a ToolContext,
}

/// The checkpoint of a turn is a safety net: without it the call still runs.
fn or_warn<T: Default>(what: &str, name: &str, result: anyhow::Result<T>) -> T {
    result.unwrap_or_else(|error| {
        LOG.warn(format_args!("{what} failed for {name}: {error}"));
        T::default()
    })
}

impl<'a> Call<'a> {
    fn new(name: &'a str, raw: &Value, cx: &'a ToolContext) -> Self {
        let builtin = registry::find(name);
        // The call itself reports arguments that cannot be read.
        let args = args::parse(raw, name).map(|parsed| parsed.args).unwrap_or_default();
        let args = args::normalize(builtin, args, &cx.options);
        let effect = builtin.map_or(Effect::None, |tool| tool.effect());
        let paths = builtin.filter(|_| effect.edits()).map(|tool| tool.written_paths(&args)).unwrap_or_default();
        Self { name, args, effect, paths, cx }
    }

    async fn run<F>(
        self,
        verification: &Verification,
        work: impl Future<Output = Result<Vec<ContextItem>, ToolCallError>>,
        check: impl Fn(String) -> F,
    ) -> Result<Vec<ContextItem>, ToolCallError>
    where
        F: Future<Output = anyhow::Result<Vec<ContextItem>>>,
    {
        let checkpoints = self.cx.ide.checkpoints();
        let checkpoint = match &checkpoints {
            Some(checkpoints) => self.checkpoint(&**checkpoints).await,
            None => None,
        };
        let args = Value::Object(self.args.clone());
        let undo = checkpoints.filter(|_| self.effect.edits());
        let before = match &undo {
            Some(undo) => or_warn("Snapshot for undo", self.name, undo.capture_before(self.name, &args).await),
            None => None,
        };

        let mut items = match work.await {
            Ok(items) => items,
            Err(error) => {
                if let (Some(undo), Some(before)) = (&undo, &before) {
                    or_warn("Dropping the snapshot for undo", self.name, undo.record_after(self.name, &args, Some(before), false).await);
                }
                self.report_failure(&error, checkpoint).await;
                return Err(error);
            }
        };

        if self.effect.edits() {
            turn_writes::record(self.cx.soul.session_id.as_deref(), &self.paths);
            items.extend(self.verify(verification, check).await);
        }
        if let Some(undo) = &undo {
            or_warn("Snapshot for undo", self.name, undo.record_after(self.name, &args, before.as_deref(), true).await);
        }
        if let Some(checkpoint) = &checkpoint {
            items.push(events::checkpoint_stamp(checkpoint));
        }
        self.report(&items, checkpoint).await;
        Ok(items)
    }

    /// The checkpoint to go back to: the one before a risky tool, else that of the turn.
    async fn checkpoint(&self, checkpoints: &dyn WorkspaceCheckpoints) -> Option<String> {
        let soul = &self.cx.soul;
        let (session, turn) = (soul.session_id.as_deref(), soul.turn_id.as_deref());
        if self.effect.edits() {
            let made = or_warn("Checkpoint", self.name, checkpoints.before_risky_tool(self.name, session, turn).await);
            if made.is_some() {
                return made;
            }
        }
        let session = session.filter(|_| self.effect.needs_checkpoint())?;
        let turn = turn.unwrap_or(session);
        checkpoints.ensure_turn_checkpoint(session, turn, self.name).await.unwrap_or_else(|error| {
            LOG.warn(format_args!("Checkpoint of the turn failed for {}: {error:#}", self.name));
            self.tell_no_checkpoint(format!("{session} {turn}"), &error);
            None
        })
    }

    /// The user believes that a turn can be undone. Said once, for the next tools of the turn try it again.
    fn tell_no_checkpoint(&self, turn: String, error: &anyhow::Error) {
        static TOLD: Mutex<String> = Mutex::new(String::new());
        let mut told = TOLD.lock().unwrap_or_else(PoisonError::into_inner);
        if *told == turn {
            return;
        }
        *told = turn;
        let (ide, text) = (self.cx.ide.clone(), t_with("turnCheckpointFailed", &[("error", &format!("{error:#}"))]));
        tokio::spawn(async move {
            if let Err(error) = ide.show_toast(ToastType::Warning, &text, &[]).await {
                LOG.warn(error);
            }
        });
    }

    async fn verify<F>(&self, verification: &Verification, check: impl Fn(String) -> F) -> Vec<ContextItem>
    where
        F: Future<Output = anyhow::Result<Vec<ContextItem>>>,
    {
        let Some(file) = self.paths.first() else { return Vec::new() };
        let ide = &*self.cx.ide;
        let builds = verification.mode.is_none_or(|mode| mode == VerifyMode::Command) && !verification.command.is_empty();
        if builds {
            let circuit = format!("{}:{}", self.cx.soul.session_id.as_deref().unwrap_or("anon"), verification.command);
            let request = PostEditCheck {
                tool_name: self.name,
                command: &verification.command,
                max_iterations: verification.max_iterations,
                circuit_key: &circuit,
                file: Some(file),
                unsafe_touched: verify::touches_unsafe(&self.args),
                is_library: verify::is_rust(file) && verify::is_in_rust_library(ide, file).await,
                only_command: false,
            };
            return or_warn("Build after the edit", self.name, BuildVerifier::global().check_edit(request, check).await);
        }
        let mut items = Vec::new();
        for path in &self.paths {
            if verify::skips_lsp(path, verification.mode, &verification.command, verification.has_rust_analyzer) {
                items.push(verify::skipped(path));
                continue;
            }
            let request = PostEditVerification {
                tool_name: self.name.into(),
                tool_arguments: Value::Object(self.args.clone()),
                selected_model_title: verification.model_title.clone(),
                file_path: Some(path.clone()),
                cancel: self.cx.cancel.clone(),
            };
            items.extend(or_warn("Check after the edit", self.name, ide.run_post_edit_verification(request).await));
        }
        items
    }

    async fn report(&self, items: &[ContextItem], checkpoint: Option<String>) {
        let output = items.iter().map(|item| item.content.as_str()).collect::<Vec<_>>().join("\n");
        let output = js::truncate(&output, 1500);
        if let Some(outcome) = events::outcome(self.name, output) {
            let ok = !matches!(outcome.kind, EventKind::BuildFail | EventKind::QemuPanic);
            let mut metadata = Map::new();
            metadata.insert("oracleKind".into(), outcome.kind.as_str().into());
            metadata.insert("signature".into(), outcome.signature.as_str().into());
            let verdict = outcome.verdict();
            return self.emit(outcome.kind, ok, outcome.summary, metadata, verdict, checkpoint).await;
        }
        let summary = if output.is_empty() { format!("{} succeeded", self.name) } else { js::truncate(output, 500).into() };
        let verdict = if self.effect.edits() { events::edit_verdict(items) } else { None };
        self.emit(EventKind::Success, true, summary, Map::new(), verdict, checkpoint).await;
    }

    async fn report_failure(&self, error: &ToolCallError, checkpoint: Option<String>) {
        // The user stopped it: that says nothing about the tool.
        if error.code == ToolCallErrorCode::Cancelled || re!(r"(?i)cancelled").is_match(&error.message) {
            return;
        }
        let is_denied = error.code == ToolCallErrorCode::PermissionDenied || re!(r"(?i)permission_denied|blocked by policy|denied").is_match(&error.message);
        let kind = if is_denied { EventKind::Denied } else { EventKind::Error };
        self.emit(kind, false, error.message.clone(), Map::new(), None, checkpoint).await;
    }

    /// Awaited, so that the end of the turn sees the event.
    async fn emit(&self, kind: EventKind, ok: bool, summary: String, metadata: Map<String, Value>, oracle: Option<Verdict>, checkpoint: Option<String>) {
        let (Some(listener), Some(session_id)) = (&self.cx.services.events, &self.cx.soul.session_id) else { return };
        let command = text(&self.args, "command").map(|command| ("command".to_string(), Value::from(command)));
        let event = ToolEvent {
            session_id: session_id.clone(),
            kind,
            tool_name: self.name.into(),
            files: events::touched_files(self.name, &self.args),
            workspace_checkpoint_id: checkpoint,
            ok,
            policy: (kind == EventKind::Denied).then_some("deny"),
            summary,
            oracle,
            metadata: command.into_iter().chain(metadata).collect(),
        };
        listener.record(event).await;
    }
}

#[cfg(test)]
mod tests;
