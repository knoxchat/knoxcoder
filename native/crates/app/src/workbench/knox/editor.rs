// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The workbench as Knox sees it (`knox_host::Editor`). Knox runs on its own threads: each call goes to the window as a
//! job, which answers through a channel.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use config::service::{Settings, Target};
use exthost::main_thread_secret_state::MainThreadSecretState;
use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{Context, PromptLevel, Window};
use knox_host::Editor;
use knox_host::editor::{Breakpoint, ChatState, DebugSession, Diagnostic, DiffEvent, Excerpt, FileDialog, FinishedCommand, Input, InsertedText, Marks, Pick, PickItem, Progress, Provider, Selection, ShowDiff, ShowDocument, StartDiff, StartedDiff, StatusItem, Tab, TextProvider, ToolChoices, WindowEvent};
use knox_types::{CurrentFile, DebugThread, DiffLine, IdeInfo, Position, Problem, ProblemSeverity, Range, TerminalOptions, ToastType, ToolSetting};
use knox_view::persist::{SavedUi, keys};
use knox_view::tools::permission::runs_programs;
use search::ripgrep::Cancellation;
use serde_json::{Value, json};
use storage::Storage;

use super::KNOX_SCHEME;
use super::checkpoints::{ReadMarks, ShownProgress, WindowEvents};
use super::output::{self, Channels};
use super::services::Reports;
use crate::anything_quick_access::file_search_results;
use crate::commands::Outcome;
use crate::debug::BreakpointData;
use crate::dialog::{InTests, show_message_box_custom};
use crate::editor::{OpenEditor, TextDocument};
use crate::markers::{Marker, ReadOptions};
use crate::notifications::Severity;
use crate::quick_input::{self, Entry, Item, Kind, QuickInput};
use crate::terminal::ShellLaunchConfig;
use crate::uri::Uri;
use crate::workbench::Workbench;
use crate::workbench::debug_task_runner::DebugTasks;
use crate::workbench::explorer_actions::confirm;
use crate::workbench::host_requests::uri_parts;
use crate::workbench::quick_access::workspace_symbols;
use crate::workbench::auto_save::SaveReason;
use crate::workbench::bulk_text_edits::CHANGED_MEANWHILE;
use crate::workbench::rename;
use crate::workbench::text_files::SaveOptions;

/// `knoxVirtualDocumentScheme`: read-only texts without a file.
pub(in crate::workbench) const VIRTUAL_SCHEME: &str = "knoxchat";
/// The extension id Knox had in 2.x: its secrets and its storage folder are below it.
pub(in crate::workbench) const EXTENSION_ID: &str = "vscode.knox";

/// `SIDE_GROUP`: `ViewColumn.Beside`.
const SIDE_GROUP: i64 = -2;

pub(super) type Job = Box<dyn FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) + Send>;
type Listener = Arc<dyn Fn(String) + Send + Sync>;

/// Who wants to hear of another active text editor, and the last one they heard of.
#[derive(Default)]
pub(super) struct ActiveFile {
    listeners: Mutex<Vec<Listener>>,
    /// With the group that shows it: another editor of the same file is another active one.
    uri: Mutex<Option<(u32, String)>>,
}

pub(super) struct WorkbenchEditor {
    jobs: mpsc::UnboundedSender<Job>,
    settings: Arc<Mutex<Settings>>,
    /// The folder with `User/globalStorage/storage.json`, which has the machine's id, and the secrets of 2.x.
    user_data: PathBuf,
    /// The default profile's.
    application: Arc<Mutex<Storage>>,
    active_file: Arc<ActiveFile>,
    setting_listeners: SettingListeners,
    events: Arc<WindowEvents>,
    reports: Arc<Reports>,
    trusted: Arc<AtomicBool>,
    files: files::watcher::FileChangesSubscription,
    texts: crate::native_providers::TextProviders,
    channels: Channels,
}

/// Who wants to hear of a setting, by its key.
pub(super) type SettingListeners = Arc<Mutex<Vec<(&'static str, Arc<dyn Fn() + Send + Sync>)>>>;

#[derive(Default)]
struct CancelOnDrop(Arc<Cancellation>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn message(error: &Value) -> anyhow::Error {
    anyhow!("{}", error["message"].as_str().or_else(|| error.as_str()).unwrap_or("Unknown error"))
}

fn components(uri: &str) -> Result<Value> {
    Uri::parse(uri).map(|uri| uri.to_json()).map_err(anyhow::Error::msg)
}

fn changed_file(change: &files::watcher::Change) -> (PathBuf, knox_host::editor::ChangeType) {
    use files::watcher::ChangeType;
    let kind = match change.kind {
        ChangeType::Added => knox_host::editor::ChangeType::Created,
        ChangeType::Updated => knox_host::editor::ChangeType::Modified,
        ChangeType::Deleted => knox_host::editor::ChangeType::Deleted,
    };
    (change.path.clone(), kind)
}

fn quick_pick(pick: Pick, checked: &[usize]) -> QuickInput {
    let mut input = QuickInput::new(0, Kind::QuickPick);
    input.title = pick.title;
    input.placeholder = Some(pick.placeholder);
    input.match_on_description = true;
    input.match_on_detail = true;
    let item = |(handle, item): (usize, PickItem)| Entry::Item(Item { handle: handle as i64, label: item.label, description: item.description, detail: item.detail, picked: checked.contains(&handle), ..Item::default() });
    input.set_items(pick.items.into_iter().enumerate().map(item).collect());
    input
}

/// What the user has set for the tools. The views save every tool that runs no program as allowed without a question, also when the
/// user has never looked at it, so only for the others does that say what the user wants. For those of 2.x it does not, which
/// `SavedUi` knows.
pub(super) fn tool_choices(saved: Option<&str>) -> ToolChoices {
    let saved = SavedUi::from_storage(saved);
    let mut settings = saved.tool_settings.unwrap_or_default();
    settings.retain(|tool, setting| *setting != ToolSetting::AllowedWithoutPermission || runs_programs(tool));
    ToolChoices { settings, excluded_groups: saved.excluded_groups.unwrap_or_default() }
}

fn system_dialog(dialog: FileDialog) -> crate::file_dialog::FileDialog {
    crate::file_dialog::FileDialog { title: dialog.title, button_label: dialog.button, filters: dialog.filters, default_path: dialog.default_path, ..Default::default() }
}

pub(super) async fn answer(outcome: Outcome) -> Result<Value> {
    let result = match outcome {
        Outcome::Ready(result) => result,
        Outcome::Pending(receiver) => receiver.await.map_err(|_| anyhow!("Canceled"))?,
    };
    result.map_err(|error| message(&error))
}

pub(super) fn uri_text(editor: &OpenEditor) -> String {
    Uri::from_json(&editor.document().uri()).map_or_else(|_| editor.document().uri_string(), |uri| uri.to_string(false))
}

pub(super) fn text_of(document: &TextDocument) -> String {
    document.lines.join(document.eol)
}

pub(super) fn problem(marker: &Marker) -> Problem {
    let position = |line: usize, column: usize| Position { line: line.saturating_sub(1) as u32, character: column.saturating_sub(1) as u32 };
    let severity = match marker.severity {
        8 => ProblemSeverity::Error,
        4 => ProblemSeverity::Warning,
        2 => ProblemSeverity::Info,
        _ => ProblemSeverity::Hint,
    };
    Problem {
        filepath: marker.resource.clone(),
        range: Range { start: position(marker.start_line, marker.start_column), end: position(marker.end_line, marker.end_column) },
        message: marker.message.clone(),
        severity: Some(severity),
    }
}

/// The `globalState` of Knox, which 2.x kept for the default profile; an account belongs to all of them.
fn stored_state(storage: &Storage) -> serde_json::Map<String, Value> {
    storage.get(EXTENSION_ID).and_then(|state| serde_json::from_str(state).ok()).unwrap_or_default()
}

/// Runs on a thread of its own: the system may ask the user to unlock the keychain.
async fn with_keychain<T: Send + 'static>(user_data: PathBuf, run: impl FnOnce(&mut MainThreadSecretState) -> Result<T, String> + Send + 'static) -> Result<T> {
    let result = tokio::task::spawn_blocking(move || {
        exthost::electron_secrets::import_once(&user_data);
        run(&mut MainThreadSecretState::keychain().map_err(|error| error.to_string())?)
    });
    result.await?.map_err(anyhow::Error::msg)
}

impl WorkbenchEditor {
    pub fn new(workbench: &Workbench, user_data: PathBuf) -> (Self, mpsc::UnboundedReceiver<Job>) {
        let (jobs, receiver) = mpsc::unbounded();
        let (settings, application) = (workbench.settings.clone(), workbench.application_storage.clone());
        let (events, listeners) = (workbench.knox.events.clone(), workbench.knox.setting_listeners.clone());
        let tell = events.clone();
        // On the watcher's thread.
        let files = workbench.file_changes.subscribe(move |changes| tell.tell(&WindowEvent::Files(changes.iter().map(changed_file).collect())));
        let (texts, channels) = (workbench.host.native_texts.clone(), Channels::new(&user_data));
        (Self { jobs, settings, user_data, application, active_file: workbench.knox.active_file.clone(), setting_listeners: listeners, events, reports: workbench.knox.reports.clone(), trusted: workbench.workspace_trust.trust_flag(), files, texts, channels }, receiver)
    }

    pub fn jobs(&self) -> mpsc::UnboundedSender<Job> {
        self.jobs.clone()
    }

    /// Does `job` on the window's thread; an error once the window is closed.
    async fn run<T: Send + 'static>(&self, job: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) -> T + Send + 'static) -> Result<T> {
        let (reply, answer) = oneshot::channel();
        let job: Job = Box::new(move |workbench, window, cx| {
            // Nobody waits any more when the tool was cancelled.
            let _ = reply.send(job(workbench, window, cx));
        });
        self.jobs.unbounded_send(job).map_err(|_| anyhow!("The window is closed"))?;
        answer.await.map_err(|_| anyhow!("The window is closed"))
    }

    async fn write_setting(&self, target: Target, key: &str, value: Option<Value>) -> Result<()> {
        let mut request = json!({ "target": target as u64, "key": key });
        if let Some(value) = value {
            request["value"] = value;
        }
        self.run(move |workbench, _, cx| workbench.update_configuration(&request, cx)).await?.map_err(anyhow::Error::msg)
    }

    async fn command(&self, command: &str, args: Vec<Value>) -> Result<Value> {
        let command = command.to_owned();
        answer(self.run(move |workbench, window, cx| workbench.execute_command(&command, args, window, cx)).await?).await
    }
}

#[async_trait::async_trait]
impl Editor for WorkbenchEditor {
    async fn info(&self) -> Result<IdeInfo> {
        Ok(IdeInfo {
            ide_type: "vscode".into(),
            name: crate::product::name_long().into(),
            version: crate::VERSION.to_string(),
            remote_name: "local".into(),
            extension_version: crate::product::display_version(),
        })
    }

    async fn machine_id(&self) -> Result<String> {
        let state = storage::state::FileStorage::open(&self.user_data.join("User/globalStorage/storage.json"));
        state.get_item("telemetry.machineId").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| anyhow!("The machine has no id yet"))
    }

    fn setting(&self, key: &str) -> Value {
        self.settings.lock().unwrap().get_value(Some(key), &Default::default()).unwrap_or_default()
    }

    fn on_did_change_setting(&self, key: &'static str, callback: Arc<dyn Fn() + Send + Sync>) {
        self.setting_listeners.lock().unwrap().push((key, callback));
    }

    async fn set_setting(&self, key: &str, value: Option<Value>) -> Result<()> {
        // `ConfigurationTarget.Global`.
        self.write_setting(Target::User, key, value).await
    }

    fn has_workspace_value(&self, key: &str) -> bool {
        self.settings.lock().unwrap().configuration.inspect(key, &Default::default()).workspace.value.is_some()
    }

    async fn set_workspace_setting(&self, key: &str, value: Option<Value>) -> Result<()> {
        self.write_setting(Target::Workspace, key, value).await
    }

    fn on_did_insert_text(&self, callback: InsertedText) {
        self.events.listen_to_text(callback);
    }

    async fn has_extension(&self, id: &str) -> Result<bool> {
        let id = id.to_owned();
        self.run(move |workbench, _, _| workbench.extensions.iter().any(|extension| extension.id.eq_ignore_ascii_case(&id))).await
    }

    async fn is_extension_active(&self, id: &str) -> Result<bool> {
        Ok(crate::perf::activation(id).is_some())
    }

    async fn workspace_state(&self, key: &str) -> Result<Option<String>> {
        let key = key.to_owned();
        self.run(move |workbench, _, _| workbench.workspace_storage.lock().unwrap().get(&key).map(str::to_owned)).await
    }

    async fn page_state(&self, key: &str) -> Result<Option<Value>> {
        let key = key.to_owned();
        self.run(move |workbench, _, _| stored_state(&workbench.workspace_storage.lock().unwrap()).remove(&key)).await
    }

    async fn set_page_state(&self, key: &str, value: Value) -> Result<()> {
        let key = key.to_owned();
        self.run(move |workbench, _, _| {
            let mut storage = workbench.workspace_storage.lock().unwrap();
            let mut state = stored_state(&storage);
            state.insert(key, value);
            storage.set(EXTENSION_ID, Value::Object(state).to_string());
        })
        .await
    }

    fn on_window_event(&self, callback: Arc<dyn Fn(&WindowEvent) + Send + Sync>) {
        self.events.listen(callback);
    }

    fn follow_edits(&self, on: bool) {
        self.events.edits.store(on, std::sync::atomic::Ordering::Relaxed);
    }

    fn is_watched(&self, folder: &Path) -> bool {
        self.files.covers_flat(folder)
    }

    async fn workspace_folders(&self) -> Result<Vec<PathBuf>> {
        self.run(|workbench, _, _| workbench.workspace_folders()).await
    }

    async fn tabs(&self) -> Result<Vec<Vec<Tab>>> {
        self.run(|workbench, _, _| {
            // A diff's own document has a scheme of the workbench.
            let tab = |editor: &OpenEditor| Tab { uri: uri_text(editor), pinned: editor.sticky };
            workbench.groups_in_grid_order().into_iter().map(|group| workbench.editors.group_tabs(group).0.iter().map(tab).collect()).collect()
        })
        .await
    }

    async fn active_file(&self) -> Result<Option<CurrentFile>> {
        self.run(|workbench, _, _| {
            let editor = workbench.knox_active_file()?;
            Some(CurrentFile {
                is_untitled: editor.document().scheme == "untitled",
                path: uri_text(editor),
                contents: text_of(&editor.document()),
                cursor_line: editor.selections.first().map(|selection| selection.head.line as u32 + 1),
            })
        })
        .await
    }

    async fn find_files(&self, query: &str, limit: usize) -> Result<Vec<String>> {
        let query = crate::fuzzy_scorer::prepare_query(query);
        // Stops the search when nobody waits for it any more.
        let cancellation = CancelOnDrop::default();
        let search = cancellation.0.clone();
        let list = self.run(move |workbench, _, _| workbench.list_files(search)).await?;
        let found = knox_host::runtime().spawn_blocking(move || file_search_results(&list(), &query)).await?;
        Ok(found.iter().take(limit).map(|path| knox_util::uri::editor_uri(path)).collect())
    }

    fn on_did_change_active_file(&self, callback: Listener) {
        self.active_file.listeners.lock().unwrap().push(callback);
    }

    async fn selection(&self) -> Result<Option<Selection>> {
        self.run(|workbench, _, _| {
            let editor = workbench.knox_active_file()?;
            let selection = editor.selections.first()?;
            let document = editor.document();
            let place = |cursor: crate::editor::cursor::Position| {
                let line: String = document.lines.get(cursor.line).map(|line| line.chars().take(cursor.column).collect()).unwrap_or_default();
                Position { line: cursor.line as u32, character: line.encode_utf16().count() as u32 }
            };
            let range = Range { start: place(selection.start()), end: place(selection.end()) };
            Some(Selection { uri: uri_text(editor), language: document.language_id.clone(), range })
        })
        .await
    }

    async fn insert_text(&self, text: &str) -> Result<()> {
        let text = text.to_owned();
        self.run(move |workbench, _, cx| workbench.insert_for_knox(text, cx)).await
    }

    async fn mark_edit(&self, lines: Option<(String, std::ops::Range<u32>)>) -> Result<()> {
        self.run(move |workbench, _, cx| workbench.mark_edit(lines, cx)).await
    }

    async fn unsaved_documents(&self) -> Result<Vec<String>> {
        self.run(|workbench, _, _| {
            let unsaved = workbench.editors.all_editors().filter(|editor| editor.is_dirty()).map(uri_text);
            unsaved.collect::<std::collections::BTreeSet<_>>().into_iter().collect()
        })
        .await
    }

    async fn visible_documents(&self) -> Result<Vec<String>> {
        self.run(|workbench, _, _| {
            let groups = workbench.groups_in_grid_order();
            groups.into_iter().filter_map(|group| workbench.editors.group_active(group)).map(|(editor, _)| uri_text(editor)).collect::<Vec<_>>()
        })
        .await
    }

    async fn edit_document(&self, uri: &str, edits: Vec<(Range, String)>) -> Result<bool> {
        let uri = components(uri)?;
        self.run(move |workbench, _, cx| workbench.edit_for_knox(&uri, edits, cx)).await
    }

    async fn mark(&self, uri: &str, marks: Vec<Marks>) -> Result<()> {
        let uri = uri.to_owned();
        let marks = marks.into_iter().map(ReadMarks::new).collect();
        self.run(move |workbench, _, cx| workbench.mark_for_knox(&uri, marks, cx)).await
    }

    async fn clear_marks(&self, kinds: &'static [&'static str]) -> Result<()> {
        self.run(move |workbench, _, cx| workbench.clear_marks(kinds, cx)).await
    }

    async fn document_text(&self, uri: &str) -> Result<Option<String>> {
        let uri = components(uri)?;
        self.run(move |workbench, _, _| {
            if let Some(notebook) = workbench.host.notebooks.model(&crate::debug::uri_string(&uri)) {
                return Some(notebook.cells.iter().map(|cell| workbench.cell_text(&cell.uri)).collect::<Vec<_>>().join("\n\n"));
            }
            let (scheme, path) = uri_parts(&uri).ok()?;
            let model = workbench.editors.model(scheme, &path).filter(|model| model.document().open_error.is_none())?;
            Some(text_of(&model.document()))
        })
        .await
    }

    async fn excerpt(&self, uri: &str, lines: std::ops::Range<u32>, max_chars: usize) -> Result<Option<Excerpt>> {
        let uri = components(uri)?;
        self.run(move |workbench, _, _| {
            let (scheme, path) = uri_parts(&uri).ok()?;
            let model = workbench.editors.model(scheme, &path).filter(|model| model.document().open_error.is_none())?;
            let document = model.document();
            // Stops counting where it is too much.
            let mut left = max_chars + 1;
            for line in &document.lines {
                left = left.checked_sub(knox_util::js::len(line) + 1)?;
            }
            let last = document.lines.len().min(lines.end as usize);
            Some(Excerpt { language: document.language_id.to_string(), lines: document.lines[last.min(lines.start as usize)..last].to_vec() })
        })
        .await
    }

    async fn write_document(&self, uri: &str, contents: &str) -> Result<bool> {
        let (uri, contents) = (components(uri)?, contents.to_owned());
        let saved = self
            .run(move |workbench, _, cx| {
                let (scheme, path) = uri_parts(&uri).ok()?;
                let model = workbench.editors.model(scheme, &path).filter(|model| model.document().open_error.is_none())?;
                if text_of(&model.document()) != contents {
                    workbench.update_model(scheme, &path, &contents, false, cx);
                }
                // Also without a change: the file may be gone, or another than the buffer knows so far.
                let options = SaveOptions { force: true, ..SaveOptions::default() };
                Some(workbench.save_model_with(scheme.to_owned(), path, SaveReason::Explicit, options, cx))
            })
            .await?;
        let Some(saved) = saved else { return Ok(false) };
        // A save that fails tells the user itself; the text then stays in the buffer, unsaved.
        saved.await.map_err(|_| anyhow!("Canceled"))
    }

    async fn save_document(&self, uri: &str) -> Result<()> {
        let uri = components(uri)?;
        let saved = self.run(move |workbench, _, cx| workbench.try_save_document(&uri, cx)).await?.map_err(|error| message(&error))?;
        saved.await.map(drop).map_err(|_| anyhow!("Canceled"))
    }

    async fn close_document(&self, uri: &str) -> Result<()> {
        let uri = uri.to_owned();
        self.run(move |workbench, window, cx| workbench.close_for_knox(&uri, window, cx)).await?.map_err(|error| anyhow!(error))
    }

    async fn show_document(&self, request: ShowDocument) -> Result<()> {
        let uri = components(&request.uri)?;
        if request.beside {
            return self.command("_workbench.open", vec![uri, json!([SIDE_GROUP, { "preview": request.preview }])]).await.map(drop);
        }
        self.run(move |workbench, window, cx| {
            workbench.try_open_text_document(&uri, &Value::Null, &Value::Null, false, cx)?;
            let (scheme, path) = uri_parts(&uri)?;
            let shows = |group: &u32| workbench.editors.group_tabs(*group).0.iter().any(|editor| editor.document().is(scheme, &path));
            let column = workbench.groups_in_grid_order().iter().position(shows).or(request.first_group.then_some(0));
            let mut options = json!({ "position": column });
            if let Some(preview) = request.preview {
                options["pinned"] = json!(!preview);
            }
            if let Some(Range { start, end }) = request.selection {
                options["selection"] = json!({ "startLineNumber": start.line + 1, "startColumn": start.character + 1, "endLineNumber": end.line + 1, "endColumn": end.character + 1 });
            }
            workbench.try_show_text_document(&uri, &options, window, cx).map(drop)
        })
        .await?
        .map_err(|error: Value| message(&error))
    }

    async fn show_virtual_document(&self, title: &str, contents: &str) -> Result<()> {
        let (title, contents) = (PathBuf::from(title), contents.to_owned());
        self.run(move |workbench, _, cx| {
            if workbench.editors.model(VIRTUAL_SCHEME, &title).is_some() {
                workbench.update_model(VIRTUAL_SCHEME, &title, &contents, true, cx);
            }
            match workbench.editors.editors.iter().position(|editor| editor.document().is(VIRTUAL_SCHEME, &title)) {
                Some(index) => workbench.editors.activate(index),
                None => {
                    let document = TextDocument::from_text(VIRTUAL_SCHEME, &title, &contents, "utf8".into(), None, &workbench.languages, &workbench.settings.lock().unwrap());
                    workbench.editors.open(document, false);
                }
            }
            workbench.editors_changed(cx);
        })
        .await
    }

    async fn show_new_document(&self, contents: &str, language: &str) -> Result<()> {
        let options = json!({ "content": contents, "language": language });
        self.run(move |workbench, window, cx| {
            let uri = workbench.try_create_document(&options, cx)?;
            workbench.try_show_text_document(&uri, &json!({ "pinned": false }), window, cx).map(drop)
        })
        .await?
        .map_err(|error: Value| message(&error))
    }

    async fn show_diff(&self, diff: ShowDiff) -> Result<()> {
        let sides = [components(&diff.left)?, components(&diff.right)?, json!(diff.title), json!([SIDE_GROUP, { "preview": true }])];
        self.command("_workbench.diff", sides.into()).await.map(drop)
    }

    fn add_text_provider(&self, scheme: &'static str, text: TextProvider) {
        self.texts.add(scheme, text);
    }

    async fn start_diff(&self, request: StartDiff) -> Result<Option<StartedDiff>> {
        self.run(move |workbench, _, cx| workbench.start_inline_diff(request, cx)).await
    }

    async fn drop_diff(&self, id: u64) -> Result<()> {
        self.run(move |workbench, _, cx| workbench.drop_diff(id, cx)).await
    }

    async fn push_diff_lines(&self, id: u64, lines: Vec<DiffLine>) -> Result<bool> {
        self.run(move |workbench, _, cx| workbench.push_diff_lines(id, lines, cx)).await
    }

    async fn finish_diff(&self, id: u64) -> Result<()> {
        self.run(move |workbench, _, cx| workbench.finish_inline_diff(id, cx)).await
    }

    async fn pending_diffs(&self) -> Result<Vec<(String, u32)>> {
        self.run(|workbench, _, _| workbench.pending_diffs()).await
    }

    async fn settle_diff(&self, uri: &str, accept: bool) -> Result<bool> {
        let uri = uri.to_owned();
        self.run(move |workbench, _, cx| workbench.settle_diff(&uri, accept, cx)).await
    }

    fn on_diff_event(&self, callback: Arc<dyn Fn(DiffEvent) + Send + Sync>) {
        let listen = move |workbench: &mut Workbench, _: &mut Window, _: &mut Context<Workbench>| workbench.knox.diffs.listeners.push(callback);
        // A window that is closed has no changes to tell of.
        let _ = self.jobs.unbounded_send(Box::new(listen));
    }

    async fn add_provider(&self, provider: Provider) -> Result<u64> {
        self.run(move |workbench, _, cx| {
            let handle = crate::native_providers::add(provider.answer);
            let mut args = [vec![json!(handle)], provider.args].concat();
            if provider.method == "$registerCodeLensSupport" {
                // The handle of its `onDidChangeCodeLenses`.
                args[2] = json!(handle);
            }
            workbench.language_features.register(provider.method, args);
            workbench.language_providers_changed(provider.method, cx);
            workbench.knox.providers.push(handle);
            if provider.follows_problems {
                workbench.knox.problem_lenses.push(handle);
            }
            handle
        })
        .await
    }

    async fn remove_provider(&self, handle: u64) -> Result<()> {
        self.run(move |workbench, _, cx| {
            crate::native_providers::remove(handle);
            workbench.knox.providers.retain(|known| *known != handle);
            workbench.knox.problem_lenses.retain(|known| *known != handle);
            if let Some(method) = workbench.language_features.unregister(handle) {
                workbench.language_providers_changed(&method, cx);
            }
        })
        .await
    }

    async fn code_lenses_changed(&self, handle: u64) -> Result<()> {
        self.run(move |workbench, _, cx| workbench.code_lens_provider_changed(handle, cx)).await
    }

    async fn run_command(&self, id: &str, args: Vec<Value>) -> Result<Value> {
        let id = id.to_owned();
        answer(self.run(move |workbench, window, cx| workbench.execute_command(&id, args, window, cx)).await?).await
    }

    async fn open_external(&self, url: &str) -> Result<()> {
        let (uri, url) = (components(url)?, url.to_owned());
        answer(self.run(move |workbench, window, cx| workbench.api_open_uri(&[uri, json!(url), json!({})], window, cx)).await?).await.map(drop)
    }

    async fn notify(&self, kind: ToastType, text: &str, actions: &[String]) -> Result<Option<String>> {
        let severity = match kind {
            ToastType::Info => Severity::Info,
            ToastType::Warning => Severity::Warning,
            ToastType::Error => Severity::Error,
        };
        let (text, choices) = (text.to_owned(), actions.to_vec());
        let choice = self.run(move |workbench, _, cx| {
            let choice = workbench.prompt_notification(severity, text, &choices.iter().map(String::as_str).collect::<Vec<_>>());
            cx.notify();
            choice
        });
        let choice = choice.await?;
        if actions.is_empty() {
            return Ok(None);
        }
        // Closed without a choice, the sender is dropped or answers null.
        let index = choice.await.ok().and_then(Result::ok).and_then(|index| index.as_u64());
        Ok(index.and_then(|index| actions.get(index as usize)).cloned())
    }

    async fn pick(&self, pick: Pick) -> Result<Option<usize>> {
        let picked = self.run(move |workbench, window, cx| workbench.choose(quick_pick(pick, &[]), window, cx));
        Ok(answer(Outcome::Pending(picked.await?)).await?.as_u64().map(|index| index as usize))
    }

    async fn pick_many(&self, pick: Pick, checked: &[usize]) -> Result<Option<Vec<usize>>> {
        let checked = checked.to_vec();
        let picked = self.run(move |workbench, window, cx| {
            let mut input = quick_pick(pick, &checked);
            input.can_select_many = true;
            workbench.choose(input, window, cx)
        });
        let picked = answer(Outcome::Pending(picked.await?)).await?;
        Ok(picked.as_array().map(|handles| handles.iter().filter_map(Value::as_u64).map(|index| index as usize).collect()))
    }

    async fn input(&self, input: Input) -> Result<Option<String>> {
        let typed = self.run(move |workbench, window, cx| {
            let mut shown = QuickInput::new(0, Kind::InputBox);
            shown.title = input.title;
            shown.prompt = Some(input.prompt);
            shown.placeholder = input.placeholder;
            shown.input_box.value = input.value;
            shown.password = input.password;
            shown.ignore_focus_out = input.keep_open;
            if input.problem.is_some() {
                shown.validation_message = input.problem;
                shown.severity = quick_input::Severity::Error;
            }
            workbench.ask_input(shown, window, cx)
        });
        Ok(answer(Outcome::Pending(typed.await?)).await?.as_str().map(str::to_owned))
    }

    async fn ask(&self, kind: ToastType, message: &str, buttons: &[String]) -> Result<Option<usize>> {
        let level = match kind {
            ToastType::Info => PromptLevel::Info,
            ToastType::Warning => PromptLevel::Warning,
            ToastType::Error => PromptLevel::Critical,
        };
        let (message, mut labels, choices) = (message.to_owned(), buttons.to_vec(), buttons.len());
        // mainThreadMessageService.ts adds one, which 2.x showed beside its own.
        let cancel = crate::nls::localize_key(Some("vs/workbench/api/browser/mainThreadMessageService#cancel"), "Cancel");
        if ![&*cancel, &knox_host::checkpoints::cancel_label()].iter().any(|cancel| labels.last().is_some_and(|last| last == cancel)) {
            labels.push(cancel.into_owned());
        }
        let pressed = self.run(move |_, window, cx| {
            let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
            crate::dialog::show_message_box(window, crate::dialog::InTests::Refuse, level, &message, None, &labels, None, cx)
        });
        // Without an answer the window closed.
        Ok(pressed.await?.await.ok().map(|(index, _)| index).filter(|index| *index < choices))
    }

    fn progress(&self, title: &str) -> Box<dyn Progress> {
        Box::new(ShownProgress::new(self.jobs(), title))
    }

    async fn confirm_with_detail(&self, message: &str, detail: &str, button: &str) -> Result<bool> {
        let (message, detail, button) = (message.to_owned(), detail.to_owned(), button.to_owned());
        // The dialog of the workbench, because the ones of the systems do not scroll.
        let answered = self.run(move |_, window, cx| {
            let cancel = crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel");
            show_message_box_custom(window, InTests::Refuse, PromptLevel::Warning, &message, Some(&detail), &[&button, &cancel], cx)
        });
        Ok(matches!(answered.await?.await, Ok((0, _))))
    }

    fn tell_extensions(&self, request: Value) {
        let _ = self.jobs.unbounded_send(Box::new(|workbench, _, _| workbench.tell_knox_exports(request)));
    }

    async fn ask_extensions(&self, request: Value) -> Result<Value> {
        answer(self.run(|workbench, _, _| workbench.ask_knox_exports(request)).await?).await
    }

    async fn tool_choices(&self) -> Result<ToolChoices> {
        self.run(|workbench, _, _| tool_choices(workbench.profile_storage.lock().unwrap().get(keys::UI_STATE))).await
    }

    async fn confirm(&self, message: &str, button: &str) -> Result<bool> {
        let (message, button) = (message.to_owned(), button.to_owned());
        let answered = self.run(move |_, window, cx| {
            let (sender, receiver) = oneshot::channel();
            let workbench = cx.weak_entity();
            cx.spawn_in(window, async move |_, cx| {
                let _ = sender.send(confirm(&workbench, cx, PromptLevel::Warning, message, None, &button).await);
            })
            .detach();
            receiver
        });
        // The window closed.
        Ok(answered.await?.await.unwrap_or(false))
    }

    async fn open_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>> {
        let picked = self.run(move |workbench, _, cx| {
            let folder = dialog.folder;
            workbench.show_open_dialog(crate::file_dialog::FileDialog { files: !folder, folders: folder, ..system_dialog(dialog) }, cx)
        });
        Ok(picked.await?.await.unwrap_or_default().into_iter().next())
    }

    async fn save_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>> {
        let picked = self.run(move |workbench, _, cx| workbench.show_save_dialog(system_dialog(dialog), cx));
        Ok(picked.await?.await.unwrap_or_default())
    }

    async fn copy_text(&self, text: &str) -> Result<()> {
        let text = text.to_owned();
        self.run(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text))).await
    }

    async fn chat_state(&self) -> Result<ChatState> {
        self.run(|workbench, window, cx| {
            let has_messages = workbench.knox.views.get(None).is_some_and(|chat| chat.store.read(|state| !state.chat.history.is_empty()));
            ChatState { has_focus: workbench.knox.chat_focus.contains_focused(window, cx), has_messages }
        })
        .await
    }

    async fn show_log(&self) -> Result<()> {
        self.command("workbench.action.showLogs", Vec::new()).await.map(drop)
    }

    fn append_output(&self, channel: &'static str, line: String) {
        self.channels.append(channel, &line);
        if let Some(channel) = self.channels.add(channel) {
            let _ = self.jobs.unbounded_send(Box::new(move |workbench, window, cx| workbench.add_output_channel(channel, window, cx)));
        }
    }

    async fn show_output(&self, channel: &'static str) -> Result<()> {
        let added = self.channels.add(channel);
        self.run(move |workbench, window, cx| {
            if let Some(added) = added {
                workbench.add_output_channel(added, window, cx);
            }
            workbench.reveal_output_channel(&output::id(channel), true, window, cx);
        })
        .await
    }

    fn set_judgments_item(&self, item: Option<StatusItem>) {
        let _ = self.jobs.unbounded_send(Box::new(move |workbench, _, cx| workbench.show_judgments_entry(item, cx)));
    }

    async fn show_status(&self, message: &str, time: std::time::Duration) -> Result<()> {
        let message = message.to_owned();
        self.run(move |workbench, window, cx| workbench.show_status(message, time, window, cx)).await
    }

    async fn run_in_terminal(&self, command: &str, options: TerminalOptions) -> Result<()> {
        let command = command.to_owned();
        self.run(move |workbench, window, cx| workbench.run_in_knox_terminal(&command, options, window, cx)).await
    }

    async fn terminal_text(&self) -> Result<Option<String>> {
        self.run(|workbench, _, _| {
            let view = &workbench.terminal_view;
            let instance = view.instance(view.active_instance_id()?)?;
            let start = instance.commands.last().and_then(|command| command.prompt_line.or(command.command_line));
            Some(instance.text_from(start.unwrap_or(0)))
        })
        .await
    }

    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>> {
        let uri = uri.map(components).transpose()?.map(|uri| crate::debug::uri_string(&uri));
        self.run(move |workbench, _, _| {
            let markers = workbench.diagnostics.service.read(ReadOptions { resource: uri.as_deref(), ..Default::default() });
            markers.iter().map(|marker| problem(marker)).collect()
        })
        .await
    }

    async fn diagnostics(&self, uri: &str) -> Result<Vec<Diagnostic>> {
        let uri = crate::debug::uri_string(&components(uri)?);
        self.run(move |workbench, _, _| workbench.knox_diagnostics(&uri)).await
    }

    fn on_did_change_problems(&self, callback: Arc<dyn Fn(Vec<String>) + Send + Sync>) {
        self.reports.problems.lock().unwrap().push(callback);
    }

    fn on_did_run_command(&self, callback: Arc<dyn Fn(FinishedCommand) + Send + Sync>) {
        self.reports.commands.lock().unwrap().push(callback);
    }

    fn is_trusted(&self) -> bool {
        self.trusted.load(Ordering::Relaxed)
    }

    async fn close_comparison(&self, modified: &str) -> Result<()> {
        let modified = modified.to_owned();
        self.run(move |workbench, window, cx| workbench.close_comparison(&modified, window, cx)).await?.map_err(|error| anyhow!(error))
    }

    async fn apply_workspace_edit(&self, edit: Value) -> Result<bool> {
        let (sender, applied) = oneshot::channel();
        let files: Vec<Value> = edit["edits"].as_array().into_iter().flatten().map(|edit| edit["resource"].clone()).filter(|resource| !resource.is_null()).collect();
        self.run(move |_, window, cx| {
            cx.spawn_in(window, async move |workbench, cx| {
                let _ = sender.send(rename::apply_workspace_edit(&workbench, cx, &edit, None).await);
            })
            .detach();
        })
        .await?;
        match applied.await.map_err(|_| anyhow!("Canceled"))? {
            Err(error) if error.ends_with(CHANGED_MEANWHILE) => return Ok(false),
            applied => applied.map_err(|error| anyhow!(error))?,
        }
        for file in files.iter().enumerate().filter(|(index, file)| !files[..*index].contains(file)).map(|(_, file)| file.clone()) {
            let changed = file.clone();
            let saved = self.run(move |workbench, _, cx| workbench.try_save_document(&file, cx)).await?.map_err(|error| message(&error))?;
            if !saved.await.map_err(|_| anyhow!("Canceled"))? {
                return Err(anyhow!("{} was changed but not saved", crate::debug::uri_string(&changed)));
            }
        }
        Ok(true)
    }

    async fn language_command(&self, command: &str, uri: &str, position: Option<Position>) -> Result<Value> {
        let (command, uri) = (command.to_owned(), components(uri)?);
        let outcome = self.run(move |workbench, window, cx| {
            // `createModelReference`: the providers answer for documents the host knows.
            workbench.try_open_document(&uri, &Value::Null, &Value::Null, false, cx)?;
            let position = position.map(|position| json!({ "lineNumber": position.line + 1, "column": position.character + 1 }));
            Ok(workbench.execute_command(&command, [uri].into_iter().chain(position).collect(), window, cx))
        });
        answer(outcome.await?.map_err(|error: Value| message(&error))?).await
    }

    async fn call_hierarchy(&self, command: &str, item: Value) -> Result<Value> {
        self.command(command, vec![item]).await
    }

    async fn workspace_symbols(&self, query: &str) -> Result<Vec<Value>> {
        let query = query.to_owned();
        let calls = self.run(move |workbench, _, _| {
            let providers: Vec<u64> = workbench.language_features.all(workspace_symbols::REGISTER).map(|provider| provider.handle).collect();
            let ask = |handle| (handle, workbench.host.call_cancellable("ExtHostLanguageFeatures", "$provideWorkspaceSymbols", vec![json!(handle), json!(query)]));
            providers.into_iter().map(ask).collect::<Vec<_>>()
        });
        let (mut symbols, mut results) = (Vec::new(), Vec::new());
        for (handle, call) in calls.await? {
            // A provider that fails hides no other one.
            let Ok(Ok(mut answer)) = call.await else { continue };
            if let Some(cache) = answer["cacheId"].as_u64() {
                results.push((handle, cache));
            }
            if let Some(found) = answer["symbols"].as_array_mut() {
                symbols.append(found);
            }
        }
        self.run(move |workbench, _, _| {
            for (handle, cache) in results {
                workbench.host.send("ExtHostLanguageFeatures", "$releaseWorkspaceSymbols", vec![json!(handle), json!(cache)]);
            }
        })
        .await?;
        Ok(symbols)
    }

    async fn debug_session(&self) -> Result<Option<DebugSession>> {
        self.run(|workbench, _, _| {
            let session = workbench.debug.focused_session()?;
            let stopped = session.threads.iter().filter(|thread| thread.stopped);
            Some(DebugSession {
                id: session.id.clone(),
                name: session.name.clone(),
                kind: session.session_type().to_owned(),
                stopped_threads: stopped.map(|thread| DebugThread { name: thread.name.clone(), id: thread.id }).collect(),
            })
        })
        .await
    }

    async fn debug_request(&self, session_id: &str, command: &str, arguments: Value) -> Result<Value> {
        let (session_id, command) = (session_id.to_owned(), command.to_owned());
        answer(Outcome::Pending(self.run(move |workbench, _, _| workbench.dap_request(&session_id, &command, arguments)).await?)).await
    }

    async fn start_debugging(&self, configuration: Value) -> Result<bool> {
        let started = self.run(move |workbench, window, cx| {
            let folder = workbench.workspace_folders().into_iter().next();
            workbench.start_debugging(folder, configuration, json!({}), DebugTasks::PreLaunch, window, cx)
        });
        Ok(answer(Outcome::Pending(started.await?)).await? == true)
    }

    async fn stop_debugging(&self, session_id: &str) -> Result<()> {
        let session_id = session_id.to_owned();
        let stopped = self.run(move |workbench, window, cx| workbench.stop_session(Some(session_id), false, false, window, cx));
        answer(Outcome::Pending(stopped.await?)).await.map(drop)
    }

    async fn add_breakpoint(&self, path: &Path, line: u32) -> Result<()> {
        let uri = Uri::file_or_given(&path.to_string_lossy()).to_json();
        self.run(move |workbench, _, cx| {
            let change = workbench.debug.model.add_breakpoints(&uri, vec![BreakpointData::at(line)]);
            workbench.breakpoints_changed(change, true, cx);
        })
        .await
    }

    async fn breakpoints(&self) -> Result<Vec<Breakpoint>> {
        self.run(|workbench, _, _| workbench.knox_breakpoints()).await
    }

    async fn add_breakpoints(&self, breakpoints: Vec<Breakpoint>) -> Result<()> {
        self.run(move |workbench, _, cx| workbench.add_knox_breakpoints(breakpoints, cx)).await?.map_err(|error| anyhow!(error))
    }

    async fn remove_breakpoints(&self, path: &Path, line: u32) -> Result<()> {
        let uri = crate::debug::uri_string(&Uri::file_or_given(&path.to_string_lossy()).to_json());
        self.run(move |workbench, _, cx| {
            let here = workbench.debug.model.breakpoints.iter().filter(|breakpoint| breakpoint.line_number() == line && breakpoint.uri_string() == uri);
            let ids: Vec<String> = here.map(|breakpoint| breakpoint.id().to_owned()).collect();
            let change = workbench.debug.model.remove_breakpoints(&ids);
            workbench.breakpoints_changed(change, true, cx);
        })
        .await
    }

    async fn secret(&self, key: &str) -> Result<Option<String>> {
        let key = key.to_owned();
        with_keychain(self.user_data.clone(), move |keychain| keychain.read(EXTENSION_ID, &key)).await
    }

    async fn set_secret(&self, key: &str, value: &str) -> Result<()> {
        let (key, value) = (key.to_owned(), value.to_owned());
        with_keychain(self.user_data.clone(), move |keychain| keychain.write(EXTENSION_ID, &key, &value)).await
    }

    async fn global_state(&self, key: &str) -> Result<Option<Value>> {
        Ok(stored_state(&self.application.lock().unwrap()).remove(key))
    }

    async fn set_global_state(&self, key: &str, value: Option<Value>) -> Result<()> {
        let mut storage = self.application.lock().unwrap();
        let mut state = stored_state(&storage);
        match value {
            Some(value) => drop(state.insert(key.to_owned(), value)),
            None => drop(state.remove(key)),
        }
        storage.set(EXTENSION_ID, Value::Object(state).to_string());
        Ok(())
    }
}

impl Workbench {
    /// Does the jobs of Knox until the window closes.
    pub(super) fn serve_knox(&self, mut jobs: mpsc::UnboundedReceiver<Job>, window: &Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |workbench, cx| {
            while let Some(job) = jobs.next().await {
                if workbench.update_in(cx, |workbench, window, cx| job(workbench, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// `window.activeTextEditor`.
    fn knox_active_file(&self) -> Option<&OpenEditor> {
        self.active_text_editor_control().filter(|editor| editor.document().scheme != KNOX_SCHEME && self.host.is_text(editor))
    }

    /// `onDidChangeActiveTextEditor`.
    pub(in crate::workbench) fn knox_editors_changed(&mut self) {
        self.drop_closed_diffs();
        if self.knox_pages_changed() {
            self.knox.do_later(|workbench, window, cx| workbench.sync_knox_views(window, cx));
        }
        self.knox_pages_shown();
        let Some(uri) = self.knox_active_file().map(uri_text) else { return };
        let active_file = &self.knox.active_file;
        let active = Some((self.editors.id, uri.clone()));
        if std::mem::replace(&mut *active_file.uri.lock().unwrap(), active.clone()) != active {
            for listener in active_file.listeners.lock().unwrap().iter() {
                listener(uri.clone());
            }
        }
    }

    /// `runCommand`: in a terminal that is there, by its name if one is given, else in a new one.
    fn run_in_knox_terminal(&mut self, command: &str, options: TerminalOptions, window: &mut Window, cx: &mut Context<Self>) {
        let instances = &self.terminal_view.instances;
        let known = match &options.terminal_name {
            _ if options.reuse_terminal != Some(true) => None,
            Some(name) => instances.iter().find(|instance| instance.title() == *name).map(|instance| instance.id),
            None => self.terminal_view.active_instance_id().or_else(|| instances.first().map(|instance| instance.id)),
        };
        let id = known.unwrap_or_else(|| {
            let launch = self.extension_launch_config("", &json!({ "name": options.terminal_name }));
            // No extension owns it.
            let launch = ShellLaunchConfig { ext_host_terminal_id: None, nonce: exthost::main_thread_storage::generate_uuid(), ..launch };
            self.add_terminal(launch, None, window, cx)
        });
        self.knox.reports.own_terminals.lock().unwrap().insert(id);
        self.show_extension_terminal(id, false, window, cx);
        if let Some(instance) = self.terminal_view.instance_mut(id) {
            instance.send_text(command, true);
        }
        cx.notify();
    }
}
