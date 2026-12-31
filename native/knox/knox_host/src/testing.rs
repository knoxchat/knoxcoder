// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An editor made of values, for tests.

use crate::editor::{
    Breakpoint, ChatState, DebugSession, DiffEvent, Excerpt, FileDialog, FinishedCommand, Input, InsertedText, Marks, Pick, Provider, Selection, ShowDiff,
    ShowDocument, StartDiff, StartedDiff, StatusItem, Tab, TextProvider, ToolChoices, WindowEvent,
};
use crate::inline_diff::{InlineDiff, LineEdit};
use crate::{Editor, Shared, Window};
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use knox_checkpoints::host::Progress;
use knox_config::config::{Complete, KnoxConfig};
use knox_types::protocol::events::UiEvent;
use knox_types::{
    CancellationToken, ChatMessage, ChatStream, ChatStreamItem, CompletionOptions, ConfigValidationError, CurrentFile, DiffLine, IdeInfo, Llm,
    ModelDescription, Position, Problem, TerminalOptions, TextStream, ToastType,
};
use knox_util::js;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
pub struct FakeEditor {
    pub settings: Mutex<HashMap<&'static str, Value>>,
    /// The settings that somebody asked for.
    pub read_settings: Mutex<BTreeSet<String>>,
    /// What was checked in each list where several can be.
    pub checked: Mutex<Vec<Vec<String>>>,
    pub setting_listeners: Mutex<Vec<(&'static str, Arc<dyn Fn() + Send + Sync>)>>,
    pub state: HashMap<&'static str, String>,
    pub folders: Vec<PathBuf>,
    pub trusted: bool,
    pub tabs: Vec<Vec<Tab>>,
    pub active: Option<CurrentFile>,
    pub files: Vec<String>,
    /// Open documents, by URI.
    pub documents: Mutex<HashMap<String, String>>,
    pub shown: Mutex<Vec<ShowDocument>>,
    pub toasts: Mutex<Vec<(ToastType, String, Vec<String>)>>,
    /// The button that is pressed on every message.
    pub pressed: Option<String>,
    pub logs_shown: Mutex<usize>,
    /// What is chosen in or typed into the next lists, inputs and dialogs, and what they asked.
    pub answers: Mutex<VecDeque<Option<String>>>,
    pub questions: Mutex<Vec<String>>,
    pub clipboard: Mutex<String>,
    pub chat: Mutex<ChatState>,
    pub tool_choices: Mutex<ToolChoices>,
    /// What the exports of `vscode.knox` were told and asked, and how they answer, by the `kind` of the question.
    pub told_extensions: Mutex<Vec<Value>>,
    pub extension_answers: Mutex<HashMap<&'static str, Value>>,
    pub selected: Mutex<Option<Selection>>,
    pub inserted: Mutex<Vec<String>>,
    pub marked: Mutex<Option<(String, Range<u32>)>>,
    pub terminal: Option<String>,
    pub problems: Vec<Problem>,
    /// Finds the problems of a document in its text, besides `problems`.
    pub checker: Option<fn(&str) -> Vec<Problem>>,
    /// They hear of the problems of every document that is written.
    pub problem_listeners: Mutex<Vec<Arc<dyn Fn(Vec<String>) + Send + Sync>>>,
    pub command_listeners: Mutex<Vec<Arc<dyn Fn(FinishedCommand) + Send + Sync>>>,
    /// The answers of the language commands, and what each was asked.
    pub language: HashMap<&'static str, Value>,
    pub asked: Mutex<Vec<(String, String, Option<Position>)>>,
    pub symbols: Vec<Value>,
    pub session: Mutex<Option<DebugSession>>,
    pub adapter: HashMap<&'static str, Value>,
    pub started: Mutex<Vec<Value>>,
    /// The adapter never answers.
    pub adapter_hangs: bool,
    pub breakpoints: Mutex<Vec<String>>,
    pub stops: Mutex<Vec<Breakpoint>>,
    pub secrets: Mutex<HashMap<String, String>>,
    pub no_keychain: bool,
    pub global: Mutex<HashMap<String, Value>>,
    pub opened: Mutex<Vec<String>>,
    pub commands: Mutex<Vec<(String, Vec<Value>)>>,
    /// The answers of commands; the others answer null.
    pub results: HashMap<&'static str, Value>,
    /// Nobody presses a button of a message or closes it.
    pub ignores_messages: bool,
    pub closed_comparisons: Mutex<Vec<String>>,
    pub workspace_edits: Mutex<Vec<Value>>,
    /// The changes in documents, by their id minus one; one that was settled has no URI.
    pub diffs: Mutex<Vec<(StartDiff, InlineDiff)>>,
    /// By their handle minus one; `None` once removed.
    pub providers: Mutex<Vec<Option<Provider>>>,
    pub changed_lenses: Mutex<Vec<u64>>,
    pub diff_listeners: Mutex<Vec<Arc<dyn Fn(DiffEvent) + Send + Sync>>>,
    pub window_listeners: Mutex<Vec<Arc<dyn Fn(&WindowEvent) + Send + Sync>>>,
    pub file_listeners: Mutex<Vec<Arc<dyn Fn(String) + Send + Sync>>>,
    pub follows_edits: AtomicBool,
    pub text_listeners: Mutex<Vec<InsertedText>>,
    /// The settings that were changed for the workspace only.
    pub workspace_settings: Mutex<Vec<String>>,
    pub unsaved: Mutex<Vec<String>>,
    /// The marks of each document, by their kind.
    pub marks: Mutex<BTreeMap<(String, &'static str), Marks>>,
    /// Texts of the documents without a file, and their languages.
    pub new_documents: Mutex<Vec<(String, String)>>,
    pub shown_diffs: Mutex<Vec<ShowDiff>>,
    pub text_providers: Mutex<HashMap<&'static str, TextProvider>>,
    pub statuses: Mutex<Vec<String>>,
    pub page_state: Mutex<HashMap<String, Value>>,
    pub extensions: Vec<&'static str>,
    pub output: Mutex<Vec<(&'static str, String)>>,
    pub judgments: Mutex<Option<StatusItem>>,
}

/// The bar of a long task that nobody cancels.
struct Quiet;

impl Progress for Quiet {
    fn report(&self, _percent: f64, _message: &str) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

impl FakeEditor {
    pub fn with_session(adapter: impl IntoIterator<Item = (&'static str, Value)>) -> Self {
        let session = DebugSession { id: "1".into(), name: "app".into(), kind: "gdb".into(), stopped_threads: Vec::new() };
        Self { session: Mutex::new(Some(session)), adapter: adapter.into_iter().collect(), ..Default::default() }
    }

    pub fn change_setting(&self, key: &'static str, value: Value) {
        self.settings.lock().unwrap().insert(key, value);
        let listeners = self.setting_listeners.lock().unwrap().clone();
        let changed = |of: &str| key.strip_prefix(of).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
        listeners.iter().filter(|(of, _)| changed(of)).for_each(|(_, listener)| listener());
    }

    pub fn tell(&self, event: WindowEvent) {
        let listeners = self.window_listeners.lock().unwrap().clone();
        listeners.iter().for_each(|listener| listener(&event));
    }

    /// Makes an open document the active one, with the cursor at a line that counts from 0.
    pub fn activate(&self, uri: &str, line: u32) {
        let at = Position { line, character: 0 };
        let range = knox_types::Range { start: at, end: at };
        *self.selected.lock().unwrap() = Some(Selection { uri: uri.into(), language: "rust".into(), range });
        let listeners = self.file_listeners.lock().unwrap().clone();
        listeners.iter().for_each(|listener| listener(uri.into()));
    }

    pub fn said(&self) -> Vec<String> {
        std::mem::take(&mut *self.toasts.lock().unwrap()).into_iter().map(|(_, text, _)| text).collect()
    }

    fn settle(&self, uri: &str, accept: bool) -> bool {
        let mut diffs = self.diffs.lock().unwrap();
        let Some((request, diff)) = diffs.iter_mut().find(|(request, _)| request.uri == uri) else { return false };
        self.edit(uri, diff.resolve_all(accept));
        request.uri.clear();
        true
    }

    fn edit(&self, uri: &str, edits: impl IntoIterator<Item = LineEdit>) {
        let mut documents = self.documents.lock().unwrap();
        let text = documents.get_mut(uri).expect("the document is open");
        let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        for edit in edits {
            lines.splice(edit.lines, edit.text);
        }
        *text = lines.join("\n");
    }
}

#[async_trait]
impl Editor for FakeEditor {
    async fn info(&self) -> Result<IdeInfo> {
        Ok(IdeInfo { ide_type: "vscode".into(), name: "KnoxCoder".into(), version: "1".into(), remote_name: "local".into(), extension_version: "3".into() })
    }
    async fn machine_id(&self) -> Result<String> {
        Ok("machine".into())
    }
    fn setting(&self, key: &str) -> Value {
        self.read_settings.lock().unwrap().insert(key.into());
        self.settings.lock().unwrap().get(key).cloned().unwrap_or_default()
    }
    fn on_did_change_setting(&self, key: &'static str, callback: Arc<dyn Fn() + Send + Sync>) {
        self.setting_listeners.lock().unwrap().push((key, callback));
    }
    async fn set_setting(&self, key: &str, value: Option<Value>) -> Result<()> {
        // Only tests use it, and they change few settings.
        self.change_setting(String::from(key).leak(), value.unwrap_or_default());
        Ok(())
    }
    async fn set_workspace_setting(&self, key: &str, value: Option<Value>) -> Result<()> {
        self.workspace_settings.lock().unwrap().push(key.into());
        self.set_setting(key, value).await
    }
    fn on_did_insert_text(&self, callback: InsertedText) {
        self.text_listeners.lock().unwrap().push(callback);
    }
    fn has_workspace_value(&self, key: &str) -> bool {
        self.workspace_settings.lock().unwrap().iter().any(|own| own == key)
    }
    async fn has_extension(&self, id: &str) -> Result<bool> {
        Ok(self.extensions.contains(&id))
    }
    async fn is_extension_active(&self, _id: &str) -> Result<bool> {
        Ok(false)
    }
    async fn workspace_state(&self, key: &str) -> Result<Option<String>> {
        Ok(self.state.get(key).cloned())
    }
    fn is_trusted(&self) -> bool {
        self.trusted
    }
    async fn page_state(&self, key: &str) -> Result<Option<Value>> {
        Ok(self.page_state.lock().unwrap().get(key).cloned())
    }
    async fn set_page_state(&self, key: &str, value: Value) -> Result<()> {
        self.page_state.lock().unwrap().insert(key.into(), value);
        Ok(())
    }
    fn on_window_event(&self, callback: Arc<dyn Fn(&WindowEvent) + Send + Sync>) {
        self.window_listeners.lock().unwrap().push(callback);
    }
    fn follow_edits(&self, on: bool) {
        self.follows_edits.store(on, Ordering::Relaxed);
    }
    fn is_watched(&self, _folder: &Path) -> bool {
        false
    }
    async fn workspace_folders(&self) -> Result<Vec<PathBuf>> {
        Ok(self.folders.clone())
    }
    async fn tabs(&self) -> Result<Vec<Vec<Tab>>> {
        Ok(self.tabs.clone())
    }
    async fn find_files(&self, query: &str, limit: usize) -> Result<Vec<String>> {
        Ok(self.files.iter().filter(|file| file.contains(query)).take(limit).cloned().collect())
    }
    async fn active_file(&self) -> Result<Option<CurrentFile>> {
        Ok(self.active.clone())
    }
    fn on_did_change_active_file(&self, callback: Arc<dyn Fn(String) + Send + Sync>) {
        self.file_listeners.lock().unwrap().push(callback);
    }

    async fn unsaved_documents(&self) -> Result<Vec<String>> {
        Ok(self.unsaved.lock().unwrap().clone())
    }
    async fn visible_documents(&self) -> Result<Vec<String>> {
        Ok(self.documents.lock().unwrap().keys().cloned().collect())
    }
    async fn edit_document(&self, uri: &str, edits: Vec<(knox_types::Range, String)>) -> Result<bool> {
        let mut documents = self.documents.lock().unwrap();
        let Some(text) = documents.get_mut(uri) else { return Ok(false) };
        let offset = |text: &str, position: Position| {
            let start: usize = text.split('\n').take(position.line as usize).map(|line| line.len() + 1).sum();
            start + js::byte_index(&text[start..], position.character as usize)
        };
        for (range, new) in edits.iter().rev() {
            text.replace_range(offset(text, range.start)..offset(text, range.end), new);
        }
        Ok(true)
    }
    async fn mark(&self, uri: &str, marks: Vec<Marks>) -> Result<()> {
        self.marks.lock().unwrap().extend(marks.into_iter().map(|marks| ((uri.to_owned(), marks.kind), marks)));
        Ok(())
    }
    async fn clear_marks(&self, kinds: &'static [&'static str]) -> Result<()> {
        self.marks.lock().unwrap().retain(|(_, kind), _| !kinds.contains(kind));
        Ok(())
    }

    async fn document_text(&self, uri: &str) -> Result<Option<String>> {
        Ok(self.documents.lock().unwrap().get(uri).cloned())
    }
    async fn excerpt(&self, uri: &str, lines: Range<u32>, max_chars: usize) -> Result<Option<Excerpt>> {
        let documents = self.documents.lock().unwrap();
        let text = documents.get(uri).filter(|text| js::len(text) <= max_chars);
        Ok(text
            .map(|text| Excerpt { language: "rust".into(), lines: text.split('\n').skip(lines.start as usize).take(lines.len()).map(str::to_owned).collect() }))
    }
    async fn write_document(&self, uri: &str, contents: &str) -> Result<bool> {
        let is_open = self.documents.lock().unwrap().get_mut(uri).map(|text| *text = contents.into()).is_some();
        if is_open {
            let listeners = self.problem_listeners.lock().unwrap().clone();
            listeners.iter().for_each(|listener| listener(vec![uri.into()]));
        }
        Ok(is_open)
    }
    async fn save_document(&self, _uri: &str) -> Result<()> {
        Ok(())
    }
    async fn show_document(&self, request: ShowDocument) -> Result<()> {
        self.shown.lock().unwrap().push(request);
        Ok(())
    }
    async fn show_virtual_document(&self, _title: &str, _contents: &str) -> Result<()> {
        Ok(())
    }
    async fn show_new_document(&self, contents: &str, language: &str) -> Result<()> {
        self.new_documents.lock().unwrap().push((contents.into(), language.into()));
        Ok(())
    }
    async fn show_diff(&self, diff: ShowDiff) -> Result<()> {
        self.shown_diffs.lock().unwrap().push(diff);
        Ok(())
    }
    fn add_text_provider(&self, scheme: &'static str, text: TextProvider) {
        self.text_providers.lock().unwrap().insert(scheme, text);
    }
    async fn start_diff(&self, request: StartDiff) -> Result<Option<StartedDiff>> {
        self.settle(&request.uri, false);
        let Some(text) = self.documents.lock().unwrap().get(&request.uri).cloned() else { return Ok(None) };
        let count = text.split('\n').count();
        let lines = request.lines.clone().map_or(0..count, |lines| lines.start as usize..(lines.end as usize).min(count));
        let mut diffs = self.diffs.lock().unwrap();
        diffs.push((request, InlineDiff::new(lines)));
        Ok(Some(StartedDiff { id: diffs.len() as u64, text }))
    }
    async fn push_diff_lines(&self, id: u64, lines: Vec<DiffLine>) -> Result<bool> {
        let (request, diff) = &mut self.diffs.lock().unwrap()[id as usize - 1];
        if request.uri.is_empty() {
            return Ok(false);
        }
        for line in lines {
            let edit = diff.push(line, |_| true);
            self.edit(&request.uri, edit);
        }
        Ok(true)
    }
    async fn finish_diff(&self, id: u64) -> Result<()> {
        let (request, diff) = &mut self.diffs.lock().unwrap()[id as usize - 1];
        if !request.uri.is_empty() {
            let edit = diff.finish();
            self.edit(&request.uri, edit);
        }
        Ok(())
    }
    async fn pending_diffs(&self) -> Result<Vec<(String, u32)>> {
        let diffs = self.diffs.lock().unwrap();
        let open = diffs.iter().filter(|(request, diff)| !request.uri.is_empty() && !diff.spans().is_empty());
        Ok(open.map(|(request, diff)| (request.uri.clone(), diff.blocks().len() as u32)).collect())
    }
    async fn settle_diff(&self, uri: &str, accept: bool) -> Result<bool> {
        if !self.settle(uri, accept) {
            return Ok(false);
        }
        for listener in self.diff_listeners.lock().unwrap().iter() {
            listener(DiffEvent::Settled { uri: uri.into(), accepted: accept });
        }
        Ok(true)
    }
    fn on_diff_event(&self, callback: Arc<dyn Fn(DiffEvent) + Send + Sync>) {
        self.diff_listeners.lock().unwrap().push(callback);
    }

    async fn add_provider(&self, provider: Provider) -> Result<u64> {
        let mut providers = self.providers.lock().unwrap();
        providers.push(Some(provider));
        Ok(providers.len() as u64)
    }
    async fn remove_provider(&self, handle: u64) -> Result<()> {
        self.providers.lock().unwrap()[handle as usize - 1] = None;
        Ok(())
    }
    async fn code_lenses_changed(&self, handle: u64) -> Result<()> {
        self.changed_lenses.lock().unwrap().push(handle);
        Ok(())
    }

    async fn run_command(&self, id: &str, args: Vec<Value>) -> Result<Value> {
        self.commands.lock().unwrap().push((id.into(), args));
        Ok(self.results.get(id).cloned().unwrap_or_default())
    }
    async fn open_external(&self, url: &str) -> Result<()> {
        self.opened.lock().unwrap().push(url.into());
        Ok(())
    }
    async fn notify(&self, kind: ToastType, message: &str, actions: &[String]) -> Result<Option<String>> {
        self.toasts.lock().unwrap().push((kind, message.into(), actions.to_vec()));
        if actions.is_empty() {
            return Ok(None);
        }
        if self.ignores_messages {
            std::future::pending::<()>().await;
        }
        Ok(self.pressed.clone())
    }
    async fn show_status(&self, message: &str, _time: Duration) -> Result<()> {
        self.statuses.lock().unwrap().push(message.into());
        Ok(())
    }
    async fn ask(&self, _kind: ToastType, message: &str, buttons: &[String]) -> Result<Option<usize>> {
        self.questions.lock().unwrap().push(message.into());
        let answer = self.answers.lock().unwrap().pop_front().flatten();
        Ok(answer.map(|answer| buttons.iter().position(|button| *button == answer).unwrap_or_else(|| panic!("no {answer} in {buttons:?}"))))
    }
    fn progress(&self, _title: &str) -> Box<dyn Progress> {
        Box::new(Quiet)
    }
    async fn pick_many(&self, pick: Pick, checked: &[usize]) -> Result<Option<Vec<usize>>> {
        self.checked.lock().unwrap().push(checked.iter().map(|index| pick.items[*index].label.clone()).collect());
        // An empty answer picks nothing.
        if self.answers.lock().unwrap().pop_front_if(|answer| answer.as_deref() == Some("")).is_some() {
            return Ok(Some(Vec::new()));
        }
        Ok(self.pick(pick).await?.map(|index| vec![index]))
    }
    async fn pick(&self, pick: Pick) -> Result<Option<usize>> {
        let answer = self.answers.lock().unwrap().pop_front().flatten();
        let index = answer.map(|answer| pick.items.iter().position(|item| item.label == answer).unwrap_or_else(|| panic!("no {answer} in {pick:?}")));
        self.questions.lock().unwrap().push(pick.placeholder);
        Ok(index)
    }
    async fn input(&self, input: Input) -> Result<Option<String>> {
        self.questions.lock().unwrap().push(input.problem.unwrap_or(input.prompt));
        Ok(self.answers.lock().unwrap().pop_front().flatten())
    }
    async fn confirm(&self, message: &str, button: &str) -> Result<bool> {
        self.questions.lock().unwrap().push(message.into());
        Ok(self.answers.lock().unwrap().pop_front().flatten().as_deref() == Some(button))
    }
    async fn confirm_with_detail(&self, message: &str, detail: &str, button: &str) -> Result<bool> {
        self.confirm(&format!("{message}\n{detail}"), button).await
    }
    async fn open_dialog(&self, _dialog: FileDialog) -> Result<Option<PathBuf>> {
        Ok(self.answers.lock().unwrap().pop_front().flatten().map(PathBuf::from))
    }
    async fn save_dialog(&self, dialog: FileDialog) -> Result<Option<PathBuf>> {
        self.open_dialog(dialog).await
    }
    async fn copy_text(&self, text: &str) -> Result<()> {
        *self.clipboard.lock().unwrap() = text.into();
        Ok(())
    }
    async fn chat_state(&self) -> Result<ChatState> {
        Ok(*self.chat.lock().unwrap())
    }
    async fn tool_choices(&self) -> Result<ToolChoices> {
        Ok(self.tool_choices.lock().unwrap().clone())
    }
    fn tell_extensions(&self, request: Value) {
        self.told_extensions.lock().unwrap().push(request);
    }
    async fn ask_extensions(&self, request: Value) -> Result<Value> {
        let answer = self.extension_answers.lock().unwrap().get(request["kind"].as_str().unwrap_or_default()).cloned();
        self.told_extensions.lock().unwrap().push(request);
        answer.ok_or_else(|| anyhow!("The provider failed"))
    }
    async fn insert_text(&self, text: &str) -> Result<()> {
        self.inserted.lock().unwrap().push(text.into());
        Ok(())
    }
    async fn mark_edit(&self, lines: Option<(String, Range<u32>)>) -> Result<()> {
        *self.marked.lock().unwrap() = lines;
        Ok(())
    }
    async fn close_document(&self, uri: &str) -> Result<()> {
        self.documents.lock().unwrap().remove(uri);
        Ok(())
    }
    async fn drop_diff(&self, id: u64) -> Result<()> {
        let uri = self.diffs.lock().unwrap()[id as usize - 1].0.uri.clone();
        self.settle(&uri, false);
        Ok(())
    }
    async fn selection(&self) -> Result<Option<Selection>> {
        Ok(self.selected.lock().unwrap().clone())
    }
    async fn show_log(&self) -> Result<()> {
        *self.logs_shown.lock().unwrap() += 1;
        Ok(())
    }

    fn append_output(&self, channel: &'static str, line: String) {
        self.output.lock().unwrap().push((channel, line));
    }
    async fn show_output(&self, channel: &'static str) -> Result<()> {
        self.commands.lock().unwrap().push(("output".into(), vec![Value::from(channel)]));
        Ok(())
    }
    fn set_judgments_item(&self, item: Option<StatusItem>) {
        *self.judgments.lock().unwrap() = item;
    }

    async fn run_in_terminal(&self, _command: &str, _options: TerminalOptions) -> Result<()> {
        Ok(())
    }
    async fn terminal_text(&self) -> Result<Option<String>> {
        Ok(self.terminal.clone())
    }

    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>> {
        let mut problems: Vec<Problem> = self.problems.iter().filter(|problem| uri.is_none_or(|uri| uri == problem.filepath)).cloned().collect();
        if let (Some(checker), Some(text)) = (self.checker, uri.and_then(|uri| self.documents.lock().unwrap().get(uri).cloned())) {
            problems.extend(checker(&text));
        }
        Ok(problems)
    }
    fn on_did_change_problems(&self, callback: Arc<dyn Fn(Vec<String>) + Send + Sync>) {
        self.problem_listeners.lock().unwrap().push(callback);
    }
    fn on_did_run_command(&self, callback: Arc<dyn Fn(FinishedCommand) + Send + Sync>) {
        self.command_listeners.lock().unwrap().push(callback);
    }
    async fn close_comparison(&self, modified: &str) -> Result<()> {
        self.closed_comparisons.lock().unwrap().push(modified.into());
        Ok(())
    }
    async fn apply_workspace_edit(&self, edit: Value) -> Result<bool> {
        self.workspace_edits.lock().unwrap().push(edit);
        Ok(true)
    }
    async fn breakpoints(&self) -> Result<Vec<Breakpoint>> {
        Ok(self.stops.lock().unwrap().clone())
    }
    async fn add_breakpoints(&self, breakpoints: Vec<Breakpoint>) -> Result<()> {
        self.stops.lock().unwrap().extend(breakpoints);
        Ok(())
    }
    async fn language_command(&self, command: &str, uri: &str, position: Option<Position>) -> Result<Value> {
        self.asked.lock().unwrap().push((command.into(), uri.into(), position));
        self.language.get(command).cloned().ok_or_else(|| anyhow!("no provider"))
    }
    async fn call_hierarchy(&self, command: &str, _item: Value) -> Result<Value> {
        self.language.get(command).cloned().ok_or_else(|| anyhow!("no provider"))
    }
    async fn workspace_symbols(&self, _query: &str) -> Result<Vec<Value>> {
        Ok(self.symbols.clone())
    }

    async fn debug_session(&self) -> Result<Option<DebugSession>> {
        Ok(self.session.lock().unwrap().clone())
    }
    async fn debug_request(&self, _session_id: &str, command: &str, _arguments: Value) -> Result<Value> {
        if self.adapter_hangs {
            std::future::pending::<()>().await;
        }
        self.adapter.get(command).cloned().ok_or_else(|| anyhow!("{command} is not supported"))
    }
    async fn start_debugging(&self, configuration: Value) -> Result<bool> {
        self.started.lock().unwrap().push(configuration);
        Ok(true)
    }
    async fn stop_debugging(&self, _session_id: &str) -> Result<()> {
        *self.session.lock().unwrap() = None;
        Ok(())
    }
    async fn add_breakpoint(&self, path: &Path, line: u32) -> Result<()> {
        self.breakpoints.lock().unwrap().push(format!("+{}:{line}", path.display()));
        Ok(())
    }
    async fn remove_breakpoints(&self, path: &Path, line: u32) -> Result<()> {
        self.breakpoints.lock().unwrap().push(format!("-{}:{line}", path.display()));
        Ok(())
    }

    async fn secret(&self, key: &str) -> Result<Option<String>> {
        anyhow::ensure!(!self.no_keychain, "no keychain");
        Ok(self.secrets.lock().unwrap().get(key).cloned())
    }
    async fn set_secret(&self, key: &str, value: &str) -> Result<()> {
        anyhow::ensure!(!self.no_keychain, "no keychain");
        self.secrets.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    async fn global_state(&self, key: &str) -> Result<Option<Value>> {
        Ok(self.global.lock().unwrap().get(key).cloned())
    }
    async fn set_global_state(&self, key: &str, value: Option<Value>) -> Result<()> {
        let mut state = self.global.lock().unwrap();
        match value {
            Some(value) => drop(state.insert(key.into(), value)),
            None => drop(state.remove(key)),
        }
        Ok(())
    }
}

/// A model that gives one answer; a chat gets it in `chunks`.
#[derive(Default)]
pub struct FakeModel {
    description: ModelDescription,
    /// The last one stays.
    answers: Mutex<VecDeque<String>>,
    hangs: bool,
    fails: bool,
    pub chunks: Vec<ChatMessage>,
    pub prompts: Mutex<Vec<String>>,
    pub chats: Mutex<Vec<(Vec<ChatMessage>, CompletionOptions)>>,
}

impl FakeModel {
    pub fn answering(text: &str) -> Self {
        Self::answering_each(&[text])
    }
    /// One answer after the other.
    pub fn answering_each(texts: &[&str]) -> Self {
        Self { answers: Mutex::new(texts.iter().map(|text| text.to_string()).collect()), ..Default::default() }
    }
    pub fn failing() -> Self {
        Self::default()
    }
    pub fn hanging() -> Self {
        Self { hangs: true, ..Default::default() }
    }
    /// A chat that ends with an error when there are no `chunks`.
    pub fn chatting(chunks: &[&str]) -> Self {
        // The edit prompts for this family are chats.
        let description = ModelDescription { model: "claude".into(), ..Default::default() };
        Self { description, chunks: chunks.iter().map(|chunk| ChatMessage::assistant(*chunk)).collect(), fails: chunks.is_empty(), ..Default::default() }
    }
}

#[async_trait]
impl Llm for FakeModel {
    fn description(&self) -> &ModelDescription {
        &self.description
    }
    fn unique_id(&self) -> &str {
        "fake"
    }
    fn context_length(&self) -> u64 {
        1000
    }
    async fn stream_chat(&self, messages: Vec<ChatMessage>, _: CancellationToken, options: CompletionOptions) -> Result<ChatStream> {
        self.chats.lock().unwrap().push((messages, options));
        if self.fails {
            return Err(anyhow!("no answer"));
        }
        Ok(Box::pin(futures::stream::iter(self.chunks.clone().into_iter().map(|chunk| Ok(ChatStreamItem::Chunk(chunk))))))
    }
    async fn stream_complete(&self, _: String, _: CancellationToken, _: CompletionOptions) -> Result<TextStream> {
        Err(anyhow!("not used"))
    }
    async fn chat(&self, _: Vec<ChatMessage>, _: CancellationToken, _: CompletionOptions) -> Result<ChatMessage> {
        Err(anyhow!("not used"))
    }
    async fn complete(&self, prompt: String, _: CancellationToken, _: CompletionOptions) -> Result<String> {
        self.prompts.lock().unwrap().push(prompt);
        if self.hangs {
            std::future::pending::<()>().await;
        }
        let mut answers = self.answers.lock().unwrap();
        let answer = if answers.len() > 1 { answers.pop_front() } else { answers.front().cloned() };
        answer.ok_or_else(|| anyhow!("no answer"))
    }
    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn count_tokens(&self, text: &str) -> usize {
        text.split_whitespace().count()
    }
    fn supports_images(&self) -> bool {
        false
    }
    fn supports_completions(&self) -> bool {
        true
    }
    fn supports_prefill(&self) -> bool {
        false
    }
}

struct NothingToAdd;

#[async_trait]
impl Complete for NothingToAdd {
    async fn complete(&self, _: &mut KnoxConfig, _: &mut Vec<ConfigValidationError>) {}
}

/// A window, and the events its chat got.
pub fn open_window(shared: &Arc<Shared>, editor: &Arc<FakeEditor>) -> (Arc<Window>, Arc<Mutex<Vec<UiEvent>>>) {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let ui = Arc::new(move |event| sink.lock().unwrap().push(event));
    (Window::new(shared.clone(), editor.clone(), Arc::new(NothingToAdd), ui), events)
}

/// Waits for something that other threads do.
pub async fn eventually(done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("it did not happen in five seconds");
}
