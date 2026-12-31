// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The requests of the view, over a repository on disk and a model on localhost.

use super::*;
use crate::testing::{Setup, World, in_turn, says, until};
use knox_llm::testing::Reply;
use knox_org::store::By;
use knox_org::types::{Epic, Ticket, TicketState};
use knox_types::protocol::core::OrgConfig;
use knox_util::testing::GlobalDir;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::Ordering;

const CEO: By<'static> = By { actor: "ceo", reason: None };
const BIG: &str = "Build a new authentication subsystem across modules";

const CHECK: &str = if cfg!(windows) { r"findstr a src\a.js >nul && echo 1 passing" } else { "sh test.sh" };

fn on() -> IdeSettings {
    IdeSettings { org_enabled: Some(true), agent_verify_command: Some(CHECK.into()), ..IdeSettings::default() }
}

/// A repository, with the Department as `settings` say.
async fn world(settings: IdeSettings, reply: impl Fn(&str, usize, &Value) -> Reply + Send + Sync + 'static) -> World {
    let files = [("src/a.js", "exports.a = 1;\n"), ("test.sh", "grep -q a src/a.js && echo 1 passing\n")];
    let files = files.map(|(name, text)| (name.to_string(), text.to_string())).into();
    let world = World::new(Setup { files, settings, ..Setup::default() }, &["fake"], reply).await;
    for args in [&["init", "-q", "-b", "main"][..], &["add", "."], &["commit", "-qm", "first"]] {
        let user = ["-c", "user.name=Test", "-c", "user.email=test@example.com"];
        assert!(Command::new("git").args(user).args(args).current_dir(world.dir.path()).status().unwrap().success());
    }
    world
}

async fn quiet(settings: IdeSettings) -> World {
    world(settings, in_turn([says("nothing")])).await
}

fn has_records(home: &GlobalDir) -> bool {
    home.path().join("org").exists()
}

fn store(world: &World) -> OrgStore {
    OrgStore::open(&world.dir.path().to_string_lossy()).unwrap()
}

fn epic() -> Epic {
    serde_json::from_value(json!({"schemaVersion": 1, "id": "EP-1", "title": "e", "intent": "e", "state": "open", "createdAt": 1, "updatedAt": 1})).unwrap()
}

fn ticket(state: TicketState) -> Ticket {
    let ticket = json!({
        "schemaVersion": 1, "id": "KX-1", "epicId": "EP-1", "type": "feature", "title": "t", "description": "", "acceptance": [{"id": "ac-1", "text": "it works", "met": false}], "scope": ["src/**"],
        "priority": "P2", "risk": "L1", "state": state, "reporter": "product-manager-1", "assignee": "engineer-1", "estimate": 1, "deps": [],
        "createdAt": 1, "updatedAt": 1,
    });
    serde_json::from_value(ticket).unwrap()
}

fn error_of(result: OrgRunResult) -> String {
    match result {
        OrgRunResult::Error { error } => error,
        other => panic!("{other:?}"),
    }
}

fn run(message: &str) -> OrgRun {
    OrgRun { message: message.into(), ..OrgRun::default() }
}

impl World {
    async fn toast(&self, part: &str) -> String {
        until(|| self.desk.toasts.lock().unwrap().iter().find(|toast| toast.contains(part)).cloned()).await
    }

    async fn is_idle(&self) {
        until(|| lock(&self.department.state).run.is_none().then_some(())).await;
    }

    async fn act(&self, action: OrgCeoAction) -> OrgActionResult {
        self.ask(OrgAction { action }).await
    }

    fn updates(&self) -> Vec<u64> {
        let events = self.events.lock().unwrap();
        let of_department = events.iter().filter_map(|event| match event {
            UiEvent::OrgUpdate(update) => Some(update.seq),
            _ => None,
        });
        of_department.collect()
    }
}

#[tokio::test]
async fn a_department_that_is_off_answers_and_leaves_nothing() {
    let world = quiet(IdeSettings::default()).await;
    let board = world.ask(OrgBoard {}).await;
    assert_eq!((board.enabled, board.ok, board.error, board.cards.len(), board.columns.len()), (false, false, None, 0, 9));
    let off = "The Department is off (knoxchat.org.enabled).";
    assert_eq!(error_of(world.ask(run("fix the typo in docs/guide.md")).await), off);
    assert_eq!(world.act(OrgCeoAction::Continue).await.error.as_deref(), Some(off));
    assert_eq!(world.ask(OrgSpec { prd: "# A\n\n## Requirements\n\n- one\n".into(), ..OrgSpec::default() }).await.unwrap_err(), off);
    assert_eq!(world.ask(OrgWhyFileGet { path: "src/a.js".into() }).await.error.as_deref(), Some(off));
    assert_eq!(world.ask(OrgInsightsGet {}).await, None);
    let build = OrgRedBuild { command: "npm test".into(), ..OrgRedBuild::default() };
    assert_eq!(world.ask(build).await, OrgRedBuildResult::Ignored { reason: "the Department is off".into() });
    world.department.tick().await.unwrap();
    assert!(!has_records(&world.home) && world.server.all().is_empty());

    // Its settings can be prepared all the same (ORG-170).
    let page = world.ask(OrgConfig {}).await;
    let ops = vec![OrgConfigOp::Set { path: vec!["headcount".into(), "seatsInFlight".into()], value: json!(1) }];
    let written = world.ask(OrgConfigSet { hash: page.file.hash, ops }).await;
    assert!(written.ok, "{:?}", written.error);
    assert_eq!((world.updates(), has_records(&world.home)), (vec![0], false));
    assert!(world.ask(OrgCharterCustomize { name: "tech-lead".into() }).await.ok);
    assert!(world.read(".knoxcoder/org/roles/tech-lead.md").is_some());
}

#[tokio::test]
async fn the_board_follows_what_other_windows_write() {
    let world = quiet(IdeSettings { org_preset: Some("solo".into()), ..on() }).await;
    world.desk.has_no_folder.store(true, Ordering::Relaxed);
    let board = world.ask(OrgBoard {}).await;
    assert_eq!((board.enabled, board.ok, board.error.as_deref()), (true, false, Some("Open a folder to use the Department.")));
    world.desk.has_no_folder.store(false, Ordering::Relaxed);
    let board = world.ask(OrgBoard {}).await;
    assert_eq!((board.enabled, board.ok, board.preset.as_deref(), board.seq, board.seats.len()), (true, true, Some("solo"), 0, 4));
    store(&world).put(&epic(), CEO).unwrap();
    until(|| (!world.updates().is_empty()).then_some(())).await;
    assert_eq!(world.updates(), [1]);

    // Off and on again, without a restart.
    *world.desk.settings.lock().unwrap() = IdeSettings::default();
    world.department.settings_changed().await;
    assert!(lock(&world.department.stores).is_empty() && lock(&world.department.state).watch.is_none());
    assert!(!world.ask(OrgBoard {}).await.enabled);
    *world.desk.settings.lock().unwrap() = on();
    assert_eq!(world.ask(OrgBoard {}).await.epics.len(), 1);
}

#[tokio::test]
async fn a_small_change_is_for_the_chat() {
    let world = quiet(on()).await;
    assert_eq!(error_of(world.ask(run("  ")).await), "Describe what you want built.");
    let OrgRunResult::FastPath { level, reasons } = world.ask(run("fix the typo in docs/guide.md")).await else { panic!("a run") };
    assert!(level == "L0" && !reasons.is_empty());
    assert_eq!((store(&world).latest_seq().unwrap(), world.server.all().len()), (0, 0));
}

#[tokio::test]
async fn a_run_that_cannot_start_frees_the_window() {
    let world = quiet(IdeSettings { agent_verify_command: None, ..on() }).await;
    let config = world.home.path().join("config.yaml");
    let good = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, "name: Test\nversion: 0.0.1\nschema: v1\nmodels: []\n").unwrap();
    world.core.config.reload().await;
    assert_eq!(error_of(world.ask(run(BIG)).await), "No chat model is available.");
    std::fs::write(&config, good).unwrap();
    world.core.config.reload().await;

    // Two requests at once are one run. There is no command that checks this folder.
    let (first, second) = tokio::join!(world.ask(run(BIG)), world.ask(run(BIG)));
    let started = [&first, &second].into_iter().filter(|result| matches!(result, OrgRunResult::Started { .. })).count();
    assert_eq!(started, 1, "{first:?} {second:?}");
    let busy = [first, second].into_iter().find(|result| matches!(result, OrgRunResult::Error { .. })).unwrap();
    assert!(error_of(busy).contains("already working on a request"));
    world.toast("cannot verify this workspace").await;
    world.is_idle().await;
    assert!(store(&world).all::<Epic>().unwrap().is_empty() && world.server.all().is_empty());
}

#[tokio::test]
async fn an_answer_during_a_run_counts_after_it() {
    let world = quiet(IdeSettings { agent_verify_command: None, ..on() }).await;
    let records = store(&world);
    records.put(&epic(), CEO).unwrap();
    records.put(&ticket(TicketState::Escalated), CEO).unwrap();
    let (busy, _) = world.department.claim(None).unwrap();
    let ready = OrgCeoAction::Transition { ticket_id: "KX-1".into(), to: "ready".into(), reason: None };
    assert_eq!(world.act(ready).await.error, None);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(lock(&world.department.state).pending.iter().eq(["EP-1"]) && world.desk.toasts.lock().unwrap().is_empty());
    drop(busy);
    assert!(world.act(OrgCeoAction::Comment { id: "KX-1".into(), body: "go".into() }).await.ok);
    world.toast("cannot verify this workspace").await;
    world.is_idle().await;
    assert!(lock(&world.department.state).pending.is_empty());
    records.put(&ticket(TicketState::Cancelled), CEO).unwrap();
    assert_eq!(world.act(OrgCeoAction::Continue).await.error.as_deref(), Some("Nothing is waiting to continue."));
}

#[tokio::test]
async fn a_window_offers_once_to_go_on() {
    let world = quiet(IdeSettings { agent_verify_command: None, ..on() }).await;
    let records = store(&world);
    records.put(&epic(), CEO).unwrap();
    records.put(&ticket(TicketState::Ready), CEO).unwrap();
    world.department.tick().await.unwrap();
    assert_eq!(world.toast("stopped").await, "Knox Department: EP-1 stopped before finishing.");
    world.department.tick().await.unwrap();
    assert_eq!(world.desk.toasts.lock().unwrap().len(), 1);

    // Another window asks, too, and the user says yes there.
    lock(&world.department.state).has_offered = false;
    *world.desk.pressed.lock().unwrap() = Some("Continue".into());
    world.department.tick().await.unwrap();
    world.toast("cannot verify this workspace").await;
    world.is_idle().await;
}

fn other_window(world: &World) {
    let lease = json!({"pid": 1, "host": "another-computer", "token": "t", "since": knox_util::clock::now_ms(), "beat": knox_util::clock::now_ms()});
    std::fs::write(store(world).dir().join("run.lock"), lease.to_string()).unwrap();
}

#[tokio::test]
async fn one_window_works_in_a_folder() {
    let world = quiet(on()).await;
    let records = store(&world);
    records.put(&epic(), CEO).unwrap();
    records.put(&ticket(TicketState::Ready), CEO).unwrap();
    other_window(&world);
    assert!(error_of(world.ask(run(BIG)).await).contains("in another window (process 1 on another-computer)"));
    let elsewhere = "The Department is working in another window (process 1 on another-computer). Stand it down there.";
    assert_eq!(world.act(OrgCeoAction::StandDown { confirm: true }).await.error.as_deref(), Some(elsewhere));
    let undo = |confirm| OrgCeoAction::UndoEpic { epic_id: "EP-1".into(), confirm };
    assert_eq!(world.act(undo(false)).await.error.as_deref(), Some("undoing an epic needs confirmation"));
    assert!(world.act(undo(true)).await.error.unwrap().contains("another window"));
    world.department.tick().await.unwrap();
    assert!(world.desk.toasts.lock().unwrap().is_empty());
    world.is_idle().await;
}

/// The head of the Department names an epic and then never answers again.
async fn hanging() -> World {
    let title = "```json\n{\"title\": \"Auth\"}\n```";
    let world = world(on(), move |_, before, _| if before == 0 { says(title) } else { Reply::sse_open("") }).await;
    assert!(matches!(world.ask(run(BIG)).await, OrgRunResult::Started { .. }));
    until(|| (world.requests("fake").len() > 1).then_some(())).await;
    assert_eq!(world.core.jobs.list().iter().filter(|job| job.status == knox_types::protocol::jobs::JobStatus::Running).count(), 1);
    world
}

#[tokio::test]
async fn switching_off_stops_the_work() {
    let world = hanging().await;
    *world.desk.settings.lock().unwrap() = IdeSettings::default();
    world.department.settings_changed().await;
    world.is_idle().await;
    assert!(!store(&world).dir().join("run.lock").exists());
    assert_eq!(store(&world).all::<Epic>().unwrap().len(), 1);
    assert!(world.desk.toasts.lock().unwrap().is_empty(), "{:?}", world.desk.toasts.lock().unwrap());
}

#[tokio::test]
async fn closing_the_window_waits_for_the_end_of_the_run() {
    let world = hanging().await;
    let lock_file = store(&world).dir().join("run.lock");
    assert!(lock_file.exists());
    tokio::time::timeout(Duration::from_secs(10), world.core.end()).await.unwrap();
    assert!(lock(&world.department.state).run.is_none() && !lock_file.exists());
}

#[tokio::test]
async fn a_pause_stops_the_run_and_a_kill_of_its_seat_too() {
    let world = hanging().await;
    assert!(world.act(OrgCeoAction::Pause { epic_id: None }).await.ok);
    world.is_idle().await;
    assert_eq!(store(&world).get::<Epic>("EP-1").unwrap().unwrap().state.as_str(), "paused");

    let world = {
        drop(world);
        hanging().await
    };
    world.core.jobs.cancel_all();
    world.is_idle().await;
    assert!(world.desk.toasts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn what_the_view_reads_has_limits_and_reasons() {
    let world = quiet(on()).await;
    let records = store(&world);
    for updated_at in 1..4 {
        records.put(&Epic { updated_at, ..epic() }, CEO).unwrap();
    }
    let events = |after_seq, limit| world.ask(OrgEvents { after_seq, limit });
    assert_eq!(events(None, Some(2)).await.events.len(), 2);
    assert_eq!(events(Some(2), Some(0)).await.events.len(), 1);
    assert_eq!(world.ask(OrgLedger {}).await.total.key, "total");
    let why = |path: String| world.ask(OrgWhyFileGet { path });
    let inside = world.dir.path().join("src/a.js").display().to_string();
    assert_eq!(why(inside).await.why.unwrap().path, "src/a.js");
    assert!(why("src/a.js".into()).await.markdown.is_some());
    assert_eq!(why("/tmp/knox-fixture/else.js".into()).await.error.as_deref(), Some("this file is not in an open folder"));
    let diff = world.ask(OrgTicketDiffGet { ticket_id: "KX-1".into(), from: 0, to: 1 }).await;
    assert_eq!(diff.error.as_deref(), Some("this round is not kept any more"));
    let exported = world.ask(OrgAuditExport::default()).await.unwrap();
    assert!(exported.events >= 3 && Path::new(&exported.path).exists());
    assert_eq!(world.ask(OrgTreeRestored {}).await, OrgTreeRestoredResult::default());
    let build = |category: &str| OrgRedBuild { command: "npm test".into(), category: Some(category.into()), ..OrgRedBuild::default() };
    let ignored = |reason: &str| OrgRedBuildResult::Ignored { reason: reason.into() };
    assert_eq!(world.ask(build("lint")).await, ignored("not a build or test failure"));
    assert_eq!(world.ask(build("test")).await, ignored("the Department has not landed anything"));
    let (duty, _) = world.department.claim_duty().unwrap();
    assert_eq!(world.ask(build("test")).await, ignored("on-call is already running"));
    drop(duty);
}

#[tokio::test]
async fn an_approved_hire_writes_a_charter() {
    let world = quiet(on()).await;
    let charter = "---\nname: css-specialist\nrole: tech-lead\nstatus: candidate\nreadonly: true\ndescription: Styles\n---\nYou review styles.\n";
    let decision = json!({
        "schemaVersion": 1, "id": "DR-1", "question": "Hire?", "options": [{"id": "approve", "label": "Yes"}, {"id": "reject", "label": "No"}],
        "from": "head-of-engineering", "blocking": [], "state": "open", "createdAt": 1,
        "effect": {"kind": "seat.hire", "ref": "css-specialist", "data": {"content": charter}},
    });
    store(&world).put(&serde_json::from_value::<knox_org::types::DecisionRequest>(decision).unwrap(), CEO).unwrap();
    let answer = OrgCeoAction::AnswerDecision { id: "DR-1".into(), option_id: Some("approve".into()), text: None };
    let result = world.act(answer).await;
    assert!(result.ok, "{:?}", result.error);
    assert_eq!(world.read(".knoxcoder/org/roles/css-specialist.md").as_deref(), Some(charter));
}

/// The seats ask the model of the chat, with the rules of the user.
#[tokio::test]
async fn seats_may_do_what_the_last_run_was_allowed() {
    let world = quiet(on()).await;
    let folder = world.department.load(&world.core).await.ok().unwrap();
    let crew = |id: &'static str| world.department.crew(&world.core, &folder, id.into(), &world.core.closed, false);
    assert!(crew("r1").await.is_ok());
    assert_eq!(lock(&world.department.state).allowed, Allowed { mode: PermissionMode::AcceptEdits, tool_settings: IndexMap::new() });
    drop(world.department.claim(Some(Allowed::of(Some(PermissionMode::FullAuto), None))).unwrap());
    drop(world.department.claim(None).unwrap());
    assert_eq!(lock(&world.department.state).allowed.mode, PermissionMode::FullAuto);
}
