// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::turn::plan::OpenPlan;
use crate::turn::testing::{Model, call, output, say, tool};
use knox_config::tool_names as names;
use knox_llm::messages::content::render;
use knox_tools::child::RunTool;
use knox_tools::testing::{MemoryIde, context};
use knox_types::ChatMessage;
use serde_json::json;
use std::sync::Mutex;

struct Parent;

struct OpenForever;

impl Plan for OpenForever {
    fn open(&self, _: &[ChatMessage]) -> Option<OpenPlan> {
        Some(OpenPlan { remaining: 1, instruction: "[Task plan] go on".into() })
    }
    fn prompt_text(&self, _: &[ChatMessage]) -> Option<String> {
        None
    }
}

#[async_trait]
impl ParentTurn for Parent {
    async fn scope(&self, cx: &ToolContext) -> TurnScope {
        TurnScope { codebase_card: format!("## Codebase Card\nSession {}", cx.soul.session_id.as_deref().unwrap()), ..Default::default() }
    }
    async fn skills(&self, prompt: &str, _: &ToolContext) -> Option<String> {
        (prompt == "deploy").then(|| "Suggested skill: deploy".into())
    }
    async fn memories(&self, _: &str, _: &ToolContext) -> Option<String> {
        Some("> note".into())
    }
    fn plan(&self, _: &ToolContext) -> Option<Arc<dyn Plan>> {
        Some(Arc::new(OpenForever))
    }
}

fn children() -> Children {
    Children { parent: Arc::new(Parent), jev: None, memory: Arc::default() }
}

fn cx(model: &Arc<Model>) -> ToolContext {
    let mut cx = context(MemoryIde::with([]));
    cx.llm = model.clone();
    cx.soul.session_id = Some("s1".into());
    cx
}

fn task(run_tool: RunTool) -> ChildTask {
    ChildTask {
        messages: vec![ChatMessage::system("You are a child agent."), ChatMessage::user("find it")],
        tools: vec![tool(names::BUILD, false)],
        max_steps: Some(5),
        doom_loop_threshold: Some(3),
        missing_tool: Arc::new(|name| format!("Tool \"{name}\" is not available to this explore subagent.")),
        run_tool,
    }
}

#[tokio::test]
async fn a_child_gets_what_its_parent_knows() {
    let model = Arc::new(Model::new([]));
    let cx = cx(&model);
    assert_eq!(children().project_context("read", &cx).await, "\n\n## Codebase Card\nSession s1");
    assert_eq!(children().project_context("deploy", &cx).await, "\n\n## Codebase Card\nSession s1\n\nSuggested skill: deploy");
    assert_eq!(children().memories("read", &cx).await.as_deref(), Some("> note"));
}

#[tokio::test]
async fn runs_the_loop_with_the_tools_of_the_task() {
    let build = call("1", names::BUILD, json!({"target": "all"}));
    let model = Arc::new(Model::new([vec![build, call("2", names::EDIT_FILE, json!({"filepath": "a.c"}))], vec![say("One error left.")]]));
    let ran = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&ran);
    let task = task(Arc::new(move |tool, args| {
        log.lock().unwrap().push((tool.name().to_string(), args));
        Box::pin(async { output("a.c:1:2: error: expected ';'\n") })
    }));
    let outcome = children().run(task, &cx(&model)).await.unwrap();
    // The plan of the parent is open, and does not hold the child.
    assert_eq!(outcome, ChildOutcome { stopped: StoppedReason::Completed, steps: 1, summary: "One error left.".into(), build_errors: Some(1) });
    assert_eq!(*ran.lock().unwrap(), [(names::BUILD.to_string(), json!({"target": "all"}))]);
    let missing = render(model.requests()[1].messages.last().unwrap()).into_owned();
    assert_eq!(missing, "Tool \"builtin_edit_file\" is not available to this explore subagent.");
}

#[tokio::test]
async fn cancelling_the_context_ends_the_child() {
    let model = Arc::new(Model::new([vec![call("1", names::BUILD, json!({}))], vec![say("never")]]));
    let cx = cx(&model);
    let cancel = cx.cancel.clone();
    let task = task(Arc::new(move |tool, _| {
        cancel.cancel();
        Box::pin(async move { Err(ToolCallError::cancelled(tool.name(), "cancelled")) })
    }));
    let outcome = children().run(task, &cx).await.unwrap();
    assert_eq!((outcome.stopped, outcome.steps, model.count()), (StoppedReason::Aborted, 1, 1));
}
