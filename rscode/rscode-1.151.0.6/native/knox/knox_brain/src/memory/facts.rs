// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the user and the model do with single memories: store, find, pin, forget (`manager/semantic.ts`, `manager/learning.ts`,
//! `manager/associations.ts`, `manager/checkpoints.ts`).

use super::{Inner, Memory};
use crate::credit::{self, Feedback, Heard};
use crate::graph;
use crate::project::{self, ProjectScope};
use crate::project_memory::{Category, Item};
use crate::recipes::memory_link::{self, Memories};
use crate::retrieval::fusion::{self, Memory as Found, Search};
use crate::soul::journal::{self, Rewind};
use crate::store::batch::{self, Deleted, Target};
use crate::store::erasure::{Erase, FORGET, erase};
use crate::store::{Db, LOG, archive, checkpoints, episodic, learning, organization, reconcile, scope_tags, semantic, sessions, snapshots, topics};
use crate::text::{sanitize, words};
use crate::types::{
    AddEdgeInput, AddEntityInput, AssociateInput, EpisodicMemory, MemoryAssociation, MemoryCheckpoint, MemoryKind, MemoryRef, SemanticCategory, SemanticMemory,
    StoreInput, UpdateSemanticInput,
};
use anyhow::Result;
use async_trait::async_trait;
use knox_util::js;
use serde_json::json;
use std::collections::BTreeSet;

/// Facts of a ticket, a file or a team that join a search for it without a word of the query.
const SCOPE_ONLY_MAX: usize = 3;
/// Turns that a search returns.
const TURNS_MAX: usize = 20;
/// The best facts, whose links come along.
const LINKED: usize = 3;
/// `MISMATCH_TTL_DAYS`: how long "not relevant" counts.
const MISMATCH_DAYS: f64 = 7.0;

/// What to find (`RecallInput`).
#[derive(Clone, Copy, Debug)]
pub struct Recall<'a> {
    pub query: &'a str,
    pub category: Option<SemanticCategory>,
    pub limit: Option<usize>,
    /// Else the conversation that is open.
    pub session_id: Option<&'a str>,
    /// Turns of conversations too.
    pub turns: bool,
    /// ORG-080: facts with one of these scopes come first.
    pub scopes: &'a [String],
}

impl<'a> Recall<'a> {
    pub fn new(query: &'a str) -> Self {
        Self { query, category: None, limit: None, session_id: None, turns: true, scopes: &[] }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecalledFact {
    pub memory: SemanticMemory,
    /// `None`: only its scope brought it here.
    pub score: Option<f64>,
    pub has_scope: bool,
    /// MC-17: the recipe that a workflow is about.
    pub recipe_id: Option<String>,
}

/// `RecallResult`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recalled {
    pub facts: Vec<RecalledFact>,
    pub turns: Vec<EpisodicMemory>,
    pub links: Vec<MemoryAssociation>,
}

/// A fact that was stored, or the one that said the same already.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoredFact {
    pub id: i64,
    pub is_new: bool,
}

impl Memory {
    /// Stores a fact, unless it is known (`store`). It belongs to the project of its conversation, else of the one that is open: a fact
    /// without any would not be found while memory is limited to the project.
    pub fn store(&self, new: &StoreInput) -> Result<StoredFact> {
        self.inner.store(new)
    }

    /// Corrects a fact in place (`updateMemory`); whether it is there.
    pub fn update(&self, edit: &UpdateSemanticInput) -> Result<bool> {
        self.inner.telling(|news| {
            let (title, content) = (sanitize::enforce(&edit.title, "")?, sanitize::enforce(&edit.content, "")?);
            let keywords = edit.keywords.clone().filter(|keywords| !keywords.is_empty()).unwrap_or_else(|| words::keywords(&format!("{title} {content}")));
            let edit = UpdateSemanticInput { title, content, keywords: Some(keywords), ..edit.clone() };
            let db = self.inner.db()?;
            let updated = semantic::update(&db, &edit)?;
            if updated {
                news.happened(&db, "memory:stored", json!({ "id": edit.id, "category": edit.category, "title": edit.title, "updated": true }));
                self.inner.care.changed(&db);
            }
            Ok(updated)
        })
    }

    /// Finds facts and turns of the project (`recall`). To be found is no use of a memory, so nothing gets stronger (MEM-16).
    pub fn recall(&self, input: &Recall<'_>) -> Result<Recalled> {
        let session = self.inner.session_or_active(input.session_id);
        self.inner.telling(|news| {
            let db = self.inner.db()?;
            let scope = project::scope_of(&db, session.as_deref(), None)?;
            let limit = input.limit.unwrap_or(db.config().retrieval_top_k as usize);
            let mut facts = find(&db, input.query, input.category, limit, &scope)?;
            let scopes = scope_tags::tags(input.scopes);
            if !scopes.is_empty() {
                facts = first_of_scopes(&db, facts, &scopes, limit, &scope, session.as_deref())?;
            }
            let mut turns = Vec::new();
            if input.turns {
                turns = episodic::search(&db, input.query, None, input.limit.unwrap_or(10).min(TURNS_MAX))?;
                scope.keep_episodic(&mut turns);
            }
            let mut links = Vec::new();
            for fact in facts.iter().take(LINKED) {
                links.extend(learning::associations_of(&db, MemoryKind::Semantic, fact.memory.id)?);
            }
            news.noticed(&db, "memory:recalled", json!({ "query": input.query, "semantic_count": facts.len(), "episodic_count": turns.len() }));
            Ok(Recalled { facts, turns, links })
        })
    }

    /// The facts of the `memory/search` request (`MemoryManager.recall`): what matches, or without a query the newest ones.
    pub fn project_facts(&self, query: &str, category: Option<Category>, limit: Option<usize>) -> Result<Vec<Item>> {
        if js::trim(query).is_empty() {
            return crate::project_memory::list(&*self.inner.db()?, limit.unwrap_or(10));
        }
        let found =
            self.recall(&Recall { category: category.map(Category::in_brain), limit: Some(limit.unwrap_or(10)), turns: false, ..Recall::new(query) })?;
        Ok(found.facts.into_iter().map(|fact| fact.memory.into()).collect())
    }

    /// Erases a fact (`forget`, MEM-72, MEM-73); whether it was there. A pinned one stays.
    pub fn forget(&self, id: i64) -> Result<bool> {
        self.inner.telling(|news| {
            {
                let db = self.inner.db()?;
                if semantic::get(&db, id)?.is_none_or(|fact| fact.tombstoned_at.is_some()) || semantic::is_pinned(&db, id)? {
                    return Ok(false);
                }
                self.inner.care.before_destructive(&db, "delete");
                if erase(&db, MemoryKind::Semantic, &[id], &Erase::new(FORGET, "forget"))? == 0 {
                    return Ok(false);
                }
                news.happened(&db, "memory:deleted", json!({ "id": id }));
            }
            self.inner.drop_from_sessions(&[MemoryRef::semantic(id)]);
            Ok(true)
        })
    }

    /// Erases many facts with one checkpoint before it (`forgetMany`).
    pub fn forget_many(&self, ids: &[i64]) -> Result<Deleted> {
        let ids = distinct(ids);
        if ids.is_empty() {
            return Ok(Deleted::default());
        }
        self.inner.telling(|news| {
            let deleted = {
                let db = self.inner.db()?;
                self.inner.care.before_destructive(&db, "batch_delete");
                let deleted = batch::delete(&db, Target::Semantic, &ids)?;
                if deleted.deleted > 0 {
                    news.happened(&db, "memory:deleted", json!({ "ids": ids, "deleted": deleted.deleted }));
                }
                deleted
            };
            self.inner.drop_from_sessions(&ids.iter().copied().map(MemoryRef::semantic).collect::<Vec<_>>());
            Ok(deleted)
        })
    }

    /// Takes a fact out of what is searched, for good but not lost (`archive`); whether it was there. A pinned one stays.
    pub fn archive(&self, id: i64) -> Result<bool> {
        self.archive_many(&[id]).map(|archived| archived > 0)
    }

    /// How many of them were archived (`archiveMany`).
    pub fn archive_many(&self, ids: &[i64]) -> Result<usize> {
        self.inner.telling(|news| {
            let mut archived = Vec::new();
            {
                let db = self.inner.db()?;
                for id in distinct(ids) {
                    if archive::archive(&db, MemoryKind::Semantic, &[id], "archive")? > 0 {
                        news.happened(&db, "memory:archived", json!({ "id": id }));
                        archived.push(MemoryRef::semantic(id));
                    }
                }
            }
            self.inner.drop_from_sessions(&archived);
            Ok(archived.len())
        })
    }

    /// Keeps a fact hot and in every prompt (`pinMemory`); whether it is there.
    pub fn pin(&self, id: i64) -> Result<bool> {
        self.inner.telling(|news| {
            let db = self.inner.db()?;
            let pinned = organization::pin(&db, &[id])? > 0;
            if pinned {
                news.happened(&db, "tag:added", json!({ "id": id, "tag": organization::PINNED }));
            }
            Ok(pinned)
        })
    }

    pub fn pin_many(&self, ids: &[i64]) -> Result<usize> {
        self.inner.telling(|news| self.inner.pin(ids, news))
    }

    /// Takes the pin off a fact; whether the fact is there, with a pin or without.
    pub fn unpin(&self, id: i64) -> Result<bool> {
        self.inner.telling(|news| {
            let db = self.inner.db()?;
            if semantic::get(&db, id)?.is_none() {
                return Ok(false);
            }
            if organization::unpin(&db, &[id])? > 0 {
                news.happened(&db, "tag:removed", json!({ "id": id, "tag": organization::PINNED }));
            }
            Ok(true)
        })
    }

    pub fn unpin_many(&self, ids: &[i64]) -> Result<u64> {
        self.inner.telling(|news| {
            let db = self.inner.db()?;
            let unpinned = organization::unpin(&db, ids)?;
            if unpinned > 0 {
                news.happened(&db, "tag:removed", json!({ "ids": ids, "tag": organization::PINNED, "updated": unpinned }));
            }
            Ok(unpinned)
        })
    }

    /// The user says that a fact is not relevant here (REL-14, `recordMismatch`); whether it is there. It is not deleted.
    pub fn mismatch(&self, id: i64, session_id: Option<&str>) -> Result<bool> {
        self.inner.telling(|news| {
            let db = self.inner.db()?;
            let Some(fact) = semantic::get(&db, id)? else { return Ok(false) };
            let session = session_id.map(str::to_owned).or(fact.source_session_id);
            let topic = match &session {
                Some(session) => topics::latest_topic(&db, session)?.map(|topic| topic.id),
                None => None,
            };
            let marked = semantic::mark_mismatch(&db, id, topic.or(fact.topic_id), MISMATCH_DAYS)?;
            if marked {
                news.happened(&db, "memory:mismatched", json!({ "id": id, "topic_id": topic }));
            }
            Ok(marked)
        })
    }

    /// The user or the model says whether a memory helped (`attributeMemory`).
    pub fn feedback(&self, given: &Feedback<'_>) -> Result<Heard> {
        let active = self.inner.active();
        let session = self.inner.session_or_active(given.session_id);
        let about = credit::target(given.id, given.kind);
        let is_in_prompt = about.is_some_and(|cite| self.inner.prompts.lock().has(session.as_deref(), &cite));
        let given = Feedback { is_in_prompt, ..*given };
        self.inner.telling(|news| {
            let heard = credit::feedback(&*self.inner.db()?, &given, &active)?;
            if heard.applied.is_some() {
                news.changed();
            }
            Ok(heard)
        })
    }

    /// Links two memories (`associate`); the id of the link.
    pub fn associate(&self, new: &AssociateInput) -> Result<i64> {
        self.inner.telling(|news| {
            let db = self.inner.db()?;
            let id = learning::associate(&db, new)?;
            let end = |kind: MemoryKind, id: i64| format!("{kind}#{id}");
            news.happened(
                &db,
                "edge:added",
                json!({
                    "id": id, "source": end(new.source_type, new.source_id), "target": end(new.target_type, new.target_id),
                    "relationship": new.relationship,
                }),
            );
            Ok(id)
        })
    }

    /// Copies the brain to a file (`createCheckpoint`).
    pub fn create_checkpoint(&self, label: &str, workspace_checkpoint_id: Option<&str>, compress: bool) -> Result<MemoryCheckpoint> {
        self.inner.telling(|news| {
            let db = self.inner.db()?;
            let checkpoint = snapshots::create(&db, label, workspace_checkpoint_id, compress)?;
            news.happened(&db, "checkpoint:created", json!({ "id": checkpoint.id, "label": label }));
            Ok(checkpoint)
        })
    }

    /// The checkpoint that belongs to one of the files of the project, made now if there is none (`pinForWorkspaceCheckpoint`). `None`
    /// while the brain was not used: then there is nothing to go back to.
    pub fn checkpoint_for_workspace(&self, workspace_checkpoint_id: &str, label: &str, compress: bool) -> Result<Option<MemoryCheckpoint>> {
        if js::trim(workspace_checkpoint_id).is_empty() || !self.inner.brain.is_open() {
            return Ok(None);
        }
        let known = snapshots::of_workspace(&*self.inner.db()?, workspace_checkpoint_id)?;
        known.map_or_else(|| self.create_checkpoint(label, Some(workspace_checkpoint_id), compress).map(Some), |known| Ok(Some(known)))
    }

    /// Puts the memories of a checkpoint back (`rollbackCheckpoint`); what is told about it. What the conversations had in mind is from
    /// another time and goes.
    pub async fn roll_back(&self, checkpoint: i64) -> Result<String> {
        let told = checkpoints::roll_back(&*self.inner.db()?, checkpoint)?;
        memory_link::link_lost(&self.inner.brain, &*self.inner).await;
        self.rolled_back(Some(checkpoint))?;
        Ok(told)
    }

    /// Brings memory back to a checkpoint of the files ([`journal::rewind`]), when the user asks for it with the files.
    pub async fn rewind(&self, session_id: &str, workspace_checkpoint_id: &str, created_at: Option<&str>) -> Result<Rewind> {
        let rewind = journal::rewind(&self.inner.brain, session_id, workspace_checkpoint_id, created_at, &*self.inner).await;
        if rewind.is_rewound {
            self.rolled_back(rewind.memory_checkpoint_id)?;
        }
        Ok(rewind)
    }

    fn rolled_back(&self, checkpoint: Option<i64>) -> Result<()> {
        self.inner.clear_sessions();
        self.inner.telling(|news| {
            match checkpoint {
                Some(id) => news.happened(&*self.inner.db()?, "checkpoint:rolled_back", json!({ "id": id })),
                None => news.changed(),
            }
            Ok(())
        })
    }

    pub fn delete_checkpoint(&self, checkpoint: i64) -> Result<bool> {
        self.inner.telling(|news| {
            let db = self.inner.db()?;
            let deleted = snapshots::delete(&db, checkpoint)?;
            if deleted {
                news.happened(&db, "checkpoint:deleted", json!({ "id": checkpoint }));
            }
            Ok(deleted)
        })
    }
}

impl Inner {
    fn store(&self, new: &StoreInput) -> Result<StoredFact> {
        let given = new.session_id.as_deref().map(js::trim).filter(|id| !id.is_empty());
        let open = if given.is_some_and(|id| self.is_deleted(id)) { None } else { self.session_or_active(None) };
        self.telling(|news| {
            let new = StoreInput {
                title: sanitize::enforce(&new.title, "")?,
                content: sanitize::enforce(&new.content, "")?,
                keywords: new
                    .keywords
                    .clone()
                    .filter(|keywords| !keywords.is_empty())
                    .or_else(|| Some(words::keywords(&format!("{} {}", new.title, new.content)))),
                ..new.clone()
            };
            let (category, title) = (new.category, new.title.clone());
            let db = self.db()?;
            let mut session = None;
            for id in given.map(str::to_owned).into_iter().chain(open) {
                if session.is_none() && sessions::get(&db, &id)?.is_some() {
                    session = Some(id);
                }
            }
            let stored = reconcile::store(&db, &StoreInput { session_id: session, ..new })?;
            let (id, is_new) = (stored.id, !stored.is_duplicate());
            news.happened(&db, "memory:stored", json!({ "id": id, "category": category, "title": title, "deduplicated": !is_new, "original_id": id }));
            if is_new {
                self.care.changed(&db);
            }
            Ok(StoredFact { id, is_new })
        })
    }
}

/// What the recipes need for the facts that describe them.
#[async_trait]
impl Memories for Inner {
    async fn store(&self, fact: StoreInput) -> Result<i64> {
        Ok(Inner::store(self, &fact)?.id)
    }

    fn add_entity(&self, db: &Db, entity: &AddEntityInput) -> Result<i64> {
        graph::add(db, entity)
    }

    fn add_edge(&self, db: &Db, edge: &AddEdgeInput) -> Result<i64> {
        // Two names of one thing need no edge.
        Ok(graph::connect(db, edge)?.unwrap_or_default())
    }
}

fn distinct(ids: &[i64]) -> Vec<i64> {
    ids.iter().copied().filter(|id| *id > 0).collect::<BTreeSet<_>>().into_iter().collect()
}

impl RecalledFact {
    fn new(memory: SemanticMemory, score: Option<f64>) -> Self {
        let recipe_id = (memory.category == SemanticCategory::Workflow).then(|| memory_link::recipe_id(&memory.content).map(str::to_owned)).flatten();
        Self { memory, score, has_scope: false, recipe_id }
    }
}

/// Facts for a query, by all channels; when that fails, by words alone.
pub(super) fn find(db: &Db, query: &str, category: Option<SemanticCategory>, limit: usize, scope: &ProjectScope) -> Result<Vec<RecalledFact>> {
    let search = Search { category, scope: scope.clone(), facts_only: true, limit: Some(limit), ..Search::new(query) };
    match fusion::search(db, &search, None) {
        Ok(found) => Ok(found
            .hits
            .into_iter()
            .filter_map(|hit| match hit.memory {
                Found::Semantic(memory) => Some(RecalledFact::new(memory, Some(hit.score))),
                Found::Episodic(_) => None,
            })
            .collect()),
        Err(error) => {
            LOG.warn(format_args!("only words are searched: {error:#}"));
            let mut facts = semantic::search(db, query, category, limit)?;
            scope.keep_semantic(&mut facts);
            Ok(facts.into_iter().map(|memory| RecalledFact::new(memory, None)).collect())
        }
    }
}

/// Facts of the scopes first, each part in the order that it had. ORG-182: a tag such as `ticket:KX-1` does not say of which project, so
/// a fact of another one does not count.
fn first_of_scopes(
    db: &Db,
    facts: Vec<RecalledFact>,
    scopes: &[String],
    limit: usize,
    scope: &ProjectScope,
    session_id: Option<&str>,
) -> Result<Vec<RecalledFact>> {
    let ids: Vec<i64> = facts.iter().map(|fact| fact.memory.id).collect();
    let project = reconcile::scope_key(db, session_id)?;
    let (tags, projects) = (scope_tags::of(db, MemoryKind::Semantic, &ids)?, scope_tags::projects_of(db, &ids)?);
    let is_ours = |id: &i64| project.is_empty() || projects.get(id).is_none_or(|of| of.is_empty() || *of == project);
    let has_scope = |id: &i64| is_ours(id) && tags.get(id).is_some_and(|tags| tags.iter().any(|tag| scopes.contains(tag)));
    let (mut first, rest): (Vec<_>, Vec<_>) = facts.into_iter().partition(|fact| has_scope(&fact.memory.id));
    let strong: Vec<&String> = scopes.iter().filter(|tag| scope_tags::is_strong(tag)).collect();
    if !strong.is_empty() {
        let more = scope_tags::facts_with(db, &strong, SCOPE_ONLY_MAX as i64 * 3, &project)?;
        let mut added = Vec::new();
        for id in more.into_iter().filter(|id| !ids.contains(id)) {
            let mut found: Vec<SemanticMemory> = semantic::get(db, id)?.into_iter().collect();
            scope.keep_semantic(&mut found);
            added.extend(found.into_iter().map(|memory| RecalledFact::new(memory, None)));
            if added.len() == SCOPE_ONLY_MAX {
                break;
            }
        }
        first.extend(added);
    }
    first.iter_mut().for_each(|fact| fact.has_scope = true);
    let count = limit.max(first.len());
    Ok(first.into_iter().chain(rest).take(count).collect())
}
