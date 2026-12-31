// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Rounds (ORG-193): what the checkout of a ticket had at each head of its change, in the **lane** of the ticket
//! (`<tree dir>/lanes/KX-n.json`). A round names the bytes that each changed file began and ended with, so it can be compared with every
//! other one, and put back when a checkout is lost. It is the same for both kinds of trees. The user never sees lanes among the checkpoints.
//!
//! A round is never a gate: one that cannot be kept or read is only missing, and the log says why.

use crate::changes::CapturedChange;
use crate::department::LOG;
use crate::files;
use crate::trees::diff::patch;
use crate::trees::store::{EntryKind, OpenStore, TreeChange, TreeEntry, TreeStore};
use crate::trees::{FileVersion, FileVersions, is_tree_path};
use crate::types::{SoulOracle, records};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use knox_util::js;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{fs, io};

/// How many rounds of a landed ticket are kept.
pub const LANDED_ROUNDS_KEPT: usize = 3;

records! {
    #[derive(Default)]
    pub struct RoundFile { pub before: Option<TreeEntry>, pub after: Option<TreeEntry> }

    pub struct RoundOracle { pub passed: bool, pub command: Option<String> }

    pub struct Round {
        /// From 1 on each ticket.
        pub n: i64,
        pub at: i64,
        pub seat: String,
        pub cr_id: String,
        pub base: String,
        pub diff_hash: String,
        pub files: IndexMap<String, RoundFile>,
        pub oracle: Option<RoundOracle>,
        /// 2 after a fork (ORG-196).
        pub attempt: Option<i64>,
    }

    pub struct Lane {
        pub version: u32,
        pub ticket_id: String,
        /// The numbers of rounds that were dropped are not used again.
        pub last: i64,
        pub rounds: Vec<Round>,
    }
}

fn lanes_dir(tree_dir: &Path) -> PathBuf {
    tree_dir.join("lanes")
}

impl Lane {
    fn file(tree_dir: &Path, ticket_id: &str) -> Option<PathBuf> {
        re!(r"^KX-[1-9]\d{0,8}$").is_match(ticket_id).then(|| lanes_dir(tree_dir).join(format!("{ticket_id}.json")))
    }

    /// `None` when the ticket has no rounds; an error when they cannot be read.
    pub fn read(tree_dir: &Path, ticket_id: &str) -> Result<Option<Self>> {
        let Some(file) = Self::file(tree_dir, ticket_id) else { return Ok(None) };
        let Some(lane) = files::read_json::<Self>(&file)? else { return Ok(None) };
        let is_sound = lane.version == 1 && lane.rounds.iter().all(|round| round.files.keys().all(|path| is_tree_path(path)));
        ensure!(is_sound, "{} is damaged", file.display());
        Ok(Some(lane))
    }

    pub fn write(&self, tree_dir: &Path) -> Result<()> {
        let file = Self::file(tree_dir, &self.ticket_id).with_context(|| format!("{} is no ticket", self.ticket_id))?;
        let dir = lanes_dir(tree_dir);
        if !dir.exists() {
            fs::create_dir_all(&dir)?;
            #[cfg(unix)]
            fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        }
        files::write_json(&file, self)
    }
}

/// The contents that rounds still need. A lane that cannot be read is an error, so that nothing is deleted.
pub fn needed_contents(tree_dir: &Path) -> Result<HashSet<String>> {
    let entries = match fs::read_dir(lanes_dir(tree_dir)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashSet::new()),
        entries => entries?,
    };
    let mut needed = HashSet::new();
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let Some(ticket_id) = name.strip_suffix(".json") else { continue };
        let lane = Lane::read(tree_dir, ticket_id)?.with_context(|| format!("lane {name} cannot be read"))?;
        let files = lane.rounds.into_iter().flat_map(|round| round.files.into_values());
        needed.extend(files.flat_map(|file| [file.before, file.after]).flatten().map(|entry| entry.sha));
    }
    Ok(needed)
}

/// Keeps the last rounds of a ticket, or none.
pub fn trim(tree_dir: &Path, ticket_id: &str, keep: usize) -> Result<()> {
    let (Some(file), Some(mut lane)) = (Lane::file(tree_dir, ticket_id), Lane::read(tree_dir, ticket_id)?) else { return Ok(()) };
    if keep == 0 {
        return files::remove(&file);
    }
    if lane.rounds.len() > keep {
        lane.rounds.drain(..lane.rounds.len() - keep);
        files::update_json(&file, |stored: &mut Lane| stored.rounds = lane.rounds)?;
    }
    Ok(())
}

/// What a round is about.
#[derive(Clone, Debug, Default)]
pub struct NewRound {
    pub ticket_id: String,
    pub change_id: String,
    pub seat: String,
    /// What the change is taken against.
    pub base: String,
    pub oracle: Option<SoulOracle>,
    pub attempt: Option<i64>,
    pub at: i64,
}

/// The rounds of a Department, with their contents in its tree store (`TicketRounds`).
#[derive(Clone)]
pub struct Rounds(pub Arc<TreeStore>);

fn entry(store: &OpenStore, contents: Option<&[u8]>, is_exec: bool) -> Result<Option<TreeEntry>> {
    let Some(contents) = contents else { return Ok(None) };
    let sha = store.put(contents)?;
    Ok(Some(TreeEntry { sha, kind: EntryKind::File, size: contents.len() as u64, exec: is_exec.then_some(true), disk: None }))
}

fn known<T>(ticket_id: &str, what: &str, result: Result<T>) -> Option<T> {
    result.inspect_err(|error| LOG.warn(format_args!("{ticket_id}: {what} ({error:#})"))).ok()
}

impl Rounds {
    /// Keeps the head of a ticket. The same bytes again are the same round, with the new verdict.
    pub async fn save(&self, round: NewRound, change: &CapturedChange, versions: FileVersions) -> Option<Round> {
        let (ticket_id, files, diff_hash) = (round.ticket_id.clone(), change.files.clone(), change.diff_hash.clone());
        let saved = self.0.work(move |store| save(store, round, &files, diff_hash, &versions)).await;
        known(&ticket_id, "round not kept", saved)
    }

    /// The oldest first.
    pub fn list(&self, ticket_id: &str) -> Vec<Round> {
        let lane = known(ticket_id, "its rounds cannot be read", Lane::read(self.0.dir(), ticket_id));
        lane.flatten().map(|lane| lane.rounds).unwrap_or_default()
    }

    /// The patch from one round to another; 0 is the base. `None` when a round or its contents are gone.
    pub async fn diff(&self, ticket_id: &str, from: i64, to: i64) -> Option<String> {
        let rounds = self.list(ticket_id);
        let round = |n: i64| if n == 0 { Some(None) } else { rounds.iter().find(|round| round.n == n).map(Some) };
        let (from, to) = (round(from)?, round(to)?);
        let files = |round: Option<&Round>| round.map(|round| round.files.clone()).unwrap_or_default();
        let (from, to) = (files(from), files(to));
        // A path that a round did not change has its base there.
        let at = |here: &IndexMap<String, RoundFile>, other: &IndexMap<String, RoundFile>, path: &str| match here.get(path) {
            Some(file) => file.after.clone(),
            None => other.get(path).and_then(|file| file.before.clone()),
        };
        let mut paths: Vec<&String> = from.keys().chain(to.keys()).collect::<BTreeSet<_>>().into_iter().collect();
        paths.sort_by(|a, b| js::compare(a, b));
        let changes = paths.into_iter().map(|path| TreeChange { path: path.clone(), before: at(&from, &to, path), after: at(&to, &from, path) });
        let is_change = |change: &TreeChange| match (&change.before, &change.after) {
            (Some(before), Some(after)) => !before.is_same(after),
            (before, after) => before.is_some() || after.is_some(),
        };
        let changes: Vec<TreeChange> = changes.filter(is_change).collect();
        known(ticket_id, "two rounds cannot be compared", self.0.work(move |store| patch(store, &changes)).await)
    }

    /// The files of a round, to put them on a fresh checkout. `None` when it or its contents are gone.
    pub async fn versions(&self, ticket_id: &str, n: i64) -> Option<FileVersions> {
        let round = self.list(ticket_id).into_iter().find(|round| round.n == n)?;
        let read = move |store: &OpenStore| {
            let read = |entry: Option<TreeEntry>| entry.map(|entry| anyhow::Ok((store.read(&entry.sha)?, entry.is_exec()))).transpose();
            round.files.into_iter().map(|(path, file)| Ok((path, FileVersion::of(read(file.before)?, read(file.after)?)))).collect::<Result<_>>()
        };
        known(ticket_id, "a round cannot be read", self.0.work(read).await)
    }

    /// Keeps the last rounds of a ticket, or none.
    pub fn trim(&self, ticket_id: &str, keep: usize) -> Result<()> {
        trim(self.0.dir(), ticket_id, keep)
    }
}

fn save(store: &OpenStore, new: NewRound, paths: &[String], diff_hash: String, versions: &FileVersions) -> Result<Round> {
    let NewRound { ticket_id, change_id, seat, base, oracle, attempt, at } = new;
    let oracle = oracle.map(|oracle| RoundOracle { passed: oracle.passed, command: oracle.command.filter(|command| !command.is_empty()) });
    // One that is damaged is of no use to anybody.
    let lane = known(&ticket_id, "its rounds cannot be read and start again", Lane::read(store.dir(), &ticket_id)).flatten();
    let mut lane = lane.unwrap_or_else(|| Lane { version: 1, ticket_id, last: 0, rounds: Vec::new() });
    if let Some(last) = lane.rounds.last_mut().filter(|last| last.diff_hash == diff_hash && last.base == base) {
        if oracle.is_some() {
            last.oracle = oracle;
        }
        let last = last.clone();
        lane.write(store.dir())?;
        return Ok(last);
    }
    let mut paths = paths.to_vec();
    paths.sort_by(|a, b| js::compare(a, b));
    let file = |path: String| {
        let version = versions.get(&path).filter(|_| is_tree_path(&path)).with_context(|| format!("{path} is not known"))?;
        let before = entry(store, version.base_contents(), version.was_exec)?;
        Ok((path, RoundFile { before, after: entry(store, version.contents(), version.is_exec)? }))
    };
    let files = paths.into_iter().map(file).collect::<Result<_>>()?;
    let round = Round { n: lane.last + 1, at, seat, cr_id: change_id, base, diff_hash, files, oracle, attempt: attempt.filter(|attempt| *attempt != 0) };
    lane.last = round.n;
    lane.rounds.push(round.clone());
    lane.write(store.dir())?;
    Ok(round)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    fn round(n: i64) -> Round {
        let entry = |sha: String| TreeEntry { sha, kind: EntryKind::File, size: 1, exec: None, disk: None };
        let file = RoundFile { before: Some(entry("base".into())), after: Some(entry(format!("sha{n}"))) };
        let files = IndexMap::from([("src/a.ts".into(), file)]);
        Round { n, at: n, seat: "engineer-1".into(), cr_id: "CR-1".into(), base: "b".into(), diff_hash: "h".into(), files, oracle: None, attempt: None }
    }

    #[test]
    fn a_lane_keeps_its_last_rounds_and_their_contents() {
        let dir = TempDir::new("org-lanes");
        let sorted = || {
            let mut needed: Vec<String> = needed_contents(dir.path()).unwrap().into_iter().collect();
            needed.sort();
            needed.join(" ")
        };
        assert_eq!(sorted(), "");
        Lane { version: 1, ticket_id: "KX-1".into(), last: 4, rounds: (1..=4).map(round).collect() }.write(dir.path()).unwrap();
        assert_eq!(sorted(), "base sha1 sha2 sha3 sha4");
        trim(dir.path(), "KX-1", LANDED_ROUNDS_KEPT).unwrap();
        let lane = Lane::read(dir.path(), "KX-1").unwrap().unwrap();
        assert_eq!((lane.last, lane.rounds.iter().map(|round| round.n).collect::<Vec<_>>()), (4, vec![2, 3, 4]));
        assert_eq!(sorted(), "base sha2 sha3 sha4");
        trim(dir.path(), "KX-1", 0).unwrap();
        assert_eq!(Lane::read(dir.path(), "KX-1").unwrap(), None);
        assert_eq!(Lane::read(dir.path(), "../KX-1").unwrap(), None);
    }

    #[test]
    fn a_damaged_lane_stops_the_cleaning() {
        let dir = TempDir::new("org-lanes");
        let mut lane = Lane { version: 1, ticket_id: "KX-1".into(), last: 1, rounds: vec![round(1)] };
        lane.rounds[0].files.insert("../outside".into(), RoundFile::default());
        lane.write(dir.path()).unwrap();
        assert!(needed_contents(dir.path()).is_err());
        fs::write(dir.path().join("lanes/KX-1.json"), "{").unwrap();
        assert!(needed_contents(dir.path()).is_err());
        fs::write(dir.path().join("lanes/notes.json"), "{}").unwrap();
        assert!(trim(dir.path(), "KX-1", 0).is_err());
    }

    fn versions(files: &[(&str, Option<&[u8]>, Option<&[u8]>)]) -> (CapturedChange, FileVersions) {
        let side = |bytes: &Option<&[u8]>| bytes.map(|bytes| (bytes.to_vec(), false));
        let versions: FileVersions = files.iter().map(|(path, base, result)| (path.to_string(), FileVersion::of(side(base), side(result)))).collect();
        let hash = format!("{versions:?}");
        (CapturedChange { files: versions.keys().cloned().collect(), diff_hash: hash, ..CapturedChange::default() }, versions)
    }

    #[tokio::test]
    async fn rounds_are_compared_and_put_back() {
        let dir = TempDir::new("org-rounds");
        let rounds = Rounds(Arc::new(TreeStore::new(dir.path().into(), None)));
        let oracle = |passed| Some(SoulOracle { kind: crate::types::OracleKind::Test, passed, command: Some("npm test".into()), signature: None });
        let new =
            |oracle| NewRound { ticket_id: "KX-1".into(), change_id: "CR-1".into(), seat: "engineer-1".into(), base: "b".into(), oracle, attempt: None, at: 1 };
        let (first, contents) = versions(&[("a.ts", Some(b"1\n"), Some(b"2\n")), ("i.png", Some(b"\0old"), Some(b"\0new"))]);
        assert_eq!(rounds.save(new(None), &first, contents.clone()).await.unwrap().n, 1);
        // The same bytes, judged again.
        let again = rounds.save(new(oracle(true)), &first, contents).await.unwrap();
        assert_eq!((again.n, again.oracle.map(|oracle| oracle.passed)), (1, Some(true)));
        let (second, contents) = versions(&[("a.ts", Some(b"1\n"), Some(b"3\n")), ("b.ts", None, Some(b"b\n")), ("gone.ts", Some(b"g\n"), None)]);
        assert_eq!(rounds.save(new(None), &second, contents.clone()).await.unwrap().n, 2);

        let shas = |old: &[u8], new: &[u8]| format!("sha256 {} -> {}", knox_util::crypto::sha256_hex(old), knox_util::crypto::sha256_hex(new));
        let expected = format!(
            "diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n@@ -1 +1 @@\n-2\n+3\n\
             diff --git a/b.ts b/b.ts\nnew file mode 100644\n--- /dev/null\n+++ b/b.ts\n@@ -1,0 +1 @@\n+b\n\
             diff --git a/gone.ts b/gone.ts\ndeleted file mode 100644\n--- a/gone.ts\n+++ /dev/null\n@@ -1 +1,0 @@\n-g\n\
             diff --git a/i.png b/i.png\nBinary files a/i.png and b/i.png differ\n{}\n",
            shas(b"\0new", b"\0old")
        );
        assert_eq!(rounds.diff("KX-1", 1, 2).await, Some(expected));
        assert_eq!(rounds.diff("KX-1", 2, 2).await.as_deref(), Some(""));
        assert!(rounds.diff("KX-1", 0, 1).await.unwrap().contains("-1\n+2\n"));
        assert_eq!((rounds.diff("KX-1", 1, 3).await, rounds.diff("KX-2", 0, 1).await), (None, None));
        assert_eq!(rounds.versions("KX-1", 2).await, Some(contents));
        assert_eq!(rounds.versions("KX-1", 3).await, None);

        // A version that is missing, and a content that is.
        let (mut third, contents) = versions(&[("c.ts", None, Some(b"c\n"))]);
        third.files.push("d.ts".into());
        assert_eq!(rounds.save(new(None), &third, contents).await, None);
        fs::remove_dir_all(dir.path().join("objects")).unwrap();
        assert_eq!((rounds.versions("KX-1", 1).await, rounds.diff("KX-1", 0, 1).await), (None, None));
        // The numbers of dropped rounds are not used again, but a damaged lane has none.
        rounds.trim("KX-1", 0).unwrap();
        assert_eq!(rounds.list("KX-1"), []);
    }
}
