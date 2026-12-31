// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! REL-15: an insight for each word that recurs in several conversations about one topic. One word alone never joins
//! conversations that have no topic.

use super::{Cancelled, done, rest};
use crate::entity_names::is_common_noun;
use crate::llm::Ask;
use crate::store::{Db, derivation, like, list, semantic, topics, tree};
use crate::text::words::content_words;
use crate::types::{MemoryRef, SemanticCategory, SessionTopic, StoreInput};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::js;

const SESSIONS_MAX: i64 = 20;
const TURNS_PER_SESSION: i64 = 30;
/// Conversations of a topic that a word has to recur in.
const SESSIONS_MIN: usize = 3;
const WORDS_PER_TOPIC: usize = 10;
const QUOTES_MAX: usize = 3;

/// Conversations about one topic, and in which of them each word was said more than once.
#[derive(Default)]
struct Cluster {
    topic_id: Option<i64>,
    words: IndexMap<String, Vec<String>>,
}

/// Two topics with the same name and keywords are one; a conversation without a topic stays by itself.
fn cluster_key(session_id: &str, topic: Option<&SessionTopic>) -> String {
    let Some(topic) = topic else { return format!("session:{session_id}") };
    let label = topic.topic.to_lowercase();
    let label: Vec<&str> = label.split(js::is_space).filter(|word| !word.is_empty()).collect();
    let mut keywords: Vec<String> = topic.keywords.split(',').map(|word| js::trim(word).to_lowercase()).filter(|word| !word.is_empty()).collect();
    keywords.sort();
    format!("topic:{}|{}", label.join(" "), keywords.join(","))
}

fn clusters(db: &Db) -> Result<Vec<Cluster>> {
    let sessions: Vec<String> = db.values(
        "SELECT DISTINCT session_id FROM brain_episodic WHERE tier IN ('warm', 'cold') AND created_at > datetime('now', '-30 days') LIMIT ?",
        [SESSIONS_MAX],
    )?;
    if sessions.len() < 2 {
        return Ok(Vec::new());
    }
    let mut clusters: IndexMap<String, Cluster> = IndexMap::new();
    for session in sessions {
        let topic = topics::latest_topic(db, &session)?;
        let cluster =
            clusters.entry(cluster_key(&session, topic.as_ref())).or_insert_with(|| Cluster { topic_id: topic.map(|topic| topic.id), ..Cluster::default() });
        let turns: Vec<String> = db.values(
            "SELECT content FROM brain_episodic WHERE session_id = ? AND role IN ('user', 'assistant') AND tombstoned_at IS NULL
              ORDER BY importance_score DESC LIMIT ?",
            (&session, TURNS_PER_SESSION),
        )?;
        let mut counts: IndexMap<String, usize> = IndexMap::new();
        for word in turns.iter().flat_map(|turn| content_words(turn)).filter(|word| js::len(word) > 3 && !is_common_noun(word)) {
            *counts.entry(word).or_default() += 1;
        }
        for (word, _) in counts.into_iter().filter(|(_, count)| *count >= 2) {
            cluster.words.entry(word).or_default().push(session.clone());
        }
    }
    Ok(clusters.into_values().collect())
}

/// Writes the insights (`remDistill`); how many.
pub async fn run(ask: &Ask<'_>) -> Result<usize, Cancelled> {
    const WHAT: &str = "distilling what recurs";
    let mut distilled = 0;
    for cluster in done(WHAT, ask.brain.db().and_then(|db| clusters(&db))) {
        let mut words: Vec<_> = cluster.words.into_iter().filter(|(_, sessions)| sessions.len() >= SESSIONS_MIN).collect();
        words.sort_by_key(|(_, sessions)| std::cmp::Reverse(sessions.len()));
        for (word, sessions) in words.iter().take(WORDS_PER_TOPIC) {
            distilled += usize::from(done(WHAT, ask.brain.db().and_then(|db| write(&db, word, sessions, cluster.topic_id))));
            rest(ask.cancel).await?;
        }
    }
    Ok(distilled)
}

/// False when there is an insight about the word already, or too little to quote.
fn write(db: &Db, word: &str, sessions: &[String], topic_id: Option<i64>) -> Result<bool> {
    db.atomic(|| {
        let known = db.exists(
            r"SELECT 1 FROM brain_semantic WHERE LOWER(keywords) LIKE ? ESCAPE '\' AND category = 'insight' AND topic_id IS ?",
            (like(word), topic_id),
        )?;
        if known {
            return Ok(false);
        }
        let mut sources: Vec<(MemoryRef, String)> = Vec::new();
        for session in sessions {
            let turns: Vec<(i64, String)> = db.rows(
                r"SELECT id, content FROM brain_episodic WHERE session_id = ? AND LOWER(content) LIKE ? ESCAPE '\' AND tombstoned_at IS NULL
                   ORDER BY importance_score DESC LIMIT 5",
                (session, like(word)),
            )?;
            sources.extend(turns.into_iter().map(|(id, content)| (MemoryRef::episodic(id), content)));
        }
        if sources.len() < 2 {
            return Ok(false);
        }
        let quotes = sources.iter().take(QUOTES_MAX).enumerate().map(|(at, (_, text))| format!("  {}. {}", at + 1, js::truncate(text, 200)));
        let quotes = quotes.collect::<Vec<_>>().join("\n");
        let content = format!("This topic appears across {} conversation sessions. Key references:\n{quotes}", sessions.len());
        let turns: Vec<MemoryRef> = sources.iter().map(|(turn, _)| *turn).collect();
        let insight = StoreInput {
            category: SemanticCategory::Insight,
            title: format!("Recurring pattern: {word}"),
            content: content.clone(),
            keywords: Some(word.into()),
            importance: Some(0.6 + (sessions.len() as f64 * 0.05).min(0.3)),
            session_id: sessions.first().cloned(),
            topic_id,
            summary_of: turns.clone(),
            ..StoreInput::default()
        };
        let id = semantic::insert(db, &insight)?;
        tree::add_summary(db, &content, sources)?;
        // NEW-02: it quotes these turns, so it goes with them.
        derivation::add(db, id, &turns)?;
        db.run(
            "UPDATE brain_episodic SET parent_id = ? WHERE id IN (SELECT value FROM json_each(?)) AND parent_id IS NULL",
            (id, list(turns.iter().map(|turn| turn.id))),
        )?;
        Ok(true)
    })
}
