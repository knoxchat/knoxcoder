// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A session of a seat (`seat.ts`, ORG-020): the loop of the chat with the charter as the system, the tools that the charter leaves, and
//! one JSON object at the end, which only code turns into records.
//!
//! A seat has nobody to ask (contract I-3). What the session would ask the user about is refused, and the refusal points to a decision
//! request. Every session writes a row in the ledger (I-8).

pub mod prompt;
#[cfg(test)]
mod tests;

use crate::chart::StaffedSeat;
use crate::charter::{Charter, OrgAction};
use crate::department::{LOG, Office};
use crate::dossier;
use crate::handoff::{NewHandoff, SessionEnd, carried_handoff, handoff_reason, write_handoff};
use crate::jobs::{SeatJob, SeatJobs};
use crate::memory::{OrgMemory, cited, section_for, unique};
use crate::org_tools::OrgTools;
use crate::outputs::{OutputKind, SeatOutput};
use crate::policy::{SeatPolicy, TicketScope, check_permission, readonly_tools, tool_catalog};
use crate::session::{Failed, SeatRequest, SeatRunner, SeatSession, Stopped};
use crate::staffing::Staffing;
use crate::store::By;
use crate::types::*;
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use knox_agent::compaction::TurnCompaction;
use knox_agent::turn::agent_loop::{AgentLoop, CheckedByHost, LoopHost, LoopOptions, LoopResult, LoopTools};
use knox_config::permissions::PermissionGate;
use knox_config::policy::{NarrowingInput, policy_targets};
use knox_config::tool_names;
use knox_llm::messages::content::{render, text_of};
use knox_tools::call::call_tool;
use knox_tools::context::{CallOptions, ToolContext};
use knox_tools::registry;
use knox_types::protocol::events::{ChatTurnEvent, LoopToolCall, StoppedReason};
use knox_types::protocol::jobs::JobStatus;
use knox_types::{ChatMessage, ContextItem, Llm, Soul, Tool, ToolCallError, ToolCallErrorCode};
use knox_util::js;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Rounds with tools, whatever a charter says.
const MAX_STEPS: u32 = 200;
/// Of a charter that says nothing.
const DEFAULT_STEPS: u32 = 24;

/// What the window gives to every session.
pub struct SeatKit {
    /// With the editor of the user and the model of the chat. Its cancellation ends the run.
    pub context: ToolContext,
    /// The models that `org.yaml` names, by title.
    pub models: HashMap<String, Arc<dyn Llm>>,
    /// The tools that never ask in this session ([`crate::policy::session_catalog`]).
    pub catalog: Vec<Tool>,
    pub permissions: PermissionGate,
    /// What the loop takes from the config.
    pub options: LoopOptions,
    /// The folder of the workspace, and those of the other repos by id.
    pub workspace_dir: PathBuf,
    pub repos: BTreeMap<String, PathBuf>,
    /// The session of the Department in the Brain ([`crate::memory::session_id`]).
    pub memory_session: Option<String>,
}

/// The seats of one run (`createSeatRunner`).
pub struct SeatSessions {
    pub office: Office,
    pub memory: Option<Arc<dyn OrgMemory>>,
    pub kit: SeatKit,
    pub staffing: Staffing,
    pub jobs: SeatJobs,
    pub run_id: String,
}

/// Rounds with tools for a session: what is asked for, within the charter.
pub fn max_steps(charter: &Charter, requested: Option<u32>) -> u32 {
    let cap = charter.budget.max_steps;
    let steps = requested.or(cap).unwrap_or(DEFAULT_STEPS);
    steps.min(cap.unwrap_or(steps)).clamp(1, MAX_STEPS)
}

#[async_trait]
impl SeatRunner for SeatSessions {
    async fn run(&self, request: SeatRequest) -> Result<SeatSession> {
        let check_running = || if self.kit.context.cancel.is_cancelled() { Err(Stopped) } else { Ok(()) };
        check_running()?;
        let title = match &request.ticket {
            Some(ticket) => format!("{} {}", ticket.id, request.output),
            None => request.output.to_string(),
        };
        let job = self.jobs.start(&self.run_id, &self.kit.context.cancel, &request.seat, &title);
        let result = self.session(request, &job).await;
        match &result {
            Ok(_) => job.finish(Ok(())),
            Err(error) => job.finish(Err(&error.to_string())),
        }
        check_running()?;
        result
    }
}

impl SeatSessions {
    fn model(&self, staffed: &StaffedSeat, ticket: Option<&Ticket>) -> Arc<dyn Llm> {
        let choice = match self.staffing.decide(staffed, ticket) {
            Ok(choice) => choice,
            Err(error) => {
                LOG.warn(format_args!("{}: no model was chosen, so it takes the one of the chat: {error:#}", staffed.id()));
                return Arc::clone(&self.kit.context.llm);
            }
        };
        let Some((title, model)) = choice.model.and_then(|title| self.kit.models.get_key_value(&title)) else {
            return Arc::clone(&self.kit.context.llm);
        };
        let on = ticket.map(|ticket| format!(" on {}", ticket.id)).unwrap_or_default();
        LOG.info(format_args!("{}{on}: {title} ({})", staffed.id(), choice.reason));
        Arc::clone(model)
    }

    /// The folder that the ticket is about.
    fn folder(&self, ticket: Option<&Ticket>) -> Result<&Path> {
        match ticket.and_then(|ticket| ticket.repo.as_ref()) {
            None => Ok(&self.kit.workspace_dir),
            Some(repo) => self.kit.repos.get(repo).map(PathBuf::as_path).with_context(|| format!("no repo {repo} in this workspace")),
        }
    }

    /// Adds what the records and the Brain know, and gives the ids of the memories in it.
    fn brief(&self, staffed: &StaffedSeat, request: &mut SeatRequest) -> Vec<String> {
        let memory = self.memory.as_deref();
        let mut shown = Vec::new();
        if let Some(ticket) = request.ticket.as_ref().filter(|_| request.handoff.is_none()) {
            request.handoff = carried_handoff(&self.office.store, &ticket.id, &request.seat).unwrap_or_else(|error| {
                LOG.warn(format_args!("{}: no handoff on {}: {error:#}", request.seat, ticket.id));
                None
            });
        }
        if request.memory.is_none()
            && let Some(recalled) = section_for(memory, staffed, request.ticket.as_ref(), request.memory_query.as_deref())
        {
            shown.extend(recalled.ids);
            request.memory = Some(recalled.text);
        }
        // What the Department knows about the files of the ticket (ORG-082), for sessions on code.
        use OutputKind::*;
        if let Some(ticket) = request.ticket.as_ref().filter(|_| matches!(request.output, Rfc | ChangeRequest | Review | TestReport | SecurityReview)) {
            for dossier in dossier::sections(&self.office, ticket, memory) {
                request.sections.push(dossier.section);
                shown.extend(dossier.memories);
            }
        }
        shown
    }

    /// The tools of the session work in the checkout, or only read in the folder of the user.
    fn context(&self, staffed: &StaffedSeat, request: &SeatRequest, job: &SeatJob) -> Result<(ToolContext, Arc<Limits>)> {
        let ticket = request.ticket.as_ref();
        let mut cx = self.kit.context.clone();
        cx.llm = self.model(staffed, ticket);
        if let Some(tree) = &request.tree {
            cx.ide = tree.editor(self.folder(ticket)?, cx.ide);
        }
        let limits = Arc::new(Limits {
            charter: staffed.charter.clone(),
            ticket: ticket.cloned(),
            roots: request.tree.iter().map(|tree| tree.path.to_string_lossy().into_owned()).collect(),
            readonly_tools: readonly_tools(&self.kit.catalog),
        });
        let below = Arc::clone(&limits);
        cx.options = Arc::new(CallOptions {
            // The same limits once more, below the hooks, which may change the arguments of a call.
            narrowing: Some(Arc::new(move |input: &NarrowingInput| below.policy().judge(input))),
            workspace_dirs: limits.dirs().or_else(|| cx.options.workspace_dirs.clone()),
            ..(*cx.options).clone()
        });
        cx.soul = Soul { session_id: Some(job.id().into()), turn_id: None, readonly_memory: !staffed.charter.can(OrgAction::MemoryWrite) };
        Ok((cx, limits))
    }

    async fn session(&self, mut request: SeatRequest, job: &SeatJob) -> Result<SeatSession> {
        let staffed = self.office.chart.staffed_seat(&request.seat)?;
        let charter = &staffed.charter;
        ensure!(staffed.seat.holder == Holder::Agent, "seat {} is held by a person; the dispatcher waits for them", request.seat);
        ensure!(!charter.candidate, "seat {} holds the candidate charter {}; it is not staffed until the CEO promotes it", request.seat, charter.name);
        let shown = self.brief(staffed, &mut request);
        let (cx, limits) = self.context(staffed, &request, job)?;
        let ticket_id = request.ticket.as_ref().map(|ticket| ticket.id.clone());
        let org = OrgTools { office: self.office.clone(), staffed: staffed.clone(), ticket_id };
        let own = org.definitions();
        let mut tools = tool_catalog(charter, &self.kit.catalog);
        tools.retain(|tool| !own.iter().any(|own| own.name() == tool.name()));
        tools.extend(own);

        let options = LoopOptions {
            max_steps: Some(max_steps(charter, request.max_steps)),
            holds_on_red_oracle: !charter.readonly,
            holds_on_open_plan: false,
            plan: None,
            compaction: TurnCompaction::default(),
            ..self.kit.options.clone()
        };
        let mut permissions = self.kit.permissions.clone();
        permissions.workspace_dirs = limits.dirs().unwrap_or(permissions.workspace_dirs);
        let memory_session = self.kit.memory_session.clone();
        let host = Host { cx, limits, permissions, org, memory_session, job, compaction: options.compaction.clone(), spent: Mutex::default() };
        let _commands = Commands(&host);
        let started = self.office.store.now();
        let mut messages = prompt::messages(charter, &request);
        let mut result = host.run_loop(&mut messages, tools, options.clone()).await;
        let mut output = SeatOutput::parse(request.output, &result.summary);
        if let Err(error) = &output
            && !failed(result.stopped)
        {
            // The transcript lacks the last answer, and the model has to see what it repairs.
            messages.extend(host.spent.lock().answer.take().map(ChatMessage::assistant));
            messages.push(ChatMessage::user(prompt::repair(request.output, error)));
            let options = LoopOptions { max_steps: Some(0), holds_on_red_oracle: false, compacts: false, ..options };
            let again = host.run_loop(&mut messages, Vec::new(), options).await;
            output = SeatOutput::parse(request.output, &again.summary);
            let stopped = if output.is_ok() { result.stopped } else { again.stopped };
            result = LoopResult { stopped, steps: result.steps + again.steps, summary: again.summary };
        }

        let spent = host.spent.lock().clone().or_estimate(&messages, &result.summary);
        let ledger_id = self.write_row(&request, &host, &spent, &result, &shown, started);
        let ledger_id = ledger_id.inspect_err(|error| LOG.error(format_args!("no ledger row for {}: {error:#}", request.seat))).ok();
        let output = output.map_err(|error| match result.stopped {
            stopped if failed(stopped) => format!("session {}: {}", stopped.as_str(), result.summary),
            _ => format!("invalid {} result: {error}", request.output),
        });
        self.hand_over(&request, charter, &result, &spent, output.as_ref().err());
        match output {
            Ok(output) => Ok(SeatSession { output, ledger_id }),
            Err(reason) => Err(Failed { reason, ledger_id }.into()),
        }
    }

    fn write_row(&self, request: &SeatRequest, host: &Host, spent: &Spent, result: &LoopResult, shown: &[String], started: i64) -> Result<String> {
        let store = &self.office.store;
        let ticket = request.ticket.as_ref();
        let llm = &host.cx.llm;
        let model = [llm.title(), llm.model(), "unknown"].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
        let injected: Vec<String> = unique(shown.iter().cloned()).into_iter().take(100).collect();
        let at = store.now();
        let row = LedgerEntry {
            schema_version: SCHEMA_VERSION,
            id: store.next_id(RowKind::Ledger)?,
            seat: request.seat.clone(),
            ticket_id: ticket.map(|ticket| ticket.id.clone()),
            epic_id: request.epic_id.clone().or_else(|| ticket?.epic_id.clone()),
            model: js::truncate(model, 256).into(),
            tokens_in: spent.tokens_in,
            tokens_out: spent.tokens_out,
            cost_usd: None,
            wall_ms: (at - started).max(0),
            steps: result.steps.into(),
            oracle: None,
            memory: (!injected.is_empty()).then(|| LedgerMemory { cited: cited(&result.summary, &injected), injected }),
            at,
        };
        Ok(store.put(&row, By::because(&request.seat, "seat session"))?.id)
    }

    /// Leaves a handoff on the ticket when the session did not end by itself (ORG-066).
    fn hand_over(&self, request: &SeatRequest, charter: &Charter, result: &LoopResult, spent: &Spent, error: Option<&String>) {
        let Some(ticket) = &request.ticket else { return };
        let end = match result.stopped {
            StoppedReason::DoomLoop => SessionEnd::DoomLoop,
            StoppedReason::MaxSteps => SessionEnd::MaxSteps,
            _ => SessionEnd::Other,
        };
        let tokens = spent.tokens_in + spent.tokens_out;
        let Some(reason) = handoff_reason(end, tokens, charter.budget.tokens, spent.compactions, error.is_none()) else { return };
        let last_tools = if spent.last_tools.is_empty() { String::new() } else { format!("; last tools: {}", spent.last_tools.join(", ")) };
        let progress = format!("{} steps ({}){last_tools}", result.steps, request.output);
        let gotchas: Vec<String> = error.cloned().into_iter().collect();
        let handoff = NewHandoff { from: Some(&request.seat), last_progress: Some(&progress), gotchas: &gotchas, ..NewHandoff::new(&ticket.id, reason) };
        if let Err(error) = write_handoff(&self.office, &handoff) {
            LOG.error(format_args!("no handoff of {} on {}: {error:#}", request.seat, ticket.id));
        }
    }
}

fn failed(stopped: StoppedReason) -> bool {
    matches!(stopped, StoppedReason::Aborted | StoppedReason::Error)
}

/// What a seat may do in one session.
struct Limits {
    charter: Charter,
    ticket: Option<Ticket>,
    /// Its checkout.
    roots: Vec<String>,
    readonly_tools: HashSet<String>,
}

impl Limits {
    fn policy(&self) -> SeatPolicy<'_> {
        let ticket = self.ticket.as_ref().map(|ticket| TicketScope { id: &ticket.id, kind: ticket.kind, scope: &ticket.scope });
        SeatPolicy { charter: &self.charter, ticket, roots: &self.roots, home: None, readonly_tools: &self.readonly_tools }
    }

    /// The workspace of a session with a checkout.
    fn dirs(&self) -> Option<Vec<String>> {
        (!self.roots.is_empty()).then(|| self.roots.clone())
    }
}

/// What a session used, and the last that it did.
#[derive(Clone, Debug, Default)]
struct Spent {
    tokens_in: i64,
    tokens_out: i64,
    /// The provider counted them.
    is_counted: bool,
    compactions: u32,
    last_tools: Vec<String>,
    /// The last answer, when it called no tool.
    answer: Option<String>,
}

impl Spent {
    /// Four characters are about a token.
    fn or_estimate(self, messages: &[ChatMessage], reply: &str) -> Self {
        if self.is_counted {
            return self;
        }
        let tokens = |messages: &mut dyn Iterator<Item = &ChatMessage>, more: usize| {
            let length: usize = messages.map(|message| js::len(&render(message))).sum();
            (length + more).div_ceil(4) as i64
        };
        let tokens_in = tokens(&mut messages.iter(), 0);
        let tokens_out = tokens(&mut messages.iter().filter(|message| matches!(message, ChatMessage::Assistant(_))), js::len(reply));
        Self { tokens_in, tokens_out, ..self }
    }
}

struct Host<'a> {
    cx: ToolContext,
    limits: Arc<Limits>,
    permissions: PermissionGate,
    org: OrgTools,
    memory_session: Option<String>,
    job: &'a SeatJob,
    compaction: TurnCompaction,
    spent: Mutex<Spent>,
}

impl Host<'_> {
    async fn run_loop(&self, messages: &mut Vec<ChatMessage>, tools: Vec<Tool>, options: LoopOptions) -> LoopResult {
        let (llm, cancel) = (Arc::clone(&self.cx.llm), self.cx.cancel.clone());
        AgentLoop { llm, messages, tools: &LoopTools::from(tools), host: self, approval: &CheckedByHost, options, cancel }.run().await
    }
}

#[async_trait]
impl LoopHost for Host<'_> {
    fn emit(&self, event: ChatTurnEvent) {
        let mut spent = self.spent.lock();
        spent.compactions += u32::from(self.compaction.take_last().is_some());
        match event {
            ChatTurnEvent::PromptLog(log) => {
                let usage = log.usage.unwrap_or_default();
                spent.is_counted |= usage.prompt_tokens.is_some() || usage.completion_tokens.is_some();
                spent.tokens_in += usage.prompt_tokens.unwrap_or_default() as i64;
                spent.tokens_out += usage.completion_tokens.unwrap_or_default() as i64;
            }
            ChatTurnEvent::Assistant { assistant, tool_calls } => {
                spent.answer = Some(text_of(&assistant.content).into_owned()).filter(|text| tool_calls.is_empty() && !js::trim(text).is_empty());
            }
            ChatTurnEvent::Step(step) => {
                spent.last_tools = step.tool_calls.into_iter().map(|call| call.name).collect();
                self.job.progress(&format!("tools: {}", spent.last_tools.join(", ")));
            }
            _ => {}
        }
    }

    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        let name = tool.name();
        if registry::ORG.iter().any(|org| org.name() == name) {
            return self.org.call(name, &call.args).map_err(|error| ToolCallError::from_error(&error, name));
        }
        let args = Value::Object(call.args.clone());
        let input = NarrowingInput { tool_name: name, args: &args, targets: policy_targets(name, Some(&args)) };
        let denied = |reason| ToolCallError::new(ToolCallErrorCode::PermissionDenied, name, reason).retryable(false);
        self.limits.policy().check(&input).map_err(denied)?;
        check_permission(&self.permissions, name, &args)?;
        let mut cx = self.cx.clone();
        cx.tool_call_id = call.id.clone();
        if name == tool_names::MEMORY {
            cx.soul.session_id = self.memory_session.clone();
        }
        call_tool(tool, &args, &cx).await
    }

    fn missing_tool(&self, name: &str) -> String {
        format!("Tool \"{name}\" is not available to seat {}.", self.org.staffed.id())
    }
}

/// Stops the commands that a session leaves behind in its checkout, also when the session is dropped.
struct Commands<'a>(&'a Host<'a>);

impl Drop for Commands<'_> {
    fn drop(&mut self) {
        let jobs = self.0.cx.services.shell_jobs();
        let is_own = |cwd: &str| self.0.limits.roots.iter().any(|root| Path::new(cwd).starts_with(root));
        for job in jobs.list().iter().filter(|job| job.status == JobStatus::Running && is_own(&job.cwd)) {
            jobs.kill(&job.id);
        }
    }
}
