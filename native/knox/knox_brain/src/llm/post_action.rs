// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What to remember of an exchange or an action: the model names facts, entities and what worked.

use super::{Ask, LOG, reply, require_live};
use crate::graph;
use crate::provenance::MemorySrc;
use crate::slots::Slot;
use crate::store::{Db, learning, list, reconcile};
use crate::text::when::user_sentence_for;
use crate::text::words::content_words;
use crate::types::{AddEntityInput, LearnPatternInput, MemoryKind, MemoryRef, SemanticCategory, StoreInput};
use anyhow::Result;
use knox_util::js;
use serde_json::Value;

const ACTION_MAX: usize = 500;
const RESULT_MAX: usize = 2000;
const TITLE_MAX: usize = 100;
const CONTENT_MAX: usize = 2000;
const NEEDS: usize = 1000;
const MAX_TOKENS: u64 = 800;
/// Share of a paraphrase that a sentence of the user has to hold to stand for it.
const SAME_SENTENCE: f64 = 0.6;

#[derive(Clone, Copy, Debug, Default)]
pub struct Exchange<'a> {
    /// What the user said, or the action.
    pub action: &'a str,
    pub result: &'a str,
    pub session_id: Option<&'a str>,
    /// NEW-02: the turns of the exchange and the memories that the reply used.
    pub derived_from: &'a [MemoryRef],
    /// Shown in the prompt but not used: they limit the trust, they are not sources.
    pub trust_sources: &'a [MemoryRef],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Remembered {
    pub memories: usize,
    pub entities: usize,
    pub patterns: usize,
    pub llm_used: bool,
}

fn prompt(exchange: &Exchange<'_>) -> String {
    format!(
        r#"Analyze the following action and its result. Determine what should be remembered for future reference.

Action: {}
Result: {}

Return a JSON object with:
{{
  "memories": [
    {{
      "category": "fact|preference|decision|insight|code_pattern|error_fix|project_context|workflow",
      "title": "brief title (max 80 chars)",
      "content": "what to remember",
      "importance": 0.0-1.0,
      "slot": {{"subject": "what the fact is about, e.g. project", "attribute": "which property, e.g. package manager", "single": true}} or null
    }}
  ],
  "entities": [
    {{
      "name": "entity name",
      "type": "person|organization|technology|concept|project|file|function|class",
      "description": "brief description"
    }}
  ],
  "pattern": {{
    "goal_type": "coding|analysis|research|debugging|documentation|other",
    "signature": "brief pattern name",
    "description": "what approach worked/failed",
    "success": true
  }} or null
}}

Give "slot" only when the memory states the value of one attribute of one thing (the project's package manager, the user's city). "single" is true when the attribute has one value at a time, false when values coexist (libraries used). Otherwise use null.

Only return the JSON, no other text. If nothing is worth remembering, return {{"memories":[],"entities":[],"pattern":null}}."#,
        js::truncate(exchange.action, ACTION_MAX),
        js::truncate(exchange.result, RESULT_MAX)
    )
}

/// Asks the model what to remember and stores it (`llmPostActionMemory`). Nothing without a model or with
/// `llm_post_action_memory_enabled` off.
pub async fn remember(ask: &Ask<'_>, exchange: &Exchange<'_>) -> Remembered {
    if !ask.config().llm_post_action_memory_enabled {
        return Remembered::default();
    }
    match ask.complete(&prompt(exchange), NEEDS, MAX_TOKENS).await.and_then(|answer| Ok(write(&*ask.brain.db()?, exchange, &answer)?)) {
        Ok(remembered) => remembered,
        Err(reason) => {
            reason.note("nothing is remembered of an exchange");
            Remembered::default()
        }
    }
}

fn write(db: &Db, exchange: &Exchange<'_>, answer: &str) -> Result<Remembered> {
    let mut done = Remembered { llm_used: true, ..Remembered::default() };
    let answer = reply::json(answer).unwrap_or_default();
    if !answer.get("memories").is_some_and(Value::is_array) {
        return Ok(done);
    }
    db.atomic(|| {
        require_live(db, exchange.derived_from)?;
        let turns_of_user = user_turns(db, exchange.derived_from)?;
        for memory in reply::list(&answer, "memories").iter().filter_map(|item| fact(item, exchange, &turns_of_user)) {
            // One that the store refuses, say because it tries to give orders, does not take the others with it.
            match db.atomic(|| reconcile::store(db, &memory)) {
                Ok(stored) => done.memories += usize::from(!stored.is_duplicate()),
                Err(error) => LOG.warn(format_args!("a memory was not stored: {error:#}")),
            }
        }
        for entity in reply::list(&answer, "entities") {
            if let (Some(name), Some(entity_type)) = (reply::text(entity, "name"), reply::text(entity, "type")) {
                let description = reply::text(entity, "description").unwrap_or_default().into();
                let new = AddEntityInput {
                    name: name.into(),
                    entity_type: entity_type.into(),
                    description: Some(description),
                    confidence: Some(0.8),
                    ..AddEntityInput::default()
                };
                graph::add(db, &new)?;
                done.entities += 1;
            }
        }
        if let Some((pattern, signature)) = answer.get("pattern").and_then(|pattern| Some((pattern, reply::text(pattern, "signature")?))) {
            let new = LearnPatternInput {
                goal_type: pattern.get("goal_type").and_then(Value::as_str).unwrap_or("other").into(),
                pattern_signature: signature.into(),
                description: reply::text(pattern, "description").unwrap_or_default().into(),
                success: pattern.get("success") != Some(&Value::Bool(false)),
                tokens_used: Some(0.0),
                metadata: None,
            };
            learning::add_pattern(db, &new)?;
            done.patterns += 1;
        }
        Ok(done)
    })
}

/// The turns among `sources` that the user wrote.
fn user_turns(db: &Db, sources: &[MemoryRef]) -> Result<Vec<MemoryRef>> {
    let turns = sources.iter().filter(|source| source.kind == MemoryKind::Episodic).map(|source| source.id);
    let ids: Vec<i64> = db.values("SELECT id FROM brain_episodic WHERE role = 'user' AND id IN (SELECT value FROM json_each(?))", [list(turns)])?;
    Ok(ids.into_iter().map(MemoryRef::episodic).collect())
}

/// `None` for what is no fact: without a real title and content, or of a category that does not exist.
fn fact(item: &Value, exchange: &Exchange<'_>, turns_of_user: &[MemoryRef]) -> Option<StoreInput> {
    let text = |key: &str, max| Some(js::truncate(js::trim(item.get(key)?.as_str()?), max));
    let (title, content) = (text("title", TITLE_MAX)?, text("content", CONTENT_MAX)?);
    if js::len(title) < 3 || js::len(content) < 8 {
        return None;
    }
    let category = match item.get("category") {
        Some(Value::String(category)) if !category.is_empty() => SemanticCategory::parse(category)?,
        None | Some(Value::Null | Value::String(_)) => SemanticCategory::Fact,
        Some(_) => return None,
    };
    // NEW-03: what the user stated is kept in the user's words, with the user's trust. It comes from the message of the user
    // alone: the reply and the memories in the prompt neither made it nor limit its trust. The paraphrase of the model is
    // kept only when no one sentence of the message says it.
    let own = user_sentence_for(exchange.action, content, content_words, SAME_SENTENCE);
    let content = own.unwrap_or(content);
    // FIX-11: no check for something similar here. The store decides: a changed fact ("use pnpm" after "use npm") looks like
    // the one before it, and skipping it kept the old value.
    Some(StoreInput {
        category,
        title: title.into(),
        content: content.into(),
        keywords: Some(keywords(&format!("{title} {content}"))),
        importance: Some(reply::share(item, "importance").unwrap_or(0.6)),
        session_id: exchange.session_id.map(str::to_owned),
        src: own.map(|_| MemorySrc::User),
        slot: item.get("slot").and_then(Slot::from_json).map(Slot::into),
        derived_from: if own.is_some() { turns_of_user } else { exchange.derived_from }.to_vec(),
        trust_sources: if own.is_some() { &[] } else { exchange.trust_sources }.to_vec(),
        ..StoreInput::default()
    })
}

/// The first words of a text that say something (`LlmMemoryService.extractKeywords`).
pub(super) fn keywords(text: &str) -> String {
    const FILLER: [&str; 48] = [
        "the", "a", "an", "is", "are", "was", "were", "be", "been", "have", "has", "had", "do", "does", "did", "will", "would", "could", "should", "to", "of",
        "in", "for", "on", "with", "at", "by", "from", "as", "this", "that", "it", "its", "i", "me", "my", "we", "you", "and", "or", "but", "not", "can",
        "may", "just", "also", "than", "then",
    ];
    let text = text.to_lowercase();
    let words = text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'));
    words.filter(|word| word.len() > 2 && !FILLER.contains(word)).take(15).collect::<Vec<_>>().join(", ")
}
