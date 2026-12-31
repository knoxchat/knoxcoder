// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Memory while the app runs (`BrainManager`): what a turn of a chat, the memory tool and the Memory page call.
//!
//! There is one [`Memory`] for each process and database. It holds the open conversations, what each waiting answer was shown, the probes
//! that wait and those who listen, and is passed around as a clone. All of it is given up with the last clone; [`Memory::quit`] saves what
//! has to last.
//!
//! What only works on the database is a plain function that takes a few milliseconds: async callers put it on a blocking thread. What may
//! ask a model is async, and goes on without one.
//!
//! Locks are taken in this order and never the other way round: the list of conversations, one conversation, the database, and last any
//! of the small ones, which are held for a line or two. Nobody is told of a change while one is held.

mod context;
mod department;
mod dispatch;
mod events;
mod facts;
mod format;
mod pages;
mod probes;
mod report;
mod sessions;
mod turn;

pub use context::{ContextRequest, PipelineCall, PipelineRun, TimedContext};
pub use events::{Event, Notice};
pub use facts::{Recall, Recalled, RecalledFact, StoredFact};
pub use sessions::Start;
pub use turn::{FinishedTurn, NewMessage};

use crate::brain::{Brain, DbGuard};
use crate::config::MemoryConfig;
use crate::extraction::rules;
use crate::graph;
use crate::llm::{self, Ask, MemoryModel};
use crate::pipeline::phases::Progress;
use crate::pipeline::session::Session;
use crate::pipeline::shown::Prompts;
use crate::recipes::memory_link::Memories;
use crate::retrieval::ripgrep::Needle;
use crate::retrieval::tree::BeamCapacity;
use crate::sleep::Cycle;
use crate::sleep::schedule::Sleeper;
use crate::store::Db;
use crate::text::sanitize;
use crate::text::words::detect_intent;
use crate::types::MemoryRef;
use crate::window::MemoryWindow;
use anyhow::Result;
use async_trait::async_trait;
use events::{Listeners, News};
use indexmap::IndexMap;
use knox_types::{CancellationToken, Llm};
use knox_util::log::Logger;
use parking_lot::Mutex;
use probes::Probes;
use report::Usage;
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use turn::Finished;

const LOG: Logger = Logger("brain");
/// More conversations than this are not held at a time; the one that was opened first is saved and opened again when it is used.
const OPEN_MAX: usize = 64;

/// What memory needs to know from the app.
#[async_trait]
pub trait Host: Send + Sync {
    /// The window of a model by its id, for the models in the settings of memory.
    fn window_of(&self, model: &str) -> MemoryWindow {
        MemoryWindow::new(model, None, None)
    }

    /// What ripgrep prints for each needle in a folder, with [`Needle::search_options`], after `limit` at the latest. It is called on the
    /// thread of the caller, while nothing is locked.
    fn search_files(&self, _folder: &str, _needles: &[Needle], _limit: Duration) -> Vec<String> {
        Vec::new()
    }

    /// The last checkpoint of the files that a conversation made ([`crate::soul::journal`]), to offer it next to a deleted memory.
    fn last_workspace_checkpoint(&self, _session_id: &str) -> Option<String> {
        None
    }

    /// Work after each sleep, before it is recorded (MC-40), such as the budget of the recipes and [`crate::recipes::self_review`].
    async fn after_sleep(&self, _brain: &Brain, _memories: &dyn Memories) -> Result<()> {
        Ok(())
    }
}

/// An app that knows no models and searches no files.
impl Host for () {}

/// The part of memory that looks after the database: checkpoints, statistics and repair.
pub trait Care: Send + Sync {
    /// A fact was stored or changed.
    fn changed(&self, _db: &Db) {}

    /// Something is about to be deleted: the place for a checkpoint.
    fn before_destructive(&self, _db: &Db, _operation: &str) {}

    /// A prompt got so many tokens of `window`.
    fn built(&self, _tokens: u64, _window: u64, _took: Duration) {}

    /// A node of the summary tree stood for old turns.
    fn saved(&self, _tokens: u64) {}

    fn before_consolidation(&self) -> Result<()> {
        Ok(())
    }

    fn consolidated(&self, _cycle: &Cycle, _took: Duration) {}
}

/// Nothing is looked after.
impl Care for () {}

#[derive(Clone)]
pub struct Memory {
    inner: Arc<Inner>,
    sleeper: Arc<Sleeper>,
}

/// Without the [`Sleeper`], which holds it as the parts of a sleep.
struct Inner {
    brain: Arc<Brain>,
    model: Arc<MemoryModel>,
    cancel: CancellationToken,
    host: Arc<dyn Host>,
    care: Arc<dyn Care>,
    open: Mutex<Open>,
    /// The memories in the working memory of each conversation, for those who have locked something else already.
    held: Mutex<HashMap<String, HashSet<MemoryRef>>>,
    prompts: Mutex<Prompts>,
    progress: Mutex<Progress>,
    beam: Mutex<BeamCapacity>,
    finished: Mutex<Finished>,
    probes: Probes,
    usage: Mutex<Usage>,
    listeners: Listeners,
}

#[derive(Default)]
struct Open {
    sessions: IndexMap<String, Arc<Mutex<Session>>>,
    /// The conversation that the user looks at.
    active: Option<String>,
    /// Nothing is written for these any more, whatever still runs.
    deleted: HashSet<String>,
}

impl Memory {
    pub fn new(brain: Arc<Brain>) -> Self {
        Self::with(brain, Arc::new(()), Arc::new(()))
    }

    pub fn with(brain: Arc<Brain>, host: Arc<dyn Host>, care: Arc<dyn Care>) -> Self {
        let (model, cancel) = (Arc::new(MemoryModel::default()), CancellationToken::new());
        let inner = Arc::new(Inner {
            brain: brain.clone(),
            model: model.clone(),
            cancel: cancel.clone(),
            host,
            care,
            open: Mutex::default(),
            held: Mutex::default(),
            prompts: Mutex::default(),
            progress: Mutex::default(),
            beam: Mutex::default(),
            finished: Mutex::default(),
            probes: Probes::default(),
            usage: Mutex::default(),
            listeners: Listeners::default(),
        });
        let sleeper = Arc::new(Sleeper::new(brain, model, inner.clone(), cancel));
        Self { inner, sleeper }
    }

    pub fn brain(&self) -> &Arc<Brain> {
        &self.inner.brain
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.brain.is_enabled()
    }

    /// The model that memory may ask, which is that of the chat (`setLlm`). Its window is what memory plans for.
    pub fn set_model(&self, llm: Option<Arc<dyn Llm>>) {
        if let Some(llm) = &llm {
            self.inner.brain.set_window(MemoryWindow::of(&**llm));
        }
        self.inner.model.set(llm);
    }

    /// Calls `listener` for every [`Notice`] until [`Self::stop_listening`] gets the number that this returns. It is called on the thread
    /// of the change and has to be quick.
    pub fn listen(&self, listener: impl Fn(&Notice) + Send + Sync + 'static) -> u64 {
        self.inner.listeners.add(Arc::new(listener))
    }

    pub fn stop_listening(&self, listener: u64) {
        self.inner.listeners.remove(listener);
    }

    /// Reads a message without keeping anything, on a thread that may wait. The patterns for it are compiled when they are first used, and that
    /// is most of the time that the first turn of a window would take.
    pub fn warm_up() {
        const MESSAGE: &str = "We always deploy the service with the script ship.sh.";
        rules::extract(MESSAGE, "user");
        graph::extract(MESSAGE);
        detect_intent(MESSAGE, "", MemoryConfig::default().topic_shift_jaccard);
        llm::estimate_importance(MESSAGE, "user");
        sanitize::scan(MESSAGE);
    }

    /// The schedule of the sleeps: run [`Sleeper::watch`] once, on a task of its own.
    pub fn sleeper(&self) -> &Arc<Sleeper> {
        &self.sleeper
    }

    /// Before the app quits: saves the working memory of every open conversation and ends what runs in the background. The database is
    /// not closed.
    pub fn quit(&self) -> Result<()> {
        self.inner.cancel.cancel();
        self.inner.save_all()
    }
}

impl Inner {
    fn db(&self) -> Result<DbGuard<'_>> {
        self.brain.db()
    }

    fn ask(&self) -> Ask<'_> {
        Ask { brain: &self.brain, model: &self.model, cancel: &self.cancel }
    }

    fn window(&self) -> MemoryWindow {
        self.brain.window().unwrap_or_else(|| MemoryWindow::new("", None, None))
    }

    /// Does `work`, and tells what it says happened once everything that it locked is free again.
    fn telling<T>(&self, work: impl FnOnce(&mut News) -> Result<T>) -> Result<T> {
        let mut news = News::default();
        let result = work(&mut news);
        self.listeners.tell(news);
        result
    }

    /// Runs beside the chat. Without a runtime, as in a plain program, it is left out: nothing of it is needed.
    fn in_background(self: &Arc<Self>, work: impl Future<Output = ()> + Send + 'static) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let cancel = self.cancel.clone();
            runtime.spawn(async move {
                tokio::select! {
                    () = cancel.cancelled() => {}
                    () = work => {}
                }
            });
        }
    }
}

#[cfg(test)]
mod tests;
