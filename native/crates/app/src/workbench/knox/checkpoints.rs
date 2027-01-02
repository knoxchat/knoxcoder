// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox's checkpoints show in the window (2.x: `host/checkpoints/BlameDecorator.ts` and `InlineDiffDecorator.ts`):
//! marks in the text with signs in the margin, and edits of a document. And what the checkpoints hear of the window: its
//! folders, files and documents. `knox_host::checkpoints` decides what is marked and when.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures::channel::mpsc;
use gpui::{Context, Div, Rgba, div, prelude::*, px, rgb};
use knox_host::editor::{InsertedText, MIN_INSERTED_TEXT, Marks, Sign, StatusItem, WindowEvent};
use knox_types::Range;
use serde_json::{Value, json};

use super::editor::{Job, uri_text};
use crate::editor::decoration_types::{DecorationType, TextDecoration, decorations_from_options};
use crate::editor::{ContentChanged, EditReason, OpenEditor, Position, char_column};
use crate::main_thread_status_bar::{StatusEntry, set_or_update_entry};
use crate::uri::Uri;
use crate::workbench::Workbench;
use crate::workbench::bulk_text_edits::document_end;
use crate::workbench::host_requests::uri_parts;
use crate::workbench::model_events::Cursor;

/// `StatusBarAlignment.Right` with the priority of `memory/statusBar.ts`.
const JUDGMENTS_ENTRY: &str = "knox.jev";
const JUDGMENTS_PRIORITY: f64 = 52.;

type Listener = Arc<dyn Fn(&WindowEvent) + Send + Sync>;

/// Who hears of the folders, files and documents of the window.
#[derive(Default)]
pub(super) struct WindowEvents {
    listeners: Mutex<Vec<Listener>>,
    text: Mutex<Vec<InsertedText>>,
    /// Somebody follows the edits.
    pub edits: AtomicBool,
}

impl WindowEvents {
    pub fn listen(&self, listener: Listener) {
        self.listeners.lock().unwrap().push(listener);
    }

    pub fn listen_to_text(&self, listener: InsertedText) {
        self.text.lock().unwrap().push(listener);
    }

    /// A listener only passes the event on, so this may run on any thread.
    pub fn tell(&self, event: &WindowEvent) {
        let listeners = self.listeners.lock().unwrap().clone();
        listeners.iter().for_each(|listener| listener(event));
    }
}

/// Marks of one kind, read from their JSON on Knox's threads: the window only puts them in their place.
pub(super) struct ReadMarks {
    kind: &'static str,
    style: DecorationType,
    sign: Option<Sign>,
    decorations: Vec<TextDecoration>,
}

impl ReadMarks {
    pub fn new(marks: Marks) -> Self {
        let Marks { kind, style, sign, ranges } = marks;
        ReadMarks { kind, style: DecorationType::new(&style, 0), sign, decorations: decorations_from_options(kind, &ranges) }
    }
}

/// `ProgressLocation.Notification` of Knox: the notification goes with this.
pub(super) struct ShownProgress {
    jobs: mpsc::UnboundedSender<Job>,
    handle: u64,
    percent: Mutex<f64>,
    cancelled: Arc<AtomicBool>,
}

impl ShownProgress {
    pub fn new(jobs: mpsc::UnboundedSender<Job>, title: &str) -> Self {
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = cancelled.clone();
        // The Cancel button asks the extension host for the handle, and gets here for this one.
        let handle = crate::native_providers::add(Arc::new(move |_, _| {
            cancel.store(true, Ordering::Relaxed);
            Box::pin(async { Ok(Value::Null) })
        }));
        let options = json!({ "location": 15, "title": title, "cancellable": true });
        let start: Job = Box::new(move |workbench, window, cx| drop(workbench.start_progress(&[json!(handle), options], window, cx)));
        let _ = jobs.unbounded_send(start);
        ShownProgress { jobs, handle, percent: Mutex::new(0.), cancelled }
    }
}

impl knox_host::editor::Progress for ShownProgress {
    fn report(&self, percent: f64, message: &str) {
        let step = percent - std::mem::replace(&mut *self.percent.lock().unwrap(), percent);
        let (handle, step) = (self.handle, json!({ "message": message, "increment": step.max(0.) }));
        let _ = self.jobs.unbounded_send(Box::new(move |workbench, window, cx| drop(workbench.report_progress(&[json!(handle), step], window, cx))));
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }
}

impl Drop for ShownProgress {
    fn drop(&mut self) {
        let handle = self.handle;
        let _ = self.jobs.unbounded_send(Box::new(move |workbench, window, cx| {
            drop(workbench.end_progress(&[json!(handle)], window, cx));
            crate::native_providers::remove(handle);
        }));
    }
}

impl Workbench {
    /// Does `run` for each group that shows such an editor, with the editor active.
    pub(super) fn in_shown_editors(&mut self, is_wanted: impl Fn(&OpenEditor) -> bool, mut run: impl FnMut(&mut Self)) {
        for group in self.groups_in_grid_order() {
            if self.editors.group_active(group).is_some_and(|(editor, _)| is_wanted(editor)) {
                // A peek editor of the group may be the active one.
                self.with_group(group, |workbench| if workbench.editors.active().is_some_and(&is_wanted) { run(workbench) });
            }
        }
    }

    /// `createTextEditorDecorationType`, unless the kind is there.
    pub(super) fn add_decoration_type(&mut self, kind: &str, mut style: DecorationType) {
        let types = &mut self.editors.decoration_types;
        if !types.contains_key(kind) {
            style.order = types.values().map(|known| known.order + 1).max().unwrap_or(0);
            types.insert(kind.to_owned(), style);
        }
    }

    /// `TextEditor.setDecorations` for every editor that shows the document.
    pub(super) fn mark_for_knox(&mut self, uri: &str, marks: Vec<ReadMarks>, cx: &mut Context<Self>) {
        let mut shown = Vec::new();
        for ReadMarks { kind, style, sign, decorations } in marks {
            self.add_decoration_type(kind, style);
            if let Some(sign) = sign {
                self.knox.signs.insert(kind, sign);
            }
            shown.push((kind, decorations));
        }
        self.in_shown_editors(|editor| uri_text(editor) == uri, |workbench| {
            for (kind, decorations) in &shown {
                // Most kinds have none before and after, and each change lays out the texts beside the lines.
                let is_there = workbench.editors.active().is_some_and(|editor| editor.text_decorations.iter().any(|decoration| decoration.key == *kind));
                if is_there || !decorations.is_empty() {
                    let _ = workbench.set_host_decorations(kind, decorations.clone(), cx);
                }
            }
        });
    }

    pub(super) fn clear_marks(&mut self, kinds: &[&'static str], cx: &mut Context<Self>) {
        for kind in kinds {
            self.knox.signs.remove(kind);
            if self.editors.decoration_types.contains_key(*kind) {
                self.remove_decoration_type(kind, cx);
            }
        }
    }

    /// The sign beside a line of the text (`gutterIconPath`), centered in the glyph margin.
    pub(in crate::workbench) fn knox_sign(&self, decorations: &[&TextDecoration], line: usize, width: f32) -> Option<Div> {
        if self.knox.signs.is_empty() || width == 0. {
            return None;
        }
        let sign = decorations.iter().filter(|decoration| decoration.start.line == line).find_map(|decoration| self.knox.signs.get(decoration.key.as_str()))?;
        let color = rgb(sign.color);
        let bar = |width: f32, height: f32| div().absolute().left(px((11. - width) / 2.)).top(px((11. - height) / 2.)).w(px(width)).h(px(height)).bg(color);
        let circle = div()
            .debug_selector(move || format!("knox-sign-{line}"))
            .relative()
            .size(px(11.))
            .rounded_full()
            .bg(Rgba { a: 0x20 as f32 / 255., ..color })
            // The border is inside the box, where the bars are not placed.
            .child(div().absolute().inset_0().rounded_full().border_1().border_color(color))
            .children((sign.across > 0.).then(|| bar(sign.across, 1.5)))
            .children((sign.down > 0.).then(|| bar(1.5, sign.down)));
        Some(div().absolute().inset_0().flex().items_center().justify_center().child(circle))
    }

    /// `WorkspaceEdit` for one open document, as one step of its undo history; false when it cannot be edited.
    pub(super) fn edit_for_knox(&mut self, uri: &Value, edits: Vec<(Range, String)>, cx: &mut Context<Self>) -> bool {
        let Ok((scheme, path)) = uri_parts(uri) else { return false };
        if self.readonly(scheme, &path).is_some() {
            return false;
        }
        let Some(model) = self.editors.model_mut(scheme, &path).filter(|model| model.document().open_error.is_none()) else { return false };
        let edits = {
            let document = model.document();
            let place = |at: knox_types::Position| match document.lines.get(at.line as usize) {
                Some(line) => Position::new(at.line as usize, char_column(line, at.character as usize)),
                None => document_end(&document.lines),
            };
            edits.into_iter().map(|(range, text)| (place(range.start), place(range.end), text, false)).collect()
        };
        model.push_undo_stop();
        let change = model.execute_edits(edits, None, EditReason::Unknown("knoxCheckpoints"));
        model.push_undo_stop();
        if change.is_some() {
            self.model_content_changed(change, Cursor::model_change(), cx);
        }
        true
    }

    /// The entry of the judgments (`memory/statusBar.ts`).
    pub(super) fn show_judgments_entry(&mut self, item: Option<StatusItem>, cx: &mut Context<Self>) {
        if self.knox.judgments != item {
            self.knox.judgments = item;
            self.status_entries.retain(|entry| entry.entry_id != JUDGMENTS_ENTRY);
            self.add_judgments_entry();
            cx.notify();
        }
    }

    /// Another extension host starts with the status bar of the manifests.
    pub(in crate::workbench) fn add_judgments_entry(&mut self) {
        let Some(item) = &self.knox.judgments else { return };
        let entry = StatusEntry {
            entry_id: JUDGMENTS_ENTRY.into(),
            extension_id: None,
            id: JUDGMENTS_ENTRY.into(),
            name: "Knox Judgments".into(),
            text: item.text.clone(),
            tooltip: Some(json!(item.tooltip)),
            command: Some(json!(item.command)),
            color: None,
            background_color: None,
            kind: None,
            align_left: false,
            priority: JUDGMENTS_PRIORITY,
            secondary: 0,
            show_progress: false,
        };
        set_or_update_entry(&mut self.status_entries, entry);
    }

    pub(in crate::workbench) fn knox_folders_changed(&self) {
        self.knox.events.tell(&WindowEvent::Folders);
    }

    /// `registerDebugTracker`: a thread stopped or went on, or its session ended.
    pub(in crate::workbench) fn knox_threads_changed(&self) {
        self.knox.events.tell(&WindowEvent::Debugger);
    }

    /// `onDidChangeTextDocument`, only while somebody follows it.
    pub(super) fn tell_of_edit(&self, event: &ContentChanged) {
        let events = &self.knox.events;
        let inserted: usize = event.changes.iter().map(|change| change.text.len()).sum();
        let listeners = if inserted >= MIN_INSERTED_TEXT { events.text.lock().unwrap().clone() } else { Vec::new() };
        let is_followed = events.edits.load(Ordering::Relaxed);
        if !is_followed && listeners.is_empty() {
            return;
        }
        let Some(document) = self.editors.all_editors().find(|editor| Rc::ptr_eq(&editor.model, &event.model)).map(uri_text) else { return };
        if !listeners.is_empty() {
            let text: String = event.changes.iter().map(|change| change.text.as_str()).collect();
            listeners.iter().for_each(|listener| listener(&document, &text));
        }
        if is_followed {
            events.tell(&WindowEvent::Edited(document));
        }
    }

    /// `onDidCloseTextDocument`.
    pub(in crate::workbench) fn knox_documents_closed(&self, uris: &[serde_json::Value]) {
        for uri in uris.iter().filter_map(|uri| Uri::from_json(uri).ok()) {
            self.knox.events.tell(&WindowEvent::Closed(uri.to_string(false)));
        }
    }

    /// `onDidSaveTextDocument`.
    pub(in crate::workbench) fn knox_document_saved(&self, scheme: &str, path: &std::path::Path) {
        if let Some(model) = self.editors.model(scheme, path) {
            self.knox.events.tell(&WindowEvent::Saved(uri_text(model)));
        }
    }
}
