// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department of a window with a model that follows a script. The checkouts, the commands and the files are real (ORG-161): a sentence
//! of the CEO becomes verified bytes in a repository.

use super::*;
use crate::chart::OrgPreset;
use crate::epic::{EpicRequest, Outcome};
use crate::ownership::OwnershipMap;
use crate::session::SeatRequest;
use crate::store::OrgStore;
use crate::testing::model::{Answer, Model, calls, says};
use crate::testing::project::Project;
use crate::testing::{chart_of, strings};
use crate::types::*;
use knox_config::tool_names as tool;
use knox_tools::context::Services;
use knox_tools::registry::basic_tools;
use knox_types::PermissionMode;
use parking_lot::Mutex;
use serde_json::Value;
use std::fs;
use std::time::{Duration, Instant};

const MESSAGE: &str = "Add a bye function to src/greet.js with a test";
/// Needs a dependency that git does not track.
const CHECK: &str = if cfg!(windows) {
    r"findstr hi node_modules\dep\index.js >nul && findstr greet src\greet.js >nul && call test.bat"
} else {
    "grep -q hi node_modules/dep/index.js && grep -q greet src/greet.js && sh test.sh"
};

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

fn json_of(value: Value) -> Answer {
    says(format!("```json\n{value}\n```"))
}

fn repo_files() -> [(&'static str, &'static str); 4] {
    [
        ("package.json", "{\"name\":\"app\",\"private\":true}\n"),
        (".gitignore", "node_modules/\n"),
        ("src/greet.js", "exports.greet = () => require('dep').hello;\n"),
        (SCRIPT, FIRST_SCRIPT),
    ]
}

async fn repo() -> Project {
    let project = Project::repo(&repo_files()).await;
    project.write("node_modules/dep/package.json", r#"{"name":"dep","version":"1.0.0","main":"index.js"}"#);
    project.write("node_modules/dep/index.js", "exports.hello = 'hi';\n");
    project
}

type Scripts = Vec<(&'static str, Vec<Answer>)>;

fn scripts() -> Scripts {
    let edit = |file: &str, old: &str, new: &str| calls(tool::EDIT_FILE, json!({"filepath": file, "old_string": old, "new_string": new}));
    let read = |file: &str| calls(tool::READ_FILE, json!({"filepath": file}));
    let plan = json!({"tickets": [{
        "title": "Add bye", "type": "feature", "description": "greet.js gains bye().", "acceptance": ["bye() returns 'bye'"], "scope": ["src/**", SCRIPT],
    }]});
    vec![
        ("head-of-engineering", vec![json_of(json!({"title": "Add bye"})), json_of(json!({"summary": "Shipped bye().", "risks": [], "asks": []}))]),
        ("product-manager", vec![json_of(plan), accept()]),
        ("engineering-manager", vec![json_of(json!({"tickets": [{"index": 0, "estimate": 1, "assignee": "engineer-1"}]}))]),
        (
            "engineer-1",
            vec![
                read("src/greet.js"),
                edit("src/greet.js", "exports.greet", "exports.bye = () => 'bye';\nexports.greet"),
                read(SCRIPT),
                edit(SCRIPT, "echo 1 passing", &format!("{}echo 2 passing", needs("bye"))),
                json_of(json!({"summary": "Added bye() and its test."})),
            ],
        ),
        ("tech-lead", vec![json_of(json!({"verdict": "approve", "summary": "ok", "findings": []}))]),
        ("qa", vec![json_of(json!({"verdict": "pass", "summary": "covered"}))]),
    ]
}

fn accept() -> Answer {
    json_of(json!({"criteria": [{"id": "ac-1", "met": true, "evidence": "ev-1"}]}))
}

/// What a test sets on the host.
struct Setup {
    model: Arc<Model>,
    verify_command: &'static str,
    cancel: CancellationToken,
    confirm: Option<Arc<Asked>>,
}

impl Setup {
    fn new(scripts: Scripts) -> Self {
        Self { model: Model::of_seats(scripts, |_| {}), verify_command: CHECK, cancel: CancellationToken::new(), confirm: None }
    }
}

/// Says yes, and remembers the question.
#[derive(Default)]
struct Asked(Mutex<Vec<String>>);

#[async_trait]
impl ConfirmRed for Asked {
    async fn starts_anyway(&self, reason: &str) -> bool {
        self.0.lock().push(reason.into());
        true
    }
}

fn host(project: &Project, setup: &Setup) -> Host {
    let chart = chart_of(OrgPreset::Standard, "version: 1\nworktree: { trees: git }\n");
    let store = OrgStore::open(&project.root().to_string_lossy()).unwrap();
    let ownership = OwnershipMap::new(&chart.teams, &[]);
    Host {
        office: Office::new(Arc::new(store), chart, ownership),
        editor: project.editor.clone(),
        roots: vec![project.root()],
        verify_command: Some(setup.verify_command.into()),
        brain: None,
        folder: knox_util::uri::from_path(&project.root()),
        hooks: None,
        cancel: setup.cancel.clone(),
    }
}

fn staff(project: &Project, setup: &Setup) -> Staff {
    let permissions = PermissionGate { mode: PermissionMode::FullAuto, unattended: true, ..PermissionGate::default() };
    Staff {
        context: ToolContext::new(project.editor.clone(), setup.model.clone(), Arc::new(Services::default())),
        tools: basic_tools(),
        permissions,
        options: LoopOptions::default(),
        jobs: SeatJobs::default(),
        run_id: "t".into(),
        recipe_replay: false,
        git_host: None,
        confirm_red: setup.confirm.clone().map(|asked| asked as _),
        workspace: None,
    }
}

async fn crew(project: &Project, setup: &Setup) -> Crew {
    host(project, setup).crew(staff(project, setup)).await.unwrap()
}

async fn run(crew: &Crew) -> Result<Outcome> {
    crew.run_epic(EpicRequest { message: MESSAGE, hint: Default::default(), plan: None }, &mut |_| Ok(()), &Default::default()).await
}

fn store_dir(project: &Project) -> PathBuf {
    crate::store::store_path(&project.root().to_string_lossy()).unwrap().parent().unwrap().to_path_buf()
}

fn names_in(folder: &std::path::Path) -> Vec<String> {
    fs::read_dir(folder).into_iter().flatten().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
}

fn checkouts(project: &Project) -> Vec<String> {
    names_in(&store_dir(project).join("worktrees"))
}

#[tokio::test]
async fn a_sentence_becomes_verified_bytes() {
    let project = repo().await;
    // A new file that the user did not commit stays, and is part of what is verified.
    project.write("src/user.js", "// mine\n");
    let setup = Setup::new(scripts());
    let crew = crew(&project, &setup).await;
    let Outcome::Epic { driven, .. } = run(&crew).await.unwrap() else { panic!("no epic") };
    let ticket = crew.store.all::<Ticket>().unwrap().remove(0);
    assert_eq!((ticket.state, driven.dispatched.runs[0].stopped.as_deref()), (TicketState::Done, None));
    assert!(project.read("src/greet.js").unwrap().contains("exports.bye"));
    assert_eq!(project.read("src/user.js").as_deref(), Some("// mine\n"));
    let change = crew.store.all::<ChangeRequest>().unwrap().remove(0);
    assert_eq!(change.diffstat.keys().collect::<Vec<_>>(), ["src/greet.js", SCRIPT]);
    let oracle = change.oracles.last().unwrap();
    assert_eq!((oracle.passed, oracle.command.as_deref()), (true, Some(CHECK)));
    let epic = crew.store.all::<Epic>().unwrap().remove(0);
    assert_eq!((epic.state, epic.budget.and_then(|budget| budget.tokens)), (EpicState::Done, Some(2_000_000)));
    // Nothing is left behind.
    assert_eq!(project.read("node_modules/dep/index.js").as_deref(), Some("exports.hello = 'hi';\n"));
    assert_eq!((checkouts(&project), project.git(&["branch", "--list", "knox/*"]).trim()), (Vec::new(), ""));
    assert!(!names_in(&store_dir(&project)).iter().any(|name| name.contains("journal")));
}

#[tokio::test]
async fn a_folder_that_cannot_be_verified_costs_nothing() {
    let project = repo().await;
    let missing = Setup { verify_command: "knox-no-such-command", ..Setup::new(scripts()) };
    let error = run(&crew(&project, &missing).await).await.unwrap_err().to_string();
    assert!(error.contains("cannot verify this workspace"), "{error}");
    project.write(SCRIPT, "exit 1\n");
    let unattended = Setup::new(scripts());
    let error = run(&crew(&project, &unattended).await).await.unwrap_err().to_string();
    assert!(error.contains("already fails in a fresh checkout"), "{error}");
    assert_eq!((missing.model.asked(), unattended.model.asked()), (0, 0));
    // The CEO may start on a red tree, and is asked with the command.
    let asked = Arc::new(Asked::default());
    let attended = Setup { confirm: Some(asked.clone()), ..Setup::new(scripts()) };
    let crew = crew(&project, &attended).await;
    crew.gate.as_ref().unwrap().check(&crew).await.unwrap();
    assert!(asked.0.lock()[0].contains(CHECK));
}

#[tokio::test]
async fn a_killed_run_goes_on_in_another_process() {
    let project = repo().await;
    let cancel = CancellationToken::new();
    let kill = cancel.clone();
    let on_turn = move |seat: &str| {
        if seat == "tech-lead" {
            kill.cancel()
        }
    };
    let first = Setup { model: Model::of_seats(scripts(), on_turn), cancel, ..Setup::new(Vec::new()) };
    let ticket = {
        let crew = crew(&project, &first).await;
        run(&crew).await.unwrap();
        let ticket = crew.store.all::<Ticket>().unwrap().remove(0);
        crew.store.close();
        ticket
    };
    assert_eq!(ticket.state, TicketState::InReview);
    // The author may commit the work. The change is still taken against its base.
    let checkout = store_dir(&project).join("worktrees/kx-1");
    let git = |args: &[&str]| knox_tools::testing::git_in(&checkout, args);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "wip"]);

    let mut rest = scripts();
    rest.retain(|(seat, _)| ["tech-lead", "qa"].contains(seat));
    rest.push(("product-manager", vec![accept()]));
    rest.push(("head-of-engineering", vec![json_of(json!({"summary": "Done.", "risks": [], "asks": []}))]));
    let crew = crew(&project, &Setup::new(rest)).await;
    let driven = crew.continue_epic(ticket.epic_id.as_deref().unwrap(), &Default::default()).await.unwrap();
    assert_eq!(driven.dispatched.runs[0].state, TicketState::Done);
    assert!(project.read("src/greet.js").unwrap().contains("exports.bye"));
}

/// Puts a folder of the fixture in its place, with the paths of this run.
fn unpack(from: &std::path::Path, to: &std::path::Path, paths: &[(&str, &str)]) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().map(Result::unwrap) {
        let target = to.join(entry.file_name().to_string_lossy().replace("dot-git", ".git"));
        if entry.path().is_dir() {
            unpack(&entry.path(), &target, paths);
            continue;
        }
        let bytes = fs::read(entry.path()).unwrap();
        let moved = String::from_utf8(bytes.clone()).map(|text| paths.iter().fold(text, |text, (old, new)| text.replace(old, new)).into_bytes());
        fs::write(target, moved.unwrap_or(bytes)).unwrap();
    }
}

/// 2.x was stopped in the middle of the review (`tests/fixtures/killed`: the repo, and the folder of the Department with the checkout). It
/// was made with the scripts above in `/tmp/knox-fixture/killed`.
#[tokio::test]
async fn an_epic_of_2_x_goes_on() {
    let project = Project::plain(&[]).await;
    let (fixture, store) = (std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/killed"), store_dir(&project));
    let (root, folder) = (project.root().to_string_lossy().into_owned(), store.to_string_lossy().into_owned());
    let old = "/tmp/knox-fixture/killed";
    let old_folder = format!("{old}/global/org/299182e771e4766c4c6a31b6b2d9d217");
    let paths = [(old_folder.as_str(), folder.as_str()), (&format!("{old}/repo"), &root)];
    unpack(&fixture.join("repo"), &project.root(), &paths);
    unpack(&fixture.join("store"), &store, &paths);
    {
        // The rows of the change name its checkout and its patch, as JSON has them: a path of Windows has backslashes.
        let in_json = |path: &str| json!(path).to_string().trim_matches('"').to_string();
        let db = rusqlite::Connection::open(store.join("org.sqlite")).unwrap();
        db.execute_batch("DROP TRIGGER org_events_scrub_only").unwrap();
        for (old, new) in paths {
            for table in ["org_rows", "org_events"] {
                db.execute(&format!("UPDATE {table} SET body = replace(body, ?1, ?2)"), [in_json(old), in_json(new)]).unwrap();
            }
        }
    }
    project.write("node_modules/dep/index.js", "exports.hello = 'hi';\n");

    let mut rest = scripts();
    rest.retain(|(seat, _)| ["tech-lead", "qa"].contains(seat));
    rest.push(("product-manager", vec![accept()]));
    rest.push(("head-of-engineering", vec![json_of(json!({"summary": "Done.", "risks": [], "asks": []}))]));
    rest.push(("engineering-manager", vec![json_of(json!({"summary": "One stop.", "actionItems": [], "charterRules": []}))]));
    // The project of the fixture has only a `test.sh`.
    let command = if cfg!(windows) { r"findstr hi node_modules\dep\index.js >nul && findstr greet src\greet.js >nul && echo 2 passing" } else { CHECK };
    let setup = Setup { verify_command: command, ..Setup::new(rest) };
    let crew = crew(&project, &setup).await;
    assert_eq!(crate::resume::movable_epics(&crew, None).unwrap(), ["EP-1"]);
    let driven = crew.continue_epic("EP-1", &Default::default()).await.unwrap();
    assert_eq!((driven.dispatched.runs[0].state, driven.dispatched.runs[0].stopped.as_deref()), (TicketState::Done, None));
    assert!(project.read("src/greet.js").unwrap().contains("exports.bye"));
    // The engineer was not asked again, and the rows of both programs are there.
    let rows = crew.store.all::<LedgerEntry>().unwrap();
    assert_eq!(rows.iter().filter(|row| row.seat == "engineer-1").count(), 1);
    assert_eq!((setup.model.asked(), rows.len()), (5, 10));
    assert_eq!((checkouts(&project), project.git(&["branch", "--list", "knox/*"]).trim()), (Vec::new(), ""));
}

#[tokio::test]
async fn a_kill_ends_a_check_that_runs() {
    let project = repo().await;
    let command = if cfg!(windows) { "ping -n 60 127.0.0.1 >nul" } else { "sleep 60" };
    let setup = Setup { verify_command: command, ..Setup::new(scripts()) };
    let crew = crew(&project, &setup).await;
    let (cancel, start) = (setup.cancel.clone(), Instant::now());
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        cancel.cancel();
    });
    assert!(run(&crew).await.unwrap_err().is::<Stopped>());
    assert!(start.elapsed() < Duration::from_secs(15));
}

#[tokio::test]
async fn seats_use_the_models_of_the_chart() {
    let project = repo().await;
    let setup = Setup::new(Vec::new());
    let mut host = host(&project, &setup);
    let chart = chart_of(OrgPreset::Standard, "version: 1\nmodels: { low: [small], mid: [Scripted, gone], pins: { qa: pinned } }\n");
    host.office = Office { chart: Arc::new(chart), ..host.office };
    let own = Model::with([json_of(json!({"verdict": "pass", "summary": "covered"}))]);
    let mut staff = staff(&project, &setup);
    let (pinned, asked) = (own.clone(), Arc::new(Mutex::new(Vec::new())));
    let titles = asked.clone();
    staff.context.resolve_model = Some(Arc::new(move |title| {
        titles.lock().push(title.clone());
        let found = (title == "pinned").then(|| pinned.clone() as Arc<dyn Llm>);
        Box::pin(async move { Ok(found) })
    }));
    let crew = host.crew(staff).await.unwrap();
    assert_eq!(*asked.lock(), strings(&["pinned", "small", "Scripted", "gone"]));
    crew.seats.run(SeatRequest::new("qa", crate::outputs::OutputKind::TestReport, "Test it.")).await.unwrap();
    assert_eq!((own.asked(), setup.model.asked()), (1, 0));
}

/// A model that is no help costs a number of requests that has a limit, on whatever seat. What needs its answer does not go on, and the
/// rest does: the title and the report of an epic, and the opinion of QA about tests that pass.
#[tokio::test]
async fn a_model_that_is_no_help_costs_little() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Trouble {
        Nonsense,
        NeverStops,
        Fails,
    }
    fn helpful(request: &crate::testing::model::Request) -> Answer {
        let (seat, text) = (request.seat(), request.text());
        let answer = |seat: &str, index: usize| scripts().into_iter().find(|(name, _)| *name == seat).unwrap().1.remove(index);
        match seat.as_str() {
            // Each round adds a call and its result.
            "engineer-1" => answer(&seat, ((request.messages.len() - 2) / 2).min(4)),
            "head-of-engineering" => answer("head-of-engineering", usize::from(text.contains("status report"))),
            "product-manager" => answer("product-manager", usize::from(text.contains("ev-1"))),
            "tech-lead" | "qa" | "engineering-manager" => answer(&seat, 0),
            _ => says("(no script)"),
        }
    }
    for (seat, state) in [
        ("head-of-engineering", Some(TicketState::Done)),
        ("product-manager", None),
        ("engineering-manager", Some(TicketState::Triaged)),
        ("engineer-1", Some(TicketState::Escalated)),
        ("tech-lead", Some(TicketState::Escalated)),
        ("qa", Some(TicketState::Done)),
    ] {
        for trouble in [Trouble::Nonsense, Trouble::NeverStops, Trouble::Fails] {
            let project = repo().await;
            let model = Model::new(move |at, request| match trouble {
                _ if request.seat() != seat => Ok(helpful(request)),
                Trouble::Nonsense => Ok(says("Colourless green ideas sleep furiously.")),
                Trouble::NeverStops => Ok(calls(tool::READ_FILE, json!({"filepath": "src/greet.js", "startLine": at}))),
                Trouble::Fails => anyhow::bail!("the provider is down"),
            });
            let setup = Setup { model: model.clone(), ..Setup::new(Vec::new()) };
            let crew = crew(&project, &setup).await;
            run(&crew).await.unwrap();
            let asked = model.requests.lock().iter().filter(|request| request.seat() == seat).count();
            let most = if trouble == Trouble::NeverStops { 45 } else { 4 };
            assert!((1..=most).contains(&asked), "{seat} {trouble:?}: {asked}");
            let ticket = crew.store.all::<Ticket>().unwrap().pop();
            assert_eq!(ticket.map(|ticket| ticket.state), state, "{seat} {trouble:?}");
            // Each session has its row, also one that failed.
            let rows = crew.store.all::<LedgerEntry>().unwrap();
            assert!(rows.iter().any(|row| row.seat == seat), "{seat} {trouble:?}");
        }
    }
}
