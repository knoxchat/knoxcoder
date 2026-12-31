// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The request of a turn: its messages, its tools and its limits (`host/extension/nativeAgentRequest.ts`).

use crate::{Core, lock};
use anyhow::Result;
use knox_agent::context::{codebase_card, serial};
use knox_agent::turn::agent_loop::max_steps_instruction;
use knox_agent::turn::budget;
use knox_agent::turn::doom::DoomLoop;
use knox_agent::turn::rust_policy::{self, Signs};
use knox_agent::turn::scope::TurnScope;
use knox_agent::turn::turn_context;
use knox_config::agent_profile::{WorkspaceHints, WorkspaceKind, doom_loop_threshold, max_steps, overlay_auto};
use knox_config::config::KnoxConfig;
use knox_config::permissions::{Permission, PermissionGate, ToolRequest, plan_mode};
use knox_config::policy::{self, PolicyInput, config_policy};
use knox_config::tool_names;
use knox_llm::messages::construct::construct_messages;
use knox_llm::messages::content::render;
use knox_llm::messages::system_prompt::SystemPrompt;
use knox_llm::text_tools;
use knox_tools::context::Turn;
use knox_tools::deferred::{Active, ToolSet, promotes_lsp};
use knox_tools::registry::Offer;
use knox_types::protocol::turn::{
    AgentRequest, AnswerProjectRule, BuildAgentRequest, DoomLoopHit, EvaluateToolPolicy, HydrateAssistant, HydratedAssistant, ProjectRuleFor,
    ToolPolicyDecision,
};
use knox_types::{AgentProfile, ChatMessage, ExperimentalConfig, Tool, ToolSetting};
use knox_util::js;
use std::sync::{Arc, Mutex};

/// So much of an instruction tells that the request has it already.
const MARKER_CHARS: usize = 48;

/// The request of a turn, and what its tools and subagents want to know of it.
#[derive(Debug, Default)]
pub struct TurnRequest {
    pub messages: Vec<ChatMessage>,
    pub tools: ToolSet,
    /// Rounds with tools; `None`: no limit.
    pub max_steps: Option<u32>,
    pub at_max_steps: bool,
    pub doom_loop: Option<DoomLoopHit>,
    pub scope: TurnScope,
}

/// The profile of the agent. The workspace does not count here, because loading the config has looked at it.
pub(crate) fn profile(config: Option<&KnoxConfig>) -> AgentProfile {
    overlay_auto(experimental(config), WorkspaceHints::default(), None)
}

pub(crate) fn experimental(config: Option<&KnoxConfig>) -> Option<&ExperimentalConfig> {
    config?.settings.experimental.as_ref()
}

fn with_instruction(mut messages: Vec<ChatMessage>, instruction: String) -> Vec<ChatMessage> {
    let marker = js::truncate(&instruction, MARKER_CHARS);
    if !messages.iter().any(|message| matches!(message, ChatMessage::System { content } if content.contains(marker))) {
        messages.push(ChatMessage::system(instruction));
    }
    messages
}

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|core, request: BuildAgentRequest| async move {
        let config = core.current_config().await;
        let TurnRequest { messages, tools, max_steps, at_max_steps, doom_loop, .. } = core.build_request(config.as_deref(), &request).await;
        let deferred_tools = Some(tools.deferred).filter(|tools| !tools.is_empty());
        Ok(AgentRequest { messages, tools: tools.active, deferred_tools, max_steps, at_max_steps, doom_loop })
    });
    core.on(|core, request: EvaluateToolPolicy| async move { core.evaluate_tool_policy(request).await });
    core.on(|core, request: ProjectRuleFor| async move { Ok(core.project_rule_for(&request.call).await) });
    core.on(|core, request: AnswerProjectRule| async move { core.answer_project_rule(request.rule, request.allow).await });
    core.on(|_, request: HydrateAssistant| async move {
        let (content, tool_calls) = text_tools::hydrate(&request.content, request.tool_calls.unwrap_or_default());
        Ok(HydratedAssistant { content, tool_calls })
    });
}

impl Core {
    /// The tools that an agent can be offered now: those of the config, and what the profile, the debugger and the settings add.
    pub(crate) async fn agent_tools(&self, config: &KnoxConfig) -> Vec<Tool> {
        let systems = profile(Some(config)) == AgentProfile::Systems;
        Offer::new(systems, self.composite_tools().await, &*self.ide).await.select(config.settings.tools.clone())
    }

    /// `knoxchat.enableCompositeTools`.
    pub(crate) async fn composite_tools(&self) -> bool {
        self.ide.ide_settings().await.unwrap_or_default().enable_composite_tools == Some(true)
    }

    /// What the prompt says besides the chat. What cannot be read is left out.
    pub(crate) async fn scope(&self, user_task: String, with_turn_context: bool) -> TurnScope {
        let codebase_card = codebase_card::load(&*self.ide).await.unwrap_or_default();
        let rust_policy = rust_policy::applies(&Signs { profile: None, workspace: None, verify_command: "", codebase_card: &codebase_card });
        let turn_context = if with_turn_context { turn_context::load(&*self.ide).await } else { String::new() };
        let serial = serial::format(&self.shell_jobs.list()).unwrap_or_default();
        TurnScope { codebase_card, turn_context, serial, tools: Turn { rust_policy, user_task }, confirmed_profile: None }
    }

    /// `buildNativeAgentRequest`.
    pub async fn build_request(&self, config: Option<&KnoxConfig>, input: &BuildAgentRequest) -> TurnRequest {
        let BuildAgentRequest { history, session_id, .. } = input;
        let user = history.iter().rev().map(|item| &item.message).find(|message| matches!(message, ChatMessage::User { .. }));
        let scope = self.scope(user.map(|message| render(message).into_owned()).unwrap_or_default(), input.skip_turn_context != Some(true)).await;
        let experimental = experimental(config);
        let profile = profile(config);
        let systems = profile == AgentProfile::Systems;

        let plan = self.tools.plans.prompt_from_history(Some(session_id), history);
        let prompt = SystemPrompt { systems, tools: None, roots: &self.workspace_dirs().await };
        let messages = construct_messages(history, &prompt, scope.injects(Some(&plan), budget::cap()));
        let injected = budget::split_injected(input.injected_context.as_deref().unwrap_or_default());
        let messages = budget::pack(messages, injected, budget::cap());
        let messages = lock(&self.memory_blocks).stabilize(session_id, messages);

        let max_steps = max_steps(experimental.and_then(|settings| settings.agent_max_steps));
        let mut request = TurnRequest { messages, max_steps, scope, ..Default::default() };
        if !input.include_tools {
            return request;
        }
        let threshold = doom_loop_threshold(experimental.and_then(|settings| settings.agent_doom_loop_threshold), profile);
        if let Some(hit) = DoomLoop::new(threshold).with_calls(input.turn_tool_calls.iter().flatten()).detect() {
            request.messages = with_instruction(request.messages, hit.summary_instruction());
            request.doom_loop = Some((&hit).into());
            return request;
        }
        if let Some(max_steps) = max_steps.filter(|max_steps| input.tool_loop_steps.unwrap_or(0) >= *max_steps) {
            request.messages = with_instruction(request.messages, max_steps_instruction(max_steps));
            request.at_max_steps = true;
            return request;
        }

        let is_offered = |tool: &Tool| {
            let is_disabled = input.tool_settings.as_ref().and_then(|settings| settings.get(tool.name())) == Some(&ToolSetting::Disabled);
            let is_excluded = input.excluded_groups.iter().flatten().any(|group| *group == tool.group);
            let is_dropped = input.drop_search_web == Some(true) && tool.name() == tool_names::SEARCH_WEB;
            !is_disabled && !is_excluded && !is_dropped && (input.plan_mode != Some(true) || plan_mode::offers(tool))
        };
        let tools: Vec<Tool> = match config {
            Some(config) => self.agent_tools(config).await.into_iter().filter(is_offered).collect(),
            None => Vec::new(),
        };
        request.tools = if input.defer_tools == Some(true) {
            let kind = WorkspaceKind::of_workspace(&*self.ide).await;
            let active = Active { systems, lsp: promotes_lsp(kind, systems), memory: self.memory.offers_tool().await, composite: self.composite_tools().await };
            ToolSet::new(tools, active)
        } else {
            ToolSet { active: tools, deferred: Vec::new() }
        };
        request
    }

    /// How the calls of a chat with these settings are decided.
    pub(crate) async fn gate_for(&self, config: Option<&KnoxConfig>, call: &EvaluateToolPolicy) -> PermissionGate {
        PermissionGate {
            mode: call.permission_mode,
            tool_settings: call.tool_settings.clone().unwrap_or_default(),
            session_allowlist: Arc::new(Mutex::new(call.session_allowlist.clone().unwrap_or_default())),
            policy: Some(config_policy(experimental(config))),
            workspace_dirs: self.workspace_dirs().await,
            unattended: false,
        }
    }

    /// Whether a call may run at all, and whether it runs without asking.
    async fn evaluate_tool_policy(&self, request: EvaluateToolPolicy) -> Result<ToolPolicyDecision> {
        let gate = self.gate_for(self.current_config().await.as_deref(), &request).await;
        let tool_name = tool_names::resolve(&request.tool_name);
        let input = PolicyInput {
            tool_name: &tool_name,
            args: request.args.as_ref(),
            policy: gate.policy.as_ref(),
            workspace_dirs: &gate.workspace_dirs,
            ..Default::default()
        };
        let decision = policy::evaluate(&input);
        if decision.is_denied() {
            return Ok(ToolPolicyDecision { hard_deny: true, auto_approved: false, reason: Some(decision.reason) });
        }
        let decision = gate.decide(&ToolRequest { tool_name: &request.tool_name, args: request.args.as_ref(), recent_writes: &[] });
        Ok(ToolPolicyDecision { hard_deny: false, auto_approved: decision == Permission::Allow, reason: None })
    }
}
