// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::child::{ChildOutcome, ChildTask};
use crate::context::Services;
use crate::plan::PlanStore;
use crate::subagent::Subagents;
use crate::testing::{MemoryIde, TestChildren, TestLlm, TestRepo, TestWorktrees, args, child_says, context};
use anyhow::anyhow;
use futures::poll;
use knox_shell::job_board::JobSource;
use knox_types::protocol::jobs::JobStatus;
use knox_types::{CancellationToken, ModelDescription, Soul};
use serde::Deserialize;
use std::collections::BTreeMap;
use tokio::time::sleep;

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Child {
    calls: Vec<(String, Value)>,
    stopped: Option<StoppedReason>,
    steps: u32,
    summary: String,
    errors: Option<u32>,
    fails: Option<String>,
}

impl Child {
    /// What the loop does with the first line of the task.
    async fn run(self, task: ChildTask) -> Result<ChildOutcome> {
        for (name, args) in self.calls {
            let tool = task.tools.iter().find(|tool| tool.name() == name).unwrap();
            let _ = (task.run_tool)(tool.clone(), args).await;
        }
        match self.fails {
            Some(message) => Err(anyhow!(message)),
            None => {
                let stopped = self.stopped.unwrap_or(StoppedReason::Completed);
                Ok(ChildOutcome { stopped, steps: self.steps, summary: self.summary, build_errors: self.errors })
            }
        }
    }
}

#[derive(Deserialize)]
struct Fixture {
    script: BTreeMap<String, Child>,
    files: BTreeMap<String, String>,
    systems: Vec<String>,
    toolsets: Vec<Vec<String>>,
    calls: Vec<Row>,
    merges: Vec<(Value, String)>,
}

#[derive(Deserialize)]
struct Row {
    workspace: String,
    args: Value,
    tasks: Vec<Value>,
    progress: Vec<String>,
    result: Value,
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("../../../fixtures/tasks.json")).unwrap()
}

fn prompt(task: &ChildTask) -> String {
    json!(task.messages.last())["content"].as_str().unwrap().into()
}

fn model(title: &str) -> Arc<dyn Llm> {
    Arc::new(TestLlm { description: ModelDescription { title: title.into(), ..ModelDescription::default() }, ..TestLlm::default() })
}

/// What children get, and what the parent reads, are those of 2.x.
#[tokio::test]
async fn tasks_are_those_of_2x() {
    let Fixture { script, files, systems, toolsets, calls, .. } = fixture();
    for Row { workspace, args: call, tasks, progress, result } in calls {
        let ide = MemoryIde::with([]);
        files.iter().for_each(|(uri, text)| ide.0.put(uri, text));
        if workspace == "systems" {
            systems.iter().for_each(|uri| ide.0.put(uri, ""));
        }
        let script = script.clone();
        let children = Arc::new(TestChildren::new(move |task, _| {
            let prompt = prompt(&task);
            script.get(prompt.lines().next().unwrap()).cloned().unwrap_or_default().run(task)
        }));
        let plans = PlanStore::default();
        if workspace == "plan" {
            plans.create(Some("s-1"), Some("Boot panic"), &[json!("Fix oops in mm"), json!("Build")]);
        }
        let shown: Arc<Mutex<Vec<String>>> = Arc::default();
        let cx = ToolContext {
            llm: model("parent"),
            services: Arc::new(Services { children: Some(children.clone()), plans, ..Services::default() }),
            soul: Soul { session_id: Some("s-1".into()), turn_id: Some("t-1".into()), readonly_memory: false },
            resolve_model: Some(Arc::new(|title| Box::pin(async move { Ok((title == "fast").then(|| model("fast"))) }))),
            on_partial_output: Some(Arc::new({
                let shown = shown.clone();
                move |items: Vec<ContextItem>| shown.lock().unwrap().extend(items.into_iter().map(|item| item.content))
            })),
            ..context(ide)
        };

        let items = Task.run(args(call.clone()), &cx).await;
        let items = items.map_or_else(
            |error| json!(error.to_string()),
            |items| items.iter().map(|item| json!({"name": item.name, "description": item.description, "content": item.content})).collect(),
        );
        assert_eq!(items, result, "{call}");
        assert_eq!(*shown.lock().unwrap(), progress, "{call}");
        let given = children.tasks.lock().unwrap();
        assert_eq!(given.len(), tasks.len(), "{call}");
        for ((task, child), mut expected) in given.iter().zip(tasks) {
            // 2.x let an agent of the user that only reads change the memory.
            if expected["messages"][0]["content"].as_str().unwrap().contains("Be strict.") {
                expected["readonly_memory"] = json!(true);
            }
            let tools: Vec<&str> = task.tools.iter().map(Tool::name).collect();
            assert_eq!(tools, toolsets[expected["tools"].as_u64().unwrap() as usize], "{call}");
            expected["tools"] = Value::Null;
            let given = json!({
                "messages": task.messages, "tools": null, "max_steps": task.max_steps, "doom_loop": task.doom_loop_threshold,
                "missing": (task.missing_tool)("nope"), "model": child.llm.description().title, "readonly_memory": child.soul.readonly_memory,
                "session": child.soul.session_id, "turn": child.soul.turn_id,
            });
            assert_eq!(given, expected, "{call}");
        }
        assert_eq!(cx.services.subagents.pool.stats().in_flight, 0);
    }
}

#[test]
fn merges_read_as_before() {
    for (merge, text) in fixture().merges {
        let status = match merge["status"].as_str().unwrap() {
            "applied" => MergeStatus::Applied,
            "conflict" => MergeStatus::Conflict,
            "no-changes" => MergeStatus::NoChanges,
            "skipped" => MergeStatus::Skipped,
            _ => MergeStatus::Error,
        };
        let files = serde_json::from_value(merge["files"].clone()).unwrap();
        let own = |key: &str| merge[key].as_str().map(str::to_string);
        assert_eq!(Merge { status, files, patch_path: own("patchPath").map(Into::into), message: own("message") }.to_text(), text);
    }
}

/// A repository, and children that write their prompt into the file that is its last word.
fn writers(repo: &TestRepo, children: TestChildren) -> (ToolContext, Arc<TestWorktrees>, Arc<TestChildren>) {
    let (worktrees, children) = (Arc::new(TestWorktrees::default()), Arc::new(children));
    let subagents = Subagents { worktrees: Some(worktrees.clone()), ..Subagents::default() };
    let services = Services { children: Some(children.clone()), subagents, ..Services::default() };
    (ToolContext { services: Arc::new(services), ..context(repo.ide()) }, worktrees, children)
}

async fn write_last_word(task: ChildTask) -> Result<ChildOutcome> {
    let prompt = prompt(&task);
    let file = prompt.rsplit(' ').next().unwrap();
    let tool = task.tools.iter().find(|tool| tool.name() == tool_names::WRITE_FILE).unwrap().clone();
    (task.run_tool)(tool, json!({"filepath": file, "contents": format!("{prompt}\n")})).await?;
    Ok(child_says("Written."))
}

fn assert_nothing_is_left(repo: &TestRepo, worktrees: &TestWorktrees, cx: &ToolContext) {
    assert!(worktrees.open.lock().unwrap().is_empty());
    assert_eq!(repo.git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(repo.git(&["branch", "--format=%(refname:short)"]), "main\n");
    let Subagents { jobs, pool, merges, .. } = &cx.services.subagents;
    assert_eq!((pool.stats().in_flight, pool.stats().waiting, merges.stats().in_flight), (0, 0, 0));
    assert!(jobs.list().iter().all(|job| job.status != JobStatus::Running));
}

#[tokio::test]
async fn children_that_write_are_merged() {
    let repo = TestRepo::new([("a.txt", "a\n"), (".knoxcoder/agents/writer.md", "---\nname: writer\n---\nWrite.")]);
    let (cx, worktrees, children) = writers(&repo, TestChildren::new(|task, _| write_last_word(task)));
    let call = json!({"children": [{"prompt": "One b.txt", "profile": "general"}, {"prompt": "Two sub/c.txt", "agent": "writer"}]});
    let item = Task.run(args(call), &cx).await.unwrap().remove(0);
    assert_eq!(item.description, "2 children");
    let expected = "### Child 1\nprofile: general\nsteps: 1\noracle: unverified\nfiles:\n  - b.txt (+2/−0)\nsummary: Written.\n\nMerge: applied to workspace (b.txt).\n\n\
        ### Child 2\nprofile: writer\nsteps: 1\noracle: unverified\nfiles:\n  - sub/c.txt (+2/−0)\nsummary: Written.\n\nMerge: applied to workspace (sub/c.txt).";
    assert_eq!(item.content, expected);
    assert_eq!((repo.read("b.txt").as_deref(), repo.read("sub/c.txt").as_deref()), (Some("One b.txt\n"), Some("Two sub/c.txt\n")));
    let dirs: Vec<_> = children.tasks.lock().unwrap().iter().map(|(_, cx)| cx.options.workspace_dirs.clone().unwrap()).collect();
    assert!(dirs.iter().all(|dirs| dirs.len() == 2 && dirs[1] == repo.uri("").trim_end_matches('/')) && dirs[0][0] != dirs[1][0], "{dirs:?}");
    assert_nothing_is_left(&repo, &worktrees, &cx);
}

/// One child alone works in the folder of the user, unless the call says otherwise.
#[tokio::test]
async fn one_child_is_isolated_when_asked() {
    let repo = TestRepo::new([("a.txt", "a\n")]);
    let (cx, worktrees, _) = writers(&repo, TestChildren::new(|task, _| write_last_word(task)));
    for (call, merge) in [
        (json!({"prompt": "Write b.txt", "profile": "general"}), false),
        (json!({"prompt": "Write c.txt", "profile": "general", "isolate": "true"}), false),
        (json!({"prompt": "Write d.txt", "profile": "general", "isolate": true}), true),
        (json!({"children": [{"prompt": "Write e.txt", "profile": "general"}]}), false),
        (json!({"children": [{"prompt": "Write f.txt", "profile": "general", "isolate": true}]}), true),
    ] {
        let item = Task.run(args(call.clone()), &cx).await.unwrap().remove(0);
        assert_eq!(item.content.contains("\n\nMerge: applied to workspace ("), merge, "{call}: {}", item.content);
    }
    assert_nothing_is_left(&repo, &worktrees, &cx);
    let without = ToolContext { services: Arc::default(), ..context(repo.ide()) };
    let item = Task.run(args(json!({"prompt": "x", "isolate": true})), &without).await.unwrap().remove(0);
    assert!(item.content.ends_with("summary: Worktree isolation failed: git worktrees are not available here"), "{}", item.content);
    assert_eq!(item.description, "general · error · 0 steps");
}

/// Stop, a time limit and a parent that is gone leave no job, permit, worktree or half of a change.
#[tokio::test]
async fn children_end_with_their_parent() {
    let repo = TestRepo::new([("a.txt", "a\n")]);
    for is_dropped in [true, false] {
        let children = TestChildren::new(|task: ChildTask, cx: ToolContext| async move {
            write_last_word(task).await?;
            cx.cancel.cancelled().await;
            Ok(ChildOutcome { stopped: StoppedReason::Aborted, ..child_says("Stopped.") })
        });
        let (mut cx, worktrees, children) = writers(&repo, children);
        cx.cancel = CancellationToken::new();
        let one = |name: &str| json!({"prompt": format!("Write {name}"), "profile": "general"});
        let call = args(json!({"children": [one("b.txt"), one("c.txt"), one("d.txt"), one("e.txt")], "concurrency": 2}));
        let mut parent = Task.run(call, &cx);
        while children.tasks.lock().unwrap().len() < 2 || cx.services.subagents.jobs.list().iter().any(|job| job.detail.as_deref() == Some("started")) {
            assert!(poll!(&mut parent).is_pending());
            sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(cx.services.subagents.pool.stats().in_flight, 2);
        if is_dropped {
            drop(parent);
            while !worktrees.open.lock().unwrap().is_empty() {
                sleep(Duration::from_millis(5)).await;
            }
            assert!(children.tasks.lock().unwrap().iter().all(|(_, cx)| cx.cancel.is_cancelled()), "also what the child started by itself");
        } else {
            cx.cancel.cancel();
            let item = parent.await.unwrap().remove(0);
            assert_eq!(item.content.matches("summary: Stopped.\n\nMerge: skipped (child did not complete).").count(), 2, "{}", item.content);
            assert_eq!(item.content.matches("steps: 0\noracle: skipped\nfiles:\n  - (none)\nsummary: Cancelled before start.").count(), 2);
        }
        assert!(cx.services.subagents.jobs.list().iter().all(|job| job.status == JobStatus::Killed));
        assert_nothing_is_left(&repo, &worktrees, &cx);
        assert_eq!(repo.git(&["status", "--porcelain"]), "");
    }
}
