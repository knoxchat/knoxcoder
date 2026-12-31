// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::shadow::components;
use super::*;
use crate::editor::{Breakpoint, DebugSession, FinishedCommand, Selection};
use crate::testing::{FakeEditor, FakeModel, eventually, open_window};
use crate::{Editor, Shared};
use async_trait::async_trait;
use knox_checkpoints::host::{Choice, Host, Level, Progress, Question};
use knox_types::protocol::core::OrgRedBuild;
use knox_types::protocol::events::{ApplyState, UiEvent};
use knox_types::protocol::host::ApplyToFile;
use knox_types::protocol::org::OrgRedBuildResult;
use knox_types::protocol::turn::{AgentModeState, SetAgentMode};
use knox_types::{CurrentFile, DebugThread, Ide, Location, Position, PostEditVerification, Problem, ProblemSeverity, Range};
use knox_util::testing::{GlobalDir, TempDir};
use knox_util::uri;
use std::path::Path;
use std::time::Duration;

struct Setup {
    editor: Arc<FakeEditor>,
    window: Arc<Window>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    model: Arc<FakeModel>,
    dir: TempDir,
    _global: GlobalDir,
}

/// A window on a folder with `files`, whose answers come from `model`. `change` gets the editor and the URI of a file.
fn setup(files: &[(&str, &str)], model: FakeModel, change: impl FnOnce(&mut FakeEditor, &dyn Fn(&str) -> String)) -> Setup {
    let (dir, global) = (TempDir::new("agent"), GlobalDir::new());
    let folder = dir.path().join("w");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, text) in files {
        write(&folder.join(name), text);
    }
    let mut editor = FakeEditor { folders: vec![folder.clone()], ..Default::default() };
    change(&mut editor, &|name| uri::editor_uri(&folder.join(name)));
    let (editor, model) = (Arc::new(editor), Arc::new(model));
    let shared = Arc::new(Shared::new(dir.path().join("storage"), editor.clone()));
    let (window, events) = open_window(&shared, &editor);
    *window.agent.model.lock().unwrap() = Some(model.clone());
    Setup { editor, window, events, model, dir, _global: global }
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn open(editor: &mut FakeEditor, uri: String, text: &str) {
    editor.documents.lock().unwrap().insert(uri.clone(), text.into());
    editor.active = Some(CurrentFile { path: uri, contents: text.into(), ..Default::default() });
}

impl Setup {
    fn uri(&self, name: &str) -> String {
        uri::editor_uri(&self.dir.path().join("w").join(name))
    }

    /// The file on the disk.
    fn file(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.dir.path().join("w").join(name)).ok()
    }

    /// The open document.
    fn text(&self, name: &str) -> String {
        self.editor.documents.lock().unwrap()[&self.uri(name)].clone()
    }

    async fn run(&self, id: &str, arg: Value) -> Value {
        self.window.run(id, vec![arg]).await
    }

    fn toasts(&self) -> Vec<String> {
        self.editor.toasts.lock().unwrap().drain(..).map(|(_, message, _)| message).collect()
    }

    /// The arguments of the commands `id` until now.
    fn calls(&self, id: &str) -> Vec<Vec<Value>> {
        self.editor.commands.lock().unwrap().iter().filter(|(ran, _)| ran == id).map(|(_, args)| args.clone()).collect()
    }

    fn contexts(&self, key: &str) -> Vec<bool> {
        self.calls("_setContext").iter().filter(|args| args[0] == key).map(|args| args[1] == true).collect()
    }

    /// The URI of the copy in the last comparison.
    fn copy(&self) -> String {
        uri_text(&self.calls("_workbench.diff").last().unwrap()[1]).unwrap()
    }

    fn compared(&self) -> usize {
        self.calls("_workbench.diff").len()
    }

    fn prompts(&self) -> Vec<String> {
        self.model.prompts.lock().unwrap().clone()
    }

    fn with_checkpoints(self) -> (Self, Arc<CheckpointManager>) {
        let checkpoints = CheckpointManager::new(Arc::new(TestHost(vec![self.dir.path().join("w").to_string_lossy().into_owned()])));
        self.window.set_checkpoints(checkpoints.clone());
        (self, checkpoints)
    }
}

struct TestHost(Vec<String>);

#[async_trait]
impl Host for TestHost {
    fn workspace_folders(&self) -> Vec<String> {
        self.0.clone()
    }
    fn setting(&self, _: &str) -> Option<Value> {
        None
    }
    async fn set_setting(&self, _: &str, _: Option<Value>) -> Result<()> {
        Ok(())
    }
    fn unsaved_files(&self) -> Vec<String> {
        Vec::new()
    }
    fn machine_id(&self) -> String {
        "machine".into()
    }
    async fn secret(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn set_secret(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
    fn notify(&self, _: Level, _: &str) {}
    async fn ask(&self, _: Question) -> Option<usize> {
        None
    }
    async fn choose(&self, _: &str, _: Vec<Choice>) -> Option<usize> {
        Some(0)
    }
    fn progress(&self, _: &str) -> Box<dyn Progress> {
        unreachable!("no restore")
    }
}

#[test]
fn an_object_is_found_in_an_answer() {
    for (answer, expected) in [
        ("```json\n{\"insights\":\"a\"}\n```", Some(json!({ "insights": "a" }))),
        ("prefix {\"insights\":\"b\",\"suggestedFixes\":[]} suffix", Some(json!({ "insights": "b", "suggestedFixes": [] }))),
        ("not json", None),
        ("```json\n{\"updated_source\":\"a\",\"interface_file\":\"b\"}\n```", Some(json!({ "updated_source": "a", "interface_file": "b" }))),
        ("prefix {\"updated_source\":\"c\"} suffix", Some(json!({ "updated_source": "c" }))),
        ("```json\n{\"a\":1}\n```\nIt sets {x}.", Some(json!({ "a": 1 }))),
        ("```json\n{\"a\":\"```\"}\n```", Some(json!({ "a": "```" }))),
        ("[]", None),
        ("", None),
    ] {
        assert_eq!(json_object(answer).map(Value::Object), expected, "{answer}");
    }
}

#[test]
fn the_file_of_an_argument() {
    let components = json!({ "$mid": 1, "scheme": "file", "authority": "", "path": "/w/a b.rs" });
    for (argument, expected) in [
        (json!("file:///w/a.rs"), Some("file:///w/a.rs")),
        (json!("/w/a.rs"), Some("/w/a.rs")),
        (components.clone(), Some("file:///w/a%20b.rs")),
        (json!({ "uri": components }), Some("file:///w/a%20b.rs")),
        (json!({ "uri": { "fsPath": "/w/a.rs" } }), Some("/w/a.rs")),
        (json!({ "uri": "" }), None),
        (json!({ "filePath": "/w/a.rs" }), None),
        (json!(null), None),
    ] {
        assert_eq!(file_argument(Some(&argument), "uri").as_deref(), expected, "{argument}");
    }
    assert_eq!(file_argument(None, "uri"), None);
}

#[test]
fn one_at_a_time() {
    let busy = Busy::default();
    let running = busy.start("f");
    assert!(running.is_some() && busy.start("f").is_none() && busy.start("g").is_some());
    drop(running);
    assert!(busy.start("f").is_some());
}

// The preview of changes.

fn preview_on(editor: &mut FakeEditor) {
    editor.settings.lock().unwrap().insert("knoxchat.enableShadowPreview", json!(true));
}

fn apply(setup: &Setup, file: &str, text: &str) -> tokio::task::JoinHandle<Result<()>> {
    let request = ApplyToFile { text: text.into(), stream_id: "s".into(), cur_selected_model_title: "Gone".into(), filepath: Some(file.into()) };
    let window = setup.window.clone();
    tokio::spawn(async move { window.messenger.request(request).await })
}

/// The apply states without their number of changes.
fn states(setup: &Setup) -> Vec<(String, String)> {
    let state = |event: UiEvent| match event {
        UiEvent::ApplyState(ApplyState { status, file_content, .. }) => Some((status.unwrap(), file_content.unwrap())),
        _ => None,
    };
    setup.events.lock().unwrap().drain(..).filter_map(state).collect()
}

fn state(status: &str, text: &str) -> (String, String) {
    (status.into(), text.into())
}

#[tokio::test]
async fn nothing_reaches_a_file_before_the_user_accepts_it() {
    let setup = setup(&[("src/a b.ts", "saved")], FakeModel::failing(), |editor, uri| {
        preview_on(editor);
        editor.ignores_messages = true;
        open(editor, uri("src/a b.ts"), "typed");
    });
    let file = setup.uri("src/a b.ts");
    let applying = apply(&setup, &file, "new");
    eventually(|| setup.compared() == 1).await;

    let call = setup.calls("_workbench.diff").remove(0);
    assert_eq!((uri_text(&call[0]), &call[2]), (Some(file.clone()), &json!("Original ↔ Proposed: a b.ts")));
    let copy = uri::to_path(&setup.copy());
    assert!(copy.ends_with("src/a b.ts") && !copy.starts_with(setup.dir.path()), "{copy:?}");
    assert_eq!(std::fs::read_to_string(&copy).unwrap(), "new");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let folder = copy.ancestors().find(|folder| folder.file_name().unwrap().to_string_lossy().starts_with("knox-shadow-")).unwrap();
        assert_eq!(folder.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    }
    eventually(|| setup.contexts("knox.shadowDiffVisible") == [true]).await;
    assert_eq!((setup.text("src/a b.ts"), setup.file("src/a b.ts").unwrap()), ("typed".into(), "saved".into()));

    // The buttons of the comparison give the URI of the copy.
    assert_eq!(setup.run("knox.rejectShadowChanges", components(&setup.copy())).await, json!(true));
    applying.await.unwrap().unwrap();
    assert_eq!(states(&setup), [state("streaming", "new"), state("closed", "typed")]);
    assert_eq!((setup.text("src/a b.ts"), setup.file("src/a b.ts").unwrap()), ("typed".into(), "saved".into()));
    assert_eq!(setup.toasts(), ["Review proposed changes to a b.ts?", "Changes rejected for a b.ts"]);
    assert_eq!(setup.contexts("knox.shadowDiffVisible"), [true, false]);
    assert_eq!(*setup.editor.closed_comparisons.lock().unwrap(), [uri::editor_uri(&copy)]);
    assert!(!copy.ancestors().nth(3).unwrap().exists(), "the folder of the copies goes");
}

#[tokio::test]
async fn an_accepted_change_goes_on_to_the_file() {
    // It goes in without a model, but there has to be one.
    let change = "--- a/a.txt\n+++ b/a.txt\n@@ -1,2 +1,2 @@\n one\n-old\n+new\n";
    for (pressed, accepted) in [(Some("Accept"), true), (Some("Reject"), false), (None, false)] {
        let setup = setup(&[("a.txt", "one\nold\n")], FakeModel::failing(), |editor, uri| {
            preview_on(editor);
            editor.pressed = pressed.map(str::to_owned);
            open(editor, uri("a.txt"), "one\nold\n");
        });
        let config = "name: Mine\nversion: 1.0.0\nmodels:\n  - { name: Gone, provider: openai, model: m }\n";
        std::fs::write(knox_util::paths::config_yaml(), config).unwrap();
        setup.window.config.reload_profiles().await.unwrap();
        apply(&setup, &setup.uri("a.txt"), change).await.unwrap().unwrap();
        assert_eq!(setup.compared(), 1);
        // The change is one to review in the text, with the old line above the new one. Its state comes from the editor.
        let changes: Vec<_> = setup.editor.diffs.lock().unwrap().iter().map(|(request, _)| request.stream_id.clone()).collect();
        if accepted {
            assert_eq!((changes, setup.text("a.txt")), (vec![Some("s".into())], "one\nold\nnew\n".into()));
            assert_eq!(states(&setup), [state("streaming", change)]);
        } else {
            assert_eq!((changes, setup.text("a.txt")), (Vec::new(), "one\nold\n".into()), "{pressed:?}");
            assert_eq!(states(&setup), [state("streaming", change), state("closed", "one\nold\n")]);
        }
    }
}

#[tokio::test]
async fn a_preview_is_only_for_who_wants_it() {
    let setup = setup(&[], FakeModel::failing(), |editor, uri| open(editor, uri("a.ts"), "old"));
    apply(&setup, &setup.uri("a.ts"), "new").await.unwrap().unwrap();
    assert_eq!(setup.compared(), 0);
}

#[tokio::test]
async fn files_outside_the_workspace_are_refused() {
    let elsewhere = TempDir::new("elsewhere");
    let outside = uri::editor_uri(&elsewhere.path().join("x.ts"));
    let setup = setup(&[], FakeModel::failing(), |editor, uri| {
        preview_on(editor);
        for file in [outside.clone(), uri("link/x.ts"), "untitled:Untitled-1".into()] {
            open(editor, file, "old");
        }
    });
    write(&elsewhere.path().join("x.ts"), "old");
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.path(), setup.dir.path().join("w/link")).unwrap();
    for file in if cfg!(unix) { vec![outside, setup.uri("link/x.ts")] } else { vec![outside] } {
        apply(&setup, &file, "new").await.unwrap().unwrap();
        assert_eq!(states(&setup), [state("streaming", "new"), state("closed", "old")]);
        assert_eq!(setup.toasts(), ["x.ts is outside the workspace, so the change was neither shown nor applied"]);
    }
    assert_eq!(setup.compared(), 0);
    // One without a file is of the window.
    assert!(!setup.window.preview("untitled:Untitled-1", "old", "new").await.unwrap());
    assert!(uri::to_path(&setup.copy()).ends_with("Untitled-1"));
}

#[tokio::test]
async fn commands_find_the_preview_they_are_for() {
    let setup = setup(&[], FakeModel::failing(), |editor, uri| {
        preview_on(editor);
        editor.ignores_messages = true;
        editor.active = Some(CurrentFile { path: uri("c.ts"), ..Default::default() });
    });
    for command in ["knox.acceptShadowChanges", "knox.rejectShadowChanges", "knox.applyShadowChanges"] {
        assert_eq!(setup.run(command, Value::Null).await, json!(false));
    }
    assert_eq!(setup.run("knox.showDiffView", json!("/w/none.ts")).await, Value::Null);
    let nothing = "No pending shadow preview changes";
    assert_eq!(setup.toasts(), [nothing, nothing, nothing, "No pending changes for none.ts"]);

    let preview = async |name: &str, text: &'static str| {
        let (window, file, before) = (setup.window.clone(), setup.uri(name), setup.compared());
        let preview = tokio::spawn(async move { window.preview(&file, "old", text).await.unwrap() });
        eventually(|| setup.compared() > before).await;
        preview
    };
    // The only one.
    let a = preview("a.ts", "new").await;
    assert_eq!(setup.run("knox.applyShadowChanges", Value::Null).await, json!(true));
    assert!(a.await.unwrap());

    // The one of the active editor, one by its path, and one from the list.
    let (a, b, c) = (preview("a.ts", "new").await, preview("b.ts", "new").await, preview("c.ts", "new").await);
    assert_eq!(setup.run("knox.acceptShadowChanges", Value::Null).await, json!(true));
    assert!(c.await.unwrap());
    let c = preview("d.ts", "new").await;
    assert_eq!(setup.run("knox.acceptShadowChanges", json!(uri::to_path(&setup.uri("b.ts")))).await, json!(true));
    assert!(b.await.unwrap());
    setup.editor.answers.lock().unwrap().extend([None, Some("d.ts".to_owned())]);
    assert_eq!(setup.run("knox.rejectShadowChanges", Value::Null).await, json!(false), "the list was closed");
    assert_eq!(setup.run("knox.rejectShadowChanges", Value::Null).await, json!(true));
    assert!(!c.await.unwrap());

    // The copy is as proposed again when the comparison is shown again.
    let copy = uri::to_path(&uri_text(&setup.calls("_workbench.diff")[1][1]).unwrap());
    write(&copy, "edited");
    setup.run("knox.showDiffView", Value::Null).await;
    assert_eq!((uri::to_path(&setup.copy()), std::fs::read_to_string(&copy).unwrap()), (copy.clone(), "new".into()));

    // A newer change of the file takes the place of the older one.
    let newer = preview("a.ts", "newer").await;
    assert!(!a.await.unwrap());
    assert!(!copy.exists());
    let b = preview("b.ts", "new").await;
    assert_eq!(setup.run("knox.applyShadowChanges", Value::Null).await, json!(2));
    assert!(newer.await.unwrap() && b.await.unwrap());
    assert_eq!(setup.contexts("knox.shadowDiffVisible").last(), Some(&false));
}

#[tokio::test]
async fn a_preview_nobody_waits_for_leaves_nothing() {
    let setup = setup(&[], FakeModel::failing(), |editor, _| {
        preview_on(editor);
        editor.ignores_messages = true;
    });
    let (window, file) = (setup.window.clone(), setup.uri("a.ts"));
    let preview = tokio::spawn(async move { window.preview(&file, "old", "new").await });
    eventually(|| setup.contexts("knox.shadowDiffVisible") == [true]).await;
    let copy = uri::to_path(&setup.copy());
    assert!(copy.exists());
    preview.abort();
    assert!(preview.await.unwrap_err().is_cancelled());
    assert!(!copy.ancestors().nth(2).unwrap().exists());
    assert_eq!(setup.run("knox.acceptShadowChanges", Value::Null).await, json!(false));
}

// Problems and their repair.

fn problem(line: u32, message: &str, severity: ProblemSeverity) -> Problem {
    let at = Position { line, character: 0 };
    Problem { filepath: String::new(), range: Range { start: at, end: at }, message: message.into(), severity: Some(severity) }
}

/// An error in each line that has `bad`, and a warning in each with `odd`.
fn check(text: &str) -> Vec<Problem> {
    let of = |word: &str, severity| {
        let found = text.lines().enumerate().filter(|(_, line)| line.contains(word)).map(|(at, line)| problem(at as u32, line, severity));
        found.collect::<Vec<_>>()
    };
    [of("bad", ProblemSeverity::Error), of("odd", ProblemSeverity::Warning)].concat()
}

fn checked(text: &str, model: FakeModel) -> Setup {
    setup(&[("a.ts", text)], model, |editor, uri| {
        editor.checker = Some(check);
        open(editor, uri("a.ts"), text);
    })
}

async fn verify(setup: &Setup) -> Vec<(String, String)> {
    verify_until(setup, CancellationToken::new()).await
}

async fn verify_until(setup: &Setup, cancel: CancellationToken) -> Vec<(String, String)> {
    let request = PostEditVerification {
        tool_name: "builtin_edit_file".into(),
        tool_arguments: Value::Null,
        selected_model_title: "m".into(),
        file_path: Some("a.ts".into()),
        cancel,
    };
    let items = setup.window.ide.run_post_edit_verification(request).await.unwrap();
    items.into_iter().map(|item| (item.name, item.content)).collect()
}

fn result(text: &str) -> Vec<(String, String)> {
    vec![("Auto-Verification Result".into(), text.into())]
}

#[tokio::test(start_paused = true)]
async fn a_repaired_file_is_clean() {
    let setup = checked("one\nbad\nthree\n", FakeModel::answering("```ts\none\ngood\nthree\n```"));
    assert_eq!(verify(&setup).await, result("Auto-verification: fixed 1 diagnostic issue(s) in 1 iteration(s). File is now clean."));
    assert_eq!(setup.text("a.ts"), "one\ngood\nthree\n");
    assert_eq!(verify(&setup).await, result("Auto-verification: no diagnostics."));
    assert_eq!(setup.prompts().len(), 1);

    setup.editor.change_setting("knoxchat.enablePostEditVerification", json!(false));
    assert_eq!(verify(&setup).await, []);
}

#[tokio::test(start_paused = true)]
async fn repairs_go_on_while_they_help() {
    let answers = ["one\nbad\nthree\nbad 4", "one\ntwo\nthree\nbad 4", "one\ntwo\nthree\nfour"];
    let setup = checked("bad 1\nbad\nbad 3\nbad 4", FakeModel::answering_each(&answers));
    assert_eq!(verify(&setup).await, result("Auto-verification: fixed 4 diagnostic issue(s) in 3 iteration(s). File is now clean."));

    let setup = checked("bad 1\nbad\n", FakeModel::answering("one\nbad\n"));
    assert_eq!(verify(&setup).await, result("Auto-verification: fixed 1 issue(s) in 2 iteration(s), but 1 issue(s) remain."));
}

#[tokio::test(start_paused = true)]
async fn a_file_that_cannot_be_repaired_is_left_alone_after_three_edits() {
    let text = "one\ntwo\nbad\nfour\nfive";
    let setup = checked(text, FakeModel::answering("I cannot"));
    for _ in 0..3 {
        let expected = "Auto-verification: 1 diagnostic issue(s) detected but could not be auto-fixed: Line 3: bad";
        assert_eq!(verify(&setup).await, result(expected));
    }
    let skipped = "Skipped auto-verification for a.ts: 3 consecutive unsuccessful fix attempts. Fix manually or reload the window to reset.";
    assert_eq!(verify(&setup).await, [("Auto-Verification Skipped".into(), skipped.into())]);
    assert_eq!((setup.prompts().len(), setup.text("a.ts")), (3, text.into()));
}

#[tokio::test(start_paused = true)]
async fn a_check_that_is_cancelled_says_nothing() {
    let setup = checked("bad", FakeModel::hanging());
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(verify_until(&setup, cancel).await, []);
    assert!(setup.prompts().is_empty());

    let cancel = CancellationToken::new();
    let (verified, ()) = tokio::join!(verify_until(&setup, cancel.clone()), async {
        while setup.prompts().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    });
    assert_eq!((verified, setup.text("a.ts")), (Vec::new(), "bad".into()));
}

#[tokio::test(start_paused = true)]
async fn problems_settle_when_they_are_published_or_after_a_while() {
    let setup = checked("", FakeModel::failing());
    let (file, other) = (setup.uri("a.ts"), setup.uri("b.ts"));
    let publish = |uri: &str| setup.editor.problem_listeners.lock().unwrap()[0](vec![uri.to_owned()]);
    let settle = async |publishes: &[(u64, &str)]| {
        let start = tokio::time::Instant::now();
        let cancel = CancellationToken::new();
        let (settled, ()) = tokio::join!(setup.window.problems_settled(&file, &cancel), async {
            for (after, uri) in publishes {
                tokio::time::sleep(Duration::from_millis(*after)).await;
                publish(uri);
            }
        });
        settled.unwrap();
        start.elapsed().as_millis()
    };
    assert_eq!(settle(&[]).await, 1500);
    assert_eq!(settle(&[(100, &other)]).await, 1500);
    assert_eq!(settle(&[(100, &file)]).await, 300);
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(setup.window.problems_settled(&file, &cancelled).await.is_err());
}

#[tokio::test(start_paused = true)]
async fn commands_check_and_repair_a_file() {
    let setup = checked("bad\nodd", FakeModel::failing());
    let file = setup.uri("a.ts");
    let issue = |line: u32, message: &str, severity: &str| json!({ "filePath": file, "message": message, "line": line, "character": 0, "endLine": line, "endCharacter": 0, "severity": severity });
    let (error, warning) = (issue(0, "bad", "error"), issue(1, "odd", "warning"));
    let expected = json!({ "issues": [error, warning], "hasErrors": true, "hasWarnings": true });
    for argument in [Value::Null, json!(file), json!({ "uri": components(&file) })] {
        assert_eq!(setup.run("knox.checkDiagnostics", argument).await, expected);
    }
    assert_eq!(setup.run("knox.checkDiagnostics", json!("b.ts")).await, json!({ "issues": [], "hasErrors": false, "hasWarnings": false }));

    // The model is not asked a fourth time.
    let failed = json!({ "success": false, "fixedIssues": [], "remainingIssues": [error, warning] });
    for asked in [1, 2, 3, 3, 4] {
        assert_eq!(setup.run("knox.fixDiagnostics", Value::Null).await, failed);
        assert_eq!(setup.prompts().len(), asked);
    }

    let setup = checked("bad\nodd", FakeModel::answering("good\nodd"));
    let fixed = setup.run("knox.fixDiagnostics", json!({ "uri": setup.uri("a.ts"), "selectedModelTitle": "m" })).await;
    // A warning is no failure.
    assert_eq!((&fixed["success"], &fixed["fixedIssues"][0]["message"], &fixed["remainingIssues"][0]["message"]), (&json!(true), &json!("bad"), &json!("odd")));

    let nothing_open = self::setup(&[], FakeModel::failing(), |_, _| {});
    nothing_open.run("knox.checkDiagnostics", Value::Null).await;
    nothing_open.run("knox.fixDiagnostics", Value::Null).await;
    assert_eq!(nothing_open.toasts(), ["No file to check: open a file or pass a uri", "No file to fix: open a file or pass a uri"]);
}

#[tokio::test]
async fn a_file_has_one_uri() {
    let setup = setup(&[], FakeModel::failing(), |_, _| {});
    let (inside, folder) = (setup.uri("src/a b.ts"), setup.dir.path().join("w"));
    for (file, expected) in [
        ("/tmp/a.ts", "file:///tmp/a.ts"),
        ("file:///tmp/a.ts", "file:///tmp/a.ts"),
        ("file:///tmp/a b.ts", "file:///tmp/a%20b.ts"),
        ("src/a b.ts", &inside),
        (" ./src/a b.ts ", &inside),
        (folder.join("src/a b.ts").to_str().unwrap(), &inside),
        ("untitled:Untitled-1", "untitled:Untitled-1"),
    ] {
        assert_eq!(setup.window.uri_of(file).await.unwrap(), expected, "{file}");
    }
}

#[tokio::test]
async fn what_the_user_typed_meanwhile_stays() {
    let setup = checked("one", FakeModel::failing());
    write(&setup.dir.path().join("w/b.ts"), "\u{feff}one\r\n");
    let (a, b) = (setup.window.read_document(&setup.uri("a.ts")).await.unwrap(), setup.window.read_document(&setup.uri("b.ts")).await.unwrap());
    setup.editor.write_document(&a.uri, "typed").await.unwrap();
    assert!(!setup.window.rewrite(&a, "two").await.unwrap());
    assert_eq!(setup.text("a.ts"), "typed");
    assert!(setup.window.rewrite(&b, "two").await.unwrap());
    assert_eq!(setup.file("b.ts").unwrap(), "\u{feff}two\r\n");
    write(&setup.dir.path().join("w/c.ts"), "x");
    std::fs::write(setup.dir.path().join("w/c.ts"), [0xff, 0xfe, 0x00]).unwrap();
    assert!(setup.window.read_document(&setup.uri("c.ts")).await.is_err(), "bytes would be lost");
}

// The agent mode and the undo.

#[tokio::test]
async fn the_agent_mode_is_told_when_it_changes() {
    let setup = setup(&[], FakeModel::failing(), |_, _| {});
    let request = |active, session: Option<&str>| SetAgentMode { active, session_id: session.map(str::to_owned) };
    let answer = setup.window.messenger.request(request(true, Some("s"))).await.unwrap();
    assert_eq!(answer, AgentModeState { success: true, active: true });
    setup.window.messenger.request(request(true, Some("s"))).await.unwrap();
    assert!(setup.toasts().is_empty());
    setup.run("knox.toggleAgentMode", Value::Null).await;
    assert!(setup.calls("knoxchat.knoxGUIView.focus").is_empty());
    setup.run("knox.toggleAgentMode", Value::Null).await;
    assert_eq!(setup.calls("knoxchat.knoxGUIView.focus").len(), 1);
    let changed = |active| UiEvent::AgentModeChanged { active };
    assert_eq!(*setup.events.lock().unwrap(), [changed(true), changed(false), changed(true)]);
    assert_eq!(setup.contexts("knoxAgentModeActive"), [true, false, true]);
    let on = "Knox Agent mode activated. AI assistance is now available for your coding tasks.";
    assert_eq!(setup.toasts(), ["Knox Agent mode deactivated.", on]);
}

#[tokio::test]
async fn checkpoints_follow_the_session_of_the_agent_mode() {
    let (setup, checkpoints) = setup(&[], FakeModel::failing(), |_, _| {}).with_checkpoints();
    let set = async |active, session: Option<&str>| {
        setup.window.messenger.request(SetAgentMode { active, session_id: session.map(str::to_owned) }).await.unwrap();
        checkpoints.agent_session()
    };
    assert_eq!(set(true, None).await, None);
    assert_eq!(set(true, Some("one")).await.as_deref(), Some("one"));
    assert_eq!(set(true, Some("two")).await.as_deref(), Some("two"), "another chat");
    assert_eq!(set(false, None).await, None);
    assert_eq!(set(true, None).await.as_deref(), Some("two"));
    assert!(setup.window.ide.checkpoints().is_some());
}

#[tokio::test]
async fn without_checkpoints_there_is_nothing_to_undo() {
    let setup = setup(&[], FakeModel::failing(), |_, _| {});
    assert!(setup.window.ide.checkpoints().is_none());
    for command in ["knox.undoLastOperation", "knox.enhancedRedo", "knox.showOperationHistory", "knox.clearOperationHistory"] {
        setup.run(command, Value::Null).await;
    }
    assert_eq!(setup.toasts(), ["Nothing to undo", "Nothing to redo", "No operations in history", "Operation history cleared"]);
}

// Red builds.

#[tokio::test]
async fn a_red_build_in_a_terminal_reaches_the_core() {
    let setup = setup(&[], FakeModel::failing(), |_, _| {});
    let reports = Arc::new(Mutex::new(Vec::new()));
    let sink = reports.clone();
    setup.window.messenger.on(move |request: OrgRedBuild| {
        sink.lock().unwrap().push(request);
        async { Ok(OrgRedBuildResult::Ignored { reason: String::new() }) }
    });
    let output = "src/a.ts(1,1): error TS2304: Cannot find name 'x'.";
    let listener = setup.editor.command_listeners.lock().unwrap()[0].clone();
    listener(FinishedCommand { command: "npm run build".into(), output: output.into(), exit_code: Some(0) });
    listener(FinishedCommand { command: "npm run build".into(), output: output.into(), exit_code: Some(2) });
    eventually(|| !reports.lock().unwrap().is_empty()).await;
    let expected = OrgRedBuild { command: "npm run build".into(), output: output.into(), exit_code: Some(2), category: Some("build".into()) };
    assert_eq!(*reports.lock().unwrap(), [expected]);
}

// The debugger.

fn paused_editor(editor: &mut FakeEditor) {
    let thread = |id| DebugThread { name: "t".into(), id };
    let session = DebugSession { id: "1".into(), name: "app".into(), kind: "node".into(), stopped_threads: vec![thread(7), thread(3)] };
    *editor.session.lock().unwrap() = Some(session);
    editor.adapter = [
        ("stackTrace", json!({ "stackFrames": [{ "id": 9, "name": "main", "line": 12, "column": 4, "source": { "name": "app.ts", "path": "/tmp/app.ts" } }] })),
        ("scopes", json!({ "scopes": [{ "variablesReference": 1 }] })),
        ("variables", json!({ "variables": [{ "name": "p", "value": "0x0", "type": "ptr", "variablesReference": 0, "evaluateName": "p" }] })),
    ]
    .into();
}

#[tokio::test]
async fn a_paused_session_is_analyzed() {
    let answer = json!({ "insights": "null deref", "suggestedFixes": [{ "filePath": "/tmp/a.ts", "change": "check ptr" }, { "filePath": 1 }] });
    let setup = setup(&[], FakeModel::answering(&answer.to_string()), |editor, _| {
        paused_editor(editor);
        let location = Some(Location { filepath: "file:///tmp/app.ts".into(), position: Position { line: 11, character: 0 } });
        *editor.stops.lock().unwrap() = vec![Breakpoint { location, enabled: true, ..Default::default() }, Breakpoint { id: "f".into(), ..Default::default() }];
    });
    let expected =
        json!({ "insights": "null deref", "suggestedFixes": [{ "filePath": "/tmp/a.ts", "change": "check ptr" }], "variableValues": { "p": "0x0" } });
    assert_eq!(setup.run("knox.analyzeDebugSession", Value::Null).await, expected);
    let prompt = setup.prompts().remove(0);
    let snapshot = json!({
        "callStack": [{ "name": "main", "line": 12, "column": 4, "source": { "name": "app.ts", "path": "/tmp/app.ts" } }],
        "variables": { "p": { "value": "0x0", "type": "ptr", "variablesReference": 0 } },
        "breakpoints": [
            { "enabled": true, "location": { "uri": "file:///tmp/app.ts", "range": { "start": { "line": 11, "character": 0 }, "end": { "line": 11, "character": 0 } } } },
            { "enabled": false, "id": "f" },
        ],
    });
    assert_eq!(prompt.split_once("Session snapshot:\n").unwrap().1, js::stringify_pretty(&snapshot).unwrap());

    // The next analysis knows the error of the session.
    let fixed = setup.run("knox.suggestFixForError", json!({ "name": "TypeError", "message": "x is null" })).await;
    let error = json!({ "errorType": "TypeError", "errorMessage": "x is null", "probableCause": "Unknown", "suggestedSolution": "Review your code logic" });
    assert_eq!(fixed["errorAnalysis"], error);
    assert_eq!(setup.run("knox.analyzeDebugSession", Value::Null).await["errorAnalysis"], error);
    setup.editor.session.lock().unwrap().as_mut().unwrap().id = "2".into();
    assert_eq!(setup.run("knox.analyzeDebugSession", Value::Null).await, expected);
    *setup.editor.session.lock().unwrap() = None;
    assert_eq!(setup.run("knox.analyzeDebugSession", Value::Null).await, Value::Null);
    assert_eq!(setup.toasts(), ["No active debug session to analyze"]);
}

#[tokio::test(start_paused = true)]
async fn a_debugger_that_hangs_does_not_hold_the_analysis() {
    let setup = setup(&[], FakeModel::failing(), |editor, _| {
        paused_editor(editor);
        editor.adapter_hangs = true;
    });
    let analysis = setup.run("knox.analyzeDebugSession", Value::Null).await;
    assert_eq!(analysis, json!({ "insights": "Error analyzing debug session: no answer", "suggestedFixes": [], "variableValues": {} }));
}

#[tokio::test]
async fn breakpoints_go_where_the_model_suggests_them() {
    let answer = json!({ "suggestedLines": [1, 2, "3", 3, 99], "condition": "i > 0" }).to_string();
    let setup = setup(&[("a.ts", "a\nb\nc")], FakeModel::answering(&answer), |editor, uri| {
        let location = Some(Location { filepath: uri("a.ts"), position: Position { line: 1, character: 0 } });
        *editor.stops.lock().unwrap() = vec![Breakpoint { location, ..Default::default() }];
    });
    assert_eq!(setup.run("knox.addIntelligentBreakpoint", json!({ "filePath": "a.ts" })).await, json!(true));
    let stops = setup.editor.stops.lock().unwrap().split_off(1);
    let lines: Vec<_> = stops.iter().map(|stop| (stop.location.as_ref().unwrap().position.line, stop.condition.as_deref(), stop.enabled)).collect();
    assert_eq!(lines, [(0, Some("i > 0"), true), (2, Some("i > 0"), true)]);
    assert!(setup.prompts()[0].contains("\"existing_breakpoints\": [\n    2\n  ],"), "{}", setup.prompts()[0]);
    assert_eq!(setup.run("knox.addIntelligentBreakpoint", json!("missing.ts")).await, json!(false));
    setup.run("knox.addIntelligentBreakpoint", Value::Null).await;
    assert_eq!(setup.toasts(), ["No file to add a breakpoint: open a file or pass a path"]);
}

// Refactorings.

#[tokio::test]
async fn a_symbol_is_renamed_by_its_language_server() {
    let edit = |uri: &str| json!({ "edits": [{ "resource": components(uri), "textEdit": { "text": "b" } }] });
    let found = |uri: &str| {
        let range = json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 20 });
        json!({ "name": "old", "kind": 11, "location": { "uri": components(uri), "range": range } })
    };
    let text = "// old\nfunction old() {}\n";
    let setup = setup(&[("src/a.ts", text), ("b.py", "x = 'é'; new = older(old)\n")], FakeModel::failing(), |editor, uri| {
        editor.symbols = vec![found(&uri("src/a.ts"))];
        editor.results = [("_executeDocumentRenameProvider", edit(&uri("src/a.ts")))].into();
    });
    assert_eq!(setup.run("knox.renameSymbol", json!({ "oldName": "old", "newName": " fresh " })).await, json!(true));
    let asked = setup.calls("_executeDocumentRenameProvider").remove(0);
    assert_eq!(asked, [components(&setup.uri("src/a.ts")), json!({ "lineNumber": 2, "column": 10 }), json!("fresh")]);
    assert_eq!(setup.editor.asked.lock().unwrap()[0].1, setup.uri("src/a.ts"), "it is opened for that");
    assert_eq!(*setup.editor.workspace_edits.lock().unwrap(), [edit(&setup.uri("src/a.ts"))]);

    // No server knows the symbol: the file has it.
    assert_eq!(setup.run("knox.renameSymbol", json!({ "oldName": "new", "newName": "n", "filePaths": ["none.py", "b.py"] })).await, json!(true));
    assert_eq!(setup.calls("_executeDocumentRenameProvider")[1][1], json!({ "lineNumber": 1, "column": 10 }));

    assert_eq!(setup.run("knox.renameSymbol", json!({ "oldName": "gone", "newName": "n" })).await, json!(false));
    setup.run("knox.renameSymbol", json!({ "oldName": "a", "newName": " " })).await;
    let missing = "Error renaming symbol: Could not find symbol \"gone\" to rename";
    assert_eq!(setup.toasts(), [missing, "Rename requires oldName and newName"]);
}

#[tokio::test]
async fn a_rename_that_is_refused_says_why() {
    for (answer, reason) in [
        (json!({ "edits": [], "rejectReason": "a keyword" }), "a keyword"),
        (json!({ "edits": [] }), "No rename provider available for this symbol/language"),
        (Value::Null, "No rename provider available for this symbol/language"),
    ] {
        let setup = setup(&[("a.ts", "let old;")], FakeModel::failing(), |editor, _| editor.results = [("_executeDocumentRenameProvider", answer)].into());
        assert_eq!(setup.run("knox.renameSymbol", json!({ "oldName": "old", "newName": "b" })).await, json!(false));
        assert_eq!(setup.toasts(), [format!("Error renaming symbol: {reason}")]);
        assert!(setup.editor.workspace_edits.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn a_method_is_extracted_and_that_can_be_undone() {
    let text = "class A {\n  run() {\n    work();\n  }\n}\n";
    let selected = Selection {
        language: "typescript".into(),
        range: Range { start: Position { line: 2, character: 0 }, end: Position { line: 3, character: 0 } },
        ..Default::default()
    };
    let (setup, checkpoints) = setup(&[("a.ts", text)], FakeModel::answering("```ts\nclass B {}\n```"), |editor, uri| {
        *editor.selected.lock().unwrap() = Some(Selection { uri: uri("a.ts"), ..selected });
    })
    .with_checkpoints();
    let args = json!({ "methodName": "go", "filePath": setup.uri("a.ts") });
    assert_eq!(setup.run("knox.extractMethod", args).await, json!(true));
    let prompt = setup.prompts().remove(0);
    assert!(prompt.starts_with(
        "You are performing an extract-method refactor on a typescript file.\nExtract the selected lines into a new private method/function named \"go\"."
    ));
    assert!(prompt.contains("Selected lines (3-3):\n```\n    work();\n```\n"), "{prompt}");
    assert_eq!(setup.file("a.ts").unwrap(), "class B {}\n");

    eventually(|| setup.contexts("knoxCanUndo").contains(&true)).await;
    assert_eq!(setup.run("knox.enhancedUndo", Value::Null).await, json!(true));
    assert_eq!(setup.file("a.ts").unwrap(), text);
    assert!(checkpoints.can_redo_tool() && !checkpoints.can_undo_tool());
    eventually(|| setup.contexts("knoxCanRedo").contains(&true)).await;
    assert_eq!(setup.run("knox.redoLastOperation", Value::Null).await, json!(true));
    assert_eq!(setup.file("a.ts").unwrap(), "class B {}\n");
    setup.run("knox.clearOperationHistory", Value::Null).await;
    assert!(!checkpoints.can_undo_tool());

    // The selection is one of another file.
    write(&setup.dir.path().join("w/b.ts"), "x\n");
    setup.run("knox.extractMethod", json!({ "methodName": "go", "filePath": "b.ts" })).await;
    setup.run("knox.extractMethod", json!({ "methodName": "go", "filePath": "b.ts", "startLine": 7, "endLine": 9 })).await;
    let missing = "Extract method requires a file, line range, and methodName";
    assert_eq!(setup.toasts(), [missing, "Error extracting method: Selected code range is empty"]);
}

#[tokio::test]
async fn an_interface_goes_beside_its_class() {
    let answer = json!({ "updated_source": "class Foo implements IFoo {}", "interface_file": "export interface IFoo {}" }).to_string();
    let setup = setup(&[("src/Foo.ts", "class Foo {}\n")], FakeModel::answering(&answer), |_, _| {});
    let args = json!({ "filePath": "src/Foo.ts", "className": "Foo", "interfaceName": "IFoo" });
    assert_eq!(setup.run("knox.extractInterface", args.clone()).await, json!(true));
    assert_eq!(setup.file("src/Foo.ts").unwrap(), "class Foo implements IFoo {}\n");
    assert_eq!(setup.file("src/IFoo.ts").unwrap(), "export interface IFoo {}");
    assert!(setup.prompts()[0].contains(&format!("Interface file path: {}\n", uri::to_path(&setup.uri("src/IFoo.ts")).display())));

    // Neither file changes when the other one cannot be made.
    write(&setup.dir.path().join("w/src/Foo.ts"), "class Foo {}\n");
    assert_eq!(setup.run("knox.extractInterface", args).await, json!(false));
    assert_eq!(setup.file("src/Foo.ts").unwrap(), "class Foo {}\n");
    assert!(setup.toasts().pop().unwrap().contains("There is a file already"));
    setup.run("knox.extractInterface", json!({ "className": "Foo" })).await;
    assert_eq!(setup.toasts(), ["Extract interface requires filePath, className, and interfaceName"]);
}

#[tokio::test]
async fn a_file_moves_with_its_imports() {
    let files = [
        ("src/old.ts", "export const x = 1;\n"),
        ("src/a.ts", "import { x } from \"./old\";\nimport t from './threshold';\nconst old = 1;\n"),
        ("src/deep/b.js", "export * from '../old.js';\r\n"),
        ("c.tsx", "import y from \"@/src/old\";"),
        ("d.ts", "import y from 'old';"),
        ("taken.ts", ""),
    ];
    let (setup, _) = setup(&files, FakeModel::failing(), |editor, uri| open(editor, uri("src/old.ts"), "export const x = 1;\n")).with_checkpoints();
    assert_eq!(setup.run("knox.moveFile", json!({ "sourcePath": "src/old.ts", "targetPath": "taken.ts" })).await, json!(false));
    assert_eq!(setup.run("knox.moveFile", json!({ "sourcePath": "src/gone.ts", "targetPath": "b.ts" })).await, json!(false));
    let toasts = setup.toasts();
    assert!(toasts[0].starts_with("Error moving file: There is a file already") && toasts[1].starts_with("Error moving file: Source file does not exist"));

    assert_eq!(setup.run("knox.moveFile", json!({ "sourcePath": "src/old.ts", "targetPath": "lib/new.ts" })).await, json!(true));
    assert_eq!((setup.file("src/old.ts"), setup.file("lib/new.ts").as_deref()), (None, Some(files[0].1)));
    assert_eq!(setup.file("src/a.ts").unwrap(), "import { x } from \"../lib/new\";\nimport t from './threshold';\nconst old = 1;\n");
    assert_eq!(setup.file("src/deep/b.js").unwrap(), "export * from '../../lib/new.js';\r\n");
    assert_eq!(setup.file("c.tsx").unwrap(), "import y from \"@/lib/new\";");
    assert_eq!(setup.file("d.ts").unwrap(), files[4].1, "a package");
    assert!(!setup.editor.documents.lock().unwrap().contains_key(&setup.uri("src/old.ts")), "its tab goes with it");
    assert_eq!(setup.editor.shown.lock().unwrap().last().unwrap().uri, setup.uri("lib/new.ts"));

    assert_eq!(setup.run("knox.undoLastOperation", Value::Null).await, json!(true));
    for (name, text) in files {
        assert_eq!(setup.file(name).as_deref(), Some(text), "{name}");
    }
    assert_eq!(setup.file("lib/new.ts"), None);
}
