// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoints of one workspace folder. Everything here blocks: callers on tokio use `spawn_blocking`.
//!
//! 2.x had one engine, and changed its folder for every operation on another one. Here each folder has its own, so that
//! they do not wait for each other. What the folders have in common is [`Shared`].

pub mod analysis;
pub mod bisect;
pub mod blame;
pub mod branch;
pub mod branches;
mod capture;
pub mod classify;
pub mod create;
pub mod dashboard;
pub mod diff;
pub mod file_history;
mod files;
pub mod filter;
pub mod format;
pub mod health;
mod index;
pub mod journal;
pub mod landing;
pub mod lcs;
pub mod lifecycle;
pub mod list;
pub mod manifest;
pub mod merge;
pub mod merge_state;
pub mod patch;
pub mod pick;
pub mod preview;
pub mod renames;
pub mod replay;
pub mod restore;
pub mod retention;
pub mod scan;
pub mod stash;
#[cfg(test)]
mod tests;
pub mod transfer;
pub mod undo;
pub mod worktree;

use crate::events::{Event, Events};
use crate::host::Host;
use crate::ignore::Filter;
use crate::model::{Branch, Checkpoint, Detached, IdMap};
use crate::sandbox::{self, Escape};
use crate::settings::{self, Settings};
use crate::store::audit;
use crate::store::encryption::{EncryptionError, Key, SECRET_ID};
use crate::store::pins::Pins;
use crate::store::{blobs, hmac, workspace};
use crate::time::Time;
use anyhow::Context;
use capture::Changes;
use indexmap::{IndexMap, IndexSet};
use knox_util::log::Logger;
use knox_util::{clock, paths};
use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};

pub(crate) const LOG: Logger = Logger("Checkpoints");

/// Waits for the editor on this worker thread.
fn wait<T>(answer: impl Future<Output = T>) -> T {
    futures::executor::block_on(answer)
}

/// What all folders have in common.
pub struct Shared {
    pub host: Arc<dyn Host>,
    pub events: Events,
    pub pins: Pins,
    settings: RwLock<Arc<Settings>>,
    /// The session of new checkpoints that name none.
    session: RwLock<Option<String>>,
    /// `~/.knoxcoder/checkpoints`, with the stores of all folders.
    pub common: PathBuf,
    /// `~/.knoxcoder/worktrees`, with a folder for each workspace folder.
    worktrees: PathBuf,
    config_file: PathBuf,
    global_ignore: PathBuf,
}

impl Shared {
    pub fn new(host: Arc<dyn Host>) -> Self {
        let (config_file, global_ignore) = (paths::checkpoint_config(), paths::global_knoxignore());
        let shared = Self {
            host,
            events: Events::default(),
            pins: Pins::default(),
            settings: RwLock::default(),
            session: RwLock::default(),
            common: paths::checkpoints(),
            worktrees: paths::global().join("worktrees"),
            config_file,
            global_ignore,
        };
        shared.reload_settings();
        shared
    }

    pub fn settings(&self) -> Arc<Settings> {
        self.settings.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// New settings make the next checkpoint walk the workspace, so the same ones stay the same.
    pub fn change_settings(&self, change: impl FnOnce(&mut Settings)) {
        let mut settings = self.settings.write().unwrap_or_else(PoisonError::into_inner);
        let mut changed = Settings::clone(&settings);
        change(&mut changed);
        if changed != **settings {
            *settings = Arc::new(changed);
        }
    }

    /// Reads `checkpoint-config.json` and the settings of the editor. What makes no sense stays as it was.
    pub fn reload_settings(&self) {
        let config = settings::engine_config(&*self.host, &self.config_file);
        self.change_settings(|settings| settings.apply(&config));
    }

    /// The key that signs shared bundles.
    pub fn hmac_key_file(&self) -> PathBuf {
        self.common.join(hmac::KEY_FILENAME)
    }

    /// `checkpoint-config.json`.
    pub fn config_file(&self) -> &Path {
        &self.config_file
    }

    pub fn session(&self) -> Option<String> {
        self.session.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn set_session(&self, session_id: Option<String>) {
        *self.session.write().unwrap_or_else(PoisonError::into_inner) = session_id;
    }

    /// The saved encryption key.
    pub fn key(&self) -> anyhow::Result<Option<Key>> {
        Ok(self.saved_key().map_err(no_key)?)
    }

    /// The same with the reason why the secret store failed.
    fn saved_key(&self) -> anyhow::Result<Option<Key>> {
        Ok(wait(self.host.secret(SECRET_ID))?.as_deref().and_then(Key::from_hex))
    }

    /// The saved encryption key, or a new one.
    pub fn key_or_new(&self) -> anyhow::Result<Key> {
        if let Some(key) = self.key()? {
            return Ok(key);
        }
        let key = Key::generate()?;
        wait(self.host.set_secret(SECRET_ID, &key.to_hex())).context("cannot save the checkpoint encryption key")?;
        Ok(key)
    }
}

fn no_key(error: anyhow::Error) -> EncryptionError {
    LOG.warn(format!("The secret store failed: {error:#}"));
    EncryptionError::NO_KEY
}

/// A file as the newest checkpoint has it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    /// The blob.
    pub hash: String,
    pub modified: Time,
    pub size: u64,
}

pub type KnownFiles = IndexMap<String, Known>;

/// The history of a folder in memory. The index file holds the same, and other windows add to it.
#[derive(Debug, Default)]
pub struct State {
    pub history: Vec<Checkpoint>,
    pub messages: IdMap,
    pub stable_ids: IdMap,
    pub branches: Vec<Branch>,
    pub active_branch: Option<String>,
    pub detached: Option<Detached>,
    /// The files after the newest checkpoint of the active line, by path.
    pub known: KnownFiles,
    /// Files written later than this may have changed.
    last_capture: i64,
    /// Deleted here, so that the index of another window does not bring them back.
    removed: HashSet<String>,
}

impl State {
    pub fn find(&self, id: &str) -> Option<&Checkpoint> {
        self.history.iter().find(|checkpoint| checkpoint.id == id)
    }
}

/// How long the walks took.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScanMetrics {
    pub last_ms: f64,
    pub average_ms: f64,
    pub scans: usize,
    pub files: usize,
    pub last_at: i64,
}

/// The ignore files and what they gave.
type CachedFilter = Option<([String; 3], Arc<Filter>)>;

/// The checkpoints of a workspace folder (`CheckpointEngineHost`).
pub struct Engine {
    pub shared: Arc<Shared>,
    /// The folder as the editor names it.
    pub root: String,
    /// The identity of the folder, see [`workspace::storage_key`].
    pub key: String,
    /// Where its checkpoints are.
    pub store: PathBuf,
    state: Mutex<State>,
    /// The index that `state` has everything of.
    merged: Mutex<Option<index::Stamp>>,
    changes: Mutex<Changes>,
    /// The files that agent tools wrote, for the checkpoints of the agent.
    ai_files: Mutex<IndexSet<String>>,
    filter: Mutex<CachedFilter>,
    metrics: Mutex<ScanMetrics>,
}

impl Engine {
    /// Reads the history of `root`, a folder that [`workspace::is_usable`].
    pub fn open(shared: Arc<Shared>, root: &str) -> Self {
        let store = workspace::store_path(&shared.common, root);
        let engine = Self {
            shared,
            root: root.into(),
            key: workspace::storage_key(root),
            store,
            state: Mutex::new(State { last_capture: clock::now_ms(), ..State::default() }),
            merged: Mutex::default(),
            changes: Mutex::default(),
            ai_files: Mutex::default(),
            filter: Mutex::default(),
            metrics: Mutex::default(),
        };
        engine.load_history();
        engine
    }

    /// Only for short work: nobody else can use the history meanwhile, and it does not lock twice.
    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn settings(&self) -> Arc<Settings> {
        self.shared.settings()
    }

    fn root_path(&self) -> &Path {
        Path::new(&self.root)
    }

    /// Whether a checkpoint of the store belongs to this folder: old stores had several.
    pub fn owns(&self, checkpoint: &Checkpoint) -> bool {
        match (&checkpoint.workspace_key, &checkpoint.workspace_path) {
            (Some(key), _) if !key.is_empty() => *key == self.key,
            (_, Some(path)) => workspace::same_folder(path, &self.root),
            _ => false,
        }
    }

    /// The checkpoints of the folder as the index has them, the newest last (`getCheckpointHistoryForWorkspace`).
    pub fn history(&self) -> Vec<Checkpoint> {
        self.state().history.iter().filter(|checkpoint| self.owns(checkpoint)).cloned().collect()
    }

    /// [`Self::history`] by the time of creation.
    pub fn chronological(&self) -> Vec<Checkpoint> {
        let mut history = self.history();
        history.sort_by_key(|checkpoint| checkpoint.created);
        history
    }

    pub fn find(&self, id: &str) -> Option<Checkpoint> {
        self.state().find(id).cloned()
    }

    pub fn scan_metrics(&self) -> ScanMetrics {
        *self.metrics.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn history_changed(&self) {
        self.shared.events.fire(&Event::HistoryChanged);
    }

    /// Adds an event to the audit log. A log that cannot be written stops nothing.
    pub fn audit(&self, mut event: audit::Event) {
        let machine = self.shared.host.machine_id();
        event.user_id = if machine.is_empty() { "unknown".into() } else { machine };
        if let Err(error) = audit::append(&self.store, event, audit::Limits::default()) {
            LOG.debug(format!("Cannot write the checkpoint audit log: {error:#}"));
        }
    }

    /// The path of a workspace file that may be written. A folder can have become a link out of the workspace since the
    /// checkpoint was made; 2.x followed it.
    pub fn writable(&self, relative: &str) -> Result<PathBuf, Escape> {
        let path = sandbox::resolve(self.root_path(), relative)?;
        let real = |path: &Path| path.ancestors().find_map(|folder| folder.canonicalize().ok());
        match (path.parent().and_then(real), self.root_path().canonicalize()) {
            (Some(folder), Ok(root)) if !folder.starts_with(&root) => Err(Escape("a link leads out of the workspace")),
            _ => Ok(path),
        }
    }

    /// The ignore rules of the folder: the default ones, `.gitignore`, `.knoxignore` and `~/.knoxcoder/.knoxignore`.
    pub fn ignore_filter(&self) -> Arc<Filter> {
        let read = |path: PathBuf| match fs::read(path) {
            Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error),
        };
        let root = self.root_path();
        let texts = || -> io::Result<_> { Ok([read(root.join(".gitignore"))?, read(root.join(".knoxignore"))?, read(self.shared.global_ignore.clone())?]) };
        let mut cached = self.filter.lock().unwrap_or_else(PoisonError::into_inner);
        match texts() {
            Ok(texts) => match &*cached {
                Some((before, filter)) if *before == texts => filter.clone(),
                _ => {
                    let filter = Arc::new(Filter::new(texts.iter().map(String::as_str)));
                    *cached = Some((texts, filter.clone()));
                    filter
                }
            },
            Err(error) => {
                LOG.warn(format!("Cannot read the ignore files of {}, so nothing is captured: {error}", self.root));
                Arc::new(Filter::failed())
            }
        }
    }

    /// How new blobs are stored (`writeBlobOptions`).
    pub fn put_options(&self) -> anyhow::Result<blobs::PutOptions> {
        let settings = self.settings();
        let key = settings.encrypt.then(|| self.shared.key_or_new()).transpose()?;
        Ok(blobs::PutOptions { compress: settings.compress, key })
    }

    /// The key for reading blobs (`readBlobOptions`). Fails when blobs are encrypted and there is no key. A machine without
    /// a keyring has none, and needs none for the others.
    pub fn read_key(&self) -> anyhow::Result<Option<Key>> {
        let key = self.shared.saved_key();
        if let Ok(Some(key)) = key {
            return Ok(Some(key));
        }
        let encrypted = self.settings().encrypt || blobs::has_encrypted(&self.store).context("cannot look for encrypted blobs")?;
        if encrypted { Err(key.map_or_else(no_key, |_| EncryptionError::NO_KEY).into()) } else { Ok(None) }
    }
}
