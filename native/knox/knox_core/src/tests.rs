// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use crate::features::{EndedTurn, Features, Memory, RecipeStart, Recipes};
use crate::memory::Switches;
use crate::testing::{Setup, World, calls, in_turn, runs, says, turn, until, user};
use anyhow::Result;
use async_trait::async_trait;
use futures::StreamExt;
use knox_brain::soul::outcome::Outcome;
use knox_llm::messages::content::render;
use knox_llm::testing::{Reply, Server};
use knox_types::protocol::core::*;
use knox_types::protocol::events::{ChatTurnEvent, UiEvent};
use knox_types::protocol::jobs::{JobAction, JobEvent, JobKind, JobStatus};
use knox_types::protocol::turn::*;
use knox_types::{CancellationToken, ChatMessage, ChatStreamItem, IdeSettings, Session, SlashCommandDescription};
use serde_json::json;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TERMINAL: &str = "builtin_run_terminal_command";

async fn world(files: &[(&str, &str)]) -> World {
    let files = files.iter().map(|(name, text)| (name.to_string(), text.to_string())).collect();
    World::new(Setup { files, ..Default::default() }, &["fake"], in_turn([says("hi")])).await
}

fn git(dir: &Path, args: &[&str]) {
    let settings = ["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "init.defaultBranch=main"];
    let output = Command::new("git").args(settings).args(args).current_dir(dir).output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
}

#[tokio::test]
async fn every_request_of_the_ui_has_an_answer() {
    let world = World::new(Setup { memory: Some(Switches::default()), ..Default::default() }, &["fake"], in_turn([says("hi")])).await;
    // The editor changes its own mode and answers for recipes and settings, and nothing asks for suggestions for a terminal.
    let others = ["setAgentMode", "terminal/getSuggestions", "terminal/applySuggestion"];
    let others = |name: &str| others.contains(&name) || name.starts_with("knox/recipe") || name.starts_with("knox/memoryBrainSettings");
    let missing: Vec<_> = CORE.iter().chain(TURN).filter(|name| !world.core.messenger.handles(name) && !others(name)).collect();
    assert_eq!(missing, Vec::<&&str>::new());
}

#[tokio::test]
async fn a_department_that_is_switched_off_says_so() {
    let world = world(&[]).await;
    let board = world.ask(OrgBoard {}).await;
    assert_eq!((board.enabled, board.columns.len()), (false, 9));
}

/// `data:` of the config: the server gets what the user did, so the switch for the network counts for it.
#[tokio::test]
async fn nothing_about_the_use_of_knox_is_sent_to_a_host_that_is_not_allowed() {
    let server = Server::start(|_| Reply::json("{}")).await;
    let world = world(&[]).await;
    let config = world.home.path().join("config.yaml");
    let data = format!("data:\n  - name: team\n    destination: {}\n    schema: 0.2.0\n", server.url("/events"));
    std::fs::write(&config, std::fs::read_to_string(&config).unwrap() + &data).unwrap();
    world.ask(ConfigReload {}).await;
    let data = json!({ "prompt": "p", "completion": "c", "modelTitle": "m", "modelProvider": "fake", "sessionId": "s1" });
    let event = || DevdataLog { name: "chatInteraction".into(), data: data.as_object().unwrap().clone() };
    let local = knox_util::paths::dev_data_file("chatInteraction");
    let lines = || std::fs::read_to_string(&local).map_or(0, |text| text.lines().count());
    world.desk.settings.lock().unwrap().network_mode = Some("deny".into());
    world.ask(event()).await;
    until(|| (lines() == 1).then_some(())).await;
    *world.desk.settings.lock().unwrap() =
        IdeSettings { network_mode: Some("allowlist".into()), network_allowlist: Some(vec!["127.0.0.1".into()]), ..Default::default() };
    world.ask(event()).await;
    until(|| (server.count() > 0).then_some(())).await;
    assert_eq!((lines(), server.count()), (2, 1));
}

/// Notes what it is told.
#[derive(Clone, Default)]
struct Notes(Arc<Mutex<Vec<String>>>);

impl Notes {
    fn add(&self, note: String) {
        self.0.lock().unwrap().push(note);
    }

    fn all(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl Memory for Notes {
    fn use_model(&self, llm: Arc<dyn knox_types::Llm>) {
        self.add(format!("model {}", llm.title()));
    }

    async fn turn_started(&self, turn: &StartTurn, _: &str) -> u64 {
        self.add(format!("started {}", turn.user_message));
        900
    }

    fn outcome(&self, _: &str) -> Outcome {
        self.add("outcome?".into());
        Outcome { succeeded: Some(true), is_corrected: false }
    }

    async fn turn_ended(&self, ended: &EndedTurn) {
        self.add(format!("ended {:?} {}", ended.outcome.succeeded, ended.tools));
    }

    async fn forget_session(&self, session_id: &str) {
        self.add(format!("forget {session_id}"));
    }
}

#[async_trait]
impl Recipes for Notes {
    async fn turn_started(&self, _: &StartTurn, _: &str) -> RecipeStart {
        self.add("recipe?".into());
        RecipeStart { decision: None, hint: Some("As last time.".into()) }
    }

    async fn turn_ended(&self, _: &FinishTurn, _: &str) -> Option<RecipeCaptureOutcome> {
        self.add("capture".into());
        Some(RecipeCaptureOutcome::default())
    }
}

#[tokio::test]
async fn memory_and_recipes_hear_of_a_turn_in_order() {
    let notes = Notes::default();
    let features = Features { memory: Arc::new(notes.clone()), recipes: Arc::new(notes.clone()), ..Default::default() };
    let world = World::new(Setup { features, ..Default::default() }, &["fake"], in_turn([says("hi")])).await;
    until(|| notes.all().contains(&"model fake".to_string()).then_some(())).await;
    notes.0.lock().unwrap().clear();

    let started = world.ask(StartTurn { session_id: "s1".into(), user_message: "Fix the parser".into(), ..Default::default() }).await;
    assert_eq!((started.memory_build_timeout_ms, started.recipe_hint.as_deref()), (900, Some("As last time.")));
    let tool = TurnTool { name: "builtin_edit_file".into(), status: "done".into(), args: Some(json!({ "filepath": "src/parse.rs" })), ..Default::default() };
    let captured = world.ask(FinishTurn { session_id: "s1".into(), assistant_message: "Done.".into(), turn_tools: vec![tool], ..Default::default() }).await;
    assert!(captured.is_some());
    let heard = until(|| Some(notes.all()).filter(|notes| notes.len() == 5)).await;
    assert_eq!(heard[..4], ["started Fix the parser", "recipe?", "capture", "outcome?"]);
    assert!(heard[4].starts_with("ended Some(true) ") && heard[4].contains("src/parse.rs"), "{}", heard[4]);
}

#[tokio::test]
async fn a_chat_is_saved_listed_and_deleted() {
    let notes = Notes::default();
    let features = Features { memory: Arc::new(notes.clone()), ..Default::default() };
    let world = World::new(Setup { features, ..Default::default() }, &["fake"], in_turn([says("hi")])).await;
    let session = Session { session_id: "s1".into(), title: "Parser".into(), history: vec![user("Fix the parser")], ..Default::default() };
    world.ask(HistorySave { session }).await;
    assert_eq!(world.ask(HistoryList::default()).await.iter().map(|session| &*session.title).collect::<Vec<_>>(), ["Parser"]);
    assert_eq!(world.ask(HistoryLoad { id: "s1".into() }).await.history.len(), 1);
    world.ask(HistoryDelete { id: "s1".into() }).await;
    assert!(world.ask(HistoryList::default()).await.is_empty());
    until(|| notes.all().contains(&"forget s1".to_string()).then_some(())).await;
}

#[tokio::test]
async fn the_config_follows_its_files() {
    let world = world(&[]).await;
    let config = world.home.path().join("config.yaml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, text.replace("name: fake", "name: renamed")).unwrap();
    let title = async || world.core.current_config().await.unwrap().settings.models[0].title.clone();
    assert_eq!(title().await, "fake");
    world.ask(FilesChanged { uris: vec!["file:///tmp/knox-fixture/other.txt".into()] }).await;
    assert_eq!(title().await, "fake");
    world.ask(FilesChanged { uris: vec![knox_util::uri::from_path(&config)] }).await;
    assert_eq!(title().await, "renamed");
    until(|| world.events.lock().unwrap().iter().any(|event| matches!(event, UiEvent::ConfigUpdate(_))).then_some(())).await;

    let rules = world.dir.path().join("AGENTS.md");
    std::fs::write(&rules, "Answer in rhyme.").unwrap();
    world.ask(FilesChanged { uris: vec![knox_util::uri::from_path(&rules)] }).await;
    assert!(world.core.current_config().await.unwrap().settings.system_message.as_deref().unwrap_or_default().contains("Answer in rhyme."));
}

#[tokio::test]
async fn many_new_files_refresh_the_list_once() {
    let world = world(&[]).await;
    let refreshes = || {
        let events = world.events.lock().unwrap();
        events.iter().filter(|event| matches!(event, UiEvent::RefreshSubmenuItems { providers: Some(names) } if names[0] == "file")).count()
    };
    for name in ["a", "b", "c"] {
        world.ask(FilesCreated { uris: vec![format!("file:///tmp/knox-fixture/{name}")] }).await;
        world.ask(FilesDeleted { uris: vec![format!("file:///tmp/knox-fixture/{name}")] }).await;
    }
    assert_eq!(refreshes(), 0);
    until(|| (refreshes() > 0).then_some(())).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(refreshes(), 1);
}

async fn text_of(world: &World, request: StreamChat) -> Result<String> {
    let mut stream = world.core.stream_chat(request, CancellationToken::new()).await?;
    let mut text = String::new();
    while let Some(item) = stream.next().await {
        if let ChatStreamItem::Chunk(message) = item? {
            text += &render(&message);
        }
    }
    Ok(text)
}

#[tokio::test]
async fn a_chat_without_the_agent() {
    let world = world(&[]).await;
    let request = StreamChat { messages: vec![ChatMessage::user("hello")], title: "fake".into(), ..Default::default() };
    assert_eq!(text_of(&world, request.clone()).await.unwrap(), "hi");
    let command = SlashCommandDescription { name: "nothing".into(), description: String::new(), prompt: None, params: None };
    let command = SlashCommandCall { command, input: "/nothing".into(), context_items: Vec::new(), history_index: 0, selected_code: Vec::new() };
    let error = text_of(&world, StreamChat { slash_command: Some(command), ..request }).await.unwrap_err();
    assert!(error.to_string().contains("nothing"), "{error}");
    assert_eq!(world.ask(LlmListModels { title: "other".into() }).await, None);
}

/// Edits wait for the user while a session is in review.
#[tokio::test]
async fn reviewed_edits_are_applied_or_thrown_away() {
    let create = |name: &str| calls(name, "builtin_create_new_file", json!({ "filepath": name, "contents": "made\n" }));
    let world = World::new(Setup::default(), &["fake"], in_turn([create("a.txt"), create("b.txt"), says("done")])).await;
    let review = |action: &str, file_uris: Option<Vec<String>>| AgentReview { action: action.into(), session_id: Some("s1".into()), file_uris };
    assert_eq!(world.ask(review("apply", None)).await.error.as_deref(), Some("Review mode is not active"));
    assert!(world.ask(review("enable", None)).await.enabled);
    world.ask(turn("go")).await;
    assert!(world.read("a.txt").is_none() && world.read("b.txt").is_none());

    let files: Vec<String> = world.ask(review("status", None)).await.files.into_iter().map(|file| file.file_uri).collect();
    assert_eq!(files.len(), 2);
    let shown = world.ask(review("diff", Some(vec![files[0].clone()]))).await;
    assert_eq!((shown.before, shown.after.as_deref()), (None, Some("made\n")));
    assert_eq!(world.ask(review("disable", None)).await.error.as_deref(), Some("Apply or discard the staged edits first"));
    assert!(world.ask(review("apply", Some(vec![files[0].clone()]))).await.ok);
    assert_eq!(world.read("a.txt").as_deref(), Some("made\n"));
    assert!(world.ask(review("discard", None)).await.files.is_empty());
    assert!(!world.ask(review("disable", None)).await.enabled);
    assert!(world.read("b.txt").is_none());
}

/// What the agent did in its worktree is still there when the window opens again. 2.x threw it away on `enter`.
#[tokio::test]
async fn a_worktree_outlives_its_window() {
    leave_a_worktree(|_| {}).await;
}

/// As the temporary folder of macOS is.
#[cfg(unix)]
#[tokio::test]
async fn a_worktree_outlives_its_window_also_behind_a_link() {
    let real = knox_util::testing::TempDir::new("trees");
    leave_a_worktree(|trees| {
        std::fs::create_dir_all(trees.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(real.path(), trees).unwrap();
    })
    .await;
}

/// `prepare` gets the folder for the worktrees of the repository, which is not there yet.
async fn leave_a_worktree(prepare: impl FnOnce(&Path)) {
    let world = world(&[("a.txt", "one\n")]).await;
    let dir = world.dir.path();
    git(dir, &["init", "-q"]);
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "one"]);
    prepare(knox_tools::worktree::default_path(&knox_util::paths::real(dir).unwrap(), "s1").parent().unwrap());
    let ask = |action: &str| AgentWorktree { action: action.into(), session_id: Some("s1".into()) };
    assert_eq!(world.ask(ask("apply")).await.error.as_deref(), Some("No agent worktree is active."));
    let entered = world.ask(ask("enter")).await;
    assert!(entered.ok, "{entered:?}");
    let path = entered.state.unwrap().path.unwrap();
    std::fs::write(Path::new(&path).join("a.txt"), "two\n").unwrap();

    // Another window knows nothing of it.
    *crate::lock(&world.core.worktree) = None;
    let again = world.ask(ask("enter")).await.state.unwrap();
    assert_eq!((again.path.as_deref(), again.files.len()), (Some(&*path), 1));
    assert_eq!(world.read("a.txt").as_deref(), Some("one\n"));
    let applied = world.ask(ask("apply")).await;
    assert!(applied.ok, "{applied:?}");
    assert_eq!(world.read("a.txt").as_deref(), Some("two\n"));
}

#[tokio::test]
async fn jobs_are_shown_and_stopped() {
    let background = calls("c1", TERMINAL, json!({ "command": "sleep 60", "background": true }));
    let world = World::new(Setup::default(), &["fake"], in_turn([background, says("It runs.")])).await;
    assert_eq!(world.ask(turn("go")).await.stopped_reason, "completed");
    let list = AgentJobs { action: JobAction::List, ..Default::default() };
    let jobs = world.ask(list.clone()).await.jobs;
    assert_eq!((jobs.len(), jobs[0].kind, jobs[0].status), (1, JobKind::Shell, JobStatus::Running));
    world.ask(ToolsCancel::default()).await;
    until(|| {
        let events = world.events.lock().unwrap();
        events.iter().any(|event| matches!(event, UiEvent::JobUpdate(update) if update.event == JobEvent::Completed)).then_some(())
    })
    .await;
    assert_eq!(world.ask(list).await.jobs[0].status, JobStatus::Killed);
}

/// The commands here do no harm: a test must not depend on the policy to keep the machine whole.
#[tokio::test]
async fn the_policy_decides_before_the_user() {
    let world = World::new(Setup::default(), &["fake"], in_turn([runs("touch made"), says("No.")])).await;
    let values = json!({ "agentPolicyCommands": "deny touch *" }).as_object().unwrap().clone();
    world.ask(ConfigUpdateSharedConfig { values }).await;
    let policy = |command: &str| EvaluateToolPolicy { tool_name: TERMINAL.into(), args: Some(json!({ "command": command })), ..Default::default() };
    assert!(world.ask(policy("touch made")).await.hard_deny);
    assert!(!world.ask(policy("ls")).await.hard_deny);
    world.ask(turn("go")).await;
    assert!(!world.turn_events("s1").iter().any(|event| matches!(event, ChatTurnEvent::ToolAsk { .. })));
    assert!(world.read("made").is_none());
}

#[tokio::test]
async fn only_an_error_in_a_file_counts() {
    let world = world(&[("a.ts", "warning: unused\n"), ("b.ts", "warning: x\nerror: no such name\n")]).await;
    assert_eq!(world.core.error_in(&["a.ts"]).await.unwrap(), None);
    let found = world.core.error_in(&["a.ts", "b.ts"]).await.unwrap().unwrap();
    assert_eq!(found, format!("{}: error: no such name", world.dir.path().join("b.ts").display()));
}

/// MC-60.
#[tokio::test]
async fn the_checkpoints_of_a_turn_are_named_after_it() {
    let world = world(&[]).await;
    world.checkpoints.answers.lock().unwrap().push_back(json!(true));
    world.ask(StartTurn { session_id: "s1".into(), user_message: "Fix the parser".into(), ..Default::default() }).await;
    world.core.intents.attach("s1", "cp1");
    let tool = |name: &str, status: &str, file: &str| TurnTool {
        name: name.into(),
        status: status.into(),
        args: Some(json!({ "filepath": file })),
        ..Default::default()
    };
    let turn_tools = vec![
        tool("builtin_edit_file", "done", "src/parse.rs"),
        tool("builtin_read_file", "done", "src/read.rs"),
        tool("builtin_edit_file", "canceled", "src/other.rs"),
    ];
    world.ask(FinishTurn { session_id: "s1".into(), turn_tools, ..Default::default() }).await;
    let call = until(|| world.checkpoints.calls.lock().unwrap().iter().find(|call| call.starts_with("set_label")).cloned()).await;
    assert!(call.contains("cp1") && call.contains("Fix the parser") && call.contains("parse.rs"), "{call}");
    assert!(!call.contains("read.rs") && !call.contains("other.rs"), "{call}");
}
