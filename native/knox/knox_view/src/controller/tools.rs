// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Tool cards, permissions and plan mode (`gui/controller/tools.ts`).

use std::sync::Arc;

use indexmap::IndexMap;
use knox_types::protocol::core::{BrainRecordSoulEvent, BrainResolveAutonomousTool, BrainStoreMemory, ToolsCancel};
use knox_types::protocol::turn::{AnswerProjectRule, EvaluateToolPolicy, ProjectRule, ProjectRuleFor, UpdateTurnPermissions};
use knox_types::{ContextItem, PermissionMode, PolicyAction, ToastType, ToolSetting, ToolStatus};
use knox_util::js;
use serde_json::{Map, Value, json};

use super::{Controller, LOG, Submit};
use crate::agent_request::{denied_output, missing_output, should_continue};
use crate::chrome::next_permission_mode;
use crate::host::Scope;
use crate::json::parse_args;
use crate::persist::keys;
use crate::session_history::output_item;
use crate::sessions::is_settled;
use crate::state::tools::{ToolPreset, next_setting};
use crate::state::{History, State, ToolCall, ToolOutputItem};
use crate::task_plan::{LivePlan, execute_prompt};
use crate::tools::ask_user;
use crate::tools::names::is_ask_user;
use crate::tools::output::join;
use crate::tools::permission::{is_auto_approved, is_same_tool, setting};

/// What becomes of a call that waits.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Decision {
    Run,
    Ask,
    Deny(Option<String>),
}

impl ToolCall {
    /// Ends the call with `items` as its result.
    pub(super) fn settle(&mut self, status: ToolStatus, items: Vec<ToolOutputItem>) {
        self.status = status;
        self.output = Some(join(&items));
        self.output_items = items;
    }

    fn args(&self) -> Map<String, Value> {
        if self.parsed_args.is_empty() { parse_args(&self.arguments) } else { self.parsed_args.clone() }
    }
}

impl History {
    /// Ends every call that still waits or runs.
    pub(super) fn cancel_tools(&mut self) {
        self.change_where(
            |item| item.tool_calls.iter().any(|call| !is_settled(call.status)),
            |item| item.tool_calls.iter_mut().filter(|call| !is_settled(call.status)).for_each(|call| call.status = ToolStatus::Canceled),
        );
    }
}

/// The calls of a reply that is complete. They wait to run, and the questions of the ask-user tool are readable.
pub(super) fn finish_generating(calls: &mut [ToolCall]) {
    for call in calls {
        if call.status == ToolStatus::Generating {
            call.status = ToolStatus::Generated;
        }
        if is_ask_user(&call.name) {
            let questions = ask_user::of_call(call);
            if !questions.is_empty() {
                call.questions = questions;
            }
        }
    }
}

impl State {
    /// What the core has to know to decide about a call.
    fn policy_request(&self, call: &ToolCall) -> EvaluateToolPolicy {
        EvaluateToolPolicy {
            tool_name: call.name.clone(),
            args: Some(Value::Object(call.args())),
            permission_mode: self.chat.permission_mode,
            tool_settings: Some(self.tools.settings.clone()),
            session_allowlist: Some(self.tools.session_allowlist.clone()),
        }
    }
}

impl Controller {
    fn soul_event(&self, kind: &str, tool: Option<&str>, ok: bool, policy: Option<PolicyAction>, summary: String, recipe_id: Option<String>) {
        self.post(BrainRecordSoulEvent {
            session_id: self.store.read(|state| state.chat.session_id.clone()),
            kind: kind.into(),
            tool_name: tool.map(Into::into),
            files: Some(Vec::new()),
            workspace_checkpoint_id: None,
            memory_checkpoint_id: None,
            ok,
            policy,
            summary,
            recipe_id,
            metadata: None,
        });
    }

    /// The user turned a saved recipe down (MC-35).
    pub(super) fn record_skipped_recipe(&self, id: String, title: &str) {
        self.soul_event("user_correction", None, false, None, format!("not this: skipped recipe \"{title}\""), Some(id));
    }

    pub(super) fn tool(&self, id: &str) -> Option<ToolCall> {
        self.store.read(|state| state.chat.history.tool(id).cloned())
    }

    pub(super) fn change_tool(&self, id: &str, change: impl FnOnce(&mut ToolCall)) {
        self.store.update(|state| state.chat.history.tool_mut(id).map(change));
    }

    /// The loop that runs reads the permissions before each call.
    fn push_permissions(&self) {
        if !self.is_shared_turn() {
            return;
        }
        let request = self.store.read(|state| UpdateTurnPermissions {
            session_id: state.chat.session_id.clone(),
            permission_mode: Some(state.chat.permission_mode),
            tool_settings: Some(state.tools.settings.clone()),
            session_allowlist: Some(state.tools.session_allowlist.clone()),
            plan_mode: Some(state.chat.plan_mode),
        });
        self.post(request);
    }

    /// A click on the badge of a tool card: drops "Always", else goes to the next setting.
    pub fn cycle_tool_permission(self: &Arc<Self>, name: &str) {
        let was_allowed = self.store.update(|state| {
            let count = state.tools.session_allowlist.len();
            let tools = &state.tools.tools;
            state.tools.session_allowlist.retain(|other| !is_same_tool(other, name, tools));
            count != state.tools.session_allowlist.len()
        });
        if was_allowed { self.push_permissions() } else { self.cycle_tool_setting(name) }
    }

    /// A click on a tool in the settings.
    pub fn cycle_tool_setting(self: &Arc<Self>, name: &str) {
        self.store.update(|state| {
            let next = next_setting(setting(name, &state.tools.settings));
            state.tools.settings.insert(name.into(), next);
        });
        self.apply_permissions();
    }

    pub fn apply_tool_preset(self: &Arc<Self>, preset: ToolPreset) {
        self.store.update(|state| state.tools.apply_preset(preset));
        self.apply_permissions();
    }

    /// New rules may settle calls that wait.
    fn apply_permissions(self: &Arc<Self>) {
        self.push_permissions();
        self.run(|this| async move { this.sync_pending_tools().await });
    }

    /// Offers the tools of `group` to the model, or not.
    pub fn toggle_tool_group(&self, group: &str) {
        self.store.update(|state| {
            let excluded = &mut state.tools.excluded_groups;
            match excluded.iter().position(|other| other == group) {
                Some(index) => _ = excluded.remove(index),
                None => excluded.push(group.into()),
            }
        });
    }

    /// Someone else runs the calls: the loop of this turn, or `/autonomous`.
    fn has_loop(&self) -> bool {
        self.is_shared_turn() || self.store.read(|state| state.chat.is_autonomous_running())
    }

    fn answer_loop(&self, call_id: &str, allow: bool, always: Option<bool>) {
        let session_id = self.store.read(|state| state.chat.session_id.clone());
        self.post(BrainResolveAutonomousTool { session_id, call_id: call_id.into(), allow, always });
    }

    /// The call of a subagent that waits, which now has its answer.
    fn take_child_call(&self, id: &str) -> Option<ToolCall> {
        let mut taken = None;
        self.store.update_if(|state| {
            let calls = &mut state.chat.child_calls;
            taken = calls.iter().position(|call| call.id == id).map(|at| calls.remove(at));
            taken.is_some()
        });
        taken
    }

    /// Stops a call that runs, and with it the turn.
    pub fn cancel_tool(self: &Arc<Self>, id: &str) {
        if self.has_loop() && self.tool(id).is_some_and(|call| call.status == ToolStatus::Generated) {
            return self.answer_loop(id, false, None);
        }
        self.store.update(|state| {
            if let Some(call) = state.chat.history.tool_mut(id) {
                (call.status, call.output) = (ToolStatus::Canceled, Some("Canceled".into()));
            }
            state.chat.is_streaming = false;
        });
        self.post(ToolsCancel { session_id: None, tool_call_id: Some(id.into()) });
        self.cancel();
    }

    /// Deny on a permission card. The model hears of it and goes on. A question that is dismissed ends the turn.
    pub fn deny_tool(self: &Arc<Self>, id: &str) {
        if self.take_child_call(id).is_some() {
            return self.answer_loop(id, false, None);
        }
        let Some(call) = self.tool(id).filter(|call| !is_settled(call.status)) else { return };
        let is_shared = self.is_shared_turn();
        if !is_shared && self.has_loop() {
            return self.answer_loop(id, false, None);
        }
        if !is_shared && is_ask_user(&call.name) {
            return self.store.update(|state| {
                state.chat.history.tool_mut(id).map(|call| call.status = ToolStatus::Canceled);
                state.chat.is_streaming = false;
            });
        }
        self.settle_denied(&call, format!("User denied {}", call.name));
        if is_shared {
            return self.answer_loop(id, false, None);
        }
        self.continue_if_settled();
    }

    fn settle_denied(&self, call: &ToolCall, summary: String) {
        self.change_tool(&call.id, |call| call.settle(ToolStatus::Done, vec![denied_output()]));
        self.soul_event("tool_denied", Some(&call.name), false, Some(PolicyAction::Deny), summary, None);
    }

    /// Allows a call that waits. `always`: this tool does not ask again in this session.
    pub fn approve_tool(&self, id: &str, always: bool) {
        let call = self.take_child_call(id).or_else(|| self.tool(id).filter(|call| call.status != ToolStatus::Calling && !is_settled(call.status)));
        let Some(call) = call else { return };
        if always {
            let is_new = self.store.update(|state| {
                let allowlist = &mut state.tools.session_allowlist;
                let is_new = !allowlist.contains(&call.name);
                if is_new {
                    allowlist.push(call.name.clone());
                }
                is_new
            });
            if is_new {
                self.push_permissions();
            }
        }
        if self.has_loop() {
            return self.answer_loop(id, true, always.then_some(true));
        }
        // Only a loop runs tools, and the one that asked is gone.
        self.change_tool(id, |call| call.status = ToolStatus::Canceled);
    }

    /// The user answered the questions of a call, by the ids of the questions. The turn goes on with the answers.
    pub fn answer_questions(self: &Arc<Self>, id: &str, answers: IndexMap<String, String>) {
        let Some(call) = self.tool(id).filter(|call| call.status == ToolStatus::Generated) else { return };
        let questions = ask_user::of_call(&call);
        let output = ask_user::output(&questions, &answers);
        self.soul_event("tool_success", Some(&call.name), true, None, output.content.clone(), None);
        let subject = questions.first().map(|question| js::truncate(&question.prompt, 80)).filter(|prompt| !prompt.is_empty());
        self.post(BrainStoreMemory {
            category: "decision".into(),
            title: format!("User decision: {}", subject.unwrap_or("ask_user")),
            content: output.content.clone(),
            keywords: Some("ask-user,decision".into()),
            importance: Some(0.7),
            session_id: Some(self.store.read(|state| state.chat.session_id.clone())),
            ttl_days: None,
        });
        let mut args = call.args();
        args.insert("answers".into(), json!(answers));
        self.change_tool(id, |call| {
            (call.answers, call.parsed_args) = (Some(answers), args);
            call.settle(ToolStatus::Done, vec![output]);
        });
        self.continue_if_settled();
    }

    /// Shows the rule of the project that would let a waiting call run, if there is one the user has not seen.
    pub(super) fn show_project_rule(self: &Arc<Self>, id: &str) {
        let find = |state: &State| {
            let call = state.chat.child_calls.iter().find(|call| call.id == id).or_else(|| state.chat.history.tool(id))?;
            (state.chat.permission_mode != PermissionMode::FullAuto).then(|| state.policy_request(call))
        };
        let Some(call) = self.store.read(find) else { return };
        let id = id.to_owned();
        self.run(|this| async move {
            match this.ask(ProjectRuleFor { call }).await {
                Ok(rule) => this.set_project_rule(&id, rule),
                Err(error) => LOG.warn(format!("The rules of the project could not be read: {error:#}")),
            }
        });
    }

    fn set_project_rule(&self, id: &str, rule: Option<ProjectRule>) {
        self.store.update_if(|state| {
            let children = &mut state.chat.child_calls;
            let call = if let Some(at) = children.iter().position(|call| call.id == id) { children.get_mut(at) } else { state.chat.history.tool_mut(id) };
            let Some(call) = call.filter(|call| call.project_rule != rule) else { return false };
            call.project_rule = rule;
            true
        });
    }

    /// The user's answer about the rule below a question. With a yes, this call runs too.
    pub fn answer_project_rule(self: &Arc<Self>, id: &str, rule: ProjectRule, allow: bool) {
        self.set_project_rule(id, None);
        let id = id.to_owned();
        self.run(|this| async move {
            match this.ask(AnswerProjectRule { rule, allow }).await {
                Ok(_) if allow => this.approve_tool(&id, false),
                Ok(_) => {}
                Err(error) => this.toast(ToastType::Error, this.text_with("projectRuleNotSaved", &[("error", &format!("{error:#}"))])),
            }
        });
    }

    /// The policy is checked first, and then whether the tool may run without asking (A-09).
    async fn decide(&self, call: &ToolCall) -> Decision {
        let args = call.args();
        let request = self.store.read(|state| {
            let is_excluded = |group: &String| state.tools.tools.iter().any(|tool| tool.name() == call.name && tool.group == *group);
            (!state.tools.excluded_groups.iter().any(is_excluded)).then(|| state.policy_request(call))
        });
        let Some(request) = request else { return Decision::Ask };
        let runs = match self.ask(request).await {
            Ok(policy) if policy.hard_deny => return Decision::Deny(policy.reason),
            Ok(policy) => policy.auto_approved && !is_ask_user(&call.name),
            Err(error) => {
                LOG.warn(format!("The policy could not be checked: {error:#}"));
                self.store.read(|state| is_auto_approved(&call.name, &args, &state.tools.settings, state.chat.permission_mode, &state.tools.session_allowlist))
            }
        };
        if runs { Decision::Run } else { Decision::Ask }
    }

    /// Settles or answers one call that waits. `true`: it has its result, although nothing ran.
    async fn resolve_tool(&self, call: &ToolCall) -> bool {
        if self.store.read(|state| setting(&call.name, &state.tools.settings)) == ToolSetting::Disabled {
            self.change_tool(&call.id, |call| call.settle(ToolStatus::Done, vec![missing_output(&call.name)]));
            return true;
        }
        if is_ask_user(&call.name) {
            let questions = ask_user::of_call(call);
            if questions.is_empty() {
                self.change_tool(&call.id, |call| call.settle(ToolStatus::Done, vec![ask_user::invalid_output()]));
                return true;
            }
            if call.questions.is_empty() {
                self.change_tool(&call.id, |call| call.questions = questions);
            }
        }
        let decision = self.decide(call).await;
        if self.tool(&call.id).is_none_or(|call| call.status != ToolStatus::Generated) {
            return false;
        }
        match decision {
            Decision::Ask => false,
            decision if self.has_loop() => {
                self.answer_loop(&call.id, decision == Decision::Run, None);
                false
            }
            Decision::Deny(reason) => {
                self.settle_denied(call, reason.filter(|reason| !reason.is_empty()).unwrap_or_else(|| format!("Policy denied {}", call.name)));
                true
            }
            Decision::Run => {
                self.approve_tool(&call.id, false);
                false
            }
        }
    }

    /// Looks at the calls that wait again.
    pub(super) async fn sync_pending_tools(self: &Arc<Self>) {
        let pending: Vec<ToolCall> = self.store.read(|state| {
            let calls = state.chat.history.iter().flat_map(|item| &item.tool_calls);
            calls.filter(|call| call.status == ToolStatus::Generated).cloned().collect()
        });
        for call in pending {
            if self.resolve_tool(&call).await {
                self.continue_if_settled();
            }
        }
    }

    /// Goes on with the turn once every call of it has a result. Not after Stop.
    fn continue_if_settled(self: &Arc<Self>) {
        if self.store.read(|state| should_continue(&state.chat.history)) {
            self.continue_turn();
        }
    }

    /// What a tool printed so far.
    pub(super) fn apply_partial_output(&self, id: &str, items: Vec<ContextItem>) {
        self.store.update_if(|state| {
            let Some(call) = state.chat.history.tool(id).filter(|call| !is_settled(call.status)) else { return false };
            let status = call.status;
            state.chat.history.tool_mut(id).map(|call| call.settle(status, items.into_iter().map(output_item).collect()));
            true
        });
    }

    /// The user chose a mode for this folder.
    pub fn set_permission_mode(self: &Arc<Self>, mode: PermissionMode) {
        self.store.update(|state| (state.chat.permission_mode, state.chat.permission_reason) = (mode, None));
        self.host.store(Scope::Workspace, keys::WORKSPACE_PERMISSION, json!(mode).as_str());
        self.apply_permissions();
    }

    /// Shift+Tab (I-20).
    pub fn cycle_permission_mode(self: &Arc<Self>) {
        let mode = next_permission_mode(self.store.read(|state| state.chat.permission_mode));
        let policy = if mode == PermissionMode::AcceptEdits { PolicyAction::Ask } else { PolicyAction::Allow };
        self.set_permission_mode(mode);
        self.soul_event("tool_success", None, true, Some(policy), format!("Permission mode → {}", json!(mode).as_str().unwrap_or_default()), None);
    }

    pub fn set_plan_mode(&self, plan_mode: bool) {
        self.store.update(|state| state.chat.plan_mode = plan_mode);
        self.push_permissions();
    }

    /// Carries out the plan that the agent wrote.
    pub fn execute_plan(self: &Arc<Self>) {
        // The plan in the panel may be a moment behind.
        let history = self.store.read(|state| state.chat.history.clone());
        let prompt = execute_prompt(LivePlan::new(&history).as_ref().map(|live| &live.plan));
        self.store.update(|state| (state.chat.plan_mode, state.chat.execute_plan_turn) = (false, prompt.is_some()));
        let Some(prompt) = prompt else { return self.toast(ToastType::Info, self.text("executePlanEmpty")) };
        self.work().stream.seed_session_doom = true;
        self.submit(Submit { text: Some(prompt), ..Submit::default() });
    }
}
