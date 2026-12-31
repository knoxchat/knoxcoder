// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Recipes in a window (`host/extension/recipe*.ts`): they are made of verified turns, offered for requests like them, applied with the
//! tools of the agent, and judged by what the user does with the result. What a recipe is and which one fits is in [`knox_brain::recipes`].
//!
//! - [`turn`] is what happens before and after a turn of the chat.
//! - [`replay`] shows and applies a recipe, on the workspace that [`site`] is.
//! - [`pages`] answers the Memory page, and [`agent`] answers `builtin_recipe`.
//! - [`feedback`] hears of diffs, saved files, restored checkpoints and shared bundles.
//!
//! Recipes are in the database of the Memory Brain. Without memory there are none, whatever their own switch says. The switch is about what
//! happens by itself: the recipes that are there can be seen, changed and applied while it is off.

mod agent;
mod feedback;
mod pages;
mod replay;
mod site;
#[cfg(test)]
mod tests;
mod turn;

use crate::memory::switches;
use crate::{Editor, Window};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use knox_brain::project;
use knox_brain::recipes::adapt::Plan;
use knox_brain::recipes::{Recipe, matcher, metrics, store};
use knox_brain::store::Db;
use knox_checkpoints::store::audit;
use knox_core::features::{RecipeStart, Recipes};
use knox_core::memory::WindowMemory;
use knox_types::Ide;
use knox_types::protocol::turn::{FinishTurn, RecipeCaptureOutcome, RecipeMatchOutcome, StartTurn};
use knox_util::log::Logger;
use knox_util::paths::carried;
use knox_util::uri;
use site::Site;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use tokio::runtime::Handle;

const LOG: Logger = Logger("Recipes");
/// The captures that the page shows.
const CAPTURES: usize = 10;

/// Where a turn began.
#[derive(Clone, Debug, Default)]
struct TurnStart {
    /// The last event before it.
    mark: i64,
    checkpoint_id: Option<String>,
}

/// The last turn that ended, for "Save as recipe".
#[derive(Clone, Debug)]
struct LastTurn {
    session_id: String,
    message: String,
    /// The checkpoint before it.
    checkpoint_id: Option<String>,
}

#[derive(Default)]
struct State {
    /// The turns that run, by session.
    turns: HashMap<String, TurnStart>,
    /// The sessions whose turn the user does not want to keep.
    refused: HashSet<String>,
    last_turn: Option<LastTurn>,
    /// The newest last.
    captures: VecDeque<RecipeCaptureOutcome>,
    last_match: Option<RecipeMatchOutcome>,
    /// What a model made of a recipe and the user has been shown, by recipe. An approval on the page applies exactly this.
    plans: HashMap<String, Plan>,
}

/// The project that the window works in: its first folder.
#[derive(Clone, Debug)]
struct Project {
    uri: String,
    id: String,
}

impl Project {
    fn root(&self) -> PathBuf {
        uri::to_path(&self.uri)
    }

    /// MC-82, MC-90: an id that comes from a page is not trusted. The recipe of another project is as one that is not there.
    fn holds(&self, recipe: &Recipe) -> bool {
        matcher::applies_in(recipe, Some(&self.id))
    }
}

pub(crate) struct WindowRecipes {
    memory: Arc<WindowMemory>,
    editor: Arc<dyn Editor>,
    runtime: Handle,
    this: Weak<Self>,
    window: OnceLock<Weak<Window>>,
    state: Mutex<State>,
    /// One replay at a time: the undo of one would take the files of the other with it.
    replaying: tokio::sync::Mutex<()>,
}

impl WindowRecipes {
    pub fn new(memory: Arc<WindowMemory>, editor: Arc<dyn Editor>, runtime: Handle) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            memory,
            editor,
            runtime,
            this: this.clone(),
            window: OnceLock::new(),
            state: Mutex::default(),
            replaying: tokio::sync::Mutex::default(),
        })
    }

    /// Answers the requests about recipes, and hears of what the user does with files.
    pub fn serve(self: &Arc<Self>, window: &Arc<Window>) {
        drop(self.window.set(Arc::downgrade(window)));
        pages::serve(self, window);
        feedback::follow(self);
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn window(&self) -> Result<Arc<Window>> {
        self.window.get().and_then(Weak::upgrade).context("The window is closed")
    }

    /// There is a database that may be opened.
    fn has_memory(&self) -> bool {
        self.memory.memory.is_enabled()
    }

    /// Recipes are made, offered and judged.
    fn is_on(&self) -> bool {
        self.has_memory() && self.memory.switches().recipes
    }

    async fn db<T: Send + 'static>(&self, work: impl FnOnce(&Db) -> Result<T> + Send + 'static) -> Result<T> {
        if !self.has_memory() {
            bail!("The Memory Brain is off.");
        }
        let brain = self.memory.brain().clone();
        tokio::task::spawn_blocking(carried(move || work(&*brain.db()?))).await?
    }

    async fn project_at(&self, uri: &str) -> Result<Project> {
        let folder = uri.to_owned();
        let id = self.db(move |db| project::resolve_id(db, &folder)).await?;
        Ok(Project { uri: uri.into(), id })
    }

    async fn project(&self) -> Result<Project> {
        let folder = self.window()?.ide.workspace_dirs().await?.into_iter().next().unwrap_or_default();
        self.project_at(&folder).await
    }

    fn site(&self, project: &Project) -> Result<Site> {
        if project.uri.is_empty() {
            bail!("No workspace folder.");
        }
        Ok(Site::new(self.window()?, project.root()))
    }

    /// The recipe, if it applies in the project.
    async fn find(&self, project: &Project, id: &str) -> Result<Option<Recipe>> {
        let id = id.to_owned();
        Ok(self.db(move |db| store::get(db, &id)).await?.filter(|recipe| project.holds(recipe)))
    }

    /// Writes a line for the dashboard into the log of the checkpoints. Nobody waits for it.
    fn audit(&self, event: metrics::Event) {
        let Ok(window) = self.window() else { return };
        let manager = window.checkpoints.manager.clone();
        self.runtime.spawn(async move {
            if manager.is_ready()
                && let Err(error) = manager.change_active("audit", move |engine| Ok(engine.audit(audit_event(event)))).await
            {
                LOG.debug(format_args!("The dashboard misses an event: {error:#}"));
            }
        });
    }

    /// Takes over the switches after one of them was written.
    fn read_switches(&self) {
        self.memory.change_switches(|now| *now = switches(&*self.editor));
    }
}

fn audit_event(event: metrics::Event) -> audit::Event {
    let action = match event.action {
        metrics::Action::Replay => audit::Action::RecipeReplay,
        metrics::Action::Revert => audit::Action::RecipeRevert,
        metrics::Action::Capture => audit::Action::RecipeCapture,
        metrics::Action::Match => audit::Action::RecipeMatch,
    };
    let outcome = if event.is_success { audit::Outcome::Success } else { audit::Outcome::Failure };
    audit::Event { resource_id: event.resource_id, counts: event.counts, details: event.details, ..audit::Event::new(action, outcome) }
}

#[async_trait]
impl Recipes for WindowRecipes {
    async fn turn_started(&self, turn: &StartTurn, workspace_dir: &str) -> RecipeStart {
        self.begin_turn(turn, workspace_dir).await
    }

    async fn turn_ended(&self, turn: &FinishTurn, workspace_dir: &str) -> Option<RecipeCaptureOutcome> {
        self.end_turn(turn, workspace_dir).await
    }
}
