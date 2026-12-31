// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the checkpoints need from the editor (`knox_checkpoints::host::Host`), on top of [`Editor`].
//! The Memory Brain and the recipes hear of the checkpoints through [`Learning`]; a window without an agent has none.

use crate::Editor;
use crate::editor::{FileDialog, Input, Pick, PickItem, ShowDocument};
use crate::recipes::WindowRecipes;
use anyhow::Result;
use async_trait::async_trait;
use futures::FutureExt;
use knox_brain::soul::journal::{self, Checkpoint};
use knox_brain::soul::turn::Turns;
use knox_brain::soul::{Event, EventKind};
use knox_brain::store::turn_voids::{VoidReason, void_latest};
use knox_checkpoints::TEXTS;
use knox_checkpoints::engine::transfer::OnRecipes;
use knox_checkpoints::host::{Choice, Host, Level, MemoryPin, MemoryRewind, Progress, Question, RestoredCheckpoint};
use knox_config::policy::command::dangerous_command;
use knox_core::memory::WindowMemory;
use knox_types::ToastType;
use knox_types::protocol::Request;
use knox_types::protocol::core::OrgTreeRestored;
use knox_types::protocol::events::{CheckpointRestored, UiEvent};
use knox_util::log::Logger;
use knox_util::messenger::Messenger;
use knox_util::{paths, uri};
use serde_json::{Value, json};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

const LOG: Logger = Logger("Checkpoints");
/// Where versions before the store of 2.x kept the history.
const LEGACY_FILE: &str = "checkpoint-history.json";
const LEGACY_STATE: &str = "knox.checkpointHistory";

/// What the engine asks for so often, or in such places, that it cannot wait for the window.
#[derive(Default)]
struct Known {
    folders: Vec<String>,
    machine: String,
}

/// What learns from the checkpoints.
#[derive(Clone)]
pub(crate) struct Learning {
    pub memory: Arc<WindowMemory>,
    pub recipes: Arc<WindowRecipes>,
    /// What the user asked for in the turns that run.
    pub intents: Arc<Turns>,
}

impl Learning {
    /// The files are back, so what fails here is told and logged, and breaks nothing off (`notifyCheckpointRestored`).
    async fn rewind(&self, restored: &RestoredCheckpoint) -> (MemoryRewind, Option<i64>) {
        let memory = &self.memory.memory;
        let session_id = restored.session_id.clone().or_else(|| memory.active_session()).unwrap_or_default();
        match memory.rewind(&session_id, &restored.checkpoint_id, Some(&restored.created.to_string())).await {
            Ok(rewind) => (MemoryRewind { rewound: rewind.is_rewound, message: Some(rewind.message) }, rewind.memory_checkpoint_id),
            Err(error) => {
                LOG.warn(format!("The memory was not rewound: {error:#}"));
                (MemoryRewind { rewound: false, message: Some("Memory rewind failed; files were still restored.".into()) }, None)
            }
        }
    }

    async fn restored(&self, restored: &RestoredCheckpoint, rewind: &MemoryRewind, memory_checkpoint_id: Option<i64>) {
        let Some(session_id) = restored.session_id.clone().filter(|id| !id.is_empty()) else { return };
        if self.memory.memory.is_enabled() {
            // NEW-18: the files that the last answer changed are put back, so that answer does not count for the memories that it cited.
            let (brain, session_id) = (self.memory.brain().clone(), session_id.clone());
            let voided = tokio::task::spawn_blocking(paths::carried(move || void_latest(&*brain.db()?, &session_id, VoidReason::CheckpointRestore)));
            or_log("The last answer still counts for its memories", voided.await.map_err(Into::into).and_then(|voided| voided));
        }
        let mut summary = format!("Restored checkpoint {}", restored.checkpoint_id);
        if !restored.description.is_empty() {
            summary.push_str(&format!(": {}", restored.description));
        }
        if let Some(message) = rewind.message.as_deref().filter(|message| rewind.rewound && !message.is_empty()) {
            summary.push_str(&format!(". {message}"));
        }
        let event = Event {
            session_id,
            kind: EventKind::Restore,
            files: restored.files.clone(),
            workspace_checkpoint_id: Some(restored.checkpoint_id.clone()),
            memory_checkpoint_id,
            ok: true,
            summary,
            ..Event::default()
        };
        self.memory.record(event).await;
    }
}

fn or_log<T>(what: &str, result: Result<T>) {
    if let Err(error) = result {
        LOG.warn(format!("{what}: {error:#}"));
    }
}

pub(super) struct EditorHost {
    editor: Arc<dyn Editor>,
    messenger: Arc<Messenger>,
    /// Knox's folder below `globalStorage`.
    storage: PathBuf,
    learning: Option<Learning>,
    known: Mutex<Known>,
}

fn toast(level: Level) -> ToastType {
    match level {
        Level::Info => ToastType::Info,
        Level::Warning => ToastType::Warning,
        Level::Error => ToastType::Error,
    }
}

/// Waits on this worker thread. The window never waits for Knox's threads, so its answer comes.
fn wait<T>(answer: impl Future<Output = Result<T>>) -> Option<T> {
    or_none(futures::executor::block_on(answer))
}

/// A question that cannot be shown was not answered.
fn or_none<T>(answer: Result<T>) -> Option<T> {
    answer.inspect_err(|error| LOG.warn(format!("The editor did not answer: {error:#}"))).ok()
}

/// Starts something at once and in order, without waiting until it is done.
fn start(work: impl Future<Output = Result<()>> + Send + 'static) {
    let mut work = Box::pin(work.map(|done| {
        or_none(done);
    }));
    if (&mut work).now_or_never().is_none() {
        crate::runtime().spawn(work);
    }
}

impl EditorHost {
    pub fn new(editor: Arc<dyn Editor>, messenger: Arc<Messenger>, storage: PathBuf, learning: Option<Learning>) -> Self {
        Self { editor, messenger, storage, learning, known: Mutex::default() }
    }

    /// The memory, while the user wants one.
    fn memory(&self) -> Option<&WindowMemory> {
        self.learning.as_ref().map(|learning| &*learning.memory).filter(|memory| memory.memory.is_enabled())
    }

    /// What landings of the Department recorded about the code follows the tree (ORG-185). The restore does not wait for it.
    fn tell_department(&self) {
        if self.messenger.handles(OrgTreeRestored::NAME) {
            let messenger = self.messenger.clone();
            tokio::spawn(async move { or_none(messenger.request(OrgTreeRestored {}).await) });
        }
    }

    fn known(&self) -> std::sync::MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Asks which folders are open now.
    pub async fn refresh(&self) -> Result<()> {
        let folders = self.editor.workspace_folders().await?.iter().map(|folder| folder.to_string_lossy().into_owned()).collect();
        // A new machine has no id yet.
        let machine = self.editor.machine_id().await.unwrap_or_default();
        *self.known() = Known { folders, machine };
        Ok(())
    }

    fn pick(placeholder: &str, choices: Vec<Choice>) -> Pick {
        let items = choices.into_iter().map(|choice| PickItem::new(choice.label).description(choice.description).detail(choice.detail));
        Pick { title: None, placeholder: placeholder.into(), items: items.collect() }
    }
}

#[async_trait]
impl Host for EditorHost {
    fn workspace_folders(&self) -> Vec<String> {
        self.known().folders.clone()
    }

    fn setting(&self, id: &str) -> Option<Value> {
        Some(self.editor.setting(id)).filter(|value| !value.is_null())
    }

    async fn set_setting(&self, id: &str, value: Option<Value>) -> Result<()> {
        self.editor.set_setting(id, value).await
    }

    fn unsaved_files(&self) -> Vec<String> {
        let documents = wait(self.editor.unsaved_documents()).unwrap_or_default();
        let files = documents.iter().filter(|uri| uri.starts_with("file:"));
        files.map(|file| uri::to_path(file).to_string_lossy().into_owned()).collect()
    }

    fn machine_id(&self) -> String {
        self.known().machine.clone()
    }

    async fn secret(&self, id: &str) -> Result<Option<String>> {
        self.editor.secret(id).await
    }

    async fn set_secret(&self, id: &str, value: &str) -> Result<()> {
        self.editor.set_secret(id, value).await
    }

    fn notify(&self, level: Level, text: &str) {
        let (editor, text) = (self.editor.clone(), text.to_owned());
        start(async move { editor.notify(toast(level), &text, &[]).await.map(drop) });
    }

    async fn ask(&self, question: Question) -> Option<usize> {
        let Question { text, modal, buttons } = question;
        if modal {
            return or_none(self.editor.ask(ToastType::Warning, &text, &buttons).await)?;
        }
        let pressed = or_none(self.editor.notify(ToastType::Info, &text, &buttons).await)??;
        buttons.iter().position(|button| *button == pressed)
    }

    async fn choose(&self, placeholder: &str, choices: Vec<Choice>) -> Option<usize> {
        or_none(self.editor.pick(Self::pick(placeholder, choices)).await)?
    }

    async fn choose_many(&self, placeholder: &str, choices: Vec<Choice>, checked: &[usize]) -> Option<Vec<usize>> {
        or_none(self.editor.pick_many(Self::pick(placeholder, choices), checked).await)?
    }

    async fn input(&self, prompt: &str, placeholder: &str, value: &str) -> Option<String> {
        let input = Input { prompt: prompt.into(), placeholder: Some(placeholder.into()), value: value.into(), ..Input::default() };
        or_none(self.editor.input(input).await)?
    }

    async fn save_file(&self, suggested: &str, filter: &str, extensions: &[&str]) -> Option<PathBuf> {
        let mut dialog = FileDialog { default_path: Some(suggested.into()), ..FileDialog::of(filter, extensions) };
        dialog.filters.push((TEXTS.t("checkpoint.graph.allFilesFilter"), vec!["*".into()]));
        or_none(self.editor.save_dialog(dialog).await)?
    }

    fn open_file(&self, path: &Path) {
        let (editor, uri) = (self.editor.clone(), uri::editor_uri(path));
        start(async move { editor.show_document(ShowDocument { uri, ..ShowDocument::default() }).await });
    }

    fn reveal(&self, path: &Path) {
        let (editor, uri) = (self.editor.clone(), uri::editor_uri(path));
        start(async move { editor.run_command("revealFileInOS", vec![json!(uri)]).await.map(drop) });
    }

    fn progress(&self, title: &str) -> Box<dyn Progress> {
        self.editor.progress(title)
    }

    fn refuse_command(&self, command: &str) -> Option<String> {
        dangerous_command(command)
    }

    fn legacy_history(&self) -> Option<Value> {
        match std::fs::read(self.storage.join(LEGACY_FILE)) {
            Ok(bytes) => return serde_json::from_slice(&bytes).inspect_err(|error| LOG.warn(format!("Cannot read {LEGACY_FILE}: {error}"))).ok(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => LOG.warn(format!("Cannot read {LEGACY_FILE}: {error}")),
        }
        wait(self.editor.global_state(LEGACY_STATE))?
    }

    async fn recipe_counts(&self) -> Option<(usize, usize)> {
        self.learning.as_ref()?.recipes.counts().await
    }

    async fn shareable_recipes(&self) -> Vec<Value> {
        let Some(learning) = &self.learning else { return Vec::new() };
        or_none(learning.recipes.shareable().await).unwrap_or_default()
    }

    fn import_recipes(&self) -> Option<OnRecipes> {
        self.learning.as_ref()?.recipes.importer()
    }

    fn pin_memory(&self, pin: &MemoryPin) -> Result<()> {
        if let Some(memory) = self.memory() {
            let checkpoint = Checkpoint {
                workspace_checkpoint_id: pin.checkpoint_id.clone(),
                label: Some(pin.label.clone()).filter(|label| !label.is_empty()),
                session_id: pin.session_id.clone().or_else(|| memory.memory.active_session()),
                files: pin.files.clone(),
                recipe_ids: None,
            };
            memory.journal.pin_checkpoint(memory.brain(), &checkpoint, true);
        }
        Ok(())
    }

    fn unpin_memory(&self, checkpoint_id: &str) -> Result<()> {
        self.memory().map_or(Ok(()), |memory| journal::forget_checkpoint(memory.brain(), checkpoint_id).map(drop))
    }

    fn turn_intent(&self, session_id: &str) -> Option<String> {
        self.learning.as_ref()?.intents.intent_of(session_id)
    }

    fn attach_turn(&self, session_id: &str, checkpoint_id: &str) {
        if let Some(learning) = &self.learning {
            learning.intents.attach(session_id, checkpoint_id);
        }
    }

    async fn checkpoint_restored(&self, restored: &RestoredCheckpoint) -> MemoryRewind {
        let (mut memory, mut memory_checkpoint_id, mut undone) = (MemoryRewind::default(), None, Vec::new());
        if let Some(learning) = &self.learning {
            // 2.x forgot the deleted files, so taking back a recipe that made files did not count.
            let changed: Vec<String> = restored.files.iter().chain(&restored.removed).cloned().collect();
            undone = learning.recipes.undone(&changed).await;
            if restored.rewind_memory {
                (memory, memory_checkpoint_id) = learning.rewind(restored).await;
            }
        }
        self.messenger.send(UiEvent::CheckpointRestored(CheckpointRestored {
            checkpoint_id: restored.checkpoint_id.clone(),
            description: Some(restored.description.clone()),
            restored_files: restored.files.clone(),
            session_id: restored.session_id.clone(),
            memory_rewound: Some(memory.rewound),
            memory_message: memory.message.clone(),
        }));
        if let Some(learning) = &self.learning {
            // MC-34.
            learning.recipes.revert(undone).await;
            learning.restored(restored, &memory, memory_checkpoint_id).await;
        }
        self.tell_department();
        memory
    }
}
