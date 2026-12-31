// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Memory page and the window ask for beside the actions of the tool. Who watches memory hears of every change.

use super::Memory;
use crate::llm::{self, Exchange, ExtractedEntities, Importance, Remembered, SessionSummary};
use crate::project;
use crate::recipes::memory_link::Memories;
use crate::sleep::Slept;
use crate::soul::journal::finished_task;
use crate::store::{io, sessions};
use crate::types::{BacklogSearchInput, BacklogSearchResult, MemoryExport, MemoryRef, SummaryDetail};
use crate::{project_memory, store};
use anyhow::Result;
use indexmap::IndexMap;
use serde_json::{Map, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

impl Memory {
    /// The memories in the working memory of any open conversation, which repair leaves alone.
    pub fn active(&self) -> HashSet<MemoryRef> {
        self.inner.active()
    }

    /// The way of [recipes](crate::recipes) to store a fact.
    pub fn memories(&self) -> Arc<dyn Memories> {
        self.inner.clone()
    }

    /// Writes the entities of a text to the graph (`llmExtractEntities`).
    pub async fn extract_entities(&self, text: &str) -> Result<ExtractedEntities> {
        let extracted = llm::extract_entities(&self.inner.ask(), text, None).await?;
        self.inner.listeners.changed();
        Ok(extracted)
    }

    /// The summary of a conversation, by a model if there is one (`llmSummarizeSession`).
    pub async fn summarize(&self, session_id: &str, detail: Option<SummaryDetail>) -> Result<SessionSummary> {
        let written = llm::summarize(&self.inner.ask(), session_id, detail).await?;
        self.inner.summarized(session_id, &written.summary);
        Ok(written)
    }

    /// The same by rule (`summarizeSession`).
    pub fn summarize_by_rule(&self, session_id: &str) -> Result<String> {
        let summary = llm::summarize_session(&*self.inner.db()?, session_id)?;
        self.inner.summarized(session_id, &summary);
        Ok(summary)
    }

    /// `llmEvaluateImportance`.
    pub async fn evaluate_importance(&self, content: &str, role: Option<&str>, context: Option<&str>) -> Importance {
        llm::evaluate_importance(&self.inner.ask(), content, role, context).await
    }

    /// Asks the model what to remember of an action (`llmPostActionMemory`).
    pub async fn remember(&self, exchange: &Exchange<'_>) -> Remembered {
        let kept = llm::remember(&self.inner.ask(), exchange).await;
        if kept.memories + kept.entities + kept.patterns > 0 {
            self.inner.listeners.changed();
        }
        kept
    }

    /// Consolidates now, with the checkpoints and the statistics around it (`consolidate`).
    pub async fn consolidate(&self) -> Result<Slept> {
        let slept = self.sleeper().consolidate().await?;
        if matches!(slept, Slept::Done(_)) {
            self.inner.listeners.changed();
        }
        Ok(slept)
    }

    /// Searches past conversations of the project (`searchBacklogs`).
    pub fn search_backlog(&self, mut search: BacklogSearchInput) -> Result<BacklogSearchResult> {
        search.session_id = self.inner.session_or_active(search.session_id.as_deref());
        let db = self.inner.db()?;
        let sessions = match search.session_ids.clone() {
            Some(sessions) => Some(sessions),
            None => project::scope_of(&db, search.session_id.as_deref(), search.workspace_dir.as_deref())?.sessions,
        };
        io::search_backlog(&db, &search, sessions.as_deref())
    }

    /// Keeps what a finished task was about and which files it changed (`autoStoreTask`).
    pub fn store_task(&self, task: &str, files: &[String], summary: &str, session_id: Option<&str>) -> Result<()> {
        let session = session_id.map(str::to_owned).or_else(|| self.active_session());
        let fact = finished_task(task, files, summary, session.as_deref());
        self.store(&fact)?;
        self.learn_from(session.as_deref(), "user", &fact.content)?;
        if !files.is_empty() {
            self.inner.telling(|news| {
                project_memory::remember_task(&*self.inner.db()?, task, files)?;
                news.changed();
                Ok(())
            })?;
        }
        Ok(())
    }

    /// Learns facts and entities from a text as from a message (`auto_extract`); how many facts and entities it had.
    pub(super) fn learn_from(&self, session_id: Option<&str>, role: &str, content: &str) -> Result<(usize, usize)> {
        let id = session_id.filter(|id| !id.is_empty()).unwrap_or("manual");
        self.inner.telling(|news| {
            {
                let db = self.inner.db()?;
                if sessions::get(&db, id)?.is_none() {
                    sessions::create(&db, id, "Auto-extract session", "")?;
                    news.changed();
                }
            }
            let learned = self.inner.read_message(id, role, content, None, news)?;
            Ok((learned.facts, learned.entities))
        })
    }

    /// Does `work` on the database, for changes that have no name in memory's own news.
    pub fn change<T>(&self, work: impl FnOnce(&store::Db) -> Result<T>) -> Result<T> {
        self.inner.telling(|news| {
            let result = work(&*self.inner.db()?)?;
            news.changed();
            Ok(result)
        })
    }

    /// Adds the memories of an export that was read already; how many of each kind.
    pub fn import_data(&self, data: &MemoryExport) -> Result<IndexMap<&'static str, usize>> {
        self.change(|db| io::import(db, data))
    }

    /// Deletes all memories for good (`brain/wipe`), those in the working memories of open conversations too. Where the copy of the rest is.
    pub fn wipe(&self) -> Result<Option<PathBuf>> {
        self.inner.telling(|news| {
            let backup = self.inner.brain.wipe()?;
            self.inner.forget_conversations();
            news.told("memory:wiped", json!(Map::new()));
            Ok(backup)
        })
    }
}
