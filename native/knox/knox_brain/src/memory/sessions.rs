// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The conversations: which are open, which one the user looks at, and what happens to one that is closed or deleted
//! (`manager/sessions.ts`, the working memory of `manager/runtime.ts`).

use super::events::News;
use super::{Inner, LOG, Memory, OPEN_MAX, Open};
use crate::pipeline::session::Session;
use crate::pipeline::working_memory::{Source, WorkingMemory};
use crate::store::batch::Target;
use crate::store::organization;
use crate::store::sessions::{self, SessionUpdate};
use crate::types::{MemoryKind, MemoryRef};
use crate::{llm, session_end};
use anyhow::Result;
use knox_types::protocol::core::SessionAsContext;
use knox_util::js;
use parking_lot::Mutex;
use serde_json::{Map, json};
use std::collections::HashSet;
use std::sync::Arc;

/// Facts that another conversation brings along.
const FACTS_AS_CONTEXT: i64 = 8;
/// Those of them that go into the working memory too.
const FACTS_HELD: usize = 5;

/// The conversation of a turn.
#[derive(Clone, Copy, Debug, Default)]
pub struct Start<'a> {
    pub session_id: &'a str,
    pub title: &'a str,
    /// The folder of the project.
    pub folder: &'a str,
    pub user_message: &'a str,
}

impl Memory {
    /// The user opened a conversation or went to another one (`trackSession`). What the one before has in mind is saved.
    pub fn open_session(&self, session_id: &str, title: &str, folder: &str) -> Result<()> {
        if !self.is_enabled() {
            return Ok(());
        }
        self.inner.telling(|news| self.inner.track(&Start { session_id, title, folder, user_message: "" }, true, news))
    }

    /// The conversation that the user looks at.
    pub fn active_session(&self) -> Option<String> {
        self.inner.open.lock().active.clone()
    }

    /// Closes a conversation and has its summary written (`closeSession`); what is told about it.
    pub async fn close_session(&self, session_id: &str) -> Result<String> {
        self.inner.end(session_id)?;
        let told = session_end::close(&self.inner.ask(), session_id).await;
        self.inner.let_go(session_id);
        if told.is_ok() {
            self.inner.telling(|news| {
                if sessions::get(&*self.inner.db()?, session_id)?.is_some() {
                    news.told("session:updated", json!({ "session_id": session_id, "is_active": false, "auto_summarized": true }));
                }
                Ok(())
            })?;
        }
        told
    }

    /// Deletes a conversation with its turns (`deleteSession`); whether it was there. What was learned in it stays, with a summary if it
    /// had none yet. A turn that still runs in it writes nothing any more.
    pub async fn delete_session(&self, session_id: &str) -> Result<bool> {
        let session = sessions::get(&*self.inner.db()?, session_id)?;
        if session.is_some_and(|session| session.summary.is_none_or(|summary| summary.is_empty()))
            && let Err(error) = llm::summarize(&self.inner.ask(), session_id, None).await
        {
            LOG.warn(format_args!("a conversation is deleted without a summary: {error:#}"));
        }
        self.inner.telling(|news| {
            self.inner.open.lock().deleted.insert(session_id.into());
            self.inner.let_go(session_id);
            let db = self.inner.db()?;
            let deleted = sessions::delete(&db, session_id)?;
            Session::forget_saved(&db, session_id)?;
            if deleted {
                news.told("session:deleted", json!({ "session_id": session_id }));
            }
            Ok(deleted)
        })
    }

    /// Brings what another conversation came to into the one that is open: its summary and its best facts, which are pinned
    /// (`useSessionAsContext`).
    pub fn use_session_as_context(&self, session_id: &str) -> Result<SessionAsContext> {
        self.inner.telling(|news| {
            let history = sessions::history(&*self.inner.db()?, session_id, 0, FACTS_AS_CONTEXT)?;
            let ids: Vec<i64> = history.semantic.iter().map(|fact| fact.id).collect();
            if !ids.is_empty() {
                self.inner.pin(&ids, news)?;
            }
            let summary = history.session.and_then(|session| session.summary).unwrap_or_default();
            let mut texts = Vec::new();
            if !js::trim(&summary).is_empty() {
                let details = Map::from_iter([("sessionId".to_owned(), session_id.into()), ("kind".to_owned(), "summary".into())]);
                texts.push(("summary".to_owned(), js::trim(&summary).to_owned(), Source::User, 1.0, details));
            }
            for fact in history.semantic.iter().take(FACTS_HELD) {
                let parts: Vec<&str> = [&*fact.title, &*fact.content].into_iter().filter(|part| !part.is_empty()).collect();
                let details = Map::from_iter([("sessionId".to_owned(), session_id.into()), ("memoryId".to_owned(), fact.id.into())]);
                texts.push((fact.id.to_string(), js::trim(&parts.join(": ")).to_owned(), Source::Semantic, 0.95, details));
            }
            let working_memory = texts.len();
            let active = self.active_session();
            if let Some(active) = active {
                self.inner.with_session(&active, |session| {
                    for (name, text, source, relevance, details) in texts {
                        session.memory.add(&format!("session-context:{session_id}:{name}"), &text, source, relevance, Some(details));
                    }
                    session.save(&*self.inner.db()?, &active)
                })??;
            }
            Ok(SessionAsContext { ok: true, pinned: ids.len() as u32, working_memory: working_memory as u32 })
        })
    }

    /// Text that came in beside the chat, such as the document that the user types in (`ingestSensoryInput`). The next turn of the
    /// conversation looks at it.
    pub fn take_in(&self, text: &str, session_id: Option<&str>) -> Result<()> {
        let Some(id) = session_id.map(str::to_owned).or_else(|| self.active_session()).filter(|_| self.is_enabled() && !js::trim(text).is_empty()) else {
            return Ok(());
        };
        let config = self.inner.brain.config();
        self.inner.with_session(&id, |session| session.take_in(text, &config))
    }
}

impl Inner {
    /// Makes a row for the conversation or brings it up to date. `is_active`: the user looks at it now.
    pub(super) fn track(&self, start: &Start<'_>, is_active: bool, news: &mut News) -> Result<()> {
        let id = start.session_id;
        let before = {
            let mut open = self.open.lock();
            open.deleted.remove(id);
            if is_active { open.active.replace(id.into()).filter(|before| before != id) } else { None }
        };
        if let Some(before) = before {
            self.save(&before)?;
        }
        self.session(id)?;
        let db = self.db()?;
        if sessions::get(&db, id)?.is_some() {
            sessions::update(&db, id, &SessionUpdate { title: Some(start.title), is_active: Some(true), ..SessionUpdate::default() })?;
            sessions::set_folder(&db, id, start.folder)?;
        } else {
            sessions::create(&db, id, start.title, start.folder)?;
        }
        news.changed();
        Ok(())
    }

    pub(super) fn is_deleted(&self, id: &str) -> bool {
        self.open.lock().deleted.contains(id)
    }

    /// What is held of a conversation, read from the database when it is not open yet.
    fn session(&self, id: &str) -> Result<Arc<Mutex<Session>>> {
        let mut open = self.open.lock();
        if let Some(session) = open.sessions.get(id) {
            return Ok(session.clone());
        }
        if open.sessions.len() >= OPEN_MAX {
            self.make_room(&mut open)?;
        }
        let session = Arc::new(Mutex::new(Session::open(&*self.db()?, id, self.window().w)?));
        open.sessions.insert(id.into(), session.clone());
        Ok(session)
    }

    /// Saves the conversation that was opened first and is not in use, and lets go of it.
    fn make_room(&self, open: &mut Open) -> Result<()> {
        let is_free = |(id, session): (&String, &Arc<Mutex<Session>>)| Arc::strong_count(session) == 1 && open.active.as_ref() != Some(id);
        if let Some(at) = open.sessions.iter().position(is_free)
            && let Some((id, session)) = open.sessions.shift_remove_index(at)
        {
            self.held.lock().remove(&id);
            session.lock().save(&*self.db()?, &id)?;
        }
        Ok(())
    }

    /// Works on what is held of a conversation. One turn at a time does.
    pub(super) fn with_session<T>(&self, id: &str, work: impl FnOnce(&mut Session) -> T) -> Result<T> {
        let session = self.session(id)?;
        let mut session = session.lock();
        let result = work(&mut session);
        self.held.lock().insert(id.into(), session.active());
        Ok(result)
    }

    /// A copy, for what must not change it.
    pub(super) fn copy_of_session(&self, id: &str) -> Result<Session> {
        Ok(self.session(id)?.lock().clone())
    }

    /// The memories in the working memory of any conversation, which stay in the active tier.
    pub(super) fn active(&self) -> HashSet<MemoryRef> {
        self.held.lock().values().flatten().copied().collect()
    }

    /// Memories that are gone from the database go from the working memories as well.
    pub(super) fn drop_from_sessions(&self, memories: &[MemoryRef]) {
        let open: Vec<(String, Arc<Mutex<Session>>)> = self.open.lock().sessions.iter().map(|(id, session)| (id.clone(), session.clone())).collect();
        for (id, session) in open {
            let mut session = session.lock();
            session.memory.forget(memories);
            self.held.lock().insert(id, session.active());
        }
    }

    /// What a batch deleted is gone from what is held as well.
    pub(super) fn forget_deleted(&self, target: Target, ids: &[String]) -> Result<()> {
        let kind = match target {
            Target::Semantic => MemoryKind::Semantic,
            Target::Episodic => MemoryKind::Episodic,
            Target::Session => {
                for id in ids {
                    if sessions::get(&*self.db()?, id)?.is_none() {
                        self.open.lock().deleted.insert(id.clone());
                        self.let_go(id);
                    }
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        self.drop_from_sessions(&ids.iter().filter_map(|id| Some(MemoryRef { kind, id: id.parse().ok()? })).collect::<Vec<_>>());
        Ok(())
    }

    /// After a rollback nothing that is held can be trusted.
    pub(super) fn clear_sessions(&self) {
        let open: Vec<Arc<Mutex<Session>>> = self.open.lock().sessions.values().cloned().collect();
        for session in open {
            let mut session = session.lock();
            session.memory.clear();
            session.goal.clear();
        }
        self.held.lock().clear();
    }

    /// The settings of the working memory changed: every one starts again with them.
    pub(super) fn renew_working_memories(&self) {
        let (config, w) = (self.brain.config(), self.window().w);
        let open: Vec<Arc<Mutex<Session>>> = self.open.lock().sessions.values().cloned().collect();
        for session in open {
            session.lock().memory = WorkingMemory::new(&config, w);
        }
        self.held.lock().clear();
    }

    pub(super) fn is_open(&self, id: &str) -> bool {
        self.open.lock().sessions.contains_key(id)
    }

    /// Lets go of a conversation that nobody has open: a turn ended in it after it was closed.
    pub(super) fn put_away(&self, id: &str) -> Result<()> {
        self.save(id)?;
        self.open.lock().sessions.shift_remove(id);
        self.held.lock().remove(id);
        Ok(())
    }

    fn save(&self, id: &str) -> Result<()> {
        let session = self.open.lock().sessions.get(id).cloned();
        match session {
            Some(session) => session.lock().save(&*self.db()?, id),
            None => Ok(()),
        }
    }

    pub(super) fn save_all(&self) -> Result<()> {
        let open: Vec<String> = self.open.lock().sessions.keys().cloned().collect();
        open.iter().try_for_each(|id| self.save(id))
    }

    /// The last topic of a conversation ends, and its working memory is saved.
    pub(super) fn end(&self, id: &str) -> Result<()> {
        let Some(row) = sessions::get(&*self.db()?, id)? else { return Ok(()) };
        self.with_session(id, |session| {
            let db = self.db()?;
            session.close_topic(&db, id, row.message_count)?;
            session.save(&db, id)
        })?
    }

    /// Tells that a conversation has a new summary.
    pub(super) fn summarized(&self, id: &str, summary: &str) {
        if summary != llm::NO_HISTORY {
            let mut news = News::default();
            news.told("session:summarized", json!({ "session_id": id, "summary_length": js::len(summary) }));
            self.listeners.tell(news);
        }
    }

    /// Nothing of a conversation stays in this process.
    fn let_go(&self, id: &str) {
        {
            let mut open = self.open.lock();
            open.sessions.shift_remove(id);
            open.active.take_if(|active| active == id);
        }
        self.held.lock().remove(id);
        self.prompts.lock().close(id);
        self.finished.lock().close(id);
        self.probes.close(id);
    }

    /// The database was emptied, so nothing that is held of a conversation is true any more. The open one stays the open one.
    pub(super) fn forget_conversations(&self) {
        let (active, open) = {
            let open = self.open.lock();
            (open.active.clone(), open.sessions.keys().cloned().collect::<Vec<_>>())
        };
        open.iter().for_each(|id| self.let_go(id));
        self.open.lock().active = active;
    }

    /// Pins facts and tells it (`pinMemories`).
    pub(super) fn pin(&self, ids: &[i64], news: &mut News) -> Result<usize> {
        let db = self.db()?;
        let pinned = organization::pin(&db, ids)?;
        if pinned > 0 {
            news.happened(&db, "tag:added", json!({ "ids": ids, "tag": organization::PINNED, "updated": pinned }));
        }
        Ok(pinned)
    }

    /// The conversation that a call is about: the one it names, else the one that is open.
    pub(super) fn session_or_active(&self, id: Option<&str>) -> Option<String> {
        id.map(js::trim).filter(|id| !id.is_empty()).map(str::to_owned).or_else(|| self.open.lock().active.clone())
    }
}
