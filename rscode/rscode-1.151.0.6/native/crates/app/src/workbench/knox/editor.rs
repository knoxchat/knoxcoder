// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The workbench as Knox sees it (`knox_host::Editor`). Knox runs on its own threads: each call goes to the window as a
//! job, which answers through a channel.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Result, anyhow};
use config::service::Settings;
use exthost::main_thread_secret_state::MainThreadSecretState;
use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use gpui::{Context, Window};
use knox_host::Editor;
use knox_host::editor::{DebugSession, ShowDocument, Tab};
use knox_types::{CurrentFile, DebugThread, IdeInfo, Position, Problem, ProblemSeverity, Range, TerminalOptions, ToastType};
use serde_json::{Value, json};

use super::KNOX_SCHEME;
use crate::commands::Outcome;
use crate::debug::BreakpointData;
use crate::editor::{OpenEditor, TextDocument};
use crate::markers::{Marker, ReadOptions};
use crate::notifications::Severity;
use crate::terminal::ShellLaunchConfig;
use crate::uri::Uri;
use crate::workbench::Workbench;
use crate::workbench::debug_task_runner::DebugTasks;
use crate::workbench::host_requests::uri_parts;
use crate::workbench::quick_access::workspace_symbols;
use crate::workbench::auto_save::SaveReason;

/// `knoxVirtualDocumentScheme`: read-only texts without a file.
pub(in crate::workbench) const VIRTUAL_SCHEME: &str = "knoxchat";
/// The extension id Knox had in 2.x: its secrets and its storage folder are below it.
pub(super) const EXTENSION_ID: &str = "vscode.knox";

type Job = Box<dyn FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) + Send>;
type Listener = Arc<dyn Fn(String) + Send + Sync>;

/// Who wants to hear of another active text editor, and the last one they heard of.
#[derive(Default)]
pub(super) struct ActiveFile {
    listeners: Mutex<Vec<Listener>>,
    uri: Mutex<Option<String>>,
}

pub(super) struct WorkbenchEditor {
    jobs: mpsc::UnboundedSender<Job>,
    settings: Arc<Mutex<Settings>>,
    /// The folder with `User/globalStorage/storage.json`, which has the machine's id, and the secrets of 2.x.
    user_data: PathBuf,
    active_file: Arc<ActiveFile>,
}

fn message(error: &Value) -> anyhow::Error {
    anyhow!("{}", error["message"].as_str().or_else(|| error.as_str()).unwrap_or("Unknown error"))
}

fn components(uri: &str) -> Result<Value> {
    Uri::parse(uri).map(|uri| uri.to_json()).map_err(anyhow::Error::msg)
}

async fn answer(outcome: Outcome) -> Result<Value> {
    let result = match outcome {
        Outcome::Ready(result) => result,
        Outcome::Pending(receiver) => receiver.await.map_err(|_| anyhow!("Canceled"))?,
    };
    result.map_err(|error| message(&error))
}

fn uri_text(editor: &OpenEditor) -> String {
    Uri::from_json(&editor.document().uri()).map_or_else(|_| editor.document().uri_string(), |uri| uri.to_string(false))
}

fn text_of(document: &TextDocument) -> String {
    document.lines.join(document.eol)
}

fn problem(marker: &Marker) -> Problem {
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

/// Runs on a thread of its own: the system may ask the user to unlock the keychain.
async fn with_keychain<T: Send + 'static>(user_data: PathBuf, run: impl FnOnce(&mut MainThreadSecretState) -> Result<T, String> + Send + 'static) -> Result<T> {
    let result = tokio::task::spawn_blocking(move || {
        exthost::electron_secrets::import_once(&user_data);
        run(&mut MainThreadSecretState::keychain().map_err(|error| error.to_string())?)
    });
    result.await?.map_err(anyhow::Error::msg)
}

impl WorkbenchEditor {
    pub fn new(settings: Arc<Mutex<Settings>>, user_data: PathBuf, active_file: Arc<ActiveFile>) -> (Self, mpsc::UnboundedReceiver<Job>) {
        let (jobs, receiver) = mpsc::unbounded();
        (Self { jobs, settings, user_data, active_file }, receiver)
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

    async fn is_extension_active(&self, id: &str) -> Result<bool> {
        Ok(crate::perf::activation(id).is_some())
    }

    async fn workspace_state(&self, key: &str) -> Result<Option<String>> {
        let key = key.to_owned();
        self.run(move |workbench, _, _| workbench.workspace_storage.lock().unwrap().get(&key).map(str::to_owned)).await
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

    fn on_did_change_active_file(&self, callback: Listener) {
        self.active_file.listeners.lock().unwrap().push(callback);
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

    async fn write_document(&self, uri: &str, contents: &str) -> Result<bool> {
        let (uri, contents) = (components(uri)?, contents.to_owned());
        let saved = self
            .run(move |workbench, _, cx| {
                let (scheme, path) = uri_parts(&uri).ok()?;
                let model = workbench.editors.model(scheme, &path).filter(|model| model.document().open_error.is_none())?;
                if text_of(&model.document()) != contents {
                    workbench.update_model(scheme, &path, &contents, false, cx);
                }
                Some(workbench.save_model(scheme.to_owned(), path, SaveReason::Explicit, cx))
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

    async fn show_document(&self, request: ShowDocument) -> Result<()> {
        let uri = components(&request.uri)?;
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
        // Closed without a choice, the sender is dropped or answers null.
        let index = choice.await?.await.ok().and_then(Result::ok).and_then(|index| index.as_u64());
        Ok(index.and_then(|index| actions.get(index as usize)).cloned())
    }

    async fn show_log(&self) -> Result<()> {
        self.command("workbench.action.showLogs", Vec::new()).await.map(drop)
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
    pub(in crate::workbench) fn knox_editors_changed(&self) {
        let Some(uri) = self.knox_active_file().map(uri_text) else { return };
        let active_file = &self.knox.active_file;
        if active_file.uri.lock().unwrap().replace(uri.clone()).as_ref() != Some(&uri) {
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
        self.show_extension_terminal(id, false, window, cx);
        if let Some(instance) = self.terminal_view.instance_mut(id) {
            instance.send_text(command, true);
        }
        cx.notify();
    }
}
