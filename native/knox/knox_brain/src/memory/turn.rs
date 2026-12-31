// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A turn of a chat: its messages are recorded, and what it taught is learned once (`manager/episodic.ts`, `host/extension/nativeTurn.ts`).

use super::context::PipelineRun;
use super::events::News;
use super::{Inner, LOG, Memory, Start};
use crate::credit::{self, Settled};
use crate::extraction::{self, Message, Turn as Parts, rules};
use crate::llm;
use crate::pipeline::after::Said;
use crate::post_turn::{self, Turn, TurnParts, Written};
use crate::sleep::{Cycle, SleepParts};
use crate::store::episodic::{self, NewTurn};
use crate::types::{EpisodicType, MemoryRef};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::CancellationToken;
use knox_util::js;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

/// A message to record (`recordMessage`). [`NewMessage::new`] has the defaults.
#[derive(Clone, Copy, Debug)]
pub struct NewMessage<'a> {
    pub session_id: &'a str,
    pub role: &'a str,
    pub content: &'a str,
    /// Else a message of the user or of the assistant.
    pub kind: Option<EpisodicType>,
    /// Else a quarter of the characters.
    pub tokens: Option<u64>,
    /// Else a rule decides.
    pub importance: Option<f64>,
    pub metadata: Option<&'a Map<String, Value>>,
}

impl<'a> NewMessage<'a> {
    pub fn new(session_id: &'a str, role: &'a str, content: &'a str) -> Self {
        Self { session_id, role, content, kind: None, tokens: None, importance: None, metadata: None }
    }
}

/// A turn that is over.
#[derive(Clone, Copy, Debug, Default)]
pub struct FinishedTurn<'a> {
    /// `succeeded` and `user_corrected` are what the tests and builds of the turn say ([`crate::soul::outcome`]).
    pub turn: Turn<'a>,
    /// The user stopped it. What was said is recorded; nothing is credited to a memory or learned from half an answer.
    pub is_cancelled: bool,
}

/// Which turns were written, so that one is written once although the end of it is told twice.
#[derive(Debug, Default)]
pub(super) struct Finished(HashMap<String, Last>);

#[derive(Debug, Default)]
struct Last {
    turn_id: Option<String>,
    said: Option<[String; 3]>,
    /// Something new began after it.
    begun: bool,
}

impl Finished {
    /// A message of the user or a prompt: what comes next is another turn, also when it says the same.
    pub fn begin(&mut self, session_id: &str) {
        self.0.entry(session_id.into()).or_default().begun = true;
    }

    /// Whether the turn was not written yet. It counts as written now.
    fn take(&mut self, turn: &Turn<'_>) -> bool {
        let last = self.0.entry(turn.session_id.into()).or_default();
        let said = [turn.user_message, turn.assistant_message, turn.tool_summary].map(str::to_owned);
        let is_same_id = turn.turn_id.is_some() && last.turn_id.as_deref() == turn.turn_id;
        if is_same_id || (!last.begun && last.said.as_ref() == Some(&said)) {
            return false;
        }
        *last = Last { turn_id: turn.turn_id.map(str::to_owned), said: Some(said), begun: false };
        true
    }

    pub fn close(&mut self, session_id: &str) {
        self.0.remove(session_id);
    }
}

impl Memory {
    /// The user sent a message: makes the conversation the open one and records it (`startNativeTurn`).
    pub fn start_turn(&self, start: &Start<'_>) -> Result<()> {
        if !self.is_enabled() {
            return Ok(());
        }
        self.inner.telling(|news| {
            self.inner.track(start, true, news)?;
            if !start.user_message.is_empty() {
                self.inner.record(&NewMessage::new(start.session_id, "user", start.user_message), news)?;
            }
            Ok(())
        })
    }

    /// Records a message and learns what it states; its id, or `None` while memory is off (FIX-05).
    pub fn record_message(&self, message: &NewMessage<'_>) -> Result<Option<i64>> {
        if !self.is_enabled() {
            return Ok(None);
        }
        self.inner.telling(|news| self.inner.record(message, news))
    }

    /// The model answered: records the answer, settles which memories helped, and keeps what the turn states (`finishNativeTurn`). It does
    /// so once for each turn. Run it beside the chat; it may ask a model.
    pub async fn finish_turn(&self, finished: &FinishedTurn<'_>) -> Result<Written> {
        let turn = &finished.turn;
        let nothing = Written { skipped: true, ..Written::default() };
        let id = js::trim(turn.session_id);
        let is_empty = [turn.user_message, turn.assistant_message, turn.tool_summary].iter().all(|part| js::trim(part).is_empty());
        if !self.is_enabled() || id.is_empty() || self.inner.is_deleted(id) || !self.inner.finished.lock().take(turn) {
            return Ok(nothing);
        }
        let was_open = self.inner.is_open(id);
        let written = self.write_turn(finished, is_empty).await;
        if !was_open {
            self.inner.put_away(id)?;
        }
        written
    }

    async fn write_turn(&self, finished: &FinishedTurn<'_>, is_empty: bool) -> Result<Written> {
        let turn = &finished.turn;
        let id = turn.session_id;
        if !js::trim(turn.assistant_message).is_empty() {
            // The answer has a row of its own; a turn that could not be recorded can still be learned from.
            let recorded = self.inner.telling(|news| self.inner.record(&NewMessage::new(id, "assistant", turn.assistant_message), news));
            if let Err(error) = recorded {
                LOG.warn(format_args!("an answer was not recorded: {error:#}"));
            }
        }
        if finished.is_cancelled || is_empty {
            self.inner.prompts.lock().discard(Some(id));
            return Ok(Written { skipped: true, ..Written::default() });
        }
        post_turn::write(&self.inner.ask(), self.sleeper(), &self.inner, turn).await
    }

    /// A recipe that the next prompt of a conversation has as a hint, or the last one had (MEM-17). It is credited or charged with it.
    pub fn note_recipe(&self, session_id: Option<&str>, recipe_id: &str, title: &str) {
        self.inner.prompts.lock().note_recipe(session_id, credit::recipe_item(recipe_id, title, "recipe-hint"));
    }
}

impl Inner {
    /// Records a message; its id. A conversation that was deleted meanwhile does not come back.
    pub(super) fn record(self: &Arc<Self>, message: &NewMessage<'_>, news: &mut News) -> Result<Option<i64>> {
        let NewMessage { session_id: id, role, content, .. } = *message;
        if self.is_deleted(id) {
            return Ok(None);
        }
        let importance = message.importance.unwrap_or_else(|| llm::estimate_importance(content, role));
        let is_said = matches!(role, "user" | "assistant");
        let row = {
            let db = self.db()?;
            let kind = message.kind.unwrap_or(if role == "user" { EpisodicType::UserMessage } else { EpisodicType::AssistantMessage });
            let tokens = message.tokens.map_or_else(|| js::len(content).div_ceil(4) as i64, |tokens| tokens as i64);
            let turn = NewTurn {
                session_id: id,
                kind,
                role,
                content,
                token_count: tokens,
                importance: Some(importance),
                metadata: message.metadata.cloned().unwrap_or_default(),
                ..NewTurn::default()
            };
            episodic::add(&db, &turn)?
        };
        news.changed();
        if role == "user" {
            self.finished.lock().begin(id);
        }
        if is_said {
            let config = self.brain.config();
            self.with_session(id, |session| session.hold_message(row, id, role, content, importance, &config))?;
            // What a message teaches is extra: it is recorded already.
            if let Err(error) = self.read_message(id, role, content, Some(row), news) {
                LOG.warn(format_args!("nothing was learned from a message: {error:#}"));
            }
        }
        Ok(Some(row))
    }

    /// Learns by rules what a message states, and sees whether it began another topic (`autoExtract`).
    pub(super) fn read_message(self: &Arc<Self>, id: &str, role: &str, content: &str, row: Option<i64>, news: &mut News) -> Result<extraction::Extracted> {
        let config = self.brain.config();
        if !config.auto_extract_enabled {
            return Ok(extraction::Extracted::default());
        }
        let learned = self.with_session(id, |session| {
            let db = self.db()?;
            let message = Message { session_id: id, role, content, src: None, row };
            let learned = extraction::read(&db, &message, &mut session.messages, &mut session.opened)?;
            if learned.facts > 0 || learned.entities > 0 {
                let data = json!({ "session_id": id, "semantic_count": learned.facts, "entity_count": learned.entities });
                news.happened(&db, "auto_extract:completed", data);
            }
            let shift = match row {
                Some(row) => session.recent.note(&db, id, content, row)?,
                None => None,
            };
            if let Some(shift) = shift {
                session.change_topic(&db, id)?;
                let data = json!({ "session_id": id, "topic": shift.topic, "keywords": shift.keywords, "confidence": shift.confidence });
                news.happened(&db, "topic:detected", data);
            }
            anyhow::Ok(learned)
        })??;
        if learned.wants_model && config.llm_entity_extraction_enabled && self.model.is_set() {
            let (inner, content, source) = (self.clone(), content.to_owned(), row.map(MemoryRef::episodic));
            self.in_background(async move {
                if let Err(error) = llm::extract_entities(&inner.ask(), &content, source).await {
                    LOG.warn(format_args!("no entities from the model: {error:#}"));
                }
            });
        }
        Ok(learned)
    }

    /// Settles the answer of a conversation against what it was shown (`attributeTurn`), once: the next turn has a prompt of its own.
    pub(super) fn settle(&self, turn: &Turn<'_>) -> Result<Settled> {
        let id = Some(js::trim(turn.session_id)).filter(|id| !id.is_empty());
        let active = self.active();
        let (shown_as, items) = self.prompts.lock().take(id);
        let given = turn.turn_id.map(js::trim).filter(|id| !id.is_empty()).map(str::to_owned);
        let turn_id = given.or(shown_as).unwrap_or_else(|| credit::turn_id(id));
        let turn = credit::Turn {
            id: &turn_id,
            session_id: id,
            user_message: turn.user_message,
            answer: turn.assistant_message,
            tool_summary: turn.tool_summary,
            succeeded: turn.succeeded,
            user_corrected: turn.user_corrected.unwrap_or(false),
            recipe_hint: turn.recipe_hint.unwrap_or_default(),
        };
        credit::settle(&*self.db()?, &turn, &items, &active)
    }
}

#[async_trait]
impl TurnParts for Arc<Inner> {
    type Attribution = Settled;

    fn shown(&self, session_id: &str) -> Vec<MemoryRef> {
        self.prompts.lock().sources(Some(session_id))
    }

    fn attribute(&self, turn: &Turn<'_>) -> Result<Settled> {
        let settled = self.settle(turn)?;
        self.plan_probe(turn, &settled);
        Ok(settled)
    }

    fn is_empty(&self, turn: &Turn<'_>, min_chars: f64) -> bool {
        rules::is_empty_turn(turn.user_message, turn.assistant_message, turn.tool_summary, min_chars)
    }

    /// The user may look at another conversation by now, which stays the open one.
    fn track_session(&self, turn: &Turn<'_>) -> Result<()> {
        if self.is_deleted(turn.session_id) {
            return Ok(());
        }
        let start = Start { session_id: turn.session_id, title: turn.title, folder: turn.workspace_dir, user_message: "" };
        self.telling(|news| self.track(&start, false, news))
    }

    async fn write_by_rules(&self, turn: &Turn<'_>, attribution: Option<Settled>) -> Result<usize> {
        if self.is_deleted(turn.session_id) {
            return Ok(0);
        }
        let parts = Parts { user: turn.user_message, assistant: turn.assistant_message, tools: turn.tool_summary };
        let text = [turn.user_message, turn.assistant_message].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n");
        let said = Said { text: &text, role: "assistant", parts };
        let PipelineRun { extracted, .. } = self.telling(|news| self.after_turn(turn, &said, attribution, news))?;
        Ok(extracted.map_or(0, |learned| learned.facts + learned.entities))
    }
}

#[async_trait]
impl SleepParts for Inner {
    fn active(&self) -> HashSet<MemoryRef> {
        Inner::active(self)
    }

    async fn finish_ablations(&self, cancel: &CancellationToken) -> Result<()> {
        self.run_probes(cancel).await;
        Ok(())
    }

    async fn after_cycle(&self, _cycle: &Cycle) -> Result<()> {
        self.host.after_sleep(&self.brain, self).await
    }

    fn before_consolidation(&self) -> Result<()> {
        self.care.before_consolidation()
    }

    fn consolidated(&self, cycle: &Cycle, took: Duration) {
        self.care.consolidated(cycle, took);
        let mut news = News::default();
        news.told(
            "consolidation:completed",
            json!({
                "promoted": cycle.promoted, "demoted": cycle.demoted, "pruned": cycle.pruned, "replayed": cycle.replayed,
                "strengthened": cycle.strengthened, "distilled": cycle.distilled, "edges_strengthened": cycle.edges_strengthened,
                "compressed": cycle.compressed, "sub_phases": cycle.sub_phases, "duration_ms": took.as_millis() as u64,
            }),
        );
        self.listeners.tell(news);
    }

    fn before_close(&self, session_id: &str) -> Result<()> {
        self.end(session_id)
    }
}
