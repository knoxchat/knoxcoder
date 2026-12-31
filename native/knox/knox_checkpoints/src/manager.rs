// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoints of a window: its open folders, the settings and the sessions.
//!
//! The app makes one [`CheckpointManager`], registers its pins and calls [`CheckpointManager::open`]. Work on a folder goes
//! through [`Folder::read`] and [`Folder::change`], so that the engine blocks only worker threads.

mod auto;
mod bisect;
mod branches;
mod exchange;
mod monitor;
mod pages;
mod restore;
mod session;
mod smart;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_pages;
mod tool_undo;
mod workspace_session;

pub use branches::BranchAction;
pub use monitor::{HealthReport, Metrics, Recovery};
pub use pages::Pages;
pub use restore::DirectRestore;
pub use session::{ChangesetStats, SessionMetrics};
pub use workspace_session::SessionKind;

use crate::TEXTS;
use crate::engine::create::{AgentOptions, CreateOptions};
use crate::engine::diff::Diff;
use crate::engine::filter::in_workspace;
use crate::engine::format::file_size;
use crate::engine::restore::FilesRestored;
use crate::engine::{Engine, LOG, Shared};
use crate::events::Event;
use crate::folder::Folder;
use crate::host::{Host, Level};
use crate::model::{ChangeType, ConversationContext};
use crate::settings::Settings;
use crate::store::audit::{self, Action};
use crate::store::blobs;
use crate::store::encryption::{self, Key};
use crate::store::lock::with_store_lock;
use crate::store::workspace::{containing_folder, is_usable, same_folder};
use anyhow::{Context, anyhow, ensure};
use auto::Auto;
use knox_types::checkpoint::{LandingCheckpointRequest, LandingCheckpointResult, RestorePreview};
use knox_types::ide::CheckpointCipher;
use monitor::Monitor;
use session::Sessions;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::task::{AbortHandle, spawn_blocking};
use tool_undo::ToolUndo;

#[derive(Default)]
struct Folders {
    ready: bool,
    all: Vec<Arc<Folder>>,
    active: Option<Arc<Folder>>,
}

pub struct CheckpointManager {
    pub shared: Arc<Shared>,
    folders: Mutex<Folders>,
    /// Held while folders are opened. Operations wait for it.
    opening: tokio::sync::Mutex<()>,
    watched: AtomicBool,
    sessions: Mutex<Sessions>,
    cleanup: Mutex<Option<AbortHandle>>,
    auto: Arc<Auto>,
    monitor: Monitor,
    tool_undo: ToolUndo,
}

fn not_open(root: &str) -> String {
    format!("{root} is not an open workspace folder")
}

struct Cipher {
    key: Key,
    seals: bool,
}

impl CheckpointCipher for Cipher {
    fn seal(&self, bytes: &[u8]) -> Option<anyhow::Result<Vec<u8>>> {
        self.seals.then(|| encryption::encrypt(bytes, &self.key, false))
    }

    fn open(&self, bytes: &[u8]) -> anyhow::Result<Vec<u8>> {
        Ok(encryption::decrypt(bytes.to_vec(), Some(&self.key))?.0)
    }
}

impl CheckpointManager {
    pub fn new(host: Arc<dyn Host>) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new(Shared::new(host)),
            folders: Mutex::default(),
            opening: tokio::sync::Mutex::default(),
            watched: AtomicBool::new(false),
            sessions: Mutex::default(),
            cleanup: Mutex::default(),
            auto: Arc::default(),
            monitor: Monitor::default(),
            tool_undo: ToolUndo::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, Folders> {
        self.folders.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens the folders of the window: finishes a restore that was cut off and deletes what is too old. The pins must be
    /// registered before (`initialize`).
    pub async fn open(self: &Arc<Self>) {
        let _opening = self.opening.lock().await;
        if self.state().ready {
            return;
        }
        match self.load_folders().await {
            Ok(()) => {
                self.bind_last_session().await;
                self.state().ready = true;
                self.schedule_cleanup();
                self.start_auto();
                self.start_monitor();
                LOG.info("The checkpoint system is ready");
            }
            Err(error) => {
                LOG.error(format!("Cannot open the checkpoints: {error:#}"));
                self.shared.host.notify(Level::Error, &TEXTS.t_with("checkpoint.failedInitSystem", &[("error", &format!("{error:#}"))]));
            }
        }
    }

    /// The window has other folders now.
    pub async fn folders_changed(&self) {
        let _opening = self.opening.lock().await;
        if !self.state().ready {
            return;
        }
        let before = self.folders();
        if let Err(error) = self.load_folders().await {
            LOG.error(format!("Cannot open the new workspace folders: {error:#}"));
            return;
        }
        self.leave_folders(&before);
        if self.shared.session().is_none() {
            self.bind_last_session().await;
        }
    }

    async fn load_folders(&self) -> anyhow::Result<()> {
        let before = self.state().all.clone();
        let find = |folders: &[Arc<Folder>], root: &str| folders.iter().find(|folder| same_folder(&folder.engine.root, root)).cloned();
        let mut all: Vec<Arc<Folder>> = Vec::new();
        for root in self.shared.host.workspace_folders() {
            if !is_usable(&root) || find(&all, &root).is_some() {
                continue;
            }
            all.push(match find(&before, &root) {
                Some(folder) => folder,
                None => self.open_folder(root).await?,
            });
        }
        let mut state = self.state();
        let still_open = state.active.as_ref().and_then(|active| find(&all, &active.engine.root));
        let active = still_open.or_else(|| all.first().cloned());
        state.all = all;
        self.activate_in(state, active);
        Ok(())
    }

    async fn open_folder(&self, root: String) -> anyhow::Result<Arc<Folder>> {
        let (shared, watched) = (self.shared.clone(), self.watched.load(Ordering::Relaxed));
        let open = move || {
            let engine = Engine::open(shared, &root);
            engine.set_watched(watched);
            engine.recover_restore();
            engine.enforce_retention();
            Arc::new(Folder::new(engine))
        };
        spawn_blocking(open).await.context("the checkpoint worker stopped")
    }

    fn activate_in(&self, mut state: MutexGuard<'_, Folders>, folder: Option<Arc<Folder>>) {
        let root = |folder: &Option<Arc<Folder>>| folder.as_ref().map(|folder| folder.engine.root.clone());
        let (before, now) = (root(&state.active), root(&folder));
        state.active = folder;
        drop(state);
        if before != now {
            LOG.debug(format!("The active checkpoint folder is {}", now.as_deref().unwrap_or("none")));
            self.shared.events.fire(&Event::ActiveFolder(now));
        }
    }

    /// Waits while the folders are opened.
    pub async fn ready(&self) {
        drop(self.opening.lock().await);
    }

    /// Whether there is a folder to make checkpoints of.
    pub fn is_ready(&self) -> bool {
        self.state().active.is_some()
    }

    pub fn folders(&self) -> Vec<Arc<Folder>> {
        self.state().all.clone()
    }

    /// The folder whose history is shown.
    pub fn active(&self) -> Option<Arc<Folder>> {
        self.state().active.clone()
    }

    pub fn folder_at(&self, root: &str) -> Option<Arc<Folder>> {
        self.state().all.iter().find(|folder| same_folder(&folder.engine.root, root)).cloned()
    }

    /// The folder that has a checkpoint. For an unknown one it is the active folder, which reports the mistake.
    pub fn folder_of(&self, checkpoint_id: &str) -> Option<Arc<Folder>> {
        let (all, active) = {
            let state = self.state();
            (state.all.clone(), state.active.clone())
        };
        active.iter().chain(&all).find(|folder| folder.engine.state().find(checkpoint_id).is_some()).or(active.as_ref()).cloned()
    }

    /// Makes another open folder the active one. Returns whether it is open (`switchWorkspaceFolder`).
    pub fn activate(&self, root: &str) -> bool {
        let folder = self.folder_at(root);
        let open = folder.is_some();
        if open {
            self.activate_in(self.state(), folder);
        }
        open
    }

    /// The settings `knox.checkpoints.*` or `checkpoint-config.json` changed.
    pub async fn settings_changed(self: &Arc<Self>) {
        let shared = self.shared.clone();
        if let Err(error) = spawn_blocking(move || shared.reload_settings()).await {
            LOG.error(format!("Cannot read the checkpoint settings: {error}"));
        }
        self.schedule_cleanup();
    }

    /// Until the settings change; 0 for no limit.
    pub fn set_max_scan_depth(&self, depth: usize) {
        self.shared.change_settings(|settings| settings.max_scan_depth = depth);
    }

    /// Until the settings change.
    pub fn set_max_file_size(&self, bytes: u64) -> anyhow::Result<()> {
        ensure!(bytes >= Settings::LEAST_MAX_FILE_SIZE, "Max file size must be at least 1KB");
        self.shared.change_settings(|settings| settings.max_file_size = bytes);
        LOG.debug(format!("Files up to {} are captured now", file_size(bytes)));
        Ok(())
    }

    fn schedule_cleanup(self: &Arc<Self>) {
        let settings = self.shared.settings();
        let period = Duration::from_secs(settings.cleanup_interval_hours.max(1).saturating_mul(3600));
        let manager = Arc::downgrade(self);
        let clean_up = async move {
            loop {
                tokio::time::sleep(period).await;
                let Some(manager) = manager.upgrade() else { return };
                manager.clean_up(manager.shared.settings().retention_days).await;
            }
        };
        let task = settings.auto_cleanup.then(|| tokio::spawn(clean_up).abort_handle());
        let before = std::mem::replace(&mut *self.cleanup.lock().unwrap_or_else(PoisonError::into_inner), task);
        if let Some(before) = before {
            before.abort();
        }
    }

    /// Deletes checkpoints older than `days` in all folders and returns how many (`cleanupOldCheckpoints`).
    pub async fn clean_up(&self, days: u32) -> usize {
        let mut deleted = 0;
        for folder in self.folders() {
            match folder.change("delete", move |engine| engine.clean_up(days)).await {
                Ok(count) => deleted += count,
                Err(error) => LOG.warn(format!("Cannot delete old checkpoints of {}: {error:#}", folder.engine.root)),
            }
        }
        deleted
    }

    /// The app watches the folders now, or does so no more.
    pub fn set_watched(&self, watched: bool) {
        self.watched.store(watched, Ordering::Relaxed);
        for folder in self.folders() {
            folder.engine.set_watched(watched);
        }
    }

    /// A change that the watcher of the app saw. `path` is absolute.
    pub fn file_changed(&self, path: &str, change: ChangeType) {
        let folders = self.folders();
        let Some(root) = containing_folder(folders.iter().map(|folder| folder.engine.root.as_str()), path) else { return };
        if folders.iter().any(|folder| folder.engine.root == root && folder.engine.file_changed(path, change)) {
            self.note_auto_change(path);
            self.shared.events.fire(&Event::File { folder: root.into(), path: path.into(), change });
        }
    }

    /// Makes a checkpoint of every folder. The id is that of the active one, if it has one.
    async fn create_everywhere(&self, create: impl Fn(&Engine) -> anyhow::Result<Option<String>> + Send + Sync + 'static) -> anyhow::Result<Option<String>> {
        self.ready().await;
        let (folders, active, create) = (self.folders(), self.active(), Arc::new(create));
        if folders.is_empty() {
            LOG.warn("There is no open folder to make a checkpoint of");
        }
        let (mut own, mut first) = (None, None);
        for folder in folders {
            let create = create.clone();
            let id = folder.change("create", move |engine| create(engine)).await??;
            if active.as_ref().is_some_and(|active| Arc::ptr_eq(active, &folder)) {
                own = id;
            } else {
                first = first.or(id);
            }
        }
        Ok(own.or(first))
    }

    /// The checkpoint of a chat message, in every folder.
    pub async fn create_for_message(
        &self,
        message_id: &str,
        description: Option<String>,
        stable_id: Option<String>,
        context: Option<ConversationContext>,
        intent: Option<String>,
    ) -> anyhow::Result<Option<String>> {
        let message_id = message_id.to_owned();
        self.create_everywhere(move |engine| engine.create_for_message(&message_id, description.clone(), stable_id.clone(), context.clone(), intent.clone()))
            .await
    }

    /// `createManualCheckpoint`.
    pub async fn create(&self, options: CreateOptions) -> anyhow::Result<Option<String>> {
        self.create_everywhere(move |engine| engine.create(&options)).await
    }

    pub async fn create_incremental(&self, options: AgentOptions) -> anyhow::Result<Option<String>> {
        let session = self.agent_session();
        self.create_everywhere(move |engine| engine.create_incremental(options.clone(), session.as_deref())).await
    }

    /// A checkpoint of what the agent did in the active folder.
    pub async fn create_for_agent(&self, options: AgentOptions) -> anyhow::Result<Option<String>> {
        self.ready().await;
        let Some(folder) = self.active() else { return Ok(None) };
        let session = self.agent_session();
        folder.change("create", move |engine| engine.create_for_agent(options, session.as_deref())).await?
    }

    /// Whether any folder is not as its newest checkpoint.
    pub async fn has_changes(&self) -> anyhow::Result<bool> {
        self.ready().await;
        for folder in self.folders() {
            if folder.read(Engine::has_changes).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Changes the checkpoint `id` where it is; `false` when there is no such checkpoint.
    async fn change_checkpoint(
        &self,
        id: &str,
        name: &'static str,
        change: impl FnOnce(&Engine, &str) -> anyhow::Result<bool> + Send + 'static,
    ) -> anyhow::Result<bool> {
        self.ready().await;
        let Some(folder) = self.folder_of(id) else { return Ok(false) };
        let id = id.to_owned();
        folder.change(name, move |engine| change(engine, &id)).await?
    }

    pub async fn delete(&self, id: &str) -> anyhow::Result<bool> {
        self.change_checkpoint(id, "delete", Engine::delete).await
    }

    pub async fn set_pinned(&self, id: &str, pinned: bool) -> anyhow::Result<bool> {
        self.change_checkpoint(id, "pin", move |engine, id| engine.set_pinned(id, pinned)).await
    }

    pub async fn set_tag(&self, id: &str, tag: &str, present: bool) -> anyhow::Result<bool> {
        let tag = tag.to_owned();
        self.change_checkpoint(id, "pin", move |engine, id| engine.set_tag(id, &tag, present)).await
    }

    /// MC-60.
    pub async fn set_label(&self, id: &str, label: Option<String>) -> anyhow::Result<bool> {
        self.change_checkpoint(id, "pin", move |engine, id| engine.set_label(id, label.as_deref())).await
    }

    fn active_or_error(&self) -> anyhow::Result<Arc<Folder>> {
        self.active().ok_or_else(|| anyhow!(TEXTS.t("checkpoint.config.noWorkspace")))
    }

    /// Changes the active folder.
    pub async fn change_active<T: Send + 'static>(
        &self,
        name: &'static str,
        change: impl FnOnce(&Engine) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        self.ready().await;
        self.active_or_error()?.change(name, change).await?
    }

    /// Reads from the active folder.
    pub async fn read_active<T: Send + 'static>(&self, read: impl FnOnce(&Engine) -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
        self.ready().await;
        self.active_or_error()?.read(read).await?
    }

    /// Changes the folder that has the checkpoint `id`; the active one if none has it.
    pub async fn change_at<T: Send + 'static>(
        &self,
        id: &str,
        name: &'static str,
        change: impl FnOnce(&Engine, &str) -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<T> {
        self.ready().await;
        let folder = self.folder_of(id).map_or_else(|| self.active_or_error(), Ok)?;
        let id = id.to_owned();
        folder.change(name, move |engine| change(engine, &id)).await?
    }

    /// Reads from the folder that has the checkpoint `id`; from the active one if none has it.
    pub async fn read_at<T: Send + 'static>(&self, id: &str, read: impl FnOnce(&Engine, &str) -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
        self.ready().await;
        let folder = self.folder_of(id).map_or_else(|| self.active_or_error(), Ok)?;
        let id = id.to_owned();
        folder.read(move |engine| read(engine, &id)).await?
    }

    /// Reads the checkpoint `id` where it is.
    async fn read_checkpoint<T: Send + 'static>(
        &self,
        id: &str,
        read: impl FnOnce(&Engine, &str) -> anyhow::Result<Option<T>> + Send + 'static,
    ) -> anyhow::Result<Option<T>> {
        self.ready().await;
        let Some(folder) = self.folder_of(id) else { return Ok(None) };
        let id = id.to_owned();
        folder.read(move |engine| read(engine, &id)).await?
    }

    pub async fn preview_restore(&self, id: &str) -> anyhow::Result<Option<RestorePreview>> {
        self.read_checkpoint(id, Engine::preview_restore).await
    }

    /// The changes from `compare_to`, or from the checkpoint before, to `id`.
    pub async fn diff(&self, id: &str, compare_to: Option<String>) -> anyhow::Result<Option<Diff>> {
        self.read_checkpoint(id, move |engine, id| engine.diff(id, compare_to.as_deref())).await
    }

    pub async fn diff_with_workspace(&self, id: &str) -> anyhow::Result<Option<Diff>> {
        self.read_checkpoint(id, Engine::diff_with_workspace).await
    }

    /// The last events of the active folder, newest first. A log that cannot be read is an empty one.
    pub async fn audit_trail(&self, limit: usize, action: Option<Action>) -> Vec<audit::Event> {
        let Some(folder) = self.active() else { return Vec::new() };
        let trail = folder.read(move |engine| audit::trail(&engine.store, limit, action)).await;
        trail.and_then(|trail| trail).unwrap_or_else(|error| {
            LOG.debug(format!("Cannot read the checkpoint audit log: {error:#}"));
            Vec::new()
        })
    }

    /// ORG-181: the undo of a landing of the Department, for whichever folder it writes to.
    pub async fn create_landing(&self, request: LandingCheckpointRequest) -> anyhow::Result<LandingCheckpointResult> {
        self.ready().await;
        let Some(folder) = self.folder_at(&request.root) else {
            return Ok(LandingCheckpointResult { id: None, problem: Some(not_open(&request.root)) });
        };
        folder.change("create", move |engine| engine.create_landing(&request.description, &request.tags, &request.paths)).await
    }

    /// Puts back only these paths of a landing checkpoint.
    pub async fn restore_landing(&self, root: &str, id: &str, paths: &[String]) -> anyhow::Result<FilesRestored> {
        self.ready().await;
        let Some(folder) = self.folder_at(root) else { return Ok(FilesRestored::failed("*", not_open(root))) };
        let (id, paths) = (id.to_owned(), paths.to_vec());
        folder.change("restore", move |engine| engine.restore_landing(&id, &paths)).await
    }

    /// Keeps texts as blobs of a folder, found by their SHA-256 (ORG-186). A pin must name them already.
    pub async fn put_blobs(&self, root: &str, contents: &[String]) -> anyhow::Result<()> {
        self.ready().await;
        let folder = self.folder_at(root).ok_or_else(|| anyhow!(not_open(root)))?;
        let contents = contents.to_vec();
        let put = move |engine: &Engine| {
            let options = engine.put_options()?;
            with_store_lock(&engine.store, || contents.iter().try_for_each(|text| blobs::put(&engine.store, text.as_bytes(), &options).map(drop)))?
        };
        folder.change("create", put).await?
    }

    /// A blob of a folder, `None` when it is gone or damaged (ORG-187).
    pub async fn read_blob(&self, root: &str, hash: &str) -> anyhow::Result<Option<Vec<u8>>> {
        self.ready().await;
        let Some(folder) = self.folder_at(root) else { return Ok(None) };
        let hash = hash.to_owned();
        let read = move |engine: &Engine| {
            let bytes = engine.read_key().and_then(|key| blobs::get(&engine.store, &hash, key.as_ref()));
            bytes.inspect_err(|error| LOG.debug(format!("Cannot read blob {hash}: {error:#}"))).ok()
        };
        folder.read(read).await
    }

    /// Keeps the bytes of a file as a blob of the active folder (a skill that becomes a recipe). Returns their hash.
    pub async fn pin_blob(&self, bytes: Vec<u8>) -> anyhow::Result<String> {
        self.ready().await;
        let folder = self.active().ok_or_else(|| anyhow!(TEXTS.t("checkpoint.config.noWorkspace")))?;
        folder.change("create", move |engine| blobs::put(&engine.store, &bytes, &engine.put_options()?)).await?
    }

    /// The encryption of checkpoints, for content that the Department stores itself (ORG-190). `None` without a key.
    pub async fn cipher(&self) -> anyhow::Result<Option<Arc<dyn CheckpointCipher>>> {
        self.ready().await;
        let (shared, folder) = (self.shared.clone(), self.active());
        let cipher = move || {
            let seals = shared.settings().encrypt;
            let key = match folder {
                _ if seals => Some(shared.key_or_new()?),
                Some(folder) => folder.engine.read_key()?,
                None => shared.key()?,
            };
            anyhow::Ok(key.map(|key| Arc::new(Cipher { key, seals }) as Arc<dyn CheckpointCipher>))
        };
        spawn_blocking(cipher).await.context("the checkpoint worker stopped")?
    }

    /// The folder of a path that a tool named, and the path in it. A relative path is one of the active folder.
    pub fn locate(&self, path: &str) -> Option<(Arc<Folder>, String)> {
        let folders = self.folders();
        let root = containing_folder(folders.iter().map(|folder| folder.engine.root.as_str()), path);
        let folder = folders.iter().find(|folder| Some(folder.engine.root.as_str()) == root).cloned().or_else(|| self.active())?;
        let relative = in_workspace(&folder.engine.root, path);
        Some((folder, relative))
    }
}

impl Drop for CheckpointManager {
    fn drop(&mut self) {
        if let Some(task) = self.cleanup.get_mut().unwrap_or_else(PoisonError::into_inner) {
            task.abort();
        }
    }
}
