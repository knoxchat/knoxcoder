// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department in whole windows: from the message in the chat to files that have landed, with a model on this machine that follows a
//! script for each seat. The checkouts, the checks and the landings are real.

use super::*;
use knox_org::landing::{LandingStatus, Landings};
use knox_org::store::{OrgStore, store_path};
use knox_org::types::*;
use knox_types::protocol::core::{OrgAction, OrgBoard, OrgRun};
use knox_types::protocol::host::RestoreCheckpoint;
use knox_types::protocol::jobs::JobStatus;
use knox_types::protocol::org::{OrgActionResult, OrgCeoAction, OrgHostSettings, OrgRunResult};
use knox_types::protocol::turn::{OrgSettingsGet, OrgSettingsSet};
use std::collections::VecDeque;
use std::process::Command;

const MESSAGE: &str = "Add a bye function to src/greet.js with a test";
const LESSON: &str = "bye() asks the shell for its text, so it needs a POSIX shell.";

fn json_of(value: &Value) -> Reply {
    says(&format!("```json\n{value}\n```"))
}

fn edit(file: &str, old: &str, new: &str) -> Reply {
    calls("c", "builtin_edit_file", json!({ "filepath": file, "old_string": old, "new_string": new }))
}

fn read(file: &str) -> Reply {
    calls("c", "builtin_read_file", json!({ "filepath": file }))
}

/// The model never ends this answer.
fn hangs() -> Reply {
    Reply::sse_open("")
}

/// Who asks: the name of the seat in the prompt of its charter.
fn seat_of(request: &Received) -> String {
    let body = request.json();
    let system = body["messages"][0]["content"].as_str().unwrap_or_default();
    system.split_once("You hold seat \"").and_then(|(_, rest)| rest.split_once('"')).map_or("?", |(seat, _)| seat).into()
}

type Script = Vec<(&'static str, Vec<Reply>)>;

/// A model with the answers for each seat. A question that is not in the script gets an error, so no seat is asked twice for the same.
async fn model(script: Script) -> Server {
    let script: Mutex<HashMap<&str, VecDeque<Reply>>> = Mutex::new(script.into_iter().map(|(seat, replies)| (seat, replies.into())).collect());
    Server::start(move |request: &Received| {
        let reply = || script.lock().unwrap().get_mut(seat_of(request).as_str())?.pop_front();
        if request.method == "GET" { Reply::status(404, "{}") } else { reply().unwrap_or_else(|| Reply::status(400, "{}")) }
    })
    .await
}

fn asked(world: &World, seat: &str) -> usize {
    world.server.all().iter().filter(|request| request.method == "POST" && seat_of(request) == seat).count()
}

fn git(world: &World, args: &[&str]) -> String {
    let user = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
    let output = Command::new("git").args(user).args(args).current_dir(world.dir.path()).output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

/// The tests of the project. `cmd` runs them on Windows.
const SCRIPT: &str = if cfg!(windows) { "test.bat" } else { "test.sh" };

/// A line of [`SCRIPT`] that fails without `word` in the code.
fn needs(word: &str) -> String {
    if cfg!(windows) { format!("findstr {word} src\\greet.js >nul || exit /b 1\n") } else { format!("grep -q {word} src/greet.js || exit 1\n") }
}

const FIRST_SCRIPT: &str = if cfg!(windows) {
    "@echo off\nfindstr greet src\\greet.js >nul || exit /b 1\necho 1 passing\n"
} else {
    "grep -q greet src/greet.js || exit 1\necho 1 passing\n"
};

/// A window on a repository, with the Department on.
async fn world(script: Script) -> World {
    let settings = [("knoxchat.org.enabled", json!(true)), ("knoxchat.verifyCommand", json!(if cfg!(windows) { "call test.bat" } else { "sh test.sh" }))];
    let world = World::on(model(script).await, settings.into_iter().collect()).await;
    fs::create_dir(world.dir.path().join("src")).unwrap();
    fs::write(world.dir.path().join("src/greet.js"), "exports.greet = () => 'hi';\n").unwrap();
    fs::write(world.dir.path().join(SCRIPT), FIRST_SCRIPT).unwrap();
    git(&world, &["init", "-q", "-b", "main"]);
    git(&world, &["add", "."]);
    git(&world, &["commit", "-q", "-m", "first"]);
    world.window.open_checkpoints().await;
    world
}

/// The folder as the window names it: its drive is in lower case.
fn folder(world: &World) -> String {
    uri::to_path(&uri::editor_uri(world.dir.path())).to_string_lossy().into_owned()
}

fn store(world: &World) -> OrgStore {
    OrgStore::open(&folder(world)).unwrap()
}

/// What is left of a run in the folder of the Department.
fn left_over(world: &World) -> (Vec<String>, bool, String) {
    let folder = store_path(&folder(world)).unwrap().parent().unwrap().to_path_buf();
    let checkouts = fs::read_dir(folder.join("worktrees")).into_iter().flatten();
    let mut checkouts: Vec<String> = checkouts.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    checkouts.sort();
    (checkouts, folder.join("run.lock").exists(), git(world, &["branch", "--list", "knox/*"]).trim().into())
}

async fn act(world: &World, action: OrgCeoAction) -> OrgActionResult {
    world.window.messenger.request(OrgAction { action }).await.unwrap()
}

/// An epic starts dozens of processes, which takes its time on a busy machine.
async fn wait(world: &World, what: &str, done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let asked: Vec<String> = world.server.all().iter().filter(|request| request.method == "POST").map(seat_of).collect();
    let last = world.server.last().json()["messages"].to_string();
    panic!("{what} did not happen after {asked:?}: {:?}\n{last}", world.editor.said());
}

fn running(world: &World) -> usize {
    world.window.core().unwrap().jobs.list().iter().filter(|job| job.status == JobStatus::Running).count()
}

fn script() -> Script {
    let plan = json!({ "tickets": [{
        "title": "Add bye", "type": "feature", "description": "greet.js gains bye().", "acceptance": ["bye() returns 'bye'"],
        "scope": ["src/**", SCRIPT],
    }] });
    let finding = json!({ "file": "src/greet.js", "line": 1, "severity": "major", "message": "bye() needs the text of the shell" });
    vec![
        ("head-of-engineering", vec![json_of(&json!({ "title": "Add bye" })), json_of(&json!({ "summary": "Shipped bye().", "risks": [], "asks": [] }))]),
        ("product-manager", vec![json_of(&plan), json_of(&json!({ "criteria": [{ "id": "ac-1", "met": true, "evidence": "ev-1" }] }))]),
        (
            "engineering-manager",
            vec![
                json_of(&json!({ "tickets": [{ "index": 0, "estimate": 1, "assignee": "engineer-1" }] })),
                json_of(&json!({ "summary": "One round of changes.", "actionItems": [], "charterRules": [] })),
            ],
        ),
        (
            "engineer-1",
            vec![
                read("src/greet.js"),
                edit("src/greet.js", "exports.greet", "exports.bye = () => 'bye';\nexports.greet"),
                read(SCRIPT),
                edit(SCRIPT, "echo 1 passing", &format!("{}echo 2 passing", needs("bye"))),
                json_of(&json!({ "summary": "Added bye() and its test." })),
                read("src/greet.js"),
                edit("src/greet.js", "() => 'bye'", "() => require('child_process').execSync('echo bye').toString()"),
                hangs(),
                json_of(&json!({ "summary": "bye() asks the shell." })),
            ],
        ),
        (
            "tech-lead",
            vec![
                hangs(),
                json_of(&json!({ "verdict": "request_changes", "summary": "one thing", "findings": [finding] })),
                json_of(&json!({ "verdict": "approve", "summary": "ok", "findings": [] })),
            ],
        ),
        ("qa", vec![json_of(&json!({ "verdict": "pass", "summary": "covered" }))]),
        // After the landing, and after the retrospective.
        (
            "librarian",
            vec![json_of(&json!({ "entries": [{ "scope": "ticket:KX-1", "text": LESSON, "cites": ["KX-1"] }] })), json_of(&json!({ "entries": [] }))],
        ),
        ("security", vec![json_of(&json!({ "verdict": "approve", "summary": "a constant command", "findings": [], "fixTickets": [] }))]),
    ]
}

/// The chat gives a request to the Department. The CEO pauses it in the middle of a review and lets it go on, the window closes in the middle
/// of a change, and the next window ends the epic: nobody does again what was accepted, and nothing is left behind.
#[tokio::test]
async fn an_epic_from_the_chat_to_its_landing_with_a_pause_and_a_restart() {
    let world = world(script()).await;
    let chat = world.chat().await;
    chat.toggle_department_mode();
    chat.send_text(MESSAGE);
    wait(&world, "the start", || chat.store.read(|state| state.chat.history.iter().any(|item| item.content.contains("(risk L1)")))).await;
    wait(&world, "the review", || asked(&world, "tech-lead") == 1).await;
    assert_eq!(running(&world), 1);
    assert!(act(&world, OrgCeoAction::Pause { epic_id: None }).await.ok);
    wait(&world, "the pause", || running(&world) == 0 && !left_over(&world).1).await;
    let ticket = || store(&world).get::<Ticket>("KX-1").unwrap().unwrap();
    let kept = || (vec!["kx-1".to_string(), "kx-1.json".into()], false, "+ knox/kx-1-add-bye".to_string());
    assert_eq!((ticket().state, left_over(&world)), (TicketState::InReview, kept()));
    assert!(!fs::read_to_string(world.dir.path().join("src/greet.js")).unwrap().contains("bye"));

    assert!(act(&world, OrgCeoAction::Resume { epic_id: None }).await.ok);
    wait(&world, "the second round", || asked(&world, "engineer-1") == 8).await;
    assert_eq!(ticket().state, TicketState::InProgress);
    let world = world.restart().await;
    world.window.open_checkpoints().await;
    assert_eq!((running(&world), left_over(&world)), (0, kept()));
    let board = world.window.messenger.request(OrgBoard {}).await.unwrap();
    assert_eq!((board.ok, board.cards.len()), (true, 1));

    assert!(act(&world, OrgCeoAction::Continue).await.ok);
    wait(&world, "the end", || world.editor.toasts.lock().unwrap().iter().any(|(_, text, _)| text.contains("EP-1: 1/1 resumed tickets done."))).await;
    let records = store(&world);
    let landed = fs::read_to_string(world.dir.path().join("src/greet.js")).unwrap();
    assert!(landed.contains("execSync('echo bye')"), "{landed}");
    assert_eq!(records.get::<Ticket>("KX-1").unwrap().unwrap().state, TicketState::Done);
    assert_eq!(records.get::<Epic>("EP-1").unwrap().unwrap().state, EpicState::Done);
    wait(&world, "the end of the lease", || !left_over(&world).1).await;
    assert_eq!(left_over(&world), (Vec::new(), false, String::new()));

    // Each answer of the script was asked for once, and each session has its row.
    for (seat, replies) in script() {
        assert_eq!(asked(&world, seat), replies.len(), "{seat}");
    }
    assert_eq!(asked(&world, "?"), 0);
    let mut rows: Vec<String> = records.all::<LedgerEntry>().unwrap().into_iter().map(|row| row.seat).collect();
    rows.sort();
    let sessions = [
        ("engineer-1", 3),
        ("engineering-manager", 2),
        ("head-of-engineering", 2),
        ("librarian", 2),
        ("product-manager", 2),
        ("qa", 1),
        ("security", 1),
        ("tech-lead", 3),
    ];
    let expected: Vec<&str> = sessions.into_iter().flat_map(|(seat, count)| std::iter::repeat_n(seat, count)).collect();
    assert_eq!(rows, expected);
    assert_eq!(records.all::<Handoff>().unwrap().len(), 2);
    // The database is locked while it is held.
    let is_filed = {
        let memory = world.window.memory().unwrap();
        let brain = memory.brain().db().unwrap();
        brain.exists("SELECT 1 FROM brain_semantic WHERE title = ? AND content LIKE '%Sources: KX-1'", [LESSON]).unwrap()
    };
    assert!(is_filed);
    // The author never judged the change, and the seats of the review never changed it.
    let change = records.all::<ChangeRequest>().unwrap().remove(0);
    let reviewers: Vec<String> = records.all::<Review>().unwrap().into_iter().map(|review| review.reviewer).collect();
    assert!(change.author == "engineer-1" && !reviewers.is_empty() && !reviewers.contains(&change.author), "{reviewers:?}");

    // The checkpoint that undoes the landing stays. When the user goes back to it, the records follow.
    let kept = world.window.checkpoints.manager.shared.pins.checkpoints().unwrap();
    let checkpoint_id = kept.into_iter().next().unwrap();
    let status = || Landings::of(&store(&world), None).all().remove(0).work.unwrap().status;
    assert_eq!(status(), LandingStatus::Live);
    world.window.messenger.request(RestoreCheckpoint { checkpoint_id, rewind_memory: None, cleanup_extra_files: None }).await.unwrap();
    assert!(!fs::read_to_string(world.dir.path().join("src/greet.js")).unwrap().contains("bye"));
    wait(&world, "the records", || status() == LandingStatus::OffTree).await;
}

#[tokio::test]
async fn the_settings_are_written_where_they_count() {
    let world = World::new(Vec::new()).await;
    let get = || world.window.messenger.request(OrgSettingsGet {});
    let set = |request: OrgSettingsSet| world.window.messenger.request(request);
    assert_eq!(get().await.unwrap(), OrgHostSettings { preset: "auto".into(), ..OrgHostSettings::default() });
    let run = |message: &str| world.window.messenger.request(OrgRun { message: message.into(), ..OrgRun::default() });
    assert!(matches!(run("fix the typo in docs/guide.md").await.unwrap(), OrgRunResult::Error { .. }));

    // On at once, without a restart, and the view reads the board again.
    let on = set(OrgSettingsSet { enabled: Some(true), preset: Some("solo".into()), ..OrgSettingsSet::default() }).await.unwrap();
    assert_eq!((on.enabled, on.preset.as_str()), (true, "solo"));
    assert!(world.count(|event| matches!(event, UiEvent::OrgUpdate(_))) >= 2);
    assert!(matches!(run("fix the typo in docs/guide.md").await.unwrap(), OrgRunResult::FastPath { .. }));
    assert!(world.editor.workspace_settings.lock().unwrap().is_empty());

    // What is no preset changes nothing, and the command belongs to the folder.
    let wrong = OrgSettingsSet { preset: Some("galaxy".into()), verify_command: Some("  make test ".into()), ..OrgSettingsSet::default() };
    let now = set(wrong).await.unwrap();
    assert_eq!((now.preset.as_str(), now.verify_command.as_str()), ("solo", "make test"));
    assert_eq!(*world.editor.workspace_settings.lock().unwrap(), ["knoxchat.verifyCommand"]);
    world.editor.workspace_settings.lock().unwrap().push("knoxchat.org.gitHosted".into());
    let hosted = set(OrgSettingsSet { git_hosted: Some(true), verify_command: Some(" ".into()), ..OrgSettingsSet::default() }).await.unwrap();
    assert_eq!((hosted.git_hosted, hosted.verify_command.as_str()), (true, ""));
    assert_eq!(world.editor.workspace_settings.lock().unwrap().iter().filter(|key| key.ends_with("gitHosted")).count(), 2);

    set(OrgSettingsSet { enabled: Some(false), ..OrgSettingsSet::default() }).await.unwrap();
    assert!(!world.window.messenger.request(OrgBoard {}).await.unwrap().enabled);
}
