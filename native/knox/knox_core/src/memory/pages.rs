// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Memory page asks (`core/core/{brain,brainAdmin,memory}.ts`), and the memory for a prompt.

use super::{LOG, WindowMemory, log_error};
use crate::Core;
use crate::history::blocking;
use anyhow::{Context as _, Result, bail};
use knox_brain::graph;
use knox_brain::health::Healing;
use knox_brain::llm::Exchange;
use knox_brain::memory::{ContextRequest, NewMessage, PipelineCall, Recall};
use knox_brain::post_turn;
use knox_brain::project_memory::{self, Category, New};
use knox_brain::retrieval::graph as graph_search;
use knox_brain::sleep::Slept;
use knox_brain::soul::{Event, EventKind};
use knox_brain::store::audit::{self, AuditQuery};
use knox_brain::store::graph::EntityPage;
use knox_brain::store::organization::{PINNED, has_tag};
use knox_brain::store::{Filter, maintenance, review, sessions, snapshots};
use knox_brain::types::{BacklogSearchInput, SemanticCategory, SemanticMemory, StoreInput, SummaryDetail, TaggedType, UpdateSemanticInput};
use knox_types::protocol::Request;
use knox_types::protocol::Success;
use knox_types::protocol::brain::*;
use knox_types::protocol::core::*;
use knox_types::protocol::turn::*;
use knox_types::{CancellationToken, ModelRole};
use knox_util::js;
use knox_util::messenger::Messenger;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) const NO_BRAIN: &str = "Memory Brain is turned off in settings. Nothing was read or stored.";

const AUDIT_LOG: usize = 50;
const REVIEWS: usize = 10;
const SESSIONS: usize = 50;
const SESSIONS_ON_DASHBOARD: i64 = 10;
const MEMORIES: usize = 100;
const CHECKPOINTS: usize = 20;
const ENTITIES: usize = 20;
const HISTORY_TURNS: usize = 500;
const HISTORY_FACTS: usize = 200;
const TREND_HOURS: f64 = 24.0;

/// A row of the brain as the page gets it. Both have the names of the database.
pub(super) fn shown<T: DeserializeOwned>(row: &impl Serialize) -> Result<T> {
    Ok(serde_json::from_value(serde_json::to_value(row)?)?)
}

/// Where the answers go.
pub(super) struct Pages<'a> {
    pub memory: &'a Arc<WindowMemory>,
    pub messenger: &'a Messenger,
}

impl Pages<'_> {
    /// Answers `R` with `work`, and with `off` while memory is switched off.
    pub fn on<R: Request, F>(
        &self,
        off: impl Fn() -> Result<R::Response> + Copy + Send + Sync + 'static,
        work: impl Fn(Arc<WindowMemory>, R) -> F + Copy + Send + Sync + 'static,
    ) where
        F: Future<Output = Result<R::Response>> + Send + 'static,
        R::Response: Send,
    {
        let memory = Arc::clone(self.memory);
        self.messenger.on(move |request: R| {
            let memory = Arc::clone(&memory);
            async move { if memory.memory.is_enabled() { work(memory, request).await } else { off() } }
        });
    }

    /// An answer from the database alone. Memory that is off is an empty one.
    fn read<R: Request>(&self, work: fn(&WindowMemory, R) -> Result<R::Response>)
    where
        R::Response: Default + Send,
    {
        self.on(|| Ok(R::Response::default()), move |memory, request| async move { blocking(move || work(&memory, request)).await? });
    }

    /// Work that the user asked for. They have to know when it is not done.
    pub fn act<R: Request>(&self, work: fn(&WindowMemory, R) -> Result<R::Response>)
    where
        R::Response: Send,
    {
        self.on(|| bail!(NO_BRAIN), move |memory, request| async move { blocking(move || work(&memory, request)).await? });
    }
}

fn success(success: bool) -> Success {
    Success { success }
}

fn category(name: &str) -> SemanticCategory {
    SemanticCategory::parse_or_default(name)
}

/// A filter of the page; an unknown name finds nothing, as in SQL.
fn is_named(name: Option<&str>) -> Option<&str> {
    name.filter(|name| !name.is_empty())
}

pub(super) fn serve(memory: &Arc<WindowMemory>, messenger: &Messenger) {
    let pages = Pages { memory, messenger };
    conversations(&pages);
    facts(&pages);
    graph_pages(&pages);
    upkeep(&pages);
    models(&pages);
    project(&pages);
}

/// Conversations, turns and what happened in them.
fn conversations(pages: &Pages<'_>) {
    pages.read(|this, request: BrainTrackSession| this.memory.open_session(&request.session_id, &request.title, &request.workspace_dir));
    pages.read(|this, request: BrainRecordMessage| {
        let kind = request.kind.map(|kind| serde_json::from_value(json!(kind))).transpose()?;
        let id = this.memory.record_message(&NewMessage {
            kind,
            tokens: request.token_count.map(u64::from),
            importance: request.importance,
            metadata: request.metadata.as_ref(),
            ..NewMessage::new(&request.session_id, &request.role, &request.content)
        })?;
        Ok(NewId { id: id.unwrap_or_default() })
    });
    pages.read(|this, request: BrainRecordSoulEvent| {
        let mut metadata = request.metadata.unwrap_or_default();
        if let Some(recipe) = request.recipe_id.filter(|id| !id.is_empty()) {
            metadata.insert("recipeId".into(), recipe.into());
        }
        let event = Event {
            session_id: request.session_id,
            kind: EventKind::parse_or_default(&request.kind),
            tool_name: request.tool_name,
            files: request.files.unwrap_or_default(),
            workspace_checkpoint_id: request.workspace_checkpoint_id,
            memory_checkpoint_id: request.memory_checkpoint_id,
            ok: request.ok,
            policy: request.policy,
            summary: request.summary,
            oracle: None,
            metadata,
        };
        Ok(NewId { id: this.journal.record(this.brain(), event)? })
    });
    pages.read(|this, request: BrainGetLastSoulEvent| Ok(this.journal.last(&request.session_id).map(serde_json::to_value).transpose()?));
    pages.read(|this, request: BrainListSessions| {
        let limit = request.limit.unwrap_or(SESSIONS) as i64;
        shown(&sessions::list(&*this.brain().db()?, limit, is_named(request.workspace_directory.as_deref()))?)
    });
    pages.read(|this, request: BrainGetSessionHistory| {
        let (turns, facts) = (request.episodic_limit.unwrap_or(HISTORY_TURNS), request.semantic_limit.unwrap_or(HISTORY_FACTS));
        shown(&sessions::history(&*this.brain().db()?, &request.session_id, turns as i64, facts as i64)?)
    });
    pages.read(|this, request: BrainUseSessionAsContext| this.memory.use_session_as_context(&request.session_id));
    pages.read(|this, request: BrainSearchBacklogs| {
        let search = BacklogSearchInput {
            query: request.query,
            limit: request.limit,
            session_ids: request.session_ids,
            session_id: request.session_id,
            workspace_dir: request.workspace_dir,
            date_from: request.date_from,
            date_to: request.date_to,
            roles: request.roles,
            include_semantic: request.include_semantic,
            include_episodic: request.include_episodic,
        };
        Ok(FoundBacklogs { result: shown(&this.memory.search_backlog(search)?)? })
    });
    pages.act(|this, request: BrainSummarizeSession| this.memory.summarize_by_rule(&request.session_id));

    pages.read(|this, request: BrainAutoStore| {
        let summary = request.session_summary.unwrap_or_default();
        Ok(store_task(this, &request.task_description, &request.files_modified, &summary, request.session_id.as_deref()))
    });
    pages.read(|this, request: MemoryAutoStore| {
        let summary = request.session_summary.unwrap_or_default();
        Ok(store_task(this, &request.task_description, &request.files_modified, &summary, None))
    });
    pages.on(
        || Ok(PostTurnStored::default()),
        |this, request: MemoryPostTurn| async move {
            let turn = post_turn::Turn {
                session_id: &request.session_id,
                user_message: &request.user_message,
                assistant_message: &request.assistant_message,
                tool_summary: request.tool_summary.as_deref().unwrap_or_default(),
                title: request.title.as_deref().unwrap_or_default(),
                workspace_dir: request.workspace_dir.as_deref().unwrap_or_default(),
                ..Default::default()
            };
            let written = this.memory.finish_turn(&knox_brain::memory::FinishedTurn { turn, is_cancelled: false }).await;
            let written = log_error("Nothing was learned from a turn", written);
            Ok(PostTurnStored { success: written.is_some(), stored: Some(written.map_or(0, |written| written.stored as u32)) })
        },
    );
}

fn store_task(this: &WindowMemory, task: &str, files: &[String], summary: &str, session_id: Option<&str>) -> Success {
    success(log_error("A task was not remembered", this.memory.store_task(task, files, summary, session_id)).is_some())
}

fn facts(pages: &Pages<'_>) {
    pages.on(
        || Ok(ResultText { result: NO_BRAIN.into() }),
        |this, request: BrainDispatch| async move { Ok(ResultText { result: this.memory.dispatch(&request.action, request.args).await? }) },
    );
    pages.read(|this, request: BrainStoreMemory| {
        let new = StoreInput {
            category: category(&request.category),
            title: request.title,
            content: request.content,
            keywords: request.keywords,
            importance: request.importance,
            session_id: request.session_id,
            ttl_days: request.ttl_days,
            ..Default::default()
        };
        Ok(NewId { id: this.memory.store(&new)?.id })
    });
    pages.read(|this, request: BrainUpdateMemory| {
        let BrainUpdateMemory { id, title, content, keywords, .. } = request;
        Ok(success(this.memory.update(&UpdateSemanticInput { id, category: category(&request.category), title, content, keywords })?))
    });
    pages.read(|this, request: BrainDeleteMemory| Ok(success(this.memory.forget(request.id)?)));
    pages.read(|this, request: BrainDeleteMemories| {
        let deleted = this.memory.forget_many(&request.ids)?;
        Ok(DeleteCounts { deleted: deleted.deleted as u32, failed: deleted.failed as u32, errors: deleted.errors })
    });
    pages.read(|this, request: BrainArchiveMemory| Ok(success(this.memory.archive(request.id)?)));
    pages.read(|this, request: BrainArchiveMemories| {
        let archived = this.memory.archive_many(&request.ids)?;
        Ok(ArchiveCounts { archived: archived as u32, failed: request.ids.len().saturating_sub(archived) as u32 })
    });
    pages.read(|this, request: BrainPinMemory| Ok(success(this.memory.pin(request.id)?)));
    pages.read(|this, request: BrainUnpinMemory| Ok(success(this.memory.unpin(request.id)?)));
    pages.read(|this, request: BrainPinMemories| Ok(updated(request.ids.len(), this.memory.pin_many(&request.ids)?)));
    pages.read(|this, request: BrainUnpinMemories| Ok(updated(request.ids.len(), this.memory.unpin_many(&request.ids)? as usize)));
    pages.read(|this, request: BrainMismatchMemory| Ok(success(this.memory.mismatch(request.id, request.session_id.as_deref())?)));
    pages.read(|this, request: BrainRecall| {
        let found = this.memory.recall(&Recall {
            category: is_named(request.category.as_deref()).map(category),
            limit: request.limit,
            session_id: request.session_id.as_deref(),
            turns: request.include_episodic != Some(false),
            ..Recall::new(&request.query)
        })?;
        let facts: Vec<&SemanticMemory> = found.facts.iter().map(|fact| &fact.memory).collect();
        Ok(ResultValue { result: json!({ "semantic": facts, "episodic": found.turns, "associations": found.links }) })
    });
    // The page shows what there is, also when a search fails.
    pages.read(|this, request: BrainSearchMemories| Ok(log_error("The memories were not searched", search(this, &request)).unwrap_or_default()));
    pages.read(|this, _: BrainLastInject| Ok(last_inject(this)));
}

fn updated(asked: usize, updated: usize) -> UpdateCounts {
    UpdateCounts { updated: updated as u32, failed: asked.saturating_sub(updated) as u32 }
}

fn last_inject(this: &WindowMemory) -> Option<LastInject> {
    let mut last = this.memory.last_prompt()?;
    last["at"] = last["at"].as_i64().map(js::iso_string).into();
    log_error("The memories of the last prompt cannot be shown", serde_json::from_value(last).map_err(Into::into))
}

/// Facts by a query, or all of them, newest first.
fn search(this: &WindowMemory, request: &BrainSearchMemories) -> Result<Vec<MemoryRow>> {
    let is_pinned = |fact: &SemanticMemory| has_tag(&*this.brain().db()?, TaggedType::Semantic, fact.id, PINNED);
    let row = |fact: &SemanticMemory| anyhow::Ok(MemoryRow { pinned: is_pinned(fact)?, ..shown(fact)? });
    if let Some(query) = is_named(request.query.as_deref()).filter(|query| *query != "*") {
        let category = is_named(request.category.as_deref()).map(category);
        let found = this.memory.recall(&Recall { category, limit: request.limit, turns: false, ..Recall::new(query) })?;
        let rows: Vec<MemoryRow> = found.facts.iter().map(|fact| row(&fact.memory)).collect::<Result<_>>()?;
        let is_asked_for = |row: &MemoryRow| {
            is_named(request.tier.as_deref()).is_none_or(|tier| row.tier.is_some_and(|known| known.as_str() == tier))
                && request.pinned.is_none_or(|pinned| row.pinned == pinned)
        };
        return Ok(rows.into_iter().filter(is_asked_for).collect());
    }
    let mut filter = Filter::default();
    for (condition, value) in [("category = ?", &request.category), ("tier = ?", &request.tier)] {
        if let Some(value) = is_named(value.as_deref()) {
            filter.and_with(condition, value.to_owned());
        }
    }
    if let Some(pinned) = request.pinned {
        let not = if pinned { "" } else { "NOT " };
        filter.and_with(format!("id {not}IN (SELECT memory_id FROM brain_tags WHERE memory_type = 'semantic' AND tag = ?)"), PINNED.to_owned());
    }
    let page = [request.limit.unwrap_or(MEMORIES) as i64, request.offset.unwrap_or(0) as i64];
    let sql = format!("SELECT * FROM brain_semantic WHERE {} ORDER BY created_at DESC, id DESC LIMIT ? OFFSET ?", filter.sql());
    let facts: Vec<SemanticMemory> = this.brain().db()?.rows(&sql, filter.params(page))?;
    facts.iter().map(row).collect()
}

fn graph_pages(pages: &Pages<'_>) {
    pages.read(|this, _: BrainGraphStats| graph_stats(this));
    pages.read(|this, request: BrainSearchEntities| {
        let kind = is_named(request.entity_type.as_deref());
        shown(&graph_search::search_entities(&*this.brain().db()?, &request.query, kind, request.limit.unwrap_or(ENTITIES))?)
    });
    pages.read(|this, request: BrainListEntities| {
        let page = EntityPage {
            query: request.query.as_deref().unwrap_or_default(),
            entity_type: is_named(request.entity_type.as_deref()),
            limit: request.limit.map(|limit| limit as i64),
            offset: request.offset.unwrap_or(0) as i64,
        };
        let (entities, total) = knox_brain::store::graph::page(&*this.brain().db()?, &page)?;
        Ok(EntityList { entities: shown(&entities)?, total: total as u32 })
    });
    pages.read(|this, request: BrainExploreGraph| {
        let db = this.brain().db()?;
        let depth = request.depth.map_or(db.config().graph_max_depth as usize, |depth| depth as usize);
        Ok(ExploredGraph { result: Some(shown(&graph_search::explore(&db, request.entity_id, Some(depth), None)?)?) })
    });
}

fn graph_stats(this: &WindowMemory) -> Result<MemoryGraphStats> {
    let status = graph_search::cap_status(&*this.brain().db()?)?;
    Ok(MemoryGraphStats {
        total_entities: status.entity_count as u64,
        total_edges: status.edges as u64,
        entity_types: status.entity_types.into_iter().map(|(kind, count)| (kind, count as u64)).collect(),
        max_entities: Some(status.max_entities as u64),
        channel_size: Some(status.channel_size as u64),
        cap_utilization: Some(status.cap_utilization),
        at_cap: status.at_cap,
        is_capacity: status.is_capacity,
        max_depth: Some(status.max_depth as u32),
        depth_decay_gamma: Some(status.depth_decay_gamma),
        ppr_alpha: Some(status.ppr_alpha),
        ppr_epsilon: Some(status.ppr_epsilon),
    })
}

/// Counts, health, settings and checkpoints of the memory.
fn upkeep(pages: &Pages<'_>) {
    pages.read(|this, _: BrainStats| shown(&maintenance::stats(&*this.brain().db()?)?));
    pages.read(|this, _: BrainDashboardGet| Ok(dashboard(this)));
    pages.read(|this, request: BrainGetMetricsTrend| shown(&this.upkeep.metrics_trend(request.hours.unwrap_or(TREND_HOURS))?));
    pages.read(|this, _: BrainGetEffectiveContext| this.memory.effective_context());
    pages.read(|this, _: BrainGetPhaseStatus| Ok(this.memory.phase_status()));
    pages.read(|this, request: BrainGetReviewDue| {
        let items: Vec<ReviewDue> = shown(&review::due(&*this.brain().db()?, request.limit.unwrap_or(REVIEWS))?)?;
        Ok(ReviewsDue { count: items.len() as u32, items })
    });
    pages.read(|this, _: BrainGetEbbinghausStats| shown(&review::stats(&*this.brain().db()?)?));
    pages.read(|this, request: BrainGetAuditLog| {
        let query = AuditQuery { action: request.action, since: request.since, limit: Some(request.limit.unwrap_or(AUDIT_LOG) as i64), ..Default::default() };
        let entry = |entry: knox_brain::types::AuditLogEntry| AuditEntry {
            id: entry.id,
            action: entry.action,
            target_type: entry.target_type,
            target_id: Some(entry.target_id).filter(|id| !id.is_null()),
            details: serde_json::from_str(&entry.details).unwrap_or(Value::String(entry.details)),
            created_at: entry.created_at,
        };
        Ok(AuditLog { entries: audit::entries(&*this.brain().db()?, &query)?.into_iter().map(entry).collect() })
    });

    pages.read(|this, _: BrainGetConfig| Ok(BrainConfig { config: shown(&*this.brain().db()?.config())? }));
    // The schedule of the sleeps looks at the interval each time, so it follows by itself.
    pages.read(|this, request: BrainUpdateConfig| this.memory.set_config(&request.key, &request.value).map(|()| success(true)));

    pages.on(
        || Ok(ConsolidatedMemories::default()),
        |this, _: BrainConsolidate| async move {
            Ok(ConsolidatedMemories {
                result: match this.memory.consolidate().await? {
                    Slept::Done(cycle) => Some(Consolidated {
                        promoted: cycle.promoted as u64,
                        demoted: cycle.demoted as u64,
                        pruned: cycle.pruned as u64,
                        merged: None,
                        summaries_created: cycle.summaries_created as u64,
                    }),
                    Slept::Busy | Slept::Cancelled => None,
                },
            })
        },
    );
    pages.act(|this, _: BrainOptimize| this.upkeep.optimize());
    pages.read(|this, request: BrainHeal| {
        let active = this.memory.active();
        let results = match is_named(request.action.as_deref()) {
            Some(action) => vec![this.upkeep.heal_with(Healing::parse(action).with_context(|| format!("{action}: there is no such repair"))?, &active)?],
            None => this.upkeep.heal(&active)?,
        };
        this.memory.change(|_| Ok(()))?;
        Ok(results)
    });

    pages.act(|this, request: BrainCreateCheckpoint| Ok(serde_json::to_value(this.memory.create_checkpoint(&request.label, None, false)?)?));
    pages.read(|this, request: BrainListCheckpoints| shown(&snapshots::list(&*this.brain().db()?, request.limit.unwrap_or(CHECKPOINTS) as i64)?));
    pages.on(
        || bail!(NO_BRAIN),
        |this, request: BrainRollbackCheckpoint| async move { Ok(ResultText { result: this.memory.roll_back(request.checkpoint_id).await? }) },
    );
    pages.read(|this, request: BrainDeleteCheckpoint| Ok(success(this.memory.delete_checkpoint(request.checkpoint_id)?)));
}

/// A part that cannot be computed is missing; the others are shown.
fn dashboard(this: &WindowMemory) -> BrainDashboard {
    let part = |what: &str, error: &anyhow::Error| LOG.warn(format_args!("The dashboard has no {what}: {error:#}"));
    let stats = this.brain().db().and_then(|db| shown(&maintenance::stats(&db)?)).inspect_err(|error| part("counts", error)).ok();
    let (health, health_score) = this
        .upkeep
        .health(&this.memory.active())
        .and_then(|(health, score)| Ok((shown(&health)?, shown(&score)?)))
        .inspect_err(|error| part("health", error))
        .ok()
        .unzip();
    let sessions = this.brain().db().and_then(|db| shown(&sessions::list(&db, SESSIONS_ON_DASHBOARD, None)?)).inspect_err(|error| part("sessions", error));
    let consolidation = this.upkeep.consolidations().and_then(|history| shown(&history)).inspect_err(|error| part("consolidations", error)).ok();
    let measured = this.memory.effective_context().and_then(|sizes| this.upkeep.store_metrics(sizes.c_addr, sizes.c_use.unwrap_or_default()));
    if let Err(error) = measured {
        LOG.warn(format_args!("The size of the memory was not noted: {error:#}"));
    }
    BrainDashboard {
        stats,
        health,
        last_inject: last_inject(this),
        graph_stats: graph_stats(this).inspect_err(|error| part("graph", error)).ok(),
        sessions: Some(sessions.unwrap_or_default()),
        health_score,
        consolidation,
    }
}

/// What a model does with memories, and which model.
fn models(pages: &Pages<'_>) {
    pages.on(
        || bail!(NO_BRAIN),
        |this, request: BrainLlmExtractEntities| async move {
            let extracted = this.memory.extract_entities(&request.text).await?;
            let graph::Extracted { added, updated, entities, .. } = extracted.found;
            Ok(ResultValue { result: json!({ "added": added, "updated": updated, "entities": entities, "llm_used": extracted.llm_used }) })
        },
    );
    pages.on(
        || bail!(NO_BRAIN),
        |this, request: BrainLlmSummarizeSession| async move {
            let detail = request.detail_level.as_deref().map(SummaryDetail::parse_or_default);
            let written = this.memory.summarize(&request.session_id, detail).await?;
            Ok(LlmSummary { summary: written.summary, llm_used: written.llm_used })
        },
    );
    pages.on(
        || bail!(NO_BRAIN),
        |this, request: BrainLlmEvaluateImportance| async move {
            let judged = this.memory.evaluate_importance(&request.content, request.role.as_deref(), request.context.as_deref()).await;
            Ok(LlmImportance { score: judged.score, reason: judged.reason, llm_used: judged.llm_used })
        },
    );
    pages.on(
        || bail!(NO_BRAIN),
        |this, request: BrainLlmPostActionMemory| async move {
            let exchange = Exchange {
                action: &request.action_description,
                result: &request.action_result,
                session_id: request.session_id.as_deref(),
                ..Default::default()
            };
            let kept = this.memory.remember(&exchange).await;
            let result = json!({
                "memories_created": kept.memories, "entities_created": kept.entities, "patterns_recorded": kept.patterns, "llm_used": kept.llm_used,
            });
            Ok(ResultValue { result })
        },
    );
    pages.on(
        || bail!(NO_BRAIN),
        |this, request: BrainRunPipeline| async move {
            let call = PipelineCall {
                mode: request.mode,
                message: request.message.unwrap_or_default(),
                session_id: request.session_id,
                role: request.role.unwrap_or_default(),
                goal: request.goal.unwrap_or_default(),
                max_tokens: request.max_tokens.map(u64::from),
                turn_content: request.turn_content.unwrap_or_default(),
                ..Default::default()
            };
            let run = this.memory.run_pipeline(&call).await?;
            let (context, items) = run.context.map(|built| (built.context, built.items)).unzip();
            let extracted = run.extracted.map(|learned| json!({ "semantic": learned.facts, "entities": learned.entities }));
            Ok(PipelineResult { phases: shown(&run.phases)?, context, items: items.map(|items| injected(&items)).transpose()?, extracted })
        },
    );
    pages.act(|this, request: BrainRouteTask| Ok(this.memory.route_task(&request.message, request.code_block_count, request.tool_count.unwrap_or(0))));
}

/// `memory/*`: the memories of the project as they were before the brain.
fn project(pages: &Pages<'_>) {
    pages.read(|this, request: MemoryCreate| {
        let id = this.memory.change(|db| {
            project_memory::remember(
                db,
                &New {
                    category: Category::parse_or_default(&request.category),
                    title: &request.title,
                    content: &request.content,
                    source: &request.source,
                    keywords: request.keywords.as_deref().unwrap_or_default(),
                    relevance: request.relevance_score,
                    ttl_days: request.ttl_days,
                },
            )
        })?;
        Ok(NewId { id })
    });
    pages.read(|this, request: MemorySearch| {
        let category = is_named(request.category.as_deref()).map(Category::parse_or_default);
        Ok(Items { items: shown(&this.memory.project_facts(&request.query, category, request.limit)?)? })
    });
    pages.read(|this, request: MemoryDelete| Ok(success(this.memory.forget(request.id)?)));
    pages.read(|this, _: MemoryList| Ok(Items { items: shown(&this.memory.project_facts("", None, Some(MEMORIES))?)? }));
    pages.read(|this, _: MemoryCleanup| Ok(Removed { removed: this.memory.change(project_memory::cleanup)? as u32 }));
}

fn injected(items: &[knox_brain::retrieval::item::InjectedMemoryItem]) -> Result<Vec<InjectedMemory>> {
    items.iter().map(shown).collect()
}

/// The memory for a prompt of the chat. The model of the chat says how much of it fits.
pub(super) fn serve_prompts(memory: &Arc<WindowMemory>, core: &Arc<Core>) {
    struct Prompt {
        message: String,
        session_id: Option<String>,
        max_tokens: Option<u32>,
        goal: Option<String>,
    }
    async fn build(this: Arc<WindowMemory>, core: std::sync::Weak<Core>, prompt: Prompt) -> Result<BuiltContext> {
        let none = |timed_out: bool| BuiltContext { context: None, items: Some(Vec::new()), timed_out: timed_out.then_some(true) };
        if !this.memory.is_enabled() {
            return Ok(none(false));
        }
        let core = core.upgrade().context("Knox was closed")?;
        let config = core.current_config().await;
        let llm = match &config {
            Some(config) => core.selected_model(config, ModelRole::Chat).await,
            None => None,
        };
        let request = ContextRequest {
            message: prompt.message,
            session_id: prompt.session_id,
            goal: prompt.goal.unwrap_or_default(),
            standing: true,
            max_tokens: prompt.max_tokens.map(u64::from),
            llm,
            ..Default::default()
        };
        let done = this.memory.build_context_in_time(request, &CancellationToken::new()).await;
        let Some(built) = done.built else { return Ok(none(done.timed_out)) };
        Ok(BuiltContext { items: Some(injected(&built.items)?), context: Some(built.context), timed_out: None })
    }

    let (this, window) = (Arc::clone(memory), Arc::downgrade(core));
    core.messenger.on(move |request: MemoryBuildContext| {
        let MemoryBuildContext { message, session_id, max_tokens, goal, .. } = request;
        build(Arc::clone(&this), window.clone(), Prompt { message, session_id, max_tokens, goal })
    });
    let (this, window) = (Arc::clone(memory), Arc::downgrade(core));
    core.messenger.on(move |request: BrainBuildContext| {
        let BrainBuildContext { message, session_id, max_tokens, goal, .. } = request;
        build(Arc::clone(&this), window.clone(), Prompt { message, session_id, max_tokens, goal })
    });
}
