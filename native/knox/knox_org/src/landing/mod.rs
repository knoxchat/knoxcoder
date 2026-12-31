// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Records of what each landing put on the tree of the user (`landings.ts`, ORG-111), so that one can be found by bisecting and
//! undone without a guess.
//!
//! A record is `<org dir>/landings/<seq>-CR-n.json`, or `landings-<repo>` for another repo (ORG-141). It has the text of every file
//! before and after; of a binary or very large file only the hashes, and such a landing cannot be undone from its record.

pub mod editor;
pub mod journal;
pub mod linked;
pub mod recovery;
pub mod revert;
pub mod undo_epic;

use crate::department::LOG;
use crate::files;
use crate::outputs::MemoryKind;
use crate::ports::FileContents;
use crate::store::OrgStore;
use crate::store::events::in_js_order;
use crate::types::{OracleKind, SoulOracle, records, texts};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use knox_brain::recipes::merge3::merge3;
use knox_util::{crypto, js};
use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::{fs, io};

/// In UTF-16 units; only the hashes of a longer file are kept.
const MAX_TEXT: usize = 2 * 1024 * 1024;
/// How many records are kept. Only the newest few are ever suspects.
pub const MAX_RECORDS: usize = 200;

texts! {
    /// Where the change is now. `OffTree`: the user went back to an older checkpoint.
    LandingStatus { Live = "live", Reverted = "reverted", OffTree = "off_tree" }
    RecipeOrigin { Captured = "captured", Repeated = "repeated", Replayed = "replayed" }
    /// A capture that began and did not end is not tried again: one pass that counts twice could verify a recipe.
    RecipeStep { Started = "started", Done = "done" }
}

records! {
    /// `None` in both texts of a file that is not `omitted` is a file that did not exist.
    #[derive(Default)]
    pub struct LandedFile {
        pub before: Option<String>,
        pub after: Option<String>,
        pub before_sha: Option<String>,
        pub after_sha: Option<String>,
        /// Only the hashes are here.
        pub omitted: Option<bool>,
    }

    /// The check of the user's tree right after the landing (ORG-113).
    pub struct PostLand { pub passed: bool, pub command: Option<String>, pub at: i64 }

    pub struct WorkOracle { pub kind: OracleKind, pub command: Option<String>, pub at: i64 }

    #[derive(Default)]
    pub struct MemoriesUsed { pub injected: Vec<String>, pub cited: Vec<String> }

    /// The time names the closure in the Brain.
    pub struct Closure { pub at: String, pub by: LandingStatus }

    pub struct LandingMemory {
        pub id: String,
        pub kind: MemoryKind,
        pub scope: String,
        /// The earlier fact that it superseded.
        pub replaces: Option<String>,
        /// While the undo of this landing keeps it closed.
        pub closed: Option<Closure>,
    }

    pub struct RecipeUse { pub id: String, pub how: RecipeOrigin }

    /// What is done of what the landing owes the Brain and the recipes.
    #[derive(Default)]
    pub struct WorkSteps {
        pub indexed: Option<bool>,
        pub credited: Option<bool>,
        pub recipe: Option<RecipeStep>,
        pub librarian: Option<bool>,
        pub undone: Option<bool>,
    }

    /// Who made the landing, the check that passed, and the memories that it used and made (ORG-183). Only code writes it.
    pub struct LandingWork {
        pub epic_id: Option<String>,
        pub author: String,
        pub reviewers: Vec<String>,
        pub base: String,
        pub oracle: Option<WorkOracle>,
        pub memories_used: MemoriesUsed,
        pub memories_made: Vec<LandingMemory>,
        pub recipe: Option<RecipeUse>,
        pub status: LandingStatus,
        pub reason: Option<String>,
        pub steps: WorkSteps,
    }

    pub struct LandingRecord {
        pub version: u32,
        /// The order of the landings in this repo, from 1.
        pub seq: u64,
        pub cr_id: String,
        pub ticket_id: String,
        pub checkpoint_id: String,
        pub at: i64,
        /// The tickets that landed together.
        pub batch: Vec<String>,
        pub files: IndexMap<String, LandedFile>,
        pub post_land: Option<PostLand>,
        /// Missing in records from before ORG-183.
        pub work: Option<LandingWork>,
    }
}

impl LandingRecord {
    /// Whether the change is on the tree, as far as Knox knows.
    pub fn is_live(&self) -> bool {
        self.work.as_ref().is_none_or(|work| work.status == LandingStatus::Live)
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }
}

/// A file as the queue wrote it.
#[derive(Clone, Debug, Default)]
pub struct NewLandedFile {
    pub path: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub binary: bool,
}

impl From<NewLandedFile> for LandedFile {
    fn from(file: NewLandedFile) -> Self {
        let sha = |text: &Option<String>| text.as_deref().map(crypto::sha256_hex);
        let is_long = |text: &Option<String>| text.as_deref().is_some_and(|text| js::len(text) > MAX_TEXT);
        let (before_sha, after_sha) = (sha(&file.before), sha(&file.after));
        if file.binary || is_long(&file.before) || is_long(&file.after) {
            return Self { before_sha, after_sha, omitted: Some(true), ..Self::default() };
        }
        Self { before: file.before, after: file.after, before_sha, after_sha, omitted: None }
    }
}

/// A landing that has no record yet.
#[derive(Clone, Debug)]
pub struct NewLanding {
    pub cr_id: String,
    pub ticket_id: String,
    pub checkpoint_id: String,
    pub at: i64,
    pub batch: Vec<String>,
    pub files: Vec<NewLandedFile>,
    pub work: Option<LandingWork>,
}

/// The records of one repo.
#[derive(Clone, Debug)]
pub struct Landings {
    dir: PathBuf,
}

/// The number of a file with the name of a record.
fn seq_of(name: &str) -> Option<u64> {
    re!(r"^(\d+)-CR-\d+\.json$").captures(name)?[1].parse().ok()
}

/// A name of the store's folder, which has the repo in it unless that is the workspace itself.
fn name_for(name: &str, repo: Option<&str>, end: &str) -> String {
    match repo {
        Some(repo) => format!("{name}-{repo}{end}"),
        None => format!("{name}{end}"),
    }
}

impl Landings {
    pub fn of(store: &OrgStore, repo: Option<&str>) -> Self {
        Self { dir: store.dir().join(name_for("landings", repo, "")) }
    }

    /// Those of every repo that ever had a landing.
    pub fn every(store: &OrgStore) -> Vec<Self> {
        let names = fs::read_dir(store.dir()).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
        let mut names: Vec<String> = names.filter(|name| name == "landings" || name.starts_with("landings-")).collect();
        names.sort();
        names.into_iter().map(|name| Self { dir: store.dir().join(name) }).collect()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn names(&self) -> Result<Vec<(u64, String)>> {
        let entries = match fs::read_dir(&self.dir) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries.with_context(|| format!("cannot read {}", self.dir.display()))?,
        };
        let mut names = Vec::new();
        for entry in entries {
            let name = entry?.file_name().to_string_lossy().into_owned();
            names.extend(seq_of(&name).map(|seq| (seq, name)));
        }
        names.sort();
        Ok(names)
    }

    fn file_of(&self, record: &LandingRecord) -> PathBuf {
        self.dir.join(format!("{}-{}.json", record.seq, record.cr_id))
    }

    /// Writes a record with the next number, and deletes the oldest ones.
    pub fn add(&self, landing: NewLanding) -> Result<LandingRecord> {
        fs::create_dir_all(&self.dir)?;
        let seq = self.names()?.last().map_or(0, |(seq, _)| *seq) + 1;
        let mut changed = landing.files;
        changed.sort_by(|a, b| js::locale_compare(&a.path, &b.path));
        let files = changed.into_iter().map(|file| (file.path.clone(), file.into())).collect();
        let NewLanding { cr_id, ticket_id, checkpoint_id, at, batch, work, .. } = landing;
        let record = LandingRecord { version: 1, seq, cr_id, ticket_id, checkpoint_id, at, batch, files, post_land: None, work };
        let file = self.file_of(&record);
        ensure!(!file.exists(), "{} exists already", file.display());
        let mut value = serde_json::to_value(&record)?;
        if let Some(serde_json::Value::Object(files)) = value.get_mut("files") {
            *files = in_js_order(std::mem::take(files));
        }
        files::write_json(&file, &value)?;
        let names = self.names()?;
        for (_, old) in &names[..names.len().saturating_sub(MAX_RECORDS)] {
            files::remove(&self.dir.join(old))?;
        }
        Ok(record)
    }

    /// Changes a record as it is on the disk now, so that nobody's older copy drops what another step wrote. `None` when it is gone
    /// or cannot be read.
    pub fn update(&self, record: &LandingRecord, change: impl FnOnce(&mut LandingRecord)) -> Result<Option<LandingRecord>> {
        let file = self.file_of(record);
        if let Err(error) = files::read_json::<LandingRecord>(&file) {
            LOG.warn(format_args!("{error:#}"));
            return Ok(None);
        }
        files::update_json(&file, change)
    }

    /// Every record, the oldest first. One that cannot be read is no evidence and is left out.
    pub fn all(&self) -> Vec<LandingRecord> {
        let names = self.names().unwrap_or_else(|error| {
            LOG.warn(format_args!("{error:#}"));
            Vec::new()
        });
        let read = |(_, name): (u64, String)| match files::read_json::<LandingRecord>(&self.dir.join(name)) {
            Ok(record) => record.filter(|record| record.version == 1),
            Err(error) => {
                LOG.warn(format_args!("{error:#}"));
                None
            }
        };
        names.into_iter().filter_map(read).collect()
    }

    /// Keeps the check of the user's tree with the landing.
    pub fn set_post_land(&self, record: &LandingRecord, oracle: Option<&SoulOracle>, at: i64) -> Result<LandingRecord> {
        let post_land = PostLand { passed: oracle.is_some_and(|oracle| oracle.passed), command: oracle.and_then(|oracle| oracle.command.clone()), at };
        let updated = self.update(record, |record| record.post_land = Some(post_land.clone()))?;
        Ok(updated.unwrap_or_else(|| LandingRecord { post_land: Some(post_land), ..record.clone() }))
    }
}

/// Every path in these records, sorted.
pub fn paths_of(records: &[LandingRecord]) -> Vec<String> {
    let mut paths: Vec<String> = records.iter().flat_map(LandingRecord::paths).map(str::to_string).collect::<BTreeSet<_>>().into_iter().collect();
    paths.sort_by(|a, b| js::compare(a, b));
    paths
}

/// Why landings cannot be undone on this tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CannotUndo {
    pub path: String,
    pub reason: String,
}

/// The files that change when `records` are undone on `current`, the newest first; it has the text of every path in them.
/// Where the tree has moved on, the change of the landing is merged out of it. Nothing is written, so a bisect and the real revert
/// compute the same files.
pub fn undo(records: &[LandingRecord], current: &FileContents) -> Result<FileContents, CannotUndo> {
    let mut tree: HashMap<&str, Option<String>> = HashMap::new();
    let mut touched = IndexMap::new();
    let mut newest_first: Vec<&LandingRecord> = records.iter().collect();
    newest_first.sort_by_key(|record| Reverse(record.seq));
    for record in newest_first {
        for (path, file) in &record.files {
            let refused = |why: String| Err(CannotUndo { path: path.clone(), reason: format!("{}: {path}{why}", record.cr_id) });
            if file.omitted == Some(true) {
                return refused(format!(" was not recorded (binary or too large); restore checkpoint {} by hand", record.checkpoint_id));
            }
            touched.insert(path.as_str(), ());
            let now = tree.entry(path).or_insert_with(|| current.get(path).cloned().flatten());
            if *now == file.after {
                now.clone_from(&file.before);
            } else if *now != file.before {
                let (Some(before), Some(after), Some(text)) = (&file.before, &file.after, &now) else {
                    return refused(" was added or deleted by the land and changed since".into());
                };
                match merge3(after, text, before) {
                    Ok(merged) => *now = Some(merged),
                    Err(why) => return refused(format!(": {why}")),
                }
            }
        }
    }
    let changed = touched.into_keys().filter_map(|path| {
        let text = tree.remove(path)?;
        (text != current.get(path).cloned().flatten()).then(|| (path.to_string(), text))
    });
    Ok(changed.collect())
}

/// What the check says about a tree; `Unknown` when it did not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Green,
    Red,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bisected {
    /// The position of the landing that turned the tree red.
    Culprit(usize),
    /// The tree is red without any of them.
    NotLandings,
    Inconclusive(String),
}

/// Finds which of `count` landings turned the tree red. `probe(k)` checks the tree with only the first `k` of them, and the tree with
/// all is known to be red. Also gives how many checks ran: at most ⌈log₂ count⌉ + 1.
pub async fn bisect<F: Future<Output = Result<Probe>>>(count: usize, probe: impl Fn(usize) -> F) -> Result<(Bisected, usize)> {
    let mut probes = 1;
    match probe(0).await? {
        Probe::Unknown => return Ok((Bisected::Inconclusive("the tree with every suspect reverted could not be verified".into()), probes)),
        Probe::Red => return Ok((Bisected::NotLandings, probes)),
        Probe::Green => {}
    }
    let (mut green, mut red) = (0, count);
    while red - green > 1 {
        let middle = usize::midpoint(green, red);
        probes += 1;
        match probe(middle).await? {
            Probe::Unknown => return Ok((Bisected::Inconclusive(format!("the tree with {middle} of {count} suspects could not be verified")), probes)),
            Probe::Green => green = middle,
            Probe::Red => red = middle,
        }
    }
    Ok((Bisected::Culprit(red.saturating_sub(1)), probes))
}

#[cfg(test)]
mod tests;
