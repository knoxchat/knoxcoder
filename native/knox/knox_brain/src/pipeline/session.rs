// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What memory holds of one open conversation. Nothing of it is seen in another one, and it goes when the conversation is closed; the
//! working memory is saved then.

use super::attention;
use super::buffer::Buffer;
use super::goal::Goal;
use super::working_memory::{Saved, Source, WorkingMemory};
use crate::config::MemoryConfig;
use crate::extraction::topics::{Recent, Shift};
use crate::retrieval::tasks;
use crate::store::{Db, LOG};
use crate::types::{BrainTask, MemoryRef};
use anyhow::Result;
use knox_util::js;
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct Session {
    pub memory: WorkingMemory,
    pub goal: Goal,
    pub(super) buffer: Buffer,
    pub(crate) recent: Recent,
    /// Messages read by the rules, of which every fifth may be read by a model too.
    pub(crate) messages: usize,
    /// The task that the last new question opened.
    pub(crate) opened: Option<BrainTask>,
}

fn key(id: &str) -> String {
    format!("working_memory:{id}")
}

impl Session {
    pub fn new(config: &MemoryConfig, w: u64) -> Self {
        Self::with(WorkingMemory::new(config, w))
    }

    fn with(memory: WorkingMemory) -> Self {
        Self { memory, goal: Goal::default(), buffer: Buffer::default(), recent: Recent::default(), messages: 0, opened: None }
    }

    /// With the working memory that it was saved with (IMP-18).
    pub fn open(db: &Db, id: &str, w: u64) -> Result<Self> {
        let config = db.config();
        let saved: Option<String> = db.value("SELECT value FROM brain_config WHERE key = ?", [key(id)])?;
        let saved = saved.and_then(|text| {
            let parsed = serde_json::from_str::<Saved>(&text);
            parsed.inspect_err(|error| LOG.warn(format_args!("a saved working memory cannot be read: {error}"))).ok()
        });
        Ok(Self::with(saved.map_or_else(|| WorkingMemory::new(&config, w), |saved| WorkingMemory::restored(&config, w, saved))))
    }

    pub fn save(&mut self, db: &Db, id: &str) -> Result<()> {
        // A session that was deleted leaves nothing behind.
        db.run(
            "INSERT INTO brain_config (key, value, updated_at) SELECT ?1, ?2, datetime('now') WHERE EXISTS (SELECT 1 FROM brain_sessions WHERE id = ?3)
             ON CONFLICT(key) DO UPDATE SET value = ?2, updated_at = datetime('now')",
            (key(id), js::stringify(&self.memory.saved())?, id),
        )?;
        Ok(())
    }

    pub fn forget_saved(db: &Db, id: &str) -> Result<()> {
        db.run("DELETE FROM brain_config WHERE key = ?", [key(id)])?;
        Ok(())
    }

    /// Something that came in beside the chat (`ingestSensoryInput`).
    pub fn take_in(&mut self, text: &str, config: &MemoryConfig) {
        self.settle_buffer(config);
        self.buffer.add(text);
    }

    /// The start of a turn (`flushOnTurnBoundary`): what came in before is looked at, and this message waits for the next one.
    pub(crate) fn turn_begins(&mut self, message: &str, config: &MemoryConfig) {
        if let Some(before) = self.buffer.take() {
            self.memory.attend(&before, config);
        }
        self.buffer.add(message);
    }

    pub fn settle_buffer(&mut self, config: &MemoryConfig) {
        if let Some(text) = self.buffer.take_quiet(config.sensory_buffer_ms) {
            self.memory.attend(&text, config);
            attention::hold(&mut self.memory, &text, &attention::weigh(&text, "user"));
        }
    }

    pub fn buffered_tokens(&self) -> usize {
        self.buffer.tokens()
    }

    /// A recorded message, short: the scratchpad has the gist and not the transcript.
    pub(crate) fn hold_message(&mut self, id: i64, session_id: &str, role: &str, content: &str, importance: f64, config: &MemoryConfig) {
        const CHARS: usize = 500;
        self.memory.attend(content, config);
        let short = js::truncate(content, CHARS);
        let gist = if short.len() < content.len() { format!("{short}…") } else { content.into() };
        let details = serde_json::Map::from_iter([("session_id".to_owned(), session_id.into()), ("role".to_owned(), role.into())]);
        let source = if role == "user" { Source::User } else { Source::Episodic };
        self.memory.add(&format!("episodic:{id}"), &gist, source, importance.clamp(0.3, 1.0), Some(details));
    }

    /// Another topic starts with an empty scratchpad and without a goal (REL-06, `onTopicShift`).
    pub(crate) fn change_topic(&mut self, db: &Db, id: &str) -> Result<()> {
        self.memory.clear();
        self.goal.clear();
        tasks::on_topic_shift(db, id, self.opened.as_ref().map(|task| task.id.as_str()))
    }

    /// Ends the last topic of a conversation that is closed (`flushSessionTopics`).
    pub(crate) fn close_topic(&mut self, db: &Db, id: &str, last_index: i64) -> Result<Option<Shift>> {
        std::mem::take(&mut self.recent).close(db, id, last_index)
    }

    /// The memories in the scratchpad, which stay in the active tier.
    pub(crate) fn active(&self) -> HashSet<MemoryRef> {
        self.memory.refs()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TestBrain, session};

    #[test]
    fn it_is_saved_and_opened_again_for_its_own_id() {
        let brain = TestBrain::new();
        let db = brain.db();
        session(&db, "a");
        let config = db.config();
        let mut first = Session::open(&db, "a", 32_000).unwrap();
        first.hold_message(7, "a", "assistant", &"port 5173 ".repeat(80), 0.9, &config);
        first.save(&db, "a").unwrap();
        let mut again = Session::open(&db, "a", 32_000).unwrap();
        let items = again.memory.items();
        assert_eq!((items.len(), items[0].id.as_str(), items[0].source), (1, "episodic:7", Source::Episodic));
        assert!(items[0].content.ends_with('…') && js::len(&items[0].content) == 501);
        assert_eq!(again.active(), HashSet::from([MemoryRef::episodic(7)]));
        assert!(Session::open(&db, "b", 32_000).unwrap().memory.items().is_empty());
        Session::forget_saved(&db, "a").unwrap();
        assert!(Session::open(&db, "a", 32_000).unwrap().memory.items().is_empty());
    }

    #[test]
    fn a_deleted_conversation_is_not_saved_again_and_a_broken_state_is_empty() {
        let brain = TestBrain::new();
        let db = brain.db();
        let mut gone = Session::new(&db.config(), 32_000);
        gone.save(&db, "gone").unwrap();
        assert_eq!(db.count("SELECT COUNT(*) FROM brain_config WHERE key LIKE 'working_memory:%'", []).unwrap(), 0);
        db.run("INSERT INTO brain_config (key, value) VALUES ('working_memory:x', '{oops')", []).unwrap();
        assert!(Session::open(&db, "x", 32_000).unwrap().memory.items().is_empty());
    }

    #[test]
    fn a_turn_looks_at_what_came_in_before_it() {
        let brain = TestBrain::new();
        let config = brain.db().config();
        let mut session = Session::new(&config, 32_000);
        session.memory.add("a", "billing invoices are rendered nightly", Source::Semantic, 0.5, None);
        session.turn_begins("how are billing invoices rendered", &config);
        // It fades with the time that the test takes.
        assert!((0.49..=0.5).contains(&session.memory.items()[0].relevance), "the message itself waits");
        session.turn_begins("next", &config);
        assert!(session.memory.items()[0].relevance > 0.6);
        assert_eq!(session.buffered_tokens(), 1);
    }
}
