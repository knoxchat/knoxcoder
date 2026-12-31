// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which checkpoint wrote a line, after its text (CP-44, `BlameDecorator.ts`).

use super::{LOG, file_path};
use crate::Window;
use crate::editor::Marks;
use anyhow::Result;
use knox_checkpoints::TEXTS;
use knox_types::ToastType;
use knox_types::checkpoint::BlameRange;
use knox_util::js;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

const KIND: &str = "knox-blame";
const SETTING: &str = "knox.checkpoints.blame";
/// Beyond the end of every line; the editor cuts it.
const LINE_END: u32 = 1 << 30;

#[derive(Default)]
pub struct Blame {
    /// Other files get their blame too, when they become active or are saved.
    on: AtomicBool,
    /// By the URI of the document.
    shown: Mutex<HashMap<String, Vec<BlameRange>>>,
}

impl Blame {
    fn is_on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    fn shown(&self) -> MutexGuard<'_, HashMap<String, Vec<BlameRange>>> {
        self.shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The checkpoint of a line, which counts from 1.
    pub(crate) fn checkpoint_at(&self, uri: &str, line: u32) -> Option<String> {
        self.shown().get(uri)?.iter().find(|range| (range.start_line..=range.end_line).contains(&line))?.checkpoint_id.clone()
    }
}

fn style() -> Value {
    json!({ "after": { "margin": "0 0 0 2em", "color": { "id": "editorCodeLens.foreground" } } })
}

/// A mark at the end of the first line that each checkpoint wrote in a row.
fn marks(ranges: &[BlameRange]) -> Value {
    let mut marks = Vec::new();
    let mut last = None;
    for range in ranges {
        let id = range.checkpoint_id.as_deref().filter(|id| !id.is_empty());
        if let Some(id) = id.filter(|id| last != Some(*id)) {
            let given = [&range.label, &range.description].into_iter().flatten().find(|text| !text.is_empty());
            let short = js::truncate(id, 11);
            let title = given.map_or(short, String::as_str);
            let origin = range.origin_path.iter().map(|path| format!("  \n{path}")).collect::<String>();
            let link = js::encode_uri_component(&json!([id]).to_string());
            let open = TEXTS.t("checkpoint.blame.openGraph");
            let hover = format!("**{title}**  \n`{id}`{origin}  \n[{open}](command:knox.checkpoints.revealBlamed?{link})");
            let line = range.start_line;
            marks.push(json!({
                "range": { "startLineNumber": line, "startColumn": LINE_END, "endLineNumber": line, "endColumn": LINE_END },
                "hoverMessage": { "value": hover, "isTrusted": true, "supportThemeIcons": true },
                "renderOptions": { "after": { "contentText": format!("  {short}  {title}") } },
            }));
        }
        last = id;
    }
    Value::Array(marks)
}

impl Window {
    fn is_blame_wanted(&self) -> bool {
        self.editor.setting(SETTING) != false
    }

    /// Blames a document as it is on the disk. What is no file of the workspace stays as it is.
    pub(crate) async fn show_blame(self: &Arc<Self>, uri: &str) -> Result<()> {
        if !self.is_blame_wanted() {
            return self.hide_blame().await;
        }
        let checkpoints = &self.checkpoints;
        if !checkpoints.manager.is_ready() {
            return self.show_error(TEXTS.t("checkpoint.systemNotInit")).await;
        }
        let Some((folder, path)) = file_path(uri).and_then(|path| checkpoints.locate(&path)) else { return Ok(()) };
        checkpoints.manager.activate(&folder.engine.root);
        let result = folder.read(move |engine| engine.blame(&path, None)).await??;
        if result.unsupported.as_deref() == Some("binary") {
            return self.editor.notify(ToastType::Info, &TEXTS.t("checkpoint.blame.unsupported"), &[]).await.map(drop);
        }
        checkpoints.blame.on.store(true, Ordering::Relaxed);
        let ranges = marks(&result.ranges);
        checkpoints.blame.shown().insert(uri.to_owned(), result.ranges);
        self.editor.mark(uri, vec![Marks { kind: KIND, style: style(), sign: None, ranges }]).await
    }

    pub(crate) async fn hide_blame(&self) -> Result<()> {
        let blame = &self.checkpoints.blame;
        blame.on.store(false, Ordering::Relaxed);
        blame.shown().clear();
        self.editor.clear_marks(&[KIND]).await
    }

    /// Opening the graph shows the blame of the active file too.
    pub(crate) async fn show_blame_with_graph(self: &Arc<Self>) -> Result<()> {
        // 2.x said here that the checkpoints are not ready; nobody asked for the blame.
        if !self.is_blame_wanted() || !self.checkpoints.manager.is_ready() {
            return Ok(());
        }
        let Some(file) = self.editor.active_file().await? else { return Ok(()) };
        self.show_blame(&file.path).await
    }

    /// A document became active or was saved.
    pub(super) async fn follow_blame(self: &Arc<Self>, uri: &str) {
        if self.checkpoints.blame.is_on()
            && let Err(error) = self.show_blame(uri).await
        {
            LOG.warn(format!("Cannot blame {uri}: {error:#}"));
        }
    }

    pub(super) async fn blame_setting_changed(&self) {
        if self.checkpoints.blame.is_on()
            && !self.is_blame_wanted()
            && let Err(error) = self.hide_blame().await
        {
            LOG.warn(format!("Cannot hide the blame: {error:#}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_stands_where_another_checkpoint_begins() {
        let range = |start: u32, end: u32, id: Option<&str>, label: Option<&str>| BlameRange {
            start_line: start,
            end_line: end,
            checkpoint_id: id.map(String::from),
            label: label.map(String::from),
            description: Some("what was done".into()),
            origin_path: Some("old.ts".into()),
        };
        let ranges =
            [range(1, 2, Some("cp_1234567890"), Some("Login")), range(3, 3, None, None), range(4, 4, Some("cp_2"), None), range(5, 6, Some("cp_2"), None)];
        let marks = marks(&ranges);
        let text = |at: usize| marks[at]["renderOptions"]["after"]["contentText"].as_str().unwrap().to_owned();
        assert_eq!((marks.as_array().unwrap().len(), text(0), text(1)), (2, "  cp_12345678  Login".into(), "  cp_2  what was done".into()));
        assert_eq!(marks[1]["range"]["startLineNumber"], 4);
        let link = "[Open on graph](command:knox.checkpoints.revealBlamed?%5B%22cp_1234567890%22%5D)";
        assert_eq!(marks[0]["hoverMessage"]["value"], format!("**Login**  \n`cp_1234567890`  \nold.ts  \n{link}"));

        let blame = Blame::default();
        blame.shown().insert("file:///a".into(), ranges.to_vec());
        let at = |line| blame.checkpoint_at("file:///a", line);
        assert_eq!((at(2).as_deref(), at(3), at(6).as_deref(), at(7)), (Some("cp_1234567890"), None, Some("cp_2"), None));
    }
}
