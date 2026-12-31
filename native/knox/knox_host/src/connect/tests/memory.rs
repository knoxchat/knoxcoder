// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Memory Brain and recipes in whole windows, from the chat to the requests of the model.

use super::*;
use knox_brain::project;
use knox_brain::recipes::{NewRecipe, Oracle, OracleKind, Status, Step, StepKind, store};
use knox_brain::store::outcomes::ReplayOutcome;
use knox_types::protocol::core::*;
use knox_types::protocol::host::{GetMemoryViewUiState, MemoryViewUiState, RestoreCheckpoint, SaveMemoryViewUiState};
use knox_types::protocol::turn::*;

const DEPLOY: &str = "Our deploy target is the staging cluster heron-seven and we always deploy with the script ship.sh.";
const WORKSPACE: &str = "knoxchat.memoryBrain.workspaceEnabled";

/// Memory asks the model too, for a summary of a chat that ends.
fn is_chat(request: &Received) -> bool {
    request.json()["messages"][0]["content"].as_str().is_some_and(|system| system.contains("You are Knox"))
}

impl World {
    async fn of_chats(replies: Vec<Reply>, settings: &[(&'static str, Value)]) -> Self {
        Self::with(replies, is_chat, settings.iter().cloned().collect()).await
    }

    async fn ask<R: Request>(&self, request: R) -> R::Response {
        self.window.messenger.request(request).await.unwrap()
    }

    /// The view goes on with the last chat of the workspace; this one is empty.
    async fn new_chat(&self) -> Arc<Controller> {
        let chat = self.chat().await;
        chat.new_session(false, true).await;
        chat
    }

    /// Sends a message and waits for the answer.
    async fn talk(&self, chat: &Arc<Controller>, message: &str, answer: &str) {
        let count = |state: &ChatState| state.history.iter().filter(|item| item.content == answer).count();
        let before = chat.store.read(|state| count(&state.chat));
        chat.send_text(message);
        eventually(|| chat.store.read(|state| !state.chat.is_streaming && count(&state.chat) > before)).await;
    }

    /// The bodies of the requests for chats.
    fn requests(&self) -> Vec<Value> {
        self.server.all().iter().filter(|request| request.method == "POST" && is_chat(request)).map(Received::json).collect()
    }

    async fn recipe(&self) -> Option<RecipeListItem> {
        self.ask(RecipeListGet {}).await.recipes.pop()
    }

    fn has_brain(&self) -> bool {
        self.window.memory().unwrap().brain().path().exists()
    }
}

#[tokio::test]
async fn a_new_chat_knows_what_was_said_in_another() {
    let world = World::of_chats(vec![says("Noted."), says("With ship.sh.")], &[]).await;
    let chat = world.chat().await;
    world.talk(&chat, DEPLOY, "Noted.").await;
    let world = world.restart().await;
    let chat = world.new_chat().await;
    world.talk(&chat, "Where do we deploy to?", "With ship.sh.").await;
    let requests = world.requests();
    assert_eq!(requests.len(), 2);
    let messages = requests[1]["messages"].as_array().unwrap();
    assert_eq!(messages.iter().filter(|message| message["role"] == "user").count(), 1);
    let sent = requests[1]["messages"].to_string();
    assert!(sent.contains("heron-seven") && sent.contains("ship.sh") && sent.contains("Where do we deploy to?"), "{sent}");
    // The page shows what the prompt had.
    let injected = world.ask(BrainLastInject {}).await.unwrap();
    assert!(!injected.items.is_empty(), "{:?}", injected.items);
    assert!(world.count(|event| matches!(event, UiEvent::MemoryChanged)) > 0);
}

#[tokio::test]
async fn a_workspace_without_memory_stores_and_sends_nothing() {
    let world = World::of_chats(vec![says("Noted."), says("I do not know."), says("Noted."), says("Nor now.")], &[(WORKSPACE, json!(false))]).await;
    let chat = world.chat().await;
    world.talk(&chat, DEPLOY, "Noted.").await;
    let world = world.restart().await;
    let chat = world.new_chat().await;
    world.talk(&chat, "Where do we deploy to?", "I do not know.").await;
    let sent = world.requests()[1]["messages"].to_string();
    assert!(!sent.contains("heron-seven") && !sent.contains("ship.sh"), "{sent}");
    assert!(!world.has_brain());

    // Switched on while the window is open, it remembers. Switched off again, what is there is not used.
    let on = world.ask(MemoryBrainSettingsSet { workspace_enabled: Some(true), enabled: None }).await;
    assert_eq!((on.enabled, on.workspace_enabled, world.editor.workspace_settings.lock().unwrap().len()), (true, true, 1));
    world.talk(&chat, DEPLOY, "Noted.").await;
    eventually(|| world.count(|event| matches!(event, UiEvent::MemoryChanged)) > 0).await;
    assert!(world.has_brain());
    world.ask(MemoryBrainSettingsSet { enabled: Some(false), workspace_enabled: None }).await;
    let world = world.restart().await;
    let chat = world.new_chat().await;
    world.talk(&chat, "Where do we deploy to?", "Nor now.").await;
    let sent = world.requests()[3]["messages"].to_string();
    assert!(!sent.contains("heron-seven") && !sent.contains("ship.sh"), "{sent}");
}

/// The brain of 2.x goes on here, and 2.x can open what is left of it: no table, index or version is another one.
#[tokio::test]
async fn a_brain_of_2x_keeps_its_form() {
    let world = World::of_chats(vec![says("Use pnpm."), says("Noted.")], &[(WORKSPACE, json!(false))]).await;
    let brain = world.window.memory().unwrap().brain().clone();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../knox_brain/tests/fixtures/db");
    fs::create_dir_all(brain.path().parent().unwrap()).unwrap();
    fs::copy(fixtures.join("2026-12-29.sqlite"), brain.path()).unwrap();
    world.editor.change_setting(WORKSPACE, json!(true));
    let chat = world.chat().await;
    world.talk(&chat, "Which package manager do we use, pnpm or npm?", "Use pnpm.").await;
    let sent = world.requests()[0]["messages"].to_string();
    assert!(sent.contains("Use pnpm, not npm."), "{sent}");
    world.talk(&chat, DEPLOY, "Noted.").await;
    let world = world.restart().await;

    let brain = world.window.memory().unwrap().brain().clone();
    let db = brain.db().unwrap();
    assert!(db.exists("SELECT 1 FROM brain_episodic WHERE content LIKE '%heron-seven%'", []).unwrap());
    let schema: Vec<(String, String, Option<String>)> = db.rows("SELECT type, name, sql FROM sqlite_master ORDER BY type, name", []).unwrap();
    let of_2x: Value = serde_json::from_slice(&fs::read(fixtures.join("2026-12-29.migrated.json")).unwrap()).unwrap();
    assert_eq!((json!(schema), json!(db.value::<i64>("PRAGMA user_version", []).unwrap())), (of_2x["schema"].clone(), of_2x["version"].clone()));
}

/// Work that a test has passed becomes a recipe. The same request in another chat gets it, and taking the files back takes back what the
/// recipe and the memory made of it.
#[tokio::test]
async fn verified_work_is_replayed_and_a_restore_takes_it_back() {
    const ASK: &str = "Add a greeting file that says hi";
    let write = calls("w1", "builtin_write_file", json!({ "filepath": "greeting.txt", "contents": "hi\n", "openAfterWrite": false }));
    let world = World::of_chats(
        vec![write, runs("t1", "make test"), says("Added.")],
        &[("knoxchat.recipes.enabled", json!(true)), ("knoxchat.recipes.autoReplay", json!("exact"))],
    )
    .await;
    // A replay asks git whether the user changed one of its files.
    let init = std::process::Command::new("git").args(["init", "-q"]).current_dir(world.dir.path()).status().unwrap();
    assert!(init.success());
    fs::write(world.dir.path().join("Makefile"), "test:\n\t@grep -q hi greeting.txt\n").unwrap();
    // Windows has no `make`, and `cmd` looks for programs in the folder first.
    #[cfg(windows)]
    fs::write(world.dir.path().join("make.bat"), "@findstr hi greeting.txt >nul\n").unwrap();
    let greeting = world.dir.path().join("greeting.txt");
    world.window.open_checkpoints().await;
    // What the user does between a checkpoint and the turn is no part of the recipe.
    world.window.checkpoints.manager.create_ai_checkpoint(None).await.unwrap();
    fs::write(world.dir.path().join("mine.txt"), "mine\n").unwrap();
    let chat = world.chat().await;
    chat.set_permission_mode(PermissionMode::FullAuto);
    world.talk(&chat, ASK, "Added.").await;
    let mut recipe = world.recipe().await;
    for _ in 0..200 {
        if recipe.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        recipe = world.recipe().await;
    }
    let recipe = recipe.expect("a recipe of the verified work");
    assert_eq!((&*recipe.status, recipe.files, recipe.oracle_command.as_deref()), ("candidate", 1, Some("make")));
    assert!(world.ask(RecipeSetStatus { recipe_id: recipe.id, status: "verified".into() }).await.ok);

    fs::remove_file(&greeting).unwrap();
    chat.new_session(false, true).await;
    chat.set_permission_mode(PermissionMode::FullAuto);
    chat.send_text(ASK);
    let is_done = |state: &ChatState| !state.is_streaming && state.history.last().is_some_and(|item| item.content.contains("with no model call"));
    eventually(|| chat.store.read(|state| is_done(&state.chat))).await;
    assert_eq!(world.requests().len(), 3);
    assert_eq!(fs::read_to_string(&greeting).unwrap(), "hi\n");
    let decision = chat.store.read(|state| state.recipes.current.as_ref().map(|recipe| recipe.decision.clone())).expect("a decision");
    assert_eq!((&*decision.mode, decision.replay.map(|replay| replay.status).as_deref()), ("exact", Some("applied")));
    let recipe = world.recipe().await.unwrap();
    assert_eq!((recipe.uses, recipe.ok, recipe.reverted), (1, 1, 0));

    // What was stored after the replay is remembered until the files go back.
    let store =
        BrainStoreMemory { category: "decision".into(), title: "Greeting".into(), content: "The greeting is in greeting.txt.".into(), ..Default::default() };
    world.ask(store).await;
    let knows = || world.window.memory().unwrap().brain().db().unwrap().exists("SELECT 1 FROM brain_semantic WHERE title = 'Greeting'", []).unwrap();
    assert!(knows());
    let restored =
        world.ask(RestoreCheckpoint { checkpoint_id: decision.undo_checkpoint_id.unwrap(), rewind_memory: Some(true), cleanup_extra_files: None }).await;
    assert!(restored.success && restored.memory_rewound == Some(true), "{restored:?}");
    assert!(!greeting.exists() && !knows());
    let recipe = world.recipe().await.unwrap();
    // The memory of before the replay does not know it, but the user did not want it.
    assert_eq!((recipe.uses, recipe.reverted), (0, 1));
}

/// ORG-144.
#[tokio::test]
async fn a_team_bundle_has_the_proven_recipes_when_the_user_says_so() {
    let world = World::of_chats(Vec::new(), &[("knoxchat.recipes.enabled", json!(true))]).await;
    {
        let db = world.window.memory().unwrap().brain().db().unwrap();
        let project_id = project::resolve_id(&db, &uri::editor_uri(world.dir.path())).unwrap();
        let steps = vec![Step { kind: StepKind::Command, command: Some("make".into()), ..Step::default() }];
        let oracle = Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: Some("make".into()) };
        let new =
            NewRecipe { project_id, title: "Build it".into(), intent_fingerprint: "build it".into(), steps, oracle: Some(oracle), ..NewRecipe::default() };
        let id = store::create(&db, &new).unwrap().0.id;
        store::transition(&db, &id, Status::Verified).unwrap();
        (0..3).for_each(|_| drop(store::record_replay(&db, &id, ReplayOutcome::Ok).unwrap()));
    }
    let file = world.dir.path().join("bundle.json");
    let include = "Include 1 verified recipe(s) as skills";
    for (answer, paths) in [("Leave recipes out", vec![]), (include, vec!["skills/build-it/SKILL.md"])] {
        world.editor.answers.lock().unwrap().extend([file.to_str(), Some(answer), Some("Export unsigned")].map(|answer| answer.map(str::to_owned)));
        world.window.run("knox.team.export", Vec::new()).await;
        let bundle: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(bundle["files"].as_array().unwrap().iter().map(|file| file["path"].as_str().unwrap()).collect::<Vec<_>>(), paths);
    }
}

/// The three cases of `memoryEvents.test.ts`.
#[tokio::test]
async fn the_page_hears_of_writes_only() {
    let world = World::new(vec![says("x")]).await;
    let changes = || world.count(|event| matches!(event, UiEvent::MemoryChanged));
    let tool = |name: &str, args: Value| ToolsCall {
        tool_call: serde_json::from_value(json!({ "id": "c1", "type": "function", "function": { "name": name, "arguments": args.to_string() } })).unwrap(),
        selected_model_title: "fake".into(),
        session_id: Some("s1".into()),
        ..Default::default()
    };
    fs::write(world.dir.path().join("a.txt"), "a").unwrap();
    world.ask(BrainSearchMemories::default()).await;
    world.ask(MemoryBuildContext { message: "hi".into(), session_id: Some("s1".into()), ..Default::default() }).await;
    world.ask(tool("builtin_read_file", json!({ "filepath": "a.txt" }))).await;
    assert_eq!(changes(), 0);
    let store = BrainStoreMemory { category: "decision".into(), title: "Queue".into(), content: "The queue is Redis.".into(), ..Default::default() };
    let id = world.ask(store).await.id;
    assert_eq!(changes(), 1);
    world.ask(BrainDeleteMemories { ids: vec![id] }).await;
    assert_eq!(changes(), 2);
    world.ask(tool("builtin_memory", json!({ "action": "store", "category": "decision", "title": "Cache", "content": "The cache is Redis." }))).await;
    assert!(changes() > 2);
}

#[tokio::test]
async fn every_request_of_the_chat_has_an_answer() {
    let world = World::new(vec![says("x")]).await;
    // The editor changes its own mode, and nothing asks for suggestions for a terminal.
    let others = ["setAgentMode", "terminal/getSuggestions", "terminal/applySuggestion"];
    let all = knox_types::protocol::core::CORE.iter().chain(knox_types::protocol::turn::TURN).chain(["getMemoryViewUiState", "saveMemoryViewUiState"].iter());
    let missing: Vec<_> = all.filter(|name| !world.window.messenger.handles(name) && !others.contains(name)).collect();
    assert_eq!(missing, Vec::<&&str>::new());
}

#[tokio::test]
async fn the_memory_page_keeps_its_switches_and_its_tab() {
    let world = World::of_chats(vec![], &[]).await;
    let get = || async { world.ask(MemoryBrainSettingsGet {}).await };
    assert_eq!(get().await, MemoryBrainSettings { enabled: true, workspace_enabled: true });
    let off = MemoryBrainSettings { enabled: true, workspace_enabled: false };
    assert_eq!(world.ask(MemoryBrainSettingsSet { workspace_enabled: Some(false), enabled: None }).await, off);
    assert_eq!((get().await, world.editor.workspace_settings.lock().unwrap().as_slice()), (off, [WORKSPACE.to_owned()].as_slice()));
    // Off counts at once, and in the settings of the editor too.
    assert!(!world.window.memory().unwrap().memory.is_enabled());
    world.editor.change_setting(WORKSPACE, json!(true));
    assert!(world.window.memory().unwrap().memory.is_enabled());

    assert_eq!(world.ask(GetMemoryViewUiState {}).await, None);
    let state = MemoryViewUiState { active_tab_id: Some("recipes".into()) };
    world.ask(SaveMemoryViewUiState { state: state.clone() }).await;
    assert_eq!(world.ask(GetMemoryViewUiState {}).await, Some(state));
}

#[tokio::test]
async fn memory_sees_what_the_user_types_in_files() {
    let world = World::of_chats(vec![says("Hello.")], &[]).await;
    let chat = world.chat().await;
    world.talk(&chat, "Hello", "Hello.").await;
    let typed = |document: &str, text: &str| {
        for listener in world.editor.text_listeners.lock().unwrap().iter() {
            listener(document, text);
        }
    };
    let held = || async { world.ask(BrainGetEffectiveContext {}).await.sensory_buffer_tokens.unwrap() };
    let before = held().await;
    // No file, and too short.
    typed("untitled:a", "const RETRY_LIMIT_NINE = 9;");
    typed("file:///tmp/knox-fixture/limits.ts", "x");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(held().await, before);
    typed("file:///tmp/knox-fixture/limits.ts", "const RETRY_LIMIT_SEVEN = 7;");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let with_text = held().await;
    assert!(with_text > before, "{before} then {with_text}");

    world.editor.change_setting(WORKSPACE, json!(false));
    typed("file:///tmp/knox-fixture/limits.ts", "const RETRY_LIMIT_EIGHT = 8;");
    tokio::time::sleep(Duration::from_millis(500)).await;
    world.editor.change_setting(WORKSPACE, json!(true));
    assert_eq!(held().await, with_text);
}

/// All windows of the app write into one log, and each shows its own.
#[tokio::test]
async fn the_log_has_the_hooks_of_this_window() {
    let world = World::of_chats(vec![says("Hello.")], &[]).await;
    let config = world.home.path().join("config.yaml");
    let text = fs::read_to_string(&config).unwrap() + "hooks:\n  UserPromptSubmit:\n    - command: echo from-the-hook\n";
    fs::write(&config, text).unwrap();
    let other = TempDir::new("other-window");
    let editor = Arc::new(FakeEditor { folders: vec![other.path().into()], ..Default::default() });
    let shared = Arc::new(Shared::new(world.storage.path().into(), editor.clone()));
    let second = Window::open_on(Handle::current(), shared, editor.clone(), Arc::new(|_| {}), Features::default(), None);
    let chat = world.chat().await;
    world.talk(&chat, "Hello", "Hello.").await;
    let lines = |editor: &FakeEditor| {
        editor.output.lock().unwrap().iter().filter(|(channel, line)| *channel == "Knox Hooks" && line.contains("echo from-the-hook")).count()
    };
    eventually(|| lines(&world.editor) == 1).await;
    assert_eq!(lines(&editor), 0);
    second.end().await;
}

/// The window closes while the agent runs a command: what was answered before is there again, and the command is gone.
#[tokio::test]
async fn a_window_that_closes_in_a_turn_loses_no_answer() {
    let world = World::of_chats(vec![says("Noted."), runs("c1", "echo $$ > pid; exec sleep 60"), says("With ship.sh.")], &[]).await;
    let chat = world.chat().await;
    chat.set_permission_mode(PermissionMode::FullAuto);
    world.talk(&chat, DEPLOY, "Noted.").await;
    let session = chat.store.read(|state| state.chat.session_id.clone());
    chat.send_text("wait");
    let pid = world.dir.path().join("pid");
    eventually(|| fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'))).await;
    let stat = Path::new("/proc").join(fs::read_to_string(&pid).unwrap().trim()).join("stat");
    let world = tokio::time::timeout(Duration::from_secs(10), world.restart()).await.expect("the window closes");
    assert!(fs::read_to_string(&stat).map_or(true, |stat| stat.contains(") Z ")), "the command still runs");

    let chat = world.chat().await;
    chat.open_session(&session).await;
    let said = chat.store.read(|state| state.chat.history.iter().map(|item| item.content.clone()).collect::<Vec<_>>());
    assert!(said.iter().any(|text| text == "Noted."), "{said:?}");
    let chat_of_before = chat.store.read(|state| state.chat.session_id.clone());
    assert_eq!(chat_of_before, session);
    chat.new_session(false, false).await;
    world.talk(&chat, "Where do we deploy to?", "With ship.sh.").await;
    let sent = world.requests().last().unwrap()["messages"].to_string();
    assert!(sent.contains("heron-seven"), "{sent}");
}

/// The window closes while memory waits for the model in a sleep.
#[tokio::test]
async fn a_window_that_closes_in_a_sleep_keeps_the_memories() {
    let settings = HashMap::new();
    let server = Server::start(|request: &Received| if request.method == "GET" { Reply::status(404, "{}") } else { Reply::Hang }).await;
    let world = World::on(server, settings).await;
    let store = |number: usize| BrainStoreMemory {
        category: "decision".into(),
        title: format!("Port of service {number}"),
        content: format!("The service number {number} listens on port {} of the host heron-{number}.", 8000 + number),
        ..Default::default()
    };
    for number in 0..30 {
        world.ask(store(number)).await;
    }
    let chat = world.chat().await;
    drop(chat);
    let messenger = world.window.messenger.clone();
    let before = world.server.count();
    let sleep = tokio::spawn(async move { messenger.request(BrainConsolidate {}).await });
    eventually(|| world.server.count() > before || sleep.is_finished()).await;
    assert!(!sleep.is_finished(), "the sleep asked no model");
    let world = tokio::time::timeout(Duration::from_secs(10), world.restart()).await.expect("the window closes");
    let _ = tokio::time::timeout(Duration::from_secs(5), sleep).await.expect("the sleep ends");
    let brain = world.window.memory().unwrap().brain().clone();
    let count = brain.db().unwrap().count("SELECT COUNT(*) FROM brain_semantic WHERE title LIKE 'Port of service %'", []).unwrap();
    let is_whole = brain.db().unwrap().value::<String>("PRAGMA integrity_check", []).unwrap();
    assert_eq!((count, is_whole.as_deref()), (30, Some("ok")));
}
