// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memory Brain in the app ([`knox_brain::memory`]): `builtin_memory` and `@memory` for a chat, and what the brain asks the app for.
//!
//! The app makes one [`Memory`] with a [`BrainHost`] and hands a [`BrainService`] around it to the tools and the context providers.

use crate::context::ProjectMemory;
use anyhow::Result;
use async_trait::async_trait;
use knox_brain::brain::Brain;
use knox_brain::inject_format;
use knox_brain::memory::{ContextRequest, Host, Memory};
use knox_brain::project_memory::{Category, Item};
use knox_brain::recipes::memory_link::Memories;
use knox_brain::recipes::{budget, self_review};
use knox_brain::retrieval::context::NOTHING_FOUND;
use knox_brain::retrieval::ripgrep::Needle;
use knox_brain::soul::journal::Journal;
use knox_brain::window::MemoryWindow;
use knox_llm::catalog::Catalogs;
use knox_llm::constants;
use knox_tools::context::{MemoryActions, ToolContext};
use knox_tools::ripgrep;
use knox_tools::tool::Args;
use knox_types::ModelDescription;
use knox_util::log::Logger;
use knox_util::{clock, js, paths, uri};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::runtime::Handle;

const LOG: Logger = Logger("brain");
/// The most that a child agent gets.
const CHILD_TOKENS: u64 = 2000;
/// For ripgrep to end after its limit, and to hand over what it has found until then.
const GRACE: Duration = Duration::from_millis(100);

/// The brain as the tools and the context providers of a chat see it.
#[derive(Clone)]
pub struct BrainService(pub Memory);

#[async_trait]
impl MemoryActions for BrainService {
    fn is_enabled(&self) -> bool {
        self.0.is_enabled()
    }

    async fn dispatch(&self, action: &str, mut args: Args, cx: &ToolContext) -> Result<String> {
        let is_child = cx.soul.readonly_memory;
        if !is_child {
            // The model of a child is not the one that the next prompt of the chat is for.
            self.0.set_model(Some(cx.llm.clone()));
        }
        args.insert("from_child".into(), is_child.into());
        let has_session = args.get("session_id").and_then(|id| id.as_str()).is_some_and(|id| !js::trim(id).is_empty());
        if let Some(session) = cx.soul.session_id.as_ref().filter(|_| !has_session) {
            args.insert("session_id".into(), session.clone().into());
        }
        self.0.dispatch(action, args).await
    }
}

#[async_trait]
impl ProjectMemory for BrainService {
    async fn recent(&self, limit: usize) -> Result<Vec<Item>> {
        self.facts("", None, limit).await
    }

    async fn recall(&self, query: &str, category: Option<Category>, limit: usize) -> Result<Vec<Item>> {
        self.facts(query, category, limit).await
    }
}

impl BrainService {
    /// What a child agent is told of the memory of its parent's conversation, for [`ChildAgents::memories`]. The answer of the
    /// conversation is not settled against it.
    ///
    /// [`ChildAgents::memories`]: knox_tools::child::ChildAgents::memories
    pub async fn for_child(&self, prompt: &str, cx: &ToolContext) -> Option<String> {
        let session_id = Some(cx.soul.session_id.clone().or_else(|| self.0.active_session())?);
        let request = ContextRequest { message: prompt.into(), session_id, max_tokens: Some(CHILD_TOKENS), ephemeral: true, ..ContextRequest::default() };
        let built = self.0.build_context_in_time(request, &cx.cancel).await.built?;
        (!built.context.is_empty() && built.context != NOTHING_FOUND).then(|| inject_format::quote(&format!("## Parent memory\n{}", built.context)))
    }

    async fn facts(&self, query: &str, category: Option<Category>, limit: usize) -> Result<Vec<Item>> {
        let (memory, query) = (self.0.clone(), query.to_owned());
        tokio::task::spawn_blocking(move || memory.project_facts(&query, category, Some(limit))).await?
    }
}

/// What the brain takes from the settings.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    /// `models:`, for their windows.
    pub models: Vec<ModelDescription>,
    /// `knoxchat.recipes.enabled`: old and useless recipes go after a sleep.
    pub recipes: bool,
    /// `knoxchat.selfImprove.enabled`: a sleep reviews what failed again and again (MC-40). It needs `recipes`.
    pub self_improve: bool,
}

/// What the brain needs from the app.
pub struct BrainHost {
    /// Runs the searches in files.
    pub runtime: Handle,
    /// The `rg` that comes with the app; empty: the one on the `PATH`.
    pub ripgrep: PathBuf,
    pub catalogs: Arc<Catalogs>,
    pub journal: Arc<Journal>,
    /// The bytes of a blob of the checkpoints, by its hash.
    pub blob_size: Box<dyn Fn(&str) -> u64 + Send + Sync>,
    /// Where drafts for recipes go.
    pub reports: PathBuf,
    settings: Mutex<Settings>,
}

impl BrainHost {
    pub fn new(runtime: Handle, ripgrep: PathBuf, catalogs: Arc<Catalogs>, journal: Arc<Journal>, blob_size: Box<dyn Fn(&str) -> u64 + Send + Sync>) -> Self {
        Self { runtime, ripgrep, catalogs, journal, blob_size, reports: paths::global().join("reports"), settings: Mutex::default() }
    }

    /// At the start, and whenever the settings were loaded again.
    pub fn set(&self, settings: Settings) {
        *self.settings.lock() = settings;
    }
}

#[async_trait]
impl Host for BrainHost {
    /// By the settings, else by the lists of the providers, else by its name.
    fn window_of(&self, model: &str) -> MemoryWindow {
        let configured = self.settings.lock().models.iter().find(|known| known.model == model || known.title == model).cloned();
        let model = configured.as_ref().map_or(model, |known| &known.model);
        let listed = || self.catalogs.knox.find(model).or_else(|| self.catalogs.openrouter.find(model));
        let of_list = || listed().and_then(|entry| Some((entry.context_length()?, entry.recommended_max_tokens())));
        let (context, answer) = match of_list() {
            Some((context, answer)) => (Some(context), answer),
            None => constants::limits_of(model).map(|(context, answer)| (Some(context), Some(answer))).unwrap_or_default(),
        };
        let set = |known: &ModelDescription| (known.context_length, known.completion_options.as_ref().and_then(|options| options.max_tokens));
        let (own_context, own_answer) = configured.as_ref().map(set).unwrap_or_default();
        MemoryWindow::new(model, own_context.or(context), own_answer.or(answer))
    }

    fn search_files(&self, folder: &str, needles: &[Needle], limit: Duration) -> Vec<String> {
        let folder = if folder.starts_with("file:") { uri::to_path(folder) } else { PathBuf::from(folder) };
        let (send, found) = std::sync::mpsc::channel();
        for (at, needle) in needles.iter().cloned().enumerate() {
            let (send, ripgrep, folder) = (send.clone(), self.ripgrep.clone(), folder.clone());
            self.runtime.spawn(async move {
                let output = ripgrep::search(&ripgrep, &[folder], &needle.pattern, &needle.search_options(), limit).await;
                // Nobody listens after the limit.
                let _ = send.send((at, output));
            });
        }
        drop(send);
        let mut outputs = vec![String::new(); needles.len()];
        // This thread waits, also when it is one of the runtime, which cannot search meanwhile if it has no other: so it never waits long.
        let end = Instant::now() + limit + GRACE;
        while let Ok((at, output)) = found.recv_timeout(end.saturating_duration_since(Instant::now())) {
            match output {
                Ok(output) => outputs[at] = output,
                Err(error) => LOG.debug(format_args!("the files were not searched: {error:#}")),
            }
        }
        outputs
    }

    fn last_workspace_checkpoint(&self, session_id: &str) -> Option<String> {
        self.journal.last(session_id)?.event.workspace_checkpoint_id.filter(|id| !id.is_empty())
    }

    /// The budget of the recipes, then the review. One that fails does not stop the other.
    async fn after_sleep(&self, brain: &Brain, memories: &dyn Memories) -> Result<()> {
        let (recipes, self_improve) = {
            let settings = self.settings.lock();
            (settings.recipes, settings.self_improve)
        };
        if !recipes {
            return Ok(());
        }
        let now = clock::now_ms();
        match brain.db().and_then(|db| budget::maintain(&db, &*self.blob_size, now)) {
            Ok(done) if !done.retired.is_empty() || done.purged > 0 => {
                LOG.info(format_args!("{} recipes were retired and {} old ones deleted", done.retired.len(), done.purged));
            }
            Ok(_) => {}
            Err(error) => LOG.warn(format_args!("the budget of the recipes was not kept: {error:#}")),
        }
        if self_improve {
            let review = self_review::run(brain, memories, now).await?;
            let report = &review.report;
            if report.error_fixes > 0 || !report.quarantined.is_empty() || !report.merged.is_empty() {
                let (fixes, quarantined, merged) = (report.error_fixes, report.quarantined.len(), report.merged.len());
                LOG.info(format_args!("{} events reviewed: {fixes} fixes noted, {quarantined} recipes quarantined, {merged} merged", review.events));
            }
            if !review.drafts.is_empty() {
                let path = self_review::write_draft_page(&self_review::draft_page(&review.drafts, now), &self.reports, now)?;
                LOG.info(format_args!("{} drafts for recipes are in {}", review.drafts.len(), path.display()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
