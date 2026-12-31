// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the checkpoints need from the editor (`knox_checkpoints::host::Host`), on top of [`Editor`].
//!
//! The parts of Memory Brain and of the recipes stay at the defaults of the trait until the brain is connected:
//! `pin_memory`, `unpin_memory`, `turn_intent`, `attach_turn`, `recipe_counts`, `shareable_recipes` and `import_recipes`
//! belong here, and the rewind of the memory, the feedback for recipes (MC-34) and the soul event of a restore in
//! [`EditorHost::checkpoint_restored`].

use crate::Editor;
use crate::editor::{FileDialog, Input, Pick, PickItem, ShowDocument};
use anyhow::Result;
use async_trait::async_trait;
use futures::FutureExt;
use knox_checkpoints::TEXTS;
use knox_checkpoints::host::{Choice, Host, Level, MemoryRewind, Progress, Question, RestoredCheckpoint};
use knox_config::policy::command::dangerous_command;
use knox_types::ToastType;
use knox_types::protocol::events::{CheckpointRestored, UiEvent};
use knox_util::log::Logger;
use knox_util::messenger::Messenger;
use knox_util::uri;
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

pub(super) struct EditorHost {
    editor: Arc<dyn Editor>,
    messenger: Arc<Messenger>,
    /// Knox's folder below `globalStorage`.
    storage: PathBuf,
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
    pub fn new(editor: Arc<dyn Editor>, messenger: Arc<Messenger>, storage: PathBuf) -> Self {
        Self { editor, messenger, storage, known: Mutex::default() }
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

    async fn checkpoint_restored(&self, restored: &RestoredCheckpoint) -> MemoryRewind {
        let memory = MemoryRewind::default();
        self.messenger.send(UiEvent::CheckpointRestored(CheckpointRestored {
            checkpoint_id: restored.checkpoint_id.clone(),
            description: Some(restored.description.clone()),
            restored_files: restored.files.clone(),
            session_id: restored.session_id.clone(),
            memory_rewound: Some(memory.rewound),
            memory_message: memory.message.clone(),
        }));
        memory
    }
}
