// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a restore would do, without doing it (`restorePreview.ts`).

use super::{Engine, LOG};
use crate::model::{LandingFileState, SkippedFile};
use crate::store::encoding::Encoding;
use crate::{parallel, sandbox};
use knox_types::checkpoint::{RestorePreview, RestorePreviewFile, SkippedFile as Skipped};
use knox_util::{crypto, js};
use std::collections::{HashMap, HashSet};
use std::fs;

/// Lines that come and go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LineDelta {
    pub additions: u32,
    pub deletions: u32,
    pub hunks: u32,
}

impl LineDelta {
    pub const BINARY: Self = Self { additions: 0, deletions: 0, hunks: 1 };
}

fn lines(text: &str) -> Vec<&str> {
    if text.is_empty() { Vec::new() } else { text.split('\n').collect() }
}

/// Counts lines by their text and not by their order, which is enough for a summary (`countLineDelta`).
pub fn line_delta(from: &str, to: &str) -> LineDelta {
    if from == to {
        return LineDelta::default();
    }
    let (from, to) = (lines(from), lines(to));
    let mut left: HashMap<&str, usize> = HashMap::new();
    for line in &from {
        *left.entry(*line).or_default() += 1;
    }
    let mut common = 0;
    for line in &to {
        if let Some(count) = left.get_mut(line).filter(|count| **count > 0) {
            *count -= 1;
            common += 1;
        }
    }
    let (additions, deletions) = (to.len() - common, from.len() - common);
    let (mut hunks, mut in_hunk) = (0, false);
    for at in 0..from.len().max(to.len()) {
        let changed = from.get(at) != to.get(at);
        hunks += u32::from(changed && !in_hunk);
        in_hunk = changed;
    }
    LineDelta { additions: additions as u32, deletions: deletions as u32, hunks: hunks.max(u32::from(additions + deletions > 0)) }
}

fn file(path: &str, action: &str, delta: LineDelta) -> RestorePreviewFile {
    RestorePreviewFile { relative_path: path.into(), action: action.into(), additions: delta.additions, deletions: delta.deletions, hunk_count: delta.hunks }
}

impl Engine {
    /// Whether a restore of the checkpoint would change nothing.
    pub fn is_at(&self, id: &str) -> bool {
        match self.preview_restore(id) {
            Ok(preview) => preview.is_some_and(|preview| preview.write_paths.is_empty() && preview.extra_paths.is_empty()),
            Err(error) => {
                LOG.warn(format!("Cannot preview the restore of {id}: {error:#}"));
                false
            }
        }
    }

    /// The files that a restore would write or delete. `None` when there is no such checkpoint.
    pub fn preview_restore(&self, id: &str) -> anyhow::Result<Option<RestorePreview>> {
        let Some(info) = self.find(id) else { return Ok(None) };
        let Some(mut tree) = self.state_at(id)? else { return Ok(None) };
        let manifest = self.load(id).ok();
        let skipped: Vec<SkippedFile> = manifest.as_ref().map_or(info.skipped_files, |manifest| manifest.info.skipped_files.clone()).unwrap_or_default();
        for file in &skipped {
            tree.shift_remove(&file.path);
        }
        let inventory = manifest.as_ref().and_then(|manifest| manifest.file_inventory.clone()).unwrap_or_else(|| tree.keys().cloned().collect());
        let mut keep: HashSet<String> = inventory.into_iter().chain(skipped.iter().map(|file| file.path.clone())).collect();

        let key = self.read_key()?;
        let entries: Vec<_> = tree.iter().collect();
        let changed = parallel::map(&entries, |(path, state)| {
            let Ok(full) = sandbox::resolve(self.root_path(), path) else { return Ok(None) };
            let current = fs::read(full).ok();
            if current.as_ref().is_some_and(|bytes| state.is(bytes)) {
                return Ok(None);
            }
            let encoding = state.encoding();
            let delta = if encoding.is_binary() {
                LineDelta::BINARY
            } else {
                let text = |bytes: &[u8]| encoding.decode(bytes);
                line_delta(&current.as_deref().map(text).unwrap_or_default(), &text(&state.bytes(&self.store, key.as_ref())?))
            };
            anyhow::Ok(Some(file(path, if current.is_some() { "overwrite" } else { "create" }, delta)))
        });
        let mut files = changed.into_iter().filter_map(Result::transpose).collect::<anyhow::Result<Vec<_>>>()?;

        // ORG-181: a landing checkpoint also puts back paths that a scan never sees.
        let mut listed: HashSet<String> = files.iter().map(|file| file.relative_path.clone()).collect();
        for LandingFileState { path, hash, absent, .. } in manifest.and_then(|manifest| manifest.landing_files).unwrap_or_default() {
            let Ok(full) = sandbox::resolve(self.root_path(), &path) else { continue };
            if listed.contains(&path) {
                continue;
            }
            if !absent {
                keep.insert(path.clone());
            }
            let current = fs::read(full).ok();
            let action = match &current {
                None if absent => continue,
                Some(bytes) if !absent && hash == Some(crypto::sha256_hex(bytes)) => continue,
                _ if absent => "delete",
                None => "create",
                Some(_) => "overwrite",
            };
            files.push(file(&path, action, LineDelta::BINARY));
            listed.insert(path);
        }

        let extra = self.scan()?.inventory().into_iter().filter(|path| !keep.contains(path) && !tree.contains_key(path) && !listed.contains(path));
        let extra: Vec<String> = extra.collect();
        let deleted = parallel::map(&extra, |path| {
            let bytes = fs::read(sandbox::resolve(self.root_path(), path).ok()?).ok()?;
            Some(file(path, "delete", line_delta(&Encoding::Utf8.decode(&bytes), "")))
        });
        files.extend(deleted.into_iter().flatten());
        files.sort_by(|a, b| js::locale_compare(&a.relative_path, &b.relative_path));

        let count = |action: &str| files.iter().filter(|file| file.action == action).count() as u32;
        let paths = |deleted: bool| files.iter().filter(|file| (file.action == "delete") == deleted).map(|file| file.relative_path.clone()).collect();
        Ok(Some(RestorePreview {
            checkpoint_id: id.into(),
            description: info.description,
            modified: count("overwrite"),
            added: count("create"),
            deleted: count("delete"),
            write_paths: paths(false),
            extra_paths: paths(true),
            files,
            skipped_files: skipped.into_iter().map(|file| Skipped { path: file.path, reason: file.reason.as_str().into() }).collect(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_counted_by_their_text() {
        for (from, to, additions, deletions, hunks) in [
            ("a\nb\n", "a\nb\n", 0, 0, 0),
            ("", "a\nb", 2, 0, 1),
            ("a\nb", "", 0, 2, 1),
            ("one\ntwo\nthree\n", "one\nTWO\nthree\n", 1, 1, 1),
            ("a\nb\nc\nd\ne", "x\nb\nc\nd\ny", 2, 2, 2),
            ("a\nb", "b\na", 0, 0, 1),
        ] {
            assert_eq!(line_delta(from, to), LineDelta { additions, deletions, hunks }, "{from:?} {to:?}");
        }
    }
}
