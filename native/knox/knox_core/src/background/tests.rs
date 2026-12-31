// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Jobs on real repositories, whose model is a server on this machine (`background.test.ts`, `backgroundRun.test.ts`).

use super::*;
use crate::testing::{Setup, World, calls, in_turn, says, until};
use knox_config::rules::consent::Answer;
use knox_llm::testing::Reply;
use knox_shell::jobs::StartJob;
use knox_types::PermissionMode;
use knox_types::protocol::core::{AgentJobs, ConfigUpdateSharedConfig};
use knox_types::protocol::events::UiEvent;
use knox_types::protocol::jobs::{JobAction, JobsResponse};
use serde_json::{Value, json};
use std::process::Command;

const WRITE: &str = "builtin_write_file";
const TERMINAL: &str = "builtin_run_terminal_command";

fn writes(file: &str, text: &str) -> Reply {
    calls("w1", WRITE, json!({ "filepath": file, "contents": text, "openAfterWrite": false }))
}

impl World {
    /// A repository with `a.txt`, and a model that gives one of `replies` after the other.
    async fn with_repository(replies: Vec<Reply>) -> Self {
        Self::repository(Setup::default(), in_turn(replies)).await
    }

    async fn repository(setup: Setup, reply: impl Fn(&str, usize, &Value) -> Reply + Send + Sync + 'static) -> Self {
        let files = [("a.txt".into(), "one\n".into())].into_iter().chain(setup.files).collect();
        let world = Self::new(Setup { files, ..setup }, &["fake"], reply).await;
        world.git(&["init", "-q", "-b", "main"]);
        world.git(&["config", "user.email", "test@knox.dev"]);
        world.git(&["config", "user.name", "Knox Test"]);
        world.commit("init");
        world
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git").args(args).current_dir(self.dir.path()).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    }

    fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.dir.path().join(file), text).unwrap();
    }

    async fn jobs(&self, action: JobAction, id: &str) -> JobsResponse {
        self.ask(AgentJobs { action, job_id: Some(id.into()), ..AgentJobs::default() }).await
    }

    async fn begin(&self, task: &str, permission_mode: PermissionMode) -> JobsResponse {
        self.ask(AgentJobs { action: JobAction::Start, task: Some(task.into()), permission_mode: Some(permission_mode), ..AgentJobs::default() }).await
    }

    /// Starts an agent; its record.
    async fn job(&self, task: &str, permission_mode: PermissionMode) -> Job {
        let started = self.begin(task, permission_mode).await;
        assert_eq!(started.error, None);
        self.core.background.jobs().into_iter().rfind(|job| job.task == task).unwrap()
    }

    /// The record of an agent once it is done.
    async fn done(&self, id: &str) -> Job {
        until(|| self.core.background.job(id).filter(|job| job.status != JobStatus::Running && job.running().is_none())).await
    }

    async fn worked(&self, task: &str) -> Job {
        let job = self.job(task, PermissionMode::AcceptEdits).await;
        self.done(&job.id).await
    }

    /// Whether the chat hears that the first job has this status.
    async fn shows(&self, status: JobStatus) {
        let shown = |event: &UiEvent| matches!(event, UiEvent::JobUpdate(update) if update.event == JobEvent::Updated && update.jobs[0].status == status);
        until(|| self.events.lock().unwrap().iter().any(shown).then_some(())).await;
    }

    /// Text of a file in the worktree of a job.
    fn in_tree(&self, job: &Job, file: &str) -> Option<String> {
        std::fs::read_to_string(Path::new(&job.worktree).join(file)).ok()
    }
}

#[tokio::test]
async fn an_agent_works_in_a_worktree_until_its_branch_is_merged() {
    let world = World::with_repository(vec![writes("a.txt", "two\n"), says("wrote a.txt")]).await;
    let started = world.begin(" edit a ", PermissionMode::AcceptEdits).await;
    let row = &started.jobs[0];
    assert_eq!((row.kind, row.status, row.title.as_str(), row.detail.as_deref()), (JobKind::Bg, JobStatus::Running, "edit a", Some("running")));
    let job = world.done(&row.id).await;
    assert_eq!(
        (job.status, job.stopped_reason.as_deref(), job.steps, job.summary.as_deref()),
        (JobStatus::Done, Some("completed"), Some(1), Some("wrote a.txt"))
    );
    assert_eq!((job.changed_files.as_deref(), job.pid, &job.error), (Some(&["a.txt".to_owned()][..]), None, &None));
    assert_eq!((world.in_tree(&job, "a.txt").as_deref(), world.read("a.txt").as_deref()), (Some("two\n"), Some("one\n")));
    assert_eq!(world.git(&["log", "-1", "--format=%an %ae %s", &job.branch]), format!("Knox knox@localhost knox bg {}: edit a\n", job.id));

    // The prompt of 2.x.
    let request = &world.requests("fake")[0];
    let messages = request["messages"].as_array().unwrap();
    assert!(messages[0]["content"].as_str().unwrap().starts_with("<important_rules>") && messages.last().unwrap()["content"] == "edit a");
    assert!(request["tools"].as_array().unwrap().iter().any(|tool| tool["function"]["name"] == WRITE));
    let ended = |event: &UiEvent| matches!(event, UiEvent::JobUpdate(update) if update.event == JobEvent::Completed && update.jobs[0].exit_code == Some(0));
    until(|| world.events.lock().unwrap().iter().any(ended).then_some(())).await;

    let merged = world.jobs(JobAction::Merge, &format!("bg:{}", job.id)).await;
    assert_eq!((merged.error, merged.jobs[0].status), (None, JobStatus::Merged));
    world.shows(JobStatus::Merged).await;
    assert_eq!((world.read("a.txt").as_deref(), Path::new(&job.worktree).exists()), (Some("two\n"), false));
    assert_eq!(world.jobs(JobAction::Merge, &job.id).await.error.as_deref(), Some("job is merged"));
    assert_eq!(world.jobs(JobAction::Merge, "bg:nope").await.error.as_deref(), Some("unknown job nope"));
}

#[tokio::test]
async fn a_conflict_leaves_the_repository_as_it_was() {
    let world = World::with_repository(vec![writes("a.txt", "bg\n"), says("done")]).await;
    let job = world.worked("edit a").await;
    world.write("a.txt", "main\n");
    let refused = world.jobs(JobAction::Merge, &job.id).await.error.unwrap();
    assert!(refused.contains("into workspace branch \"main\": ") && refused.contains("a.txt") && refused.ends_with("Repo left unchanged."), "{refused}");
    world.commit("main change");
    let conflict = world.jobs(JobAction::Merge, &job.id).await.error.unwrap();
    let sides =
        format!("Merge conflict between workspace branch \"main\" and job branch \"{0}\". Files: a.txt. Repo left unchanged. Branch {0} is kept.", job.branch);
    assert_eq!(conflict, sides);
    assert_eq!((world.git(&["status", "--porcelain"]).as_str(), world.read("a.txt").as_deref()), ("", Some("main\n")));

    // A merge of the user goes on; 2.x took it back.
    world.git(&["checkout", "-q", "-b", "other", "HEAD~"]);
    world.write("a.txt", "other\n");
    world.commit("other");
    assert!(!Command::new("git").args(["merge", "-q", "main"]).current_dir(world.dir.path()).status().unwrap().success());
    assert!(world.jobs(JobAction::Merge, &job.id).await.error.unwrap().starts_with("A merge is not finished in "));
    assert!(world.dir.path().join(".git/MERGE_HEAD").exists());
}

#[tokio::test]
async fn a_failure_is_recorded_and_discarded() {
    let world = World::with_repository(vec![Reply::status(400, "{\"error\":{\"message\":\"no network\"}}")]).await;
    let job = world.worked("boom").await;
    assert_eq!((job.status, job.stopped_reason.as_deref()), (JobStatus::Failed, Some("error")));
    assert!(job.summary.as_deref().unwrap().contains("no network"), "{job:?}");
    assert_eq!(world.jobs(JobAction::Merge, &job.id).await.error.as_deref(), Some("job made no changes; use discard"));
    let discarded = world.jobs(JobAction::Discard, &job.id).await;
    assert_eq!((discarded.error, discarded.jobs[0].status, discarded.jobs[0].detail.as_deref()), (None, JobStatus::Discarded, Some("discarded")));
    world.shows(JobStatus::Discarded).await;
    assert_eq!((world.git(&["branch", "--list", "knox/bg-*"]).as_str(), Path::new(&job.worktree).exists()), ("", false));

    for (task, error) in [(" ", "Task is empty"), ("x", "not a git repository")] {
        std::fs::rename(world.dir.path().join(".git"), world.dir.path().join("git")).ok();
        let refused = world.begin(task, PermissionMode::AcceptEdits).await;
        assert!(!refused.ok && refused.error.as_deref().unwrap().contains(error), "{:?}", refused.error);
    }
    assert_eq!(world.core.background.jobs().len(), 1);
}

#[tokio::test]
async fn an_agent_sees_what_is_not_committed() {
    let world = World::with_repository(vec![writes("a.txt", "agent\n"), says("done")]).await;
    world.write("a.txt", "dirty\n");
    world.write("new.txt", "untracked\n");
    let job = world.job("seed", PermissionMode::AcceptEdits).await;
    assert_eq!(world.in_tree(&job, "new.txt").as_deref(), Some("untracked\n"));
    let job = world.done(&job.id).await;
    assert_eq!(world.git(&["show", &format!("{}~:a.txt", job.branch)]), "dirty\n");
    assert_eq!(world.git(&["show", &format!("{}:new.txt", job.branch)]), "untracked\n");
}

/// Nobody can answer its questions, so what would ask is refused, also when the files of the project allow it.
#[tokio::test]
async fn an_agent_follows_only_the_rules_that_the_user_agreed_to() {
    let runs = |id: &str, command: &str| calls(id, TERMINAL, json!({ "command": command }));
    let builds = calls("b1", "builtin_build", json!({ "command": "touch built" }));
    let first = [runs("c1", "touch made"), builds, says("done")];
    let second = [runs("c2", "touch made"), runs("c3", "git push --force"), says("done")];
    let files = [("AGENTS.md".to_owned(), "- always: command: *\n".to_owned())].into();
    let world = World::repository(Setup { files, ..Setup::default() }, in_turn(first.into_iter().chain(second).collect::<Vec<_>>())).await;
    let job = world.worked("before").await;
    assert_eq!((job.status, world.in_tree(&job, "made"), world.in_tree(&job, "built")), (JobStatus::Done, None, None));

    let answers = world.core.project_rules().await.into_iter().map(|project| (project, Answer::Allow)).collect();
    world.core.answer_project_rules(answers).await.unwrap();
    let job = world.worked("after").await;
    assert_eq!((job.status, world.in_tree(&job, "made").as_deref()), (JobStatus::Done, Some("")));
    let told = world.requests("fake").pop().unwrap()["messages"].to_string();
    assert!(told.contains("this tool was not approved"), "{told}");
}

#[tokio::test]
async fn two_agents_run_at_the_same_time_and_stop_with_their_window() {
    let world = World::repository(Setup::default(), |_, before, _| if before == 0 { writes("a.txt", "half\n") } else { Reply::Hang }).await;
    let first = world.job("one", PermissionMode::AcceptEdits).await;
    until(|| world.in_tree(&first, "a.txt").filter(|text| text == "half\n")).await;
    let second = world.job("two", PermissionMode::AcceptEdits).await;
    assert_eq!(world.begin("three", PermissionMode::AcceptEdits).await.error.as_deref(), Some("At most 2 background jobs can run at once."));
    assert_eq!(world.jobs(JobAction::Merge, &first.id).await.error.as_deref(), Some("job is running"));

    // Discarding stops it first.
    assert_eq!(world.jobs(JobAction::Discard, &second.id).await.error, None);
    assert_eq!(world.done(&second.id).await.status, JobStatus::Discarded);
    assert!(world.jobs(JobAction::Kill, "bg:nope").await.error.is_some());

    tokio::time::timeout(std::time::Duration::from_secs(5), world.core.end()).await.unwrap();
    let stopped = world.core.background.job(&first.id).unwrap();
    assert_eq!((stopped.status, stopped.stopped_reason.as_deref(), stopped.pid), (JobStatus::Failed, Some("aborted"), None));
    // What it has done can still be merged.
    assert_eq!(world.git(&["show", &format!("{}:a.txt", first.branch)]), "half\n");
    assert_eq!(stopped.changed_files.unwrap(), ["a.txt"]);
}

#[tokio::test]
async fn stop_ends_the_agents_of_a_window() {
    let world = World::repository(Setup::default(), |_, _, _| Reply::Hang).await;
    let job = world.job("hang", PermissionMode::AcceptEdits).await;
    let killed = world.jobs(JobAction::KillAll, "").await;
    assert_eq!(killed.error, None);
    let job = world.done(&job.id).await;
    assert_eq!((job.status, job.stopped_reason.as_deref(), job.pid), (JobStatus::Failed, Some("aborted"), None));
    let row = &world.jobs(JobAction::List, "").await.jobs[0];
    assert_eq!((row.status, row.exit_code, row.detail.as_deref()), (JobStatus::Failed, Some(1), Some("failed")));
}

/// Nobody can say yes, so only what the mode, the policy and the hooks let through runs. 2.x knew nothing of the last two here.
#[tokio::test]
async fn an_agent_does_only_what_the_user_allowed() {
    let run = |command: &str| calls("c1", TERMINAL, json!({ "command": command }));
    let outside = std::env::temp_dir().join("knox-fixture-outside.txt");
    let first = [run("echo made > made.txt"), says("No."), run("echo made > made.txt"), says("Done.")];
    let second = [run("echo denied > denied.txt"), writes(".env", "x"), writes(outside.to_str().unwrap(), "x"), says("No.")];
    let world = World::with_repository(first.into_iter().chain(second).collect()).await;
    let edits = world.worked("edit only").await;
    assert_eq!((edits.status, edits.changed_files.unwrap().len()), (JobStatus::Done, 0));
    let job = world.job("run it", PermissionMode::FullAuto).await;
    assert_eq!(world.done(&job.id).await.changed_files.unwrap(), ["made.txt"]);
    let values = json!({ "agentPolicyCommands": "deny echo *" }).as_object().unwrap().clone();
    world.ask(ConfigUpdateSharedConfig { values }).await;
    let job = world.job("run what is denied", PermissionMode::FullAuto).await;
    let job = world.done(&job.id).await;
    assert_eq!((job.changed_files.as_deref(), outside.exists()), (Some(&[][..]), false), "{:?}", world.requests("fake").last().unwrap()["messages"]);
}

/// The commands of the user go on.
#[tokio::test]
async fn commands_of_an_agent_end_with_it() {
    let hang = if cfg!(windows) { "ping -n 60 127.0.0.1 >nul" } else { "sleep 60" };
    let start = calls("c1", TERMINAL, json!({ "command": hang, "background": true }));
    let world = World::with_repository(vec![start, says("It runs.")]).await;
    let jobs = &world.core.shell_jobs;
    let of_user = jobs.start(StartJob::new(hang, world.dir.path().to_string_lossy()));
    let job = world.job("start it", PermissionMode::FullAuto).await;
    let job = world.done(&job.id).await;
    let of_agent: Vec<_> = jobs.list().into_iter().filter(|command| command.cwd == job.worktree).collect();
    assert_eq!(of_agent.iter().map(|command| command.status).collect::<Vec<_>>(), [JobStatus::Killed]);
    assert!(of_agent[0].ended_at.is_some());
    assert_eq!(jobs.get(&of_user).unwrap().status, JobStatus::Running);
    jobs.kill(&of_user);
}

#[tokio::test]
async fn records_are_those_of_the_typescript_version() {
    let world = World::with_repository(vec![says("x")]).await;
    let background = &world.core.background;
    let text = r#"{
  "id": "ab12cd",
  "task": "edit a",
  "repo": "/tmp/knox-fixture/repo",
  "branch": "knox/bg-ab12cd",
  "worktree": "/tmp/knox-fixture/bg/ab12cd/tree",
  "status": "done",
  "startedAt": "2026-01-01T00:00:00.000Z",
  "finishedAt": "2026-01-01T00:01:00.000Z",
  "args": [],
  "stoppedReason": "completed",
  "steps": 2,
  "summary": "done",
  "changedFiles": [
    "a.txt"
  ]
}"#;
    let file = background.file("ab12cd");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    std::fs::create_dir_all(background.file("broken").parent().unwrap()).unwrap();
    std::fs::write(background.file("broken"), "{").unwrap();
    let job = background.job("bg:ab12cd").unwrap();
    background.save(&job).unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    let rows = background.list();
    let row = &rows[0];
    assert_eq!((rows.len(), row.id.as_str(), row.status, row.exit_code, row.output.as_deref()), (1, "bg:ab12cd", JobStatus::Exited, Some(0), Some("done")));
    assert_eq!((row.started_at, row.ended_at), (Some(1_767_225_600_000), Some(1_767_225_660_000)));

    let writers = (0..12).map(|number| {
        let (background, job) = (background.clone(), Job { summary: Some(format!("n{number}")), ..job.clone() });
        std::thread::spawn(move || background.save(&job).unwrap())
    });
    writers.collect::<Vec<_>>().into_iter().for_each(|writer| writer.join().unwrap());
    assert!(background.job("ab12cd").unwrap().summary.unwrap().starts_with('n'));
    let left: Vec<_> = std::fs::read_dir(file.parent().unwrap()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["job.json"]);
}

/// The program was killed: its agents are not counted as running for ever, and what they wrote can be merged.
#[cfg(unix)]
#[tokio::test]
async fn agents_of_a_dead_process_are_settled() {
    let world = World::with_repository(vec![writes("a.txt", "two\n"), says("done")]).await;
    let background = &world.core.background;
    let job = world.worked("edit a").await;
    world.git(&["update-ref", &format!("refs/heads/{}", job.branch), "main"]);
    let left = |id: &str, pid, started_at: &str| {
        let running = Job { id: id.into(), status: JobStatus::Running, pid, started_at: started_at.into(), changed_files: None, ..job.clone() };
        background.save(&running).unwrap();
    };
    left("dead01", Some(u32::MAX / 4), &job.started_at);
    left("old002", None, "2026-01-01T00:00:00.000Z");
    // 2.x may be working on this one, and another program on that.
    left("new003", None, &clock::now_iso());
    left("live04", Some(std::os::unix::process::parent_id()), &job.started_at);
    background.settle().await;
    let state = |id: &str| background.job(id).map(|job| (job.status, job.changed_files)).unwrap();
    assert_eq!(state("dead01"), (JobStatus::Failed, Some(vec!["a.txt".into()])));
    assert_eq!(state("old002").0, JobStatus::Failed);
    assert_eq!((state("new003").0, state("live04").0), (JobStatus::Running, JobStatus::Running));
    assert!(world.jobs(JobAction::Discard, "live04").await.error.unwrap().starts_with("The agent works in another program."));
    assert_eq!(world.jobs(JobAction::Merge, "dead01").await.error, None);
    assert_eq!(world.read("a.txt").as_deref(), Some("two\n"));
}
