// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use crate::context::Services;
use crate::events::VerdictKind;
use crate::testing::{MemoryIde, TestCheckpoints, TestEvents, TestIde, TestLlm};
use knox_types::Soul;
use std::sync::Mutex;

/// Everything around a call whose work is prepared.
struct Bench {
    ide: Arc<TestIde>,
    checkpoints: Arc<TestCheckpoints>,
    events: Arc<TestEvents>,
    cx: ToolContext,
    /// The commands of the check after an edit.
    checked: Mutex<Vec<String>>,
}

impl Bench {
    fn new(before_risky_tool: Option<&str>) -> Self {
        let ide = MemoryIde::with([]);
        let checkpoints = Arc::new(TestCheckpoints { before_risky_tool: before_risky_tool.map(Into::into), ..TestCheckpoints::default() });
        *ide.0.checkpoints.lock().unwrap() = Some(Arc::clone(&checkpoints));
        let events = Arc::new(TestEvents::default());
        let services = Services { events: Some(events.clone()), ..Services::default() };
        let mut cx = ToolContext::new(ide.clone(), TestLlm::with([]), Arc::new(services));
        cx.soul = Soul { session_id: Some(knox_util::crypto::uuid()), turn_id: Some("turn-1".into()), readonly_memory: false };
        Self { ide, checkpoints, events, cx, checked: Mutex::default() }
    }

    async fn call(
        &self,
        name: &str,
        raw: Value,
        verification: Verification,
        result: Result<&str, ToolCallError>,
        build: &str,
    ) -> Result<String, ToolCallError> {
        let work = async { result.map(|content| vec![ContextItem::new("result", "ok", content)]) };
        let check = |command: String| {
            self.checked.lock().unwrap().push(command);
            async { Ok(vec![ContextItem::new("Build", "", build)]) }
        };
        let items = Call::new(name, &raw, &self.cx).run(&verification, work, check).await?;
        Ok(items.into_iter().map(|item| item.content).collect::<Vec<_>>().join("\n"))
    }

    async fn edit(&self, path: &str, verification: Verification) -> String {
        self.call(tool_names::EDIT_FILE, json!({"filepath": path, "old_string": "x", "new_string": "y"}), verification, Ok("updated"), "").await.unwrap()
    }

    fn calls(&self) -> Vec<String> {
        let session = self.cx.soul.session_id.as_deref().unwrap();
        self.checkpoints.calls.lock().unwrap().iter().map(|call| call.replace(session, "S")).collect()
    }

    fn event(&self) -> ToolEvent {
        self.events.0.lock().unwrap().last().cloned().unwrap()
    }
}

#[tokio::test]
async fn an_edit_has_a_checkpoint_and_can_be_undone() {
    let bench = Bench::new(None);
    assert_eq!(bench.edit("src/a.ts", Verification::default()).await, "updated\n[soul checkpoint=cp-turn-1]");
    let before = ["before_risky_tool builtin_edit_file S turn-1", "ensure_turn_checkpoint builtin_edit_file S turn-1", "capture_before"];
    assert_eq!(bench.calls(), [before[0], before[1], before[2], "record_after before-1 true"]);
    assert_eq!(turn_writes::recent(bench.cx.soul.session_id.as_deref()), ["src/a.ts"]);

    let bench = Bench::new(Some("cp-pre-1"));
    assert_eq!(bench.edit("src/a.ts", Verification::default()).await, "updated\n[soul checkpoint=cp-pre-1]");
    assert_eq!(bench.calls(), [before[0], "capture_before", "record_after before-1 true"], "no second checkpoint for the turn");
}

#[tokio::test]
async fn a_turn_that_cannot_be_undone_says_so_once() {
    let mut bench = Bench::new(None);
    let full = Arc::new(TestCheckpoints { is_full: true, ..TestCheckpoints::default() });
    *bench.ide.0.checkpoints.lock().unwrap() = Some(full);
    let told = |bench: &Bench| bench.ide.0.log().into_iter().filter(|line| line.starts_with("toast")).collect::<Vec<_>>();
    let text = "toast Warning Knox could not make a checkpoint for this turn, so Checkpoints cannot undo its changes: No space left";
    for (turn, count) in [("turn-1", 1), ("turn-1", 1), ("turn-2", 2)] {
        bench.cx.soul.turn_id = Some(turn.into());
        assert_eq!(bench.edit("src/a.ts", Verification::default()).await, "updated", "the work goes on");
        tokio::task::yield_now().await;
        assert_eq!(told(&bench), vec![text; count], "{turn}");
    }
}

#[tokio::test]
async fn programs_have_a_checkpoint_but_no_check() {
    for (name, args) in [(tool_names::GIT_COMMIT, json!({"message": "wip"})), (tool_names::RUN_TERMINAL_COMMAND, json!({"command": "echo hi"}))] {
        let bench = Bench::new(None);
        bench.call(name, args, Verification::default(), Ok("hi"), "").await.unwrap();
        assert_eq!(bench.calls(), [format!("ensure_turn_checkpoint {name} S turn-1")]);
        assert!(bench.ide.0.log().is_empty() && bench.checked.lock().unwrap().is_empty());
    }
    let bench = Bench::new(None);
    bench.call(tool_names::READ_FILE, json!({"filepath": "a"}), Verification::default(), Ok("hi"), "").await.unwrap();
    assert!(bench.calls().is_empty());
}

#[tokio::test]
async fn an_edit_that_fails_drops_its_snapshot() {
    let bench = Bench::new(None);
    let fail = async |error: ToolCallError| {
        bench.call(tool_names::EDIT_FILE, json!({"filepath": "src/a.ts"}), Verification::default(), Err(error), "").await.unwrap_err().message
    };
    let error = |code: ToolCallErrorCode, message: &str| ToolCallError::new(code, tool_names::EDIT_FILE, message);
    assert_eq!(fail(error(ToolCallErrorCode::InternalError, "no match")).await, "no match");
    assert_eq!(bench.calls().last().unwrap(), "record_after before-1 false");
    let event = bench.event();
    assert_eq!((event.kind, event.ok, event.policy, event.summary.as_str()), (EventKind::Error, false, None, "no match"));
    assert_eq!((event.files, event.workspace_checkpoint_id.as_deref()), (vec!["src/a.ts".to_string()], Some("cp-turn-1")));

    fail(error(ToolCallErrorCode::PermissionDenied, "not here")).await;
    assert_eq!((bench.event().kind, bench.event().policy), (EventKind::Denied, Some("deny")));
    fail(ToolCallError::cancelled(tool_names::EDIT_FILE, "Tool \"x\" cancelled")).await;
    assert_eq!(bench.events.0.lock().unwrap().len(), 2, "stopping a call is no event");
}

#[tokio::test]
async fn a_build_checks_the_edit() {
    let make = || Verification { mode: Some(VerifyMode::Command), command: "make".into(), max_iterations: 8, ..Verification::default() };
    let bench = Bench::new(None);
    let args = json!({"filepath": "src/foo.c", "old_string": "a", "new_string": "b"});
    let build = "Exit: 1\nsrc/foo.c:2:3: error: implicit declaration of function 'bar'\n";
    let text = bench.call(tool_names::EDIT_FILE, args, make(), Ok("updated"), build).await.unwrap();
    assert_eq!(*bench.checked.lock().unwrap(), ["make"]);
    assert!(text.contains("oracle: make -> fail (1 error)") && text.contains("src/foo.c:2:3") && bench.ide.0.log().is_empty(), "{text}");
    let oracle = Verdict { kind: VerdictKind::Build, passed: false, command: Some("make".into()), signature: None };
    assert_eq!((bench.event().kind, bench.event().oracle), (EventKind::Success, Some(oracle)));

    let bench = Bench::new(None);
    bench.call(tool_names::DELETE_FILE, json!({"filepath": "src/gone.ts"}), make(), Ok("removed"), "Exit: 0\n").await.unwrap();
    assert_eq!(*bench.checked.lock().unwrap(), ["make"]);
}

#[tokio::test]
async fn the_language_server_checks_what_it_can() {
    let has_rust_analyzer = || Verification { has_rust_analyzer: true, ..Verification::default() };
    for (path, verification, checked) in [
        ("mm/foo.c", Verification::default(), false),
        ("src/lib.rs", Verification::default(), false),
        ("src/lib.rs", has_rust_analyzer(), true),
        ("src/app.ts", Verification::default(), true),
        ("src/app.ts", Verification { mode: Some(VerifyMode::Off), ..Verification::default() }, false),
    ] {
        let bench = Bench::new(None);
        let text = bench.edit(path, verification).await;
        let log = if checked { vec![format!("verify builtin_edit_file {path}")] } else { Vec::new() };
        assert_eq!(bench.ide.0.log(), log);
        assert_eq!(text.contains("builtin_build"), !checked, "{text}");
        assert_eq!(text.contains("rust-analyzer"), !checked && path.ends_with(".rs"));
    }
}

#[tokio::test]
async fn each_file_of_a_patch_is_checked() {
    let bench = Bench::new(None);
    let patch = "*** Begin Patch\n*** Update File: src/a.ts\n@@\n-a\n+b\n*** Update File: src/b.ts\n@@\n-c\n+d\n*** End Patch";
    bench.call(tool_names::APPLY_PATCH, json!({ "patch": patch }), Verification::default(), Ok("applied"), "").await.unwrap();
    assert_eq!(bench.ide.0.log(), ["verify builtin_apply_patch src/a.ts", "verify builtin_apply_patch src/b.ts"]);
}

/// MC-13
#[tokio::test]
async fn the_event_of_an_edit_has_the_verdict() {
    let verdict = async |answer: Option<&str>| {
        let bench = Bench::new(None);
        *bench.ide.0.verification.lock().unwrap() = answer.map(|answer| ContextItem::new("Auto-Verification Result", "", answer)).into_iter().collect();
        bench.edit("src/a.ts", Verification::default()).await;
        let event = bench.event();
        assert_eq!((event.kind, event.workspace_checkpoint_id.as_deref()), (EventKind::Success, Some("cp-turn-1")));
        event.oracle.map(|verdict| (verdict.kind, verdict.passed))
    };
    assert_eq!(verdict(Some("Auto-verification: no diagnostics.")).await, Some((VerdictKind::Lsp, true)));
    let failed = "Auto-verification: 1 diagnostic issue(s) detected but could not be auto-fixed: Line 1: bad";
    assert_eq!(verdict(Some(failed)).await, Some((VerdictKind::Lsp, false)));
    assert_eq!(verdict(None).await, None);
}

#[tokio::test]
async fn a_build_tool_reports_its_outcome() {
    let bench = Bench::new(None);
    bench.call(tool_names::BUILD, json!({"command": " make "}), Verification::default(), Ok("mm/a.c:1:2: error: boom"), "").await.unwrap();
    let event = bench.event();
    assert_eq!((event.kind, event.ok), (EventKind::BuildFail, false));
    assert_eq!((&event.metadata["command"], &event.metadata["oracleKind"]), (&json!("make"), &json!("build:fail")));
    bench.call(tool_names::READ_FILE, json!({}), Verification::default(), Ok(""), "").await.unwrap();
    assert_eq!(bench.event().summary, "builtin_read_file succeeded");
}

/// The whole way of an edit, with files and a command of this machine.
#[cfg(unix)]
#[tokio::test]
async fn a_real_build_checks_a_real_edit() {
    use crate::testing::Workshop;
    use knox_shell::jobs::ShellJobs;

    let workshop = Workshop::new().await;
    workshop.write("foo.c", "int a;\n");
    workshop.write("make.sh", "#!/bin/sh\nsleep 0.3\ngrep -q bad foo.c || exit 0\necho \"foo.c:1:5: error: 'bad' undeclared\" >&2\nexit 2\n");
    let mut cx = workshop.context();
    cx.soul.session_id = Some(knox_util::crypto::uuid());
    let verification = || Verification { mode: Some(VerifyMode::Command), command: "./make.sh".into(), max_iterations: 8, ..Verification::default() };
    let tool = registry::find(tool_names::EDIT_FILE).unwrap().definition();
    for (from, to, told) in [("int a;", "int bad;", "oracle: ./make.sh -> fail (1 error)"), ("int bad;", "int b;", "oracle: ./make.sh -> pass")] {
        let args = json!({"filepath": "foo.c", "old_string": from, "new_string": to});
        let items = run_tool(&tool, &args, &verification(), &cx).await.unwrap();
        let text = items.iter().map(|item| item.content.as_str()).collect::<Vec<_>>().join("\n");
        assert!(text.contains(told), "{text}");
    }
    assert_eq!(workshop.read("foo.c").unwrap(), "int b;\n");
    assert!(ShellJobs::global().list().iter().all(|job| job.exit_code.is_some()), "a build still runs");
}
