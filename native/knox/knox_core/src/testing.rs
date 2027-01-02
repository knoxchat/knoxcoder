// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A core over a folder on disk, whose models are a server on 127.0.0.1.

use crate::features::{Features, Host};
use crate::memory::{MemoryParts, Switches, WindowMemory};
use crate::org::Department;
use crate::{Core, Parts, answer_for_missing_parts};
use anyhow::{Result, bail};
use async_trait::async_trait;
use futures::future::BoxFuture;
use knox_agent::ast::Grammars;
use knox_llm::oauth::session::SessionKeys;
use knox_llm::testing::{Received, Reply, Server};
use knox_llm::{Jev, Models};
use knox_org::jobs::SeatJobs;
use knox_tools::layer::{IdeLayer, Layered};
use knox_tools::testing::TestCheckpoints;
use knox_types::ide::ToastType;
use knox_types::protocol::Request;
use knox_types::protocol::events::{ChatTurnEvent, UiEvent};
use knox_types::protocol::turn::{CancelChatTurn, ChatTurnOutcome, RunChatTurn};
use knox_types::{ChatHistoryItem, ChatMessage, FileType, Ide, IdeSettings, PermissionMode, Problem, ProblemSeverity, Range, WorkspaceCheckpoints};
use knox_util::fs_ide::FileSystemIde;
use knox_util::messenger::Messenger;
use knox_util::testing::{GlobalDir, Patience, TempDir};
use knox_util::uri;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::runtime::Handle;
use tokio::sync::{Mutex as AsyncMutex, MutexGuard};
use tokio::task::JoinHandle;

/// What the next reads of files fail with.
type Failures = Arc<Mutex<VecDeque<String>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// Is asked before a file or a folder, named by its URI, is read or changed. An error keeps it from happening.
pub type Guard = Arc<dyn Fn(Access, String) -> BoxFuture<'static, Result<()>> + Send + Sync>;

/// What the editor of the user is asked while the core runs.
#[derive(Default)]
pub struct Desk {
    pub settings: Mutex<IdeSettings>,
    pub has_no_folder: AtomicBool,
    pub toasts: Mutex<Vec<String>>,
    /// The button that the user presses on each question that has it.
    pub pressed: Mutex<Option<String>>,
    pub guard: Mutex<Option<Guard>>,
}

struct TestIde {
    files: Arc<dyn Ide>,
    desk: Arc<Desk>,
    checkpoints: Arc<dyn WorkspaceCheckpoints>,
    failures: Failures,
}

impl TestIde {
    async fn check(&self, access: Access, uri: &str) -> Result<()> {
        let guard = self.desk.guard.lock().unwrap().clone();
        match guard {
            Some(guard) => guard(access, uri.into()).await,
            None => Ok(()),
        }
    }
}

#[async_trait]
impl IdeLayer for TestIde {
    fn inner(&self) -> &Arc<dyn Ide> {
        &self.files
    }

    async fn read_file(&self, uri: &str) -> Result<String> {
        // Not for what the core reads by itself.
        let failure = if uri.ends_with(".ts") { self.failures.lock().unwrap().pop_front() } else { None };
        if let Some(failure) = failure {
            bail!(failure);
        }
        self.check(Access::Read, uri).await?;
        self.files.read_file(uri).await
    }

    async fn read_range_in_file(&self, uri: &str, range: Range) -> Result<String> {
        self.check(Access::Read, uri).await?;
        self.files.read_range_in_file(uri, range).await
    }

    async fn list_dir(&self, dir: &str) -> Result<Vec<(String, FileType)>> {
        self.check(Access::Read, dir).await?;
        self.files.list_dir(dir).await
    }

    async fn write_file(&self, uri: &str, contents: &str) -> Result<()> {
        self.check(Access::Write, uri).await?;
        self.files.write_file(uri, contents).await
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        self.check(Access::Write, path).await?;
        self.files.remove_file(path).await
    }

    /// A line that begins with `error` or `warning` is one.
    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>> {
        let text = self.files.read_file(uri.unwrap_or_default()).await?;
        let problem = |line: &str| {
            let severity = [("error", ProblemSeverity::Error), ("warning", ProblemSeverity::Warning)].into_iter().find(|(word, _)| line.starts_with(word))?.1;
            Some(Problem { message: line.into(), severity: Some(severity), ..Default::default() })
        };
        Ok(text.lines().filter_map(problem).collect())
    }

    async fn ide_settings(&self) -> Result<IdeSettings> {
        Ok(self.desk.settings.lock().unwrap().clone())
    }

    async fn workspace_dirs(&self) -> Result<Vec<String>> {
        if self.desk.has_no_folder.load(Ordering::Relaxed) { Ok(Vec::new()) } else { self.files.workspace_dirs().await }
    }

    async fn show_toast(&self, _kind: ToastType, message: &str, actions: &[String]) -> Result<Option<String>> {
        self.desk.toasts.lock().unwrap().push(message.into());
        Ok(self.desk.pressed.lock().unwrap().clone().filter(|pressed| actions.contains(pressed)))
    }

    fn checkpoints(&self) -> Option<Arc<dyn WorkspaceCheckpoints>> {
        Some(self.checkpoints.clone())
    }
}

/// The user trusts the workspace, unless it is `untrusted`.
#[derive(Default)]
pub struct TestHost {
    pub fallback: Option<String>,
    pub untrusted: bool,
}

impl Host for TestHost {
    fn is_trusted(&self) -> bool {
        !self.untrusted
    }

    fn fallback_model(&self) -> Option<String> {
        self.fallback.clone()
    }
}

/// An answer of the model, from the pieces of its messages.
pub fn answer(deltas: &[Value]) -> Reply {
    Reply::events(&deltas.iter().map(chunk).collect::<Vec<_>>())
}

pub fn says(text: &str) -> Reply {
    answer(&[json!({ "role": "assistant", "content": text })])
}

pub fn calls(id: &str, tool: &str, args: Value) -> Reply {
    let function = json!({ "name": tool, "arguments": args.to_string() });
    answer(&[json!({ "role": "assistant", "content": "", "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": function }] })])
}

/// The model wants to run a command in the terminal.
pub fn runs(command: &str) -> Reply {
    calls("c1", "builtin_run_terminal_command", json!({ "command": command }))
}

pub fn chunk(delta: &Value) -> Value {
    json!({ "id": "r", "object": "chat.completion.chunk", "created": 0, "choices": [{ "index": 0, "delta": delta, "finish_reason": null }] })
}

/// What a test can choose.
#[derive(Default)]
pub struct Setup {
    pub files: BTreeMap<String, String>,
    /// What is in `config.yaml` after the models.
    pub config: String,
    pub settings: IdeSettings,
    pub host: TestHost,
    pub features: Features,
    /// The Memory Brain with these switches; else there is only what `features` has.
    pub memory: Option<Switches>,
    /// The checkpoints of the agent; else [`World::checkpoints`] notes what it asks for.
    pub checkpoints: Option<Arc<dyn WorkspaceCheckpoints>>,
    /// The empty home of the core; else [`World`] makes one. What takes a path of it before the core is there needs it first.
    pub home: Option<GlobalDir>,
    /// How many tokens the scripted models take, a tenth of them for the answer.
    pub context_length: Option<u64>,
    /// Jev is at the server of the models, where its requests have a model of their own.
    pub has_jev: bool,
}

/// Questions about permissions are answered by their session and call, for the whole process, and all tests have the session `s1`.
static ONE_AT_A_TIME: AsyncMutex<()> = AsyncMutex::const_new(());

pub struct World {
    pub core: Arc<Core>,
    pub department: Arc<Department>,
    pub desk: Arc<Desk>,
    pub events: Arc<Mutex<Vec<UiEvent>>>,
    pub checkpoints: Arc<TestCheckpoints>,
    pub failures: Failures,
    pub memory: Option<Arc<WindowMemory>>,
    pub server: Server,
    pub dir: TempDir,
    pub home: GlobalDir,
    _alone: MutexGuard<'static, ()>,
}

impl World {
    /// `models` are the names of the models, and `reply` gets each request with the number of requests that this model had before.
    pub async fn new(setup: Setup, models: &[&str], reply: impl Fn(&str, usize, &Value) -> Reply + Send + Sync + 'static) -> Self {
        let alone = ONE_AT_A_TIME.lock().await;
        let seen: Mutex<BTreeMap<String, usize>> = Mutex::default();
        let server = Server::start(move |request: &Received| {
            if request.method == "GET" {
                return Reply::status(404, "{}");
            }
            let body = request.json();
            let model = body["model"].as_str().unwrap();
            let before = {
                let mut seen = seen.lock().unwrap();
                let count = seen.entry(model.to_string()).or_default();
                *count += 1;
                *count - 1
            };
            reply(model, before, &body)
        })
        .await;
        let url = server.url("/v1");
        let options = setup
            .context_length
            .map(|tokens| format!("    defaultCompletionOptions:\n      contextLength: {tokens}\n      maxTokens: {}\n", tokens / 10))
            .unwrap_or_default();
        let model = |name: &&str| {
            format!("  - name: {name}\n    provider: openai\n    model: {name}\n    apiKey: test\n    apiBase: {url}\n    roles: [chat]\n{options}")
        };
        let models = if models.is_empty() { "  []\n".into() } else { models.iter().map(model).collect::<String>() };
        Self::open(setup, server, &models, alone).await
    }

    /// `models` is the list of `config.yaml`, for models that are somewhere else.
    pub async fn with_models(setup: Setup, models: &str) -> Self {
        let alone = ONE_AT_A_TIME.lock().await;
        let server = Server::start(|_: &Received| Reply::status(404, "{}")).await;
        Self::open(setup, server, models, alone).await
    }

    async fn open(setup: Setup, server: Server, models: &str, _alone: MutexGuard<'static, ()>) -> Self {
        let (home, dir) = (setup.home.unwrap_or_else(GlobalDir::new), TempDir::new("core"));
        for (name, text) in &setup.files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let config = format!("name: Test\nversion: 0.0.1\nschema: v1\nmodels:\n{models}skills:\n  disableExternalSkills: true\n{}", setup.config);
        std::fs::write(home.path().join("config.yaml"), config).unwrap();

        let (checkpoints, failures) = (Arc::new(TestCheckpoints::default()), Failures::default());
        let files = FileSystemIde::new(uri::from_path(dir.path())).with_remote_name("local");
        let desk = Arc::new(Desk { settings: Mutex::new(setup.settings), ..Desk::default() });
        let ide_checkpoints = setup.checkpoints.unwrap_or_else(|| checkpoints.clone());
        let ide = Arc::new(Layered(TestIde { files: Arc::new(files), desk: desk.clone(), checkpoints: ide_checkpoints, failures: failures.clone() }));
        let events: Arc<Mutex<Vec<UiEvent>>> = Arc::default();
        let sink = events.clone();
        let (seats, mut features) = (SeatJobs::default(), setup.features);
        features.jobs.push(Box::new(seats.clone()));
        let models = Models::default();
        let memory = setup.memory.map(|switches| {
            WindowMemory::new(MemoryParts {
                runtime: Handle::current(),
                ripgrep: PathBuf::new(),
                catalogs: models.catalogs.clone(),
                blob_size: Box::new(|_| 0),
                switches,
            })
        });
        if let Some(memory) = &memory {
            features = memory.join(features);
        }
        let core = Core::new(Parts {
            ide,
            messenger: Arc::new(Messenger::new(Arc::new(move |event| sink.lock().unwrap().push(event)))),
            models,
            jev: Jev::with_origin(SessionKeys::default(), setup.has_jev.then(|| server.url(""))),
            grammars: Arc::new(Grammars::new("/tmp/knox-fixture-none")),
            host: Arc::new(setup.host),
            runtime: Handle::current(),
            features,
        });
        if let Some(memory) = &memory {
            memory.serve(&core);
        }
        let department = Department::open(&core, seats, memory.as_ref().map(|memory| memory.memory.clone()));
        answer_for_missing_parts(&core);
        core.config.reload_profiles().await.unwrap();
        Self { core, department, desk, events, checkpoints, failures, memory, server, dir, home, _alone }
    }

    /// Asks for something as the UI does.
    pub async fn ask<R: Request>(&self, request: R) -> R::Response {
        self.core.messenger.request(request).await.unwrap()
    }

    /// Starts a turn as the UI does.
    pub fn start(&self, turn: RunChatTurn) -> JoinHandle<Result<ChatTurnOutcome>> {
        let messenger = self.core.messenger.clone();
        tokio::spawn(async move { messenger.request(turn).await })
    }

    pub async fn stop(&self, session: &str) -> bool {
        self.ask(CancelChatTurn { session_id: session.into() }).await
    }

    /// The bodies of the requests for chats that `model` got.
    pub fn requests(&self, model: &str) -> Vec<Value> {
        self.server.all().iter().filter(|request| request.method == "POST").map(Received::json).filter(|body| body["model"] == model).collect()
    }

    /// The events of the turns of a session.
    pub fn turn_events(&self, session: &str) -> Vec<ChatTurnEvent> {
        let events = self.events.lock().unwrap();
        let of_session = events.iter().filter_map(|event| match event {
            UiEvent::ChatTurn { session_id, event, .. } if session_id == session => Some(event.clone()),
            _ => None,
        });
        of_session.collect()
    }

    /// Waits until an event of a turn is one of those that `is_it` knows.
    pub async fn wait_for<T>(&self, session: &str, is_it: impl Fn(&ChatTurnEvent) -> Option<T>) -> T {
        until(|| self.turn_events(session).iter().find_map(&is_it)).await
    }

    /// Waits for a question about a call, and returns the id of the call.
    pub async fn asked(&self, session: &str) -> String {
        self.wait_for(session, |event| match event {
            ChatTurnEvent::ToolAsk { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .await
    }

    pub fn read(&self, file: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join(file)).ok()
    }
}

/// The answers of a model one after the other; the last one again and again.
pub fn in_turn(replies: impl Into<Vec<Reply>>) -> impl Fn(&str, usize, &Value) -> Reply + Send + Sync + 'static {
    let replies = replies.into();
    move |_, before, _| replies[before.min(replies.len() - 1)].clone()
}

/// Waits until `value` has one.
pub async fn until<T>(value: impl Fn() -> Option<T>) -> T {
    let patience = Patience::default();
    loop {
        if let Some(value) = value() {
            return value;
        }
        patience.wait().await;
    }
}

pub fn user(text: &str) -> ChatHistoryItem {
    ChatHistoryItem::new(ChatMessage::user(text))
}

/// A turn in the session `s1` with everything allowed.
pub fn turn(text: &str) -> RunChatTurn {
    RunChatTurn {
        history: vec![user(text)],
        session_id: "s1".into(),
        include_tools: true,
        model_title: "fake".into(),
        permission_mode: Some(PermissionMode::FullAuto),
        turn_id: Some("t1".into()),
        ..Default::default()
    }
}
