// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A workspace with an engine for the tests of this crate (`checkpointTestHarness.ts`).

use crate::engine::create::CreateOptions;
use crate::engine::restore::{OnConflict, RestoreOptions, Restored};
use crate::engine::{Engine, Shared};
use crate::host::{Choice, Host, Level, MemoryPin, MemoryRewind, Progress, Question, RestoredCheckpoint};
use crate::manager::CheckpointManager;
use crate::settings::Settings;
use async_trait::async_trait;
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

type OnProgress = Box<dyn FnMut(&str) + Send>;

/// An editor that remembers what it was asked and answers from a list.
#[derive(Default)]
pub struct TestHost {
    pub folders: Mutex<Vec<String>>,
    settings: Mutex<HashMap<String, Value>>,
    pub unsaved: Mutex<Vec<String>>,
    pub secrets: Mutex<HashMap<String, String>>,
    /// The machine has no keyring.
    pub no_keyring: AtomicBool,
    /// Nobody answers what is not modal.
    pub leaves_notices: AtomicBool,
    pub answers: Mutex<VecDeque<usize>>,
    /// Questions, quick picks and messages.
    pub shown: Mutex<Vec<String>>,
    /// Runs at every progress message.
    pub on_progress: Arc<Mutex<Option<OnProgress>>>,
    pub cancelled: Arc<AtomicBool>,
    pub memory: Mutex<Vec<MemoryPin>>,
    pub legacy: Mutex<Option<Value>>,
    /// Turns with their checkpoints.
    pub turns: Mutex<Vec<(String, String)>>,
    pub restored: Mutex<Vec<RestoredCheckpoint>>,
    /// Where files are saved; without it the user cancels.
    pub file: Mutex<Option<PathBuf>>,
    pub recipes: Mutex<Vec<Value>>,
}

impl TestHost {
    pub fn set(&self, id: &str, value: Value) {
        self.settings.lock().unwrap().insert(id.into(), value);
    }

    /// What was shown since the last call.
    pub fn take_shown(&self) -> Vec<String> {
        std::mem::take(&mut self.shown.lock().unwrap())
    }
}

struct TestProgress(Arc<Mutex<Option<OnProgress>>>, Arc<AtomicBool>);

impl Progress for TestProgress {
    fn report(&self, _percent: f64, message: &str) {
        if let Some(hook) = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_mut() {
            hook(message);
        }
    }

    fn is_cancelled(&self) -> bool {
        self.1.load(Ordering::Relaxed)
    }
}

#[async_trait]
impl Host for TestHost {
    fn workspace_folders(&self) -> Vec<String> {
        self.folders.lock().unwrap().clone()
    }

    fn setting(&self, id: &str) -> Option<Value> {
        self.settings.lock().unwrap().get(id).cloned()
    }

    async fn set_setting(&self, id: &str, value: Option<Value>) -> anyhow::Result<()> {
        let mut settings = self.settings.lock().unwrap();
        match value {
            Some(value) => settings.insert(id.into(), value),
            None => settings.remove(id),
        };
        Ok(())
    }

    fn unsaved_files(&self) -> Vec<String> {
        self.unsaved.lock().unwrap().clone()
    }

    fn machine_id(&self) -> String {
        "test-machine".into()
    }

    async fn secret(&self, id: &str) -> anyhow::Result<Option<String>> {
        anyhow::ensure!(!self.no_keyring.load(Ordering::Relaxed), "no keyring");
        Ok(self.secrets.lock().unwrap().get(id).cloned())
    }

    async fn set_secret(&self, id: &str, value: &str) -> anyhow::Result<()> {
        anyhow::ensure!(!self.no_keyring.load(Ordering::Relaxed), "no keyring");
        self.secrets.lock().unwrap().insert(id.into(), value.into());
        Ok(())
    }

    fn notify(&self, _level: Level, text: &str) {
        self.shown.lock().unwrap().push(text.into());
    }

    async fn ask(&self, question: Question) -> Option<usize> {
        self.shown.lock().unwrap().push(question.text);
        if !question.modal && self.leaves_notices.load(Ordering::Relaxed) {
            return std::future::pending().await;
        }
        self.answers.lock().unwrap().pop_front()
    }

    async fn choose(&self, _placeholder: &str, choices: Vec<Choice>) -> Option<usize> {
        self.shown.lock().unwrap().extend(choices.into_iter().map(|choice| choice.label));
        self.answers.lock().unwrap().pop_front()
    }

    async fn choose_many(&self, _placeholder: &str, choices: Vec<Choice>, checked: &[usize]) -> Option<Vec<usize>> {
        self.shown.lock().unwrap().extend(choices.into_iter().map(|choice| format!("{}: {} {}", choice.label, choice.description, choice.detail)));
        Some(checked.to_vec())
    }

    /// Refuses a harmless command, so that a mistake in a test cannot do damage.
    fn refuse_command(&self, command: &str) -> Option<String> {
        (command == "echo refused").then(|| "the policy says no".into())
    }

    async fn recipe_counts(&self) -> Option<(usize, usize)> {
        Some((2, 1))
    }

    async fn input(&self, prompt: &str, _placeholder: &str, value: &str) -> Option<String> {
        self.shown.lock().unwrap().push(prompt.into());
        Some(format!(" {value}! "))
    }

    async fn save_file(&self, suggested: &str, filter: &str, extensions: &[&str]) -> Option<PathBuf> {
        self.shown.lock().unwrap().push(format!("save {suggested} as {filter} {extensions:?}"));
        self.file.lock().unwrap().clone()
    }

    fn open_file(&self, path: &Path) {
        self.shown.lock().unwrap().push(format!("open {}", path.display()));
    }

    fn reveal(&self, path: &Path) {
        self.shown.lock().unwrap().push(format!("reveal {}", path.display()));
    }

    async fn shareable_recipes(&self) -> Vec<Value> {
        self.recipes.lock().unwrap().clone()
    }

    fn progress(&self, _title: &str) -> Box<dyn Progress> {
        Box::new(TestProgress(self.on_progress.clone(), self.cancelled.clone()))
    }

    fn legacy_history(&self) -> Option<Value> {
        self.legacy.lock().unwrap().clone()
    }

    fn pin_memory(&self, pin: &MemoryPin) -> anyhow::Result<()> {
        self.memory.lock().unwrap().push(pin.clone());
        Ok(())
    }

    fn unpin_memory(&self, checkpoint_id: &str) -> anyhow::Result<()> {
        self.memory.lock().unwrap().retain(|pin| pin.checkpoint_id != checkpoint_id);
        Ok(())
    }

    fn turn_intent(&self, session_id: &str) -> Option<String> {
        Some(format!("the wish of {session_id}"))
    }

    fn attach_turn(&self, session_id: &str, checkpoint_id: &str) {
        self.turns.lock().unwrap().push((session_id.into(), checkpoint_id.into()));
    }

    async fn checkpoint_restored(&self, restored: &RestoredCheckpoint) -> MemoryRewind {
        self.restored.lock().unwrap().push(restored.clone());
        MemoryRewind { rewound: restored.rewind_memory, message: restored.rewind_memory.then(|| "The memory went back".into()) }
    }
}

/// Only the files of the checkpoint.
pub const PLAIN: RestoreOptions =
    RestoreOptions { backup: false, on_conflict: OnConflict::Overwrite, include: None, exclude: Vec::new(), delete_extra: false, back_to: None };

/// A workspace folder, an empty `~/.knoxcoder` and an engine.
pub struct Workspace {
    pub engine: Engine,
    pub host: Arc<TestHost>,
    pub root: PathBuf,
    folder: TempDir,
    _global: GlobalDir,
}

impl Workspace {
    pub fn new(files: &[(&str, &str)]) -> Self {
        Self::with(files, |_| {})
    }

    pub fn with(files: &[(&str, &str)], change: impl FnOnce(&mut Settings)) -> Self {
        let (global, folder, host) = (GlobalDir::new(), TempDir::new("checkpoints"), Arc::new(TestHost::default()));
        let root = folder.path().join("ws");
        for (path, text) in files {
            write(&root.join(path), text);
        }
        fs::create_dir_all(&root).unwrap();
        host.folders.lock().unwrap().push(root.to_string_lossy().into_owned());
        let shared = Arc::new(Shared::new(host.clone()));
        shared.change_settings(change);
        let engine = Engine::open(shared, &root.to_string_lossy());
        Self { engine, host, root, folder, _global: global }
    }

    /// The same workspace after a restart, or in another window.
    pub fn reopen(&self) -> Engine {
        let shared = Arc::new(Shared::new(self.host.clone()));
        shared.change_settings(|settings| *settings = Settings::clone(&self.engine.shared.settings()));
        Engine::open(shared, &self.root.to_string_lossy())
    }

    /// A folder next to the workspace.
    pub fn beside(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    pub fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        write(&self.root.join(path), text);
    }

    pub fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root.join(path)).unwrap()
    }

    pub fn remove(&self, path: &str) {
        fs::remove_file(self.root.join(path)).unwrap();
    }

    pub fn exists(&self, path: &str) -> bool {
        self.root.join(path).exists()
    }

    /// Makes a checkpoint; there must be something to save.
    pub fn checkpoint(&self, description: &str) -> String {
        self.create(CreateOptions { description: Some(description.into()), ..CreateOptions::default() }).unwrap()
    }

    pub fn create(&self, options: CreateOptions) -> Option<String> {
        self.engine.create(&options).unwrap()
    }

    /// Restores without a safety checkpoint and without deleting anything, as most tests of the TypeScript do.
    pub fn restore(&self, id: &str) -> Restored {
        self.engine.restore(id, &PLAIN).unwrap()
    }

    /// The files at a checkpoint, by path.
    pub fn tree(&self, id: &str) -> Vec<String> {
        let mut paths: Vec<String> = self.engine.state_at(id).unwrap().unwrap().into_keys().collect();
        paths.sort();
        paths
    }

    /// The files that a checkpoint saved, without the deleted ones.
    pub fn saved(&self, id: &str) -> Vec<String> {
        let mut paths: Vec<String> =
            self.engine.load(id).unwrap().file_snapshots.iter().filter(|file| !file.is_deleted()).map(|file| file.relative_path.clone()).collect();
        paths.sort();
        paths
    }

    pub fn ids(&self) -> Vec<String> {
        self.engine.history().into_iter().map(|checkpoint| checkpoint.id).collect()
    }

    /// Changes a manifest behind the back of the engine.
    pub fn tamper(&self, id: &str, change: impl FnOnce(&mut Value)) {
        let mut manifest = self.manifest(id);
        change(&mut manifest);
        fs::write(self.engine.manifest_path(id), manifest.to_string()).unwrap();
    }

    pub fn manifest(&self, id: &str) -> Value {
        serde_json::from_slice(&fs::read(self.engine.store.join(format!("{id}.json"))).unwrap()).unwrap()
    }

    pub fn index(&self) -> Value {
        serde_json::from_slice(&fs::read(self.engine.store.join("index.json")).unwrap()).unwrap()
    }

    /// The names of the stored objects.
    pub fn blobs(&self) -> Vec<String> {
        blob_names(&self.engine.store)
    }
}

/// Folders in a window with a manager.
pub struct Window {
    pub manager: Arc<CheckpointManager>,
    pub host: Arc<TestHost>,
    folder: TempDir,
    _global: GlobalDir,
}

impl Window {
    /// `files` are paths with their folder first, such as `a/src/x.ts`. The folders are opened in the order of `folders`.
    pub async fn open(folders: &[&str], files: &[(&str, &str)]) -> Self {
        let window = Self::closed(folders, files);
        window.manager.open().await;
        window
    }

    pub fn closed(folders: &[&str], files: &[(&str, &str)]) -> Self {
        let (global, folder, host) = (GlobalDir::new(), TempDir::new("checkpoints"), Arc::new(TestHost::default()));
        for name in folders {
            fs::create_dir_all(folder.path().join(name)).unwrap();
        }
        let window = Self { manager: CheckpointManager::new(host.clone()), host, folder, _global: global };
        for (path, text) in files {
            window.write(path, text);
        }
        window.set_folders(folders);
        window
    }

    /// Another window with the same folders.
    pub fn again(&self) -> Arc<CheckpointManager> {
        CheckpointManager::new(self.host.clone())
    }

    pub fn set_folders(&self, folders: &[&str]) {
        *self.host.folders.lock().unwrap() = folders.iter().map(|name| self.path(name)).collect();
    }

    pub fn path(&self, path: &str) -> String {
        self.folder.path().join(path).to_string_lossy().into_owned()
    }

    pub fn write(&self, path: &str, text: impl AsRef<[u8]>) {
        write(&self.folder.path().join(path), text);
    }

    /// The text of a file, or `-` without one.
    pub fn read(&self, path: &str) -> String {
        fs::read_to_string(self.folder.path().join(path)).unwrap_or_else(|_| "-".into())
    }

    pub async fn checkpoint(&self, description: &str) -> String {
        self.manager.create(CreateOptions { description: Some(description.into()), ..CreateOptions::default() }).await.unwrap().unwrap()
    }
}

fn write(path: &Path, text: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// `listStoredBlobs`.
pub fn blob_names(store: &Path) -> Vec<String> {
    let entries = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect::<Vec<_>>();
    let mut names: Vec<String> =
        entries(&store.join("objects")).iter().flat_map(|dir| entries(dir)).map(|path| path.file_name().unwrap().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

/// A file of `tests/fixtures`, which 2.x made.
pub fn fixture(name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}
