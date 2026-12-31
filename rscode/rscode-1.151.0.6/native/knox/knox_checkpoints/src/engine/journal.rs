// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `restore-journal.json` says that a restore runs (`restoreJournal.ts`). When it is there at the start, the last restore
//! was cut off, and the workspace is half in one state and half in another.

use super::{Engine, LOG};
use crate::json;
use crate::store::atomic;
use knox_util::js;
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

const TEMP_SUFFIX: &str = ".knox-restore-tmp";
pub const FILENAME: &str = "restore-journal.json";
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Writing,
    RollingBack,
}

#[skip_serializing_none]
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Journal {
    pub schema_version: u32,
    pub checkpoint_id: String,
    pub backup_checkpoint_id: Option<String>,
    pub started_at: String,
    pub planned_writes: Vec<String>,
    /// The files of the checkpoint: a restore deletes all others.
    pub planned_deletes: Vec<String>,
    /// Always empty: no version reads it, and 2.x wrote the whole journal again for every file to fill it.
    pub completed_writes: Vec<String>,
    pub status: Phase,
    /// The backup is the checkpoint that a checkout left. 2.x had no way back from a checkout that was cut off.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub checkout: bool,
}

impl Journal {
    pub fn new(checkpoint_id: &str) -> Self {
        Self { schema_version: VERSION, checkpoint_id: checkpoint_id.into(), ..Self::default() }
    }
}

/// Where the new contents of a file are written before they replace it.
pub fn temp_path(path: &Path) -> PathBuf {
    let mut name = OsString::from(path);
    name.push(TEMP_SUFFIX);
    name.into()
}

pub fn remove_temp(path: &Path) {
    match fs::remove_file(temp_path(path)) {
        Err(error) if error.kind() != ErrorKind::NotFound => LOG.debug(format!("Cannot delete the temporary file of {}: {error}", path.display())),
        _ => {}
    }
}

impl Engine {
    fn journal_path(&self) -> PathBuf {
        self.store.join(FILENAME)
    }

    pub fn journal(&self) -> Option<Journal> {
        let bytes = match fs::read(self.journal_path()) {
            Err(error) if error.kind() == ErrorKind::NotFound => return None,
            Err(error) => Err(anyhow::Error::from(error)),
            Ok(bytes) => json::parse::<Journal>(&bytes).map_err(anyhow::Error::from),
        };
        match bytes {
            Ok(journal) => Some(journal).filter(|journal| journal.schema_version == VERSION && !journal.checkpoint_id.is_empty()),
            Err(error) => {
                LOG.warn(format!("Cannot read the restore journal: {error:#}"));
                None
            }
        }
    }

    pub fn write_journal(&self, journal: &Journal) -> anyhow::Result<()> {
        atomic::write(&self.journal_path(), js::stringify_pretty(journal)?.as_bytes())
    }

    pub fn clear_journal(&self) {
        match fs::remove_file(self.journal_path()) {
            Err(error) if error.kind() != ErrorKind::NotFound => LOG.warn(format!("Cannot delete the restore journal: {error}")),
            _ => {}
        }
    }
}
