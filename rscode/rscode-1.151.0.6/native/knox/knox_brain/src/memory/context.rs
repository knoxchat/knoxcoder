// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The memory block of a prompt, and the phases of memory one by one (`manager/context.ts`).

use super::events::News;
use super::{Inner, LOG, Memory};
use crate::credit::Settled;
use crate::extraction::{Extracted, Turn as Parts};
use crate::pipeline::after::{self, Said};
use crate::pipeline::attention;
use crate::pipeline::before::{self, Before, FileHits, Request, Tools};
use crate::pipeline::phases::{self, Phase};
use crate::pipeline::session::Session;
use crate::recipes::surface::Coverage;
use crate::retrieval::context::{self as blocks, BuildContext, BuiltContext, Source};
use crate::retrieval::query;
use crate::retrieval::sections::Sections;
use crate::routing;
use crate::sleep::{self, Slept, Trigger};
use crate::store::Db;
use crate::text::sanitize;
use crate::text::words::Intent;
use crate::thompson::Seeded;
use crate::window::{self, MemoryWindow};
use anyhow::{Result, anyhow};
use knox_types::protocol::brain::BrainPhase;
use knox_types::{CancellationToken, Llm};
use knox_util::js;
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A [`Request`] that can go to another thread.
#[derive(Clone, Default)]
pub struct ContextRequest {
    pub message: String,
    pub session_id: Option<String>,
    pub goal: String,
    /// See [`Request::standing`]; the block of a prompt for a model has it.
    pub standing: bool,
    /// See [`Request::ephemeral`].
    pub ephemeral: bool,
    pub max_tokens: Option<u64>,
    pub turn_id: String,
    pub user_corrected: bool,
    /// The model that the prompt is for.
    pub llm: Option<Arc<dyn Llm>>,
    /// The window to plan for, else that of `llm`, else the one that the last model had.
    pub window: Option<MemoryWindow>,
    pub system_tokens: u64,
    pub goal_tokens: Option<u64>,
    pub recent_tokens: u64,
}

impl ContextRequest {
    fn session(&self) -> Option<&str> {
        self.session_id.as_deref().map(js::trim).filter(|id| !id.is_empty())
    }

    fn request(&self) -> Request<'_> {
        Request {
            session_id: self.session(),
            goal: &self.goal,
            standing: self.standing,
            ephemeral: self.ephemeral,
            max_tokens: window::sanitize_override(self.max_tokens),
            turn_id: &self.turn_id,
            user_corrected: self.user_corrected,
            window: self.window.clone(),
            llm: self.llm.as_deref(),
            system_tokens: self.system_tokens,
            goal_tokens: self.goal_tokens,
            recent_tokens: self.recent_tokens,
            ..Request::new(&self.message)
        }
    }
}

/// What a caller got that does not wait for ever.
#[derive(Clone, Debug, Default)]
pub struct TimedContext {
    /// `None`: the prompt goes without memory.
    pub built: Option<BuiltContext>,
    pub timed_out: bool,
}

/// Who came first, the block or the end of the wait. Only what the model is shown may count as shown (FIX-06).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Delivery {
    #[default]
    Awaited,
    Done,
    GivenUp,
}

/// A run of the pipeline for the tool and the Memory page (`runPipeline`). `mode` is `pre_turn`, `post_turn`, `full_cycle` or a phase.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct PipelineCall {
    pub mode: String,
    pub message: String,
    pub session_id: Option<String>,
    pub role: String,
    pub goal: String,
    pub max_tokens: Option<u64>,
    pub turn_content: String,
    pub user_message: String,
    pub assistant_message: String,
    pub tool_summary: String,
    pub turn_id: String,
    pub turn_succeeded: Option<bool>,
    pub user_corrected: bool,
    pub recipe_hint: String,
}

impl PipelineCall {
    fn session(&self) -> Option<&str> {
        self.session_id.as_deref().map(js::trim).filter(|id| !id.is_empty())
    }

    fn said(&self) -> Said<'_> {
        let parts = Parts { user: &self.user_message, assistant: &self.assistant_message, tools: &self.tool_summary };
        Said { text: &self.turn_content, role: &self.role, parts }
    }
}

/// `PipelineResult`.
#[derive(Clone, Debug, Default)]
pub struct PipelineRun {
    pub phases: Vec<Phase>,
    pub context: Option<BuiltContext>,
    pub extracted: Option<Extracted>,
    pub attribution: Option<Settled>,
}

impl Memory {
    /// The memory block for the next call of a model (`buildContextDetailed`), empty while memory is off. It is what the answer of the
    /// conversation is settled against, unless the request is ephemeral.
    pub fn build_context(&self, request: &ContextRequest) -> Result<BuiltContext> {
        if !self.is_enabled() {
            return Ok(BuiltContext::default());
        }
        Ok(self.inner.build(request, &Mutex::default())?.built)
    }

    /// [`Self::build_context`] on a blocking thread, for at most `memory_build_timeout_ms` and until `cancel`. A block that comes too
    /// late is thrown away and nothing of it counts as shown.
    pub async fn build_context_in_time(&self, request: ContextRequest, cancel: &CancellationToken) -> TimedContext {
        if !self.is_enabled() {
            return TimedContext::default();
        }
        let delivery = Arc::new(Mutex::new(Delivery::default()));
        let (inner, for_build, id) = (self.inner.clone(), delivery.clone(), request.session().map(str::to_owned));
        let is_noted = !request.ephemeral;
        let mut work = tokio::task::spawn_blocking(move || inner.build(&request, &for_build));
        let limit = Duration::from_secs_f64((self.inner.brain.config().memory_build_timeout_ms / 1000.0).clamp(0.0, 1e6));
        let is_late = tokio::select! {
            biased;
            done = &mut work => return finished(done),
            () = cancel.cancelled() => false,
            () = tokio::time::sleep(limit) => true,
        };
        let done_meanwhile = {
            let mut delivery = delivery.lock();
            if *delivery == Delivery::Awaited {
                *delivery = Delivery::GivenUp;
            }
            *delivery == Delivery::Done
        };
        if done_meanwhile && is_late {
            return finished(work.await);
        }
        if done_meanwhile && is_noted {
            self.inner.prompts.lock().discard(id.as_deref());
        }
        TimedContext { built: None, timed_out: is_late }
    }

    /// The context for a message without the phases of a turn, for the `build_context` action of the tool. Without a message it is about
    /// the conversation.
    pub(super) fn plain_context(
        &self,
        message: Option<&str>,
        session_id: Option<&str>,
        max_tokens: Option<u64>,
        limit_to: BuildOptions<'_>,
    ) -> Result<BuiltContext> {
        let window = self.inner.window();
        let input = BuildContext {
            session_id,
            window: window.clone(),
            max_tokens: window::sanitize_override(max_tokens),
            goal: limit_to.goal,
            graph: limit_to.graph,
            procedures: if limit_to.procedures { Source::Search } else { Source::Off },
            patterns: if limit_to.patterns { Source::Search } else { Source::Off },
            mode: limit_to.mode,
            ..BuildContext::new(message.unwrap_or("session context overview"))
        };
        self.inner.brain.build_context(&input, None)
    }

    /// Runs the pipeline or one phase of it.
    pub async fn run_pipeline(&self, call: &PipelineCall) -> Result<PipelineRun> {
        let id = call.session();
        match call.mode.as_str() {
            "pre_turn" => {
                let before = self.before_turn(call).await?;
                Ok(PipelineRun { phases: before.phases, context: Some(before.built), ..PipelineRun::default() })
            }
            "post_turn" => {
                if let Some(id) = id {
                    self.sleeper().note_activity(id);
                }
                let (inner, call) = (self.inner.clone(), call.clone());
                tokio::task::spawn_blocking(move || inner.telling(|news| inner.after_turn(&call.turn(), &call.said(), None, news))).await?
            }
            "full_cycle" => self.full_cycle(call).await,
            mode => {
                let phase: BrainPhase = serde_json::from_value(json!(mode)).map_err(|_| anyhow!("{mode}: unknown phase"))?;
                Ok(PipelineRun { phases: vec![self.phase(phase, call).await?], ..PipelineRun::default() })
            }
        }
    }

    async fn before_turn(&self, call: &PipelineCall) -> Result<Before> {
        let request = ContextRequest {
            message: call.message.clone(),
            session_id: call.session_id.clone(),
            goal: call.goal.clone(),
            max_tokens: call.max_tokens,
            turn_id: call.turn_id.clone(),
            user_corrected: call.user_corrected,
            ..ContextRequest::default()
        };
        let inner = self.inner.clone();
        tokio::task::spawn_blocking(move || inner.build(&request, &Mutex::default())).await?
    }

    /// All phases in one go (`runFullCycle`), to look at them.
    async fn full_cycle(&self, call: &PipelineCall) -> Result<PipelineRun> {
        let before = self.before_turn(call).await?;
        let mut run = PipelineRun { phases: before.phases, context: Some(before.built), extracted: Some(Extracted::default()), attribution: None };
        match call.session().filter(|_| !call.turn_content.is_empty()) {
            Some(id) => {
                let (phases, learned) = self.inner.learn(Some(id), &call.said())?;
                run.phases.extend(phases);
                run.extracted = Some(learned);
            }
            None => run.phases.extend([BrainPhase::Consolidation, BrainPhase::LongTermStorage].map(|phase| Phase::skipped(phase, "skipped (no turn content)"))),
        }
        run.phases.push(self.phase(BrainPhase::SleepConsolidation, call).await?);
        phases::log_cycle(&*self.inner.db()?, "full_cycle", &run.phases, call.session(), &self.inner.brain.cycle());
        run.attribution = Some(self.inner.settle(&call.turn())?);
        Ok(run)
    }

    async fn phase(&self, phase: BrainPhase, call: &PipelineCall) -> Result<Phase> {
        if phase != BrainPhase::SleepConsolidation {
            return self.inner.one_phase(phase, call);
        }
        self.inner.progress.lock().begin(phase);
        let start = Instant::now();
        let slept = sleep::run(&self.inner.ask(), &*self.inner, Trigger::Manual, None).await;
        let done = Phase::run(phase, || match slept? {
            Slept::Done(cycle) => Ok((format!("promoted {}, pruned {}", cycle.promoted, cycle.pruned), None)),
            Slept::Busy => Ok(("skipped (memory sleeps already)".into(), None)),
            Slept::Cancelled => Ok(("cancelled".into(), None)),
        });
        let done = Phase { duration_ms: start.elapsed().as_millis() as u64, ..done };
        self.inner.note_phases(&*self.inner.db()?, std::slice::from_ref(&done), call.session(), None);
        Ok(done)
    }
}

/// What a caller of the plain context may leave out.
#[derive(Clone, Copy)]
pub(super) struct BuildOptions<'a> {
    pub goal: &'a str,
    pub graph: bool,
    pub procedures: bool,
    pub patterns: bool,
    pub mode: Option<crate::types::MemoryMode>,
}

/// Memory is never in the way of a turn: without a block the prompt goes on as it is.
fn finished(done: Result<Result<Before>, tokio::task::JoinError>) -> TimedContext {
    let built = done.map_err(Into::into).and_then(|built| built).inspect_err(|error| LOG.warn(format_args!("the prompt has no memory: {error:#}")));
    TimedContext { built: built.ok().map(|before| before.built), timed_out: false }
}

impl Inner {
    /// The phases before a call of the model (`runPreTurn`), with what belongs to them outside of the conversation.
    fn build(&self, request: &ContextRequest, delivery: &Mutex<Delivery>) -> Result<Before> {
        let start = Instant::now();
        let id = request.session();
        let llm = request.llm.as_deref();
        let of_model = llm.map(MemoryWindow::of);
        if let Some(window) = of_model.clone().filter(|_| !request.ephemeral) {
            self.brain.set_window(window);
        }
        let window = request.window.clone().or(of_model).unwrap_or_else(|| self.window());
        let (config, active) = (self.brain.config(), self.active());
        let folder = FileHits::folder(&*self.db()?, id)?;
        let limit = Duration::from_secs_f64((config.ripgrep_timeout_ms / 1000.0).clamp(0.0, 60.0));
        let search = |folder| FileHits::search(folder, &request.message, |folder, needles| self.host.search_files(folder, needles, limit));
        let files = folder.map(search).unwrap_or_default();
        let reroute = |needed| routing::larger_window(&config, window.w, needed, &|model| self.host.window_of(model));
        let tools = Tools { window: window.clone(), reroute: &reroute, active: &active, files: &files, beam: &self.beam };
        let run = |session: &mut Session| {
            let db = self.db()?;
            let before = before::run(&db, session, &request.request(), &tools, &mut Seeded::random())?;
            self.note_phases(&db, &before.phases, id, Some("pre_turn"));
            phases::log_cycle(&db, "pre_turn", &before.phases, id, &self.brain.cycle());
            anyhow::Ok(before)
        };
        let before = match id {
            Some(id) if request.ephemeral => run(&mut self.copy_of_session(id)?)?,
            Some(id) => self.with_session(id, run)??,
            None => run(&mut Session::new(&config, window.w))?,
        };
        let built = &before.built;
        self.brain.note_budget(built.budget.clone(), id)?;
        if built.tokens_saved > 0 {
            self.usage.lock().saved(built.tokens_saved);
            self.care.saved(built.tokens_saved);
        }
        {
            let mut delivery = delivery.lock();
            if *delivery == Delivery::GivenUp {
                return Ok(before);
            }
            *delivery = Delivery::Done;
            if !request.ephemeral {
                self.prompts.lock().note(id, &request.turn_id, &built.items);
            }
        }
        if let Some(id) = id.filter(|_| !request.ephemeral) {
            self.finished.lock().begin(id);
        }
        if !built.context.is_empty() {
            let tokens = window::count_tokens(&built.context, llm, config.tokenizer_margin);
            self.usage.lock().built(tokens, built.w);
            self.care.built(tokens, built.w, start.elapsed());
        }
        Ok(before)
    }

    /// Writes phases into the audit log and counts them.
    fn note_phases(&self, db: &Db, phases: &[Phase], id: Option<&str>, cycle: Option<&str>) {
        for phase in phases {
            phase.log(db, id, cycle);
            self.progress.lock().finish(phase.phase);
        }
    }

    /// φ₄ and φ₅.
    fn learn(&self, id: Option<&str>, said: &Said<'_>) -> Result<(Vec<Phase>, Extracted)> {
        let run = |session: &mut Session, id: &str| {
            let db = self.db()?;
            let (phases, learned) = after::run(&db, session, id, said);
            self.note_phases(&db, &phases, Some(id), None);
            anyhow::Ok((phases, learned))
        };
        match id {
            Some(id) => self.with_session(id, |session| run(session, id))?,
            None => {
                let phases = [BrainPhase::Consolidation, BrainPhase::LongTermStorage].map(|phase| Phase::skipped(phase, "skipped (no session)"));
                self.note_phases(&*self.db()?, &phases, None, None);
                Ok((phases.into(), Extracted::default()))
            }
        }
    }

    /// The phases after an answer (`runPostTurn`). `settled` when the turn is attributed already.
    pub(super) fn after_turn(
        self: &Arc<Self>,
        turn: &crate::post_turn::Turn<'_>,
        said: &Said<'_>,
        settled: Option<Settled>,
        news: &mut News,
    ) -> Result<PipelineRun> {
        let settled = match settled {
            Some(settled) => settled,
            None => {
                let settled = self.settle(turn)?;
                self.plan_probe(turn, &settled);
                settled
            }
        };
        let id = Some(turn.session_id).filter(|id| !id.is_empty());
        let mut run = PipelineRun { extracted: Some(Extracted::default()), attribution: Some(settled), ..PipelineRun::default() };
        let config = self.brain.config();
        if !config.enable_knowledge_extraction && !config.auto_extract_enabled {
            return Ok(run);
        }
        let (phases, learned) = self.learn(id, said)?;
        let db = self.db()?;
        after::learn_from_turn(&db, said, learned)?;
        phases::log_cycle(&db, "post_turn", &phases, id, &self.brain.cycle());
        news.changed();
        run.phases = phases;
        run.extracted = Some(learned);
        Ok(run)
    }

    /// One phase by itself (`runPhase`), but for the sleep. It works on the conversation like a turn does.
    fn one_phase(&self, phase: BrainPhase, call: &PipelineCall) -> Result<Phase> {
        self.progress.lock().begin(phase);
        let (id, config) = (call.session(), self.brain.config());
        let message = &*call.message;
        let work = |session: &mut Session| {
            let db = self.db()?;
            let start = Instant::now();
            let done = match phase {
                BrainPhase::SensoryInput => {
                    if id.is_some() {
                        session.turn_begins(message, &config);
                    }
                    Phase::new(phase, start, "input accepted")
                }
                BrainPhase::Encoding => {
                    let threats = sanitize::scan(message).threats.len();
                    Phase::new(phase, start, if threats == 0 { "encoded".into() } else { format!("sanitized ({threats} threats)") })
                }
                BrainPhase::WorkingMemory => {
                    session.memory.end_call();
                    let query = query::resolve(&db, message, id, &[])?;
                    attention::focus(&mut session.memory, message, &query, &config);
                    let weight = attention::weigh(message, if call.role.is_empty() { "user" } else { &call.role });
                    attention::hold(&mut session.memory, message, &weight);
                    session.goal.plan(message, &call.goal, query.intent == Intent::NewTask);
                    before::working_memory(start, &weight, query.intent)
                }
                BrainPhase::Consolidation => after::consolidate(&db, session, id, &call.said()).0,
                BrainPhase::LongTermStorage => after::store(&db, id, &call.said(), Extracted::default()),
                BrainPhase::Retrieval => Phase::run(phase, || {
                    let input = BuildContext { session_id: id, window: self.window(), ..BuildContext::new(message) };
                    let query = query::resolve(&db, message, id, &[])?;
                    Ok((format!("{} fusion hits", blocks::search_turn(&db, &input, &query, &[], None)?.hits.len()), None))
                }),
                BrainPhase::OutputGeneration => self.output(&db, session, call, start)?,
                // It is async and has a place of its own.
                BrainPhase::SleepConsolidation => Phase::skipped(phase, "skipped"),
            };
            self.note_phases(&db, std::slice::from_ref(&done), id, None);
            anyhow::Ok(done)
        };
        match id {
            Some(id) => self.with_session(id, work)?,
            None => work(&mut Session::new(&config, self.window().w)),
        }
    }

    fn output(&self, db: &Db, session: &mut Session, call: &PipelineCall, start: Instant) -> Result<Phase> {
        let (id, config, message) = (call.session(), db.config(), &*call.message);
        let recipes = Coverage::load(db)?;
        let is_recipe = |text: &str| recipes.owns(text);
        let mode = config.mode_settings(config.memory_mode);
        let sections = Sections::new(db, message, None);
        let learns = config.learning_enabled;
        let procedures = if mode.include_procedures && learns { sections.procedures(&is_recipe)? } else { Vec::new() };
        let patterns = if mode.include_patterns && learns { sections.patterns(&is_recipe)? } else { Vec::new() };
        let offered = procedures.len() + patterns.len();
        let goal = session.goal.or(&call.goal);
        let input = BuildContext {
            session_id: id,
            window: self.window(),
            max_tokens: window::sanitize_override(call.max_tokens),
            goal: &goal,
            procedures: Source::Given(&procedures),
            patterns: Source::Given(&patterns),
            is_recipe: &is_recipe,
            ..BuildContext::new(message)
        };
        let built = blocks::build(db, &input, None)?;
        attention::look_at_shown(&mut session.memory, &built.items, &config);
        self.prompts.lock().note(id, &call.turn_id, &built.items);
        let details = json!({ "retrieval_query": message, "item_count": built.items.len(), "procedural_hits": offered });
        Ok(Phase::new(BrainPhase::OutputGeneration, start, format!("{} items, B_g={offered}", built.items.len())).with(details))
    }
}

impl PipelineCall {
    fn turn(&self) -> crate::post_turn::Turn<'_> {
        crate::post_turn::Turn {
            session_id: self.session().unwrap_or_default(),
            user_message: if self.user_message.is_empty() { &self.message } else { &self.user_message },
            assistant_message: if self.assistant_message.is_empty() { &self.turn_content } else { &self.assistant_message },
            tool_summary: &self.tool_summary,
            turn_id: Some(&*self.turn_id).filter(|id| !id.is_empty()),
            succeeded: self.turn_succeeded,
            user_corrected: self.user_corrected.then_some(true),
            recipe_hint: Some(&*self.recipe_hint).filter(|hint| !hint.is_empty()),
            ..crate::post_turn::Turn::default()
        }
    }
}
