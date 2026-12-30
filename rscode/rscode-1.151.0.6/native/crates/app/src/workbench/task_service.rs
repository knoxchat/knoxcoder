//! mainThreadTask.ts with abstractTaskService.ts and terminalTaskSystem.ts: tasks from tasks.json and from the
//! extensions' providers, run in feature terminals (shell and process) or extension pseudoterminals (custom
//! executions), their dependencies, and problem matchers feeding the markers.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use exthost::session::ForwardedRequest;
use futures::channel::oneshot;
use futures::future::join_all;
use gpui::{AsyncWindowContext, Context, WeakEntity, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::problems_view::MARKERS_VIEW_ID;
use crate::commands::Outcome;
use crate::tasks::configuration::{Task, USER_TASKS_GROUP_KEY, parse_tasks_json};
use crate::tasks::definitions::{TaskDefinition, definitions};
use crate::tasks::problem_collector::{CollectorEvent, MarkerChange, Markers, ProblemCollector};
use crate::tasks::problem_matcher::{Registry, SEVERITY_ERROR, SEVERITY_INFO, SEVERITY_WARNING};
use crate::terminal::{ShellLaunchConfig, TerminalStatus, format_message_for_terminal};

/// taskTerminalStatus.ts `TASK_TERMINAL_STATUS_ID`; its statuses' severities as `Severity` counts them.
const TASK_STATUS: &str = "task_terminal_status";
/// abstractTaskService.ts `OutputChannelId`.
pub(super) const TASKS_OUTPUT_CHANNEL_ID: &str = "tasks";
const STATUS_INFO: u8 = 1;
const STATUS_WARNING: u8 = 2;
const STATUS_ERROR: u8 = 3;

fn task_status(severity: u8, icon: &'static str, tooltip: std::borrow::Cow<'static, str>) -> TerminalStatus {
    TerminalStatus { id: TASK_STATUS, severity, icon: Some(icon), tooltip: Some(tooltip) }
}

/// tasks.ts `RevealKind`, `RevealProblemKind` and `PanelKind`, as `presentation` numbers them.
const REVEAL_ALWAYS: u64 = 1;
const REVEAL_SILENT: u64 = 2;
const REVEAL_NEVER: u64 = 3;
const REVEAL_PROBLEMS_ON_PROBLEM: u64 = 2;
const REVEAL_PROBLEMS_ALWAYS: u64 = 3;
const PANEL_SHARED: u64 = 1;
const PANEL_DEDICATED: u64 = 2;
const PANEL_NEW: u64 = 3;

/// What a task terminal does after its process (`waitOnExit`): a message, then any key closes it; no message;
/// or it closes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum WaitOnExit {
    Message { key: &'static str, english: &'static str },
    Wait,
    Close,
}

/// terminalTaskSystem.ts `getWaitOnExitValue`, with `PresentationOptions.defaults` for what `presentation` leaves out.
fn wait_on_exit(presentation: &Value, is_background: bool) -> WaitOnExit {
    let close = presentation["close"].as_bool();
    let reveal = presentation["reveal"].as_u64().unwrap_or(REVEAL_ALWAYS);
    if close != Some(true) && (reveal != REVEAL_NEVER || !is_background || close == Some(false)) {
        if presentation["panel"].as_u64() == Some(PANEL_NEW) {
            return WaitOnExit::Message { key: "vs/workbench/contrib/tasks/browser/terminalTaskSystem#closeTerminal", english: "Press any key to close the terminal." };
        }
        if presentation["showReuseMessage"] != false {
            return WaitOnExit::Message { key: "vs/workbench/contrib/tasks/browser/terminalTaskSystem#reuseTerminal", english: "Terminal will be reused by tasks, press any key to close it." };
        }
        return WaitOnExit::Wait;
    }
    match close {
        Some(true) => WaitOnExit::Close,
        _ => WaitOnExit::Wait,
    }
}

#[derive(Default)]
pub struct TaskService {
    /// `$registerTaskProvider`: handle and task type.
    pub(super) providers: Vec<(i64, String)>,
    definitions: Vec<TaskDefinition>,
    pub(super) matchers: Registry,
    /// `UUIDMap`: custom task ids by folder and label, stable across reads.
    uuids: HashMap<(PathBuf, String), String>,
    /// Tasks the host referred to by id (`$executeTask` with a DTO), for `$getTaskExecution`.
    known: HashMap<String, Task>,
    pub(super) active: Vec<ActiveTask>,
    /// The last task a user ran, for `reRunTask`.
    pub(super) last: Option<Task>,
    /// `registerSupportedExecutions`: the `customExecutionSupported`, `shellExecutionSupported` and
    /// `processExecutionSupported` context keys, unset until the host registers them.
    supported_executions: [Option<bool>; 3],
    /// taskService.ts `TaskCommandsRegistered`, set once `start_tasks` registers the task commands.
    commands_registered: bool,
    /// `_terminals`: every task terminal by instance id, oldest first.
    terminals: BTreeMap<u32, TaskTerminal>,
    /// `_idleTaskTerminals`: the terminals of ended `shared` tasks by task key, the last one to end first.
    idle_terminals: Vec<(String, u32)>,
    /// `_sameTaskTerminals`: the terminals of ended `dedicated` tasks by task key.
    same_terminals: HashMap<String, u32>,
    /// debugTaskRunner.ts `inactivePromise` by `Task::map_key`: told `false` when the task goes inactive, `true` when its
    /// process ends without an exit code; dropped when it ends with one.
    inactive_waiters: HashMap<String, Vec<oneshot::Sender<bool>>>,
    /// mainThreadTask.ts `_requestedExecutions`: the executions `$executeTask` asked for whose run has not settled, by
    /// task id, the last one asked for.
    requested: HashMap<String, RequestedExecution>,
}

/// mainThreadTask.ts `IRequestedExecution`, which the run keeps when a later one of the same id takes its place.
type RequestedExecution = Rc<Cell<Requested>>;

#[derive(Clone, Copy, Default)]
struct Requested {
    /// The terminal of the instance the run selected.
    terminal: Option<u32>,
    /// `$terminateTask` asked to end it before that.
    terminate: bool,
}

/// `ITerminalData`: the `presentation.group` the terminal was created for and the `waitOnExit` of its last task.
struct TaskTerminal {
    group: Option<String>,
    wait_on_exit: WaitOnExit,
}

impl TaskService {
    /// `_trackRequestedExecution`: the execution to hand to its run and to `untrack_requested`.
    fn track_requested(&mut self, id: &str) -> RequestedExecution {
        let requested = RequestedExecution::default();
        self.requested.insert(id.to_owned(), requested.clone());
        requested
    }

    /// `_untrackRequestedExecution`: a later execution of the same id stays.
    fn untrack_requested(&mut self, id: &str, execution: &RequestedExecution) {
        if self.requested.get(id).is_some_and(|requested| Rc::ptr_eq(requested, execution)) {
            self.requested.remove(id);
        }
    }

    /// `_createTerminal`: a `dedicated` task takes its own ended terminal back; a `shared` one its own idle terminal,
    /// else the latest idle one created for the same group.
    fn take_terminal_to_reuse(&mut self, key: &str, panel: u64, group: Option<&str>) -> Option<u32> {
        if panel == PANEL_DEDICATED {
            return self.same_terminals.remove(key);
        }
        if panel != PANEL_SHARED {
            return None;
        }
        let index = self.idle_terminals.iter().position(|(task, _)| task == key).or_else(|| {
            self.idle_terminals.iter().position(|(_, terminal)| self.terminals.get(terminal).is_some_and(|data| data.group.as_deref() == group))
        })?;
        Some(self.idle_terminals.remove(index).1)
    }

    /// The task ended in its terminal, which stays for the next run of `panel`.
    fn keep_terminal(&mut self, key: String, terminal: u32, panel: u64) {
        match panel {
            PANEL_DEDICATED => _ = self.same_terminals.insert(key, terminal),
            PANEL_SHARED => {
                self.idle_terminals.retain(|(task, _)| *task != key);
                self.idle_terminals.insert(0, (key, terminal));
            }
            _ => {}
        }
    }

    /// `_deleteTaskAndTerminal`: the terminal went.
    fn forget_terminal(&mut self, terminal: u32) {
        self.terminals.remove(&terminal);
        self.same_terminals.retain(|_, kept| *kept != terminal);
        self.idle_terminals.retain(|(_, kept)| *kept != terminal);
    }
}

pub(super) struct ActiveTask {
    task: Task,
    /// `getMapKey`: the folder, the id and the instance number, the count of runs of the task when it started.
    key: String,
    terminal: u32,
    /// `startId` of a custom execution (`reserveCustomExecution`).
    start_id: Option<String>,
    /// `processStartedSignaled`: the host heard `$onDidStartTaskProcess`.
    process_started: bool,
    collector: Option<ProblemCollector>,
    /// Who waits for the task's end (`run` and the tasks depending on it), with its exit code.
    waiters: Vec<oneshot::Sender<Option<i32>>>,
    /// `_busyTasks`: a run is going, from its start (a background task from `BackgroundProcessingBegins` to `Ends`).
    busy: bool,
    /// The `Active` event fired: a background task's matcher began once.
    started: bool,
}

/// What the debug task runner waits for (debugTaskRunner.ts `taskDonePromise`).
pub(super) enum DebugTaskWait {
    /// The task already runs and is not busy.
    Idle,
    Exit(oneshot::Receiver<Option<i32>>),
    Inactive(oneshot::Receiver<bool>),
}

/// What `$fetchTasks` and the run commands search: every configured and provided task.
type Fetched = oneshot::Receiver<Vec<Task>>;

impl TaskService {
    pub fn new(contributions: &[(&str, &Value)]) -> Self {
        TaskService { definitions: definitions(contributions), matchers: Registry::new(contributions), ..Default::default() }
    }

    fn definition(&self, task_type: &str) -> Option<&TaskDefinition> {
        self.definitions.iter().find(|definition| definition.task_type == task_type)
    }
}

/// The markers service as the collector sees it.
struct WorkbenchMarkers<'a>(&'a Workbench);

impl Markers for WorkbenchMarkers<'_> {
    fn resources_of(&self, owner: &str) -> Vec<PathBuf> {
        self.0.marker_resources_of(owner)
    }

    fn is_open(&self, resource: &PathBuf) -> bool {
        self.0.editors.all_editors().any(|editor| editor.document().path == *resource)
    }
}

impl Workbench {
    /// The task types, problem patterns and matchers of the running extensions; the run commands.
    pub fn start_tasks(&mut self) {
        let contributions: Vec<(&str, &Value)> = self.extensions.iter().map(|extension| (extension.id.as_str(), &extension.description["contributes"])).collect();
        self.tasks = TaskService::new(&contributions);
        self.commands.register("workbench.action.tasks.runTask", |workbench, args, window, cx| {
            let argument = args.into_iter().next().unwrap_or(Value::Null);
            workbench.with_task_trust(window, cx, move |workbench, window, cx| workbench.run_task_command(argument, window, cx))
        });
        self.register_task_pick_actions();
        // abstractTaskService.ts `_registerCommands`: `TaskCommandsRegistered.bindTo(this._contextKeyService).set(true)`.
        self.tasks.commands_registered = true;
    }

    pub(super) fn running_tasks(&self) -> Vec<Task> {
        self.tasks.active.iter().map(|active| active.task.clone()).collect()
    }

    /// abstractTaskService.ts `_vetoRemoveFolders`: the running tasks of `folders` (`resources.isEqual`, path case kept
    /// on every platform).
    fn running_tasks_in_folders(&self, folders: &[PathBuf]) -> Vec<Task> {
        let in_folders = |task: &Task| task.workspace_folder.as_ref().is_some_and(|root| folders.contains(root));
        self.running_tasks().into_iter().filter(in_folders).collect()
    }

    pub(super) fn task_remove_folders_vetoes(&self, folders: &[PathBuf]) -> Vec<String> {
        self.running_tasks_in_folders(folders).iter().map(|task| crate::nls::localize_args("vs/workbench/contrib/tasks/browser/abstractTaskService#taskRunningRemovingFolder", "The task '{0}' is running.", &[&task.label])).collect()
    }

    pub(super) fn terminate_tasks_in_folders(&mut self, folders: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        for task in self.running_tasks_in_folders(folders) {
            self.terminate_task(&task, window, cx);
        }
    }

    pub(super) fn task_terminal(&self, task: &Task) -> Option<u32> {
        self.tasks.active.iter().find(|active| active.task.map_key() == task.map_key()).map(|active| active.terminal)
    }

    pub fn handle_task_request(&mut self, request: ForwardedRequest, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let arg = |index: usize| request.args.get(index).cloned().unwrap_or(Value::Null);
        match request.method.as_str() {
            "$registerTaskProvider" => {
                self.tasks.providers.push((arg(0).as_i64().unwrap_or_default(), arg(1).as_str().unwrap_or_default().to_owned()));
                Outcome::done()
            }
            "$unregisterTaskProvider" => {
                let handle = arg(0).as_i64();
                self.tasks.providers.retain(|(known, _)| Some(*known) != handle);
                Outcome::done()
            }
            "$createTaskId" => match self.task_from_dto(&arg(0)) {
                Some(task) => Outcome::Ready(Ok(json!(task.id))),
                None => Outcome::error("Task could not be created from DTO"),
            },
            "$fetchTasks" => {
                let filter_type = arg(0)["type"].as_str().map(str::to_owned);
                let fetched = self.fetch_trusted_tasks(filter_type.clone(), window, cx);
                let (reply, receiver) = oneshot::channel();
                cx.background_executor()
                    .spawn(async move {
                        let tasks = fetched.await.unwrap_or_default();
                        let dtos: Vec<Value> = tasks.iter().filter(|task| filter_type.as_ref().is_none_or(|kind| task.definition["type"] == *kind)).map(Task::to_dto).collect();
                        let _ = reply.send(Ok(json!(dtos)));
                    })
                    .detach();
                Outcome::Pending(receiver)
            }
            "$getTaskExecution" | "$executeTask" => {
                let value = arg(0);
                let execute = request.method == "$executeTask";
                // `TaskHandleDTO`: an id and a workspace folder; the task is looked up again.
                if value["id"].is_string() && !value["workspaceFolder"].is_null() {
                    let id = value["id"].as_str().unwrap_or_default().to_owned();
                    let task_type = value["type"].as_str().map(str::to_owned);
                    // `getWorkspace`: the folder the handle names must be open; tasks of the workspace file, of the user or of a
                    // folder of another scheme go by id.
                    let folder = Some(&value["workspaceFolder"]).filter(|folder| folder["scheme"] == "file").map(|folder| PathBuf::from(crate::uri::json_fs_path(folder)));
                    let folder = folder.filter(|folder| self.workspace().and_then(|workspace| workspace.file.as_ref()) != Some(folder));
                    if folder.is_some() && !self.folder_paths().contains(&folder) {
                        return Outcome::error("No workspace folder");
                    }
                    let fetched = self.fetch_trusted_tasks(task_type, window, cx);
                    // Tracked before the task is found, since a termination can arrive meanwhile.
                    let requested = execute.then(|| self.tasks.track_requested(&id));
                    let (reply, receiver) = oneshot::channel();
                    cx.spawn_in(window, async move |workbench, cx| {
                        let tasks = fetched.await.unwrap_or_default();
                        let untrack = |workbench: &mut Workbench| {
                            if let Some(requested) = &requested {
                                workbench.tasks.untrack_requested(&id, requested);
                            }
                        };
                        let Some(task) = tasks.into_iter().find(|task| task.id == id && (folder.is_none() || task.workspace_folder == folder)) else {
                            let _ = workbench.update(cx, |workbench, _| untrack(workbench));
                            let _ = reply.send(Err(crate::commands::error_value("Task not found")));
                            return;
                        };
                        let _ = reply.send(Ok(json!({ "id": id, "task": task.to_dto() })));
                        if requested.is_some() && let Ok(ran) = workbench.update_in(cx, |workbench, window, cx| workbench.run_requested_task(task, requested.clone(), window, cx)) {
                            let _ = ran.await;
                            let _ = workbench.update(cx, |workbench, _| untrack(workbench));
                        }
                    })
                    .detach();
                    return Outcome::Pending(receiver);
                }
                let Some(task) = self.task_from_dto(&value) else { return Outcome::error("Task could not be created from DTO") };
                let result = json!({ "id": task.id, "task": task.to_dto() });
                self.tasks.known.insert(task.id.clone(), task.clone());
                if execute {
                    let id = task.id.clone();
                    let requested = self.tasks.track_requested(&id);
                    let ran = self.run_requested_task(task, Some(requested.clone()), window, cx);
                    cx.spawn(async move |workbench, cx| {
                        let _ = ran.await;
                        let _ = workbench.update(cx, |workbench, _| workbench.tasks.untrack_requested(&id, &requested));
                    })
                    .detach();
                }
                Outcome::Ready(Ok(result))
            }
            "$customExecutionComplete" => {
                let id = arg(0).as_str().unwrap_or_default().to_owned();
                let Some(index) = self.tasks.active.iter().position(|active| active.task.id == id) else { return Outcome::error("Task to mark as complete not found") };
                let code = arg(1).as_i64().map(|code| code as i32);
                self.task_process_ended(index, code);
                self.task_ended(index, code, window, cx);
                Outcome::done()
            }
            "$terminateTask" => {
                let id = arg(0).as_str().unwrap_or_default().to_owned();
                let terminal = match self.tasks.requested.get(&id) {
                    Some(requested) => {
                        // A task that has not started yet stops as soon as its terminal is attached.
                        requested.set(Requested { terminate: true, ..requested.get() });
                        requested.get().terminal.filter(|terminal| self.tasks.active.iter().any(|active| active.terminal == *terminal))
                    }
                    None => match self.tasks.active.iter().find(|active| active.task.id == id) {
                        Some(active) => Some(active.terminal),
                        None => return Outcome::error("Task to terminate not found"),
                    },
                };
                if let Some(terminal) = terminal {
                    self.kill_terminal(terminal, window, cx);
                }
                Outcome::done()
            }
            "$registerSupportedExecutions" => {
                for (index, supported) in self.tasks.supported_executions.iter_mut().enumerate() {
                    if let Some(value) = arg(index).as_bool() {
                        *supported = Some(value);
                    }
                }
                cx.notify();
                Outcome::done()
            }
            // `$registerTaskSystem`: the port runs every execution kind locally.
            _ => Outcome::done(),
        }
    }

    /// `taskTypes`: with `task.autoDetect` on, every declared type whose `when` holds.
    pub(super) fn task_types(&self, window: &Window) -> Vec<String> {
        if self.setting("task.autoDetect") == "off" {
            return Vec::new();
        }
        let context = self.key_context(window);
        let enabled = |when: &Option<String>| when.as_deref().and_then(crate::contextkey::Expr::deserialize).is_none_or(|when| when.evaluate(&context));
        self.tasks.definitions.iter().filter(|definition| enabled(&definition.when)).map(|definition| definition.task_type.clone()).collect()
    }

    pub(super) fn task_context(&self, context: &mut crate::contextkey::KeyContext) {
        context.insert("taskCommandsRegistered".into(), Value::Bool(self.tasks.commands_registered));
        // tasks.ts `TASK_RUNNING_STATE`: taskService.ts sets it from `isActiveSync`, which asks whether any active
        // task holds a terminal; the port's active tasks all run in one.
        context.insert("taskRunning".into(), Value::Bool(!self.tasks.active.is_empty()));
        for (key, supported) in ["customExecutionSupported", "shellExecutionSupported", "processExecutionSupported"].into_iter().zip(self.tasks.supported_executions) {
            if let Some(supported) = supported {
                context.insert(key.into(), Value::Bool(supported));
            }
        }
    }

    pub(super) fn task_from_dto(&self, dto: &Value) -> Option<Task> {
        let task_type = dto["definition"]["type"].as_str().unwrap_or_default();
        Task::from_dto(dto, self.tasks.definition(task_type), dto_folder(dto, &self.folder_paths()))
    }

    /// The workspace folders' paths, `None` for one of another scheme.
    fn folder_paths(&self) -> Vec<Option<PathBuf>> {
        self.workspace().map(|workspace| workspace.folders.iter().map(|folder| folder.local_path().map(Path::to_path_buf)).collect()).unwrap_or_default()
    }

    /// abstractTaskService.ts `getTask` and `tasks` ask for workspace trust first (`_trust`): refused, there are no tasks.
    pub(super) fn fetch_trusted_tasks(&mut self, task_type: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Fetched {
        let (reply, receiver) = oneshot::channel();
        drop(self.with_task_trust(window, cx, move |workbench, _, cx| {
            let fetched = workbench.fetch_tasks(task_type, cx);
            cx.background_executor()
                .spawn(async move {
                    let _ = reply.send(fetched.await.unwrap_or_default());
                })
                .detach();
            Outcome::done()
        }));
        receiver
    }

    /// `getWorkspaceTasks` then the providers (`_getGroupedTasks`): tasks.json of each folder, the provided tasks
    /// of `task_type` (every type without one), and the configurations merged into the tasks they configure.
    pub(super) fn fetch_tasks(&mut self, task_type: Option<String>, cx: &mut Context<Self>) -> Fetched {
        let configured = self.configured_tasks();
        // `_activateTaskProviders`: the run command's event and `onTaskType:` of the type, or of every type.
        let mut events = vec!["onCommand:workbench.action.tasks.runTask".to_owned()];
        match &task_type {
            Some(task_type) => events.push(format!("onTaskType:{task_type}")),
            None => events.extend(self.tasks.definitions.iter().map(|definition| format!("onTaskType:{}", definition.task_type))),
        }
        let activations: Vec<_> = events.iter().map(|event| self.host.activate_by_event(event)).collect();
        let (reply, receiver) = oneshot::channel();
        cx.spawn(async move |workbench, cx| {
            let timeout = cx.background_executor().timer(std::time::Duration::from_secs(5));
            futures::future::select(join_all(activations), timeout).await;
            let Ok(requests) = workbench.update(cx, |workbench, _| workbench.provide_tasks(task_type.as_deref())) else { return };
            let provided = requests.await;
            // A configuration no provided task matches goes to its type's providers to resolve (`resolveTask`).
            let unused: Vec<Task> = configured.iter().filter(|task| task.configures && task_type.as_deref().is_none_or(|wanted| task.definition["type"] == wanted) && !provided.iter().any(|provided| task.configures_task(provided))).cloned().collect();
            let mut resolved = Vec::new();
            if !unused.is_empty() {
                let Ok(resolves) = workbench.update(cx, |workbench, cx| workbench.resolve_tasks(unused, cx)) else { return };
                let answers = resolves.await;
                let _ = workbench.update(cx, |workbench, _| {
                    for (configuration, task) in answers {
                        match task {
                            Some(task) => resolved.push(task),
                            None => workbench.log_unresolved_task(&configuration),
                        }
                    }
                });
            }
            let mut tasks = merge_tasks(configured, provided);
            tasks.extend(resolved);
            let _ = reply.send(tasks);
        })
        .detach();
        receiver
    }

    /// `$provideTasks` of the providers registered for `task_type` (all without one).
    fn provide_tasks(&self, task_type: Option<&str>) -> impl std::future::Future<Output = Vec<Task>> + use<> {
        let mut requests = Vec::new();
        for (handle, provider_type) in &self.tasks.providers {
            if task_type.is_some_and(|wanted| wanted != provider_type) {
                continue;
            }
            let valid_types: serde_json::Map<String, Value> = self.tasks.definitions.iter().map(|definition| (definition.task_type.clone(), json!(true))).chain([("shell".into(), json!(true)), ("process".into(), json!(true))]).collect();
            requests.push(self.host.call("ExtHostTask", "$provideTasks", vec![json!(handle), Value::Object(valid_types)]));
        }
        let definitions = self.tasks.definitions.clone();
        let folders = self.folder_paths();
        async move {
            let mut provided = Vec::new();
            for set in join_all(requests).await.into_iter().flatten().flatten() {
                for dto in set["tasks"].as_array().into_iter().flatten() {
                    let definition = definitions.iter().find(|definition| definition.task_type == dto["definition"]["type"].as_str().unwrap_or_default());
                    if let Some(task) = Task::from_dto(dto, definition, dto_folder(dto, &folders)) {
                        provided.push(task);
                    }
                }
            }
            provided
        }
    }

    /// `_getCustomTaskPromises`' `resolveTask` of each configuration no provided task matched: `$resolveTask` of the
    /// providers of its type, the first that answers giving the task it configures (`cppbuild` of the C/C++ extension,
    /// whose provider lists only the tasks of the active file, rscode#1280). Each answer is in its configuration's
    /// folder and takes that configuration's properties (`createCustomTask`): two folders may configure the same task.
    /// A provider that does not answer in 5 s, `$provideTasks`' limit, leaves its task unresolved: upstream waits for it,
    /// and the whole task list with it.
    fn resolve_tasks(&self, configurations: Vec<Task>, cx: &Context<Self>) -> impl std::future::Future<Output = Vec<(Task, Option<Task>)>> + use<> {
        let mut requests = Vec::new();
        for configuration in configurations {
            let task_type = configuration.definition["type"].as_str().unwrap_or_default();
            let dto = configuration.to_dto();
            let calls: Vec<_> = self.tasks.providers.iter().filter(|(_, provider_type)| provider_type.as_str() == task_type).map(|(handle, _)| self.host.call("ExtHostTask", "$resolveTask", vec![json!(handle), dto.clone()])).map(|call| futures::future::select(call, cx.background_executor().timer(std::time::Duration::from_secs(5)))).collect();
            let definition = self.tasks.definition(task_type).cloned();
            requests.push((configuration, definition, calls));
        }
        async move {
            let mut resolved = Vec::new();
            for (configuration, definition, calls) in requests {
                // A provider without the task, or one that throws, leaves it to the next (`Ignore errors`).
                let task = join_all(calls).await.into_iter().filter_map(|answer| match answer {
                    futures::future::Either::Left((Ok(Ok(dto)), _)) => Some(dto),
                    _ => None,
                }).find_map(|dto| Task::from_dto(&dto, definition.as_ref(), configuration.workspace_folder.as_deref()).filter(|task| configuration.configures_task(task)));
                let task = task.map(|task| task.customize(&configuration));
                resolved.push((configuration, task));
            }
            resolved
        }
    }

    /// `TaskService.noConfiguration`: a configuration no provider resolved is ignored, and the Tasks output says so.
    fn log_unresolved_task(&self, configuration: &Task) {
        let mut element = configuration.definition.clone();
        if let Some(object) = element.as_object_mut() {
            object.remove("_key");
        }
        // `JSON.stringify(element, undefined, 4)`: a 4-space indent that leaves the strings as written.
        let mut out = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        serde::Serialize::serialize(&element, &mut serde_json::Serializer::with_formatter(&mut out, formatter)).expect("a JSON value serializes");
        let element = String::from_utf8(out).expect("JSON is UTF-8");
        let task_type = configuration.definition["type"].as_str().unwrap_or_default();
        self.log_task_error(&crate::nls::localize_args(
            "vs/workbench/contrib/tasks/browser/abstractTaskService#TaskService.noConfiguration",
            "Error: The {0} task detection didn't contribute a task for the following configuration:\n{1}\nThe task will be ignored.",
            &[task_type, &element],
        ));
    }

    /// tasks.json of each folder through the configuration service (`.vscode/` and `.rscode/`), then
    /// `_computeWorkspaceFileTasks`: the workspace file under its first folder, then
    /// `_computeUserTasks`: the profile's tasks.json in the first folder, or the user home in an empty window.
    pub(super) fn configured_tasks(&mut self) -> Vec<Task> {
        let workspace_file = self.workspace().and_then(|workspace| workspace.file.clone());
        let folders: Vec<PathBuf> = self.folder_paths().into_iter().flatten().collect();
        let mut tasks = Vec::new();
        for folder in &folders {
            let inspected = self.settings.lock().unwrap().configuration.inspect("tasks", &config::configuration::Overrides { resource: Some(folder), override_identifier: None });
            // In a multi-root workspace, read only each folder's own tasks.json here and parse workspace-file tasks once below.
            let config = if workspace_file.is_some() { inspected.workspace_folder.value } else { inspected.workspace_folder.value.or(inspected.workspace.value) };
            let Some(config) = config else { continue };
            tasks.extend(self.parse_configured_tasks(&config, folder, folder.clone()));
        }
        if let Some(workspace_file) = workspace_file {
            let workspace_config = self.settings.lock().unwrap().configuration.inspect("tasks", &Default::default()).workspace.value;
            if let (Some(config), Some(folder)) = (workspace_config, folders.first()) {
                tasks.extend(self.parse_configured_tasks(&config, folder, workspace_file));
            }
        }
        let user_folder = folders.first().cloned().or_else(std::env::home_dir);
        let user_config = self.settings.lock().unwrap().configuration.inspect("tasks", &Default::default()).user_local.value;
        if let (Some(config), Some(folder)) = (user_config, user_folder) {
            let mut user_tasks = self.parse_configured_tasks(&config, &folder, PathBuf::from(USER_TASKS_GROUP_KEY));
            for task in &mut user_tasks {
                // TaskSourceDTO.from of a `TaskSourceKind.User` task: the label alone.
                task.source = json!({ "label": "User" });
            }
            tasks.extend(user_tasks);
        }
        tasks
    }

    /// `_computeTasksForSingleConfig`: the tasks of one tasks.json value; `uuid_scope` keeps each file's task ids apart.
    fn parse_configured_tasks(&mut self, config: &Value, folder: &Path, uuid_scope: PathBuf) -> Vec<Task> {
        let folder_uri = json!({ "$mid": 1, "scheme": "file", "path": folder });
        let uuids = &mut self.tasks.uuids;
        let (parsed, errors) = parse_tasks_json(config, folder, &folder_uri, &self.tasks.definitions, &mut |label| uuids.entry((uuid_scope.clone(), label.to_owned())).or_insert_with(exthost::main_thread_storage::generate_uuid).clone());
        for error in errors {
            self.log_task_error(&error);
        }
        parsed
    }

    /// terminalTaskSystem.ts `dependencyFailed`: the Tasks output names the missing dependency, and the task runs without it.
    fn show_missing_dependency(&mut self, task: &Task, reference: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let name = reference.as_str().map_or_else(|| reference.to_string(), str::to_owned);
        let folder = match &task.workspace_folder {
            Some(folder) if !task.is_user() => crate::debug::uri_string(&exthost::scan::file_uri(folder)),
            _ => USER_TASKS_GROUP_KEY.to_owned(),
        };
        self.log_task_error(&crate::nls::localize_args("vs/workbench/contrib/tasks/browser/terminalTaskSystem#dependencyFailed", "Couldn't resolve dependent task '{0}' in workspace folder '{1}'", &[&name, &folder]));
        self.show_output_channel(TASKS_OUTPUT_CHANNEL_ID, true, window, cx);
    }

    /// `_outputChannel.append`: configuration errors go to the Tasks output channel.
    fn log_task_error(&self, message: &str) {
        let Some(channel) = self.output.channel(TASKS_OUTPUT_CHANNEL_ID) else { return };
        let appended = std::fs::create_dir_all(channel.file.parent().expect("an output folder")).and_then(|()| {
            std::fs::OpenOptions::new().create(true).append(true).open(&channel.file)?.write_all(format!("{message}\n").as_bytes())
        });
        if let Err(error) = appended {
            eprintln!("[tasks] {message} ({error})");
        }
    }

    /// `run`: dependencies first, then the task; the receiver gets its exit code once it ends.
    pub(super) fn run_task(&mut self, task: Task, window: &mut Window, cx: &mut Context<Self>) -> oneshot::Receiver<Option<i32>> {
        self.run_requested_task(task, None, window, cx)
    }

    /// `run` with the `$executeTask` it is for (`onDidSelectInstance`); without workspace trust (`_trust`) nothing runs.
    fn run_requested_task(&mut self, task: Task, requested: Option<RequestedExecution>, window: &mut Window, cx: &mut Context<Self>) -> oneshot::Receiver<Option<i32>> {
        let (reply, receiver) = oneshot::channel();
        drop(self.with_task_trust(window, cx, move |workbench, window, cx| {
            workbench.run_trusted_task(task, requested, reply, window, cx);
            Outcome::done()
        }));
        receiver
    }

    fn run_trusted_task(&mut self, task: Task, requested: Option<RequestedExecution>, reply: oneshot::Sender<Option<i32>>, window: &mut Window, cx: &mut Context<Self>) {
        // `CustomExecutionAccepted` (`reserveCustomExecution`): the host keeps a custom execution's callback from
        // the moment the run is accepted, before its dependencies, until `$OnDidEndTask` with the start id.
        let custom = task.execution.as_ref().is_some_and(|execution| execution["customExecution"] == "customExecution");
        let start_id = custom.then(exthost::main_thread_storage::generate_uuid);
        if let Some(start_id) = &start_id {
            self.host.send("ExtHostTask", "$onWillStartTask", vec![json!(task.id), json!(start_id)]);
        }
        if task.depends_on.is_empty() {
            return self.start_task(task, requested, start_id, reply, window, cx);
        }
        let fetched = self.fetch_tasks(None, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let mut all = fetched.await.unwrap_or_default();
            // `TaskDependency.uriFromSource`: a user task depends on the user's tasks alone.
            if task.is_user() {
                all.retain(Task::is_user);
            }
            let mut dependencies = Vec::new();
            for reference in &task.depends_on {
                match find_folder_task(&all, task.workspace_folder.as_deref(), reference) {
                    Some(dependency) => dependencies.push(dependency),
                    None => {
                        let _ = workbench.update_in(cx, |workbench, window, cx| workbench.show_missing_dependency(&task, reference, window, cx));
                    }
                }
            }
            let ok = run_dependencies(&workbench, cx, dependencies, task.depends_in_sequence).await;
            if !ok {
                // `executeTask` resolves with no exit code when a dependency failed; `CustomExecutionFinished`.
                if let Some(start_id) = start_id {
                    let execution = json!({ "id": task.id, "task": task.to_dto() });
                    let _ = workbench.update(cx, |workbench, _| workbench.host.send("ExtHostTask", "$OnDidEndTask", vec![execution, json!(start_id)]));
                }
                let _ = reply.send(None);
                return;
            }
            let _ = workbench.update_in(cx, |workbench, window, cx| workbench.start_task(task, requested, start_id, reply, window, cx));
        })
        .detach();
    }

    /// `_executeCommand`: the task's `${command:...}` and `${input:...}` are asked for first (`_acquireInput`), then it
    /// runs with them replaced; a cancelled prompt ends the task without running it.
    fn start_task(&mut self, task: Task, requested: Option<RequestedExecution>, start_id: Option<String>, reply: oneshot::Sender<Option<i32>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(variables) = super::configuration_resolver::task_interactive_variables(&task) else {
            return self.launch_task(task, requested, start_id, reply, window, cx);
        };
        // `resolveWithInteraction` with ConfigurationTarget.USER for a user task: the inputs of the profile's tasks.json.
        let inputs = match task.is_user() {
            true => self.settings.lock().unwrap().configuration.inspect("tasks", &Default::default()).user_local.value.and_then(|tasks| tasks["inputs"].as_array().cloned()),
            false => self.task_inputs(task.workspace_folder.as_deref()),
        };
        cx.spawn_in(window, async move |workbench, cx| {
            let resolved = super::configuration_resolver::resolve_with_interaction(&workbench, cx, &variables, "tasks", inputs.as_deref(), &Default::default()).await;
            let _ = workbench.update_in(cx, |workbench, window, cx| match resolved {
                Ok(Some(resolved)) => workbench.launch_task(super::configuration_resolver::task_with_variables(task, &resolved), requested, start_id, reply, window, cx),
                outcome => {
                    if let Err(message) = outcome {
                        workbench.notify_error(message);
                    }
                    if let Some(start_id) = start_id {
                        workbench.host.send("ExtHostTask", "$OnDidEndTask", vec![json!({ "id": task.id, "task": task.to_dto() }), json!(start_id)]);
                    }
                    let _ = reply.send(Some(0));
                }
            });
        })
        .detach();
    }

    /// terminalTaskSystem.ts `_executeInTerminal`: a terminal named after the task runs it.
    fn launch_task(&mut self, task: Task, requested: Option<RequestedExecution>, start_id: Option<String>, reply: oneshot::Sender<Option<i32>>, window: &mut Window, cx: &mut Context<Self>) {
        // `run`: past `runOptions.instanceLimit` (1 by default) the task does not start again; the caller waits for the
        // newest instance and `_handleInstancePolicy` applies.
        let instances: Vec<usize> = (0..self.tasks.active.len()).filter(|&index| self.tasks.active[index].task.map_key() == task.map_key()).collect();
        let limit = task.run_options["instanceLimit"].as_u64().unwrap_or(1).max(1) as usize;
        if task.execution.is_some() && instances.len() >= limit {
            let newest = *instances.last().expect("the limit is at least one instance");
            self.tasks.active[newest].waiters.push(reply);
            if let Some(start_id) = start_id {
                self.host.send("ExtHostTask", "$OnDidEndTask", vec![json!({ "id": task.id, "task": task.to_dto() }), json!(start_id)]);
            }
            // `_setRequestedExecutionTask`: the instance the run selected is the one to end.
            if self.select_requested_instance(requested, self.tasks.active[newest].terminal, window, cx) {
                return;
            }
            self.handle_instance_policy(&task, instances, window, cx);
            return;
        }
        let Some(execution) = task.execution.clone() else {
            // A task with only dependencies ends as soon as they did.
            let _ = reply.send(Some(0));
            return;
        };
        let custom = execution["customExecution"] == "customExecution";
        // `resolveVariablesFromSet`: the command, args and options of a shell or process task.
        let execution = match custom {
            true => execution,
            false => match self.resolve_variables(&execution, self.task_folder(&task)) {
                Ok(resolved) => resolved,
                Err(message) => {
                    self.notify_error(message);
                    let _ = reply.send(None);
                    return;
                }
            },
        };
        let (mut launch, initial_text) = match custom {
            true => {
                let launch = ShellLaunchConfig { name: Some(task.name.clone()), extension_pty: true, is_feature_terminal: true, cwd: self.terminal_initial_cwd(), ..Default::default() };
                // A custom execution's `initialText` is the message alone, written with `writeln`.
                let echo = (task.presentation["echo"] != false).then(|| format!("{}\r\n", format_message_for_terminal(&crate::nls::localize_args("vs/workbench/contrib/tasks/browser/terminalTaskSystem#task.executing", "Executing task: {0}", &[&task.label]))));
                (launch, echo.unwrap_or_default())
            }
            false => self.task_launch_config(&task, &execution),
        };
        // terminalTaskSystem.ts: the task's `icon`, `$(tools)` without one (terminalInstance.ts for a Task terminal).
        launch.icon = Some(task.icon["id"].as_str().unwrap_or("tools").to_owned());
        launch.color = task.icon["color"].as_str().map(str::to_owned);
        let presentation = &task.presentation;
        let panel = presentation["panel"].as_u64().unwrap_or(PANEL_SHARED);
        let group = presentation["group"].as_str().map(str::to_owned);
        let key = format!("{}|{}", task.map_key(), instances.len());
        let wait_on_exit = wait_on_exit(presentation, task.is_background);
        let reused = self.tasks.take_terminal_to_reuse(&key, panel, group.as_deref()).filter(|&terminal| self.terminal_view.instance(terminal).is_some());
        let terminal = match reused {
            Some(terminal) => {
                // The reused terminal keeps its nonce, so the echoed command line names it to stay trusted.
                let nonce = self.terminal_view.instance(terminal).map(|instance| instance.launch.nonce.clone()).unwrap_or_default();
                let initial_text = initial_text.replace(&launch.nonce, &nonce);
                self.reuse_terminal(terminal, launch, &initial_text, window, cx);
                if presentation["clear"] == true
                    && let Some(instance) = self.terminal_view.instance_mut(terminal)
                {
                    instance.clear();
                }
                terminal
            }
            None => {
                let terminal = self.add_terminal(launch, None, window, cx);
                if !initial_text.is_empty() {
                    let colors = crate::terminal::colors::TerminalColors::new(&self.theme);
                    if let Some(instance) = self.terminal_view.instance_mut(terminal) {
                        instance.process(initial_text.as_bytes(), &colors);
                    }
                }
                self.tasks.terminals.insert(terminal, TaskTerminal { group, wait_on_exit });
                terminal
            }
        };
        if let Some(data) = self.tasks.terminals.get_mut(&terminal) {
            data.wait_on_exit = wait_on_exit;
        }
        // `revealProblems: always` opens Problems; else `focus` or `reveal: always` shows the terminal, focused with `focus`.
        if presentation["revealProblems"].as_u64() == Some(REVEAL_PROBLEMS_ALWAYS) {
            self.open_panel_view(MARKERS_VIEW_ID, cx);
        } else if presentation["focus"] == true || presentation["reveal"].as_u64().unwrap_or(REVEAL_ALWAYS) == REVEAL_ALWAYS {
            self.terminal_view.set_active(terminal);
            self.open_panel_view(super::terminal_view::TERMINAL_VIEW_ID, cx);
            if task.presentation["focus"] == true {
                window.focus(&self.terminal_view.focus, cx);
            }
            self.sync_terminals_to_host();
        }
        let execution_dto = json!({ "id": task.id, "task": task.to_dto() });
        // `resolvedDefinition`: the definition with its variables resolved, as the custom execution callback sees it.
        let resolved_definition = self.resolve_variables(&task.definition, self.task_folder(&task)).unwrap_or_else(|_| task.definition.clone());
        self.host.send("ExtHostTask", "$onDidStartTask", vec![execution_dto.clone(), json!(terminal), resolved_definition, json!(start_id)]);
        let pid = self.terminal_view.instance(terminal).and_then(|instance| instance.pid);
        if let Some(pid) = pid {
            self.host.send("ExtHostTask", "$onDidStartTaskProcess", vec![json!({ "id": task.id, "processId": pid })]);
        }
        let mut collector = self.task_collector(&task);
        if let Some(collector) = &mut collector {
            // `aboutToStart`: background matchers active on start begin with the task.
            collector.about_to_start(&WorkbenchMarkers(self));
        }
        if collector.is_some() {
            self.host.send("ExtHostTask", "$onDidStartTaskProblemMatchers", vec![json!({ "execution": execution_dto })]);
        }
        let has_collector = collector.is_some();
        let busy = !task.is_background;
        self.tasks.active.push(ActiveTask { task, key, terminal, start_id, process_started: pid.is_some(), collector, waiters: vec![reply], busy, started: busy });
        // `addTerminal`, then `ProcessStarted`.
        if let Some(instance) = self.terminal_view.instance_mut(terminal) {
            instance.add_status(TerminalStatus { id: TASK_STATUS, severity: STATUS_INFO, icon: None, tooltip: None });
        }
        self.task_status_active(terminal, has_collector);
        // terminalTaskSystem.ts `_attachTerminal`: a termination requested before the terminal was attached.
        self.select_requested_instance(requested, terminal, window, cx);
    }

    /// `_setRequestedExecutionTask`: the instance an extension's run selected, ended at once when `$terminateTask` came
    /// first; returns whether it was.
    fn select_requested_instance(&mut self, requested: Option<RequestedExecution>, terminal: u32, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(requested) = requested else { return false };
        let terminate = requested.get().terminate;
        requested.set(Requested { terminal: Some(terminal), terminate });
        if terminate {
            self.kill_terminal(terminal, window, cx);
        }
        terminate
    }

    /// `_handleInstancePolicy`: the task's terminal shows, then the newest or oldest instance restarts, nothing
    /// happens, a warning shows, or (`prompt`, the default) the user picks the instance to restart.
    fn handle_instance_policy(&mut self, task: &Task, instances: Vec<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let terminals: Vec<u32> = instances.iter().map(|&index| self.tasks.active[index].terminal).collect();
        let newest = *terminals.last().expect("at least one instance");
        self.terminal_view.set_active(newest);
        self.show_terminal_tab(window, cx);
        match task.run_options["instancePolicy"].as_str() {
            Some("terminateNewest") => self.restart_task_instance(task, newest, window, cx),
            Some("terminateOldest") => self.restart_task_instance(task, terminals[0], window, cx),
            Some("silent") => {}
            Some("warn") => self.notify_warning(crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/abstractTaskService#TaskSystem.InstancePolicy.warn"), "The instance limit for this task has been reached.")),
            _ => self.show_instance_picker(task, terminals, window, cx),
        }
    }

    /// `_restart` of one instance: its terminal goes (ending the task), then the task runs again.
    pub(super) fn restart_task_instance(&mut self, task: &Task, terminal: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.kill_terminal(terminal, window, cx);
        drop(self.run_task(task.clone(), window, cx));
    }

    /// terminalTaskSystem.ts `_executeCommand`: the task's folder, else `folders[0]` of any scheme.
    fn task_folder(&self, task: &Task) -> Option<PathBuf> {
        task.workspace_folder.clone().or_else(|| Some(self.workspace()?.folders.first()?.fs_path().to_path_buf()))
    }

    /// What `configurationResolverService.resolveAsync` reads: the folders, `folder` for `${workspaceFolder}`, the
    /// active editor's file and cursor.
    pub(super) fn variable_context(&self, folder: Option<PathBuf>) -> crate::variables::VariableContext {
        let folders: Vec<(String, PathBuf)> = self.workspace().map(|workspace| workspace.folders.iter().map(|folder| (folder.name.clone(), folder.fs_path().to_path_buf())).collect()).unwrap_or_default();
        let active = self.editors.active().filter(|editor| editor.document().scheme == "file");
        let cursor = active.map(|editor| editor.selections[0].head);
        crate::variables::VariableContext {
            folder,
            folders,
            file: active.map(|editor| editor.document().path.clone()),
            line_number: cursor.map(|position| position.line as u32 + 1),
            column_number: cursor.map(|position| position.column as u32 + 1),
            selected_text: self.editors.active().map(|editor| crate::editor::text_between(&editor.document().lines, editor.selection().start(), editor.selection().end())),
            exec_path: std::env::current_exe().ok(),
            cwd: std::env::current_dir().unwrap_or_default(),
            env: std::env::vars().collect(),
            home: std::env::home_dir(),
        }
    }

    /// `resolveAsync` with the configuration service for `${config:...}`.
    pub(super) fn resolve_variables(&self, value: &Value, folder: Option<PathBuf>) -> Result<Value, String> {
        let context = self.variable_context(folder);
        crate::variables::resolve_value(value, &context, &|key| Some(self.setting(key)).filter(|value| !value.is_null()))
    }

    /// `_createShellLaunchConfig` for macOS: the automation shell (`-c` and the command line) or the process.
    /// `_createShellLaunchConfig`: the launch and its `initialText`, the task shell integration sequences around the
    /// echoed command (`taskShellIntegrationStartSequence`, `getTaskShellIntegrationOutputSequence`).
    fn task_launch_config(&self, task: &Task, execution: &Value) -> (ShellLaunchConfig, String) {
        let options = &execution["options"];
        let cwd = options["cwd"].as_str().map(PathBuf::from).or_else(|| task.workspace_folder.clone()).unwrap_or_else(|| self.terminal_initial_cwd());
        let env: HashMap<String, Option<String>> = options["env"].as_object().into_iter().flatten().map(|(key, value)| (key.clone(), value.as_str().map(str::to_owned))).collect();
        let nonce = exthost::main_thread_storage::generate_uuid();
        let (executable, args, echo, command_line_info) = match execution["process"].as_str() {
            Some(process) => {
                let args: Vec<String> = execution["args"].as_array().into_iter().flatten().filter_map(|arg| arg.as_str().map(str::to_owned)).collect();
                let echo = format!("{process} {}", args.join(" "));
                (PathBuf::from(process), args, echo, None)
            }
            None => {
                let command_line = shell_command_line(execution);
                let (executable, mut args) = match options["executable"].as_str() {
                    Some(shell) => (PathBuf::from(shell), options["shellArgs"].as_array().into_iter().flatten().filter_map(|arg| arg.as_str().map(str::to_owned)).collect()),
                    None => {
                        let profile = self.default_terminal_profile();
                        let mut args = profile.args;
                        args.push("-c".into());
                        (profile.path, args)
                    }
                };
                args.push(command_line.clone());
                let info = format!("{};{nonce}", crate::terminal::shell_integration::serialize_message(&command_line));
                (executable, args, command_line, Some(info))
            }
        };
        let message = (task.presentation["echo"] != false).then(|| {
            // `needsFolderQualification`: a .code-workspace names the folder.
            let folder = self.workspace().filter(|workspace| workspace.file.is_some()).and(task.workspace_folder.as_deref()).and_then(Path::file_name);
            match folder {
                Some(folder) => crate::nls::localize_args("vs/workbench/contrib/tasks/browser/terminalTaskSystem#task.executingInFolder", "Executing task in folder {0}: {1}", &[&folder.to_string_lossy(), &echo]),
                None if command_line_info.is_some() => crate::nls::localize_args("vs/workbench/contrib/tasks/browser/terminalTaskSystem#task.executing.shellIntegration", "Executing task: {0}", &[&echo]),
                None => crate::nls::localize_args("vs/workbench/contrib/tasks/browser/terminalTaskSystem#task.executing.shell-integration", "Executing task: {0}", &[&echo]),
            }
        });
        let initial_text = crate::terminal::task_initial_text(&cwd, message.as_deref(), command_line_info.as_deref());
        let launch = ShellLaunchConfig {
            name: Some(task.name.clone()),
            executable,
            args,
            cwd,
            env: self.terminal_environment(&env),
            is_feature_terminal: true,
            nonce,
            ..Default::default()
        };
        (launch, initial_text)
    }

    /// The task's problem matchers by name or inline, `None` without any.
    fn task_collector(&self, task: &Task) -> Option<ProblemCollector> {
        let folder = self.task_folder(task).map(|folder| folder.to_string_lossy().into_owned());
        let mut matchers = Vec::new();
        for reference in &task.problem_matchers {
            let matcher = match reference {
                Value::String(name) => self.tasks.matchers.get(name.trim_start_matches('$')).cloned(),
                description => {
                    let mut messages = Vec::new();
                    let matcher = self.tasks.matchers.parse(description, &mut messages);
                    messages.iter().for_each(|(_, message)| self.log_task_error(message));
                    matcher
                }
            };
            let Some(mut matcher) = matcher else {
                self.log_task_error(&crate::nls::localize_args("vs/workbench/contrib/tasks/browser/terminalTaskSystem#unknownProblemMatcher", "Problem matcher {0} can't be resolved. The matcher will be ignored", &[&reference.to_string()]));
                continue;
            };
            if let (Some(prefix), Some(folder)) = (&matcher.file_prefix, &folder) {
                matcher.file_prefix = Some(prefix.replace("${workspaceFolder}", folder));
            }
            matchers.push(matcher);
        }
        (!matchers.is_empty()).then(|| ProblemCollector::new(matchers, &WorkbenchMarkers(self)))
    }

    /// Whether terminal `terminal` runs a task, whose output its problem matchers read.
    pub(super) fn runs_task(&self, terminal: u32) -> bool {
        self.tasks.active.iter().any(|active| active.terminal == terminal)
    }

    /// Task terminal output for its problem collector.
    pub(super) fn task_output(&mut self, terminal: u32, text: &str, cx: &mut Context<Self>) {
        let Some(index) = self.tasks.active.iter().position(|active| active.terminal == terminal) else { return };
        let Some(mut collector) = self.tasks.active[index].collector.take() else { return };
        let mut changes = Vec::new();
        let events = collector.process_output(text, &WorkbenchMarkers(self), &mut changes);
        for event in events {
            match event {
                CollectorEvent::BackgroundProcessingBegins => {
                    self.tasks.active[index].busy = true;
                    self.tasks.active[index].started = true;
                    self.task_status_active(terminal, true);
                }
                CollectorEvent::BackgroundProcessingEnds => {
                    self.tasks.active[index].busy = false;
                    for waiter in self.tasks.inactive_waiters.remove(&self.tasks.active[index].task.map_key()).into_iter().flatten() {
                        let _ = waiter.send(false);
                    }
                    self.task_status_inactive(terminal, &collector);
                    // `ProblemMatcherFoundErrors`: `revealProblems: onProblem` opens Problems, else `reveal: silent` shows the terminal.
                    if collector.number_of_matches > 0 && collector.max_severity == Some(SEVERITY_ERROR) {
                        let presentation = self.tasks.active[index].task.presentation.clone();
                        if presentation["revealProblems"].as_u64() == Some(REVEAL_PROBLEMS_ON_PROBLEM) {
                            self.open_panel_view(MARKERS_VIEW_ID, cx);
                        } else if presentation["reveal"].as_u64() == Some(REVEAL_SILENT) {
                            self.show_task_terminal_silently(terminal, cx);
                        }
                    }
                }
            }
        }
        self.tasks.active[index].collector = Some(collector);
        self.apply_marker_changes(changes, cx);
    }

    /// taskTerminalStatus.ts `eventActive`: the spinner while a run goes, unless a background task has no matchers.
    fn task_status_active(&mut self, terminal: u32, has_collector: bool) {
        let single_run = self.tasks.active.iter().find(|active| active.terminal == terminal).is_some_and(|active| !active.task.is_background);
        let animate = self.setting("terminal.integrated.tabs.enableAnimation") != false;
        let Some(instance) = self.terminal_view.instance_mut(terminal) else { return };
        instance.remove_status(TASK_STATUS);
        if has_collector || single_run {
            // terminalStatusList.ts `_applyAnimationSetting`: without animation the spinner is a play icon.
            instance.add_status(task_status(STATUS_INFO, if animate { "loading~spin" } else { "play" }, crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.active"), "Task is running")));
        }
    }

    /// taskTerminalStatus.ts `eventInactive`: a background run ended, its result by the matches it found.
    fn task_status_inactive(&mut self, terminal: u32, collector: &ProblemCollector) {
        let Some(instance) = self.terminal_view.instance_mut(terminal) else { return };
        instance.remove_status(TASK_STATUS);
        let status = match collector.max_severity {
            _ if collector.number_of_matches == 0 => task_status(STATUS_INFO, "check", crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.succeededInactive"), "Task succeeded and waiting...")),
            Some(SEVERITY_ERROR) => task_status(STATUS_ERROR, "error", crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.errorsInactive"), "Task has errors and is waiting...")),
            Some(SEVERITY_WARNING) => task_status(STATUS_WARNING, "warning", crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.warningsInactive"), "Task has warnings and is waiting...")),
            Some(SEVERITY_INFO) => task_status(STATUS_INFO, "info", crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.infosInactive"), "Task has infos and is waiting...")),
            _ => return,
        };
        instance.add_status(status);
    }

    /// taskTerminalStatus.ts `eventEnd`: the result by the exit code and the most severe problem found.
    fn task_status_end(&mut self, terminal: u32, code: Option<i32>, is_background: bool, max_severity: Option<u8>) {
        let Some(instance) = self.terminal_view.instance_mut(terminal) else { return };
        instance.remove_status(TASK_STATUS);
        let status = match (code, max_severity) {
            (Some(0), None | Some(..SEVERITY_WARNING)) if is_background => {
                instance.statuses.clear();
                return;
            }
            (Some(0), None | Some(..SEVERITY_WARNING)) => task_status(STATUS_INFO, "check", crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.succeeded"), "Task succeeded")),
            (Some(code), _) if code != 0 => task_status(STATUS_ERROR, "error", crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.errors"), "Task has errors")),
            (_, Some(SEVERITY_ERROR)) => task_status(STATUS_ERROR, "error", crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.errors"), "Task has errors")),
            (_, Some(SEVERITY_WARNING)) => task_status(STATUS_WARNING, "warning", crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.warnings"), "Task has warnings")),
            (_, Some(SEVERITY_INFO)) => task_status(STATUS_INFO, "info", crate::nls::localize_key(Some("vs/workbench/contrib/tasks/browser/taskTerminalStatus#taskTerminalStatus.infos"), "Task has infos")),
            _ => return,
        };
        instance.add_status(status);
    }

    /// A task terminal's process exited: the task running in it ends. Returns the terminal's `waitOnExit`, `None`
    /// for a terminal of no task.
    pub(super) fn task_process_exited(&mut self, terminal: u32, code: Option<i32>, window: &mut Window, cx: &mut Context<Self>) -> Option<WaitOnExit> {
        let wait_on_exit = self.tasks.terminals.get(&terminal).map(|data| data.wait_on_exit);
        let Some(index) = self.tasks.active.iter().position(|active| active.terminal == terminal) else { return wait_on_exit };
        self.task_process_ended(index, code);
        self.task_ended(index, code, window, cx);
        wait_on_exit
    }

    /// terminalTaskSystem.ts `onExit`: `ProcessStarted` if it did not fire yet, then `ProcessEnded` with the exit code,
    /// a custom execution's included (the code its pseudoterminal closed with).
    fn task_process_ended(&mut self, index: usize, code: Option<i32>) {
        self.task_process_started(index);
        let mut event = json!({ "id": self.tasks.active[index].task.id });
        if let Some(code) = code {
            event["exitCode"] = json!(code);
        }
        self.host.send("ExtHostTask", "$onDidEndTaskProcess", vec![event]);
    }

    /// terminalTaskSystem.ts `terminal.processReady`: a custom execution's pseudoterminal is ready after the task started.
    pub(super) fn task_process_ready(&mut self, terminal: u32) {
        if let Some(index) = self.tasks.active.iter().position(|active| active.terminal == terminal) {
            self.task_process_started(index);
        }
    }

    /// `ProcessStarted`, once per task.
    fn task_process_started(&mut self, index: usize) {
        let active = &mut self.tasks.active[index];
        if std::mem::replace(&mut active.process_started, true) {
            return;
        }
        let (id, terminal) = (active.task.id.clone(), active.terminal);
        let mut event = json!({ "id": id });
        if let Some(pid) = self.terminal_view.instance(terminal).and_then(|instance| instance.pid) {
            event["processId"] = json!(pid);
        }
        self.host.send("ExtHostTask", "$onDidStartTaskProcess", vec![event]);
    }

    /// `setActiveInstance` and `showPanel(false)`: the panel shows the terminal without focus.
    fn show_task_terminal_silently(&mut self, terminal: u32, cx: &mut Context<Self>) {
        if self.terminal_view.instance(terminal).is_none() {
            return;
        }
        self.terminal_view.set_active(terminal);
        self.open_panel_view(super::terminal_view::TERMINAL_VIEW_ID, cx);
        self.sync_terminals_to_host();
    }

    pub(super) fn forget_task_terminal(&mut self, terminal: u32) {
        self.tasks.forget_terminal(terminal);
    }

    /// The task's end: problem matchers finish, the host hears `$OnDidEndTask`, the waiters get the exit code.
    fn task_ended(&mut self, index: usize, code: Option<i32>, _window: &mut Window, cx: &mut Context<Self>) {
        let mut active = self.tasks.active.remove(index);
        let presentation = active.task.presentation.clone();
        self.tasks.keep_terminal(active.key.clone(), active.terminal, presentation["panel"].as_u64().unwrap_or(PANEL_SHARED));
        let execution = json!({ "id": active.task.id, "task": active.task.to_dto() });
        let mut max_severity = None;
        let mut number_of_matches = 0;
        if let Some(mut collector) = active.collector.take() {
            let mut changes = Vec::new();
            collector.done(&WorkbenchMarkers(self), &mut changes);
            self.apply_marker_changes(changes, cx);
            self.host.send("ExtHostTask", "$onDidEndTaskProblemMatchers", vec![json!({ "execution": execution, "hasErrors": collector.max_severity == Some(SEVERITY_ERROR) })]);
            max_severity = collector.max_severity;
            number_of_matches = collector.number_of_matches;
        }
        // `revealProblems: onProblem` opens Problems after matches (a background task's as they end, `task_output`);
        // `reveal: silent` shows the terminal after a failure or an error match.
        if !active.task.is_background && presentation["revealProblems"].as_u64() == Some(REVEAL_PROBLEMS_ON_PROBLEM) && number_of_matches > 0 {
            self.open_panel_view(MARKERS_VIEW_ID, cx);
        } else if presentation["reveal"].as_u64() == Some(REVEAL_SILENT) && (code.unwrap_or(0) != 0 || max_severity == Some(SEVERITY_ERROR)) {
            self.show_task_terminal_silently(active.terminal, cx);
        }
        self.task_status_end(active.terminal, code, active.task.is_background, max_severity);
        self.host.send("ExtHostTask", "$OnDidEndTask", vec![execution, json!(active.start_id)]);
        for waiter in active.waiters {
            let _ = waiter.send(code);
        }
        // `ProcessEnded` without an exit code comes first; a busy run then goes `Inactive`.
        let inactive_waiters = self.tasks.inactive_waiters.remove(&active.task.map_key()).unwrap_or_default();
        if code.is_none() || active.busy {
            for waiter in inactive_waiters {
                let _ = waiter.send(code.is_none());
            }
        }
    }

    /// debugTaskRunner.ts `runTask` on the task service: a running instance that is not busy needs nothing, a busy
    /// one is waited for until it goes inactive, else the task runs; a background run is waited for until inactive.
    pub(super) fn run_task_for_debug(&mut self, task: Task, window: &mut Window, cx: &mut Context<Self>) -> DebugTaskWait {
        let running = self.tasks.active.iter().find(|active| active.task.map_key() == task.map_key()).map(|active| active.busy);
        if running == Some(false) {
            return DebugTaskWait::Idle;
        }
        if running.is_none() && !task.is_background {
            return DebugTaskWait::Exit(self.run_task(task, window, cx));
        }
        let (sender, receiver) = oneshot::channel();
        self.tasks.inactive_waiters.entry(task.map_key()).or_default().push(sender);
        if running.is_none() {
            drop(self.run_task(task, window, cx));
        }
        DebugTaskWait::Inactive(receiver)
    }

    /// Whether a launched task fired `Active` (debugTaskRunner.ts `taskStarted`), `None` before it launched.
    pub(super) fn debug_task_started(&self, task: &Task) -> Option<bool> {
        self.tasks.active.iter().find(|active| active.task.map_key() == task.map_key()).map(|active| active.started)
    }

    fn apply_marker_changes(&mut self, changes: Vec<MarkerChange>, cx: &mut Context<Self>) {
        for change in changes {
            match change {
                MarkerChange::Set { owner, resource, markers } => {
                    let uri = json!({ "$mid": 1, "scheme": "file", "path": resource });
                    self.change_many_markers(&owner, &json!([[uri, markers, false]]), cx);
                }
                MarkerChange::Remove { owner, resources } => {
                    let entries: Vec<Value> = resources.iter().map(|resource| json!([{ "$mid": 1, "scheme": "file", "path": resource }, [], false])).collect();
                    self.change_many_markers(&owner, &json!(entries), cx);
                }
            }
        }
    }

    /// `workbench.action.tasks.runTask`: a label, a task identifier object, or the pick of every task.
    pub(super) fn run_task_command(&mut self, argument: Value, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        if argument.is_null() {
            self.show_run_task_picker(None, window, cx);
            return Outcome::done();
        }
        let fetched = self.fetch_tasks(argument["type"].as_str().map(str::to_owned), cx);
        let (reply, receiver) = oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let tasks = fetched.await.unwrap_or_default();
            let Some(task) = find_task(&tasks, &argument) else {
                // `_doRunTaskCommand(tasks, type, name)`: the picker, filtered by the name.
                let name = argument.as_str().map(str::to_owned).or_else(|| argument["task"].as_str().map(str::to_owned));
                let _ = workbench.update_in(cx, |workbench, window, cx| workbench.show_run_task_picker(name, window, cx));
                let _ = reply.send(Ok(Value::Null));
                return;
            };
            // `_runTaskCommand`: a name or identifier the resolver finds runs as it is (`this.run(task)`), with no
            // problem matcher prompt; the prompt is for a name only `configurationProperties.identifier` matches.
            let Ok(ended) = workbench.update_in(cx, |workbench, window, cx| {
                workbench.add_recent_task(&task);
                workbench.run_task(task, window, cx)
            }) else {
                return;
            };
            let code = ended.await.ok().flatten();
            let _ = reply.send(Ok(json!({ "exitCode": code })));
        })
        .detach();
        Outcome::Pending(receiver)
    }
}

async fn run_dependencies(workbench: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, dependencies: Vec<Task>, in_sequence: bool) -> bool {
    if in_sequence {
        for task in dependencies {
            let Ok(ended) = workbench.update_in(cx, |workbench, window, cx| workbench.run_task(task, window, cx)) else { return false };
            if ended.await.ok().flatten() != Some(0) {
                return false;
            }
        }
        return true;
    }
    let mut started = Vec::new();
    for task in dependencies {
        let Ok(ended) = workbench.update_in(cx, |workbench, window, cx| workbench.run_task(task, window, cx)) else { return false };
        started.push(ended);
    }
    join_all(started).await.into_iter().all(|code| code.ok().flatten() == Some(0))
}

/// `TaskSourceDTO.to`: the folder a provider's task names as its scope, else the first one.
fn dto_folder<'a>(dto: &Value, folders: &'a [Option<PathBuf>]) -> Option<&'a Path> {
    let scope = Some(&dto["source"]["scope"]).filter(|scope| scope.is_object()).map(|scope| PathBuf::from(crate::uri::json_fs_path(scope)));
    folders.iter().find(|folder| scope.is_some() && **folder == scope).or(folders.first())?.as_deref()
}

/// `getTask`: a label (the configured name or `source: name`) or a task identifier.
pub(super) fn find_task(tasks: &[Task], reference: &Value) -> Option<Task> {
    match reference {
        Value::String(label) => tasks.iter().find(|task| task.label == *label || task.name == *label || task.id == *label).cloned(),
        Value::Object(identifier) => {
            let matches = |task: &Task| identifier.iter().all(|(key, value)| key == "_key" || task.definition.get(key) == Some(value));
            tasks.iter().find(|task| task.configures && matches(task)).or_else(|| tasks.iter().find(|task| matches(task))).cloned()
        }
        _ => None,
    }
}

/// `ITaskService.getTask(folder, identifier)`: the folder's task, else the user's, never another folder's. Without a
/// folder, any task.
pub(super) fn find_folder_task(tasks: &[Task], folder: Option<&Path>, reference: &Value) -> Option<Task> {
    let Some(folder) = folder else { return find_task(tasks, reference) };
    let (user, others): (Vec<Task>, Vec<Task>) = tasks.iter().cloned().partition(Task::is_user);
    let own: Vec<Task> = others.into_iter().filter(|task| task.workspace_folder.as_deref() == Some(folder)).collect();
    find_task(&own, reference).or_else(|| find_task(&user, reference))
}

/// `_getGroupedTasks`: configured tasks replace the provided tasks they configure; the rest stay.
fn merge_tasks(configured: Vec<Task>, provided: Vec<Task>) -> Vec<Task> {
    let mut result: Vec<Task> = Vec::new();
    for task in &provided {
        match configured.iter().find(|configuration| configuration.configures_task(task)) {
            Some(configuration) => result.push(task.customize(configuration)),
            None => result.push(task.clone()),
        }
    }
    result.extend(configured.into_iter().filter(|task| !task.configures));
    result
}

/// `_buildShellCommandLine` for a POSIX shell: the command line, or the command and its arguments quoted where
/// they hold spaces.
fn shell_command_line(execution: &Value) -> String {
    if let Some(command_line) = execution["commandLine"].as_str() {
        return command_line.to_owned();
    }
    let text = |value: &Value| value.as_str().map(str::to_owned).unwrap_or_else(|| value["value"].as_str().unwrap_or_default().to_owned());
    let quote = |value: String| if value.contains(' ') && !value.starts_with('\'') && !value.starts_with('"') { format!("'{value}'") } else { value };
    let mut parts = vec![quote(text(&execution["command"]))];
    parts.extend(execution["args"].as_array().into_iter().flatten().map(|arg| quote(text(arg))));
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_on_exit_follows_get_wait_on_exit_value() {
        let reuse = WaitOnExit::Message { key: "vs/workbench/contrib/tasks/browser/terminalTaskSystem#reuseTerminal", english: "Terminal will be reused by tasks, press any key to close it." };
        assert_eq!(wait_on_exit(&Value::Null, false), reuse);
        assert_eq!(wait_on_exit(&json!({ "panel": PANEL_NEW }), false), WaitOnExit::Message { key: "vs/workbench/contrib/tasks/browser/terminalTaskSystem#closeTerminal", english: "Press any key to close the terminal." });
        assert_eq!(wait_on_exit(&json!({ "showReuseMessage": false }), false), WaitOnExit::Wait);
        assert_eq!(wait_on_exit(&json!({ "close": true }), false), WaitOnExit::Close);
        assert_eq!(wait_on_exit(&json!({ "reveal": REVEAL_NEVER }), true), WaitOnExit::Wait);
        assert_eq!(wait_on_exit(&json!({ "reveal": REVEAL_NEVER, "close": false }), true), reuse);
    }

    #[test]
    fn a_task_takes_back_its_own_terminal_then_one_of_its_group() {
        let mut tasks = TaskService::default();
        for (terminal, group) in [(1, None), (2, Some("build".to_owned())), (3, None)] {
            tasks.terminals.insert(terminal, TaskTerminal { group, wait_on_exit: WaitOnExit::Wait });
        }
        tasks.keep_terminal("a|0".into(), 1, PANEL_SHARED);
        tasks.keep_terminal("b|0".into(), 2, PANEL_SHARED);
        tasks.keep_terminal("c|0".into(), 3, PANEL_DEDICATED);
        assert_eq!(tasks.take_terminal_to_reuse("c|0", PANEL_SHARED, None), Some(1), "a shared task without a group takes the idle terminal of no group");
        assert_eq!(tasks.take_terminal_to_reuse("c|0", PANEL_DEDICATED, None), Some(3));
        assert_eq!(tasks.take_terminal_to_reuse("c|0", PANEL_DEDICATED, None), None);
        assert_eq!(tasks.take_terminal_to_reuse("b|0", PANEL_NEW, None), None);
        tasks.forget_terminal(2);
        assert_eq!(tasks.take_terminal_to_reuse("b|0", PANEL_SHARED, Some("build")), None);
    }

    /// A multi-root window whose folders b and c configure the same `cppbuild` task under labels of their own, c's the
    /// default build task, beside a folder a that configures none, with one `cppbuild` provider.
    fn two_folders_configure_one_task<'a>(name: &str, cx: &'a mut gpui::TestAppContext) -> (gpui::Entity<Workbench>, std::sync::mpsc::Receiver<crate::host_sync::HostMessage>, PathBuf, &'a mut gpui::VisualTestContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-task-{name}-{}", std::process::id()));
        let configuration = |label: &str, default: bool| json!({ "type": "cppbuild", "label": label, "command": "/usr/bin/g++", "args": ["-g", "a.cpp"], "group": { "kind": "build", "isDefault": default }, "problemMatcher": [] });
        for (folder, tasks) in [("a", vec![]), ("b", vec![configuration("b: build", false)]), ("c", vec![configuration("c: build", true)])] {
            std::fs::create_dir_all(dir.join(folder).join(".vscode")).unwrap();
            std::fs::write(dir.join(folder).join(".vscode/tasks.json"), json!({ "version": "2.0.0", "tasks": tasks }).to_string()).unwrap();
        }
        let workspace_file = dir.join("test.code-workspace");
        std::fs::write(&workspace_file, r#"{ "folders": [{ "path": "a" }, { "path": "b" }, { "path": "c" }] }"#).unwrap();
        let workspace = config::workspace::Workspace::open(workspace_file);
        let (sender, host) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace.clone()), crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace));
        let contributes = json!({ "taskDefinitions": [{ "type": "cppbuild", "required": ["command"], "properties": { "command": { "type": "string" }, "args": { "type": "array" } } }] });
        workbench.update(cx, |workbench, _| {
            *workbench.settings.lock().unwrap() = settings;
            workbench.tasks = TaskService::new(&[("ms-vscode.cpptools", &contributes)]);
            workbench.tasks.providers.push((1, "cppbuild".into()));
        });
        (workbench, host, dir, cx)
    }

    /// The host's `cppbuild` task of `id`, in the folder `scope` when it names one.
    fn cppbuild_task(id: &Value, scope: Option<&Path>, execution: Value) -> Value {
        json!({ "_id": id, "name": "cpp: build", "definition": { "type": "cppbuild", "command": "/usr/bin/g++", "args": ["-g", "a.cpp"] }, "source": { "label": "C/C++", "extensionId": "ms-vscode.cpptools", "scope": scope.map(|path| json!({ "$mid": 1, "scheme": "file", "path": path })) }, "execution": execution, "problemMatchers": [] })
    }

    /// Answers the host's calls: `provided` to `$provideTasks`, and the task asked for, run by `execution`, to
    /// `$resolveTask`, whose arguments it returns.
    fn answer_tasks(host: &std::sync::mpsc::Receiver<crate::host_sync::HostMessage>, provided: &[Value], execution: &Value, cx: &mut gpui::VisualTestContext) -> Vec<Vec<Value>> {
        let mut asked = Vec::new();
        for _ in 0..6 {
            cx.run_until_parked();
            for message in host.try_iter() {
                let answer = match message.method {
                    "$provideTasks" => json!({ "tasks": provided }),
                    "$resolveTask" => {
                        asked.push(message.args.clone());
                        cppbuild_task(&message.args[1]["_id"], None, execution.clone())
                    }
                    _ => Value::Null,
                };
                if let Some(reply) = message.reply {
                    let _ = reply.send(Ok(answer));
                }
            }
        }
        asked
    }

    /// abstractTaskService.ts `_getCustomTaskPromises`: a tasks.json configuration of a contributed type that no
    /// provided task matches goes to the type's provider (`$resolveTask`), whose answer is the task it configures.
    /// The C/C++ extension provides `cppbuild` tasks for the active file only, so `cpp: build` was dropped (rscode#1280).
    /// A provided task takes the configuration of its own folder only.
    #[gpui::test]
    fn a_configuration_no_provided_task_matches_is_resolved_by_its_provider(cx: &mut gpui::TestAppContext) {
        let (workbench, host, dir, cx) = two_folders_configure_one_task("resolve", cx);
        let execution = json!({ "command": "/usr/bin/g++", "args": ["-g", "a.cpp"] });
        for (provided, resolved) in [(None, 2), (Some(cppbuild_task(&json!("p"), Some(&dir.join("b")), execution.clone())), 1)] {
            let fetched = workbench.update(cx, |workbench, cx| workbench.fetch_tasks(None, cx));
            let asked = answer_tasks(&host, provided.as_slice(), &execution, cx);
            let tasks = futures::executor::block_on(fetched).unwrap();
            assert_eq!(asked.len(), resolved, "the provider is asked for the configurations without a provided task");
            assert_eq!((asked[0][0].clone(), asked[0][1]["definition"]["type"].clone()), (json!(1), json!("cppbuild")));
            assert_eq!(tasks.len(), 2, "each folder's configuration is a task");
            for folder in ["b", "c"] {
                let task = tasks.iter().find(|task| task.label == format!("{folder}: build")).expect("the resolved task is listed");
                let execution = task.execution.as_ref().unwrap();
                assert_eq!(execution["command"], "/usr/bin/g++");
                assert!(!task.configures, "the configuration is merged into the resolved task");
                assert_eq!(task.workspace_folder.as_deref(), Some(dir.join(folder).as_path()));
                let cwd = workbench.read_with(cx, |workbench, _| workbench.task_launch_config(task, execution).0.cwd);
                assert_eq!(cwd, dir.join(folder), "it runs in the folder that configures it");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `getMapKey` holds the folder: Run Build Task runs the default of its own folder, and the other folder's task of
    /// the same definition runs beside it.
    #[gpui::test]
    fn one_task_of_two_folders_runs_in_each(cx: &mut gpui::TestAppContext) {
        let (workbench, host, dir, cx) = two_folders_configure_one_task("folders", cx);
        let execution = json!({ "customExecution": "customExecution" });
        let running = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.running_tasks().into_iter().map(|task| (task.label, task.workspace_folder.unwrap())).collect::<Vec<_>>());
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.run_group_command("build", window, cx)));
        answer_tasks(&host, &[], &execution, cx);
        assert_eq!(running(cx), [("c: build".to_owned(), dir.join("c"))]);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.run_task_command(json!("b: build"), window, cx)));
        answer_tasks(&host, &[], &execution, cx);
        assert_eq!(running(cx), [("c: build".to_owned(), dir.join("c")), ("b: build".to_owned(), dir.join("b"))]);
        // debugTaskRunner.ts: a launch does not take another folder's idle run of the same id for its own.
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.tasks.active.iter_mut().for_each(|active| active.busy = false);
            let task = workbench.running_tasks().remove(0);
            assert!(matches!(workbench.run_task_for_debug(task.clone(), window, cx), DebugTaskWait::Idle));
            let other = Task { workspace_folder: Some(dir.join("a")), ..task };
            assert!(matches!(workbench.run_task_for_debug(other, window, cx), DebugTaskWait::Exit(_)));
        });
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// mainThreadTask.ts `$executeTask` and `$terminateTask`: an extension's run is of the folder its handle names, and
    /// its stop ends that run, not the other folder's of the same id, nor one the user starts meanwhile.
    #[gpui::test]
    fn an_extension_runs_and_stops_the_task_of_its_folder(cx: &mut gpui::TestAppContext) {
        let (workbench, host, dir, cx) = two_folders_configure_one_task("handles", cx);
        let execution = json!({ "customExecution": "customExecution" });
        let fetched = workbench.update(cx, |workbench, cx| workbench.fetch_tasks(None, cx));
        answer_tasks(&host, &[], &execution, cx);
        let tasks = futures::executor::block_on(fetched).unwrap();
        assert_eq!(tasks[0].id, tasks[1].id, "the host knows both by one id");
        let request = |method: &str, value: Value, cx: &mut gpui::VisualTestContext| {
            let request = ForwardedRequest { req: 1, proxy: "MainThreadTask", method: method.into(), args: vec![value] };
            workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_task_request(request, window, cx)));
        };
        let handle = |folder: &str| json!({ "id": tasks[0].id, "workspaceFolder": { "$mid": 1, "scheme": "file", "path": dir.join(folder) }, "type": "cppbuild" });
        let running = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.running_tasks().into_iter().map(|task| task.label).collect::<Vec<_>>());

        // A folder that is not open has no tasks, though another has one of the id.
        let gone = ForwardedRequest { req: 1, proxy: "MainThreadTask", method: "$executeTask".into(), args: vec![handle("gone")] };
        assert!(matches!(workbench.update_in(cx, |workbench, window, cx| workbench.handle_task_request(gone, window, cx)), Outcome::Ready(Err(_))));

        // taskConfiguration.ts `fromConfiguration`: an `instanceLimit` of 0 is 1.
        let mut none = tasks[0].clone();
        none.run_options = json!({ "instanceLimit": 0 });
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.run_task(none, window, cx)));
        assert_eq!(running(cx), [tasks[0].label.as_str()]);
        request("$terminateTask", json!(tasks[0].id), cx);
        cx.run_until_parked();

        for folder in ["b", "c"] {
            request("$executeTask", handle(folder), cx);
            answer_tasks(&host, &[], &execution, cx);
        }
        assert_eq!(running(cx), ["b: build", "c: build"]);
        request("$terminateTask", json!(tasks[0].id), cx);
        cx.run_until_parked();
        assert_eq!(running(cx), ["b: build"], "the last run asked for ends");
        request("$terminateTask", json!(tasks[0].id), cx);
        cx.run_until_parked();
        assert!(running(cx).is_empty());

        // Stopped while c is looked up; the user starts b before it is found.
        request("$executeTask", handle("c"), cx);
        request("$terminateTask", json!(tasks[0].id), cx);
        let b = tasks.iter().find(|task| task.label == "b: build").unwrap().clone();
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.run_task(b, window, cx)));
        assert_eq!(running(cx), ["b: build"]);
        answer_tasks(&host, &[], &execution, cx);
        assert_eq!(running(cx), ["b: build"], "c started and stopped");

        // Stopped while c is looked up, and asked for again before it is found: only the second run goes on.
        request("$executeTask", handle("c"), cx);
        request("$terminateTask", json!(tasks[0].id), cx);
        let mut starts = 0;
        for round in 0..6 {
            // One answer behind, so its lookup ends second: the test scheduler ends equal ones in a random order.
            if round == 1 {
                request("$executeTask", handle("c"), cx);
            }
            cx.run_until_parked();
            for message in host.try_iter() {
                starts += usize::from(message.method == "$onDidStartTask");
                let answer = match message.method {
                    "$provideTasks" => json!({ "tasks": [] }),
                    "$resolveTask" => cppbuild_task(&message.args[1]["_id"], None, execution.clone()),
                    _ => Value::Null,
                };
                if let Some(reply) = message.reply {
                    let _ = reply.send(Ok(answer));
                }
            }
        }
        assert_eq!((starts, running(cx)), (2, vec!["b: build".to_owned(), "c: build".into()]));
        request("$terminateTask", json!(tasks[0].id), cx);
        cx.run_until_parked();
        assert_eq!(running(cx), ["b: build"]);

        // With two instances allowed, the user's own, started after the extension's, goes on.
        let mut twice = tasks.iter().find(|task| task.label == "c: build").unwrap().clone();
        twice.run_options = json!({ "instanceLimit": 2 });
        let requested = workbench.update_in(cx, |workbench, window, cx| {
            let requested = workbench.tasks.track_requested(&twice.id);
            drop(workbench.run_requested_task(twice.clone(), Some(requested.clone()), window, cx));
            drop(workbench.run_task(twice.clone(), window, cx));
            requested
        });
        let terminals = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.tasks.active.iter().map(|active| active.terminal).collect::<Vec<_>>());
        let before = terminals(cx);
        assert_eq!((before.len(), requested.get().terminal), (3, Some(before[1])));
        request("$terminateTask", json!(twice.id), cx);
        cx.run_until_parked();
        assert_eq!(terminals(cx), [before[0], before[2]], "the extension's instance ends");
        workbench.update(cx, |workbench, _| workbench.tasks.untrack_requested(&twice.id, &requested));
        assert!(workbench.read_with(cx, |workbench, _| workbench.tasks.requested.is_empty()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// abstractTaskService.ts `_trust`: in Restricted Mode no provider sees a tasks.json entry and no extension runs one
    /// until the user trusts the workspace.
    #[gpui::test]
    fn an_extension_lists_and_runs_tasks_in_a_trusted_workspace_only(cx: &mut gpui::TestAppContext) {
        use crate::workspace_trust::{Startup, WorkspaceTrust};
        let (workbench, host, dir, cx) = two_folders_configure_one_task("trust", cx);
        let execution = json!({ "customExecution": "customExecution" });
        let fetched = workbench.update(cx, |workbench, cx| workbench.fetch_tasks(None, cx));
        answer_tasks(&host, &[], &execution, cx);
        let id = futures::executor::block_on(fetched).unwrap()[0].id.clone();
        workbench.update(cx, |workbench, _| {
            let workspace = workbench.workspace().cloned();
            let startup = Startup { enabled: true, workspace: workspace.as_ref(), empty_window_trusted: false, workspace_storage: &mut workbench.workspace_storage.lock().unwrap(), user_data: Path::new("") };
            let trust = WorkspaceTrust::new(std::sync::Arc::new(std::sync::Mutex::new(storage::Storage::in_memory())), startup);
            workbench.workspace_trust = trust;
        });
        let handle = json!({ "id": id, "workspaceFolder": { "$mid": 1, "scheme": "file", "path": dir.join("c") }, "type": "cppbuild" });
        for (trusted, listed) in [(false, 0), (true, 2)] {
            // A task of the extension's own, which the host sends whole.
            let own = ForwardedRequest { req: 1, proxy: "MainThreadTask", method: "$executeTask".into(), args: vec![cppbuild_task(&json!("own"), None, execution.clone())] };
            workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_task_request(own, window, cx)));
            let mut answers = Vec::new();
            for (method, value) in [("$fetchTasks", Value::Null), ("$executeTask", handle.clone())] {
                let request = ForwardedRequest { req: 1, proxy: "MainThreadTask", method: method.into(), args: vec![value] };
                let Outcome::Pending(answer) = workbench.update_in(cx, |workbench, window, cx| workbench.handle_task_request(request, window, cx)) else { panic!("{method} waits for the answer") };
                answers.push(answer);
            }
            assert!(answer_tasks(&host, &[], &execution, cx).is_empty(), "no provider is asked before the user answers");
            workbench.update(cx, |workbench, _| {
                workbench.workspace_trust.set_workspace_trust(trusted, &mut workbench.workspace_storage.lock().unwrap(), false).unwrap();
                for request in workbench.workspace_trust.requests.drain(..) {
                    let _ = request.send(Ok(if trusted { json!(true) } else { Value::Null }));
                }
            });
            assert_eq!(answer_tasks(&host, &[], &execution, cx).is_empty(), !trusted);
            let mut answers = answers.into_iter().map(|answer| futures::executor::block_on(answer).unwrap());
            assert_eq!(answers.next().unwrap().unwrap().as_array().unwrap().len(), listed);
            assert_eq!(answers.next().unwrap().is_ok(), trusted);
            let running = workbench.read_with(cx, |workbench, _| workbench.running_tasks().into_iter().map(|task| task.label).collect::<Vec<_>>());
            assert_eq!(running, if trusted { vec!["C/C++: cpp: build", "c: build"] } else { vec![] });
            assert_eq!(workbench.read_with(cx, |workbench, _| workbench.tasks.requested.is_empty()), !trusted);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A provider that never answers `$resolveTask` leaves its configurations out after 5 s, not the whole list.
    #[gpui::test]
    fn a_provider_that_never_resolves_does_not_hold_the_task_list(cx: &mut gpui::TestAppContext) {
        let (workbench, host, dir, cx) = two_folders_configure_one_task("stalled", cx);
        let mut fetched = workbench.update(cx, |workbench, cx| workbench.fetch_tasks(None, cx));
        let provided = cppbuild_task(&json!("p"), Some(&dir.join("b")), json!({ "command": "/usr/bin/g++" }));
        let mut unanswered = Vec::new();
        for _ in 0..6 {
            cx.run_until_parked();
            for message in host.try_iter() {
                match (message.method, message.reply) {
                    ("$provideTasks", Some(reply)) => drop(reply.send(Ok(json!({ "tasks": [provided.clone()] })))),
                    ("$resolveTask", reply) => unanswered.push(reply),
                    (_, Some(reply)) => drop(reply.send(Ok(Value::Null))),
                    _ => {}
                }
            }
        }
        assert_eq!((unanswered.len(), fetched.try_recv().unwrap().is_none()), (1, true), "waiting for the provider");
        cx.executor().advance_clock(std::time::Duration::from_secs(5));
        cx.run_until_parked();
        let tasks = fetched.try_recv().unwrap().expect("the list without the task");
        assert_eq!(tasks.iter().map(|task| task.label.as_str()).collect::<Vec<_>>(), ["b: build"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[gpui::test]
    fn tasks_json_errors_go_to_the_tasks_output_channel(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-task-output-{}", std::process::id()));
        let (sender, _host) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let text = workbench.update(cx, |workbench, _| {
            workbench.register_window_log(dir.join("renderer.log"));
            workbench.parse_configured_tasks(&json!({ "version": "2.0.0", "tasks": [{ "type": "missing", "label": "a" }] }), &dir, dir.clone());
            let channel = workbench.output.channel(TASKS_OUTPUT_CHANNEL_ID).expect("the Tasks channel");
            (channel.label.clone(), std::fs::read_to_string(&channel.file).unwrap_or_default())
        });
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(text.0, "Tasks");
        assert!(text.1.starts_with("Error: there is no registered task type 'missing'."), "{}", text.1);
    }

    /// terminalTaskSystem.test.ts `stops a task whose terminate was requested before its terminal was attached` with
    /// mainThreadTask.ts `_requestedExecutions`: a `$terminateTask` that arrives while the task is looked up stops it
    /// once it starts.
    #[gpui::test]
    fn a_task_terminated_before_it_started_stops_when_it_starts(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (sender, host) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let request = |method: &str, args: Vec<Value>| exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadTask", method: method.into(), args };
        let terminated = workbench.update_in(cx, |workbench, window, cx| {
            workbench.tasks.matchers = crate::tasks::problem_matcher::Registry::new(&[]);
            workbench.tasks.providers.push((1, "gulp".into()));
            drop(workbench.handle_task_request(request("$executeTask", vec![json!({ "id": "gulp-build", "workspaceFolder": {}, "type": "gulp" })]), window, cx));
            match workbench.handle_task_request(request("$terminateTask", vec![json!("gulp-build")]), window, cx) {
                Outcome::Ready(result) => result,
                Outcome::Pending(_) => panic!("answered at once"),
            }
        });
        assert_eq!(terminated, Ok(Value::Null));
        let dto = json!({ "_id": "gulp-build", "name": "build", "definition": { "type": "gulp", "task": "build" }, "source": { "label": "gulp" }, "execution": { "customExecution": "customExecution" }, "problemMatchers": [] });
        let mut started = false;
        for _ in 0..4 {
            cx.run_until_parked();
            for message in host.try_iter() {
                match message.method {
                    "$provideTasks" => drop(message.reply.unwrap().send(Ok(json!({ "tasks": [dto.clone()] })))),
                    "$onDidStartTask" => started = true,
                    _ => {}
                }
            }
        }
        assert!(started, "the task started");
        assert!(workbench.read_with(cx, |workbench, _| workbench.running_tasks().is_empty() && workbench.tasks.requested.is_empty()));
    }

    /// terminalTaskSystem.ts with mainThreadTask.ts: a custom execution fires `ProcessStarted` once its pseudoterminal
    /// is ready, at the latest in `onExit`, then `ProcessEnded` with the code its pseudoterminal closed with, before the
    /// task's end; also when the host marks it complete first (`$customExecutionComplete`).
    #[gpui::test]
    fn a_custom_execution_sends_its_process_end_with_the_exit_code(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (sender, host) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let request = |proxy: &'static str, method: &str, args: Vec<Value>| exthost::session::ForwardedRequest { req: 1, proxy, method: method.into(), args };
        workbench.update(cx, |workbench, _| {
            workbench.tasks.matchers = crate::tasks::problem_matcher::Registry::new(&[]);
            workbench.tasks.providers.push((1, "gulp".into()));
        });
        let dto = json!({ "_id": "gulp-build", "name": "build", "definition": { "type": "gulp", "task": "build" }, "source": { "label": "gulp" }, "execution": { "customExecution": "customExecution" }, "problemMatchers": [] });
        let run = |cx: &mut gpui::VisualTestContext| {
            workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_task_request(request("MainThreadTask", "$executeTask", vec![json!({ "id": "gulp-build", "workspaceFolder": {}, "type": "gulp" })]), window, cx)));
            let mut terminal = None;
            for _ in 0..4 {
                cx.run_until_parked();
                for message in host.try_iter() {
                    match message.method {
                        "$provideTasks" => drop(message.reply.unwrap().send(Ok(json!({ "tasks": [dto.clone()] })))),
                        "$onDidStartTask" => terminal = message.args[1].as_u64(),
                        _ => {}
                    }
                }
            }
            terminal.expect("the task started")
        };
        let events = |cx: &mut gpui::VisualTestContext| {
            cx.run_until_parked();
            let messages = host.try_iter().filter(|message| message.method.ends_with("TaskProcess") || message.method == "$OnDidEndTask");
            // The task's end carries the execution, the process events their ids.
            messages.map(|message| (message.method, if message.method == "$OnDidEndTask" { Value::Null } else { message.args[0].clone() })).collect::<Vec<_>>()
        };

        run(cx);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_task_request(request("MainThreadTask", "$customExecutionComplete", vec![json!("gulp-build"), json!(0)]), window, cx)));
        let ended = [("$onDidEndTaskProcess", json!({ "id": "gulp-build", "exitCode": 0 })), ("$OnDidEndTask", Value::Null)];
        let started = events(cx);
        assert_eq!(started[0], ("$onDidStartTaskProcess", json!({ "id": "gulp-build" })), "completed before it was ready");
        assert_eq!(started[1..], ended);

        let terminal = run(cx);
        assert!(events(cx).is_empty(), "the pseudoterminal is not ready yet");
        // extHostTerminalService.ts `ExtHostPseudoterminal`: ready with pid -1, then `onDidClose` with 0.
        let ready = request("MainThreadTerminalService", "$sendProcessReady", vec![json!(terminal), json!(-1), json!(""), Value::Null]);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_terminal_request(ready, window, cx)));
        assert_eq!(events(cx), [("$onDidStartTaskProcess", json!({ "id": "gulp-build", "processId": -1 }))]);
        let exit = request("MainThreadTerminalService", "$sendProcessExit", vec![json!(terminal), json!(0)]);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_terminal_request(exit, window, cx)));
        assert_eq!(events(cx), ended);
    }

    /// terminalTaskSystem.ts `_executeCommand` resolves the matchers' `${workspaceFolder}` (`_collectMatcherVariables`)
    /// of a task without a folder against `folders[0]`, as its command.
    #[gpui::test]
    fn a_task_without_a_folder_resolves_its_matchers_file_prefix_against_the_first_folder(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("rscode-folderless-matcher-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let workspace = config::workspace::Workspace { file: None, folders: vec![config::workspace::WorkspaceFolder::file(dir.clone(), "folder".into())], transient: false };
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let resources = workbench.update(cx, |workbench, _| {
            workbench.tasks = TaskService::new(&[]);
            let task = Task { id: "m".into(), label: "m".into(), problem_matchers: vec![json!("$gulp-tsc")], ..Task::default() };
            let mut collector = workbench.task_collector(&task).unwrap();
            let mut changes = Vec::new();
            collector.process_line("src/a.ts(1,2): 1 broken", &WorkbenchMarkers(workbench), &mut changes);
            collector.done(&WorkbenchMarkers(workbench), &mut changes);
            changes.into_iter().filter_map(|change| match change {
                MarkerChange::Set { resource, .. } => Some(resource),
                MarkerChange::Remove { .. } => None,
            }).collect::<Vec<_>>()
        });
        assert_eq!(resources, [dir.join("src/a.ts")]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// problemCollectors.ts `openModels` follows `modelService.onModelAdded`: a file shown only in another group is
    /// open for `applyTo: openDocuments`.
    #[gpui::test]
    fn a_file_in_another_group_is_open_for_the_problem_collector(cx: &mut gpui::TestAppContext) {
        let (dir, workbench, cx) = crate::workbench::editor_groups::tests::workbench_with("task-open-other-group", &["a.txt"], cx);
        crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
        let open = workbench.read_with(cx, |workbench, _| WorkbenchMarkers(workbench).is_open(&dir.join("a.txt")));
        assert!(open);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// abstractWorkspaceEditingService.ts `confirmRemoveFolders` with the vetoes of abstractTaskService.ts and
    /// debugService.ts: Cancel keeps the folder; Stop and Remove stops the task and the session and removes it once the
    /// session ended; `force` (an extension's `updateWorkspaceFolders`) asks nothing.
    #[gpui::test]
    fn workspace_editing_asks_before_removing_a_folder_with_running_tasks_or_debug_sessions(cx: &mut gpui::TestAppContext) {
        use config::workspace::Workspace;
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("rscode-remove-folder-veto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["User", "a", "b"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let file = dir.join("w.code-workspace");
        std::fs::write(&file, r#"{ "folders": [{ "path": "a" }, { "path": "b" }] }"#).unwrap();
        let workspace = Workspace::open(file);
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let running = |id: &str, folder: &str| ActiveTask { task: Task { id: id.into(), label: id.into(), workspace_folder: Some(dir.join(folder)), ..Task::default() }, key: id.into(), terminal: 99, start_id: None, process_started: true, collector: None, waiters: Vec::new(), busy: true, started: true };
        workbench.update(cx, |workbench, _| {
            workbench.settings.lock().unwrap().update_value("window.dialogStyle", Some(&json!("custom")), config::service::Target::User, None, &[]).unwrap();
            workbench.tasks.active.extend([running("build", "a"), running("watch", "b")]);
            let folder_uri = exthost::scan::file_uri(&dir.join("a"));
            workbench.debug.sessions.push(crate::debug::session::Session::new("s".into(), 1, json!({ "name": "Launch", "type": "node", "request": "attach" }), json!({}), Some(folder_uri), json!({})));
        });
        let folders = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders.iter().map(|folder| folder.name.clone()).collect::<Vec<_>>());
        let remove_first = |force: bool, cx: &mut gpui::VisualTestContext| {
            workbench.update_in(cx, |workbench, window, cx| workbench.update_workspace_folders(0, 1, Vec::new(), force, window, cx)).unwrap();
            cx.run_until_parked();
        };
        let answer = |button: usize, cx: &mut gpui::VisualTestContext| {
            workbench.update(cx, |workbench, cx| {
                let dialog = &workbench.dialogs[0].dialog;
                assert_eq!((dialog.message.as_str(), dialog.detail.as_deref()), ("Remove the folder 'a'?", Some("The task 'build' is running.\nA debug session is running.\n\nRemoving stops them.")));
                assert_eq!(dialog.buttons.iter().map(|button| button.label.as_str()).collect::<Vec<_>>(), ["Stop and Remove", "Cancel"]);
                workbench.close_custom_dialog(button, cx);
            });
            cx.run_until_parked();
        };

        remove_first(false, cx);
        answer(1, cx);
        assert_eq!(folders(cx), ["a", "b"], "Cancel keeps the folder");
        remove_first(false, cx);
        answer(0, cx);
        assert_eq!(folders(cx), ["a", "b"], "the folder stays until the debug session ended");
        workbench.update_in(cx, |workbench, window, cx| workbench.session_ended("s", window, cx));
        cx.run_until_parked();
        assert_eq!(folders(cx), ["b"]);

        remove_first(true, cx);
        assert!(workbench.read_with(cx, |workbench, _| workbench.dialogs.is_empty()), "force asks nothing");
        assert_eq!(folders(cx), Vec::<String>::new());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// abstractTaskService.ts `_vetoRemoveFolders` (`resources.isEqual`) and debugService.ts (`extUri.isEqual`) keep
    /// path case on Linux: removing `Folder` asks about its task only, and leaves the task and the debug session of
    /// `folder` running.
    #[cfg(target_os = "linux")]
    #[gpui::test]
    fn removing_a_folder_vetoes_on_the_work_in_that_path_case_only(cx: &mut gpui::TestAppContext) {
        use config::workspace::Workspace;
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("rscode-remove-folder-two-case-veto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["User", "Folder", "folder"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let file = dir.join("w.code-workspace");
        std::fs::write(&file, r#"{ "folders": [{ "path": "Folder" }, { "path": "folder" }] }"#).unwrap();
        let workspace = Workspace::open(file);
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let running = |id: &str, folder: &str| ActiveTask { task: Task { id: id.into(), label: id.into(), workspace_folder: Some(dir.join(folder)), ..Task::default() }, key: id.into(), terminal: 99, start_id: None, process_started: true, collector: None, waiters: Vec::new(), busy: true, started: true };
        workbench.update(cx, |workbench, _| {
            workbench.settings.lock().unwrap().update_value("window.dialogStyle", Some(&json!("custom")), config::service::Target::User, None, &[]).unwrap();
            workbench.tasks.active.extend([running("build", "Folder"), running("watch", "folder")]);
            let folder_uri = exthost::scan::file_uri(&dir.join("folder"));
            workbench.debug.sessions.push(crate::debug::session::Session::new("s".into(), 1, json!({ "name": "Launch", "type": "node", "request": "attach" }), json!({}), Some(folder_uri), json!({})));
        });
        workbench.update_in(cx, |workbench, window, cx| workbench.update_workspace_folders(0, 1, Vec::new(), false, window, cx)).unwrap();
        cx.run_until_parked();
        workbench.update(cx, |workbench, cx| {
            let dialog = &workbench.dialogs[0].dialog;
            assert_eq!((dialog.message.as_str(), dialog.detail.as_deref()), ("Remove the folder 'Folder'?", Some("The task 'build' is running.\n\nRemoving stops them.")));
            workbench.close_custom_dialog(0, cx);
        });
        cx.run_until_parked();
        let folders = workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders.iter().map(|folder| folder.name.clone()).collect::<Vec<_>>());
        assert_eq!(folders, ["folder"]);
        assert!(workbench.read_with(cx, |workbench, _| workbench.running_tasks().iter().any(|task| task.label == "watch")), "the task of `folder` is not terminated");
        assert!(workbench.read_with(cx, |workbench, _| workbench.debug.sessions.iter().any(|session| session.id == "s")), "the debug session of `folder` is not stopped");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// abstractWorkspaceEditingService.ts `updateFolders` takes the folders to delete (`foldersToDelete`) before it
    /// awaits the confirmation: a folder an extension inserts meanwhile does not shift which folder goes.
    #[gpui::test]
    fn a_folder_change_during_the_remove_confirmation_removes_the_confirmed_folder(cx: &mut gpui::TestAppContext) {
        use config::workspace::Workspace;
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("rscode-remove-folder-meanwhile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["User", "a", "b", "n"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        let file = dir.join("w.code-workspace");
        std::fs::write(&file, r#"{ "folders": [{ "path": "a" }, { "path": "b" }] }"#).unwrap();
        let workspace = Workspace::open(file);
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let running = ActiveTask { task: Task { id: "watch".into(), label: "watch".into(), workspace_folder: Some(dir.join("b")), ..Task::default() }, key: "watch".into(), terminal: 99, start_id: None, process_started: true, collector: None, waiters: Vec::new(), busy: true, started: true };
        workbench.update(cx, |workbench, _| {
            workbench.settings.lock().unwrap().update_value("window.dialogStyle", Some(&json!("custom")), config::service::Target::User, None, &[]).unwrap();
            workbench.tasks.active.push(running);
        });
        workbench.update_in(cx, |workbench, window, cx| workbench.update_workspace_folders(1, 1, Vec::new(), false, window, cx)).unwrap();
        cx.run_until_parked();
        let inserted = super::super::workspace_editing::file_folder_to_add(dir.join("n"), None);
        workbench.update_in(cx, |workbench, window, cx| workbench.update_workspace_folders(0, 0, vec![inserted], true, window, cx)).unwrap();
        workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
        cx.run_until_parked();
        let folders = workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders.iter().map(|folder| folder.name.clone()).collect::<Vec<_>>());
        assert_eq!(folders, ["n", "a"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// abstractTaskService.ts `_registerCommands` and task.contribution.ts: `start_tasks` sets
    /// `taskCommandsRegistered`, enabling the default `workbench.action.tasks.build` keybinding (`shift+cmd+b`).
    #[gpui::test]
    fn start_tasks_sets_task_commands_registered_and_resolves_build_keybinding(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (sender, _host) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let resolver = crate::keybindings::Resolver::new(crate::keybindings::default_keybindings_in(crate::keybindings::Os::Macintosh, &[]), Vec::new());
        let chord = crate::keybindings::parse_keybinding("shift+cmd+b")[0];
        workbench.update_in(cx, |workbench, window, _| {
            let before = workbench.key_context(window);
            assert_eq!(before.get("taskCommandsRegistered"), Some(&Value::Bool(false)));
            // tasks.ts `TASK_RUNNING_STATE`, which enables the Terminal menu's Manage items.
            assert_eq!(before.get("taskRunning"), Some(&Value::Bool(false)));
            assert_eq!(resolver.resolve(&before, &[], chord), crate::keybindings::Resolution::NoMatchingKb);
            workbench.start_tasks();
            let after = workbench.key_context(window);
            assert_eq!(after.get("taskCommandsRegistered"), Some(&Value::Bool(true)));
            workbench.tasks.active.push(ActiveTask { task: Task { id: "build".into(), label: "build".into(), ..Task::default() }, key: "build".into(), terminal: 1, start_id: None, process_started: true, collector: None, waiters: Vec::new(), busy: true, started: true });
            assert_eq!(workbench.key_context(window).get("taskRunning"), Some(&Value::Bool(true)));
            assert_eq!(
                resolver.resolve(&after, &[], chord),
                crate::keybindings::Resolution::KbFound { command: "workbench.action.tasks.build".into(), args: None, bubble: false }
            );
        });
    }

    #[gpui::test]
    fn multi_root_workspace_tasks_are_not_duplicated_per_folder(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-multi-root-tasks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let folder_a = dir.join("a");
        let folder_b = dir.join("b");
        std::fs::create_dir_all(folder_a.join(".vscode")).unwrap();
        std::fs::create_dir_all(&folder_b).unwrap();
        std::fs::create_dir_all(dir.join("c")).unwrap();
        std::fs::write(
            folder_a.join(".vscode/tasks.json"),
            r#"{ "version": "2.0.0", "tasks": [{ "label": "folder-a-task", "type": "shell", "command": "echo a" }] }"#,
        )
        .unwrap();
        let workspace_file = dir.join("test.code-workspace");
        std::fs::write(
            &workspace_file,
            r#"{
                "folders": [{ "path": "a" }, { "path": "b" }, { "path": "c" }],
                "tasks": {
                    "version": "2.0.0",
                    "tasks": [{ "label": "workspace-task", "type": "shell", "command": "echo ws" }]
                }
            }"#,
        )
        .unwrap();
        let workspace = config::workspace::Workspace::open(workspace_file);
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(
            config::registry::Registry::with_extensions(&[]),
            dir.join("User"),
            Some(workspace.clone()),
        )));
        let (sender, _host) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| {
            Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx)
        });
        let labels: Vec<String> = workbench.update(cx, |workbench, _| {
            workbench.configured_tasks().into_iter().map(|task| task.label).collect()
        });
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(labels, vec!["folder-a-task", "workspace-task"]);
    }

    #[test]
    fn a_folder_s_task_is_its_own_or_the_user_s() {
        let task = |folder: &str, label: &str, source: &str| Task { label: label.into(), source: json!({ "label": source }), workspace_folder: Some(folder.into()), ..Task::default() };
        // The user's tasks are in the first folder.
        let tasks = [task("/a", "build", "User"), task("/a", "lint", "User"), task("/a", "build", "Workspace"), task("/b", "build", "Workspace"), task("/a", "gulp: test", "gulp")];
        let find = |folder: Option<&str>, label: &str| find_folder_task(&tasks, folder.map(Path::new), &json!(label)).map(|task| (task.workspace_folder.unwrap(), task.source["label"].clone()));
        assert_eq!(find(Some("/a"), "build"), Some(("/a".into(), json!("Workspace"))));
        assert_eq!(find(Some("/b"), "build"), Some(("/b".into(), json!("Workspace"))));
        assert_eq!(find(Some("/b"), "lint"), Some(("/a".into(), json!("User"))));
        assert_eq!(find(Some("/b"), "gulp: test"), None, "another folder's task");
        assert!(find(None, "gulp: test").is_some());
    }
}
