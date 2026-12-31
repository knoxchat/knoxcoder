// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Rounds (ORG-193): what the checkout of a ticket had at each head of its change, in the **lane** of the ticket
//! (`<tree dir>/lanes/KX-n.json`). The running half writes them with its store of file contents and compares them; here is what needs
//! only the lanes.

use crate::files;
use crate::types::records;
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::{fs, io};

/// How many rounds of a landed ticket are kept.
pub const LANDED_ROUNDS_KEPT: usize = 3;

records! {
    /// A file in the store of the trees.
    pub struct TreeEntry {
        /// Of the bytes, or of the target of a link.
        pub sha: String,
        /// `file` or `link`.
        pub kind: String,
        pub size: u64,
        pub exec: Option<bool>,
        /// Too large for the store, and copied from the folder.
        pub disk: Option<bool>,
    }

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

/// Whether `path` is a plain path below a tree.
pub fn is_tree_path(path: &str) -> bool {
    let has_drive = path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) && path.as_bytes().get(1) == Some(&b':');
    path.encode_utf16().count() <= 4_096
        && !has_drive
        && !path.contains(['\0', '\n', '\r', '\\'])
        && path.split('/').all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    fn round(n: i64) -> Round {
        let entry = |sha: String| TreeEntry { sha, kind: "file".into(), size: 1, exec: None, disk: None };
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

    #[test]
    fn tree_paths_stay_below_the_tree() {
        for (path, is_valid) in [
            ("a/b.ts", true),
            (".github/x", true),
            ("", false),
            ("/a", false),
            ("C:/a", false),
            ("a//b", false),
            ("a/../b", false),
            ("a\\b", false),
            (".GIT/config", false),
            ("a\nb", false),
        ] {
            assert_eq!(is_tree_path(path), is_valid, "{path:?}");
        }
    }
}
