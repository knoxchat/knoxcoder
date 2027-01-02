//! What the main thread tells the extension host about open text documents, the visible editor and the
//! tabs: mainThreadDocumentsAndEditors.ts (`$acceptDocumentsAndEditorsDelta`), mainThreadEditorTabs.ts
//! (`$acceptTabOperation`), mainThreadEditors.ts (`$acceptEditorPropertiesChanged`) and the
//! `onLanguage` activation languageService.ts sends when a model of a new language is created.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use futures::FutureExt;
use futures::channel::oneshot;
use futures::future::Shared;

use config::model::Change;
use config::service::Settings;
use exthost::extension_management::Job;
use exthost::main_thread_configuration::changed_args;
use exthost::WakingSender;
use exthost::scan::ScannedExtension;
use files::operations::{self, FileEdit, FileUndo, WorkingCopyFiles};
use serde_json::{Value, json};

use crate::diff_editor::{DIFF_EDITOR_SCHEME, DiffInput};
use crate::multi_diff_editor::MULTI_DIFF_EDITOR_SCHEME;
use crate::editor::{ContentChanged, EditReason, EditorGroup, OpenEditor, Position, Selection, uri_string, uri_value};
use crate::notebook::{CELL_SCHEME, NOTEBOOK_EDITOR_SCHEME};
use crate::theme::ThemeKind;
use crate::workbench::terminal_editor::TERMINAL_EDITOR_SCHEME;
use crate::workbench::welcome_page::{GETTING_STARTED_PATH, WALKTHROUGH_SCHEME, is_getting_started_page};

#[derive(Debug)]
pub struct HostMessage {
    pub proxy: &'static str,
    pub method: &'static str,
    pub args: Vec<Value>,
    /// Where the host's answer goes, for `HostSync::call`.
    pub reply: Option<oneshot::Sender<Result<Value, Value>>>,
    /// The host method takes a `CancellationToken`; dropping the reply's receiver cancels it.
    pub cancellable: bool,
    /// Working copy file operations, run on the host thread so they reach its file operation participants.
    pub files: Option<FileWork>,
    /// An install or uninstall, run on the host thread, which owns the extensions and tells the host.
    pub extensions: Option<(Job, ExtensionsReply)>,
}

/// To the host, whose thread is gone once it exits; what a provider written in Rust answers does not go there.
fn deliver(sender: &WakingSender<HostMessage>, message: HostMessage) {
    if let Some(message) = crate::native_providers::answer(message) {
        let _ = sender.send(message);
    }
}

/// The answer of one `$activateByEvent`, shared by every caller that asks for the same event.
pub type Activation = Shared<oneshot::Receiver<Result<Value, Value>>>;

/// The running extensions after a `Job`, or why it failed.
pub type ExtensionsReply = oneshot::Sender<Result<Vec<ScannedExtension>, String>>;

/// Explorer file edits (`IExplorerService.applyBulkEdit`), the undo or redo of earlier ones, or the write of a
/// saved model of an extension's file system provider, or the read of a resource a webview asked for.
pub enum FileJob {
    /// The edits in the given undo group, else a new one.
    Apply(Vec<FileEdit>, Option<u64>),
    Reverse(FileUndo),
    Write(files::Resource, Vec<u8>),
    Read(files::Resource, oneshot::Sender<files::Result<Vec<u8>>>),
    Stat(files::Resource, oneshot::Sender<files::Result<files::Stat>>),
    ReadDir(files::Resource, oneshot::Sender<files::Result<Vec<(String, u32)>>>),
}

pub struct FileWork {
    job: FileJob,
    reply: oneshot::Sender<files::Result<FileUndo>>,
}

impl std::fmt::Debug for FileWork {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("FileWork")
    }
}

impl FileWork {
    /// Runs the job and answers with what reverses it.
    pub fn run(self, fs: &mut impl WorkingCopyFiles) {
        let result = match self.job {
            FileJob::Apply(edits, undo_group) => operations::apply(fs, edits, undo_group),
            FileJob::Reverse(mut undo) => undo.reverse(fs).map(|()| undo),
            FileJob::Write(resource, bytes) => files::write_file(fs, &resource, &bytes).map(|()| FileUndo::default()),
            FileJob::Read(resource, bytes) => {
                let read = files::read_file_cancellable(fs, &resource, &|| bytes.is_canceled());
                let _ = bytes.send(read);
                Ok(FileUndo::default())
            }
            FileJob::Stat(resource, stat) => {
                let _ = stat.send(files::stat(fs, &resource));
                Ok(FileUndo::default())
            }
            FileJob::ReadDir(resource, entries) => {
                let _ = entries.send(files::read_dir(fs, &resource));
                Ok(FileUndo::default())
            }
        };
        let _ = self.reply.send(result);
    }
}

pub struct HostSync {
    sender: WakingSender<HostMessage>,
    /// The documents whose texts Knox has.
    pub native_texts: crate::native_providers::TextProviders,
    /// The documents the host has, in the order they were added: their URI string and `UriComponents`.
    documents: Vec<(String, Value)>,
    /// mainThreadDocuments.ts `_modelReadonlyStates`: the URI strings of the documents the host has as read-only.
    readonly_documents: HashSet<String>,
    /// The snapshot ids of the visible editors the host has, one per group showing a text editor.
    editors: Vec<String>,
    /// mainThreadEditors.ts `_editorPositionData`: each visible text editor's view column, as last sent.
    editor_positions: serde_json::Map<String, Value>,
    /// The options each visible text editor's host side has, as last sent.
    editor_options: HashMap<String, Value>,
    /// The id of the active editor the host has.
    active_editor: Option<String>,
    /// The lines of the visible editor the host has as its `visibleRanges`.
    visible_lines: Option<Vec<(usize, usize)>>,
    /// The groups the host has in view column order with their tabs, and the active group; session.rs starts
    /// with one empty group 0.
    tabs: Vec<(u32, Vec<Value>)>,
    active_group: u32,
    /// The search editors' tabs by their model's path; the workbench keeps them current.
    pub search_tabs: HashMap<PathBuf, SearchTab>,
    /// A terminal editor's path and its instance's title (`TerminalEditorInput.getName`).
    pub terminal_tabs: HashMap<PathBuf, String>,
    /// The webview panels' tabs by their editor's path; no text model backs them.
    pub webview_tabs: HashMap<PathBuf, WebviewTab>,
    /// The Welcome page's and the Editor Playground's titles by their editor's path (`GettingStartedInput.getName`,
    /// editorWalkThrough.ts `inputOptions.name`); no text model backs them.
    pub walkthrough_tabs: HashMap<PathBuf, String>,
    activations: HashMap<String, Activation>,
    /// The activation events the running extensions declare (`ExtensionDescriptionRegistry`'s activation map).
    pub activation_events: HashSet<String>,
    /// `whenInstalledExtensionsRegistered`: set once the host's handshake is done; until then commands do not wait for
    /// their `onCommand` activation.
    pub installed_extensions_registered: bool,
    /// The host started and ran its eager activations: an extension file system provider read before then would
    /// ask the host to activate an extension in the middle of its start, which never answers.
    pub started: bool,
    /// `configurationScopes` go to the host in a development build only (`MainThreadConfiguration.send_scopes`).
    pub configuration_scopes: bool,
    /// `workbench.editor.untitled.labelFormat` is `content`: untitled tabs take their first line's words.
    pub untitled_names_from_content: bool,
    /// The notebooks, their editors and kernels; a cell's text change is a change of its notebook too.
    pub notebooks: crate::notebook::Notebooks,
    /// mainThreadWorkspace.ts `_locationsRequested`: the host listens to `onDidChangeWorkspaceFolderLocations`.
    pub folder_locations_requested: bool,
}

/// `TabModelOperationKind`.
const TAB_OPEN: u8 = 0;
const TAB_CLOSE: u8 = 1;
const TAB_UPDATE: u8 = 2;
const TAB_MOVE: u8 = 3;

/// gettingStartedInput.ts `gettingStartedInputTypeId`, also its editor id.
const GETTING_STARTED_INPUT: &str = "workbench.editors.gettingStartedInput";
/// editorWalkThrough.ts `typeId`.
const WALK_THROUGH_INPUT: &str = "workbench.editors.walkThroughInput";

/// The one editor group's code editor widget; it is reused for every model the group shows.
const CODE_EDITOR_ID: &str = "vs.editor.ICodeEditor:1";

impl HostSync {
    pub fn new(sender: impl Into<WakingSender<HostMessage>>) -> Self {
        HostSync { sender: sender.into(), native_texts: Default::default(), documents: Vec::new(), readonly_documents: HashSet::new(), editors: Vec::new(), editor_positions: serde_json::Map::new(), editor_options: HashMap::new(), active_editor: None, visible_lines: None, tabs: vec![(0, Vec::new())], active_group: 0, search_tabs: HashMap::new(), terminal_tabs: HashMap::new(), webview_tabs: HashMap::new(), walkthrough_tabs: HashMap::new(), activations: HashMap::new(), activation_events: HashSet::new(), installed_extensions_registered: false, started: false, configuration_scopes: false, untitled_names_from_content: true, notebooks: Default::default(), folder_locations_requested: false }
    }

    pub fn editor_ids(&self) -> &[String] {
        &self.editors
    }

    /// Sends what changed in `group` since the last call: activation for new languages, the tab model, the
    /// document and editor delta, then the options that changed. `options` are a text editor's
    /// `ITextEditorConfiguration` as the workbench draws it (`options`); `readonly` is `isDocumentReadonly`, asked of added documents only.
    /// The URIs of the documents that closed.
    pub fn send_changes(&mut self, group: &EditorGroup, options: &dyn Fn(&OpenEditor) -> Value, readonly: &dyn Fn(&OpenEditor) -> bool) -> Vec<Value> {
        let open: Vec<(&OpenEditor, String)> = group.all_editors().filter(|editor| self.is_document(editor)).map(|editor| (editor, editor.document().uri_string())).collect();
        let known: HashSet<&str> = self.documents.iter().map(|(uri, _)| uri.as_str()).collect();
        // Editors of one model in several groups are one document.
        let mut seen = HashSet::new();
        let added: Vec<&OpenEditor> = open.iter().filter(|(_, uri)| !known.contains(uri.as_str()) && seen.insert(uri.as_str())).map(|(editor, _)| *editor).collect();
        let open_uris: HashSet<&str> = open.iter().map(|(_, uri)| uri.as_str()).collect();
        let removed: Vec<(String, Value)> = self.documents.iter().filter(|(uri, _)| !open_uris.contains(uri.as_str())).cloned().collect();
        for editor in &added {
            for event in [format!("onLanguage:{}", editor.document().language_id), "onLanguage".to_string()] {
                // `activate_by_event`, inlined: `is_text` still borrows `self.webview_tabs`.
                if !self.activations.contains_key(&event) {
                    let activation = self.call("ExtHostExtensionService", "$activateByEvent", vec![json!(event), json!(0)]).shared();
                    self.activations.insert(event, activation);
                }
            }
        }

        // Upstream's tabs change before its editors: an extension that reads the active tab in
        // `onDidChangeActiveTextEditor` (TypeScript's ActiveJsTsEditorTracker) finds the new one.
        self.send_tabs(group);
        let mut delta = serde_json::Map::new();
        if !removed.is_empty() {
            delta.insert("removedDocuments".into(), removed.iter().map(|(_, uri)| uri.clone()).collect());
        }
        if !added.is_empty() {
            let mut documents = Vec::new();
            for editor in &added {
                let is_readonly = readonly(editor);
                if is_readonly {
                    self.readonly_documents.insert(editor.document().uri_string());
                }
                documents.push(model_added_data(editor, is_readonly));
            }
            delta.insert("addedDocuments".into(), Value::Array(documents));
        }
        let visible = self.text_editors(group);
        let ids: Vec<String> = visible.iter().map(|(_, editor, _)| snapshot_id(editor)).collect();
        let removed_editors: Vec<&String> = self.editors.iter().filter(|id| !ids.contains(id)).collect();
        if !removed_editors.is_empty() {
            delta.insert("removedEditors".into(), json!(removed_editors));
        }
        let mut added_editors = Vec::new();
        for (column, editor, viewport) in visible.iter().filter(|(_, editor, _)| !self.editors.contains(&snapshot_id(editor))) {
            let visible_lines = editor.visible_model_ranges(*viewport);
            let mut data = text_editor_add_data(editor, &visible_lines, options(editor));
            data["editorPosition"] = json!(column);
            added_editors.push(data);
            if group.active().is_some_and(|active| std::ptr::eq(active, *editor)) {
                self.visible_lines = Some(visible_lines);
            }
        }
        if !added_editors.is_empty() {
            delta.insert("addedEditors".into(), Value::Array(added_editors));
        }
        // `_getActiveEditorFromCodeEditor`: a focused comment editor is a simple widget, the pane's editor stays active.
        let peek_listed = |editor: &OpenEditor| visible.iter().any(|(_, listed, _)| listed.model_id == editor.model_id);
        let custom_diff = group.active_tab().and_then(|tab| group.diffs.get(&tab.model_id)).is_some_and(|diff| diff.custom.is_some());
        let active_id = group.active().filter(|editor| self.is_text(editor)).filter(|editor| editor.peek_preview.is_none() || peek_listed(editor)).or_else(|| group.pane_editor().filter(|editor| self.is_text(editor))).filter(|_| !custom_diff).map(snapshot_id);
        if active_id != self.active_editor || delta.contains_key("removedEditors") || delta.contains_key("addedEditors") {
            delta.insert("newActiveEditor".into(), json!(active_id));
        }
        if !delta.is_empty() {
            self.send("ExtHostDocumentsAndEditors", "$acceptDocumentsAndEditorsDelta", vec![Value::Object(delta)]);
        }
        for (uri, _) in &removed {
            self.readonly_documents.remove(uri);
        }
        self.documents.retain(|document| !removed.contains(document));
        self.documents.extend(added.iter().map(|editor| (editor.document().uri_string(), editor.document().uri())));
        self.editors = ids;
        self.active_editor = active_id;
        // mainThreadEditor.ts `_updatePropertiesNow`: the options a visible editor shows differently since last sent.
        let mut sent_options = HashMap::new();
        for (_, editor, _) in &visible {
            let (id, value) = (snapshot_id(editor), options(editor));
            if self.editor_options.get(&id).is_some_and(|before| *before != value) {
                self.send("ExtHostEditors", "$acceptEditorPropertiesChanged", vec![json!(id), json!({ "options": value, "selections": null, "visibleRanges": null })]);
            }
            sent_options.insert(id, value);
        }
        self.editor_options = sent_options;
        // `_updateActiveAndVisibleTextEditors`: the columns, when one changed (a group closed or moved).
        let positions: serde_json::Map<String, Value> = visible.iter().filter_map(|(column, editor, _)| Some((snapshot_id(editor), json!((*column)?)))).collect();
        if positions != self.editor_positions {
            self.send("ExtHostEditors", "$acceptEditorPositionData", vec![Value::Object(positions.clone())]);
            self.editor_positions = positions;
        }
        removed.into_iter().map(|(_, uri)| uri).collect()
    }

    /// One `$acceptTabOperation` per tab that closed, opened, moved or changed, as mainThreadEditorTabs.ts
    /// sends them: a whole `$acceptEditorTabModel` fires no `onDidChangeTabs`, which TypeScript's
    /// TabResourceTracker needs before it reports diagnostics.
    /// A change to the groups themselves (added, removed, reordered, another active one) sends the whole model.
    pub fn send_tabs(&mut self, group: &EditorGroup) {
        let groups: Vec<(u32, Vec<Value>)> = group.column_ids().into_iter().map(|id| (id, self.group_tab_dtos(group, id))).collect();
        let same_groups = groups.iter().map(|(id, _)| *id).eq(self.tabs.iter().map(|(id, _)| *id));
        if !same_groups || self.active_group != group.id {
            let model: Vec<Value> = groups.iter().enumerate().map(|(column, (id, tabs))| json!({ "groupId": id, "isActive": *id == group.id, "viewColumn": column, "tabs": tabs })).collect();
            self.send("ExtHostEditorTabs", "$acceptEditorTabModel", vec![Value::Array(model)]);
            self.tabs = groups;
            self.active_group = group.id;
            return;
        }
        for (id, tabs) in groups {
            self.send_group_tabs(id, tabs);
        }
    }

    fn group_tab_dtos(&self, group: &EditorGroup, id: u32) -> Vec<Value> {
        let (editors, active) = group.group_tabs(id);
        let dirty = |editor: &OpenEditor, diff: &DiffInput| group.model(&diff.modified.scheme, &diff.modified.path).unwrap_or(editor).is_dirty();
        editors
            .iter()
            .enumerate()
            .map(|(index, editor)| {
                let active = active == Some(index);
                if let Some(diff) = group.diffs.get(&editor.model_id) {
                    return diff_tab_dto(id, editor, diff, active, dirty(editor, diff));
                }
                if let Some(multi_diff) = group.multi_diffs.get(&editor.model_id) {
                    return multi_diff.tab_dto(id, editor, active);
                }
                if let Some(merge) = group.merges.get(&editor.model_id) {
                    return merge.tab_dto(id, editor, active, group.model(&merge.result.scheme, &merge.result.path).unwrap_or(editor).is_dirty());
                }
                tab_dto(id, editor, active, self)
            })
            .collect()
    }

    fn send_group_tabs(&mut self, group: u32, tabs: Vec<Value>) {
        let slot = self.tabs.iter().position(|(id, _)| *id == group).expect("the host has the group");
        let mut sent = std::mem::take(&mut self.tabs[slot].1);
        for index in (0..sent.len()).rev() {
            if !tabs.iter().any(|tab| tab["id"] == sent[index]["id"]) {
                let closed = sent.remove(index);
                self.send_tab_operation(group, TAB_CLOSE, index, closed, None);
            }
        }
        for (index, tab) in tabs.iter().enumerate() {
            match sent.iter().position(|old| old["id"] == tab["id"]) {
                None => {
                    sent.insert(index, tab.clone());
                    self.send_tab_operation(group, TAB_OPEN, index, tab.clone(), None);
                }
                Some(old_index) if old_index != index => {
                    let moved = sent.remove(old_index);
                    sent.insert(index, tab.clone());
                    self.send_tab_operation(group, TAB_MOVE, index, moved.clone(), Some(old_index));
                    if moved != *tab {
                        self.send_tab_operation(group, TAB_UPDATE, index, tab.clone(), None);
                    }
                }
                Some(_) if sent[index] != *tab => {
                    sent[index] = tab.clone();
                    self.send_tab_operation(group, TAB_UPDATE, index, tab.clone(), None);
                }
                Some(_) => {}
            }
        }
        self.tabs[slot].1 = sent;
    }

    fn send_tab_operation(&self, group: u32, kind: u8, index: usize, tab: Value, old_index: Option<usize>) {
        let mut operation = json!({ "groupId": group, "index": index, "tabDto": tab, "kind": kind });
        if let Some(old_index) = old_index {
            operation["oldIndex"] = json!(old_index);
        }
        self.send("ExtHostEditorTabs", "$acceptTabOperation", vec![operation]);
    }

    /// The text of `editor`, shown or a model without an editor, changed: the change, then the dirty state and tabs when it flipped, the tabs also for an untitled model.
    pub fn send_model_change(&mut self, group: &EditorGroup, editor: &OpenEditor, change: &ContentChanged) {
        if editor.document().too_large_for_syncing {
            if editor.is_dirty() != change.was_dirty || editor.document().scheme == "untitled" {
                self.send_tabs(group);
            }
            return;
        }
        let document = &editor.document();
        let uri = document.uri();
        let changes: Vec<Value> = change
            .changes
            .iter()
            .map(|change| {
                json!({
                    "range": { "startLineNumber": change.start_line, "startColumn": change.start_column, "endLineNumber": change.end_line, "endColumn": change.end_column },
                    "rangeOffset": change.range_offset,
                    "rangeLength": change.range_length,
                    "text": change.text,
                })
            })
            .collect();
        let event = json!({
            "changes": changes,
            "eol": document.eol,
            "versionId": change.version_id,
            "isUndoing": change.is_undoing,
            "isRedoing": change.is_redoing,
            "isFlush": false,
            "isEolChange": matches!(change.reason, EditReason::EolChange),
            "detailedReason": detailed_reason(change.reason),
        });
        let dirty = editor.is_dirty();
        self.send("ExtHostDocuments", "$acceptModelChanged", vec![uri.clone(), event, json!(dirty)]);
        if document.scheme == CELL_SCHEME {
            self.send_cell_content_change(&uri);
        }
        if dirty != change.was_dirty {
            self.send("ExtHostDocuments", "$acceptDirtyStateChanged", vec![uri, json!(dirty)]);
        }
        // untitledTextEditorInput.ts `onDidChangeLabel`: a new first line renames an untitled tab.
        if dirty != change.was_dirty || document.scheme == "untitled" {
            self.send_tabs(group);
        }
    }

    /// notebookTextModel.ts `_bindCellContentHandler`: a cell's text changed, so its notebook did.
    fn send_cell_content_change(&mut self, cell_uri: &Value) {
        let Some((notebook, _)) = crate::notebook::parse_cell_uri(cell_uri) else { return };
        let Some(model) = self.notebooks.model_mut(&crate::notebook::uri_string(&notebook)) else { return };
        let Some(index) = model.index_of_cell(cell_uri) else { return };
        let was_dirty = model.dirty;
        let event = model.cell_content_changed(index);
        let uri = model.uri.clone();
        self.send("ExtHostNotebookDocuments", "$acceptModelChanged", vec![uri.clone(), json!({ exthost::rpc::WITH_BUFFERS_KEY: event }), json!(true), exthost::rpc::undefined()]);
        if !was_dirty {
            self.send("ExtHostNotebookDocuments", "$acceptDirtyStateChanged", vec![uri, json!(true)]);
        }
    }

    /// `editor`, open or a model the host opened, was written to disk while `was_dirty`.
    pub fn send_saved(&mut self, group: &EditorGroup, editor: &OpenEditor, was_dirty: bool) {
        if was_dirty {
            self.send_dirty_state(group, editor, false);
        }
        if editor.document().too_large_for_syncing {
            return;
        }
        self.send("ExtHostDocuments", "$acceptModelSaved", vec![editor.document().uri()]);
    }

    /// Whether the host has `editor`'s document.
    pub fn has_document(&self, editor: &OpenEditor) -> bool {
        let uri = editor.document().uri_string();
        self.documents.iter().any(|(known, _)| *known == uri)
    }

    /// mainThreadDocuments.ts `_updateReadonlyState` of each document the host has: `$acceptReadonlyStateChanged`
    /// where `readonly` (`isDocumentReadonly`) differs from what the host was told.
    pub fn send_readonly_states(&mut self, group: &EditorGroup, readonly: &dyn Fn(&OpenEditor) -> bool) {
        for editor in group.all_editors().filter(|editor| !editor.document().too_large_for_syncing) {
            let uri = editor.document().uri_string();
            let is_readonly = readonly(editor);
            if is_readonly == self.readonly_documents.contains(&uri) {
                continue;
            }
            if is_readonly {
                self.readonly_documents.insert(uri);
            } else {
                self.readonly_documents.remove(&uri);
            }
            self.send("ExtHostDocuments", "$acceptReadonlyStateChanged", vec![editor.document().uri(), json!(is_readonly)]);
        }
    }

    /// The dirty state of `editor` flipped without a text change, then the tabs that show it.
    pub fn send_dirty_state(&mut self, group: &EditorGroup, editor: &OpenEditor, dirty: bool) {
        if editor.document().too_large_for_syncing {
            return self.send_tabs(group);
        }
        self.send("ExtHostDocuments", "$acceptDirtyStateChanged", vec![editor.document().uri(), json!(dirty)]);
        self.send_tabs(group);
    }

    /// mainThreadEditor.ts `_updatePropertiesNow` on a scroll or layout: the visible lines, when they changed.
    pub fn send_visible_ranges(&mut self, group: &EditorGroup) {
        let Some(editor) = group.active().filter(|editor| !is_not_host_editor(editor)) else { return };
        let lines = editor.visible_model_ranges(group.viewport);
        if self.visible_lines.as_ref() == Some(&lines) {
            return;
        }
        let ranges = visible_ranges(editor, &lines);
        self.visible_lines = Some(lines);
        self.send("ExtHostEditors", "$acceptEditorPropertiesChanged", vec![json!(snapshot_id(editor)), json!({ "options": null, "selections": null, "visibleRanges": ranges })]);
    }

    /// mainThreadEditor.ts `_updatePropertiesNow` after the model's options or the editor's configuration changed:
    /// `options`, when they differ from the ones last sent. Whether they did.
    pub fn send_options(&mut self, editor: &OpenEditor, options: Value) -> bool {
        let id = snapshot_id(editor);
        if is_not_host_editor(editor) || self.editor_options.get(&id) == Some(&options) {
            return false;
        }
        self.send("ExtHostEditors", "$acceptEditorPropertiesChanged", vec![json!(id), json!({ "options": options, "selections": null, "visibleRanges": null })]);
        self.editor_options.insert(id, options);
        true
    }

    /// mainThreadDocumentsAndEditors.ts: a text editor per group showing one, at its group's view column, then the
    /// Output view's editor and the references peek's preview without a view column (`editorPosition` undefined).
    pub fn text_editors<'a>(&self, group: &'a EditorGroup) -> Vec<(Option<usize>, &'a OpenEditor, crate::editor::Viewport)> {
        let mut visible: Vec<(Option<usize>, &OpenEditor, crate::editor::Viewport)> = Vec::new();
        for (column, id) in group.column_ids().into_iter().enumerate() {
            // The active group is a secondary side outside the grid: its column is its side by side editor's.
            let id = group.side_group_owner(id).unwrap_or(id);
            let Some((editor, viewport)) = group.group_active(id) else { continue };
            // A custom editor diff draws webviews, no code editor.
            if group.group_active_tab(id).and_then(|tab| group.diffs.get(&tab.model_id)).is_some_and(|diff| diff.custom.is_some()) {
                continue;
            }
            // The cells whose code editor holds their model (notebook_cells), the focused one first.
            let mut cells = group.group_active_tab(id).map(|tab| crate::workbench::notebook_cells(&self.notebooks, group, tab)).unwrap_or_default();
            // The playground's snippet editors too (walkThroughPart.ts `CodeEditorWidget`s).
            if group.group_active_tab(id).is_some_and(crate::workbench::walkthrough_part::is_playground_tab) {
                cells.extend(crate::workbench::walkthrough_part::snippet_models(group));
            }
            for editor in std::iter::once(editor).chain(cells) {
                if self.is_text(editor) && !visible.iter().any(|(_, seen, _)| snapshot_id(seen) == snapshot_id(editor)) {
                    visible.push((Some(column), editor, viewport));
                }
            }
            let secondary = group.group_active_tab(id).and_then(|tab| group.side_by_sides.get(&tab.model_id)).and_then(|side| group.group_active(*side));
            visible.extend(secondary.filter(|(editor, _)| self.is_text(editor)).map(|(editor, viewport)| (None, editor, viewport)));
        }
        let panel = group.panel_editor_shown.then(|| group.group_active(crate::editor::PANEL_GROUP)).flatten().filter(|(editor, _)| self.is_text(editor));
        visible.extend(panel.map(|(editor, viewport)| (None, editor, viewport)));
        // An embedded editor is a text editor without a column (`_findEditorPosition`); the preview's "no preview available"
        // model is no model of the model service (referencesWidget.ts `_previewNotAvailableMessage`), so no text editor.
        // callStackWidget.ts creates its frames' editors with `isSimpleWidget: true`, which are no text editors.
        for peek in group.peek_editors.iter().filter(|peek| !matches!(peek.owner, crate::editor::PeekOwner::CallStackFrame(_))) {
            if group.all_editors().any(|editor| self.is_document(editor) && std::rc::Rc::ptr_eq(&editor.model, &peek.editor.model)) {
                visible.push((None, &peek.editor, peek.viewport));
            }
        }
        visible
    }

    /// A custom text editor's model stays a document, without a text editor (customTextEditorModel.ts). A webview
    /// panel's placeholder model is none: the host never gets it.
    pub fn is_document(&self, editor: &OpenEditor) -> bool {
        self.webview_tabs.get(&editor.document().path).is_none_or(|tab| tab.custom_text) && !is_entry(editor)
    }

    pub fn is_text(&self, editor: &OpenEditor) -> bool {
        !self.webview_tabs.contains_key(&editor.document().path) && !is_entry(editor) && !is_not_host_editor(editor)
    }

    /// Tells the host where the cursor of the visible editor moved.
    pub fn send_selection(&self, editor: &OpenEditor, source: &str) {
        if is_not_host_editor(editor) {
            return;
        }
        let selections = json!({ "selections": selections(editor), "source": source });
        self.send("ExtHostEditors", "$acceptEditorPropertiesChanged", vec![json!(snapshot_id(editor)), json!({ "options": null, "selections": selections, "visibleRanges": null })]);
    }

    /// A setting the workbench wrote: mainThreadConfiguration.ts sends every configuration change.
    pub fn send_configuration_change(&self, settings: &Settings, change: &Change) {
        self.send("ExtHostConfiguration", "$acceptConfigurationChanged", changed_args(settings, self.configuration_scopes, change));
    }

    /// mainThreadTheming.ts: the theme type behind `window.activeColorTheme.kind`, sent at startup and on each theme change.
    pub fn send_color_theme(&self, kind: ThemeKind) {
        let scheme = match kind {
            ThemeKind::Dark => "dark",
            ThemeKind::Light => "light",
            ThemeKind::HighContrastDark => "hcDark",
            ThemeKind::HighContrastLight => "hcLight",
        };
        self.send("ExtHostTheming", "$onColorThemeChange", vec![json!(scheme)]);
    }

    /// mainThreadLanguages.ts: a color theme change tells `onDidChangeSyntaxHighlighting` listeners.
    pub fn send_syntax_highlighting_theme_changed(&self) {
        self.send("ExtHostLanguages", "$acceptSyntaxHighlightingThemeChanged", Vec::new());
    }

    /// mainThreadLanguages.ts: `$acceptLanguageIds` with the registered languages, what `getLanguages` answers.
    pub fn send_language_ids(&self, languages: &crate::languages::Languages) {
        self.send("ExtHostLanguages", "$acceptLanguageIds", vec![json!(languages.ids())]);
    }

    /// `send` for callbacks that outlive a borrow of the workbench (a terminal's input).
    pub fn notifier(&self) -> impl Fn(&'static str, &'static str, Vec<Value>) + 'static {
        let sender = self.sender.clone();
        move |proxy, method, args| {
            deliver(&sender, HostMessage { proxy, method, args, reply: None, cancellable: false, files: None, extensions: None });
        }
    }

    /// `call_cancellable` for requests made one after another from a task (a provider asked when the one before it
    /// gave no answer).
    pub fn caller(&self) -> impl Fn(&'static str, &'static str, Vec<Value>) -> oneshot::Receiver<Result<Value, Value>> + use<> {
        let sender = self.sender.clone();
        move |proxy, method, args| {
            let (reply, receiver) = oneshot::channel();
            deliver(&sender, HostMessage { proxy, method, args, reply: Some(reply), cancellable: true, files: None, extensions: None });
            receiver
        }
    }

    pub(crate) fn send(&self, proxy: &'static str, method: &'static str, args: Vec<Value>) {
        deliver(&self.sender, HostMessage { proxy, method, args, reply: None, cancellable: false, files: None, extensions: None });
    }

    /// mainThreadWorkspace.ts `_onDidChangeWorkspace`: the session's search folders, then `$acceptWorkspaceData`.
    pub fn send_workspace_data(&self, workspace: &config::workspace::Workspace) {
        let data = exthost::session::workspace_data_of(workspace);
        self.send("workbench", "setWorkspaceFolders", data["folders"].as_array().cloned().expect("workspace_data_of lists the folders"));
        self.send("ExtHostWorkspace", "$acceptWorkspaceData", vec![data, json!(exthost::session::WORKBENCH_MODE_EDITOR)]);
        self.send_workspace_folder_locations(workspace);
    }

    /// mainThreadWorkspace.ts `$getWorkspaceFolderLocations`: the locations now and after each folder change.
    pub fn request_workspace_folder_locations(&mut self, workspace: Option<&config::workspace::Workspace>) {
        if !self.folder_locations_requested {
            self.folder_locations_requested = true;
            if let Some(workspace) = workspace {
                self.send_workspace_folder_locations(workspace);
            }
        }
    }

    /// mainThreadWorkspace.ts `_updateFolderLocations`, one push per folder. The only 1.148.0 location provider is the
    /// agent host worktree (removed), so a folder's one location is itself (`getFolderLocations`).
    fn send_workspace_folder_locations(&self, workspace: &config::workspace::Workspace) {
        if !self.folder_locations_requested {
            return;
        }
        for folder in &workspace.folders {
            let uri = exthost::session::folder_uri(folder);
            let name = folder.fs_path().file_name().map_or_else(|| folder.fs_path().to_string_lossy(), |name| name.to_string_lossy());
            self.send("ExtHostWorkspace", "$acceptWorkspaceFolderLocations", vec![json!([{ "folder": uri, "locations": [{ "uri": uri, "name": name }] }])]);
        }
    }

    /// `MessageType.Terminate`: the session thread tells the host to deactivate its extensions and exit.
    pub fn stop_extension_host(&self) {
        self.send("workbench", "stopExtensionHost", Vec::new());
    }

    /// Runs file edits on the host thread; with no host they run here on the disk, without participants.
    pub fn run_files(&self, job: FileJob) -> oneshot::Receiver<files::Result<FileUndo>> {
        let (reply, receiver) = oneshot::channel();
        let message = HostMessage { proxy: "", method: "", args: Vec::new(), reply: None, cancellable: false, files: Some(FileWork { job, reply }), extensions: None };
        if let Err(unsent) = self.sender.send(message) {
            unsent.0.files.expect("the message carries file work").run(&mut files::disk::Disk);
        }
        receiver
    }

    /// `fileService.readFile` on the host thread, where the extensions' file system providers answer.
    pub fn read_file(&self, resource: files::Resource) -> oneshot::Receiver<files::Result<Vec<u8>>> {
        let (reply, receiver) = oneshot::channel();
        drop(self.run_files(FileJob::Read(resource, reply)));
        receiver
    }

    /// `fileService.stat` on the host thread.
    pub fn stat_file(&self, resource: files::Resource) -> oneshot::Receiver<files::Result<files::Stat>> {
        let (reply, receiver) = oneshot::channel();
        drop(self.run_files(FileJob::Stat(resource, reply)));
        receiver
    }

    /// `fileService.resolve`'s children on the host thread: each entry's name and `FileType`.
    pub fn read_dir(&self, resource: files::Resource) -> oneshot::Receiver<files::Result<Vec<(String, u32)>>> {
        let (reply, receiver) = oneshot::channel();
        drop(self.run_files(FileJob::ReadDir(resource, reply)));
        receiver
    }

    /// Reads the activation events of the extensions the host runs.
    pub fn set_running_extensions(&mut self, extensions: &[ScannedExtension]) {
        self.activation_events = extensions.iter().flat_map(|extension| exthost::activation_events::read_activation_events(&extension.id, &*extension.description)).collect();
    }

    /// `ExtensionHostManager.activateByEvent`: one request per event; a repeat shares the first one's answer.
    pub fn activate_by_event(&mut self, event: &str) -> Activation {
        if let Some(activation) = self.activations.get(event) {
            return activation.clone();
        }
        // ActivationKind.Normal
        let activation = self.call("ExtHostExtensionService", "$activateByEvent", vec![json!(event), json!(0)]).shared();
        self.activations.insert(event.to_owned(), activation.clone());
        activation
    }

    /// languageService.ts `onDidRequestRichLanguageFeatures`: a text model outside an editor, such as a
    /// suggestEnabledInput.ts search box, activates its language's extensions too.
    pub fn request_rich_language_features(&mut self, language_id: &str) {
        drop(self.activate_by_event(&format!("onLanguage:{language_id}")));
        drop(self.activate_by_event("onLanguage"));
    }

    /// Sends a request whose answer arrives on the receiver; a host that is gone drops the sender.
    pub fn call(&self, proxy: &'static str, method: &'static str, args: Vec<Value>) -> oneshot::Receiver<Result<Value, Value>> {
        let (reply, receiver) = oneshot::channel();
        if (proxy, method) == ("workbench", "resolveTextContent") && let Some(text) = args.first().and_then(|uri| self.native_texts.text(uri)) {
            crate::native_providers::send_text(text, reply);
            return receiver;
        }
        deliver(&self.sender, HostMessage { proxy, method, args, reply: Some(reply), cancellable: false, files: None, extensions: None });
        receiver
    }

    /// Installs or uninstalls on the host thread; a host that is gone drops the sender.
    pub fn run_extensions(&self, job: Job) -> oneshot::Receiver<Result<Vec<ScannedExtension>, String>> {
        let (reply, receiver) = oneshot::channel();
        let _ = self.sender.send(HostMessage { proxy: "", method: "", args: Vec::new(), reply: None, cancellable: false, files: None, extensions: Some((job, reply)) });
        receiver
    }

    /// `call` of a host method that takes a `CancellationToken`: dropping the receiver cancels the request.
    pub fn call_cancellable(&self, proxy: &'static str, method: &'static str, args: Vec<Value>) -> oneshot::Receiver<Result<Value, Value>> {
        let (reply, receiver) = oneshot::channel();
        deliver(&self.sender, HostMessage { proxy, method, args, reply: Some(reply), cancellable: true, files: None, extensions: None });
        receiver
    }
}

/// `TextEditorSnapshot.id`: the code editor's id and the model's id.
/// mainThreadDocumentsAndEditors.ts: a comment's reply editor is `isSimpleWidget`, its model a document but no text editor.
/// An editor placeholder resolved no text model (textFileEditor.ts `handleSetInputError`).
/// Nor do the Welcome page and the Editor Playground: `GettingStartedInput` is a plain `EditorInput`, and
/// `WalkThroughInput.resolve` reads its page as a string (`moduleToContent`), where only the `walkThroughSnippet`
/// code blocks are text models. An extension that took the Welcome page for a document resolved its folder to `/`
/// (rscode#535).
fn is_entry(editor: &OpenEditor) -> bool {
    editor.document().too_large_for_syncing || matches!(editor.document().scheme.as_str(), WALKTHROUGH_SCHEME | DIFF_EDITOR_SCHEME | MULTI_DIFF_EDITOR_SCHEME | crate::merge_editor::MERGE_EDITOR_SCHEME | NOTEBOOK_EDITOR_SCHEME | TERMINAL_EDITOR_SCHEME | crate::workbench::modal_editor_group::PREFERENCES_EDITOR_SCHEME | crate::workbench::knox::KNOX_SCHEME) || editor.document().open_error.is_some()
}
/// An editor the host has no `TextEditor` for: a comment input, a model over the sync limit, the Welcome page and the
/// Editor Playground (`is_entry`).
fn is_not_host_editor(editor: &OpenEditor) -> bool {
    matches!(editor.document().scheme.as_str(), crate::workbench::comments::INPUT_SCHEME | WALKTHROUGH_SCHEME) || editor.document().too_large_for_syncing
}

pub fn snapshot_id(editor: &OpenEditor) -> String {
    format!("{CODE_EDITOR_ID},$model{}", editor.peek_preview.unwrap_or(editor.model_id))
}

fn model_added_data(editor: &OpenEditor, readonly: bool) -> Value {
    let document = &editor.document();
    json!({
        "uri": document.uri(),
        "versionId": editor.text_model().version_id,
        "lines": document.lines,
        "EOL": document.eol,
        "languageId": document.language_id,
        "isDirty": editor.is_dirty(),
        "isReadonly": readonly,
        "encoding": document.encoding,
    })
}

fn text_editor_add_data(editor: &OpenEditor, visible_lines: &[(usize, usize)], options: Value) -> Value {
    let document = &editor.document();
    json!({
        "id": snapshot_id(editor),
        "documentUri": document.uri(),
        "options": options,
        "selections": selections(editor),
        "visibleRanges": visible_ranges(editor, visible_lines),
        "editorPosition": 0,
    })
}

/// mainThreadEditor.ts `_readOptionsFromCodeEditor`: the model's indentation, the code editor's `cursorStyle` and
/// `lineNumbers.renderType`, the `RenderLineNumbersType` the editor draws.
pub fn options(editor: &OpenEditor, settings: &Settings, line_numbers: u8) -> Value {
    let indentation = editor.document().indentation;
    let overrides = config::configuration::Overrides { resource: Some(&editor.document().path), override_identifier: Some(&editor.document().language_id) };
    let setting = |key: &str| settings.get_value(Some(key), &overrides).and_then(|value| value.as_str().map(str::to_owned));
    // `cursorStyleFromString`
    let cursor_style = match editor.cursor_style_override.map(str::to_owned).or_else(|| setting("editor.cursorStyle")).as_deref() {
        Some("block") => 2,
        Some("underline") => 3,
        Some("line-thin") => 4,
        Some("block-outline") => 5,
        Some("underline-thin") => 6,
        _ => 1,
    };
    json!({
        "tabSize": indentation.tab_size,
        "indentSize": indentation.indent_size(),
        "originalIndentSize": indentation.indent_size.map_or(json!("tabSize"), |size| json!(size)),
        "insertSpaces": indentation.insert_spaces,
        "cursorStyle": cursor_style,
        "lineNumbers": line_numbers,
    })
}

/// `getVisibleRanges` without folding: one range over whole lines.
fn visible_ranges(editor: &OpenEditor, lines: &[(usize, usize)]) -> Value {
    let range = |&(first, last): &(usize, usize)| json!({ "startLineNumber": first + 1, "startColumn": 1, "endLineNumber": last + 1, "endColumn": utf16_len(&editor.document().lines[last]) + 1 });
    Value::Array(lines.iter().map(range).collect())
}

/// The cursors' `ISelection`s, primary first, 1-based with UTF-16 columns as the text model counts them.
fn selections(editor: &OpenEditor) -> Value {
    let lines = &editor.document().lines;
    let column = |position: Position| utf16_len(&lines[position.line].chars().take(position.column).collect::<String>()) + 1;
    let selection = |&Selection { anchor, head }: &Selection| {
        json!({ "selectionStartLineNumber": anchor.line + 1, "selectionStartColumn": column(anchor), "positionLineNumber": head.line + 1, "positionColumn": column(head) })
    };
    Value::Array(editor.selections.iter().map(selection).collect())
}

/// `TextModelEditSource.metadata` (textModelEditSource.ts).
fn detailed_reason(reason: EditReason) -> Value {
    match reason {
        EditReason::Cursor { kind, detailed_source } => json!({ "source": "cursor", "kind": kind, "detailedSource": detailed_source }),
        EditReason::Unknown(name) => json!({ "source": "unknown", "name": name }),
        EditReason::ApplyEdits => json!({ "source": "applyEdits" }),
        EditReason::EolChange => json!({ "source": "eolChange" }),
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The tab's id in `$acceptTabOperation`, which `$moveTab` and `$closeTab` name a tab by.
pub fn tab_id(group: u32, editor: &OpenEditor) -> String {
    // `_generateTabId`: `${groupId}~${editorId}-${typeId}-${resource} `. `GettingStartedInput` is its own editor id,
    // with `GettingStartedInput.RESOURCE`; `WalkThroughInput` has none (`EditorInput.editorId`).
    if editor.document().scheme == WALKTHROUGH_SCHEME {
        if is_getting_started_page(&editor.document()) {
            return format!("{group}~{GETTING_STARTED_INPUT}-{GETTING_STARTED_INPUT}-{WALKTHROUGH_SCHEME}://{GETTING_STARTED_PATH} ");
        }
        return format!("{group}~undefined-{WALK_THROUGH_INPUT}-{} ", editor.document().uri_string());
    }
    // Every scheme the file service reads opens as a file editor input; untitled text has its own.
    let type_id = if editor.document().scheme == "untitled" { "workbench.editors.untitledEditorInput" } else { "workbench.editors.files.fileEditorInput" };
    format!("{group}~default-{type_id}-{} ", editor.document().uri_string())
}

fn tab_dto(group: u32, editor: &OpenEditor, active: bool, sync: &HostSync) -> Value {
    let (search_tabs, webview_tabs) = (&sync.search_tabs, &sync.webview_tabs);
    let uri = editor.document().uri();
    let label = match editor.document().scheme.as_str() {
        "untitled" => crate::untitled::name(editor, sync.untitled_names_from_content),
        _ => editor.document().name(),
    };
    let mut tab = json!({
        "id": tab_id(group, editor),
        "label": label,
        // TabInputKind.TextInput
        "input": { "kind": 1, "uri": uri },
        "editorId": "default",
        "isActive": active,
        "isPinned": editor.sticky,
        "isPreview": editor.preview,
        "isDirty": editor.is_dirty(),
    });
    // A search editor is no text resource input: TabInputKind.UnknownInput, its editor id is its type id.
    if let Some(search) = search_tabs.get(&editor.document().path).filter(|_| editor.document().scheme == "search-editor") {
        let type_id = "workbench.editorinputs.searchEditorInput";
        tab["id"] = json!(format!("{group}~{type_id}-{type_id}-{} ", search.resource));
        tab["label"] = json!(search.label);
        tab["input"] = json!({ "kind": 0 });
        tab["editorId"] = json!(type_id);
    }
    // mainThreadEditorTabs.ts `_editorInputToDto`: the Welcome page and the Editor Playground are TabInputKind.UnknownInput.
    if editor.document().scheme == WALKTHROUGH_SCHEME {
        tab["input"] = json!({ "kind": 0 });
        if is_getting_started_page(&editor.document()) {
            tab["editorId"] = json!(GETTING_STARTED_INPUT);
        } else if let Some(tab) = tab.as_object_mut() {
            tab.remove("editorId");
        }
        if let Some(title) = sync.walkthrough_tabs.get(&editor.document().path) {
            tab["label"] = json!(title);
        }
    }
    // mainThreadEditorTabs.ts: TabInputKind.TerminalEditorInput.
    if let Some(title) = sync.terminal_tabs.get(&editor.document().path).filter(|_| editor.document().scheme == TERMINAL_EDITOR_SCHEME) {
        tab["id"] = json!(format!("{group}~terminalEditor-workbench.editors.terminal-{} ", editor.document().uri_string()));
        tab["label"] = json!(title);
        tab["input"] = json!({ "kind": 8 });
        tab["editorId"] = json!("terminalEditor");
    }
    // mainThreadEditorTabs.ts: TabInputKind.NotebookInput, its editor id is the notebook type.
    if editor.document().scheme == NOTEBOOK_EDITOR_SCHEME
        && let Some(model) = sync.notebooks.model(&editor.document().path.to_string_lossy())
    {
        let resource = model.uri_string();
        tab["id"] = json!(format!("{group}~{}-workbench.editor.notebook-{resource} ", model.view_type));
        tab["label"] = json!(crate::notebook::label(&model.uri));
        tab["input"] = json!({ "kind": 4, "notebookType": model.view_type, "uri": model.uri });
        tab["editorId"] = json!(model.view_type);
        tab["isDirty"] = json!(model.dirty);
        // TabInputKind.InteractiveEditorInput of an interactive window.
        if let Some(interactive) = sync.notebooks.interactives.iter().find(|interactive| interactive.notebook == resource && !interactive.repl) {
            tab["id"] = json!(format!("{group}~workbench.input.interactive-interactive-{resource} "));
            tab["label"] = json!(crate::notebook::interactive_name(&model.uri, interactive));
            tab["input"] = json!({ "kind": 9, "uri": model.uri, "inputBoxUri": interactive.input });
            tab["editorId"] = json!("interactive");
        }
        // A REPL editor: ReplEditorInput is a NotebookEditorInput of type `jupyter-notebook` and editor `repl`.
        if let Some(interactive) = sync.notebooks.interactives.iter().find(|interactive| interactive.notebook == resource && interactive.repl) {
            tab["id"] = json!(format!("{group}~repl-workbench.editorinputs.replEditorInput-{resource} "));
            tab["label"] = json!(crate::notebook::interactive_name(&model.uri, interactive));
            tab["input"] = json!({ "kind": 4, "notebookType": "jupyter-notebook", "uri": model.uri });
            tab["editorId"] = json!("repl");
        }
    }
    // mainThreadEditorTabs.ts: TabInputKind.WebviewEditorInput or CustomEditorInput, its editor id is the view type.
    if let Some(webview) = webview_tabs.get(&editor.document().path) {
        let type_id = if webview.custom_resource.is_some() { "workbench.editors.webviewEditor" } else { "workbench.editors.webviewInput" };
        tab["id"] = json!(format!("{group}~{}-{type_id}-{} ", webview.view_type, editor.document().uri_string()));
        tab["label"] = json!(webview.label);
        tab["input"] = match &webview.custom_resource {
            Some(uri) => json!({ "kind": 6, "viewType": webview.view_type, "uri": uri }),
            None if !webview.view_type.starts_with("mainThreadWebview-") => json!({ "kind": 0 }),
            None => json!({ "kind": 7, "viewType": webview.view_type }),
        };
        tab["editorId"] = json!(webview.view_type);
    }
    tab
}

/// mainThreadEditorTabs.ts for a `DiffEditorInput` of text: TabInputKind.TextDiffInput, the id from both sides'
/// resources (`supportSideBySide: BOTH`, modified first), dirty when the modified model is.
fn diff_tab_dto(group: u32, editor: &OpenEditor, diff: &DiffInput, active: bool, dirty: bool) -> Value {
    let (original, modified) = (uri_string(&diff.original.scheme, &diff.original.path), uri_string(&diff.modified.scheme, &diff.modified.path));
    let uri = |side: &crate::diff_editor::Side| uri_value(&side.scheme, &side.path);
    // A `CustomEditorDiffInput` is a webview input (TabInputKind.WebviewEditorInput); a `DiffEditorInput` of
    // custom editor sides is no text diff (TabInputKind.UnknownInput).
    let (id, input, editor_id) = match &diff.custom {
        Some(custom) if custom.inline => (format!("{group}~{0}-workbench.editors.customDiffEditor-{modified}-{original} ", custom.view_type), json!({ "kind": 7, "viewType": custom.view_type }), custom.view_type.as_str()),
        Some(_) => (format!("{group}~default-workbench.editors.diffEditorInput-{modified}-{original} "), json!({ "kind": 0 }), "default"),
        None => (format!("{group}~default-workbench.editors.diffEditorInput-{modified}-{original} "), json!({ "kind": 2, "original": uri(&diff.original), "modified": uri(&diff.modified) }), "default"),
    };
    json!({
        "id": id,
        "label": diff.name(),
        "input": input,
        "editorId": editor_id,
        "isActive": active,
        "isPinned": editor.sticky,
        "isPreview": editor.preview,
        "isDirty": dirty,
    })
}

/// What a search editor's tab shows the extension host: `SearchEditorInput.getName` and its resource, the backing
/// file's URI or the model's.
#[derive(Clone, PartialEq, Debug)]
pub struct SearchTab {
    pub label: String,
    pub resource: String,
}

pub struct WebviewTab {
    pub label: String,
    /// `mainThreadWebview-<viewType>`, a custom editor's own view type.
    pub view_type: String,
    /// A custom editor's resource.
    pub custom_resource: Option<Value>,
    /// A custom text editor, whose tab is its resource's text model.
    pub custom_text: bool,
}


#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{Receiver, channel};

    use super::*;
    use crate::editor::{Indentation, TextDocument, Viewport};

    fn document(path: &str, language_id: &str) -> TextDocument {
        TextDocument {
            scheme: "file".into(),
            path: PathBuf::from(path),
            lines: vec!["héllo".into(), String::new()],
            eol: "\n",
            encoding: "utf8".into(),
            language_id: language_id.into(),
            indentation: Indentation { tab_size: 4, indent_size: None, insert_spaces: true },
            off_side: false,
            folding_markers: None,
            word_pattern: None,
            block_comment: None,
            too_large_for_tokenization: false,
            too_large_for_syncing: false,
            open_error: None,
            tokens: Default::default(),
        }
    }

    /// The messages sent, without the view columns (`$acceptEditorPositionData`), which one test checks.
    fn drain(receiver: &Receiver<HostMessage>) -> Vec<HostMessage> {
        receiver.try_iter().filter(|message| message.method != "$acceptEditorPositionData").collect()
    }

    /// uriIdentityService.test.ts 'extUri (isEqual)' with the disk's path casing ignored.
    #[test]
    fn a_file_in_another_case_finds_the_editor_opened_first() {
        let mut group = EditorGroup::default();
        group.open(document("/w/Readme.md", "markdown"), false);
        assert_eq!(group.find("file", std::path::Path::new("/w/README.md")), Some(0));
        assert_eq!(group.find("file", std::path::Path::new("/w/Readme.md")), Some(0));
        assert_eq!(group.find("file", std::path::Path::new("/W2/readme.md")), None);
        assert_eq!(group.find(files::user_data::SCHEME, std::path::Path::new("/w/Readme.md")), None);
    }

    #[test]
    fn sends_documents_editors_tabs_and_language_activation_as_they_change() {
        let (sender, receiver) = channel();
        let mut sync = HostSync::new(sender);
        let mut group = EditorGroup::default();
        group.viewport = Viewport { width: 400., height: 360., char_width: 7.2, line_height: 18., sticky_scroll_lines: 5, top_whitespace: 0., stop_rendering_line_after: None, vertical_scrollbar_width: 14., horizontal_scrollbar_height: 12., scroll_beyond_last_line: true };

        group.open(document("/w/a b.txt", "plaintext"), false);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let sent = drain(&receiver);
        let methods: Vec<_> = sent.iter().map(|message| message.method).collect();
        assert_eq!(methods, ["$activateByEvent", "$activateByEvent", "$acceptTabOperation", "$acceptDocumentsAndEditorsDelta"]);
        assert_eq!(sent[0].args, [json!("onLanguage:plaintext"), json!(0)]);
        let delta = &sent[3].args[0];
        assert_eq!(delta["addedDocuments"][0]["lines"], json!(["héllo", ""]));
        assert_eq!(delta["addedEditors"][0]["id"], "vs.editor.ICodeEditor:1,$model1");
        assert_eq!(delta["addedEditors"][0]["visibleRanges"][0]["endLineNumber"], 2);
        assert_eq!(delta["newActiveEditor"], "vs.editor.ICodeEditor:1,$model1");
        assert!(delta.get("removedEditors").is_none());
        let operation = &sent[2].args[0];
        assert_eq!((operation["kind"].clone(), operation["index"].clone()), (json!(TAB_OPEN), json!(0)));
        let tab = &operation["tabDto"];
        assert_eq!(tab["id"], "0~default-workbench.editors.files.fileEditorInput-file:///w/a%20b.txt ");
        assert_eq!(tab["isActive"], true);

        // A second document of the same language needs no activation; the editor switches models.
        group.open(document("/w/b.txt", "plaintext"), true);
        group.active_mut().unwrap().move_to(Position::new(0, 2), false);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let sent = drain(&receiver);
        let methods: Vec<_> = sent.iter().map(|message| message.method).collect();
        assert_eq!(methods, ["$acceptTabOperation", "$acceptTabOperation", "$acceptDocumentsAndEditorsDelta"]);
        let delta = &sent[2].args[0];
        assert_eq!(delta["removedEditors"], json!(["vs.editor.ICodeEditor:1,$model1"]));
        assert_eq!(delta["addedEditors"][0]["selections"][0]["positionColumn"], 3);
        assert_eq!((sent[0].args[0]["kind"].clone(), sent[0].args[0]["tabDto"]["isActive"].clone()), (json!(TAB_UPDATE), json!(false)));
        assert_eq!((sent[1].args[0]["kind"].clone(), sent[1].args[0]["index"].clone()), (json!(TAB_OPEN), json!(1)));
        assert_eq!(sent[1].args[0]["tabDto"]["isPreview"], true);

        group.close(1);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let sent = drain(&receiver);
        assert_eq!((sent[0].args[0]["kind"].clone(), sent[0].args[0]["index"].clone()), (json!(TAB_CLOSE), json!(1)));
        assert_eq!((sent[1].args[0]["kind"].clone(), sent[1].args[0]["tabDto"]["isActive"].clone()), (json!(TAB_UPDATE), json!(true)));
        let delta = &sent[2].args[0];
        assert_eq!(delta["removedDocuments"][0]["path"], "/w/b.txt");
        assert_eq!(delta["newActiveEditor"], "vs.editor.ICodeEditor:1,$model1");

        group.close(0);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let delta = &drain(&receiver)[1].args[0];
        assert_eq!(delta["newActiveEditor"], Value::Null);
        assert!(delta.get("addedEditors").is_none());
    }

    /// rscode#535: an extension resolved `..` of the Welcome page's URI and asked for a recursive watch of the
    /// filesystem root, because the page reached it as a document.
    #[test]
    fn the_welcome_page_is_no_document_and_no_text_editor() {
        let (sender, receiver) = channel();
        let mut sync = HostSync::new(sender);
        let mut group = EditorGroup::default();
        let mut welcome = document("vscode_getting_started_page", "plaintext");
        welcome.scheme = crate::workbench::welcome_page::WALKTHROUGH_SCHEME.into();
        group.open(welcome, false);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let sent = drain(&receiver);
        let methods: Vec<_> = sent.iter().map(|message| message.method).collect();
        // Its tab reaches the host (mainThreadEditorTabs.ts), its document and its editor do not, so no language
        // activation and no delta are sent either.
        assert_eq!(methods, ["$acceptTabOperation"]);
    }

    /// model.ts `shouldSynchronizeModel`: a model over the sync limit never reaches the host, nor its editor, its
    /// cursor, saves or dirty state; its tab still does.
    #[test]
    fn a_model_over_the_sync_limit_stays_out_of_the_host() {
        let (sender, receiver) = channel();
        let mut sync = HostSync::new(sender);
        let mut group = EditorGroup::default();
        group.open(TextDocument { too_large_for_syncing: true, ..document("/w/huge.log", "log") }, false);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let methods: Vec<_> = drain(&receiver).iter().map(|message| message.method).collect();
        assert_eq!(methods, ["$acceptTabOperation"]);
        assert!(!sync.has_document(group.active().unwrap()));
        sync.send_selection(group.active().unwrap(), "keyboard");
        sync.send_saved(&group, group.active().unwrap(), false);
        assert!(drain(&receiver).is_empty());

        let change = group.active_mut().unwrap().type_text("!").unwrap();
        sync.send_model_change(&group, group.active().unwrap(), &change);
        let sent = drain(&receiver);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].method, "$acceptTabOperation");
        assert_eq!(sent[0].args[0]["tabDto"]["isDirty"], true);

        // A small file opened beside it is synced as before.
        group.open(document("/w/small.log", "log"), false);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let sent = drain(&receiver);
        let delta = &sent.iter().find(|message| message.method == "$acceptDocumentsAndEditorsDelta").unwrap().args[0];
        assert_eq!(delta["addedDocuments"].as_array().unwrap().len(), 1);
        assert_eq!(delta["addedDocuments"][0]["uri"]["path"], "/w/small.log");
    }

    #[test]
    fn the_sync_limit_is_50_mb_of_utf16_units() {
        assert!(!crate::editor::too_large_for_syncing(&"a".repeat(50 * 1024 * 1024)));
        assert!(crate::editor::too_large_for_syncing(&"a".repeat(50 * 1024 * 1024 + 1)));
        // 3 UTF-8 bytes, one UTF-16 unit each: 60 MB of bytes, 20 M units.
        assert!(!crate::editor::too_large_for_syncing(&"日".repeat(20 * 1024 * 1024)));
    }

    #[test]
    fn a_split_sends_both_groups_with_an_editor_each_on_one_document() {
        let (sender, receiver) = channel();
        let mut sync = HostSync::new(sender);
        let mut group = EditorGroup::default();
        group.open(document("/w/a.txt", "plaintext"), false);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        drain(&receiver);
        let second = group.add_group(true);
        group.activate_group(second);
        group.columns = vec![0, second];
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let mut sent: Vec<HostMessage> = receiver.try_iter().collect();
        let methods: Vec<_> = sent.iter().map(|message| message.method).collect();
        assert_eq!(methods, ["$acceptEditorTabModel", "$acceptDocumentsAndEditorsDelta", "$acceptEditorPositionData"]);
        // mainThreadEditors.ts `_getTextEditorPositionData`: both editors with their group's column.
        let mut columns: Vec<Value> = sent.remove(2).args[0].as_object().unwrap().values().cloned().collect();
        columns.sort_by_key(|column| column.as_u64());
        assert_eq!(columns, [json!(0), json!(1)]);
        let delta = &sent[1].args[0];
        assert!(delta.get("addedDocuments").is_none());
        assert_eq!(delta["addedEditors"].as_array().unwrap().len(), 1);
        assert_eq!(delta["addedEditors"][0]["editorPosition"], 1);
        assert_eq!(delta["newActiveEditor"], delta["addedEditors"][0]["id"]);
        let model = &sent[0].args[0];
        assert_eq!((model[0]["groupId"].clone(), model[0]["isActive"].clone(), model[1]["groupId"].clone(), model[1]["viewColumn"].clone()), (json!(0), json!(false), json!(second), json!(1)));
        assert_eq!(model[1]["tabs"][0]["id"], format!("{second}~default-workbench.editors.files.fileEditorInput-file:///w/a.txt "));

        group.close(0);
        group.activate_group(0);
        group.remove_group(second);
        group.columns = Vec::new();
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let sent = drain(&receiver);
        assert_eq!(sent[0].method, "$acceptEditorTabModel");
        assert_eq!(sent[1].args[0]["removedEditors"].as_array().unwrap().len(), 1);
        assert!(sent[1].args[0].get("removedDocuments").is_none());
    }

    /// An edit of the active editor as model_events.rs sends it: the change, then the selection.
    fn send_edit(sync: &mut HostSync, group: &EditorGroup, change: &ContentChanged) {
        sync.send_model_change(group, group.active().unwrap(), change);
        sync.send_selection(group.active().unwrap(), "keyboard");
    }

    #[test]
    fn sends_content_changes_with_the_dirty_state_when_it_flips() {
        let (sender, receiver) = channel();
        let mut sync = HostSync::new(sender);
        let mut group = EditorGroup::default();
        group.open(document("/w/a.txt", "plaintext"), true);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        drain(&receiver);
        let editor = group.active_mut().unwrap();
        editor.move_to(Position::new(0, 5), false);
        let change = editor.type_text("!").unwrap();
        send_edit(&mut sync, &group, &change);
        let sent = drain(&receiver);
        let methods: Vec<_> = sent.iter().map(|message| message.method).collect();
        assert_eq!(methods, ["$acceptModelChanged", "$acceptDirtyStateChanged", "$acceptTabOperation", "$acceptEditorPropertiesChanged"]);
        let event = &sent[0].args[1];
        assert_eq!(event["changes"][0]["range"], json!({ "startLineNumber": 1, "startColumn": 6, "endLineNumber": 1, "endColumn": 6 }));
        assert_eq!((event["changes"][0]["rangeOffset"].clone(), event["versionId"].clone()), (json!(5), json!(2)));
        assert_eq!(event["detailedReason"], json!({ "source": "cursor", "kind": "type", "detailedSource": "keyboard" }));
        assert_eq!(sent[0].args[2], true);
        let tab = &sent[2].args[0]["tabDto"];
        assert_eq!((tab["isDirty"].clone(), tab["isPreview"].clone()), (json!(true), json!(false)));
        assert_eq!(sent[3].args[1]["selections"]["selections"][0]["positionColumn"], 7);

        // Still dirty: no dirty state or tab update.
        let change = group.active_mut().unwrap().type_text("?").unwrap();
        send_edit(&mut sync, &group, &change);
        assert_eq!(drain(&receiver).len(), 2);

        let change = group.active_mut().unwrap().undo().unwrap();
        send_edit(&mut sync, &group, &change);
        let sent = drain(&receiver);
        assert_eq!((sent[0].args[1]["isUndoing"].clone(), sent[0].args[1]["detailedReason"].clone()), (json!(true), json!({ "source": "applyEdits" })));
        assert_eq!(sent[1].args[1], false);
    }

    /// The real host on Bun takes every message of an open, an edit and a save without an error reply,
    /// and TypeScript reports diagnostics for the text the edit made.
    #[test]
    #[ignore = "starts the extension host: VSCODE_GPUI_EXTENSIONS=<built extensions> cargo gc test -p app -- --ignored live_host"]
    fn live_host_takes_edits_and_typescript_sees_the_new_text() {
        use exthost::rpc::Arg;
        use exthost::scan::scan_builtin_extensions;
        use exthost::session::{Session, SessionPaths, init_data, workspace_data};
        use exthost::{ExtensionHost, HostOptions, Runtime};
        use std::time::{Duration, Instant};

        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let folder = std::env::temp_dir().join(format!("code-gpui-live-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("src/main.ts"), "export const answer = 42;\n").unwrap();
        // Built extensions, as main.rs reads them; port/tools/ui/pixel-check points this at the reference checkout.
        let extensions_dir = std::env::var_os("VSCODE_GPUI_EXTENSIONS").map(PathBuf::from).unwrap_or_else(|| app_root.join("extensions"));
        let extensions = scan_builtin_extensions(&extensions_dir).unwrap();
        let user_data = folder.join(".user-data");
        let workspace = config::workspace::Workspace::folder(folder.clone());
        let paths = SessionPaths { app_root: &app_root, user_data: &user_data, workspace: Some(&workspace) };
        let init = init_data(&paths, &extensions, "1.147.0");
        let entry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../out-exthost/bootstrap-exthost.js");
        let host = ExtensionHost::start(HostOptions { runtime: Runtime::Bun, entry: &entry, extra_env: vec![], extra_args: vec![], inbox: Default::default() }, &init).unwrap();
        let mut session = Session::new(host);
        session.start(&extensions, Some(workspace_data(&init, &workspace))).unwrap();

        let (sender, receiver) = channel();
        let mut sync = HostSync::new(sender);
        let forward = |session: &mut Session| {
            for message in receiver.try_iter() {
                let args = message.args.into_iter().map(Arg::Json).collect();
                session.call(message.proxy, message.method, args, Duration::from_secs(30)).unwrap_or_else(|error| panic!("{error:#}"));
            }
        };
        let diagnostics = |session: &Session| session.log.host_calls.get("MainThreadDiagnostics.$changeMany").copied().unwrap_or(0);
        let pump_until = |session: &mut Session, seconds: u64, done: &dyn Fn(&Session) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(seconds);
            while !done(session) && Instant::now() < deadline {
                session.pump(Duration::from_millis(100)).unwrap();
            }
        };

        let languages = crate::languages::Languages::new(&extensions);
        let mut group = EditorGroup::default();
        group.open(TextDocument::read(&folder.join("src/main.ts"), &languages, &crate::default_settings().lock().unwrap()).unwrap(), false);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        forward(&mut session);
        pump_until(&mut session, 20, &|session| session.log.activated.iter().any(|id| id == "vscode.typescript-language-features"));
        assert!(session.log.activated.iter().any(|id| id == "vscode.typescript-language-features"), "{:#?}", session.log.activation_errors);
        // Whatever TypeScript reports for the clean file comes first.
        pump_until(&mut session, 10, &|_| false);
        let before = diagnostics(&session);

        let editor = group.active_mut().unwrap();
        editor.move_to(Position::new(1, 0), false);
        let change = editor.type_text("const broken: number = 'text';\n").unwrap();
        send_edit(&mut sync, &group, &change);
        forward(&mut session);
        pump_until(&mut session, 60, &|session| diagnostics(session) > before);
        assert!(diagnostics(&session) > before, "no diagnostics after the edit; console: {:#?}", session.log.console);

        let was_dirty = group.active().unwrap().is_dirty();
        let editor = group.active_mut().unwrap();
        std::fs::write(&editor.document().path, editor.saved_bytes()).unwrap();
        editor.mark_saved();
        sync.send_saved(&group, group.active().unwrap(), was_dirty);
        forward(&mut session);
        assert!(!session.log.console.iter().any(|line| line.starts_with("[unexpected]")), "{:#?}", session.log.console);
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn sends_the_color_theme_type_the_host_reads() {
        let (sender, receiver) = channel();
        HostSync::new(sender).send_color_theme(ThemeKind::HighContrastLight);
        let sent = drain(&receiver);
        assert_eq!((sent[0].proxy, sent[0].method), ("ExtHostTheming", "$onColorThemeChange"));
        assert_eq!(sent[0].args, [json!("hcLight")]);
    }

    #[test]
    fn sends_the_registered_language_ids_plaintext_first() {
        let (sender, receiver) = channel();
        HostSync::new(sender).send_language_ids(&crate::languages::Languages::new(&[]));
        let sent = drain(&receiver);
        assert_eq!((sent[0].proxy, sent[0].method), ("ExtHostLanguages", "$acceptLanguageIds"));
        assert_eq!(sent[0].args[0][0], json!("plaintext"));
    }

    #[test]
    fn an_editor_placeholder_is_a_tab_without_a_document() {
        let (sender, receiver) = channel();
        let mut sync = HostSync::new(sender);
        let mut group = EditorGroup::default();
        group.open(TextDocument { open_error: Some(crate::editor::OpenError::Failed), ..document("/w/a.bin", "plaintext") }, false);
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let sent = drain(&receiver);
        assert!(!sent.iter().any(|message| message.method == "$acceptDocumentsAndEditorsDelta"));
        let tab = &sent.iter().find(|message| message.method == "$acceptTabOperation").unwrap().args[0]["tabDto"];
        assert_eq!(tab["input"]["kind"], 1);
    }

    #[test]
    fn a_search_editor_tab_has_its_name_and_an_unknown_input() {
        let (sender, receiver) = channel();
        let mut sync = HostSync::new(sender);
        let mut group = EditorGroup::default();
        group.open(TextDocument { scheme: "search-editor".into(), path: PathBuf::from("/1"), ..document("/1", "search-result") }, false);
        sync.search_tabs.insert(PathBuf::from("/1"), SearchTab { label: "Search: hello".into(), resource: "file:///w/a.code-search".into() });
        sync.send_changes(&group, &|editor| options(editor, &crate::default_settings().lock().unwrap(), 1), &|_| false);
        let sent = drain(&receiver);
        let tab = &sent.iter().find(|message| message.method == "$acceptTabOperation").unwrap().args[0]["tabDto"];
        let type_id = "workbench.editorinputs.searchEditorInput";
        assert_eq!(tab["label"], "Search: hello");
        assert_eq!(tab["editorId"], type_id);
        assert_eq!(tab["input"], json!({ "kind": 0 }));
        assert_eq!(tab["id"], format!("0~{type_id}-{type_id}-file:///w/a.code-search "));
    }

    /// mainThreadDocumentsAndEditors.ts `_updateState` lists every code editor with a model: a side by side editor's
    /// secondary side is a text editor too, without a column (`SideBySideEditor.getControl` is the primary's).
    #[test]
    fn both_sides_of_a_side_by_side_editor_are_visible_text_editors() {
        let sync = HostSync::new(channel().0);
        let mut group = EditorGroup::default();
        group.open(document("/w/settings.json", "jsonc"), false);
        let (primary, entry) = (group.id, group.active_tab().unwrap().model_id);
        let side = group.add_side_group(entry);
        group.activate_group(side);
        group.open(document("/defaultsettings/settings.json", "jsonc"), false);
        let editors = |group: &EditorGroup| sync.text_editors(group).iter().map(|(column, editor, _)| (*column, editor.document().path.clone())).collect::<Vec<_>>();
        let expected = [(Some(0), PathBuf::from("/w/settings.json")), (None, PathBuf::from("/defaultsettings/settings.json"))];
        assert_eq!(editors(&group), expected, "the secondary side active");
        group.activate_group(primary);
        assert_eq!(editors(&group), expected, "the primary side active");
    }
}
