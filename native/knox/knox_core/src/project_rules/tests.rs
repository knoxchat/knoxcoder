// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use crate::testing::{Setup, World, calls, in_turn, says, turn};
use knox_config::rules::consent::Answer;
use knox_llm::testing::Reply;
use knox_types::protocol::core::BrainResolveAutonomousTool;
use knox_types::protocol::events::ChatTurnEvent;
use knox_types::protocol::turn::{AnswerProjectRule, EvaluateToolPolicy, ProjectRule, ProjectRuleFor, RunChatTurn};
use knox_types::{PermissionMode, ToolSetting};
use serde_json::{Value, json};

const TERMINAL: &str = "builtin_run_terminal_command";
const RULES: &str = "- always: command: *\n- always: touch t*\n- never: touch never*\n";

fn runs(id: &str, command: &str) -> Reply {
    calls(id, TERMINAL, json!({ "command": command }))
}

/// A cloned project with `RULES`.
async fn world(replies: impl Into<Vec<Reply>>) -> World {
    let files = [("AGENTS.md".to_string(), RULES.to_string())].into();
    World::new(Setup { files, ..Setup::default() }, &["fake"], in_turn(replies)).await
}

fn edits(session: &str) -> RunChatTurn {
    RunChatTurn { session_id: session.into(), permission_mode: Some(PermissionMode::AcceptEdits), ..turn("go") }
}

fn call(tool: &str, args: Value, permission_mode: PermissionMode) -> EvaluateToolPolicy {
    EvaluateToolPolicy { tool_name: tool.into(), args: Some(args), permission_mode, ..Default::default() }
}

impl World {
    /// The rule that the question about a command in Edits shows.
    async fn rule_for(&self, command: &str) -> Option<ProjectRule> {
        self.ask(ProjectRuleFor { call: call(TERMINAL, json!({ "command": command }), PermissionMode::AcceptEdits) }).await
    }

    /// Answers the next call that a session asks about.
    async fn answer(&self, session: &str, allow: bool) {
        let call_id = self.asked(session).await;
        self.ask(BrainResolveAutonomousTool { session_id: session.into(), call_id, allow, always: None }).await;
    }

    fn questions(&self, session: &str) -> usize {
        self.turn_events(session).iter().filter(|event| matches!(event, ChatTurnEvent::ToolAsk { .. })).count()
    }

    /// The files are read again, as another window does.
    async fn in_a_new_window(&self) {
        self.core.config.reload().await;
        crate::lock(&self.core.shown_rules).clear();
    }
}

#[tokio::test]
async fn an_agreed_rule_counts_for_the_turn_that_runs() {
    let world = world([runs("c1", "touch one"), runs("c2", "touch two"), runs("c3", "touch never"), says("done")]).await;
    let turn = world.start(edits("s1"));
    let call_id = world.asked("s1").await;
    let rule = world.rule_for("touch one").await.unwrap();
    assert_eq!((rule.file.as_str(), rule.pattern.as_str(), rule.shown.as_str()), ("AGENTS.md", "command: *", "AGENTS.md: always: command: *"));
    assert!(world.ask(AnswerProjectRule { rule, allow: true }).await);
    world.ask(BrainResolveAutonomousTool { session_id: "s1".into(), call_id, allow: false, always: None }).await;
    turn.await.unwrap().unwrap();
    assert_eq!(world.questions("s1"), 1);
    assert_eq!([world.read("one"), world.read("two"), world.read("never")].map(|file| file.is_some()), [false, true, false]);
}

#[tokio::test]
async fn auto_never_shows_a_rule() {
    let world = world([runs("c1", "touch one"), says("done")]).await;
    world.ask(RunChatTurn { session_id: "s1".into(), ..turn("go") }).await;
    assert!(world.read("one").is_some() && world.questions("s1") == 0);
    for (tool, args) in [(TERMINAL, json!({ "command": "git push --force" })), ("builtin_read_file", json!({ "filepath": ".env" }))] {
        assert_eq!(world.ask(ProjectRuleFor { call: call(tool, args, PermissionMode::FullAuto) }).await, None);
    }
}

#[tokio::test]
async fn a_rule_shows_once_and_only_where_it_would_help() {
    let world = world([says("done")]).await;
    // Refused, or allowed anyway.
    assert_eq!((world.rule_for("git push --force").await, world.rule_for("touch never").await), (None, None));
    let read = call("builtin_read_file", json!({ "filepath": ".env" }), PermissionMode::AcceptEdits);
    assert_eq!(world.ask(ProjectRuleFor { call: read }).await, None);
    let mut allowed = call(TERMINAL, json!({ "command": "touch two" }), PermissionMode::AcceptEdits);
    allowed.session_allowlist = Some(vec![TERMINAL.into()]);
    assert_eq!(world.ask(ProjectRuleFor { call: allowed }).await, None);

    // The narrow one first. Without an answer it comes again in another window only.
    let shown = async |command: &str| world.rule_for(command).await.map(|rule| rule.pattern);
    assert_eq!(shown("touch two").await.as_deref(), Some("touch t*"));
    assert_eq!(shown("touch two").await, None);
    assert_eq!(shown("touch one").await.as_deref(), Some("command: *"));
    assert_eq!((shown("touch one").await, world.home.path().join("project-rules.json").exists()), (None, false));

    // "Keep Asking" is remembered.
    world.in_a_new_window().await;
    let rule = world.rule_for("touch one").await.unwrap();
    world.ask(AnswerProjectRule { rule, allow: false }).await;
    world.in_a_new_window().await;
    assert_eq!((shown("touch one").await, shown("touch two").await.as_deref()), (None, Some("touch t*")));
    let answers = world.core.project_rules().await.remove(0).rules.into_iter().map(|rule| rule.answer).collect::<Vec<_>>();
    assert_eq!(answers, [Some(Answer::KeepAsking), None]);
}

/// Tools that another extension calls, and the view, ask this way.
#[tokio::test]
async fn a_policy_that_is_asked_for_knows_only_agreed_rules() {
    let world = world([says("done")]).await;
    let edits = PermissionMode::AcceptEdits;
    let runs = async |command: &str| world.ask(call(TERMINAL, json!({ "command": command }), edits)).await;
    let builds = async |setting: Option<ToolSetting>| {
        let tool_settings = setting.map(|setting| [("builtin_build".to_string(), setting)].into());
        world.ask(EvaluateToolPolicy { tool_settings, ..call("builtin_build", json!({ "command": "sh evil.sh" }), edits) }).await
    };
    assert!(!runs("touch one").await.auto_approved && !builds(None).await.auto_approved);
    assert!(runs("git push --force").await.hard_deny && runs("touch never").await.hard_deny);
    assert!(builds(Some(ToolSetting::AllowedWithoutPermission)).await.auto_approved);

    let rule = world.rule_for("touch one").await.unwrap();
    world.ask(AnswerProjectRule { rule, allow: true }).await;
    assert!(runs("touch one").await.auto_approved && builds(None).await.auto_approved);
    for mode in [edits, PermissionMode::FullAuto] {
        assert!(world.ask(call(TERMINAL, json!({ "command": "git push --force" }), mode)).await.hard_deny);
        assert!(!world.ask(call("builtin_read_file", json!({ "filepath": ".env" }), mode)).await.auto_approved);
    }
}

#[tokio::test]
async fn a_subagent_has_the_policy_of_the_turn() {
    let task = |id: &str| calls(id, "builtin_task", json!({ "prompt": "Run it.", "profile": "general" }));
    let replies = [task("t1"), runs("c1", "touch one"), says("child"), task("t2"), runs("c2", "touch two"), says("child"), says("done")];
    let world = world(replies).await;
    let turn = world.start(edits("s1"));
    world.answer("s1", false).await;
    let rule = world.rule_for("touch one").await.unwrap();
    world.ask(AnswerProjectRule { rule, allow: true }).await;
    turn.await.unwrap().unwrap();
    assert_eq!((world.read("one"), world.questions("s1")), (None, 1));
    assert!(world.read("two").is_some());
}
