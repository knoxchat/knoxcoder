// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files a child worked on (K-065), with the lines it wrote. The parent reads their names instead of what is in them.

use knox_config::policy::parse_tool_args;
use knox_config::tool_names;
use knox_util::js;
use serde_json::{Map, Value};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileStat {
    /// Read, or changed in a way that is not known.
    Touched,
    Edited {
        added: usize,
        removed: usize,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Touched(HashMap<String, FileStat>);

type Args = Map<String, Value>;

fn first<'a>(args: &'a Args, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|key| args.get(*key).filter(|value| !value.is_null()))
}

fn lines(text: Option<&Value>) -> usize {
    text.and_then(Value::as_str).filter(|text| !text.is_empty()).map_or(0, |text| text.split('\n').count())
}

const OLD_TEXT: [&str; 5] = ["old_string", "oldString", "old_str", "search", "oldText"];
const NEW_TEXT: [&str; 7] = ["new_string", "newString", "new_str", "replace", "newText", "content", "contents"];

/// Lines added and removed by the edits of a call; `None`: it has none.
fn edits(args: &Args) -> Option<(usize, usize)> {
    let listed = args.get("edits").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object).map(|edit| (edit, &NEW_TEXT[..5]));
    let pairs = listed.chain([(args, &NEW_TEXT[..])]).filter_map(|(edit, new)| {
        let old = first(edit, &OLD_TEXT).filter(|old| old.is_string())?;
        Some((lines(first(edit, new)), lines(Some(old))))
    });
    pairs.reduce(|(added, removed), (more_added, more_removed)| (added + more_added, removed + more_removed))
}

/// The files of a patch, each with its lines.
fn patched(patch: &str) -> impl Iterator<Item = (String, usize, usize)> + '_ {
    re!(r"(?m)^\*\*\* (?:Update|Add|Delete) File:\s*").split(patch).filter_map(|part| {
        let (file, body) = part.split_once('\n').unwrap_or((part, ""));
        let file = js::trim(file);
        if file.is_empty() || file.starts_with("***") {
            return None;
        }
        let changed = body.split('\n').filter(|line| !["+++", "---", "***"].iter().any(|mark| line.starts_with(mark)));
        let count = |sign: char| changed.clone().filter(|line| line.starts_with(sign)).count();
        Some((file.to_string(), count('+'), count('-')))
    })
}

impl Touched {
    fn touch(&mut self, file: String) {
        self.0.entry(file).or_insert(FileStat::Touched);
    }

    fn edit(&mut self, file: String, added: usize, removed: usize) {
        let stat = self.0.entry(file).or_insert(FileStat::Touched);
        *stat = match *stat {
            FileStat::Touched => FileStat::Edited { added, removed },
            FileStat::Edited { added: before, removed: removed_before } => FileStat::Edited { added: before + added, removed: removed_before + removed },
        };
    }

    /// Notes the file of a call, and the lines when it writes (`recordSubagentFileOp`).
    pub fn record(&mut self, tool_name: &str, args: &Value) {
        let Some(args) = parse_tool_args(Some(args)) else { return };
        if tool_name == tool_names::APPLY_PATCH
            && let Some(patch) = args.get("patch").and_then(Value::as_str)
        {
            for (file, added, removed) in patched(patch) {
                self.edit(file, added, removed);
            }
            return;
        }
        let path = ["filepath", "path", "file_path", "directory_path", "target_directory"];
        let Some(file) = path.iter().find_map(|key| args.get(*key)?.as_str().map(js::trim).filter(|path| !path.is_empty())) else { return };
        let file = file.to_string();
        let change = match tool_name {
            tool_names::WRITE_FILE | tool_names::CREATE_NEW_FILE => {
                let text = ["contents", "content"].iter().find_map(|key| args.get(*key).filter(|text| text.is_string()));
                Some((lines(text), 0))
            }
            tool_names::EDIT_FILE => edits(&args),
            _ => None,
        };
        match change {
            Some((added, removed)) => self.edit(file, added, removed),
            None => self.touch(file),
        }
    }

    /// By name. A child that only reads has written nothing, whatever it tried.
    pub fn list(&self, is_readonly: bool) -> Vec<(String, FileStat)> {
        let stat = |stat: FileStat| if is_readonly { FileStat::Touched } else { stat };
        let mut files: Vec<_> = self.0.iter().map(|(file, change)| (file.clone(), stat(*change))).collect();
        files.sort_by(|(a, _), (b, _)| js::compare(a, b));
        files
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Calls and the files that 2.x finds in them.
    #[test]
    fn files_are_counted_as_before() {
        let rows: Vec<(Vec<(String, Value)>, Vec<(String, Value)>)> = serde_json::from_str(include_str!("../../fixtures/touched.json")).unwrap();
        for (calls, expected) in rows {
            let mut touched = Touched::default();
            calls.iter().for_each(|(tool, args)| touched.record(tool, args));
            let files = touched.list(false).into_iter().map(|(file, stat)| {
                let stat = match stat {
                    FileStat::Touched => json!("touched"),
                    FileStat::Edited { added, removed } => json!({"added": added, "removed": removed}),
                };
                (file, stat)
            });
            assert_eq!(files.collect::<Vec<_>>(), expected, "{calls:?}");
        }
    }

    #[test]
    fn a_child_that_reads_has_no_lines() {
        let mut touched = Touched::default();
        touched.record("builtin_write_file", &json!(r#"{"filepath": "a", "contents": "1\n2"}"#));
        assert_eq!(touched.list(false), [("a".to_string(), FileStat::Edited { added: 2, removed: 0 })], "arguments may come as text");
        assert_eq!(touched.list(true), [("a".to_string(), FileStat::Touched)]);
    }
}
