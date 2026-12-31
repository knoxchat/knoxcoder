// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The commands of the checkpoints for one file (`fileHistoryCommands.ts`, and those of `BlameDecorator.ts` and
//! `InlineDiffDecorator.ts`).

use super::{Arguments, checkpoints::checkpoint_id};
use crate::Window;
use crate::checkpoints::Against;
use crate::editor::{Pick, PickItem};
use crate::language::text_of_uri;
use anyhow::Result;
use knox_checkpoints::engine::file_history::FileVersion;
use knox_checkpoints::engine::format;
use knox_checkpoints::model::Checkpoint;
use knox_checkpoints::{TEXTS, sandbox};
use knox_types::ToastType;
use knox_types::protocol::events::UiEvent;
use knox_util::{js, uri};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const NONE: Result<Value> = Ok(Value::Null);

/// The URI in an argument: of a menu, of a lens as text, or in an object with it.
fn uri_of(arg: &Value) -> Option<String> {
    match arg {
        Value::String(uri) => Some(uri.clone()),
        Value::Array(uris) => uris.first().filter(|uri| !uri.is_array()).and_then(uri_of),
        Value::Object(fields) if fields.contains_key("scheme") => Some(text_of_uri(arg)),
        Value::Object(fields) => ["uri", "resourceUri"].into_iter().filter_map(|key| fields.get(key)).find(|uri| uri["scheme"].is_string()).map(text_of_uri),
        _ => None,
    }
}

/// A row for a version of the file that is `path` now.
fn row(version: &FileVersion, path: &str) -> PickItem {
    let id = js::truncate(&version.checkpoint_id, 8);
    let hash = version.file.as_ref().and_then(|file| Some(js::truncate(file.hash.as_ref()?, 8))).unwrap_or_default();
    let (label, detail) = match &version.file {
        None => (format!("$(trash) {}", TEXTS.t("checkpoint.fileHistory.deletedLabel")), TEXTS.t_with("checkpoint.fileHistory.deletedDetail", &[("id", &id)])),
        Some(_) if version.path != path => (
            format!("$(history) {}", version.description),
            TEXTS.t_with("checkpoint.fileHistory.followedDetail", &[("id", &id), ("hash", &hash), ("path", &version.path)]),
        ),
        Some(_) => (format!("$(history) {}", version.description), TEXTS.t_with("checkpoint.fileHistory.versionDetail", &[("id", &id), ("hash", &hash)])),
    };
    PickItem::new(label).description(format::local(version.created)).detail(detail)
}

pub(super) async fn file_history(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let manager = &window.checkpoints.manager;
    if !manager.is_ready() {
        return window.say(ToastType::Error, "checkpoint.systemNotInit", &[]).await;
    }
    let uri = match args.first().and_then(uri_of) {
        Some(uri) => Some(uri),
        None => window.editor.selection().await?.map(|selection| selection.uri),
    };
    let Some(uri) = uri else { return window.inform("checkpoint.fileHistory.noFile").await };
    if !uri.starts_with("file:") {
        return window.inform("checkpoint.fileHistory.notOnDisk").await;
    }
    let file = uri::to_path(&uri);
    match tokio::fs::metadata(&file).await {
        Err(_) => return window.say(ToastType::Error, "checkpoint.fileHistory.missingFile", &[]).await,
        Ok(found) if found.is_dir() => return window.inform("checkpoint.fileHistory.notAFile").await,
        Ok(_) => {}
    }
    let Some((folder, path)) = window.checkpoints.locate(&file) else {
        return window.say(ToastType::Error, "checkpoint.fileHistory.outsideWorkspace", &[]).await;
    };
    if sandbox::resolve(Path::new(&folder.engine.root), &path).is_err() {
        return window.say(ToastType::Error, "checkpoint.fileHistory.unsafePath", &[]).await;
    }
    manager.activate(&folder.engine.root);
    let wanted = path.clone();
    let mut versions = folder.read(move |engine| engine.file_history(&wanted, true)).await?;
    versions.reverse();
    if versions.is_empty() {
        return window.say(ToastType::Info, "checkpoint.fileHistory.empty", &[("path", &path)]).await;
    }
    let pick = Pick {
        title: None,
        placeholder: TEXTS.t_with("checkpoint.fileHistory.placeholder", &[("path", &path)]),
        items: versions.iter().map(|version| row(version, &path)).collect(),
    };
    let Some(version) = window.editor.pick(pick).await?.map(|index| versions.swap_remove(index)) else { return NONE };
    let question = if version.file.is_none() { "checkpoint.fileHistory.confirmDelete" } else { "checkpoint.fileHistory.confirmRestore" };
    let question = TEXTS.t_with(question, &[("path", &path), ("description", &version.description)]);
    if window.editor.ask(ToastType::Warning, &question, &[TEXTS.t("checkpoint.restore")]).await? != Some(0) {
        return NONE;
    }
    let result = manager.restore_files(&version.checkpoint_id, &[version.path]).await?;
    if result.success {
        window.say(ToastType::Info, "checkpoint.filesRestoredSuccess", &[("count", &result.restored.len())]).await
    } else {
        window.say(ToastType::Warning, "checkpoint.filesRestoredWithErrors", &[("count", &result.failed.len())]).await
    }
}

pub(super) async fn blame(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let named = args.first().and_then(uri_of);
    let shown = match named {
        // A file that no group shows has no text to mark.
        Some(uri) if window.editor.visible_documents().await?.contains(&uri) => Some(uri),
        _ => window.editor.selection().await?.map(|selection| selection.uri),
    };
    let Some(uri) = shown else { return window.inform("checkpoint.blame.noFile").await };
    window.show_blame(&uri).await?;
    window.editor.show_status(&TEXTS.t("checkpoint.blame.shown"), Duration::from_secs(3)).await.map(|()| Value::Null)
}

pub(super) async fn hide_blame(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.hide_blame().await?;
    window.editor.show_status(&TEXTS.t("checkpoint.blame.hidden"), Duration::from_secs(2)).await.map(|()| Value::Null)
}

pub(super) async fn reveal_blamed(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let named = args.text(0).or_else(|| args.parse::<Vec<String>>(0)?.into_iter().next()).filter(|id| !id.is_empty());
    let id = match named {
        Some(id) => Some(id),
        None => {
            let at_cursor = window.editor.selection().await?;
            at_cursor.and_then(|selection| window.checkpoints.blame.checkpoint_at(&selection.uri, selection.range.end.line + 1))
        }
    };
    let Some(checkpoint_id) = id else { return window.inform("checkpoint.blame.unknown").await };
    window.editor.run_command("workbench.action.knox.openCheckpointGraph", Vec::new()).await?;
    window.messenger.send(UiEvent::SelectCheckpoint { checkpoint_id });
    NONE
}

pub(super) async fn show_inline_diff(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let row =
        |checkpoint: &Checkpoint| PickItem::new(&checkpoint.description).description(js::truncate(&checkpoint.id, 8)).detail(format::local(checkpoint.created));
    let id = match checkpoint_id(&args) {
        Some(id) => Some(id),
        None => window.pick_checkpoint(window.checkpoints.history(), "checkpoint.diff.selectCompare", row).await?,
    };
    let Some(id) = id else { return NONE };
    window.show_inline_diff(&id, true).await.map(|()| Value::Null)
}

pub(super) async fn hide_diff(window: Arc<Window>, _: Vec<Value>) -> Result<Value> {
    window.hide_inline_diff(true).await?;
    window.inform("checkpoint.diff.viewDisabled").await
}

/// Of a hover: the line, from 0, in the active document.
pub(super) async fn restore_line(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let line = args.first().and_then(|arg| arg["lineNumber"].as_u64());
    let (Some(line), Some(active)) = (line, window.editor.selection().await?) else { return NONE };
    window.restore_line(&active.uri, line as usize).await.map(|()| Value::Null)
}

/// With a document and a line from 1, or else at the cursor.
pub(super) async fn restore_line_from_gutter(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    if let (Some(uri), Some(line)) = (args.first().and_then(uri_of), args.parse::<usize>(1)) {
        return window.restore_line_of_margin(&uri, line).await.map(|()| Value::Null);
    }
    let Some(active) = window.editor.selection().await? else { return NONE };
    window.restore_line(&active.uri, active.range.end.line as usize).await.map(|()| Value::Null)
}

pub(super) async fn restore_block(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let (Some(uri), Some(start), Some(end)) = (args.first().and_then(uri_of), args.parse(1), args.parse(2)) else { return NONE };
    window.restore_block(&uri, start, end).await.map(|()| Value::Null)
}

pub(super) async fn view_file_diff(window: Arc<Window>, args: Vec<Value>) -> Result<Value> {
    let text = |index: usize| args.text(index).filter(|text| !text.is_empty());
    let (Some(id), Some(path)) = (text(0), text(1)) else {
        // From a hover, which names no file.
        return window.editor.run_command("knoxchat.viewRestore", Vec::new()).await;
    };
    let against = match text(2) {
        _ if args.parse(3) == Some(true) => Against::Workspace,
        Some(other) => Against::Checkpoint(other),
        None => Against::Previous,
    };
    window.show_checkpoint_diff(&id, &path, against).await.map(|()| Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_file_comes_from_a_menu_a_lens_or_an_object() {
        let file = json!({ "$mid": 1, "scheme": "file", "path": "/w/a.rs", "fsPath": "/w/a.rs" });
        for arg in [file.clone(), json!([file]), json!({ "uri": file }), json!({ "resourceUri": file }), json!("file:///w/a.rs")] {
            assert_eq!(uri_of(&arg).as_deref(), Some("file:///w/a.rs"), "{arg}");
        }
        for arg in [json!(null), json!([]), json!({ "uri": "a.rs" }), json!(3)] {
            assert_eq!(uri_of(&arg), None, "{arg}");
        }
    }
}
