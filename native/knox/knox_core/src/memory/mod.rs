// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memory Brain of a window ([`knox_brain::memory`]): it goes along with the turns, looks after its database, and answers the requests
//! of the Memory page.
//!
//! [`WindowMemory`] is made before the [`Core`], because it is one of its [`Features`]: [`WindowMemory::join`] puts it there, and
//! [`WindowMemory::serve`] answers the requests afterwards. The switches of the user count from one call to the next. While one of them is
//! off, nothing opens the database: a page gets the answer of an empty memory, and work that the user asked for is refused.

mod autonomous;
mod backup;
mod pages;
#[cfg(test)]
mod tests;

use crate::features::{EndedTurn, Features, Memory as TurnMemory};
use crate::history::blocking;
use crate::{Core, lock};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use knox_agent::autonomous::Autonomous;
use knox_agent::memory::{BrainHost, BrainService, Settings};
use knox_brain::brain::Brain;
use knox_brain::config::MemoryConfig;
use knox_brain::health::Upkeep;
use knox_brain::memory::{FinishedTurn, Memory, Notice, Start};
use knox_brain::post_turn;
use knox_brain::project_memory;
use knox_brain::soul::journal::{Compaction, Journal};
use knox_brain::soul::outcome::{self, Outcome};
use knox_brain::soul::{Event, Recorded};
use knox_llm::catalog::Catalogs;
use knox_shell::build::verify::should_verify_tool;
use knox_tools::context::{ToolContext, ToolEvents};
use knox_tools::events::ToolEvent;
use knox_types::protocol::events::{CompactionApplied, UiEvent};
use knox_types::protocol::turn::StartTurn;
use knox_types::{Llm, ModelDescription};
use knox_util::log::Logger;
use knox_util::messenger::Messenger;
use knox_util::paths::carried;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::runtime::Handle;

const LOG: Logger = Logger("Memory");

/// The switches of the user.
#[derive(Clone, Debug, PartialEq)]
pub struct Switches {
    /// `knoxchat.memoryBrain.enabled`.
    pub enabled: bool,
    /// `knoxchat.memoryBrain.workspaceEnabled`.
    pub workspace_enabled: bool,
    /// `knoxchat.memoryBrain.maxBytes`.
    pub max_bytes: Option<f64>,
    /// `knoxchat.recipes.enabled`.
    pub recipes: bool,
    /// `knoxchat.selfImprove.enabled`.
    pub self_improve: bool,
}

impl Default for Switches {
    fn default() -> Self {
        Self { enabled: true, workspace_enabled: true, max_bytes: None, recipes: false, self_improve: false }
    }
}

/// What a window gives its memory.
pub struct MemoryParts {
    pub runtime: Handle,
    /// The `rg` that comes with the app; empty: the one on the `PATH`.
    pub ripgrep: PathBuf,
    pub catalogs: Arc<Catalogs>,
    /// The bytes of a blob of the checkpoints, by its hash.
    pub blob_size: Box<dyn Fn(&str) -> u64 + Send + Sync>,
    pub switches: Switches,
}

pub struct WindowMemory {
    pub memory: Memory,
    /// What the tools did in each session.
    pub journal: Arc<Journal>,
    upkeep: Arc<Upkeep>,
    host: Arc<BrainHost>,
    runs: Autonomous,
    runtime: Handle,
    switches: Mutex<Switches>,
    models: Mutex<Vec<ModelDescription>>,
    /// The last event of each session before the turn that runs in it.
    marks: Mutex<HashMap<String, i64>>,
}

/// The brains of all windows. They are on one file.
static BRAINS: Mutex<Vec<Weak<Brain>>> = Mutex::new(Vec::new());

fn log_error<T>(what: &str, result: Result<T>) -> Option<T> {
    result.inspect_err(|error| LOG.warn(format_args!("{what}: {error:#}"))).ok()
}

impl WindowMemory {
    pub fn new(parts: MemoryParts) -> Arc<Self> {
        let MemoryParts { runtime, ripgrep, catalogs, blob_size, switches } = parts;
        let brain = Arc::new(Brain::of_user());
        {
            let mut brains = lock(&BRAINS);
            brains.retain(|brain| brain.strong_count() > 0);
            brains.push(Arc::downgrade(&brain));
        }
        let journal = Arc::new(Journal::new(should_verify_tool));
        let upkeep = Arc::new(Upkeep::new(Arc::clone(&brain)));
        let host = Arc::new(BrainHost::new(runtime.clone(), ripgrep, catalogs, Arc::clone(&journal), blob_size));
        let this = Arc::new(Self {
            memory: Memory::with(brain, host.clone(), upkeep.clone()),
            journal,
            upkeep,
            host,
            runs: Autonomous::default(),
            runtime,
            switches: Mutex::new(switches),
            models: Mutex::default(),
            marks: Mutex::default(),
        });
        this.apply();
        this
    }

    pub fn brain(&self) -> &Arc<Brain> {
        self.memory.brain()
    }

    /// Puts the memory where the core looks for it.
    pub fn join(self: &Arc<Self>, features: Features) -> Features {
        let service = Arc::new(BrainService(self.memory.clone()));
        Features {
            memory: Arc::new(Arc::clone(self)),
            memory_actions: Some(service.clone()),
            project_memory: Some(service),
            events: Some(self.clone()),
            ..features
        }
    }

    /// Answers the requests about memory, and tells the UI what happens to it.
    pub fn serve(self: &Arc<Self>, core: &Arc<Core>) {
        pages::serve(self, &core.messenger);
        backup::serve(self, &core.messenger);
        pages::serve_prompts(self, core);
        autonomous::serve(self, core);
        let messenger = Arc::downgrade(&core.messenger);
        self.memory.listen(move |notice| tell(&messenger, notice));
    }

    pub fn switches(&self) -> Switches {
        lock(&self.switches).clone()
    }

    /// The user changed a setting. Memory that is switched on again opens its database.
    pub fn change_switches(self: &Arc<Self>, change: impl FnOnce(&mut Switches)) {
        let (before, now) = {
            let mut switches = lock(&self.switches);
            let before = switches.clone();
            change(&mut switches);
            (before, switches.clone())
        };
        if before != now {
            let was_enabled = self.memory.is_enabled();
            self.apply();
            if !was_enabled {
                self.open();
            }
        }
    }

    fn apply(&self) {
        let switches = self.switches();
        let brain = self.brain();
        brain.set_enabled(switches.enabled);
        brain.set_workspace_enabled(switches.workspace_enabled);
        if let Some(bytes) = switches.max_bytes {
            brain.shared_config().set_max_bytes(bytes);
        }
        self.host.set(Settings { models: lock(&self.models).clone(), recipes: switches.recipes, self_improve: switches.self_improve });
    }

    /// Opens the database, so that the first turn does not wait for it, and takes over the memories of the time before the brain.
    fn open(self: &Arc<Self>) {
        if !self.memory.is_enabled() {
            return;
        }
        let this = Arc::clone(self);
        self.runtime.spawn_blocking(carried(move || {
            log_error("The memory cannot be opened", this.brain().db().map(drop));
            Memory::warm_up();
            let old = project_memory::old_store();
            if old.exists() {
                log_error("The memories of an earlier version stay where they are", this.memory.change(|db| project_memory::import_old_store(db, &old)));
            }
        }));
    }

    /// Records what happened in a session. The work goes on without it.
    pub async fn record(self: &Arc<Self>, event: Event) -> i64 {
        let this = Arc::clone(self);
        let recorded = blocking(move || this.journal.record(this.brain(), event)).await;
        log_error("An event was not recorded", recorded.and_then(|recorded| recorded)).unwrap_or_default()
    }

    /// The last event of a session.
    pub fn last_event(&self, session_id: &str) -> Option<Recorded> {
        self.journal.last(session_id)
    }

    /// Deletes all memories for good. The other windows let go of the file first: they would go on writing into a deleted one.
    fn wipe(&self) -> Result<Option<PathBuf>> {
        let others: Vec<Arc<Brain>> = lock(&BRAINS).iter().filter_map(Weak::upgrade).filter(|brain| !Arc::ptr_eq(brain, self.brain())).collect();
        for brain in others.iter().filter(|brain| brain.path() == self.brain().path()) {
            brain.close();
        }
        self.memory.wipe()
    }
}

fn tell(messenger: &Weak<Messenger>, notice: &Notice) {
    let Some(messenger) = messenger.upgrade() else { return };
    messenger.send(match notice {
        Notice::Event(event) => {
            UiEvent::MemoryEvent { kind: event.name.into(), timestamp: event.timestamp.clone(), data: event.data.as_object().cloned().unwrap_or_default() }
        }
        Notice::Changed => UiEvent::MemoryChanged,
    });
}

#[async_trait]
impl ToolEvents for WindowMemory {
    async fn record(&self, event: ToolEvent) {
        // The tools and the brain do not know each other, but both keep the names of 2.x.
        let event = serde_json::to_value(&event).and_then(serde_json::from_value::<Event>).context("An event of a tool has another form");
        let Some(event) = log_error("An event was not recorded", event) else { return };
        let (journal, brain) = (Arc::clone(&self.journal), Arc::clone(self.brain()));
        let recorded = blocking(move || journal.record(&brain, event)).await;
        log_error("An event was not recorded", recorded.and_then(|recorded| recorded));
    }
}

#[async_trait]
impl TurnMemory for Arc<WindowMemory> {
    fn start(&self) {
        self.open();
        let sleeper = Arc::clone(self.memory.sleeper());
        self.runtime.spawn(async move { sleeper.watch().await });
    }

    fn use_model(&self, llm: Arc<dyn Llm>) {
        self.memory.set_model(Some(llm));
    }

    fn use_models(&self, models: &[ModelDescription]) {
        *lock(&self.models) = models.to_vec();
        self.apply();
    }

    fn config(&self) -> Arc<MemoryConfig> {
        self.brain().config()
    }

    fn active_session(&self) -> Option<String> {
        self.memory.active_session()
    }

    async fn offers_tool(&self) -> bool {
        let memory = self.memory.clone();
        log_error("The memory cannot be read", blocking(move || memory.is_worth_offering()).await).unwrap_or(false)
    }

    async fn turn_started(&self, turn: &StartTurn, workspace_dir: &str) -> u64 {
        let config = self.brain().config();
        let mark = self.journal.last(&turn.session_id).map_or(0, |last| last.episodic_id);
        lock(&self.marks).insert(turn.session_id.clone(), mark);
        let (memory, turn, folder) = (self.memory.clone(), turn.clone(), workspace_dir.to_owned());
        let started =
            blocking(move || memory.start_turn(&Start { session_id: &turn.session_id, title: &turn.title, folder: &folder, user_message: &turn.user_message }));
        let limit = Duration::from_secs_f64((config.memory_track_session_timeout_ms / 1000.0).clamp(0.0, 1e6));
        match tokio::time::timeout(limit, started).await {
            Ok(started) => drop(log_error("The message was not recorded", started.and_then(|started| started))),
            Err(_) => LOG.warn("The message is still being recorded, and the turn goes on"),
        }
        config.memory_build_timeout_ms as u64
    }

    fn outcome(&self, session_id: &str) -> Outcome {
        let mark = lock(&self.marks).remove(session_id);
        mark.map(|mark| outcome::of_turn(&self.journal.events(session_id), mark)).unwrap_or_default()
    }

    async fn turn_ended(&self, ended: &EndedTurn) {
        let turn = post_turn::Turn {
            session_id: &ended.turn.session_id,
            user_message: &ended.turn.user_message,
            assistant_message: &ended.turn.assistant_message,
            tool_summary: &ended.tools,
            title: &ended.turn.title,
            workspace_dir: &ended.workspace_dir,
            turn_id: None,
            succeeded: ended.outcome.succeeded,
            user_corrected: ended.outcome.is_corrected.then_some(true),
            // Memory was told of the recipe when its text went into the prompt.
            recipe_hint: None,
        };
        log_error("Nothing was learned from a turn", self.memory.finish_turn(&FinishedTurn { turn, is_cancelled: ended.is_cancelled }).await);
    }

    async fn for_child(&self, prompt: &str, cx: &ToolContext) -> Option<String> {
        BrainService(self.memory.clone()).for_child(prompt, cx).await
    }

    async fn compacted(&self, compaction: &CompactionApplied) {
        if !self.memory.is_enabled() {
            return;
        }
        let (this, compaction) = (Arc::clone(self), compaction.clone());
        let session = self.active_session();
        let pinned = blocking(move || {
            this.journal.pin_compaction(
                this.brain(),
                &Compaction {
                    session_id: session.as_deref(),
                    tokens_saved: compaction.tokens_saved,
                    messages_before: compaction.original_message_count as usize,
                    messages_after: compaction.compacted_message_count as usize,
                    summary: compaction.summary_text.as_deref().unwrap_or_default(),
                },
            )
        });
        log_error("A shorter chat was not noted", pinned.await.and_then(|pinned| pinned));
    }

    async fn forget_session(&self, session_id: &str) {
        self.runs.cancel(session_id);
        lock(&self.marks).remove(session_id);
        if self.memory.is_enabled() {
            log_error("The memory of a deleted chat stays", self.memory.delete_session(session_id).await);
        }
    }

    fn quit(&self) {
        self.runs.cancel_all();
        log_error("The open conversations were not saved", self.memory.quit());
    }
}
