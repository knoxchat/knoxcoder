// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! KN-351: undo and redo of single tools of the agent (`mutatingToolUndo.ts`, `fileSnapshots.ts`, `operationHistory.ts` and
//! `CommandHistoryService.ts` of `src/host/agent`).
//!
//! The files are kept in memory with their bytes, apart from the checkpoints, and only for this window.

use super::CheckpointManager;
use crate::TEXTS;
use crate::engine::LOG;
use crate::events::Event;
use crate::host::{Choice, Level, Question};
use crate::model::ChangeType;
use crate::store::atomic;
use anyhow::Context;
use chrono::{Local, TimeZone};
use indexmap::IndexSet;
use knox_util::{clock, crypto, js, paths, tool_path, uri};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::task::spawn_blocking;

const KEPT: usize = 100;

const PATCH: &str = "builtin_apply_patch";
const TESTS: &str = "builtin_generate_tests";
const TOOLS: [&str; 7] = ["builtin_create_new_file", "builtin_edit_file", "builtin_write_file", "builtin_delete_file", PATCH, "composite_smart_edit", TESTS];

/// A file at one moment.
#[derive(Clone, Debug)]
struct Content {
    bytes: Vec<u8>,
    permissions: Permissions,
}

/// `None` is a file that was not there.
type State = Option<Content>;

fn same(a: &State, b: &State) -> bool {
    a.as_ref().map(|content| &content.bytes) == b.as_ref().map(|content| &content.bytes)
}

fn size(state: &State) -> usize {
    state.as_ref().map_or(0, |content| content.bytes.len())
}

#[derive(Clone, Debug)]
struct Change {
    path: PathBuf,
    before: State,
    after: State,
}

/// What a tool did to files.
#[derive(Clone, Debug)]
struct Operation {
    id: String,
    description: String,
    timestamp: i64,
    tool: String,
    /// The path as the tool got it.
    path: String,
    args: Option<Map<String, Value>>,
    changes: Vec<Change>,
}

impl Operation {
    /// How the first file changed, as the list shows it.
    fn detail(&self) -> String {
        let Some(change) = self.changes.first() else { return TEXTS.t("history.changeNone") };
        let (before, after) = (size(&change.before), size(&change.after));
        match (&change.before, &change.after) {
            (None, None) => TEXTS.t("history.changeNone"),
            (None, Some(_)) => TEXTS.t_with("history.changeCreated", &[("bytes", &after)]),
            (Some(_), None) => TEXTS.t_with("history.changeDeleted", &[("bytes", &before)]),
            (Some(_), Some(_)) => TEXTS.t_with("history.changeModified", &[("before", &before), ("after", &after)]),
        }
    }

    fn inspect(&self) -> Value {
        let first = self.changes.first();
        let state = |get: fn(&Change) -> &State| first.and_then(|change| get(change).as_ref()).map(|content| content.bytes.len());
        let (before, after) = (state(|change| &change.before), state(|change| &change.after));
        json!({
            "id": self.id,
            "description": self.description,
            "timestamp": self.timestamp,
            "toolName": self.tool,
            "filePath": self.path,
            "args": self.args,
            "beforeExisted": before.is_some(),
            "afterExisted": after.is_some(),
            "beforeBytes": before.unwrap_or(0),
            "afterBytes": after.unwrap_or(0),
        })
    }
}

/// The files that a tool is about to change, as the tool names them, with what is in them.
type Pending = Vec<(String, PathBuf, State)>;

#[derive(Default)]
struct Stacks {
    pending: HashMap<String, Pending>,
    done: VecDeque<Operation>,
    undone: Vec<Operation>,
}

#[derive(Default)]
pub(super) struct ToolUndo {
    stacks: Mutex<Stacks>,
    /// Held during an undo or a redo, so that two of them do not write the same file at once.
    turn: tokio::sync::Mutex<()>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Direction {
    Undo,
    Redo,
}

/// Models give the arguments as an object or as its JSON text.
fn arguments(args: &Value) -> Option<Map<String, Value>> {
    match args {
        Value::Object(args) => Some(args.clone()),
        Value::String(text) => serde_json::from_str(text).ok(),
        _ => None,
    }
}

/// The files that a tool changes; none for a tool that changes nothing.
fn changed_paths(tool: &str, args: &Map<String, Value>) -> Vec<String> {
    let text = |key: &&str| args.get(*key).and_then(Value::as_str);
    if !TOOLS.contains(&tool) {
        return Vec::new();
    }
    if tool == PATCH {
        return ["patch", "diff"].iter().find_map(text).map(patch_paths).unwrap_or_default();
    }
    // The source file of generated tests stays as it is.
    let keys: &[&str] = if tool == TESTS { &["outputPath", "output_path", "test_file_path"] } else { &["target_file", "filepath", "file_path", "path"] };
    // The tools clean the paths of the model too. 2.x did not here, and then had nothing to undo.
    let path = keys.iter().filter_map(text).find(|path| !js::trim(path).is_empty()).map(tool_path::sanitize);
    path.into_iter().collect()
}

/// The files of a patch, or none when it is not valid (`extractPatchFilePaths`). `knox_tools` parses patches to apply them,
/// but this crate is below it.
fn patch_paths(patch: &str) -> Vec<String> {
    let patch = patch.strip_prefix('\u{feff}').unwrap_or(patch).replace("\r\n", "\n");
    let mut text = js::trim(&patch);
    let fenced = ["```patch", "```diff", "```"].iter().find_map(|fence| text.strip_prefix(fence)?.trim_start_matches([' ', '\t']).strip_prefix('\n'));
    if let Some(inner) = fenced.and_then(|inner| inner.strip_suffix("\n```")) {
        text = js::trim(inner);
    }
    let text = text.strip_prefix("*** Begin Patch").unwrap_or(text).trim_start();
    let has_line = |starts: &[&str]| text.lines().any(|line| starts.iter().any(|start| line.starts_with(start)));
    let is_unified = has_line(&["diff --git "]) || (has_line(&["@@"]) && has_line(&["--- ", "+++ "]));
    let is_ours = ["*** Update File:", "*** Add File:", "*** Delete File:"].iter().any(|header| text.contains(header));
    let paths = if is_unified && !is_ours { unified_paths(text) } else { headed_paths(text) };
    paths.unwrap_or_default().into_iter().collect()
}

fn headed_paths(text: &str) -> Option<IndexSet<String>> {
    #[derive(PartialEq)]
    enum Part {
        Outside,
        Add,
        Delete,
        /// Only the next line can name the new path.
        UpdateHeader,
        Update,
    }
    let mut paths = IndexSet::new();
    let mut part = Part::Outside;
    let mut add = |raw: &str| {
        let path = tool_path::sanitize(raw);
        (!path.is_empty()).then(|| paths.insert(path))
    };
    for line in text.split('\n') {
        let headers = [("*** Add File:", Part::Add), ("*** Update File:", Part::UpdateHeader), ("*** Delete File:", Part::Delete)];
        if let Some((raw, next)) = headers.into_iter().find_map(|(header, next)| Some((line.strip_prefix(header)?, next))) {
            add(raw)?;
            part = next;
        } else if let Some(raw) = line.strip_prefix("*** Move to:").filter(|_| part == Part::UpdateHeader) {
            add(raw)?;
            part = Part::Update;
        } else if line.trim() == "*** End Patch" {
            part = Part::Outside;
        } else if line == "*** Begin Patch" || (part == Part::Outside && !js::trim(line).is_empty()) {
            return None;
        } else if part == Part::Add && line.starts_with('-') && !line.starts_with("--- ") {
            return None;
        } else if part == Part::UpdateHeader {
            part = Part::Update;
        }
    }
    Some(paths)
}

fn unified_paths(text: &str) -> Option<IndexSet<String>> {
    // `None` is `/dev/null`.
    let clean = |raw: &str| {
        let path = js::trim(raw).split('\t').next().unwrap_or_default();
        let quoted = ['"', '\''].iter().find_map(|quote| path.strip_prefix(*quote)?.strip_suffix(*quote));
        let path = quoted.unwrap_or(path);
        let path = path.strip_prefix("a/").or_else(|| path.strip_prefix("b/")).unwrap_or(path);
        (path != "/dev/null" && path != "dev/null").then(|| tool_path::sanitize(path))
    };
    let mut paths = IndexSet::new();
    let (mut old, mut has_file, mut in_hunk) = (None, false, false);
    for line in text.split('\n') {
        if let Some(raw) = line.strip_prefix("--- ") {
            (old, has_file, in_hunk) = (clean(raw), false, false);
        } else if line.starts_with("diff --git ") {
            in_hunk = false;
        } else if line.starts_with("@@") {
            if !has_file {
                return None;
            }
            in_hunk = true;
        } else if let Some(raw) = line.strip_prefix("+++ ").filter(|_| !in_hunk) {
            paths.extend(clean(raw).or_else(|| old.take()));
            has_file = true;
        }
    }
    Some(paths)
}

/// 2.x took a file that it could not read for a missing one, and an undo would have deleted it.
fn read(path: &Path) -> anyhow::Result<State> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    let permissions = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?.permissions();
    Ok(Some(Content { bytes, permissions }))
}

fn write(path: &Path, state: &State) -> anyhow::Result<()> {
    let Some(content) = state else {
        return match fs::remove_file(path) {
            Err(error) if error.kind() != ErrorKind::NotFound => Err(error).with_context(|| format!("cannot delete {}", path.display())),
            _ => Ok(()),
        };
    };
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).with_context(|| format!("cannot create {}", folder.display()))?;
    }
    // A link stays a link.
    let path = paths::real(path).unwrap_or_else(|_| path.into());
    atomic::write(&path, &content.bytes).with_context(|| format!("cannot write {}", path.display()))?;
    fs::set_permissions(&path, content.permissions.clone()).with_context(|| format!("cannot set the permissions of {}", path.display()))
}

/// Writes all files or none.
fn write_all(files: &[(PathBuf, State)]) -> anyhow::Result<()> {
    let mut done: Vec<(&Path, State)> = Vec::new();
    for (path, state) in files {
        let written = read(path).and_then(|before| {
            done.push((path, before));
            write(path, state)
        });
        if let Err(error) = written {
            for (path, before) in done.iter().rev() {
                if let Err(error) = write(path, before) {
                    LOG.error(format!("Cannot put {} back: {error:#}", path.display()));
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

impl ToolUndo {
    fn stacks(&self) -> MutexGuard<'_, Stacks> {
        self.stacks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record(&self, operation: Operation) {
        let mut stacks = self.stacks();
        stacks.undone.clear();
        stacks.done.push_back(operation);
        if stacks.done.len() > KEPT {
            stacks.done.pop_front();
        }
    }
}

impl CheckpointManager {
    /// The place of a file that a tool names. A relative path is one of the first folder that has the file, as for the tools.
    fn tool_file(&self, path: &str) -> PathBuf {
        if path.starts_with("file://") {
            return uri::to_path(path);
        }
        let folders = self.shared.host.workspace_folders();
        let below = |folder: &String| Path::new(folder).join(path);
        let found = folders.iter().map(below).find(|file| file.exists());
        found.or_else(|| folders.first().map(below)).unwrap_or_else(|| path.into())
    }

    /// Keeps the files that a tool is about to change. The id is for [`Self::record_tool`]; `None` when there is nothing that
    /// could be undone later.
    pub async fn capture_tool(&self, tool: &str, args: &Value) -> anyhow::Result<Option<String>> {
        let paths = arguments(args).map(|args| changed_paths(tool, &args)).unwrap_or_default();
        self.capture_files(paths).await
    }

    /// Keeps files that a command is about to change, such as a rename of a symbol.
    pub async fn capture_files(&self, paths: Vec<String>) -> anyhow::Result<Option<String>> {
        if paths.is_empty() {
            return Ok(None);
        }
        let files: Vec<(String, PathBuf)> = paths.into_iter().map(|path| (path.clone(), self.tool_file(&path))).collect();
        let read = move || files.into_iter().map(|(name, path)| read(&path).map(|state| (name, path, state))).collect::<anyhow::Result<Pending>>();
        let pending = spawn_blocking(read).await??;
        let id = format!("before-{}-{}", clock::now_ms(), crypto::uuid());
        self.tool_undo.stacks().pending.insert(id.clone(), pending);
        Ok(Some(id))
    }

    /// The tool is done: what it changed can be undone. With `commit` false the tool failed, and its files are only
    /// forgotten.
    pub async fn record_tool(&self, tool: &str, args: &Value, before_id: Option<&str>, commit: bool) -> anyhow::Result<()> {
        let Some(id) = before_id else { return Ok(()) };
        if !commit {
            self.tool_undo.stacks().pending.remove(id);
            return Ok(());
        }
        self.record_files(id, None, tool, arguments(args)).await
    }

    /// As [`Self::record_tool`] for files of [`Self::capture_files`]. Without a description it names the tool and the files.
    pub async fn record_files(&self, before_id: &str, description: Option<String>, tool: &str, args: Option<Map<String, Value>>) -> anyhow::Result<()> {
        let Some(pending) = self.tool_undo.stacks().pending.remove(before_id) else { return Ok(()) };
        let names: Vec<String> = pending.iter().map(|(name, ..)| name.clone()).collect();
        let read = move || {
            let change = |(_, path, before): (String, PathBuf, State)| read(&path).map(|after| Change { path, before, after });
            pending.into_iter().map(change).collect::<anyhow::Result<Vec<Change>>>()
        };
        let mut changes = spawn_blocking(read).await??;
        changes.retain(|change| !same(&change.before, &change.after));
        if changes.is_empty() {
            return Ok(());
        }
        self.tool_undo.record(Operation {
            id: format!("tool-call-{}", crypto::uuid()),
            description: description.unwrap_or_else(|| format!("{tool}: {}", names.join(", "))),
            timestamp: clock::now_ms(),
            tool: tool.into(),
            path: names.into_iter().next().unwrap_or_default(),
            args,
            changes,
        });
        self.shared.events.fire(&Event::ToolHistory);
        Ok(())
    }

    /// The editor changed a file once more after the tool, for example with the fixes of the verification. It belongs to the
    /// last operation on that file.
    pub async fn refresh_tool_file(&self, path: &str) -> anyhow::Result<()> {
        let path = self.tool_file(path);
        let file = path.clone();
        let after = spawn_blocking(move || read(&file)).await??;
        let mut stacks = self.tool_undo.stacks();
        // 2.x then redid only this file of a patch.
        if let Some(change) = stacks.done.iter_mut().rev().find_map(|operation| operation.changes.iter_mut().find(|change| change.path == path)) {
            change.after = after;
        }
        Ok(())
    }

    pub fn can_undo_tool(&self) -> bool {
        !self.tool_undo.stacks().done.is_empty()
    }

    pub fn can_redo_tool(&self) -> bool {
        !self.tool_undo.stacks().undone.is_empty()
    }

    /// Takes back what the last tool did to files (`knox.enhancedUndo`).
    pub async fn undo_tool(&self) -> bool {
        self.step_tool(Direction::Undo).await
    }

    pub async fn redo_tool(&self) -> bool {
        self.step_tool(Direction::Redo).await
    }

    async fn step_tool(&self, direction: Direction) -> bool {
        let (nothing, done, failed) = match direction {
            Direction::Undo => ("history.nothingToUndo", "history.undid", "history.failedUndo"),
            Direction::Redo => ("history.nothingToRedo", "history.redid", "history.failedRedo"),
        };
        let host = &self.shared.host;
        let _turn = self.tool_undo.turn.lock().await;
        let operation = {
            let stacks = self.tool_undo.stacks();
            if direction == Direction::Undo { stacks.done.back().cloned() } else { stacks.undone.last().cloned() }
        };
        let Some(operation) = operation else {
            host.notify(Level::Info, &TEXTS.t(nothing));
            return false;
        };
        match self.apply_tool(&operation, direction).await {
            Ok(true) => {}
            Ok(false) => return false,
            Err(error) => {
                LOG.error(format!("Cannot go back or forth over {}: {error:#}", operation.description));
                host.notify(Level::Error, &TEXTS.t_with(failed, &[("message", &format!("{error:#}"))]));
                return false;
            }
        }
        {
            let mut stacks = self.tool_undo.stacks();
            // Another tool may have run meanwhile, and the history may be cleared.
            if direction == Direction::Undo {
                if let Some(index) = stacks.done.iter().rposition(|done| done.id == operation.id) {
                    let operation = stacks.done.remove(index);
                    stacks.undone.extend(operation);
                }
            } else if let Some(index) = stacks.undone.iter().rposition(|undone| undone.id == operation.id) {
                let operation = stacks.undone.remove(index);
                stacks.done.push_back(operation);
            }
        }
        self.shared.events.fire(&Event::ToolHistory);
        host.notify(Level::Info, &TEXTS.t_with(done, &[("description", &operation.description)]));
        true
    }

    /// Writes the files. False when the user wants to keep what is in them.
    async fn apply_tool(&self, operation: &Operation, direction: Direction) -> anyhow::Result<bool> {
        let changes = operation.changes.clone();
        // Backwards, so that files that belong together unwind in order.
        let steps: Vec<(PathBuf, State, State)> = match direction {
            Direction::Undo => changes.into_iter().rev().map(|change| (change.path, change.after, change.before)).collect(),
            Direction::Redo => changes.into_iter().map(|change| (change.path, change.before, change.after)).collect(),
        };
        let unsaved: Vec<PathBuf> = self.shared.host.unsaved_files().into_iter().map(PathBuf::from).collect();
        let check = move || {
            let is_changed = |(path, now, _): &(PathBuf, State, State)| anyhow::Ok(unsaved.contains(path) || !same(&read(path)?, now));
            let mut changed = Vec::new();
            for step in &steps {
                if is_changed(step)? {
                    changed.push(step.0.file_name().unwrap_or_default().to_string_lossy().into_owned());
                }
            }
            anyhow::Ok((steps, changed))
        };
        let (steps, changed) = spawn_blocking(check).await??;
        // 2.x overwrote what the user had typed after the tool.
        if !changed.is_empty() {
            let question = Question {
                text: TEXTS.t_with("history.changedSince", &[("files", &changed.join(", "))]),
                modal: true,
                buttons: vec![TEXTS.t("history.overwrite")],
            };
            if self.shared.host.ask(question).await != Some(0) {
                return Ok(false);
            }
        }
        let files: Vec<(PathBuf, State)> = steps.into_iter().map(|(path, _, state)| (path, state)).collect();
        let gone: Vec<(PathBuf, bool)> = files.iter().map(|(path, state)| (path.clone(), state.is_none())).collect();
        spawn_blocking(move || write_all(&files)).await??;
        for (path, gone) in gone {
            self.file_changed(&path.to_string_lossy(), if gone { ChangeType::Deleted } else { ChangeType::Modified });
        }
        Ok(true)
    }

    /// Lets the user look at an operation, the newest first (`knox.showOperationHistory`). The app shows the result as JSON.
    pub async fn choose_tool_operation(&self) -> Option<Value> {
        let host = &self.shared.host;
        let mut operations: Vec<Operation> = self.tool_undo.stacks().done.iter().rev().cloned().collect();
        if operations.is_empty() {
            host.notify(Level::Info, &TEXTS.t("history.noOperations"));
            return None;
        }
        let time = |ms| Local.timestamp_millis_opt(ms).single().map(|time| time.format("%-I:%M:%S %p").to_string()).unwrap_or_default();
        let row = |(index, operation): (usize, &Operation)| Choice {
            label: format!("{}. {}", index + 1, operation.description),
            description: time(operation.timestamp),
            detail: operation.detail(),
        };
        let chosen = host.choose(&TEXTS.t("history.operationHistory"), operations.iter().enumerate().map(row).collect()).await?;
        (chosen < operations.len()).then(|| operations.swap_remove(chosen).inspect())
    }

    pub fn clear_tool_history(&self) {
        {
            let mut stacks = self.tool_undo.stacks();
            stacks.done.clear();
            stacks.undone.clear();
        }
        self.shared.events.fire(&Event::ToolHistory);
        self.shared.host.notify(Level::Info, &TEXTS.t("history.cleared"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Window, fixture};
    use knox_types::ide::WorkspaceCheckpoints;

    fn paths(tool: &str, args: Value) -> Vec<String> {
        arguments(&args).map(|args| changed_paths(tool, &args)).unwrap_or_default()
    }

    /// The cases of `fileSnapshots.test.ts`.
    #[test]
    fn tools_name_their_files() {
        let patch = "*** Begin Patch\n*** Update File: src/a.ts\n@@\n-a\n+b\n*** Add File: src/b.ts\n+c\n*** End Patch";
        for (tool, args, expected) in [
            ("composite_smart_edit", json!({ "filepath": "src/a.ts" }), &["src/a.ts"][..]),
            ("composite_smart_edit", json!({ "target_file": "a.ts" }), &["a.ts"]),
            ("composite_smart_edit", json!("{\"filepath\":\"b.ts\",\"contents\":\"x\"}"), &["b.ts"]),
            ("builtin_create_new_file", json!({ "filepath": "src/b.ts" }), &["src/b.ts"]),
            ("builtin_edit_file", json!({ "filepath": "src/c.ts", "old_string": "a", "new_string": "b" }), &["src/c.ts"]),
            ("builtin_write_file", json!({ "filepath": "src/d.ts", "contents": "x" }), &["src/d.ts"]),
            ("builtin_delete_file", json!({ "target_file": " ", "path": " `src/d.ts` " }), &["src/d.ts"]),
            (PATCH, json!({ "patch": patch }), &["src/a.ts", "src/b.ts"]),
            (PATCH, json!({ "diff": patch }), &["src/a.ts", "src/b.ts"]),
            (TESTS, json!({ "filepath": "src/a.ts", "outputPath": "src/a.test.ts" }), &["src/a.test.ts"]),
            (TESTS, json!({ "filepath": "src/a.ts" }), &[]),
            ("builtin_read_file", json!({ "filepath": "d.ts" }), &[]),
            ("web_search", json!({ "path": "d.ts" }), &[]),
            ("builtin_edit_file", Value::Null, &[]),
            ("builtin_edit_file", json!(""), &[]),
            ("builtin_edit_file", json!("not-json"), &[]),
            ("builtin_edit_file", json!(["array"]), &[]),
        ] {
            assert_eq!(paths(tool, args.clone()), expected, "{tool} {args}");
        }
    }

    #[test]
    fn patches_name_the_files_that_2x_found() {
        for case in fixture("patch-paths-2x.json").as_array().unwrap() {
            assert_eq!(json!(patch_paths(case["patch"].as_str().unwrap())), case["paths"], "{}", case["patch"]);
        }
    }

    async fn window() -> Window {
        Window::open(&["a", "b"], &[("a/x.ts", "1\n"), ("b/y.ts", "1\n")]).await
    }

    fn pending(window: &Window) -> usize {
        window.manager.tool_undo.stacks().pending.len()
    }

    /// Runs a tool that does `change`.
    async fn tool(window: &Window, name: &str, args: Value, change: impl FnOnce()) {
        let id = window.manager.capture_before(name, &args).await.unwrap();
        change();
        window.manager.record_after(name, &args, id.as_deref(), true).await.unwrap();
    }

    #[tokio::test]
    async fn only_changes_of_tools_that_worked_are_kept() {
        let window = window().await;
        let manager = &window.manager;
        for (tool, args) in [("builtin_read_file", json!({ "filepath": "x.ts" })), ("composite_smart_edit", json!({ "contents": "x" }))] {
            assert_eq!(manager.capture_before(tool, &args).await.unwrap(), None);
        }
        let args = json!({ "filepath": "new.ts" });
        for commit in [false, true] {
            let id = manager.capture_before("builtin_create_new_file", &args).await.unwrap();
            assert!(id.as_ref().is_some_and(|id| id.starts_with("before-")) && pending(&window) == 1);
            manager.record_after("builtin_create_new_file", &args, id.as_deref(), commit).await.unwrap();
            assert_eq!((pending(&window), manager.can_undo_tool()), (0, false), "the file was not made");
        }
        fs::create_dir(window.path("a/folder")).unwrap();
        assert!(manager.capture_before("builtin_write_file", &json!({ "path": "folder" })).await.is_err(), "it is not a missing file");
        assert!(!manager.undo_tool().await && !manager.redo_tool().await && manager.choose_tool_operation().await.is_none());
        assert_eq!(window.host.take_shown(), ["Nothing to undo", "Nothing to redo", "No operations in history"]);
    }

    #[tokio::test]
    async fn tools_are_undone_and_redone_one_by_one() {
        let window = window().await;
        let manager = &window.manager;
        tool(&window, "builtin_edit_file", json!({ "filepath": "x.ts" }), || window.write("a/x.ts", "2\n")).await;
        // The file is in the second folder.
        tool(&window, "builtin_edit_file", json!({ "filepath": "y.ts" }), || window.write("b/y.ts", "22\n")).await;
        let patch = json!({ "patch": "*** Update File: x.ts\n*** Move to: sub/z.ts\n@@\n-2\n+3" });
        tool(&window, PATCH, patch, || {
            fs::remove_file(window.path("a/x.ts")).unwrap();
            window.write("a/sub/z.ts", "3\n");
        })
        .await;
        let files = || [window.read("a/x.ts"), window.read("a/sub/z.ts"), window.read("b/y.ts")];
        window.host.take_shown();
        window.host.answers.lock().unwrap().push_back(1);
        let chosen = manager.choose_tool_operation().await.unwrap();
        let labels = ["1. builtin_apply_patch: x.ts, sub/z.ts", "2. builtin_edit_file: y.ts", "3. builtin_edit_file: x.ts"];
        assert_eq!(window.host.take_shown(), labels);
        assert_eq!(
            (&chosen["filePath"], &chosen["beforeExisted"], &chosen["beforeBytes"], &chosen["afterBytes"]),
            (&json!("y.ts"), &json!(true), &json!(2), &json!(3))
        );

        assert!(manager.undo_tool().await);
        assert_eq!(files(), ["2\n", "-", "22\n"]);
        assert!(manager.undo_tool().await && manager.undo_tool().await && !manager.undo_tool().await);
        assert_eq!(files(), ["1\n", "-", "1\n"]);
        assert!(manager.redo_tool().await && manager.redo_tool().await && manager.redo_tool().await && !manager.can_redo_tool());
        assert_eq!(files(), ["-", "3\n", "22\n"]);
        assert_eq!(window.host.take_shown()[4], "Redid: builtin_edit_file: x.ts");

        manager.undo_tool().await;
        tool(&window, "builtin_write_file", json!({ "filepath": "x.ts" }), || window.write("a/x.ts", "4\n")).await;
        assert!(!manager.can_redo_tool(), "a new change ends the redo");
        manager.clear_tool_history();
        assert!(!manager.can_undo_tool());
    }

    #[tokio::test]
    async fn an_undo_asks_before_it_overwrites_later_changes() {
        let window = window().await;
        let manager = &window.manager;
        tool(&window, "builtin_edit_file", json!({ "filepath": "x.ts" }), || window.write("a/x.ts", "2\n")).await;
        window.write("a/x.ts", "mine\n");
        assert!(!manager.undo_tool().await && manager.can_undo_tool());
        assert_eq!(
            (window.read("a/x.ts").as_str(), window.host.take_shown()),
            ("mine\n", vec!["x.ts changed after this operation. Overwrite the later changes?".into()])
        );
        // The verification fixed the file: that belongs to the tool.
        manager.refresh_tool_file(&window.path("a/x.ts")).await.unwrap();
        assert!(manager.undo_tool().await);
        assert_eq!(window.read("a/x.ts"), "1\n");
        window.host.unsaved.lock().unwrap().push(window.path("a/x.ts"));
        assert!(!manager.redo_tool().await);
        window.host.answers.lock().unwrap().push_back(0);
        assert!(manager.redo_tool().await);
        assert_eq!(window.read("a/x.ts"), "mine\n");
    }

    #[tokio::test]
    async fn an_undo_that_fails_changes_nothing() {
        let window = window().await;
        let manager = &window.manager;
        let patch = json!({ "patch": "*** Delete File: gone/x.ts\n*** Update File: x.ts\n@@\n-1\n+2" });
        window.write("a/gone/x.ts", "gone\n");
        tool(&window, PATCH, patch, || {
            fs::remove_dir_all(window.path("a/gone")).unwrap();
            window.write("a/x.ts", "2\n");
        })
        .await;
        // The folder cannot come back while a file has its name.
        window.write("a/gone", "a file");
        window.host.answers.lock().unwrap().push_back(0);
        assert!(!manager.undo_tool().await && manager.can_undo_tool() && !manager.can_redo_tool());
        assert_eq!(window.read("a/x.ts"), "2\n");
        assert!(window.host.take_shown().last().unwrap().starts_with("Failed to undo: "));
        fs::remove_file(window.path("a/gone")).unwrap();
        assert!(manager.undo_tool().await);
        assert_eq!((window.read("a/x.ts"), window.read("a/gone/x.ts")), ("1\n".into(), "gone\n".into()));
    }

    #[tokio::test]
    async fn the_oldest_operation_goes_first() {
        let window = window().await;
        for number in 0..=KEPT {
            tool(&window, "builtin_write_file", json!({ "filepath": "x.ts" }), || window.write("a/x.ts", &format!("{number}"))).await;
        }
        let stacks = window.manager.tool_undo.stacks();
        assert_eq!((stacks.done.len(), stacks.done[0].changes[0].after.as_ref().unwrap().bytes.as_slice()), (KEPT, &b"1"[..]));
    }
}
