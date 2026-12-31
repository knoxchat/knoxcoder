// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The checkpoints that the Department still needs (`checkpointPins.ts`, ORG-181): those that undo a landing on record, or a landing or
//! revert in progress. The host gives them to the retention of checkpoints.
//!
//! They come from the folders on the disk, so they hold while the Department is off. A file that cannot be read is an error, and the
//! retention then deletes nothing.

use anyhow::{Context, Result};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;
use std::{fs, io};

/// The id in each file at its last change; most files are never changed.
type Known = HashMap<PathBuf, (SystemTime, Option<String>)>;

fn entries(dir: &Path) -> Result<Vec<(String, PathBuf, fs::FileType)>> {
    let entries = match fs::read_dir(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries.with_context(|| format!("cannot read {}", dir.display()))?,
    };
    entries
        .map(|entry| entry.and_then(|entry| Ok((entry.file_name().to_string_lossy().into_owned(), entry.path(), entry.file_type()?))).map_err(Into::into))
        .collect()
}

/// `None` for a file without an id, and for one that is gone since it was listed.
fn checkpoint_in(file: &Path, known: &mut Known) -> Result<Option<String>> {
    let gone = |error: &io::Error| error.kind() == io::ErrorKind::NotFound;
    let changed = match fs::metadata(file).and_then(|data| data.modified()) {
        Err(error) if gone(&error) => return Ok(None),
        changed => changed?,
    };
    if let Some((_, id)) = known.get(file).filter(|(at, _)| *at == changed) {
        return Ok(id.clone());
    }
    let text = match fs::read(file) {
        Err(error) if gone(&error) => return Ok(None),
        text => text?,
    };
    let value: Value = serde_json::from_slice(&text).with_context(|| format!("{} cannot be read", file.display()))?;
    let id = value["checkpointId"].as_str().map(str::to_string);
    known.insert(file.into(), (changed, id.clone()));
    Ok(id)
}

/// The ids for every project and repo. `root` is [`crate::store::org_root`].
pub fn referenced_checkpoints(root: &Path) -> Result<BTreeSet<String>> {
    static KNOWN: LazyLock<Mutex<Known>> = LazyLock::new(Default::default);
    let mut files = Vec::new();
    for (_, project, _) in entries(root)?.into_iter().filter(|(.., kind)| kind.is_dir()) {
        for (name, path, kind) in entries(&project)? {
            if kind.is_file() && re!(r"^(landing|revert)-journal(-.+)?\.json$").is_match(&name) {
                files.push(path);
            } else if kind.is_dir() && re!(r"^landings(-.+)?$").is_match(&name) {
                files.extend(entries(&path)?.into_iter().filter(|(name, ..)| re!(r"^\d+-CR-\d+\.json$").is_match(name)).map(|(_, path, _)| path));
            }
        }
    }
    let mut known = KNOWN.lock();
    let mut ids = BTreeSet::new();
    for file in &files {
        ids.extend(checkpoint_in(file, &mut known)?);
    }
    known.retain(|file, _| !file.starts_with(root) || files.contains(file));
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    #[test]
    fn records_and_open_journals_of_every_project_and_repo() {
        let root = TempDir::new("org-pins");
        let pins = || referenced_checkpoints(root.path()).map(|ids| ids.into_iter().collect::<Vec<_>>().join(" "));
        assert_eq!(pins().unwrap(), "");
        let put = |name: &str, text: &str| {
            let file = root.path().join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, text).unwrap();
            file
        };
        put("p1/landings/1-CR-1.json", r#"{"checkpointId":"cp_a"}"#);
        let second = put("p1/landings-web/2-CR-4.json", r#"{"checkpointId":"cp_b"}"#);
        put("p2/landing-journal.json", r#"{"checkpointId":"cp_c"}"#);
        put("p2/revert-journal-web.json", r#"{"checkpointId":"cp_d"}"#);
        put("p2/landings/notes.json", "not json");
        put("p2/org.sqlite", "db");
        assert_eq!(pins().unwrap(), "cp_a cp_b cp_c cp_d");
        fs::remove_file(second).unwrap();
        assert_eq!(pins().unwrap(), "cp_a cp_c cp_d");
        put("p1/landings/3-CR-5.json", "{ torn");
        assert!(pins().is_err());
    }
}
