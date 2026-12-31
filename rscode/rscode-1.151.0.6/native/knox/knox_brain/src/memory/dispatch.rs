// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The actions of the memory tool and of the Memory page, by name (`manager/dispatch.ts`). Names, arguments and answers are those that
//! models know from the schema of the tool.

use super::context::{BuildOptions, PipelineCall};
use super::facts::{self, Recall};
use super::format::{self, text};
use super::{Memory, format::many};
use crate::credit::{self, Feedback};
use crate::fsrs::Outcome;
use crate::pipeline::phases::Phase;
use crate::pipeline::shown;
use crate::project::{self, ProjectScope};
use crate::provenance::MemorySrc;
use crate::retrieval::{graph as graph_search, patterns, read};
use crate::sleep::{self, Slept, Trigger};
use crate::store::audit::{self, AuditQuery};
use crate::store::batch::{self, Target};
use crate::store::snapshots::{self, linked_restore_offer};
use crate::store::{archive, episodic, graph as store_graph, io, learning, maintenance, organization, review, semantic, sessions, tiers, topics};
use crate::types::{
    AddEdgeInput, AddEntityInput, AssociateInput, BacklogSearchInput, LearnPatternInput, MemoryKind, MemoryMode, MemoryRef, MemoryTier, SemanticCategory,
    StoreInput, StoreProcedureInput, SummaryDetail, TaggedType,
};
use crate::{edits, graph, llm};
use anyhow::{Context, Result, anyhow, bail};
use knox_util::js;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

/// The actions in the order in which 2.x lists them. What it had beyond these nothing could reach: the tool of the model takes eleven, and
/// the views send `close_session`.
const ACTIONS: &str = "store, recall, search, summarize_session, list_sessions, get_session, delete, get_stats, consolidate, associate, add_entity, search_entities, add_edge, explore_graph, get_graph_stats, extract_entities, learn_pattern, suggest_approach, get_patterns, store_procedure, get_procedures, execute_procedure, auto_extract, build_context, tag, untag, search_by_tag, create_collection, list_collections, add_to_collection, export, import, get_health, optimize, get_config, update_config, search_backlogs, llm_extract_entities, llm_summarize_session, llm_evaluate_importance, llm_post_action_memory, create_checkpoint, list_checkpoints, rollback_checkpoint, delete_checkpoint, get_audit_log, get_session_topics, batch_delete, batch_store, batch_audit_log, batch_update_importance, batch_move_tier, get_review_due, boost_memory, clear_cache";

/// Arguments that are numbers. Models write them as text now and then.
const NUMBERS: [&str; 16] = [
    "id",
    "limit",
    "importance",
    "ttl_days",
    "salience",
    "topic_id",
    "parent_id",
    "source_id",
    "target_id",
    "strength",
    "source_entity_id",
    "target_entity_id",
    "canonical_id",
    "confidence",
    "weight",
    "tokens_used",
];

/// The arguments of a call. What is `null` was not given.
#[derive(Clone, Copy)]
struct Args<'a>(&'a Map<String, Value>);

impl<'a> Args<'a> {
    fn get(self, name: &str) -> Option<&'a Value> {
        self.0.get(name).filter(|value| !value.is_null())
    }

    fn text(self, name: &str) -> Option<&'a str> {
        self.get(name).and_then(Value::as_str)
    }

    /// The first of the texts that is there, else nothing.
    fn either(self, name: &str, other: &str) -> &'a str {
        self.text(name).or_else(|| self.text(other)).unwrap_or_default()
    }

    /// As an answer names it.
    fn shown(self, name: &str) -> String {
        text(self.get(name))
    }

    fn number(self, name: &str) -> Option<f64> {
        self.get(name).and_then(number)
    }

    /// The id under either name; none when it is no number of a memory.
    fn id(self, other: &str) -> Option<i64> {
        self.get("id").or_else(|| self.get(other)).and_then(number).filter(|id| id.fract() == 0.0 && *id > 0.0).map(|id| id as i64)
    }

    fn shown_id(self, other: &str) -> String {
        text(self.get("id").or_else(|| self.get(other)))
    }

    fn limit(self) -> Option<usize> {
        self.number("limit").filter(|limit| *limit >= 1.0).map(|limit| limit as usize)
    }

    fn rows(self, limit: i64) -> i64 {
        self.limit().map_or(limit, |limit| limit as i64)
    }

    fn list(self, name: &str) -> Result<&'a [Value]> {
        self.get(name).and_then(Value::as_array).map(Vec::as_slice).with_context(|| format!("it needs {name}, a list"))
    }

    fn is_from_model(self) -> bool {
        self.get("from_model") == Some(&Value::Bool(true))
    }

    fn read<T: DeserializeOwned>(self) -> Result<T> {
        typed(self.0)
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) if !js::trim(text).is_empty() => js::trim(text).parse().ok(),
        _ => None,
    }
    .filter(|number| number.is_finite())
}

/// Arguments as what the store takes.
fn typed<T: DeserializeOwned>(args: &Map<String, Value>) -> Result<T> {
    let mut args: Map<String, Value> = args.iter().filter(|(_, value)| !value.is_null()).map(|(name, value)| (name.clone(), value.clone())).collect();
    for (name, value) in &mut args {
        if NUMBERS.contains(&&**name)
            && let Some(number) = number(value)
        {
            *value = if number.fract() == 0.0 { json!(number as i64) } else { json!(number) };
        }
    }
    Ok(serde_json::from_value(Value::Object(args))?)
}

impl Memory {
    /// Does an action and says what came of it (`dispatch`). With `from_model: true` among the arguments, the model called it as a tool:
    /// what it gets to read was shown to it, and it may only praise what it was shown (FIX-39).
    pub async fn dispatch(&self, action: &str, args: Map<String, Value>) -> Result<String> {
        if let Some(answer) = self.act_with_model(action, Args(&args)).await {
            return answer;
        }
        let (memory, action) = (self.clone(), action.to_owned());
        tokio::task::spawn_blocking(move || memory.act(&action, &args)).await?
    }

    /// The actions that ask a model or wait for something.
    async fn act_with_model(&self, action: &str, args: Args<'_>) -> Option<Result<String>> {
        let ask = self.inner.ask();
        Some(match action {
            "close_session" => match args.text("session_id") {
                Some(id) => self.close_session(id).await,
                None => Ok(format!("Session \"{}\" not found.", args.shown("session_id"))),
            },
            "consolidate" => self.consolidate_now().await,
            "rollback_checkpoint" => match args.id("checkpoint_id") {
                Some(id) => self.roll_back(id).await,
                None => Err(anyhow!("Checkpoint #{} not found", args.shown_id("checkpoint_id"))),
            },
            "run_pipeline" => self.pipeline_action(args).await,
            "llm_extract_entities" => {
                llm::extract_entities(&ask, args.either("text", "content"), None).await.map(|llm::ExtractedEntities { found, llm_used }| {
                    self.inner.listeners.changed();
                    let list = graph_search::format_entities(&found.entities, "Extracted entities:");
                    format!("LLM Entity Extraction: {} added, {} updated (LLM used: {llm_used})\n{list}", found.added, found.updated)
                })
            }
            "llm_summarize_session" => {
                let (id, detail) = (args.text("session_id").unwrap_or_default(), args.text("detail_level").map(SummaryDetail::parse_or_default));
                llm::summarize(&ask, id, detail).await.map(|written| {
                    self.inner.summarized(id, &written.summary);
                    format!("Session Summary (LLM used: {}):\n{}", written.llm_used, written.summary)
                })
            }
            "llm_evaluate_importance" => {
                let judged = llm::evaluate_importance(&ask, args.either("content", "text"), args.text("role"), args.text("context")).await;
                Ok(format!("Importance Score: {} (LLM used: {})\nReason: {}", js::to_fixed(judged.score, 2), judged.llm_used, judged.reason))
            }
            "llm_post_action_memory" => {
                let (action, result) = (args.text("action_description").unwrap_or_default(), args.text("action_result").unwrap_or_default());
                let kept = llm::remember(&ask, &llm::Exchange { action, result, session_id: args.text("session_id"), ..llm::Exchange::default() }).await;
                if kept.memories + kept.entities + kept.patterns > 0 {
                    self.inner.listeners.changed();
                }
                Ok(format!(
                    "Post-Action Memory Update (LLM used: {}):\n  Memories created: {}\n  Entities created: {}\n  Patterns recorded: {}",
                    kept.llm_used, kept.memories, kept.entities, kept.patterns
                ))
            }
            _ => return None,
        })
    }

    async fn consolidate_now(&self) -> Result<String> {
        Ok(match sleep::run(&self.inner.ask(), &*self.inner, Trigger::Manual, None).await? {
            Slept::Done(cycle) => {
                self.inner.listeners.changed();
                let summaries = cycle.summaries_created;
                format!(
                    "Consolidation complete: {} promoted, {} demoted, {} pruned, {summaries} summaries created.",
                    cycle.promoted, cycle.demoted, cycle.pruned
                )
            }
            Slept::Busy => "A consolidation is running already.".into(),
            Slept::Cancelled => "The consolidation was cancelled.".into(),
        })
    }

    async fn pipeline_action(&self, args: Args<'_>) -> Result<String> {
        let call = PipelineCall { mode: args.shown("mode"), ..args.read()? };
        let run = match self.run_pipeline(&call).await {
            Ok(run) => run,
            Err(error) if error.to_string().ends_with(": unknown phase") => return Ok(error.to_string()),
            Err(error) => return Err(error),
        };
        Ok(match run.context {
            Some(built) => built.context,
            None => run.phases.iter().map(|phase| format!("{}: {}", Phase::name(phase.phase), phase.detail)).collect::<Vec<_>>().join("; "),
        })
    }

    /// [`Self::dispatch`] for an action that needs no model, on this thread.
    pub fn act(&self, action: &str, args: &Map<String, Value>) -> Result<String> {
        let given = Args(args);
        let answer = match action {
            "store" | "recall" | "search" | "read" | "recent" | "pin" | "unpin" | "attribute" | "archive" | "delete" | "mismatch" | "build_context" => {
                self.fact_action(action, given)?
            }
            "summarize_session" | "list_sessions" | "get_session" | "get_session_topics" | "auto_extract" | "search_backlogs" => {
                self.session_action(action, given)?
            }
            "associate" | "add_entity" | "search_entities" | "add_edge" | "explore_graph" | "get_graph_stats" | "extract_entities" => {
                self.graph_action(action, given)?
            }
            "learn_pattern" | "suggest_approach" | "get_patterns" | "store_procedure" | "get_procedures" | "execute_procedure" => {
                self.learning_action(action, given)?
            }
            "tag" | "untag" | "search_by_tag" | "create_collection" | "list_collections" | "add_to_collection" => self.shelf_action(action, given)?,
            "batch_delete" | "batch_store" | "batch_audit_log" | "batch_update_importance" | "batch_move_tier" => self.batch_action(action, given)?,
            "create_checkpoint" | "list_checkpoints" | "delete_checkpoint" => self.checkpoint_action(action, given)?,
            "get_stats"
            | "get_health"
            | "optimize"
            | "get_config"
            | "update_config"
            | "export"
            | "import"
            | "get_audit_log"
            | "get_review_due"
            | "boost_memory"
            | "clear_cache"
            | "get_phase_status"
            | "get_effective_context" => self.upkeep_action(action, given)?,
            _ => format!("Unknown action: \"{action}\". Available actions: {ACTIONS}"),
        };
        Ok(answer)
    }

    /// What a tool returned to the model was shown to it (FIX-09). It is settled with the answer of the turn: a citation of it is
    /// credited, and without one it counts like anything else that was shown. A search from the Memory page is no prompt, and what a child
    /// agent (`from_child`) looks up is not what the answer of the conversation was given.
    fn note_shown(&self, args: Args<'_>, shown: impl IntoIterator<Item = (MemoryRef, String)>) {
        if let Some(session) =
            self.inner.session_or_active(args.text("session_id")).filter(|_| args.is_from_model() && args.get("from_child") != Some(&Value::Bool(true)))
        {
            self.inner.prompts.lock().note_tool(&session, shown);
        }
    }

    fn scope(&self, session: Option<&str>, args: Args<'_>) -> Result<ProjectScope> {
        project::scope_of(&*self.inner.db()?, session, args.text("workspace_directory"))
    }

    fn fact_action(&self, action: &str, args: Args<'_>) -> Result<String> {
        let session = self.inner.session_or_active(args.text("session_id"));
        let session = session.as_deref();
        Ok(match action {
            "store" => {
                let mut new: StoreInput = args.read()?;
                if args.is_from_model() {
                    // Who wrote it decides how far it is trusted; that is not for the model to say.
                    new.src = Some(new.src.filter(|src| *src != MemorySrc::User).unwrap_or(MemorySrc::Assistant));
                }
                let stored = self.store(&new)?;
                format!("Memory stored successfully (ID: {}). Category: {}, Title: \"{}\"", stored.id, new.category, new.title)
            }
            "recall" => {
                let found = self.recall(&Recall {
                    category: args.text("category").map(SemanticCategory::parse_or_default),
                    limit: args.limit(),
                    session_id: session,
                    turns: args.get("include_episodic") != Some(&Value::Bool(false)),
                    ..Recall::new(args.text("query").unwrap_or_default())
                })?;
                let facts = found.facts.iter().map(|fact| (MemoryRef::semantic(fact.memory.id), fact.memory.title.clone()));
                self.note_shown(args, facts.chain(found.turns.iter().map(|turn| (MemoryRef::episodic(turn.id), String::new()))));
                format::recalled(&found)
            }
            "search" => {
                let query = args.text("query").context("search needs query, a text.")?;
                let category = args.text("category").map(SemanticCategory::parse_or_default);
                let scope = self.scope(session, args)?;
                let found = facts::find(&*self.inner.db()?, query, category, args.limit().unwrap_or(10), &scope)?;
                self.note_shown(args, found.iter().map(|fact| (MemoryRef::semantic(fact.memory.id), fact.memory.title.clone())));
                format::facts(found.iter().map(|fact| &fact.memory), &format!("Search results for: \"{query}\""))
            }
            "read" => {
                let Some(memory) = read::parse_ref(&args.shown_id("memory_id"), args.text("kind")) else {
                    return Ok("read needs id: a memory id or a [mem:type:id] cite.".into());
                };
                let scope = self.scope(session, args)?;
                let Some(whole) = read::memory(&*self.inner.db()?, memory, &scope)? else {
                    return Ok(format!("Memory {} #{} not found.", memory.kind, memory.id));
                };
                self.note_shown(args, [(memory, String::new())]);
                whole
            }
            "recent" => {
                let scope = self.scope(session, args)?;
                read::recent(&*self.inner.db()?, session, &scope, args.limit())?
            }
            "pin" | "unpin" => {
                let is_pin = action == "pin";
                let Some(id) = args.id("memory_id") else {
                    return Ok(match args.get("id").or_else(|| args.get("memory_id")).and_then(number) {
                        Some(id) => format!("Memory #{} not found.", js::stringify(&json!(id)).unwrap_or_default()),
                        None => format!("{action} needs numeric id (or memory_id)."),
                    });
                };
                match if is_pin { self.pin(id)? } else { self.unpin(id)? } {
                    true => format!("{} memory {id}.", if is_pin { "Pinned" } else { "Unpinned" }),
                    false => format!("Memory #{id} not found."),
                }
            }
            "attribute" => {
                let id = args.get("id").or_else(|| args.get("memory_id")).or_else(|| args.get("cite")).map(|id| text(Some(id))).unwrap_or_default();
                let heard = self.feedback(&Feedback {
                    id: &id,
                    kind: args.text("mem_type").or_else(|| args.text("type")),
                    helpful: args.get("helpful").and_then(credit::helpful_flag),
                    session_id: session,
                    turn_id: args.text("turn_id").unwrap_or_default(),
                    from_model: args.is_from_model(),
                    ..Feedback::default()
                })?;
                heard.message
            }
            "archive" | "delete" => self.remove(action, args)?,
            "mismatch" => match args.id("id") {
                Some(id) if self.mismatch(id, args.text("session_id"))? => format!("Memory #{id} marked not relevant."),
                _ => format!("Memory #{} not found.", args.shown("id")),
            },
            // MEM-63: a call without a message gets the context of the conversation as it is now.
            _ => {
                let message = args.text("message").or_else(|| args.text("query"));
                let is_on = |name: &str| args.get(name) != Some(&Value::Bool(false));
                let options = BuildOptions {
                    goal: args.text("goal").unwrap_or_default(),
                    graph: is_on("include_graph"),
                    procedures: is_on("include_procedures"),
                    patterns: is_on("include_patterns"),
                    mode: args.text("memory_mode").map(MemoryMode::parse_or_default),
                };
                let built = self.plain_context(message, session, args.number("max_tokens").map(|tokens| tokens as u64), options)?;
                self.note_shown(args, built.items.iter().filter_map(|item| Some((shown::chosen(item)?, item.title.clone()))));
                built.context
            }
        })
    }

    fn remove(&self, action: &str, args: Args<'_>) -> Result<String> {
        let shown = args.shown("id");
        let Some(id) = args.id("id") else { return Ok(format!("Memory #{shown} not found.")) };
        if semantic::is_pinned(&*self.inner.db()?, id)? {
            return Ok(format!("Memory #{shown} is pinned; unpin first."));
        }
        if action == "archive" {
            return Ok(if self.archive(id)? { format!("Memory #{shown} archived.") } else { format!("Memory #{shown} not found.") });
        }
        if !self.forget(id)? {
            return Ok(format!("Memory #{shown} not found."));
        }
        let offer = self.active_session().and_then(|session| self.inner.host.last_workspace_checkpoint(&session));
        let offer = offer.map(|checkpoint| format!("\n{}", linked_restore_offer(&checkpoint))).unwrap_or_default();
        Ok(format!("Memory #{shown} deleted.{offer}"))
    }

    fn session_action(&self, action: &str, args: Args<'_>) -> Result<String> {
        let named = args.shown("session_id");
        let id = args.text("session_id").unwrap_or_default();
        Ok(match action {
            "summarize_session" => {
                let summary = llm::summarize_session(&*self.inner.db()?, id)?;
                self.inner.summarized(id, &summary);
                summary
            }
            "list_sessions" => format::sessions(&sessions::list(&*self.inner.db()?, args.rows(50), args.text("workspace_directory"))?),
            "get_session" => {
                let db = self.inner.db()?;
                match sessions::get(&db, id)? {
                    Some(session) => format::session(&session, &episodic::of_session(&db, id, args.rows(50))?),
                    None => format!("Session \"{named}\" not found."),
                }
            }
            "get_session_topics" => match topics::topics(&*self.inner.db()?, id)? {
                topics if topics.is_empty() => format!("No topics detected for session \"{named}\"."),
                topics => format::topics(&topics),
            },
            "auto_extract" => {
                let id = if id.is_empty() { "manual" } else { id };
                let (content, role) = (args.either("content", "text"), args.text("role").unwrap_or("user"));
                let learned = self.inner.telling(|news| {
                    {
                        let db = self.inner.db()?;
                        if sessions::get(&db, id)?.is_none() {
                            sessions::create(&db, id, "Auto-extract session", "")?;
                            news.changed();
                        }
                    }
                    self.inner.read_message(id, role, content, None, news)
                })?;
                format!("Auto-extraction complete: {} semantic memories, {} entities extracted.", learned.facts, learned.entities)
            }
            _ => {
                let mut search: BacklogSearchInput = args.read()?;
                search.session_id = self.inner.session_or_active(search.session_id.as_deref());
                let db = self.inner.db()?;
                let sessions = match search.session_ids.clone() {
                    Some(sessions) => Some(sessions),
                    None => project::scope_of(&db, search.session_id.as_deref(), search.workspace_dir.as_deref())?.sessions,
                };
                format::backlog(&io::search_backlog(&db, &search, sessions.as_deref())?)
            }
        })
    }

    fn graph_action(&self, action: &str, args: Args<'_>) -> Result<String> {
        Ok(match action {
            "associate" => {
                let new: AssociateInput = args.read()?;
                let id = self.associate(&new)?;
                let AssociateInput { source_type, source_id, target_type, target_id, relationship, .. } = &new;
                format!("Association created (ID: {id}): {source_type}#{source_id} → {target_type}#{target_id} [{relationship}]")
            }
            "add_entity" => {
                let new: AddEntityInput = args.read()?;
                self.inner.telling(|news| {
                    let id = edits::add_entity(&*self.inner.db()?, &new)?;
                    news.told("entity:added", json!({ "id": id, "name": new.name, "entity_type": new.entity_type }));
                    Ok(format!("Entity added/updated (ID: {id}): [{}] {}", new.entity_type, new.name))
                })?
            }
            "search_entities" => {
                let query = args.text("query").unwrap_or_default();
                let found = graph_search::search_entities(&*self.inner.db()?, query, args.text("entity_type"), args.limit().unwrap_or(20))?;
                graph_search::format_entities(&found, &format!("Entity search results for: \"{query}\""))
            }
            "add_edge" => {
                let new: AddEdgeInput = args.read()?;
                let (from, to) = (new.source_entity_id, new.target_entity_id);
                self.inner.telling(|news| {
                    let db = self.inner.db()?;
                    for id in [from, to] {
                        anyhow::ensure!(store_graph::get(&db, id)?.is_some(), "Entity #{id} not found");
                    }
                    let id = edits::add_edge(&db, &new)?.with_context(|| format!("#{from} and #{to} are the same thing"))?;
                    let told = json!({ "id": id, "source_entity_id": from, "target_entity_id": to, "relationship": new.relationship });
                    news.told("edge:added", told);
                    Ok(format!("Edge added/strengthened (ID: {id}): #{from} —[{}]→ #{to}", new.relationship))
                })?
            }
            "explore_graph" => {
                let Some(id) = args.number("entity_id") else { bail!("Entity #{} not found", args.shown("entity_id")) };
                let depth = args.number("max_depth").filter(|depth| *depth >= 0.0).map(|depth| depth as usize);
                graph_search::format_explored(&graph_search::explore(&*self.inner.db()?, id as i64, depth, args.limit())?)
            }
            "get_graph_stats" => graph_search::format_stats(&graph_search::cap_status(&*self.inner.db()?)?),
            _ => {
                let found = graph::extract_and_store(&*self.inner.db()?, args.either("content", "text"), None)?;
                if found.added + found.updated > 0 {
                    self.inner.listeners.changed();
                }
                let list = graph_search::format_entities(&found.entities, "Extracted entities:");
                format!("Entity extraction complete: {} added, {} updated.\n{list}", found.added, found.updated)
            }
        })
    }

    fn learning_action(&self, action: &str, args: Args<'_>) -> Result<String> {
        Ok(match action {
            "learn_pattern" => {
                let new: LearnPatternInput = args.read()?;
                self.inner.telling(|news| {
                    let db = self.inner.db()?;
                    let id = patterns::learn(&db, &new)?;
                    let (goal, signature) = (&new.goal_type, &new.pattern_signature);
                    news.happened(&db, "pattern:learned", json!({ "id": id, "goal_type": goal, "signature": signature, "success": new.success }));
                    Ok(format!("Pattern recorded (ID: {id}): [{goal}] {signature} ({})", if new.success { "success" } else { "failure" }))
                })?
            }
            "suggest_approach" => {
                let query = args.text("query").unwrap_or_default();
                patterns::format_suggestions(&patterns::suggest(&*self.inner.db()?, query, args.text("goal_type"), args.limit().unwrap_or(5))?)
            }
            "get_patterns" => patterns::format_patterns(&learning::patterns(&*self.inner.db()?, args.text("goal_type"), args.rows(20))?),
            "store_procedure" => {
                let mut new: StoreProcedureInput = args.read()?;
                new.category.get_or_insert_with(|| "general".into());
                self.inner.telling(|news| {
                    let db = self.inner.db()?;
                    let id = learning::add_procedure(&db, &new)?;
                    news.happened(&db, "procedure:stored", json!({ "id": id, "name": new.name, "steps_count": new.steps.len() }));
                    Ok(format!("Procedure stored (ID: {id}): \"{}\" with {} steps", new.name, new.steps.len()))
                })?
            }
            "get_procedures" => format::procedures(&learning::procedures(&*self.inner.db()?, args.text("category"), args.rows(50))?),
            _ => {
                let has_succeeded = args.get("success") != Some(&Value::Bool(false));
                self.inner.telling(|news| {
                    let db = self.inner.db()?;
                    let done = match args.id("id") {
                        Some(id) => {
                            learning::count_execution(&db, id, has_succeeded)?;
                            learning::procedure(&db, id)?
                        }
                        None => None,
                    };
                    let Some(done) = done else { return Ok(format!("Procedure #{} not found.", args.shown("id"))) };
                    news.happened(&db, "procedure:executed", json!({ "id": done.id, "success": has_succeeded, "name": done.name }));
                    let steps: Vec<String> = format::steps(&done).iter().enumerate().map(|(at, step)| format!("  {}. {step}", at + 1)).collect();
                    let rate = js::to_fixed(done.success_rate * 100.0, 0);
                    Ok(format!(
                        "Procedure \"{}\" executed ({}).\nSuccess rate: {rate}% | Executions: {}\nSteps:\n{}",
                        done.name,
                        if has_succeeded { "success" } else { "failure" },
                        done.execution_count,
                        steps.join("\n")
                    ))
                })?
            }
        })
    }

    /// Tags and collections.
    fn shelf_action(&self, action: &str, args: Args<'_>) -> Result<String> {
        let kind = args.text("memory_type").map(TaggedType::parse_or_default);
        let about =
            || Ok::<_, anyhow::Error>((kind.context("it needs memory_type")?, args.number("memory_id").context("it needs memory_id, a number")? as i64));
        Ok(match action {
            "tag" | "untag" => {
                let (tag, (kind, id)) = (args.text("tag").context("it needs tag, a text")?, about()?);
                self.inner.telling(|news| {
                    let db = self.inner.db()?;
                    let told = |tag_id: Option<i64>| json!({ "id": tag_id, "memory_type": kind, "memory_id": id, "tag": tag });
                    if action == "tag" {
                        let tag_id = edits::tag(&db, kind, id, tag)?;
                        news.told("tag:added", told(Some(tag_id)));
                        return Ok(format!("Tag \"{tag}\" added to {kind}#{id} (ID: {tag_id})"));
                    }
                    if !edits::untag(&db, kind, id, tag)? {
                        return Ok(format!("Tag \"{tag}\" not found on {kind}#{id}"));
                    }
                    news.told("tag:removed", json!({ "memory_type": kind, "memory_id": id, "tag": tag }));
                    Ok(format!("Tag \"{tag}\" removed from {kind}#{id}"))
                })?
            }
            "search_by_tag" => {
                let tag = args.text("tag").context("search_by_tag needs tag, a text")?;
                let found = organization::tagged(&*self.inner.db()?, tag, kind, args.rows(50))?;
                if found.is_empty() {
                    return Ok(format!("No memories found with tag \"{tag}\""));
                }
                let lines = found.iter().map(|found| format!("\n  [{}#{}] tagged {}", found.memory_type, found.memory_id, found.created_at));
                format!("Memories tagged \"{tag}\" ({}):{}", found.len(), lines.collect::<String>())
            }
            "create_collection" => {
                let name = args.text("name").context("create_collection needs name, a text")?;
                self.inner.telling(|news| {
                    let id = edits::create_collection(&*self.inner.db()?, name, args.text("description").unwrap_or_default())?;
                    news.told("collection:created", json!({ "id": id, "name": name }));
                    Ok(format!("Collection created (ID: {id}): \"{name}\""))
                })?
            }
            "list_collections" => {
                let found = organization::collections(&*self.inner.db()?, args.rows(50))?;
                if found.is_empty() {
                    return Ok("No collections created yet.".into());
                }
                let about = |text: &str| if text.is_empty() { "no description".to_owned() } else { text.to_owned() };
                let lines =
                    found.iter().map(|found| format!("\n  [#{}] {} ({} items) — {}", found.id, found.name, found.item_count, about(&found.description)));
                format!("Collections ({}):{}", found.len(), lines.collect::<String>())
            }
            _ => {
                let (kind, id) = about()?;
                let collection = args.number("collection_id").context("it needs collection_id, a number")? as i64;
                self.inner.telling(|news| {
                    let item = edits::add_to_collection(&*self.inner.db()?, collection, kind, id)?;
                    news.told("collection:item_added", json!({ "id": item, "collection_id": collection, "memory_type": kind, "memory_id": id }));
                    Ok(format!("Added {kind}#{id} to collection #{collection} (item ID: {item})"))
                })?
            }
        })
    }

    fn batch_action(&self, action: &str, args: Args<'_>) -> Result<String> {
        let ids = || -> Result<Vec<i64>> { Ok(args.list("ids")?.iter().filter_map(number).map(|id| id as i64).collect()) };
        let tell = |has_changed: bool| {
            if has_changed {
                self.inner.listeners.changed();
            }
        };
        Ok(match action {
            "batch_delete" => {
                let ids: Vec<String> = args.list("ids")?.iter().map(|id| text(Some(id))).collect();
                let target = args.text("target_type").and_then(Target::parse).context("batch_delete needs target_type, such as semantic")?;
                let deleted = {
                    let db = self.inner.db()?;
                    self.inner.care.before_destructive(&db, "batch_delete");
                    batch::delete(&db, target, &ids)?
                };
                self.inner.forget_deleted(target, &ids)?;
                tell(deleted.deleted > 0);
                let lines = vec![
                    format!("Batch Delete ({target}):"),
                    format!("  Requested: {}", deleted.requested),
                    format!("  Deleted: {}", deleted.deleted),
                    format!("  Failed: {}", deleted.failed),
                ];
                many(lines, &deleted.errors)
            }
            "batch_store" => {
                let items = args.list("items")?.iter().map(|item| typed(item.as_object().context("an item is an object")?)).collect::<Result<Vec<_>>>()?;
                let stored = batch::store(&*self.inner.db()?, &items)?;
                tell(stored.stored > 0);
                let ids = stored.ids.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
                many(vec!["Batch Store:".into(), format!("  Stored: {} (IDs: {ids})", stored.stored), format!("  Failed: {}", stored.failed)], &stored.errors)
            }
            "batch_audit_log" => {
                let events: Vec<batch::Event> = serde_json::from_value(Value::Array(args.list("events")?.to_vec()))?;
                batch::log(&*self.inner.db()?, &events)?;
                format!("Batch audit log: {} logged, 0 failed.", events.len())
            }
            "batch_update_importance" => {
                let updates = args.get("updates").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
                let importance: Vec<(i64, f64)> =
                    updates.iter().filter_map(|update| Some((number(update.get("id")?)? as i64, number(update.get("importance_score")?)?))).collect();
                let updated = batch::set_importance(&*self.inner.db()?, &importance)?;
                tell(updated > 0);
                format!("Batch importance update: {updated} records updated.")
            }
            _ => {
                let tier = args.text("tier").and_then(MemoryTier::parse).filter(|tier| *tier != MemoryTier::Active);
                let kind = args.text("target_type").and_then(MemoryKind::parse);
                let (Some(tier), Some(kind)) = (tier, kind) else {
                    return Ok(format!("Batch tier move: 0 records moved to \"{}\".", args.shown("tier")));
                };
                let db = self.inner.db()?;
                let mut ids = ids()?;
                if tier == MemoryTier::Frozen && kind == MemoryKind::Semantic {
                    ids = archive::without_pinned(&db, &ids)?;
                }
                let moved = batch::move_to_tier(&db, kind, &ids, tier)?;
                drop(db);
                tell(moved > 0);
                format!("Batch tier move: {moved} records moved to \"{tier}\".")
            }
        })
    }

    fn checkpoint_action(&self, action: &str, args: Args<'_>) -> Result<String> {
        let shown = args.shown_id("checkpoint_id");
        Ok(match action {
            "create_checkpoint" => {
                let label = args.text("label").unwrap_or("manual");
                let made = self.create_checkpoint(label, None, args.get("compress") == Some(&Value::Bool(true)))?;
                format!("Checkpoint created (ID: {}): \"{label}\"\n  {}\n  Snapshot: {}", made.id, format::checkpoint_counts(&made), made.snapshot_path)
            }
            "list_checkpoints" => format::checkpoints(&snapshots::list(&*self.inner.db()?, args.rows(20))?),
            _ => match args.id("checkpoint_id") {
                Some(id) if self.delete_checkpoint(id)? => format!("Checkpoint #{shown} deleted."),
                _ => format!("Checkpoint #{shown} not found."),
            },
        })
    }

    fn upkeep_action(&self, action: &str, args: Args<'_>) -> Result<String> {
        Ok(match action {
            "get_stats" => format::stats(&maintenance::stats(&*self.inner.db()?)?),
            "get_health" => {
                let budget = self.inner.brain.cycle().budget;
                format::health(&maintenance::health(&*self.inner.db()?, Some(&budget), &self.inner.active())?)
            }
            "optimize" => maintenance::optimize(&*self.inner.db()?)?,
            "get_config" => {
                let config = serde_json::to_value(&*self.inner.brain.config())?;
                let lines = config.as_object().into_iter().flatten().map(|(name, value)| format!("\n  {name}: {}", text(Some(value))));
                format!("Memory Brain Configuration:{}", lines.collect::<String>())
            }
            "update_config" => {
                let (key, value) = (args.text("key").context("update_config needs key and value")?, args.get("value").context("update_config needs value")?);
                let value = text(Some(value));
                self.set_config(key, &value)?;
                format!("Config updated: {key} = {value}")
            }
            "export" => {
                let db = self.inner.db()?;
                let (path, data) = io::export_to(&db, db.dir())?;
                let counts = [
                    ("Sessions", data.sessions.len()),
                    ("Semantic", data.semantic.len()),
                    ("Episodic", data.episodic.len()),
                    ("Entities", data.entities.len()),
                    ("Patterns", data.patterns.len()),
                    ("Procedures", data.procedures.len()),
                ];
                format!("Memories exported to: {}\n{}", path.display(), counts.map(|(name, count)| format!("{name}: {count}")).join(", "))
            }
            "import" => {
                let path = args.get("file_path").or_else(|| args.get("path"));
                let Some(path) = path.and_then(Value::as_str) else { bail!("Import file not found: {}", text(path)) };
                self.import(path.as_ref())?
            }
            "get_audit_log" => {
                let of = |name: &str| args.get(name).map(|value| text(Some(value)));
                format::audit_log(&audit::entries(
                    &*self.inner.db()?,
                    &AuditQuery {
                        action: of("audit_action"),
                        target_type: of("audit_target_type"),
                        target_id: of("audit_target_id"),
                        since: of("date_from"),
                        limit: Some(args.rows(50)),
                    },
                )?)
            }
            "get_review_due" => format::reviews(&review::due(&*self.inner.db()?, args.limit().unwrap_or(20))?),
            "boost_memory" => {
                let shown = args.shown_id("memory_id");
                let named = args.text("outcome").unwrap_or_default();
                let outcome = match named {
                    "helpful" => Outcome::Helpful,
                    "harmful" => Outcome::Harmful,
                    "unused" => Outcome::Unused,
                    _ => return Ok(format!("Memory #{shown} needs outcome=helpful|harmful|unused. Retrieved-not-used does not change S.")),
                };
                let next = match args.id("memory_id") {
                    Some(id) => tiers::strengthen(&*self.inner.db()?, MemoryKind::Semantic, id, outcome)?,
                    None => None,
                };
                match next {
                    Some(next) => {
                        self.inner.listeners.changed();
                        let (stability, difficulty) = (js::to_fixed(next.stability, 3), js::to_fixed(next.difficulty, 3));
                        format!("Memory #{shown} FSRS {named} — stability: {stability}, difficulty: {difficulty}")
                    }
                    None => format!("Memory #{shown} not found."),
                }
            }
            // Searches are not kept, so that none answers with what was forgotten since.
            "clear_cache" => "LRU cache cleared.".into(),
            "get_phase_status" => js::stringify(&serde_json::to_value(self.phase_status())?).unwrap_or_default(),
            _ => js::stringify(&serde_json::to_value(self.effective_context()?)?).unwrap_or_default(),
        })
    }

    /// Changes a setting of memory (`updateConfig`). Conversations that are open go on with it.
    pub fn set_config(&self, key: &str, value: &str) -> Result<()> {
        self.inner.telling(|news| {
            self.inner.db()?.save_config(key, value)?;
            if key.starts_with("working_memory_") {
                self.inner.renew_working_memories();
            }
            news.changed();
            Ok(())
        })
    }

    /// Adds the memories of an export (`importMemories`); what is told about it.
    pub fn import(&self, path: &std::path::Path) -> Result<String> {
        self.inner.telling(|news| {
            let counts = io::import_from(&*self.inner.db()?, path)?;
            news.changed();
            Ok(format!("Import complete: {}", counts.iter().map(|(name, count)| format!("{name}: {count}")).collect::<Vec<_>>().join(", ")))
        })
    }
}
