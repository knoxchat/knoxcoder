// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/autonomous`: works on a goal in iterations, each a run of the [agent loop](crate::turn::agent_loop) with fresh memory, until the model
//! says that the goal is reached (IMP-24, HL-02).
//!
//! Nobody has to watch it. So it ends by itself when it makes no progress, a file checkpoint is taken before it changes anything, and its
//! last event says that it is over whatever ended it, also when its future is dropped.

mod shown;
mod step;

pub use shown::event_of;

use crate::turn::agent_loop::{LoopHost, LoopOptions, LoopTools};
use crate::turn::chat::Permissions;
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_brain::health::Upkeep;
use knox_config::hooks::{HookEvent, HookInput, Hooks};
use knox_config::permissions::approval;
use knox_config::tool_names::ASK_USER;
use knox_tools::deferred::ToolSet;
use knox_types::protocol::core::{AutonomousOutcome, AutonomousStatus};
use knox_types::protocol::events::AutonomousEvent;
use knox_types::{CancellationToken, Llm};
use knox_util::log::Logger;
use knox_util::{clock, js};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use step::{Ended, Step};

const LOG: Logger = Logger("Autonomous");
/// When the user set no limit. In 2.x a run without one went on for ever, also while every call of the model failed.
pub const MAX_ITERATIONS: u32 = 100;
/// So many iterations in a row that led nowhere end the run.
const MAX_FRUITLESS: u32 = 3;
/// Characters of the last result in the event at the end.
const RESULT_IN_EVENT: usize = 500;

/// What memory has for an iteration.
pub enum Prepared {
    Ready {
        /// The model that this iteration is routed to.
        llm: Arc<dyn Llm>,
        /// The memories, as text.
        context: String,
    },
    /// The prompt cannot be made to fit; why.
    Refused(String),
}

/// What a run needs from around it. The tools run through [`LoopHost::run`]; [`LoopHost::emit`] is not called, because [`Self::show`] has
/// the events.
#[async_trait]
pub trait AutonomousHost: LoopHost {
    /// Shows what happens, in order. It must not block.
    fn show(&self, event: AutonomousEvent);

    /// What the run works on now: the goal of the user, then what the model says is next. Memory keeps it as the goal of the session.
    fn set_goal(&self, _goal: &str) {}

    /// Before an iteration: the memory for `message`, the goal of the user, while the run works on `goal`.
    async fn prepare(&self, message: &str, goal: &str) -> Result<Prepared>;

    /// After an iteration that had a result: memory learns from it.
    async fn learn(&self, message: &str, result: &str) -> Result<()>;

    /// Before the first tool of an iteration that may change something: a checkpoint of the files. Whether there is one.
    async fn checkpoint(&self, turn_id: &str) -> Result<bool>;
}

pub struct Run<'a> {
    pub session_id: &'a str,
    pub goal: &'a str,
    /// 0 is no limit, and `None` is `autonomous_max_iterations` of the settings.
    pub max_iterations: Option<u32>,
    pub tools: ToolSet,
    pub permissions: &'a Permissions,
    pub hooks: Option<&'a Hooks>,
    /// The card of the codebase and the serial console, as the prompt shows them; empty for none.
    pub codebase_card: &'a str,
    pub serial: &'a str,
    /// Of each iteration. Its `max_steps` is [`unattended_max_steps`](knox_config::agent_profile::unattended_max_steps).
    pub options: LoopOptions,
    /// Counts the changes to memory; `None` when it is off.
    pub upkeep: Option<&'a Upkeep>,
    pub host: &'a dyn AutonomousHost,
    /// The host gives clones to its tools and their children. It is cancelled when the run is over, however it ends, so that nothing goes
    /// on without it.
    pub cancel: CancellationToken,
}

/// The runs of a window, one per session.
#[derive(Default)]
pub struct Autonomous(Mutex<HashMap<String, Active>>);

struct Active {
    cancel: CancellationToken,
    status: AutonomousStatus,
}

impl Autonomous {
    fn runs(&self) -> MutexGuard<'_, HashMap<String, Active>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn status(&self, session_id: &str) -> Option<AutonomousStatus> {
        self.runs().get(session_id).map(|run| run.status.clone())
    }

    /// Stops the run of a session, also a model, a tool or a question that it waits for; whether there was one.
    pub fn cancel(&self, session_id: &str) -> bool {
        let Some(cancel) = self.runs().get(session_id).map(|run| run.cancel.clone()) else { return false };
        cancel.cancel();
        approval::reject_session(session_id);
        true
    }

    /// Before the window closes.
    pub fn cancel_all(&self) {
        let sessions: Vec<String> = self.runs().keys().cloned().collect();
        for session_id in sessions {
            self.cancel(&session_id);
        }
    }

    /// Works until the goal is reached, the run is stopped, or it is of no more use.
    pub async fn run(&self, run: Run<'_>) -> Result<AutonomousOutcome> {
        let outcome = self.iterate(&run).await?;
        if let Some(hooks) = run.hooks.filter(|hooks| hooks.has(HookEvent::Stop)) {
            hooks.run(HookEvent::Stop, HookInput { result: Some(outcome.final_result.clone()), ..Default::default() }).await;
        }
        Ok(outcome)
    }

    /// Registers the run. It is over when the result is dropped.
    fn begin<'a>(&'a self, run: &Run<'a>, max_iterations: u32) -> Result<Ending<'a>> {
        let cancel = run.cancel.clone();
        let status = AutonomousStatus {
            session_id: run.session_id.into(),
            goal: run.goal.into(),
            max_iterations,
            running: true,
            started_at: clock::now_iso(),
            ..Default::default()
        };
        let mut runs = self.runs();
        if runs.contains_key(run.session_id) {
            bail!("Autonomous loop already running for session {}", run.session_id);
        }
        runs.insert(run.session_id.into(), Active { cancel: cancel.clone(), status });
        Ok(Ending { runs: self, session_id: run.session_id, host: run.host, upkeep: run.upkeep, cancel, outcome: None })
    }

    async fn iterate(&self, run: &Run<'_>) -> Result<AutonomousOutcome> {
        let limit = run.max_iterations.unwrap_or(run.options.memory.autonomous_max_iterations as u32);
        let ending = self.begin(run, limit)?;
        let cancel = ending.cancel.clone();
        ending.tell(AutonomousEvent::Started { goal: run.goal.into(), max_iterations: limit }, json!({ "max_iterations": limit }));
        let user_goal = match cancel.run_until_cancelled(submit(run.goal, run.hooks)).await {
            Some(Ok(goal)) => goal,
            stopped => {
                let final_result = stopped.and_then(Result::err).map(|reason| format!("Blocked by hook: {reason}"));
                let outcome = AutonomousOutcome { cancelled: final_result.is_none(), final_result: final_result.unwrap_or_default(), ..Default::default() };
                ending.finish(outcome.clone());
                return Ok(outcome);
            }
        };
        let user_goal = user_goal.as_str();
        run.host.set_goal(user_goal);

        let mut tools = run.tools.clone();
        for tools in [&mut tools.active, &mut tools.deferred] {
            // The answer would be a turn of its own, and the run cannot wait for it.
            tools.retain(|tool| tool.name() != ASK_USER);
        }
        let tools = LoopTools::from(tools);
        let mut step = Step { run, tools: &tools, cancel: &cancel, user_goal, goal: js::trim(user_goal).to_string(), limit, iteration: 0, results: Vec::new() };
        let mut outcome = AutonomousOutcome::default();
        let mut fruitless = 0;
        while step.iteration < if limit > 0 { limit } else { MAX_ITERATIONS } {
            if cancel.is_cancelled() {
                outcome.cancelled = true;
                break;
            }
            step.iteration += 1;
            outcome.iterations = step.iteration;
            ending.update(|status| status.iteration = step.iteration);
            run.host.show(AutonomousEvent::Iteration { iteration: step.iteration, max_iterations: limit });

            let prepared = cancel.run_until_cancelled(run.host.prepare(user_goal, &step.goal)).await;
            let (llm, context) = match prepared.filter(|_| !cancel.is_cancelled()) {
                None => {
                    outcome.cancelled = true;
                    break;
                }
                Some(Ok(Prepared::Ready { llm, context })) => (llm, context),
                Some(Ok(Prepared::Refused(reason))) => {
                    (outcome.final_result, outcome.success) = (reason, false);
                    break;
                }
                Some(Err(error)) => {
                    ending.finish(AutonomousOutcome { success: false, final_result: format!("{error:#}"), ..outcome });
                    return Err(error);
                }
            };
            let done = step.take(llm, &context).await;
            outcome.checkpoints_created += u32::from(done.has_checkpoint);
            if done.ended == Ended::Cancelled || cancel.is_cancelled() {
                outcome.cancelled = true;
                break;
            }
            let is_new = outcome.final_result != done.result;
            outcome.final_result.clone_from(&done.result);
            outcome.success = !matches!(done.ended, Ended::Failed | Ended::Stopped);
            if done.ended != Ended::Failed {
                // What went wrong is nothing to remember.
                let learned = cancel.run_until_cancelled(run.host.learn(user_goal, &done.result)).await;
                if let Some(Err(error)) = learned {
                    LOG.warn(format!("Memory did not learn from an iteration: {error:#}"));
                }
                outcome.checkpoints_created += u32::from(ending.count_change());
            }
            ending.update(|status| {
                status.last_result = Some(done.result.clone());
                status.checkpoints_created = outcome.checkpoints_created;
            });
            if done.ended == Ended::Reached {
                break;
            }
            if let Some(next) = done.next_goal {
                run.host.set_goal(&next);
                ending.update(|status| status.goal.clone_from(&next));
                step.goal = next;
            }
            step.results.push(done.result);

            let went_on = !matches!(done.ended, Ended::Failed | Ended::Stopped) && (done.used_tools || is_new);
            fruitless = if went_on { 0 } else { fruitless + 1 };
            if fruitless == MAX_FRUITLESS {
                (outcome.success, outcome.final_result) = (false, stopped(&outcome.final_result, &format!("no progress in {MAX_FRUITLESS} iterations")));
                break;
            }
            if limit == 0 && step.iteration == MAX_ITERATIONS {
                (outcome.success, outcome.final_result) = (false, stopped(&outcome.final_result, &format!("{MAX_ITERATIONS} iterations")));
            }
        }
        outcome.success &= !outcome.cancelled;
        ending.finish(outcome.clone());
        Ok(outcome)
    }
}

/// The goal with what the hooks add to it. An error is the reason why the run may not start.
async fn submit(goal: &str, hooks: Option<&Hooks>) -> Result<String, String> {
    let Some(hooks) = hooks.filter(|hooks| hooks.has(HookEvent::UserPromptSubmit)) else { return Ok(goal.into()) };
    let submitted = hooks.run(HookEvent::UserPromptSubmit, HookInput { prompt: Some(goal.into()), ..Default::default() }).await;
    match submitted.denied {
        Some(denied) => Err(denied.reason),
        None if submitted.additional_context.is_empty() => Ok(goal.into()),
        None => Ok(format!("{goal}\n\n<hook_context>\n{}\n</hook_context>", submitted.additional_context.join("\n"))),
    }
}

/// Says after a result why there will be no other.
fn stopped(result: &str, why: &str) -> String {
    format!("{result}\n\n[GOAL_PARTIAL] Stopped: {why}.")
}

/// Takes the run off the list and tells everybody that it is over, also when it is dropped halfway.
struct Ending<'a> {
    runs: &'a Autonomous,
    session_id: &'a str,
    host: &'a dyn AutonomousHost,
    upkeep: Option<&'a Upkeep>,
    cancel: CancellationToken,
    outcome: Option<AutonomousOutcome>,
}

impl Ending<'_> {
    fn update(&self, change: impl FnOnce(&mut AutonomousStatus)) {
        if let Some(run) = self.runs.runs().get_mut(self.session_id) {
            change(&mut run.status);
        }
    }

    /// `audited` goes to the audit log of memory, which never holds what was said or done.
    fn tell(&self, event: AutonomousEvent, mut audited: serde_json::Value) {
        let name = match event {
            AutonomousEvent::Started { .. } => "autonomous:started",
            AutonomousEvent::Completed { .. } => "autonomous:completed",
            _ => "autonomous:cancelled",
        };
        self.host.show(event);
        audited["session_id"] = self.session_id.into();
        if let Some(Err(error)) = self.upkeep.map(|upkeep| upkeep.audit(name, &audited)) {
            LOG.warn(format!("{name} is not in the audit log: {error:#}"));
        }
    }

    /// Whether memory took a checkpoint of itself.
    fn count_change(&self) -> bool {
        match self.upkeep.map(Upkeep::record_change) {
            Some(Ok(checkpoint)) => checkpoint.is_some(),
            Some(Err(error)) => {
                LOG.warn(format!("No checkpoint of memory: {error:#}"));
                false
            }
            None => false,
        }
    }

    fn finish(mut self, outcome: AutonomousOutcome) {
        self.outcome = Some(outcome);
    }
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        // What still runs for it, such as a command, ends too.
        self.cancel.cancel();
        let iteration = self.runs.runs().remove(self.session_id).map_or(0, |run| run.status.iteration);
        match self.outcome.take().filter(|outcome| !outcome.cancelled) {
            Some(AutonomousOutcome { iterations, final_result, success, .. }) => {
                let shown = js::truncate(&final_result, RESULT_IN_EVENT).to_string();
                self.tell(AutonomousEvent::Completed { iterations, final_result: shown }, json!({ "iterations": iterations, "success": success }));
            }
            None => self.tell(AutonomousEvent::Cancelled { iteration }, json!({ "iteration": iteration })),
        }
    }
}

#[cfg(test)]
mod tests;
