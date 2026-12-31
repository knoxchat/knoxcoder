// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The memory of one user: the open database, its settings, and what is remembered between calls.

use crate::config::MemoryConfig;
use crate::invariants::{self, Budget, Cycle, StoreReport};
use crate::store::{Db, SharedConfig, erasure, fts, safety};
use crate::time;
use crate::window::MemoryWindow;
use anyhow::{Context as _, Result, anyhow};
use knox_util::{log::Logger, paths};
use parking_lot::{MappedMutexGuard, Mutex, MutexGuard};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const LOG: Logger = Logger("brain");

/// The connection, for as long as the guard lives. Hold it for one operation and pass `&Db` on; asking for a second one
/// meanwhile waits for the first, on the same thread for ever. It cannot be held over an `.await`.
pub type DbGuard<'a> = MappedMutexGuard<'a, Db>;

/// Shared by everything that uses memory. It opens the database at the first use.
pub struct Brain {
    path: PathBuf,
    db: Mutex<Option<Db>>,
    config: SharedConfig,
    enabled: Mutex<Enabled>,
    window: Mutex<Option<MemoryWindow>>,
    cycle: Mutex<Cycle>,
}

/// `knoxchat.memoryBrain.enabled`, of the user and of the workspace.
#[derive(Clone, Copy, Default)]
struct Enabled {
    user: Option<bool>,
    workspace: Option<bool>,
}

impl Brain {
    /// The brain of the user, `~/.knoxcoder/memory/brain.sqlite`.
    pub fn of_user() -> Self {
        Self::new(paths::memory_brain_sqlite())
    }

    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            db: Mutex::default(),
            config: SharedConfig::default(),
            enabled: Mutex::default(),
            window: Mutex::default(),
            cycle: Mutex::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The database, opened now if it is not. A file that was deleted meanwhile is made again.
    pub fn db(&self) -> Result<DbGuard<'_>> {
        let mut slot = self.db.lock();
        if slot.is_some() && !self.path.exists() {
            *slot = None;
        }
        if slot.is_none() {
            *slot = Some(Db::open(&self.path, self.config.clone())?);
        }
        MutexGuard::try_map(slot, Option::as_mut).map_err(|_| anyhow!("the brain is closed"))
    }

    pub fn is_open(&self) -> bool {
        self.db.lock().is_some()
    }

    pub fn close(&self) {
        *self.db.lock() = None;
    }

    /// A snapshot of the settings: the defaults until the database is open.
    pub fn config(&self) -> Arc<MemoryConfig> {
        self.config.get()
    }

    /// The settings that the editor lays over those of the brain.
    pub fn shared_config(&self) -> &SharedConfig {
        &self.config
    }

    /// `KNOX_BRAIN_ENABLED=0` switches memory off whatever the settings say; else both switches have to be on.
    pub fn is_enabled(&self) -> bool {
        self.is_enabled_with(std::env::var("KNOX_BRAIN_ENABLED").ok().as_deref())
    }

    fn is_enabled_with(&self, env: Option<&str>) -> bool {
        let off = env.is_some_and(|env| matches!(env.trim().to_ascii_lowercase().as_str(), "0" | "false" | "off"));
        let Enabled { user, workspace } = *self.enabled.lock();
        !off && user != Some(false) && workspace != Some(false)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.lock().user = Some(enabled);
    }

    pub fn set_workspace_enabled(&self, enabled: bool) {
        self.enabled.lock().workspace = Some(enabled);
    }

    /// The window of the model that the last call was routed to (MEM-27).
    pub fn window(&self) -> Option<MemoryWindow> {
        self.window.lock().clone()
    }

    pub fn set_window(&self, window: MemoryWindow) {
        *self.window.lock() = Some(window);
    }

    /// The last result of each invariant.
    pub fn cycle(&self) -> Cycle {
        self.cycle.lock().clone()
    }

    /// Notes the budget of a prompt; whether it is met. If not, the prompt has to go without memory.
    pub fn note_budget(&self, budget: Budget, session_id: Option<&str>) -> Result<bool> {
        let met = budget.met;
        if !met {
            budget.audit(&*self.db()?, session_id);
        }
        self.cycle.lock().budget = budget;
        Ok(met)
    }

    pub fn check_invariants(&self, audited: bool) -> Result<StoreReport> {
        let report = invariants::check_store(&*self.db()?, audited)?;
        self.cycle.lock().note(&report);
        Ok(report)
    }

    /// Deletes all memories for good and starts an empty brain. Where the copy went that is kept of the rest: recipes,
    /// procedures, settings. Every memory in it is erased first.
    pub fn wipe(&self) -> Result<Option<PathBuf>> {
        let mut slot = self.db.lock();
        let backup = match self.copy_without_memories(slot.take()) {
            Ok(backup) => Some(backup),
            // The wipe itself goes on; a copy that still has the memories is not what was asked for.
            Err(error) => {
                LOG.warn(format_args!("the brain is wiped without a copy: {error:#}"));
                None
            }
        };
        for suffix in ["", "-wal", "-shm"] {
            let file = safety::beside(&self.path, suffix);
            match fs::remove_file(&file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error).with_context(|| format!("cannot delete {}", file.display()));
                }
                _ => {}
            }
        }
        *slot = Some(Db::open(&self.path, self.config.clone())?);
        *self.cycle.lock() = Cycle::default();
        Ok(backup)
    }

    fn copy_without_memories(&self, open: Option<Db>) -> Result<PathBuf> {
        let db = open.map_or_else(|| Db::open(&self.path, self.config.clone()), Ok)?;
        erasure::erase_all(&db)?;
        // An index keeps the words of a deleted row until its segments are merged.
        fts::rebuild(&db)?;
        let dir = safety::backups_dir(&self.path);
        fs::create_dir_all(&dir)?;
        let backup = dir.join(format!("wipe-{}.sqlite", time::file_stamp()));
        knox_util::private::create(&backup)?;
        // Not a copy of the file, whose free pages still have the erased text.
        db.run("VACUUM INTO ?", [backup.to_string_lossy()])?;
        Ok(backup)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches() {
        let brain = Brain::new("unused");
        assert!(brain.is_enabled_with(None) && brain.is_enabled_with(Some("1")));
        for off in ["0", "false", " OFF "] {
            assert!(!brain.is_enabled_with(Some(off)), "{off}");
        }
        brain.set_workspace_enabled(false);
        assert!(!brain.is_enabled_with(Some("1")));
        brain.set_workspace_enabled(true);
        brain.set_enabled(false);
        assert!(!brain.is_enabled_with(None));
    }

    #[test]
    fn threads_share_a_brain() {
        fn shared<T: Send + Sync>() {}
        shared::<Brain>();
    }
}
