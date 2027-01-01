// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A window with its core: the settings, the files, and whole turns from the view of the chat to a model on this machine.

mod api;
mod lm;
mod memory;
mod org;
mod rules;

use super::*;
use crate::testing::{FakeEditor, eventually};
use async_trait::async_trait;
use knox_llm::testing::{Received, Reply, Server};
use knox_types::protocol::core::StreamChat;
use knox_types::{CancellationToken, ChatStream, PermissionMode, ToolStatus};
use knox_util::testing::{GlobalDir, TempDir};
use knox_view::controller::Controller;
use knox_view::host::{Scope, ViewHost};
use knox_view::state::ChatState;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::sync::OnceLock;

type Stored = Mutex<HashMap<(Scope, String), String>>;

/// The workbench window around the views.
struct Workbench {
    window: Arc<Window>,
    stored: Stored,
}

#[async_trait]
impl ViewHost for Workbench {
    fn stored(&self, scope: Scope, key: &str) -> Option<String> {
        self.stored.lock().unwrap().get(&(scope, key.into())).cloned()
    }
    fn store(&self, scope: Scope, key: &str, value: Option<&str>) {
        let key = (scope, key.to_string());
        match value {
            Some(value) => drop(self.stored.lock().unwrap().insert(key, value.into())),
            None => drop(self.stored.lock().unwrap().remove(&key)),
        }
    }
    fn on_did_store(&self, _: Arc<dyn Fn(Scope, &str) -> bool + Send + Sync>) {}
    fn locale(&self) -> String {
        "en".into()
    }
    async fn execute_command(&self, id: &str, args: Vec<Value>) -> Result<Value> {
        self.window.editor.run_command(id, args).await
    }
    fn copy_text(&self, _: &str) {}
    fn ide(&self) -> Arc<dyn Ide> {
        self.window.ide.clone()
    }
    fn chat_session(&self) -> Option<String> {
        None
    }
    async fn stream_chat(&self, request: StreamChat, cancel: CancellationToken) -> Result<ChatStream> {
        self.window.core().context("no agent")?.stream_chat(request, cancel).await
    }
}

/// A window on a folder, and the model that its config names.
struct World {
    window: Arc<Window>,
    editor: Arc<FakeEditor>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    /// The chat, which gets the events once it is open.
    view: Arc<OnceLock<Arc<Controller>>>,
    server: Server,
    prompts: Arc<Mutex<Vec<String>>>,
    dir: TempDir,
    storage: TempDir,
    home: GlobalDir,
}

fn answer(deltas: &[Value]) -> Reply {
    let chunk =
        |delta: &Value| json!({ "id": "x", "object": "chat.completion.chunk", "created": 0, "model": "fake", "choices": [{ "index": 0, "delta": delta }] });
    let lines: String = deltas.iter().map(|delta| format!("data: {}\n\n", chunk(delta))).collect();
    Reply::sse(format!("{lines}data: [DONE]\n\n"))
}

fn says(text: &str) -> Reply {
    answer(&[json!({ "role": "assistant", "content": text })])
}

fn runs(id: &str, command: &str) -> Reply {
    calls(id, "builtin_run_terminal_command", json!({ "command": command }))
}

fn calls(id: &str, tool: &str, args: Value) -> Reply {
    let function = json!({ "name": tool, "arguments": args.to_string() });
    answer(&[json!({ "role": "assistant", "content": "", "tool_calls": [{ "index": 0, "id": id, "type": "function", "function": function }] })])
}

impl World {
    /// The model gives one of `replies` after the other.
    async fn new(replies: Vec<Reply>) -> Self {
        Self::with(replies, |_| true, HashMap::new()).await
    }

    /// The replies are for the requests that `is_for` picks; the others fail.
    async fn with(replies: Vec<Reply>, is_for: fn(&Received) -> bool, settings: HashMap<&'static str, Value>) -> Self {
        let replies = Mutex::new(replies.into_iter());
        let server = Server::start(move |request: &Received| {
            if request.method == "GET" {
                return Reply::status(404, "{}");
            }
            let reply = if is_for(request) { replies.lock().unwrap().next() } else { None };
            reply.unwrap_or_else(|| Reply::status(400, "{}"))
        })
        .await;
        Self::on(server, settings).await
    }

    /// A new home, folder and window, with `server` as the model.
    async fn on(server: Server, settings: HashMap<&'static str, Value>) -> Self {
        let (home, dir, storage) = (GlobalDir::new(), TempDir::new("connect"), TempDir::new("connect-storage"));
        let url = server.url("/v1");
        let config = format!(
            "name: Test\nversion: 0.0.1\nschema: v1\nmodels:\n  - name: fake\n    provider: openai\n    model: fake\n    apiKey: test\n    apiBase: {url}\n    \
             roles: [chat]\nskills:\n  disableExternalSkills: true\n"
        );
        fs::write(home.path().join("config.yaml"), config).unwrap();
        Self::open(server, home, dir, storage, settings).await
    }

    async fn open(server: Server, home: GlobalDir, dir: TempDir, storage: TempDir, settings: HashMap<&'static str, Value>) -> Self {
        let editor = Arc::new(FakeEditor { folders: vec![dir.path().into()], settings: Mutex::new(settings), ..Default::default() });
        let shared = Arc::new(Shared::new(storage.path().into(), editor.clone()));
        let (events, view): (Arc<Mutex<Vec<UiEvent>>>, Arc<OnceLock<Arc<Controller>>>) = Default::default();
        let (sink, chat) = (events.clone(), view.clone());
        let ui = Arc::new(move |event: UiEvent| {
            sink.lock().unwrap().push(event.clone());
            if let Some(chat) = chat.get() {
                chat.handle_event(event);
            }
        });
        let prompts: Arc<Mutex<Vec<String>>> = Arc::default();
        let log = prompts.clone();
        let prompt_log: PromptLogger = Arc::new(move |text: &str| log.lock().unwrap().push(text.into()));
        let window = Window::open_on(Handle::current(), shared, editor.clone(), ui, Features::default(), Some(prompt_log));
        window.config.reload_profiles().await.unwrap();
        Self { window, editor, events, view, server, prompts, dir, storage, home }
    }

    /// Another window on the same folder after this one closed.
    async fn restart(self) -> Self {
        if let Some(view) = self.view.get() {
            view.close().await;
        }
        self.window.end().await;
        let settings = self.editor.settings.lock().unwrap().clone();
        Self::open(self.server, self.home, self.dir, self.storage, settings).await
    }

    async fn chat(&self) -> Arc<Controller> {
        let workbench = Workbench { window: self.window.clone(), stored: Stored::default() };
        let chat = Controller::start(None, Arc::new(workbench), self.window.messenger.clone(), Handle::current());
        assert!(self.view.set(chat.clone()).is_ok());
        eventually(|| chat.store.read(|state| state.setup_complete && state.models.selected.is_some())).await;
        chat.set_permission_mode(PermissionMode::AcceptEdits);
        chat
    }

    fn count(&self, is: impl Fn(&UiEvent) -> bool) -> usize {
        self.events.lock().unwrap().iter().filter(|event| is(event)).count()
    }
}

/// A command that says in the file `pid` that it runs, and then does not end.
const WAITS: &str = if cfg!(windows) { "echo 1 > pid & ping -n 60 127.0.0.1 >nul" } else { "echo $$ > pid; exec sleep 60" };

/// Whether the command of [`WAITS`] is left. Only Linux can tell.
fn still_waits(pid: &Path) -> bool {
    let stat = Path::new("/proc").join(fs::read_to_string(pid).unwrap().trim()).join("stat");
    // A process that nobody has waited for yet is a zombie.
    cfg!(target_os = "linux") && fs::read_to_string(stat).is_ok_and(|stat| !stat.contains(") Z "))
}

/// The agent reads, edits and asks git what changed, and the user takes the edit back.
#[tokio::test]
async fn an_edit_of_the_agent_is_in_the_diff_until_it_is_undone() {
    let replies = vec![
        calls("c1", "builtin_read_file", json!({ "filepath": "app.js" })),
        calls("c2", "builtin_edit_file", json!({ "filepath": "app.js", "old_string": "before-agent-edit", "new_string": "after-agent-edit" })),
        calls("c3", "builtin_git_diff", json!({})),
        says("Edited."),
    ];
    let world = World::new(replies).await;
    let file = world.dir.path().join("app.js");
    fs::write(&file, "before-agent-edit\n").unwrap();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(world.dir.path()).args(args).status().unwrap().success(), "{args:?}");
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=knox", "-c", "user.email=knox@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", "Start"]);

    world.window.open_checkpoints().await;
    let chat = world.chat().await;
    chat.send_text("edit the file");
    eventually(|| chat.store.read(|state| !state.chat.is_streaming && state.chat.history.iter().any(|item| item.content == "Edited."))).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), "after-agent-edit\n");
    let told = world.server.last().json()["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(told.contains("-before-agent-edit") && told.contains("+after-agent-edit"), "{told}");

    assert_eq!(world.window.run("knox.undoLastOperation", Vec::new()).await, json!(true));
    assert_eq!(fs::read_to_string(&file).unwrap(), "before-agent-edit\n");
}

/// The state of a call, and whether the loop asked the user for it.
fn tool(chat: &ChatState, id: &str) -> Option<(ToolStatus, bool)> {
    let call = chat.history.iter().flat_map(|item| &item.tool_calls).find(|call| call.id == id)?;
    Some((call.status, call.awaiting_approval))
}

/// From the message in the chat to the model, a command that the user allows, and back to the chat and the disk.
#[tokio::test]
async fn a_turn_from_the_chat_to_the_model_and_back() {
    let world = World::new(vec![runs("c1", "echo made > made.txt"), says("I made it."), says("It has one line.")]).await;
    let chat = world.chat().await;
    // The mode at first is Accept edits, which still asks before a command.
    chat.send_text("make a file");
    eventually(|| chat.store.read(|state| tool(&state.chat, "c1").is_some_and(|(_, asks)| asks))).await;
    assert!(!world.dir.path().join("made.txt").exists());
    chat.approve_tool("c1", false);
    let is_idle = || chat.store.read(|state| !state.chat.is_streaming && state.chat.history.iter().any(|item| item.content == "I made it."));
    eventually(is_idle).await;
    assert_eq!(fs::read_to_string(world.dir.path().join("made.txt")).unwrap(), if cfg!(windows) { "made \r\n" } else { "made\n" });
    assert_eq!(chat.store.read(|state| tool(&state.chat, "c1")).unwrap().0, ToolStatus::Done);
    assert!(world.prompts.lock().unwrap().iter().all(|entry| entry.starts_with(&format!("{0}\n{0}\n", "=".repeat(74)))));
    assert!(world.prompts.lock().unwrap().iter().any(|entry| entry.contains("make a file")));

    let session = chat.store.read(|state| state.chat.session_id.clone());
    let saved = world.home.path().join("sessions").join(format!("{session}.json"));
    eventually(|| fs::read_to_string(&saved).is_ok_and(|text| text.contains("I made it."))).await;

    // The chat goes on in another window with what is on the disk.
    let world = world.restart().await;
    let chat = world.chat().await;
    chat.open_session(&session).await;
    eventually(|| chat.store.read(|state| state.chat.session_id == session && !state.chat.history.is_empty())).await;
    chat.send_text("how long is it?");
    eventually(|| chat.store.read(|state| !state.chat.is_streaming && state.chat.history.iter().any(|item| item.content == "It has one line."))).await;
    let last = world.server.last().json()["messages"].to_string();
    assert!(last.contains("make a file") && last.contains("made.txt") && last.contains("I made it."), "{last}");
}

#[tokio::test]
async fn stop_in_the_chat_ends_the_command_and_the_turn() {
    let world = World::new(vec![runs("c1", WAITS)]).await;
    let chat = world.chat().await;
    chat.set_permission_mode(PermissionMode::FullAuto);
    chat.send_text("wait");
    let pid = world.dir.path().join("pid");
    eventually(|| fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'))).await;
    chat.cancel();
    eventually(|| !still_waits(&pid)).await;
    eventually(|| chat.store.read(|state| !state.chat.is_streaming)).await;
    let (status, _) = chat.store.read(|state| tool(&state.chat, "c1")).unwrap();
    assert!(!matches!(status, ToolStatus::Calling | ToolStatus::Generated), "{status:?}");
    assert_eq!(world.server.all().iter().filter(|request| request.method == "POST").count(), 1);
}

#[tokio::test]
async fn every_setting_that_is_read_is_followed() {
    let world = World::new(Vec::new()).await;
    world.editor.read_settings.lock().unwrap().clear();
    world.window.ide.ide_settings().await.unwrap();
    let read = world.editor.read_settings.lock().unwrap().clone();
    assert_eq!(read.iter().map(String::as_str).collect::<BTreeSet<_>>(), SETTINGS.iter().copied().collect());

    let updates = |event: &UiEvent| matches!(event, UiEvent::OrgUpdate(_));
    world.editor.change_setting("knoxchat.networkMode", json!("allowlist"));
    assert_eq!(world.count(updates), 0);
    world.editor.change_setting("knoxchat.verifyCommand", json!("make test"));
    assert_eq!(world.count(updates), 1);
    let configs = world.window.config.configs();
    eventually(|| {
        let config = configs.borrow().config.clone();
        let command = config.and_then(|config| config.settings.experimental.as_ref()?.agent_verify_command.clone());
        command.as_deref() == Some("make test")
    })
    .await;
}

#[tokio::test]
async fn the_config_is_loaded_again_when_another_program_writes_it() {
    let world = World::new(Vec::new()).await;
    let path = world.home.path().join("config.yaml");
    let config = fs::read_to_string(&path).unwrap();
    // As at first, when an editor truncates the file before it writes.
    fs::write(&path, "").unwrap();
    tokio::time::sleep(CONFIG_INTERVAL + Duration::from_millis(300)).await;
    let title = || world.window.config.configs().borrow().config.as_ref().map(|config| config.settings.models[0].title.clone());
    assert_eq!(title().as_deref(), Some("fake"));
    fs::write(&path, config.replace("name: fake", "name: renamed")).unwrap();
    eventually(|| title().as_deref() == Some("renamed")).await;
}

#[tokio::test]
async fn the_chat_hears_of_files_and_git_once() {
    let world = World::new(Vec::new()).await;
    let changes = |event: &UiEvent| *event == UiEvent::GitStateChanged;
    let at = |path: &str| world.dir.path().join(path);
    world.window.files_changed(&[(at(".git/index.lock"), ChangeType::Created), (at(".git/objects/ab/cd"), ChangeType::Created)]);
    tokio::time::sleep(GIT_DELAY + Duration::from_millis(50)).await;
    assert_eq!(world.count(changes), 0);
    world.window.files_changed(&[(at(".git/HEAD"), ChangeType::Modified)]);
    world.window.files_changed(&[(at("a.ts"), ChangeType::Created)]);
    eventually(|| world.count(changes) > 0).await;
    eventually(|| world.count(|event| matches!(event, UiEvent::RefreshSubmenuItems { .. })) > 0).await;
    assert_eq!(world.count(changes), 1);
    world.window.folders_changed();
    assert_eq!(world.count(|event| matches!(event, UiEvent::RefreshSubmenuItems { .. })), 2);
}

#[tokio::test]
async fn the_chat_hears_of_the_debugger_once_and_of_a_copied_text() {
    let world = World::new(Vec::new()).await;
    let refreshed = |provider: &str| world.count(|event| matches!(event, UiEvent::RefreshSubmenuItems { providers: Some(names) } if names == &[provider]));
    (0..3).for_each(|_| world.window.threads_changed());
    eventually(|| refreshed("debugger") > 0).await;
    tokio::time::sleep(DEBUGGER_DELAY).await;
    assert_eq!(refreshed("debugger"), 1);
    world.window.text_copied(String::new());
    world.window.text_copied("let a = 1;".into());
    eventually(|| refreshed("clipboard") > 0).await;
    assert_eq!(refreshed("clipboard"), 1);
}

#[tokio::test]
async fn a_staged_edit_is_shown_beside_the_text_before() {
    let world = World::new(Vec::new()).await;
    let request = ShowStagedDiff { file_uri: "file:///w/a%20b.ts".into(), before: None, after: Some("new\n".into()) };
    world.window.messenger.request(request).await.unwrap();
    let (command, args) = world.editor.commands.lock().unwrap().last().cloned().unwrap();
    assert_eq!((&*command, &args[2]), ("_workbench.diff", &json!("a b.ts (staged)")));
    let [before, after] = [0, 1].map(|side: usize| uri::to_path(&format!("file://{}", args[side]["path"].as_str().unwrap())));
    assert_eq!((fs::read_to_string(&before).unwrap(), fs::read_to_string(&after).unwrap()), (String::new(), "new\n".into()));
    world.window.messenger.request(OpenGitChange { uri: "file:///w/a.ts".into(), staged: false }).await.unwrap();
    assert_eq!(world.editor.commands.lock().unwrap().last().unwrap().0, "git.openChange");
    let World { window, .. } = world;
    window.close();
    drop(window);
    eventually(|| !after.exists()).await;
}

#[tokio::test]
async fn the_editor_says_whether_the_workspace_is_trusted_and_which_model_steps_in() {
    let editor = FakeEditor { trusted: true, ..Default::default() };
    editor.change_setting(FALLBACK_MODEL, json!("spare"));
    let host = WindowHost(Arc::new(editor));
    assert_eq!((host.is_trusted(), host.fallback_model().as_deref()), (true, Some("spare")));
    let host = WindowHost(Arc::new(FakeEditor::default()));
    assert_eq!((host.is_trusted(), host.fallback_model()), (false, None));
}
