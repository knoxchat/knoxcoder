// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which checkpoint wrote each line of a file (CP-44, `blame.ts`).

use super::branch::lineage;
use super::file_history::{FileVersion, names, versions};
use super::{Engine, LOG, filter, lcs};
use crate::parallel;
use crate::sandbox;
use knox_types::checkpoint::{BlameRange, BlameResult};

fn lines(text: &str) -> Vec<&str> {
    match text.strip_suffix('\n').unwrap_or(text) {
        "" if text.is_empty() => Vec::new(),
        text => text.split('\n').collect(),
    }
}

/// For each line of `current` the version that wrote it. The lines before a version that cannot be read stay unknown
/// (`attributeLines`).
fn attribute(current: &[&str], versions: &[Option<Vec<&str>>]) -> Vec<Option<usize>> {
    let mut result = vec![None; current.len()];
    // The lines whose version is not known yet, with their position in the version that is looked at.
    let mut open: Vec<(usize, usize)> = (0..current.len()).map(|at| (at, at)).collect();
    let mut newer = Some(current);
    for (at, version) in versions.iter().enumerate().rev() {
        let mut origin = vec![None; newer.map_or(0, <[&str]>::len)];
        for (old, new) in version.as_ref().zip(newer).and_then(|(old, new)| lcs::matches(old, new)).unwrap_or_default() {
            origin[new] = Some(old);
        }
        open.retain_mut(|(line, position)| match origin.get(*position).copied().flatten() {
            Some(old) => {
                (result[*line], *position) = (Some(at), old);
                true
            }
            None => false,
        });
        if open.is_empty() {
            break;
        }
        newer = version.as_deref();
    }
    result
}

/// Lines in a row from the same version, as their first and last line from 1 (`collapseBlameRanges`).
fn ranges(origins: &[Option<usize>]) -> Vec<(usize, usize, Option<usize>)> {
    let mut ranges: Vec<(usize, usize, Option<usize>)> = Vec::new();
    for (at, origin) in origins.iter().enumerate() {
        match ranges.last_mut() {
            Some((_, end, last)) if last == origin => *end = at + 1,
            _ => ranges.push((at + 1, at + 1, *origin)),
        }
    }
    ranges
}

enum Text {
    Is(String),
    Missing,
    Binary,
}

impl Text {
    fn of(bytes: Vec<u8>) -> Self {
        if bytes.contains(&0) { Self::Binary } else { Self::Is(String::from_utf8_lossy(&bytes).into_owned()) }
    }
}

impl Engine {
    /// Blames the file as it is now, or as it was at a checkpoint (`blameFile`).
    ///
    /// 2.x went through the checkpoints of all branches by their time, and so blamed those that the file never saw.
    pub fn blame(&self, path: &str, at: Option<&str>) -> anyhow::Result<BlameResult> {
        let path = filter::posix(path);
        let mut result = BlameResult { relative_path: path.clone(), at_checkpoint_id: at.map(String::from), ..BlameResult::default() };
        if sandbox::is_unsafe(&path) {
            return Ok(result);
        }
        let history = self.history();
        let line = |id: &str| lineage(&history, id).unwrap_or_default().into_iter().cloned().collect::<Vec<_>>();
        let mut checkpoints = self.head().map(|head| line(&head)).unwrap_or_default();
        if let Some(at) = at.filter(|at| !checkpoints.iter().any(|checkpoint| checkpoint.id == *at)) {
            checkpoints = line(at);
        }
        let mut checkpoints = self.readable(&checkpoints);
        let mut names = names(&checkpoints, &path);

        let text = match at {
            Some(at) => {
                let end = checkpoints.iter().position(|checkpoint| checkpoint.info.id == at).map_or(0, |position| position + 1);
                checkpoints.truncate(end);
                names.truncate(end + 1);
                // `path` can be the name of now, or the one that the file had then.
                let tree = self.state_at(at)?.unwrap_or_default();
                if !names.last().is_some_and(|name| tree.contains_key(name)) {
                    names = super::file_history::names(&checkpoints, &path);
                }
                match names.last().and_then(|name| tree.get(name)) {
                    Some(file) => Text::of(file.bytes(&self.store, self.read_key()?.as_ref())?),
                    None => Text::Missing,
                }
            }
            None => self.live(&path)?.map_or(Text::Missing, Text::of),
        };
        let text = match text {
            Text::Is(text) => text,
            unsupported => {
                result.unsupported = Some(if matches!(unsupported, Text::Binary) { "binary" } else { "missing" }.into());
                return Ok(result);
            }
        };

        let versions: Vec<FileVersion> = versions(&checkpoints, &names).into_iter().filter(|version| version.file.is_some()).collect();
        let key = self.read_key()?;
        let texts = parallel::map(&versions, |version| {
            let text = version.file.as_ref()?.bytes(&self.store, key.as_ref());
            match text
                .inspect_err(|error| LOG.warn(format!("Blame knows no contents of {} at {}: {error:#}", version.path, version.checkpoint_id)))
                .map(Text::of)
            {
                Ok(Text::Is(text)) => Some(text),
                _ => None,
            }
        });
        let texts: Vec<Option<Vec<&str>>> = texts.iter().map(|text| text.as_deref().map(lines)).collect();
        let range = |(start, end, origin): (usize, usize, Option<usize>)| {
            let version = origin.map(|origin| &versions[origin]);
            BlameRange {
                start_line: u32::try_from(start).unwrap_or(u32::MAX),
                end_line: u32::try_from(end).unwrap_or(u32::MAX),
                checkpoint_id: version.map(|version| version.checkpoint_id.clone()),
                label: version.and_then(|version| version.label.clone()),
                description: version.map(|version| version.description.clone()),
                origin_path: version.map(|version| version.path.clone()),
            }
        };
        result.ranges = ranges(&attribute(&lines(&text), &texts)).into_iter().map(range).collect();
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Workspace, fixture};
    use std::fs;

    #[test]
    fn lines_have_the_origin_that_2_x_gives_them() {
        // One letter for each line.
        let letters = |text: &str| text.chars().map(String::from).collect::<Vec<_>>();
        for case in fixture("lines-2x.json")["blames"].as_array().unwrap() {
            let current = letters(case["current"].as_str().unwrap());
            let versions: Vec<Option<Vec<String>>> = case["versions"].as_array().unwrap().iter().map(|text| text.as_str().map(letters)).collect();
            let versions: Vec<Option<Vec<&str>>> =
                versions.iter().map(|lines| lines.as_ref().map(|lines| lines.iter().map(String::as_str).collect())).collect();
            let origins = attribute(&current.iter().map(String::as_str).collect::<Vec<_>>(), &versions);
            let ranges = ranges(&origins).into_iter().map(|(start, end, origin)| serde_json::json!([start, end, origin.map(|at| format!("cp_{at}"))]));
            assert_eq!(serde_json::Value::from_iter(ranges), case["ranges"], "{case}");
        }
    }

    /// First line, last line, checkpoint and path of each range.
    fn blame(ws: &Workspace, path: &str, at: Option<&str>) -> Vec<(u32, u32, Option<String>, Option<String>)> {
        let result = ws.engine.blame(path, at).unwrap();
        assert_eq!(result.unsupported, None);
        result.ranges.into_iter().map(|range| (range.start_line, range.end_line, range.checkpoint_id, range.origin_path)).collect()
    }

    fn row(start: u32, end: u32, id: &str, path: &str) -> (u32, u32, Option<String>, Option<String>) {
        (start, end, Some(id.into()), Some(path.into()))
    }

    #[test]
    fn lines_belong_to_the_checkpoint_that_wrote_them() {
        let ws = Workspace::new(&[("a.ts", "keep\n")]);
        let first = ws.checkpoint("first");
        ws.write("a.ts", "keep\nadded\n");
        let second = ws.checkpoint("second");
        ws.write("a.ts", "keep\nadded\nnot saved\n");
        assert_eq!(blame(&ws, "a.ts", None), [row(1, 1, &first, "a.ts"), row(2, 2, &second, "a.ts"), (3, 3, None, None)]);
        assert_eq!(blame(&ws, "a.ts", Some(&first)), [row(1, 1, &first, "a.ts")]);
        for (path, at, reason) in [("none.ts", None, "missing"), ("none.ts", Some(first.as_str()), "missing"), ("a.ts", Some("cp_x"), "missing")] {
            assert_eq!(ws.engine.blame(path, at).unwrap().unsupported.as_deref(), Some(reason));
        }
        ws.write("a.ts", "a\0b");
        assert_eq!(ws.engine.blame("a.ts", None).unwrap().unsupported.as_deref(), Some("binary"));
        assert_eq!(ws.engine.blame("../a.ts", None).unwrap().ranges, []);
    }

    #[test]
    fn lines_keep_their_checkpoint_after_a_rename() {
        let ws = Workspace::new(&[("a.ts", "hello\nworld\n")]);
        let first = ws.checkpoint("created a.ts");
        ws.remove("a.ts");
        ws.write("b.ts", "hello\nworld\nnew\n");
        let second = ws.checkpoint("renamed");
        assert_eq!(blame(&ws, "b.ts", None), [row(1, 2, &first, "a.ts"), row(3, 3, &second, "b.ts")]);
        // At the first checkpoint, under the name of now and under that of then.
        assert_eq!(blame(&ws, "b.ts", Some(&first)), [row(1, 2, &first, "a.ts")]);
        assert_eq!(blame(&ws, "a.ts", Some(&first)), [row(1, 2, &first, "a.ts")]);
    }

    #[test]
    fn a_version_without_its_blob_is_not_blamed() {
        let ws = Workspace::new(&[("a.ts", "keep\n")]);
        let first = ws.checkpoint("first");
        fs::remove_dir_all(ws.engine.store.join("objects")).unwrap();
        ws.write("a.ts", "keep\nadded\n");
        let second = ws.checkpoint("second");
        assert_eq!(blame(&ws, "a.ts", None), [row(1, 2, &second, "a.ts")]);
        assert_ne!(first, second);
    }

    #[test]
    fn another_branch_is_not_blamed() {
        let ws = Workspace::new(&[("a.ts", "one\n")]);
        let first = ws.checkpoint("first");
        let main = ws.engine.main_branch().unwrap();
        ws.engine.create_branch("feature", &first, "").unwrap();
        ws.write("a.ts", "one\ntwo\n");
        ws.checkpoint("on the feature");
        assert!(ws.engine.switch_branch(&main.id, None).unwrap().success());
        ws.write("a.ts", "one\ntwo\n");
        let second = ws.checkpoint("on main");
        assert_eq!(blame(&ws, "a.ts", None), [row(1, 1, &first, "a.ts"), row(2, 2, &second, "a.ts")]);
    }
}
