// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a session is about (REL-05) and what it works on (REL-13).

use super::Db;
use crate::types::{BrainTask, SessionTopic};
use anyhow::{Context as _, Result};
use knox_util::{clock, crypto, js};

/// A topic that was found in the messages `start..=end` of a session.
#[derive(Clone, Debug, Default)]
pub struct NewTopic<'a> {
    pub session_id: &'a str,
    pub topic: &'a str,
    /// Separated by commas.
    pub keywords: &'a str,
    pub start: i64,
    pub end: i64,
    pub confidence: f64,
}

pub fn add_topic(db: &Db, new: &NewTopic<'_>) -> Result<i64> {
    db.insert(
        "INSERT INTO brain_session_topics (session_id, topic, keywords, message_range_start, message_range_end, confidence) VALUES (?, ?, ?, ?, ?, ?)",
        (new.session_id, new.topic, new.keywords, new.start, new.end, new.confidence),
    )
}

pub fn topics(db: &Db, session_id: &str) -> Result<Vec<SessionTopic>> {
    db.rows("SELECT * FROM brain_session_topics WHERE session_id = ? ORDER BY message_range_start ASC", [session_id])
}

pub fn latest_topic(db: &Db, session_id: &str) -> Result<Option<SessionTopic>> {
    db.row("SELECT * FROM brain_session_topics WHERE session_id = ? ORDER BY id DESC LIMIT 1", [session_id])
}

/// The topic at hand. A session without one gets it from `topic` or from the keywords, so that what is learned now can
/// name it.
pub fn current_topic(db: &Db, session_id: &str, topic: &str, keywords: &str) -> Result<SessionTopic> {
    if let Some(topic) = latest_topic(db, session_id)? {
        return Ok(topic);
    }
    let keywords = js::trim(keywords);
    let mut name = js::trim(topic).to_owned();
    if name.is_empty() {
        let words = keywords.split(|c| c == ',' || js::is_space(c)).filter(|word| js::len(word) > 2).take(4);
        let capitalized = words.map(|word| {
            let mut chars = word.chars();
            chars.next().map(|first| first.to_uppercase().chain(chars).collect::<String>()).unwrap_or_default()
        });
        name = capitalized.collect::<Vec<_>>().join(" / ");
    }
    if name.is_empty() {
        name = "Current".into();
    }
    let new = NewTopic { session_id, topic: &name, keywords, confidence: 0.4, ..NewTopic::default() };
    Ok(SessionTopic {
        id: add_topic(db, &new)?,
        session_id: session_id.into(),
        topic: name.clone(),
        keywords: keywords.into(),
        message_range_start: 0,
        message_range_end: 0,
        confidence: new.confidence,
        created_at: clock::now_iso(),
    })
}

pub fn open_task(db: &Db, session_id: &str, title: &str, topic_id: Option<i64>) -> Result<BrainTask> {
    let id = crypto::uuid();
    db.run("INSERT INTO brain_tasks (id, session_id, topic_id, title, opened_at) VALUES (?, ?, ?, ?, datetime('now'))", (&id, session_id, topic_id, title))?;
    db.row("SELECT * FROM brain_tasks WHERE id = ?", [&id])?.context("the new task is gone")
}

/// The task that is open. Two may start within a second, so the row decides.
pub fn current_task(db: &Db, session_id: &str) -> Result<Option<BrainTask>> {
    db.row("SELECT * FROM brain_tasks WHERE session_id = ? AND closed_at IS NULL ORDER BY opened_at DESC, rowid DESC LIMIT 1", [session_id])
}

pub fn close_task(db: &Db, task_id: &str) -> Result<()> {
    db.run("UPDATE brain_tasks SET closed_at = datetime('now') WHERE id = ? AND closed_at IS NULL", [task_id])?;
    Ok(())
}

pub fn set_task_topic(db: &Db, task_id: &str, topic_id: i64) -> Result<()> {
    db.run("UPDATE brain_tasks SET topic_id = ? WHERE id = ?", (topic_id, task_id))?;
    Ok(())
}

pub fn tasks(db: &Db, session_id: &str) -> Result<Vec<BrainTask>> {
    db.rows("SELECT * FROM brain_tasks WHERE session_id = ? ORDER BY rowid ASC", [session_id])
}
