// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The loop that every agent of Knox runs on (HL-01, `core/agent/loop.ts`): ask the model, run its tools, add the results, and again, until
//! an answer has no tool calls. The chat, subagents, the seats of the Department and `/autonomous` differ only in their [`LoopHost`] and
//! [`LoopOptions`].
//!
//! The caller owns the transcript. It is one that a provider accepts whenever the loop ends, also when its future is dropped: each tool call
//! has a result. The last answer, the one that ends the loop, is in the events and not in the transcript.

use super::calls;
use super::doom::{self, DoomLoop, Hit, Pending};
use super::history::{CompactWith, History};
use super::oracle::last_oracle;
use super::plan::Plan;
use super::retry::RetryPolicy;
use super::stream::Rounds;
use super::window;
use crate::compaction::TurnCompaction;
use anyhow::Result;
use async_trait::async_trait;
use futures::future::join_all;
use knox_brain::config::MemoryConfig;
use knox_config::tool_names as names;
use knox_llm::Jev;
use knox_llm::messages::content::{render, text_of};
use knox_llm::messages::markers::ORACLE_HOLD;
use knox_tools::deferred::ToolSet;
use knox_types::protocol::events::{ChatTurnEvent, Hold, LoopStep, LoopToolCall, LoopToolResult, StoppedReason};
use knox_types::protocol::turn::DoomLoopCall;
use knox_types::{AssistantMessage, CancellationToken, ChatMessage, CompletionOptions, ContextItem, Llm, Tool, ToolCallError, ToolCallErrorCode};
use knox_util::js;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// So many answers without tool calls are held while the last build is red. A tree that stays red would never let the turn end.
pub const MAX_ORACLE_HOLDS: u32 = 8;
/// So many answers in a row with the same errors are a loop (K-062).
pub const STUCK_ORACLE_HOLDS: u32 = 3;
/// The same for answers while the plan is open.
pub const MAX_PLAN_HOLDS: u32 = 8;
/// The same answer so many times, such as markup that a model leaks each time, is a loop.
pub const STUCK_PLAN_HOLDS: u32 = 3;
/// How long tools may clean up after the turn was cancelled. Then their futures are dropped.
const TIME_TO_STOP: Duration = Duration::from_secs(2);

/// The tools of a loop. One that is loaded while it runs is there for the model in the next round.
#[derive(Debug, Default)]
pub struct LoopTools(Mutex<ToolSet>);

impl From<ToolSet> for LoopTools {
    fn from(tools: ToolSet) -> Self {
        Self(Mutex::new(tools))
    }
}

impl From<Vec<Tool>> for LoopTools {
    fn from(active: Vec<Tool>) -> Self {
        ToolSet { active, deferred: Vec::new() }.into()
    }
}

impl LoopTools {
    fn set(&self) -> MutexGuard<'_, ToolSet> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What the model gets.
    pub fn active(&self) -> Vec<Tool> {
        self.set().active.clone()
    }

    fn find(&self, name: &str) -> Option<Tool> {
        self.set().active.iter().find(|tool| tool.name() == name).cloned()
    }

    /// Also one that is not loaded yet (K-064).
    fn find_or_load(&self, name: &str) -> Option<Tool> {
        self.find(name).or_else(|| self.set().autoload(name).cloned())
    }

    /// `builtin_tool_search`; `None` when every tool is loaded.
    fn search(&self, tool: &Tool, args: &Value) -> Option<Vec<ContextItem>> {
        let mut set = self.set();
        (tool.name() == names::TOOL_SEARCH && !set.deferred.is_empty()).then(|| set.search(args))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval {
    Allow,
    Deny,
}

/// What a loop needs from around it.
#[async_trait]
pub trait LoopHost: Send + Sync {
    /// Shows what happens, in order. It must not block.
    fn emit(&self, _event: ChatTurnEvent) {}

    /// After an answer is complete and before its tools run: the place for a checkpoint. A failure is the host's to log.
    async fn before_tools(&self, _assistant: &AssistantMessage, _calls: &[LoopToolCall]) {}

    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError>;

    /// What the model reads after a call of a tool that is not there.
    fn missing_tool(&self, name: &str) -> String {
        format!("Tool \"{name}\" is not available.")
    }
}

/// Decides whether a call may run. The loop asks for each one, however it came about, with the tool that will run and its final arguments.
#[async_trait]
pub trait Approve: Send + Sync {
    /// A cancelled error ends the loop, and any other is the result of the call.
    async fn approve(&self, tool: &Tool, call: &LoopToolCall) -> Result<Approval, ToolCallError>;
}

/// For a loop whose [`LoopHost::run`] itself checks what the agent may do.
pub struct CheckedByHost;

#[async_trait]
impl Approve for CheckedByHost {
    async fn approve(&self, _: &Tool, _: &LoopToolCall) -> Result<Approval, ToolCallError> {
        Ok(Approval::Allow)
    }
}

#[derive(Clone)]
pub struct LoopOptions {
    /// Rounds with tools; `None`: no limit. After the last one, the model gets no tools and is asked for a summary. Work that nobody
    /// watches takes [`unattended_max_steps`](knox_config::agent_profile::unattended_max_steps).
    pub max_steps: Option<u32>,
    /// Equal calls or failures in a row that end the loop (HL-11); `None`: no limit.
    pub doom_loop_threshold: Option<u32>,
    /// Calls that this turn made before, such as before a wait for the user.
    pub earlier_calls: Vec<DoomLoopCall>,
    /// Calls next to each other that only read run at the same time.
    pub parallel: bool,
    /// An answer without tool calls does not end the loop while the last build or test has errors (RL-20).
    pub holds_on_red_oracle: bool,
    /// The same while the plan has steps to do.
    pub holds_on_open_plan: bool,
    pub plan: Option<Arc<dyn Plan>>,
    /// Shortens the transcript when it fills the window (HL-16).
    pub compacts: bool,
    /// A tool that was cancelled ends the loop.
    pub stops_on_cancelled_tool: bool,
    pub retry: RetryPolicy,
    /// Takes over when the model keeps failing, or when its window is too small.
    pub fallback: Option<Arc<dyn Llm>>,
    /// Sees attempts that are the same in other words.
    pub jev: Option<Arc<Jev>>,
    /// Reasoning, web search and so on. Its `tools` are not used.
    pub completion: CompletionOptions,
    pub memory: Arc<MemoryConfig>,
    /// Where the compactions of the loop are noted. [`TurnCompaction::take_last`] tells the UI about the last one.
    pub compaction: TurnCompaction,
}

impl Default for LoopOptions {
    fn default() -> Self {
        Self {
            max_steps: None,
            doom_loop_threshold: Some(doom::DEFAULT_THRESHOLD),
            earlier_calls: Vec::new(),
            parallel: true,
            holds_on_red_oracle: false,
            holds_on_open_plan: true,
            plan: None,
            compacts: true,
            stops_on_cancelled_tool: true,
            retry: RetryPolicy::default(),
            fallback: None,
            jev: None,
            completion: CompletionOptions::default(),
            memory: Arc::default(),
            compaction: TurnCompaction::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoopResult {
    pub stopped: StoppedReason,
    /// Rounds with tools, and answers that were held.
    pub steps: u32,
    /// The last text of the model, or why there is none.
    pub summary: String,
}

pub struct AgentLoop<'a> {
    pub llm: Arc<dyn Llm>,
    pub messages: &'a mut Vec<ChatMessage>,
    pub tools: &'a LoopTools,
    pub host: &'a dyn LoopHost,
    pub approval: &'a dyn Approve,
    pub options: LoopOptions,
    pub cancel: CancellationToken,
}

impl AgentLoop<'_> {
    pub async fn run(self) -> LoopResult {
        let Self { llm, messages, tools, host, approval, options, cancel } = self;
        let turn = options.compaction.clone();
        let failed = |steps, summary| LoopResult { stopped: StoppedReason::Error, steps, summary };
        let llm = match window::fit(llm, options.fallback.as_ref(), messages, &options.memory) {
            Ok(llm) => llm,
            Err(error) => return failed(0, error.to_string()),
        };
        let doom = DoomLoop::new(options.doom_loop_threshold).with_calls(&options.earlier_calls);
        let rounds = Rounds { llm, host, options: &options, cancel: &cancel };
        let mut running = Running { rounds, tools, approval, history: History::new(messages), doom, steps: 0, last_text: String::new(), next_id: 0 };
        // Packing a prompt must not compact it again.
        turn.scope(async {
            let ended = match running.run().await {
                // Jev and a summary fail when they are cancelled.
                Err(_) if cancel.is_cancelled() => Ok(running.aborted("Aborted.")),
                ended => ended,
            };
            match ended {
                Ok((stopped, summary)) => {
                    let summary =
                        [js::trim(&summary), &running.last_text, "(no summary)"].into_iter().find(|text| !text.is_empty()).unwrap_or_default().to_string();
                    LoopResult { stopped, steps: running.steps, summary }
                }
                Err(error) => failed(running.steps, format!("Agent loop error: {error}")),
            }
        })
        .await
    }
}

/// The instruction for the round after the last one with tools.
pub fn max_steps_instruction(max_steps: u32) -> String {
    format!(
        "[Agent max steps] You have reached the maximum of {max_steps} tool rounds for this turn. Do not call any tools. Summarize what you accomplished, what is still unfinished, and the recommended next steps for the user."
    )
}

/// The text of the items, as the model reads the result of a tool (`renderContextItems`).
pub fn render_items(items: &[ContextItem]) -> String {
    items.iter().map(|item| item.content.as_str()).collect::<Vec<_>>().join("\n\n")
}

/// Answers that were held, for one reason.
#[derive(Default)]
struct Holds {
    count: u32,
    /// The answers in a row that were the same.
    streak: u32,
    last: Option<String>,
}

impl Holds {
    /// `None` is never the same as the one before.
    fn add(&mut self, what: Option<String>) {
        self.count += 1;
        self.streak = match &what {
            None => 0,
            Some(_) if what == self.last => self.streak + 1,
            Some(_) => 1,
        };
        self.last = what;
    }
}

/// How a call ended.
struct Settled {
    result: LoopToolResult,
    cancelled: bool,
}

impl Settled {
    fn failed(call: &LoopToolCall, description: &str, content: String, error: String) -> Self {
        let output = vec![ContextItem::new("Agent", description, content)];
        Self { result: LoopToolResult { call: call.clone(), output, ok: false, error: Some(error) }, cancelled: false }
    }

    fn error(call: &LoopToolCall, error: &ToolCallError) -> Self {
        let content = format!("Tool call \"{}\" failed:\n\n{}", call.name, error.for_model());
        let output = vec![ContextItem::new("Tool Call Error", "failed", content)];
        let result = LoopToolResult { call: call.clone(), output, ok: false, error: Some(format!("{}: {}", error.code, error.message)) };
        Self { result, cancelled: error.code == ToolCallErrorCode::Cancelled }
    }

    fn denied(call: &LoopToolCall) -> Self {
        let text = "Blocked: this tool was not approved. The call was not executed. Continue with a different approach or wait for the user.";
        Self::failed(call, "permission-denied", text.into(), "permission_denied".into())
    }

    fn blocked(call: &LoopToolCall, hit: &Hit) -> Self {
        Self::failed(call, "doom-loop", hit.blocked_message(), "doom_loop".into())
    }
}

type End = (StoppedReason, String);

struct Running<'a> {
    rounds: Rounds<'a>,
    tools: &'a LoopTools,
    approval: &'a dyn Approve,
    history: History<'a>,
    doom: DoomLoop,
    steps: u32,
    last_text: String,
    next_id: u32,
}

impl Running<'_> {
    fn emit(&self, event: ChatTurnEvent) {
        self.rounds.host.emit(event);
    }

    fn or_last_text(&self, summary: &str) -> String {
        if self.last_text.is_empty() { summary.into() } else { self.last_text.clone() }
    }

    fn aborted(&self, summary: &str) -> End {
        (StoppedReason::Aborted, self.or_last_text(summary))
    }

    async fn stream(&mut self, tools: Vec<Tool>) -> Result<AssistantMessage> {
        let assistant = self.rounds.next(&mut self.history, tools).await?;
        let text = text_of(&assistant.content);
        let text = js::trim(&text);
        if !text.is_empty() {
            self.last_text = text.into();
        }
        Ok(assistant)
    }

    async fn run(&mut self) -> Result<End> {
        let options = self.rounds.options;
        let mut oracle_holds = Holds::default();
        let mut plan_holds = Holds::default();
        if let Some(hit) = self.detect_loop().await? {
            return self.end_loop(&hit).await;
        }
        loop {
            if self.rounds.cancel.is_cancelled() {
                return Ok(self.aborted("Aborted."));
            }
            let limit = options.max_steps.filter(|max_steps| self.steps >= *max_steps);
            if let Some(max_steps) = limit {
                self.history.instruct(&max_steps_instruction(max_steps));
            }
            let mut assistant = self.stream(if limit.is_some() { Vec::new() } else { self.tools.active() }).await?;
            if self.rounds.cancel.is_cancelled() {
                return Ok(self.aborted("Aborted."));
            }
            let calls = self.resolve_calls(&mut assistant);
            self.emit(ChatTurnEvent::Assistant { assistant: assistant.clone(), tool_calls: calls.clone() });
            self.rounds.host.before_tools(&assistant, &calls).await;
            if let Some(max_steps) = limit {
                return Ok((StoppedReason::MaxSteps, self.or_last_text(&format!("Reached max steps ({max_steps}) without a final summary."))));
            }

            if calls.is_empty() {
                if options.holds_on_red_oracle
                    && oracle_holds.count < MAX_ORACLE_HOLDS
                    && let Some(oracle) = last_oracle(self.history.messages).filter(|oracle| oracle.errors > 0)
                {
                    let errors = oracle.errors;
                    oracle_holds.add(oracle.signature);
                    let note = format!("{ORACLE_HOLD}: {errors} error(s). Continue or ask the user. Do not treat this as done.");
                    self.hold(assistant, note, Hold::Oracle { errors });
                    if self.doom.is_on() && oracle_holds.streak >= STUCK_ORACLE_HOLDS {
                        return self.end_loop(&Hit { kind: doom::Kind::OracleStuck, count: oracle_holds.streak as usize, tool_name: None }).await;
                    }
                    continue;
                }
                let plan = options.plan.as_ref().filter(|_| options.holds_on_open_plan && plan_holds.count < MAX_PLAN_HOLDS);
                if let Some(plan) = plan.and_then(|plan| plan.open(self.history.messages)).filter(|plan| plan.remaining > 0) {
                    plan_holds.add(Some(self.last_text.clone()));
                    self.hold(assistant, plan.instruction, Hold::Plan { remaining: plan.remaining });
                    if self.doom.is_on() && plan_holds.streak >= STUCK_PLAN_HOLDS {
                        return self.end_loop(&Hit { kind: doom::Kind::PlanStuck, count: plan_holds.streak as usize, tool_name: None }).await;
                    }
                    continue;
                }
                return Ok((StoppedReason::Completed, self.last_text.clone()));
            }

            self.history.messages.push(ChatMessage::Assistant(assistant.clone()));
            self.steps += 1;
            let mut results = Vec::with_capacity(calls.len());
            let stopped = self.run_calls(&calls, &mut results).await;
            let hit = match &stopped {
                None => self.detect_loop().await?,
                Some(Stop::Loop(hit)) => Some(hit.clone()),
                Some(Stop::Aborted(_)) => None,
            };
            self.emit(ChatTurnEvent::Step(Box::new(LoopStep { assistant, tool_calls: calls, results })));
            if let Some(Stop::Aborted(summary)) = stopped {
                return Ok(self.aborted(summary));
            }
            if options.compacts {
                self.compact().await?;
            }
            if let Some(hit) = hit {
                return self.end_loop(&hit).await;
            }
        }
    }

    /// An answer without tool calls that does not end the turn.
    fn hold(&mut self, assistant: AssistantMessage, note: String, hold: Hold) {
        self.history.messages.extend([ChatMessage::Assistant(assistant), ChatMessage::system(note)]);
        self.emit(ChatTurnEvent::Hold(hold));
        self.steps += 1;
    }

    async fn compact(&mut self) -> Result<()> {
        let Rounds { llm, options, cancel, .. } = &self.rounds;
        let with = CompactWith {
            llm: &**llm,
            jev: options.jev.as_deref(),
            plan: options.plan.as_deref(),
            tools: &self.tools.active(),
            turn: &options.compaction,
            cancel,
        };
        self.history.compact(with).await
    }

    async fn detect_loop(&self) -> Result<Option<Hit>> {
        let from_user = self.history.messages.iter().rev().find(|message| matches!(message, ChatMessage::User { .. }));
        let message = from_user.map(render).unwrap_or_default();
        self.doom.detect_with_jev(self.rounds.options.jev.as_deref(), &message, self.rounds.cancel).await
    }

    /// Asks for a last text without tools.
    async fn end_loop(&mut self, hit: &Hit) -> Result<End> {
        self.history.instruct(&hit.summary_instruction());
        self.stream(Vec::new()).await?;
        let summary = format!("Doom loop ({}, {} ×{}).", hit.kind.as_str(), hit.tool_name.as_deref().unwrap_or("tools"), hit.count);
        Ok((StoppedReason::DoomLoop, self.or_last_text(&summary)))
    }

    /// The calls of an answer. Each gets an id of its own, before anyone sees it: the permission card, the events and the result all name the
    /// call by it.
    fn resolve_calls(&mut self, assistant: &mut AssistantMessage) -> Vec<LoopToolCall> {
        let Some(deltas) = &mut assistant.tool_calls else { return Vec::new() };
        let mut seen = HashSet::new();
        for call in deltas.iter_mut() {
            while !call.id.as_ref().is_some_and(|id| !id.is_empty() && !seen.contains(id)) {
                self.next_id += 1;
                call.id = Some(format!("call_{}", self.next_id));
            }
            seen.extend(call.id.clone());
        }
        let tools = self.tools.active();
        deltas.iter_mut().map(|call| calls::resolve(call, &tools)).collect()
    }

    /// Runs the calls in their order, those that only read side by side, and adds the results to the transcript.
    async fn run_calls(&mut self, calls: &[LoopToolCall], results: &mut Vec<LoopToolResult>) -> Option<Stop> {
        let args: Vec<Value> = calls.iter().map(|call| Value::Object(call.args.clone())).collect();
        let pending: Vec<Pending> = calls.iter().zip(&args).map(|(call, args)| Pending { name: &call.name, args }).collect();
        let mut index = 0;
        while index < calls.len() {
            if self.rounds.cancel.is_cancelled() {
                return Some(Stop::Aborted("Aborted."));
            }
            if let Some(hit) = self.doom.detect_with(&pending[index..=index]) {
                for (call, args) in calls.iter().zip(&args).skip(index) {
                    results.push(self.add_result(Settled::blocked(call, &hit).result, args));
                }
                return Some(Stop::Loop(hit));
            }
            let end = self.end_of_wave(calls, &pending, index);
            let mut cancelled = false;
            for (settled, args) in self.settle(&calls[index..end], &args[index..end]).await.into_iter().zip(&args[index..end]) {
                cancelled |= settled.cancelled;
                results.push(self.add_result(settled.result, args));
            }
            if cancelled && self.rounds.options.stops_on_cancelled_tool {
                return Some(Stop::Aborted("Aborted mid-tool."));
            }
            index = end;
        }
        None
    }

    fn add_result(&mut self, result: LoopToolResult, args: &Value) -> LoopToolResult {
        let text = render_items(&result.output);
        self.doom.push(&result.call.name, args, &text, result.ok);
        self.history.messages.push(ChatMessage::tool(result.call.id.as_deref().unwrap_or(&result.call.name), text));
        result
    }

    /// How many calls from `start` on may run together. They stop before one that would be a loop with those before it.
    fn end_of_wave(&self, calls: &[LoopToolCall], pending: &[Pending<'_>], start: usize) -> usize {
        let can_join = |call: &LoopToolCall| self.rounds.options.parallel && calls::can_run_in_parallel(self.tools.find(&call.name).as_ref(), &call.args);
        let mut end = start + 1;
        if can_join(&calls[start]) {
            while end < calls.len() && can_join(&calls[end]) && self.doom.detect_with(&pending[start..=end]).is_none() {
                end += 1;
            }
        }
        end
    }

    /// Asks for each call in turn whether it may run, then runs those that may.
    async fn settle(&self, calls: &[LoopToolCall], args: &[Value]) -> Vec<Settled> {
        let host = self.rounds.host;
        let mut ready = Vec::with_capacity(calls.len());
        for call in calls {
            let Some(tool) = self.tools.find_or_load(&call.name) else {
                let text = host.missing_tool(&call.name);
                ready.push(Err(Settled::failed(call, "Tool not available", text.clone(), text)));
                continue;
            };
            let approval = match &call.args_error {
                Some(error) => Err((**error).clone()),
                None => {
                    let approval = self.rounds.cancel.run_until_cancelled(self.approval.approve(&tool, call)).await;
                    approval.unwrap_or_else(|| Err(ToolCallError::cancelled(tool.name(), "cancelled")))
                }
            };
            ready.push(match approval {
                Ok(Approval::Allow) => Ok(tool),
                Ok(Approval::Deny) => Err(Settled::denied(call)),
                Err(error) => Err(Settled::error(call, &error)),
            });
        }
        join_all(ready.into_iter().zip(calls).zip(args).map(|((ready, call), args)| async move {
            match ready {
                Ok(tool) => self.execute(&tool, call, args).await,
                Err(settled) => settled,
            }
        }))
        .await
    }

    async fn execute(&self, tool: &Tool, call: &LoopToolCall, args: &Value) -> Settled {
        let (host, cancel) = (self.rounds.host, self.rounds.cancel);
        // A call that waited for others to be allowed must not start after the turn was cancelled.
        if cancel.is_cancelled() {
            return Settled::error(call, &ToolCallError::cancelled(tool.name(), "cancelled"));
        }
        let call_id = call.id.clone().unwrap_or_default();
        let name = tool.name().to_string();
        host.emit(ChatTurnEvent::ToolStart { call_id: call_id.clone(), name: name.clone(), args: call.args.clone() });
        let output = match self.tools.search(tool, args) {
            Some(found) => {
                // Calls that run side by side all start before one of them ends.
                tokio::task::yield_now().await;
                Ok(found)
            }
            None => {
                let too_late = async {
                    cancel.cancelled().await;
                    tokio::time::sleep(TIME_TO_STOP).await;
                };
                tokio::select! {
                    output = host.run(tool, call) => output,
                    () = too_late => Err(ToolCallError::cancelled(&name, "cancelled")),
                }
            }
        };
        let (ok, shown, error) = match &output {
            Ok(items) => (true, items.clone(), None),
            Err(error) => (false, Vec::new(), Some(error.message.clone())),
        };
        host.emit(ChatTurnEvent::ToolEnd { call_id, name, ok, output: shown, error });
        match output {
            Ok(output) => Settled { result: LoopToolResult { call: call.clone(), output, ok: true, error: None }, cancelled: false },
            Err(error) => Settled::error(call, &error),
        }
    }
}

/// Why not all calls of a round ran.
enum Stop {
    Aborted(&'static str),
    Loop(Hit),
}

#[cfg(test)]
mod tests;
