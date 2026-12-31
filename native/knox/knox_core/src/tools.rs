// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One call of a tool, with everything that the tools of a window share (`core/core/tools.ts`).

use crate::request::experimental;
use crate::{Core, lock};
use anyhow::Result;
use futures::FutureExt;
use knox_config::agent_profile::{WorkspaceHints, WorkspaceKind, loop_settings};
use knox_config::hooks::Hooks;
use knox_config::policy::config_policy;
use knox_config::rules::verify::discover;
use knox_config::tool_names;
use knox_shell::build::verify::{detect_build_command, should_verify_tool};
use knox_tools::context::{CallOptions, ParentRights, ToolContext, Turn};
use knox_tools::run::{Verification, run_tool};
use knox_types::protocol::core::{JevGateTool, ToolGate, ToolOutput, ToolsCall, ToolsCancel};
use knox_types::protocol::events::UiEvent;
use knox_types::{CancellationToken, ContextItem, Ide, PartialOutput, ProblemSeverity, ResolveModel, Soul, Tool, ToolCallError, ToolCallErrorCode, VerifyMode};
use knox_util::log::Logger;
use knox_util::{js, uri};
use serde_json::Value;
use std::sync::{Arc, Mutex};

const LOG: Logger = Logger("Tools");

/// The calls that run, so that the user can stop them.
#[derive(Default)]
pub(crate) struct Calls(Mutex<(u64, Vec<Running>)>);

struct Running {
    ticket: u64,
    session_id: Option<String>,
    call_id: Option<String>,
    cancel: CancellationToken,
}

/// Takes a call off the list when it ends, or when nobody waits for it any more.
struct Listed<'a>(&'a Calls, u64);

impl Drop for Listed<'_> {
    fn drop(&mut self) {
        lock(&self.0.0).1.retain(|call| call.ticket != self.1);
    }
}

impl Calls {
    fn list(&self, session_id: Option<String>, call_id: Option<String>, cancel: CancellationToken) -> Listed<'_> {
        let mut state = lock(&self.0);
        state.0 += 1;
        let ticket = state.0;
        state.1.push(Running { ticket, session_id, call_id, cancel });
        Listed(self, ticket)
    }

    /// Stops one call, or those of a session, or all.
    pub fn cancel(&self, session_id: Option<&str>, call_id: Option<&str>) {
        for call in &lock(&self.0).1 {
            let is_meant = match (call_id, session_id) {
                (Some(id), _) => call.call_id.as_deref() == Some(id),
                (None, Some(id)) => call.session_id.as_deref() == Some(id),
                (None, None) => true,
            };
            if is_meant {
                call.cancel.cancel();
            }
        }
    }
}

/// What to run, and for whom.
pub struct ToolCallRequest {
    pub tool: Tool,
    pub call_id: Option<String>,
    /// An object, or its JSON text.
    pub arguments: Value,
    pub model_title: String,
    pub session_id: Option<String>,
    /// Groups checkpoints and events.
    pub turn_id: Option<String>,
    pub turn: Arc<Turn>,
    /// What the agents that the call starts may do. Without it they do not start.
    pub rights: Option<Arc<dyn ParentRights>>,
    /// The call ends with this.
    pub cancel: CancellationToken,
}

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|core, request: ToolsCall| async move {
        let ToolsCall { tool_call, selected_model_title, session_id, turn_id, .. } = request;
        let arguments: Value = tool_call.function.arguments.into();
        let parsed = knox_config::policy::parse_tool_args(Some(&arguments));
        let name = tool_names::resolve_call(&tool_call.function.name, parsed.as_deref()).into_owned();
        drop(parsed);
        let config = core.loaded_config().await?;
        let tool = core.agent_tools(&config).await.into_iter().find(|tool| tool.name() == name);
        let Some(tool) = tool else { anyhow::bail!(tool_names::unknown_tool_error(&name)) };
        let call = ToolCallRequest {
            tool,
            call_id: Some(tool_call.id).filter(|id| !id.is_empty()),
            arguments,
            model_title: selected_model_title,
            session_id,
            turn_id,
            turn: Arc::default(),
            rights: None,
            cancel: core.closed.clone(),
        };
        Ok(ToolOutput { context_items: core.call_tool(call).await? })
    });
    core.on(|core, request: ToolsCancel| async move {
        let id = |id: &Option<String>| id.as_deref().map(js::trim).filter(|id| !id.is_empty()).map(str::to_string);
        core.cancel_tools(id(&request.session_id).as_deref(), id(&request.tool_call_id).as_deref());
        Ok(())
    });
    core.on(
        |_, _: JevGateTool| async move { Ok(ToolGate { action: "allow".into(), reason: "Jev does not gate tool calls".into(), source: "heuristic".into() }) },
    );
}

impl Core {
    /// Stops one call, or the calls of a session. Without either it stops everything, also what runs in the background.
    pub fn cancel_tools(&self, session_id: Option<&str>, call_id: Option<&str>) {
        self.calls.cancel(session_id, call_id);
        if session_id.is_none() && call_id.is_none() {
            self.jobs.cancel_all();
            self.show_cancelled_jobs();
        }
    }

    /// The editor as the agent sees it: its worktree, if it works in one.
    pub fn agent_ide(&self) -> Arc<dyn Ide> {
        match &*lock(&self.worktree) {
            Some(worktree) => worktree.ide(Arc::clone(&self.ide)),
            None => Arc::clone(&self.ide),
        }
    }

    /// Runs a call whose permission is settled (`tools/call`).
    pub async fn call_tool(self: &Arc<Self>, request: ToolCallRequest) -> Result<Vec<ContextItem>, ToolCallError> {
        let ToolCallRequest { tool, call_id, arguments, model_title, session_id, turn_id, turn, rights, cancel } = request;
        let name = tool.name().to_string();
        let session_id = session_id.filter(|id| !id.is_empty()).or_else(|| self.memory.active_session());
        let cancel = cancel.child_token();
        let _listed = self.calls.list(session_id.clone(), call_id.clone(), cancel.clone());
        let ask_config = async {
            let config = self.loaded_config().await?;
            let llm = self.model_of(&config, Some(&model_title)).await?;
            anyhow::Ok((config, llm))
        };
        let (config, llm) = ask_config.await.map_err(|error| ToolCallError::new(ToolCallErrorCode::IdeOperationFailed, &name, format!("{error:#}")))?;

        let mut cx = ToolContext::new(Arc::clone(&self.ide), llm, Arc::clone(&self.tools));
        cx.cancel = cancel.clone();
        cx.soul = Soul { session_id: session_id.clone(), turn_id, readonly_memory: false };
        cx.tool_call_id.clone_from(&call_id);
        cx.on_partial_output = call_id.map(|id| self.show_partial_output(id));
        cx.resolve_model = Some(self.resolve_model());
        cx.turn = turn;
        cx.parent_rights = rights;
        let experimental = experimental(Some(&config));
        cx.options = Arc::new(CallOptions {
            policy: Some(config_policy(experimental)),
            workspace_dirs: Some(self.workspace_dirs().await),
            hooks: Hooks::load(&*self.agent_ide(), self.host.is_trusted()).await.map(Arc::new),
            default_max_files: experimental.and_then(|settings| settings.agent_view_subdirectory_max_files),
            ..Default::default()
        });
        let worktree = lock(&self.worktree).clone();
        if let Some(worktree) = worktree {
            cx = worktree.context(&cx);
        }
        if let Some(staged) = session_id.as_deref().and_then(|id| self.reviews.get(id)) {
            cx = cx.with_staged(staged);
        }

        let settings = loop_settings(experimental, WorkspaceHints::default(), None);
        let (mut mode, mut command) = (settings.verify_mode, settings.verify_command);
        if command.is_empty()
            && mode != VerifyMode::Off
            && should_verify_tool(&name)
            && let Some(found) = verify_command(&*cx.ide).await
        {
            (mode, command) = (VerifyMode::Command, found);
        }
        let verification = Verification {
            mode: Some(mode),
            command,
            max_iterations: experimental.and_then(|settings| settings.agent_verify_max_iterations).unwrap_or_default(),
            has_rust_analyzer: cx.ide.ide_settings().await.unwrap_or_default().rust_analyzer_available == Some(true),
            model_title,
        };
        let cancelled = || ToolCallError::cancelled(&name, format!("Tool \"{name}\" cancelled"));
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let result = run_tool(&tool, &arguments, &verification, &cx).await.inspect_err(|error| LOG.warn(format_args!("{name} failed: {error}")));
        // Each tool has its own words for this, but the chat and the model get the same for all.
        result.map_err(|error| if error.code == ToolCallErrorCode::Cancelled && cancel.is_cancelled() { cancelled() } else { error })
    }

    /// The first error that the editor finds in these files, whose paths start at the first folder of the workspace. It is for changes without
    /// a model, such as the replay of a recipe.
    pub async fn error_in(&self, files: &[&str]) -> Result<Option<String>> {
        let root = self.ide.workspace_dirs().await?.into_iter().next().map(|dir| uri::to_path(&dir)).unwrap_or_default();
        for file in files {
            let path = root.join(file);
            let problems = self.ide.problems(Some(&uri::editor_uri(&path))).await?;
            if let Some(error) = problems.iter().find(|problem| problem.severity.unwrap_or(ProblemSeverity::Error) == ProblemSeverity::Error) {
                return Ok(Some(format!("{}: {}", path.display(), error.message)));
            }
        }
        Ok(None)
    }

    fn show_partial_output(&self, call_id: String) -> PartialOutput {
        let messenger = Arc::clone(&self.messenger);
        Arc::new(move |context_items| messenger.send(UiEvent::PartialOutput { tool_call_id: call_id.clone(), context_items }))
    }

    /// Finds the model that an agent or a tool asks for by its title.
    pub(crate) fn resolve_model(self: &Arc<Self>) -> ResolveModel {
        let core = Arc::downgrade(self);
        Arc::new(move |title| {
            let core = core.clone();
            async move {
                let Some(core) = core.upgrade() else { return Ok(None) };
                Ok(core.model(&title).await.inspect_err(|error| LOG.debug(format_args!("{title}: {error:#}"))).ok())
            }
            .boxed()
        })
    }
}

/// The command that checks an edit in this workspace, when no setting names one.
async fn verify_command(ide: &dyn Ide) -> Option<String> {
    if let Some(command) = discover(ide).await {
        return Some(command);
    }
    let is_cargo = |entries: &[String]| WorkspaceKind::detect(entries) == Some(WorkspaceKind::Cargo);
    detect_build_command(ide, is_cargo).await.unwrap_or_else(|error| {
        LOG.debug(format_args!("no build command: {error:#}"));
        None
    })
}
