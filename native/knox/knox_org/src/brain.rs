// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memory Brain of the user as the [memory](crate::memory) and the [recipes](crate::recipes) of the Department
//! (`createBrainMemoryPort`, `createBrainRecipePort`).
//!
//! The Department has a session of its own in the project of the folder (ORG-182). All that it reads and writes names this session, so the
//! facts stay in the project, and the chat that the user looks at is left alone.

use crate::department::LOG;
use crate::landing::{RecipeOrigin, RecipeUse};
use crate::memory::{ClosedMemory, MemoryHit, NewMemory, OrgMemory, session_id};
use crate::recipes::{Captured, OrgRecipes, RecipeCapture};
use crate::store::apart;
use crate::types::OracleKind;
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use knox_brain::brain::Brain;
use knox_brain::extraction::rules::is_only_filler;
use knox_brain::memory::{Memory, Recall};
use knox_brain::project;
use knox_brain::provenance::MemorySrc;
use knox_brain::recipes::capture::{self, Changes, FileChange, Outcome};
use knox_brain::recipes::matcher::{self, Match};
use knox_brain::recipes::ports::Blobs;
use knox_brain::recipes::store::{self as recipes, Query, Reach};
use knox_brain::recipes::{OracleKind as Check, Recipe, Status};
use knox_brain::soul::journal::{Checkpoint, Journal};
use knox_brain::soul::oracle::Verdict;
use knox_brain::store::org_knowledge::{self, ClosedRow};
use knox_brain::store::outcomes::ReplayOutcome;
use knox_brain::store::sessions::{self, SessionUpdate};
use knox_brain::store::{scope_tags, supersession};
use knox_brain::types::{SemanticCategory, StoreInput};
use knox_types::Ide;
use knox_util::{clock, crypto};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

/// The number of a fact; `None` for what a model made up.
fn number(id: &str) -> Option<i64> {
    re!(r"^[1-9]\d*$").is_match(id).then(|| id.parse().ok()).flatten()
}

fn numbers(ids: &[String]) -> Vec<i64> {
    ids.iter().filter_map(|id| number(id)).collect()
}

pub struct BrainMemory {
    memory: Memory,
    folder: String,
    session: String,
    journal: Journal,
    /// Facts from before the Department had a session. They get one with the first call.
    filed: Mutex<Vec<(i64, String)>>,
}

impl BrainMemory {
    /// `folder` names the workspace as the turns of the chat do, because the project is a hash of that text. `filed` are the facts that
    /// older memos name ([`crate::memory::filed_in`]).
    pub fn new(memory: Memory, folder: &str, filed: Vec<(i64, String)>) -> Self {
        Self { memory, folder: folder.into(), session: session_id(folder), journal: Journal::new(|_| false), filed: Mutex::new(filed) }
    }

    fn brain(&self) -> &Brain {
        self.memory.brain()
    }

    /// The session of the Department. It is looked up each time, because the user may have erased it.
    fn session(&self) -> Result<&str> {
        let db = self.brain().db()?;
        if sessions::get(&db, &self.session)?.is_none() {
            sessions::create(&db, &self.session, "Knox Department", &self.folder)?;
            sessions::update(&db, &self.session, &SessionUpdate { is_active: Some(false), ..SessionUpdate::default() })?;
        }
        let filed: Vec<(i64, String)> = std::mem::take(&mut *self.filed.lock()).into_iter().map(|(id, ticket)| (id, format!("ticket:{ticket}"))).collect();
        if let Err(error) = scope_tags::adopt(&db, &self.session, &filed) {
            LOG.warn(format_args!("facts of older runs stay without a project: {error:#}"));
        }
        Ok(&self.session)
    }

    /// The numbers of change requests repeat in other projects, and the session does not.
    fn turn_id(&self, change_request: &str) -> String {
        format!("{}:{change_request}", self.session)
    }
}

impl OrgMemory for BrainMemory {
    fn recall(&self, query: &str, scopes: &[String], limit: usize) -> Result<Vec<MemoryHit>> {
        apart(|| {
            let session_id = Some(self.session()?);
            let found = self.memory.recall(&Recall { limit: Some(limit), session_id, turns: false, scopes, ..Recall::new(query) })?;
            let hit = |fact: knox_brain::memory::RecalledFact| MemoryHit {
                id: fact.memory.id.to_string(),
                title: fact.memory.title,
                text: fact.memory.content,
                in_scope: fact.has_scope,
            };
            Ok(found.facts.into_iter().map(hit).collect())
        })
    }

    fn write(&self, memory: &NewMemory) -> Result<Option<String>> {
        if is_only_filler(&memory.content) {
            return Ok(None);
        }
        apart(|| {
            let stored = self.memory.store(&StoreInput {
                category: memory.category.as_deref().and_then(SemanticCategory::parse).unwrap_or(SemanticCategory::Insight),
                title: memory.title.clone(),
                content: memory.content.clone(),
                scopes: memory.scopes.clone(),
                session_id: Some(self.session()?.into()),
                src: Some(MemorySrc::Assistant),
                ..StoreInput::default()
            })?;
            Ok((stored.id > 0).then(|| stored.id.to_string()))
        })
    }

    fn index_landing(&self, checkpoint_id: &str, label: &str, files: &[String]) -> Result<()> {
        apart(|| {
            let session = self.session()?;
            let checkpoint = Checkpoint {
                workspace_checkpoint_id: checkpoint_id.into(),
                label: Some(label.into()),
                session_id: Some(session.into()),
                files: files.to_vec(),
                recipe_ids: None,
            };
            let leaf = self.journal.index_checkpoint(self.brain(), &checkpoint, None)?;
            ensure!(leaf > 0, "the brain has no entry for the checkpoint");
            org_knowledge::adopt_checkpoint_leaf(&*self.brain().db()?, leaf, session)
        })
    }

    fn credit(&self, change_request: &str, injected: &[String], cited: &[String]) -> Result<()> {
        apart(|| self.memory.credit_landing(&self.turn_id(change_request), self.session()?, &numbers(injected), &numbers(cited)))
    }

    fn withdraw_credit(&self, change_request: &str) -> Result<()> {
        apart(|| org_knowledge::withdraw_credit(&*self.brain().db()?, &self.turn_id(change_request)).map(drop))
    }

    fn mark_harmful(&self, change_request: &str, ids: &[String]) -> Result<()> {
        apart(|| self.memory.blame(&format!("{}:postmortem", self.turn_id(change_request)), self.session()?, &numbers(ids)))
    }

    fn titles(&self, ids: &[String]) -> Result<HashMap<String, String>> {
        apart(|| {
            let titles = org_knowledge::titles(&*self.brain().db()?, &numbers(ids))?;
            Ok(titles.into_iter().map(|(id, title)| (id.to_string(), title)).collect())
        })
    }

    fn close_state(&self, ids: &[String], dead_tickets: &[String], reason: &str) -> Result<Vec<ClosedMemory>> {
        apart(|| {
            let session = self.session()?;
            self.memory.correct("close", reason, |db| {
                let closed = org_knowledge::close(db, session, &numbers(ids), dead_tickets)?;
                let ids = closed.iter().map(|row| row.id).collect();
                Ok((closed.into_iter().map(|row| ClosedMemory { id: row.id.to_string(), closed_at: row.closed_at }).collect(), ids))
            })
        })
    }

    fn reopen_state(&self, rows: &[ClosedMemory], reason: &str) -> Result<Vec<String>> {
        apart(|| {
            let session = self.session()?;
            let rows: Vec<ClosedRow> = rows.iter().filter_map(|row| Some(ClosedRow { id: number(&row.id)?, closed_at: row.closed_at.clone() })).collect();
            self.memory.correct("reopen", reason, |db| {
                let opened = org_knowledge::reopen(db, session, &rows)?;
                Ok((opened.iter().map(i64::to_string).collect(), opened))
            })
        })
    }

    fn supersede(&self, old: &str, new: &str, reason: &str) -> Result<bool> {
        let (Some(old), Some(new)) = (number(old), number(new)) else { return Ok(false) };
        apart(|| {
            let session = self.session()?;
            self.memory.correct("supersede", reason, |db| {
                if !org_knowledge::may_supersede(db, session, old, new)? {
                    return Ok((false, Vec::new()));
                }
                supersession::mark(db, old, new, reason)?;
                Ok((true, vec![old]))
            })
        })
    }

    fn unsupersede(&self, old: &str, new: &str, reason: &str) -> Result<bool> {
        let (Some(old), Some(new)) = (number(old), number(new)) else { return Ok(false) };
        apart(|| {
            let session = self.session()?;
            self.memory.correct("unsupersede", reason, |db| {
                let is_open = org_knowledge::unsupersede(db, session, old, new)?;
                Ok((is_open, if is_open { vec![old] } else { Vec::new() }))
            })
        })
    }
}

/// The recipes of the user. What the Department lands in the first folder of the workspace becomes one (ORG-186).
pub struct BrainRecipes {
    brain: Arc<Brain>,
    /// As in [`BrainMemory::new`], so that the chat sees the same recipes.
    folder: String,
    bytes: Bytes,
}

/// Where the bytes of the recipes are: with the checkpoints of the editor.
struct Bytes {
    editor: Arc<dyn Ide>,
    root: PathBuf,
}

#[async_trait]
impl Blobs for Bytes {
    async fn read_blob(&self, hash: &str) -> Result<Option<Vec<u8>>> {
        match self.editor.checkpoints() {
            Some(checkpoints) => checkpoints.read_blob(&self.root.to_string_lossy(), hash).await,
            None => Ok(None),
        }
    }
}

impl BrainRecipes {
    pub fn new(brain: Arc<Brain>, folder: &str, editor: Arc<dyn Ide>, root: PathBuf) -> Self {
        Self { brain, folder: folder.into(), bytes: Bytes { editor, root } }
    }

    fn project_id(&self) -> Result<String> {
        project::resolve_id(&*self.brain.db()?, &self.folder)
    }

    /// The verified recipes of the project, for the [export of a team](crate::recipes::team_skills).
    pub fn verified(&self) -> Result<Vec<Recipe>> {
        apart(|| {
            let project = self.project_id()?;
            let query = Query { reach: Reach::Project(&project), statuses: Some(&[Status::Verified]), ..Query::default() };
            recipes::list(&*self.brain.db()?, &query, 500)
        })
    }
}

#[async_trait]
impl OrgRecipes for BrainRecipes {
    fn find(&self, message: &str, paths: &[String]) -> Result<Option<Match>> {
        apart(|| {
            let project = self.project_id()?;
            let request = matcher::Request { message, project_id: Some(&project), open_paths: paths, limit: Some(1), ..matcher::Request::default() };
            Ok(matcher::find(&*self.brain.db()?, &request)?.into_iter().next())
        })
    }

    fn get(&self, id: &str) -> Result<Option<Recipe>> {
        apart(|| recipes::get(&*self.brain.db()?, id))
    }

    async fn capture(&self, landing: &RecipeCapture<'_>) -> Result<Captured> {
        let Some(checkpoints) = self.bytes.editor.checkpoints() else {
            return Ok(Captured::Skipped("this editor cannot keep recipe contents".into()));
        };
        let hash = |text: Option<&str>| text.map(crypto::sha256_hex);
        let change = |(path, before, after): &(&str, Option<&str>, Option<&str>)| {
            let (base, now) = (hash(*before), hash(*after));
            let change = FileChange::new(path, base.as_deref(), now.as_deref().zip(after.map(str::as_bytes)));
            FileChange { is_binary: change.is_binary || before.is_some_and(|text| text.contains('\0')), ..change }
        };
        let files: Vec<FileChange> = landing.files.iter().filter(|(_, before, after)| before != after).map(change).collect();
        let changes = Changes { checkpoint_id: landing.checkpoint_id.into(), files };
        let (project, session) = (self.project_id()?, session_id(&self.folder));
        let turn = capture::Turn { project_id: &project, session_id: &session, message: landing.intent, ..capture::Turn::default() };
        let kind = match landing.oracle.kind {
            OracleKind::Build => Check::Build,
            OracleKind::Test => Check::Test,
            OracleKind::Lsp => Check::Lsp,
            OracleKind::User => Check::User,
        };
        let verdict = Verdict { kind, passed: true, command: landing.oracle.command.clone(), signature: None };
        match capture::capture_landing(&self.brain, &turn, &changes, &verdict, &self.bytes, clock::now_ms()).await? {
            Outcome::Skipped(why) => Ok(Captured::Skipped(why.to_string())),
            Outcome::Captured { recipe, is_new, .. } => {
                // After the row, which keeps the bytes from being cleaned up.
                let used: HashSet<&str> = recipe.steps.iter().filter_map(|step| step.blob_hash.as_deref()).collect();
                let texts = landing.files.iter().filter_map(|(_, _, after)| *after).filter(|text| used.contains(crypto::sha256_hex(text).as_str()));
                let texts: Vec<String> = texts.map(str::to_owned).collect();
                checkpoints.put_blobs(&self.bytes.root.to_string_lossy(), &texts).await.context("the bytes of the recipe are not kept")?;
                Ok(Captured::Recipe(RecipeUse { id: recipe.id, how: if is_new { RecipeOrigin::Captured } else { RecipeOrigin::Repeated } }))
            }
        }
    }

    fn undo(&self, used: &RecipeUse) -> Result<()> {
        apart(|| {
            let db = self.brain.db()?;
            let Some(recipe) = recipes::get(&db, &used.id)? else { return Ok(()) };
            if used.how == RecipeOrigin::Replayed {
                recipes::record_revert(&db, &used.id)?;
            } else if matches!(recipe.status, Status::Candidate | Status::Verified) {
                recipes::transition(&db, &used.id, Status::Quarantined)?;
            }
            Ok(())
        })
    }

    async fn read_blob(&self, hash: &str) -> Result<Option<Vec<u8>>> {
        self.bytes.read_blob(hash).await
    }

    fn record_replay(&self, recipe_id: &str, outcome: ReplayOutcome) -> Result<()> {
        apart(|| recipes::record_replay(&*self.brain.db()?, recipe_id, outcome).map(drop))
    }
}

#[cfg(test)]
mod tests;
