// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the loop itself does (tests of `runSubagent.test.ts` with a model) is tested in `knox_agent`. The texts are in the tests of the
//! task tool.

use super::*;
use crate::context::{CallOptions, ParentRights, Services};
use crate::registry::basic_tools;
use crate::testing::{MemoryIde, TestChildren, TestIde, child_says, context};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use knox_config::tool_names::{EDIT_FILE, READ_FILE, RUN_TERMINAL_COMMAND, TASK, WRITE_FILE};
use knox_shell::job_board::JobSource;
use knox_types::{AgentPolicy, PolicyAction, PolicyRule};
use serde_json::json;
use std::time::Duration;
use tokio::sync::Barrier;

fn request(agent: Agent) -> ChildRequest {
    ChildRequest {
        agent,
        prompt: "Do it".into(),
        title: "do".into(),
        max_steps: None,
        systems: false,
        catalog: basic_tools(),
        on_progress: Arc::new(|_, _| {}),
    }
}

const GENERAL: Agent = Agent::BuiltIn(Profile::General);

fn custom(front_matter: &str) -> Agent {
    Agent::Custom(CustomAgent::parse(&format!("---\nname: mine\n{front_matter}---\nPrompt."), "mine.md").unwrap())
}

fn with_children(ide: &Arc<TestIde>, children: TestChildren) -> (ToolContext, Arc<TestChildren>) {
    let children = Arc::new(children);
    let services = Services { children: Some(children.clone()), ..Services::default() };
    (ToolContext { services: Arc::new(services), ..context(ide.clone()) }, children)
}

fn names(task: &ChildTask) -> Vec<&str> {
    task.tools.iter().map(Tool::name).collect()
}

/// A child that makes these calls, also with tools that it does not have, and says what came of them.
fn calling(calls: &[(&'static str, Value)]) -> TestChildren {
    let calls = calls.to_vec();
    TestChildren::new(move |task, _| {
        let calls = calls.clone();
        async move {
            let mut lines = Vec::new();
            for (name, args) in calls {
                let tool = basic_tools().into_iter().find(|tool| tool.name() == name).unwrap();
                lines.push(match (task.run_tool)(tool, args).await {
                    Ok(_) => format!("{name}: ok"),
                    Err(error) => format!("{name}: {:?} {}", error.code, error.message),
                });
            }
            Ok(child_says(&lines.join("\n")))
        }
    })
}

/// "injects plan, codebase card, and serial into the child system prompt", with the memory as a message of its own (MEM-63).
#[tokio::test]
async fn a_child_knows_the_plan_the_project_and_the_memory() {
    let mut children = TestChildren::new(|_, _| async { Ok(child_says("mm/filemap.c")) });
    children.project = "\n\n## Codebase Card\nmake ARCH=arm64\n\n## Serial / dmesg\nRIP: copy_to_user".into();
    children.memories = Some("<memory>## Parent memory\nUses pnpm.</memory>".into());
    let (mut cx, children) = with_children(&MemoryIde::with([]), children);
    cx.soul.session_id = Some("s".into());
    cx.services.plans.create(Some("s"), Some("boot panic"), &[json!("fix oops in mm")]);
    run_child(request(Agent::BuiltIn(Profile::Explore)), &cx).await;
    let messages = children.tasks.lock().unwrap()[0].0.messages.clone();
    let plan = cx.services.plans.prompt(Some("s"));
    assert!(plan.contains("fix oops in mm"));
    let system = format!("{}\n\n{plan}{}", Profile::Explore.system_prompt(), children.project);
    assert_eq!(messages, [ChatMessage::system(system), ChatMessage::user("<memory>## Parent memory\nUses pnpm.</memory>"), ChatMessage::user("Do it")]);
}

/// "rejects an empty prompt", and a window without a loop.
#[tokio::test]
async fn a_child_that_cannot_start() {
    let cx = context(MemoryIde::with([]));
    let result = run_child(ChildRequest { prompt: "  ".into(), ..request(GENERAL) }, &cx).await;
    assert_eq!(result, ChildResult::skipped("general", "Subagent prompt was empty.", StoppedReason::Error));
    assert!(cx.services.subagents.jobs.list().is_empty());
    let result = run_child(request(GENERAL), &cx).await;
    assert_eq!((result.stopped, result.summary.as_str()), (StoppedReason::Error, "Subagents are not available here."));
    assert_eq!(cx.services.subagents.jobs.list()[0].status, JobStatus::Exited);
}

#[tokio::test]
async fn a_profile_has_only_its_tools() {
    let calls = [(WRITE_FILE, json!({"filepath": "b.txt", "contents": "x"})), (READ_FILE, json!({"filepath": "a.txt"})), (TASK, json!({"prompt": "again"}))];
    let ide = MemoryIde::with([("file:///ws/a.txt", "a")]);
    for agent in
        [Agent::BuiltIn(Profile::Explore), custom("readonly: true\n"), custom("readonly: true\ntools: [builtin_write_file, builtin_read_file, builtin_task]\n")]
    {
        let (cx, children) = with_children(&ide, calling(&calls));
        let name = agent.name().to_string();
        let result = run_child(request(agent), &cx).await;
        let refused = |tool: &str| format!("{tool}: ToolNotFound Tool \"{tool}\" is not available to this {name} subagent.");
        assert_eq!(result.summary, format!("{}\n{READ_FILE}: ok\n{}", refused(WRITE_FILE), refused(TASK)));
        assert_eq!(result.files, [("a.txt".to_string(), FileStat::Touched)]);
        assert!(!names(&children.tasks.lock().unwrap()[0].0).contains(&WRITE_FILE));
    }
    assert!(ide.0.log().is_empty());
}

/// The file of an agent comes with a repository: it can take tools away, and never add one.
#[tokio::test]
async fn the_file_of_an_agent_cannot_widen_its_tools() {
    let (cx, children) = with_children(&MemoryIde::with([]), TestChildren::new(|_, _| async { Ok(child_says("")) }));
    let listed = "tools: [builtin_task, builtin_org_create_ticket, builtin_read_file, builtin_run_terminal_command, nonsense]\n";
    for agent in [GENERAL, custom(listed), custom(&format!("{listed}readonly: true\n")), custom("tools: []\n")] {
        run_child(request(agent), &cx).await;
    }
    let tasks = children.tasks.lock().unwrap();
    let general = names(&tasks[0].0);
    assert!(!general.contains(&TASK) && general.contains(&WRITE_FILE));
    assert!(names(&tasks[1].0).iter().all(|name| [READ_FILE, RUN_TERMINAL_COMMAND].contains(name)));
    assert_eq!(names(&tasks[2].0), [READ_FILE]);
}

struct Rights;

#[async_trait]
impl ParentRights for Rights {
    fn offers(&self, tool: &Tool) -> bool {
        tool.name() != EDIT_FILE
    }
    async fn allows(&self, tool: &Tool, args: &Value, _: &ToolContext) -> Result<bool> {
        match args["filepath"].as_str() {
            Some("plan.txt") => bail!("Plan mode: {} is not allowed.", tool.name()),
            file => Ok(file != Some("denied.txt")),
        }
    }
}

/// Neither what is switched off for the parent, nor what the user denies, nor what a rule of the policy forbids.
#[tokio::test]
async fn a_child_has_no_more_rights_than_its_parent() {
    let write = |file: &str| (WRITE_FILE, json!({"filepath": file, "contents": "x"}));
    let edit = (EDIT_FILE, json!({"filepath": "a.txt", "old_string": "a", "new_string": "b"}));
    let ide = MemoryIde::with([("file:///ws/a.txt", "a")]);
    let (mut cx, children) = with_children(&ide, calling(&[write("denied.txt"), write("plan.txt"), edit, write("secret/key"), write("ok.txt")]));
    cx.parent_rights = Some(Arc::new(Rights));
    let paths = Some(vec![PolicyRule { pattern: "secret/**".into(), action: PolicyAction::Deny }]);
    cx.options = Arc::new(CallOptions { policy: Some(AgentPolicy { paths, ..AgentPolicy::default() }), ..CallOptions::default() });
    let result = run_child(request(GENERAL), &cx).await;
    let lines: Vec<&str> = result.summary.lines().collect();
    assert_eq!(
        lines[0],
        format!(
            "{WRITE_FILE}: PermissionDenied Blocked: this tool was not approved. The call was not executed. Continue with a different approach or wait for the user."
        )
    );
    assert!(lines[1].ends_with("Plan mode: builtin_write_file is not allowed."), "{}", lines[1]);
    assert!(lines[2].starts_with("builtin_edit_file: ToolNotFound "), "{}", lines[2]);
    assert!(lines[3].contains("secret/**"), "{}", lines[3]);
    assert_eq!((lines[4], lines.len()), ("builtin_write_file: ok", 5));
    let writes: Vec<_> = ide.0.log().into_iter().filter(|line| line.starts_with("write ")).collect();
    assert_eq!(writes, ["write file:///ws/ok.txt"]);
    // The hooks and the narrowing of a seat are in the same options.
    let tasks = children.tasks.lock().unwrap();
    assert!(Arc::ptr_eq(&tasks[0].1.options, &cx.options) && !names(&tasks[0].0).contains(&EDIT_FILE));
}

#[tokio::test]
async fn no_child_runs_while_nobody_knows_the_rights_of_its_parent() {
    let (mut cx, children) = with_children(&MemoryIde::with([]), TestChildren::new(|_, _| async { Ok(child_says("done")) }));
    cx.parent_rights = None;
    let result = run_child(request(GENERAL), &cx).await;
    assert_eq!((result.stopped, result.summary.as_str()), (StoppedReason::Error, "Subagents are not available here."));
    assert!(children.tasks.lock().unwrap().is_empty());
}

/// "runs two explores concurrently"
#[tokio::test]
async fn children_run_at_the_same_time() {
    let barrier = Arc::new(Barrier::new(2));
    let (cx, _) = with_children(
        &MemoryIde::with([]),
        TestChildren::new(move |_, _| {
            let barrier = barrier.clone();
            async move {
                barrier.wait().await;
                Ok(child_says("done"))
            }
        }),
    );
    let both = async { tokio::join!(run_child(request(GENERAL), &cx), run_child(request(GENERAL), &cx)) };
    let (a, b) = tokio::time::timeout(Duration::from_secs(5), both).await.unwrap();
    assert_eq!((a.stopped, b.stopped), (StoppedReason::Completed, StoppedReason::Completed));
}

/// Stop in the panel ends one child, and its parent goes on.
#[tokio::test]
async fn the_user_stops_a_child() {
    let children = TestChildren::new(|_, cx: ToolContext| async move {
        cx.services.subagents.jobs.kill("task_child_1");
        cx.cancel.cancelled().await;
        Err(anyhow!("the stream was closed"))
    });
    let (cx, _) = with_children(&MemoryIde::with([]), children);
    let result = run_child(request(GENERAL), &cx).await;
    assert_eq!((result.stopped, result.oracle, result.summary.as_str()), (StoppedReason::Aborted, Oracle::Skipped, "the stream was closed"));
    assert!(!cx.cancel.is_cancelled());
    let job = cx.services.subagents.jobs.list().remove(0);
    assert_eq!((job.status, job.detail.as_deref()), (JobStatus::Killed, Some("killed")));
}

#[test]
fn a_result_for_people_and_models() {
    let result = ChildResult {
        profile: "general".into(),
        steps: 2,
        oracle: Oracle::Pass,
        files: vec![("a".into(), FileStat::Touched), ("b".into(), FileStat::Edited { added: 3, removed: 1 })],
        summary: " Done.\n".into(),
        stopped: StoppedReason::Completed,
    };
    assert_eq!(result.to_text(), "profile: general\nsteps: 2\noracle: pass\nfiles:\n  - a\n  - b (+3/−1)\nsummary: Done.");
}
