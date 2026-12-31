// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reverts survive a crash (`revertJournal.ts`, ORG-163), as landings do. On-call, a linked landing that came apart and the undo of an
//! epic write `revert-journal.json` before the first file and delete it after the rows. [`settle`] reads the tree of an interrupted one;
//! the running half then finishes its rows (`revertRecovery.ts`).

use super::journal::JournalFile;
use super::{CannotUndo, LandingRecord, name_for, paths_of, undo};
use crate::department::{LOG, Site};
use crate::files;
use crate::ports::{FileContents, VerifyResult, WrittenFile};
use crate::store::OrgStore;
use crate::types::{Incident, SoulOracle, Ticket, records, texts};
use anyhow::Result;
use async_trait::async_trait;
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

texts! {
    /// How on-call dealt with a red tree.
    OnCallOutcome {
        Reverted = "reverted",
        /// The landing is taken back, and the tree could still not be verified.
        RevertUnverified = "revert_unverified",
        /// The tree is red without any landing.
        NotLandings = "not_landings",
        /// The tree is green as it is.
        NotReproduced = "not_reproduced",
        Inconclusive = "inconclusive",
        /// Without the culprit alone the tree is not green, or it cannot be taken back.
        RevertRefused = "revert_refused",
        NoSuspects = "no_suspects",
        NoSre = "no_sre",
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OnCallResult {
    /// `None` when a red build of the user was not worth one.
    pub incident: Option<Incident>,
    pub outcome: OnCallOutcome,
    /// A ticket.
    pub culprit: Option<String>,
    pub fix_ticket: Option<Ticket>,
    pub probes: usize,
    pub reason: Option<String>,
}

/// The SRE, for the parts of this half that need one. Both are called with the lock of the tree held.
#[async_trait]
pub trait OnCall: Send + Sync {
    /// Finds the landing that turned the tree red, and takes it back (`runOnCallLocked`).
    async fn respond(&self, site: &Site<'_>, report: RedTreeReport) -> Result<OnCallResult>;
    /// Writes the rows that are missing after an interrupted revert of on-call, which is on the tree now (`finishOnCallRevert`).
    async fn finish_revert(&self, site: &Site<'_>, journal: &RevertJournal) -> Result<()>;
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

/// Landings to take off the tree: the files that this changes, as they are and as they are without them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TakeBack {
    pub current: FileContents,
    pub files: FileContents,
}

/// Why, for the journal, and with which checkpoint.
#[derive(Clone, Debug)]
pub struct Reason {
    /// Of the checkpoint.
    pub label: String,
    pub tags: Vec<String>,
    /// The newest of the landings.
    pub landing: LandingRef,
    pub cause: RevertCause,
}

/// Why landings are still on the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotTakenBack {
    NoCheckpoint(String),
    /// The user changed this file meanwhile.
    Moved(String),
    /// `restored` says whether the tree is as it was.
    WriteFailed {
        why: String,
        restored: String,
    },
}

impl std::fmt::Display for NotTakenBack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoCheckpoint(why) => write!(f, "{why}; not reverting"),
            Self::Moved(path) => write!(f, "{path} changed on the tree meanwhile; try again"),
            Self::WriteFailed { why, restored } => write!(f, "could not write the revert ({why}); {restored}"),
        }
    }
}

/// The three steps of every revert. The caller has the lock of the tree, and no [journal](RevertJournal) is open.
impl Site<'_> {
    /// What the tree would have without these landings. Nothing is written.
    pub async fn plan_take_back(&self, records: &[LandingRecord]) -> Result<Result<TakeBack, CannotUndo>> {
        let mut current = FileContents::new();
        for path in paths_of(records) {
            let text = self.ports.lander.read(&path).await?;
            current.insert(path, text);
        }
        Ok(undo(records, &current).map(|files| TakeBack { files, current }))
    }

    /// Verifies a copy of the tree without them.
    pub async fn verify_take_back(&self, label: &str, plan: &TakeBack) -> Result<VerifyResult> {
        let tree = self.ports.lander.queue_tree(label).await?;
        let verified = match tree.write(&plan.files.clone().into()).await {
            Ok(()) => self.ports.verifier.verify(&tree.target()).await,
            Err(error) => Err(error),
        };
        tree.dispose().await;
        verified
    }

    /// Takes them off the tree, all files or none, and gives the journal, which has the checkpoint. The caller writes the rows and then
    /// [clears](RevertJournal::clear) it.
    pub async fn take_back(&self, plan: &TakeBack, reason: Reason) -> Result<Result<RevertJournal, NotTakenBack>> {
        let (lander, Reason { label, tags, landing, cause }) = (&self.ports.lander, reason);
        let paths: Vec<String> = plan.files.keys().cloned().collect();
        let checkpoint_id = match lander.checkpoint(&label, &paths, &tags).await {
            Ok(checkpoint) => checkpoint,
            Err(why) => return Ok(Err(NotTakenBack::NoCheckpoint(why.0))),
        };
        for (path, text) in &plan.current {
            if lander.read(path).await? != *text {
                return Ok(Err(NotTakenBack::Moved(path.clone())));
            }
        }
        let LandingRef { cr_id, ticket_id } = landing;
        let journal = RevertJournal { version: 1, checkpoint_id, at: self.store.now(), ticket_id, cr_id, cause, files: Vec::new() };
        let journal = journal.with_files(&plan.current, &plan.files);
        // ORG-163: before the first file changes.
        journal.write(&self.store, self.repo)?;
        let Err(why) = lander.write(&plan.files.clone().into()).await else { return Ok(Ok(journal)) };
        let written = |file: &JournalFile| WrittenFile { path: file.path.clone(), before: file.before.clone(), after: file.after.clone(), binary: false };
        let restored = lander.restore(&journal.checkpoint_id, &journal.files.iter().map(written).collect::<Vec<_>>()).await;
        let restored = match restored {
            Ok(()) => {
                RevertJournal::clear(&self.store, self.repo)?;
                format!("restored checkpoint {}", journal.checkpoint_id)
            }
            // The journal stays: the next run goes on with what is on the disk.
            Err(problem) => format!("RESTORE FAILED: {problem}"),
        };
        Ok(Err(NotTakenBack::WriteFailed { why: why.0, restored }))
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
    site.ports.lander.clean(&journal.files.iter().map(|file| file.path.clone()).collect::<Vec<_>>()).await;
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
        if let Err(why) = site.ports.lander.write(&rest.clone().into()).await {
            return Ok(Settlement::WriteFailed(why.0));
        }
    }
    Ok(Settlement::Reverted { completed: rest.into_keys().collect() })
}
