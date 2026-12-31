// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The block of memory for the next call of the model (`runPreTurn`): S → T → A → P → H → B_g → B_s.

use super::attention::{self, Weight};
use super::phases::Phase;
use super::session::Session;
use crate::credit;
use crate::recipes::surface::Coverage;
use crate::retrieval::context::{self, BuildContext, BuiltContext, Source};
use crate::retrieval::fusion::{Found, FusionHit};
use crate::retrieval::item::InjectedMemoryItem;
use crate::retrieval::query::{self, HeldText};
use crate::retrieval::ripgrep::{Needle, Workspace, workspace_needles};
use crate::retrieval::sections::Sections;
use crate::retrieval::tasks;
use crate::retrieval::tree::{self, BeamCapacity};
use crate::store::{Db, LOG, sessions};
use crate::text::sanitize;
use crate::text::words::Intent;
use crate::thompson::Rng;
use crate::types::{MemoryRef, MemoryScope};
use crate::window::MemoryWindow;
use anyhow::Result;
use indexmap::IndexMap;
use knox_types::Llm;
use knox_types::protocol::brain::BrainPhase;
use knox_util::js;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashSet;
use std::time::Instant;

/// What the caller knows about the call (`PipelineInput`). [`Request::new`] has the defaults.
#[derive(Clone)]
pub struct Request<'a> {
    pub message: &'a str,
    pub session_id: Option<&'a str>,
    pub role: &'a str,
    /// The goal that the caller names; else the conversation has one.
    pub goal: &'a str,
    /// NEW-09: this is a prompt for a model, which has the standing preferences.
    pub standing: bool,
    /// The prompt of a child agent or a search. It changes nothing in the conversation (FIX-07).
    pub ephemeral: bool,
    /// A tighter limit for memory.
    pub max_tokens: Option<u64>,
    /// Made up when empty.
    pub turn_id: &'a str,
    /// The user said that the last answer was wrong.
    pub user_corrected: bool,
    /// What to search for instead of the message.
    pub query: Option<&'a str>,
    /// Of the model that is called; else that of memory's own model.
    pub window: Option<MemoryWindow>,
    pub llm: Option<&'a dyn Llm>,
    /// What the call already has, in tokens.
    pub system_tokens: u64,
    pub goal_tokens: Option<u64>,
    pub recent_tokens: u64,
}

impl<'a> Request<'a> {
    pub fn new(message: &'a str) -> Self {
        Self {
            message,
            session_id: None,
            role: "user",
            goal: "",
            standing: false,
            ephemeral: false,
            max_tokens: None,
            turn_id: "",
            user_corrected: false,
            query: None,
            window: None,
            llm: None,
            system_tokens: 0,
            goal_tokens: None,
            recent_tokens: 0,
        }
    }
}

/// What a turn needs beside the database and its conversation.
pub struct Tools<'a> {
    pub window: MemoryWindow,
    pub reroute: &'a dyn Fn(u64) -> Option<MemoryWindow>,
    /// The memories in the scratchpads of all conversations.
    pub active: &'a HashSet<MemoryRef>,
    pub files: &'a FileHits,
    pub beam: &'a Mutex<BeamCapacity>,
}

/// Lines of the project's files that match the names of a message. They are searched before the database is held.
#[derive(Clone, Debug, Default)]
pub struct FileHits {
    folder: String,
    found: Vec<(Needle, String)>,
}

impl FileHits {
    /// The folder to search, if this memory is one of a project.
    pub fn folder(db: &Db, session_id: Option<&str>) -> Result<Option<String>> {
        let Some(id) = session_id.filter(|_| db.config().memory_scope == MemoryScope::Project) else { return Ok(None) };
        Ok(sessions::get(db, id)?.map(|session| session.workspace_directory).filter(|folder| !js::trim(folder).is_empty()))
    }

    /// `search` gives the output for each needle, in their order.
    pub fn search(folder: String, message: &str, search: impl FnOnce(&str, &[Needle]) -> Vec<String>) -> Self {
        let needles = workspace_needles(message);
        let outputs = if needles.is_empty() { Vec::new() } else { search(&folder, &needles) };
        Self { folder, found: needles.into_iter().zip(outputs).collect() }
    }

    fn output(&self, needle: &Needle) -> String {
        self.found.iter().find(|(of, _)| of == needle).map(|(_, output)| output.clone()).unwrap_or_default()
    }
}

/// What came of it.
#[derive(Clone, Debug)]
pub struct Before {
    pub phases: Vec<Phase>,
    pub built: BuiltContext,
    /// The message without what is hidden in it.
    pub message: String,
    pub goal: String,
    pub weight: Weight,
    /// What the search found.
    pub hits: usize,
    /// Procedures and patterns that were offered.
    pub procedures: usize,
}

pub fn run(db: &Db, session: &mut Session, request: &Request<'_>, tools: &Tools<'_>, rng: &mut dyn Rng) -> Result<Before> {
    let config = db.config();
    let session_id = request.session_id.map(js::trim).filter(|id| !id.is_empty());
    let mut phases = Vec::new();

    // S
    let start = Instant::now();
    if session_id.is_some() {
        session.turn_begins(request.message, &config);
    }
    phases.push(Phase::new(BrainPhase::SensoryInput, start, "input accepted"));
    let start = Instant::now();
    let scan = sanitize::scan(request.message);
    let encoded = if scan.is_safe() { "encoded".into() } else { format!("sanitized ({} threats)", scan.threats.len()) };
    let message = scan.cleaned;
    phases.push(Phase::new(BrainPhase::Encoding, start, encoded));

    // A child's prompt is not the next message of the user.
    if !request.ephemeral
        && let Err(error) = credit::settle_previous(db, session_id, &message, request.user_corrected, "", tools.active)
    {
        LOG.warn(format_args!("the turn before was not settled: {error:#}"));
    }

    // T, A, P
    let start = Instant::now();
    session.memory.end_call();
    let query = match request.query {
        Some(query) => query::given(&message, query),
        None => {
            let items = session.memory.items();
            let held: Vec<HeldText<'_>> =
                items.iter().map(|item| HeldText { content: &item.content, source: item.source.as_str(), added_at: item.added_at }).collect();
            query::resolve(db, &message, session_id, &held)?
        }
    };
    if let Some(id) = session_id.filter(|_| !request.ephemeral)
        && let Err(error) = open_task(db, session, id, &message, query.intent)
    {
        LOG.warn(format_args!("the turn has no task: {error:#}"));
    }
    attention::focus(&mut session.memory, &message, &query, &config);
    let weight = attention::weigh(&message, request.role);
    attention::hold(&mut session.memory, &message, &weight);
    session.goal.note_weight(&message, &weight);
    session.goal.plan(&message, request.goal, query.intent == Intent::NewTask);
    phases.push(working_memory(start, &weight, query.intent));

    // H
    let start = Instant::now();
    let goal = session.goal.or(request.goal);
    let search_files = |_: &str, needle: &Needle| tools.files.output(needle);
    let mode = config.mode_settings(config.memory_mode);
    let input = BuildContext {
        session_id,
        window: tools.window.clone(),
        llm: request.llm,
        system_tokens: request.system_tokens,
        goal_tokens: request.goal_tokens,
        recent_tokens: request.recent_tokens,
        max_tokens: request.max_tokens,
        goal: &goal,
        standing: request.standing,
        workspace: (!tools.files.folder.is_empty()).then_some(Workspace { folder: &tools.files.folder, search: &search_files }),
        reroute: Some(tools.reroute),
        ..BuildContext::new(&message)
    };
    let mut found = context::search_turn(db, &input, &query, &[], Some(&mut *rng))?;
    let leaves = found.from_tree();
    let is_over = leaves > tree::beam_width(db);
    let share = {
        let mut beam = tools.beam.lock();
        beam.record(is_over);
        beam.share()
    };
    session.goal.note_hits(&found.hits);
    let mut hops = 1;
    if is_over {
        let from_tree = found.hits.iter().filter(|hit| hit.ranks.tree.is_some() || hit.strengths.tree > 0.0);
        let more = session.goal.plan_second_search(from_tree.map(title));
        if !more.is_empty() {
            let second = context::search_turn(db, &input, &query, &more, Some(&mut *rng))?;
            session.goal.note_hits(&second.hits);
            found = merge(found, second);
            hops = 2;
        }
    }
    (found.report.hops, found.report.gw_over_beam) = (hops, is_over);
    phases.push(Phase::new(BrainPhase::Retrieval, start, format!("{} fusion hits", found.hits.len())).with(json!({
        "retrieval_query": query.text,
        "hit_count": found.hits.len(),
        "hops": hops,
        "gw_over_beam": is_over,
        "tree_routed": leaves,
        "beam_capacity_share": share,
        "channel_costs": found.report.channels,
    })));

    // B_g, before B_s
    let recipes = Coverage::load(db)?;
    let is_recipe = |text: &str| recipes.owns(text);
    let sections = Sections::new(db, &query.text, request.llm);
    let procedures = if mode.include_procedures && config.learning_enabled { sections.procedures(&is_recipe)? } else { Vec::new() };
    let patterns = if mode.include_patterns && config.learning_enabled { sections.patterns(&is_recipe)? } else { Vec::new() };
    let offered = procedures.len() + patterns.len();

    // B_s
    let start = Instant::now();
    let built = {
        let memory = RefCell::new(&mut session.memory);
        let scratchpad = |query: &str| memory.borrow_mut().context(query, &config);
        let input = BuildContext {
            query: Some(&query.text),
            found: Some(&found),
            procedures: Source::Given(&procedures),
            patterns: Source::Given(&patterns),
            working_memory: Some(&scratchpad),
            is_recipe: &is_recipe,
            ..input
        };
        context::build(db, &input, Some(rng))?
    };
    attention::look_at_shown(&mut session.memory, &built.items, &config);
    phases.push(Phase::new(BrainPhase::OutputGeneration, start, format!("{} items, B_g={offered}", built.items.len())).with(json!({
        "retrieval_query": query.text,
        "item_count": built.items.len(),
        "procedural_hits": offered,
        "recent_overflow": built.recent_overflow,
        "summary_node_id": built.summary_node_id,
        "dropped_turn_ids": built.dropped_turn_ids,
        "items": built.items.iter().map(logged).collect::<Vec<_>>(),
    })));
    Ok(Before { phases, message, goal, weight, hits: found.hits.len(), procedures: offered, built })
}

fn open_task(db: &Db, session: &mut Session, id: &str, message: &str, intent: Intent) -> Result<()> {
    if sessions::get(db, id)?.is_none() {
        return Ok(());
    }
    let task = tasks::of_turn(db, id, message, Some(intent))?;
    if intent == Intent::NewTask {
        session.opened = Some(task);
    }
    Ok(())
}

pub(crate) fn working_memory(start: Instant, weight: &Weight, intent: Intent) -> Phase {
    let name = match intent {
        Intent::Continuation => "continuation",
        Intent::NewTask => "new_task",
    };
    Phase::new(BrainPhase::WorkingMemory, start, format!("T→A→P (i0={})", js::to_fixed(weight.i0, 2)))
        .with(json!({ "flow": "T→A→P", "i0": weight.i0, "salience": weight.salience, "valence": weight.valence, "intent": name }))
}

fn title(hit: &FusionHit) -> &str {
    hit.memory.semantic().map_or_else(|| hit.memory.content(), |memory| &memory.title)
}

/// The better score of each memory, the best first.
fn merge(first: Found, second: Found) -> Found {
    let mut best: IndexMap<MemoryRef, FusionHit> = IndexMap::new();
    for hit in first.hits.into_iter().chain(second.hits) {
        match best.get_mut(&hit.memory.key()) {
            Some(known) if hit.score <= known.score => {}
            Some(known) => *known = hit,
            None => {
                best.insert(hit.memory.key(), hit);
            }
        }
    }
    let mut hits: Vec<FusionHit> = best.into_values().collect();
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    Found { hits, report: second.report }
}

/// An item as the audit log has it.
fn logged(item: &InjectedMemoryItem) -> Value {
    let mut entry = json!({
        "id": item.id,
        "kind": item.kind,
        "title": item.title,
        "reason": item.reason,
        "cite": item.cite,
        "fusion_score": item.score,
        "fts5": item.fts5,
        "trigram": item.trigram,
        "graph": item.graph,
        "recency": item.recency,
        "importance": item.importance,
        "topic_id": item.topic_id,
        "task_id": item.task_id,
        "gate_passed": item.gate_passed.unwrap_or(false),
    });
    if let Some(evidence) = &item.evidence {
        entry["evidence"] = json!(evidence);
    }
    entry
}
