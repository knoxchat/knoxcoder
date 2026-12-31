// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reverts survive a crash (`revertJournal.ts`, ORG-163), as landings do. On-call, a linked landing that came apart and the undo of an
//! epic write `revert-journal.json` before the first file and delete it after the rows. [`settle`] reads the tree of an interrupted one;
//! the running half then finishes its rows (`revertRecovery.ts`).

use super::journal::JournalFile;
use super::name_for;
use crate::department::{LOG, Site};
use crate::files;
use crate::ports::FileContents;
use crate::store::OrgStore;
use crate::types::{SoulOracle, records, texts};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

texts! {
    /// Who saw the red tree: the check of the queue after a landing, or the user in a terminal.
    RedTreeSource { PostLand = "post_land", UserBuild = "user_build" }
}

records! {
    pub struct RedTreeReport {
        /// One line: what is red.
        pub trigger: String,
        pub source: RedTreeSource,
        pub output: Option<String>,
        pub oracle: Option<SoulOracle>,
        /// The ticket that landed just before.
        pub after_ticket: Option<String>,
    }

    pub struct LandingRef { pub cr_id: String, pub ticket_id: String }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", rename_all_fields = "camelCase")]
pub enum RevertCause {
    Oncall {
        incident_id: String,
        report: RedTreeReport,
        probes: usize,
    },
    /// Tickets of several repos that had to land together (ORG-141).
    Linked {
        ids: Vec<String>,
        culprit: String,
        reason: String,
    },
    /// ORG-195. The journal itself names the newest landing.
    Epic {
        epic_id: String,
        landings: Vec<LandingRef>,
    },
}

records! {
    pub struct RevertJournal {
        pub version: u32,
        pub checkpoint_id: String,
        pub at: i64,
        pub ticket_id: String,
        pub cr_id: String,
        pub cause: RevertCause,
        /// The tree before the revert, and what the revert writes.
        pub files: Vec<JournalFile>,
    }
}

impl RevertJournal {
    fn file(store: &OrgStore, repo: Option<&str>) -> PathBuf {
        store.dir().join(name_for("revert-journal", repo, ".json"))
    }

    /// Takes the files from the tree as it is and as the revert makes it.
    pub fn with_files(mut self, before: &FileContents, after: &FileContents) -> Self {
        let file = |(path, text): (&String, &Option<String>)| JournalFile {
            path: path.clone(),
            before: before.get(path).cloned().flatten(),
            after: text.clone(),
            binary: None,
        };
        self.files = after.iter().map(file).collect();
        self
    }

    /// To be on the disk before the first change of a file.
    pub fn write(&self, store: &OrgStore, repo: Option<&str>) -> Result<()> {
        let mut value = serde_json::to_value(self)?;
        // 2.x writes the fields of an undone epic in this order.
        if let (RevertCause::Epic { .. }, Value::Object(fields)) = (&self.cause, &mut value)
            && let Some(cause) = fields.shift_remove("cause")
        {
            fields.insert("cause".into(), cause);
        }
        files::write_json(&Self::file(store, repo), &value)
    }

    pub fn clear(store: &OrgStore, repo: Option<&str>) -> Result<()> {
        files::remove(&Self::file(store, repo))
    }

    /// Also true for one that cannot be read: nothing may land or be reverted until it is settled.
    pub fn exists(store: &OrgStore, repo: Option<&str>) -> bool {
        Self::file(store, repo).exists()
    }

    /// `None` when there is none, or it cannot be read ([`Self::exists`]).
    pub fn read(store: &OrgStore, repo: Option<&str>) -> Option<Self> {
        files::read_json::<Self>(&Self::file(store, repo))
            .unwrap_or_else(|error| {
                LOG.warn(format_args!("{error:#}"));
                None
            })
            .filter(|journal| journal.version == 1)
    }
}

/// What the tree says about an interrupted revert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Settlement {
    /// It is on the tree. These files were written now.
    Reverted {
        completed: Vec<String>,
    },
    /// No file was written, and none is now: the user may have gone back to the checkpoint since.
    NotStarted,
    /// Somebody changed `paths`, and nothing was touched. The revert had written the others.
    Foreign {
        paths: Vec<String>,
        written: Vec<String>,
    },
    WriteFailed(String),
}

/// Reads the tree, and finishes a revert that was written in part: it was computed and checked before its first file, and nobody asked
/// for half of it. The caller has the lock of the tree.
pub async fn settle(site: &Site<'_>, journal: &RevertJournal) -> Result<Settlement> {
    let (mut written, mut rest, mut paths) = (Vec::new(), FileContents::new(), Vec::new());
    for file in &journal.files {
        let now = site.ports.lander.read(&file.path).await?;
        if now == file.after {
            written.push(file.path.clone());
        } else if now == file.before {
            rest.insert(file.path.clone(), file.after.clone());
        } else {
            paths.push(file.path.clone());
        }
    }
    if !paths.is_empty() {
        return Ok(Settlement::Foreign { paths, written });
    }
    if !rest.is_empty() {
        if written.is_empty() {
            return Ok(Settlement::NotStarted);
        }
        if let Err(why) = site.ports.lander.write(&rest).await {
            return Ok(Settlement::WriteFailed(why.0));
        }
    }
    Ok(Settlement::Reverted { completed: rest.into_keys().collect() })
}
