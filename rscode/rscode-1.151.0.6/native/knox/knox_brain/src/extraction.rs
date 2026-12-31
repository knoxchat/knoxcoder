// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What is kept of a conversation without asking a model (`AutoMemory.ts`): the facts that a message states, the things that it names,
//! and the topics.

pub mod rules;
pub mod topics;

use crate::graph;
use crate::provenance::MemorySrc;
use crate::retrieval::tasks;
use crate::store::{Db, LOG, reconcile, topics as topic_rows};
use crate::text::words::{Intent, detect_intent};
use crate::types::{BrainTask, MemoryRef};
use anyhow::Result;
use knox_util::js;
use serde::Serialize;

/// A shorter message without a statement is not looked at.
const CHARS_MIN: usize = 30;
/// A model reads every fifth message, when it has some length.
const MODEL_EVERY: usize = 5;
const MODEL_CHARS_MIN: usize = 100;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Extracted {
    #[serde(rename = "semantic_count")]
    pub facts: usize,
    #[serde(rename = "entity_count")]
    pub entities: usize,
    /// A model should read the message as well.
    #[serde(skip)]
    pub wants_model: bool,
}

/// A message to read.
#[derive(Clone, Copy, Debug)]
pub struct Message<'a> {
    pub session_id: &'a str,
    pub role: &'a str,
    pub content: &'a str,
    /// Where it is from, when that is not what the role says: `tool` for the output of tools (MEM-47).
    pub src: Option<MemorySrc>,
    /// Its row. What is learned from it is forgotten with it (NEW-02).
    pub row: Option<i64>,
}

/// Keeps what a message states and names. `messages` counts those of the conversation that were read. `opened` gets the task that it began,
/// if it did.
pub fn read(db: &Db, message: &Message<'_>, messages: &mut usize, opened: &mut Option<BrainTask>) -> Result<Extracted> {
    let Message { session_id, role, content, .. } = *message;
    let mut facts = rules::extract(content, role);
    if facts.is_empty() && js::len(content) < CHARS_MIN {
        return Ok(Extracted::default());
    }
    *messages += 1;
    let mut done = Extracted { wants_model: messages.is_multiple_of(MODEL_EVERY) && js::len(content) > MODEL_CHARS_MIN, ..Extracted::default() };
    let row = message.row.filter(|row| *row > 0).map(MemoryRef::episodic);
    let named = graph::extract_and_store(db, content, row)?;
    done.entities = named.added + named.updated;

    let topic = match facts.first() {
        Some(first) => {
            let keywords: Vec<&str> = facts.iter().filter_map(|fact| fact.keywords.as_deref()).collect();
            Some(topic_rows::current_topic(db, session_id, &first.title, &keywords.join(", "))?.id)
        }
        None => None,
    };
    // The turn has opened a task already, unless the message came another way.
    let mut task = topic_rows::current_task(db, session_id)?;
    if task.is_none() && role == "user" {
        let intent = detect_intent(content, "", db.config().topic_shift_jaccard);
        task = Some(tasks::of_turn(db, session_id, content, Some(intent))?);
        if intent != Intent::Continuation {
            opened.clone_from(&task);
        }
    }
    for fact in &mut facts {
        fact.session_id = Some(session_id.into());
        fact.topic_id = topic;
        fact.task_id = task.as_ref().map(|task| task.id.clone());
        fact.src = Some(message.src.unwrap_or_else(|| MemorySrc::from_role(role, "")));
        fact.derived_from.extend(row);
        if !named.entities.is_empty() {
            fact.keywords = Some(graph::merge_keywords(fact.keywords.as_deref().unwrap_or_default(), &fact.title, &fact.content, &named.entities));
        }
        match reconcile::store(db, fact) {
            Ok(stored) => done.facts += usize::from(!stored.is_duplicate()),
            // FIX-14: one that the scanner refuses does not cost the others.
            Err(error) => LOG.debug(format_args!("a statement was not kept: {error:#}")),
        }
    }
    Ok(done)
}

/// The parts of a turn, each read for itself (REL-08).
#[derive(Clone, Copy, Debug, Default)]
pub struct Turn<'a> {
    pub user: &'a str,
    pub assistant: &'a str,
    /// Only read when it tells of a fix.
    pub tools: &'a str,
}

/// `extractTurn`.
pub fn read_turn(db: &Db, session_id: &str, turn: &Turn<'_>, messages: &mut usize, opened: &mut Option<BrainTask>) -> Result<Extracted> {
    let tools = if rules::looks_like_fix(turn.tools) { turn.tools } else { "" };
    let mut total = Extracted::default();
    for (content, role, src) in [(turn.user, "user", None), (turn.assistant, "assistant", None), (tools, "assistant", Some(MemorySrc::Tool))] {
        let content = js::trim(content);
        if !content.is_empty() {
            let done = read(db, &Message { session_id, role, content, src, row: None }, messages, opened)?;
            total.facts += done.facts;
            total.entities += done.entities;
            total.wants_model |= done.wants_model;
        }
    }
    Ok(total)
}

#[cfg(test)]
mod tests;
