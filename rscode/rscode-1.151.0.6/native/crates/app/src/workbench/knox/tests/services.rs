// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the agent asks of the window: problems, terminals, edits of several files, comparisons and breakpoints.

use std::sync::Mutex;

use gpui::{TestAppContext, VisualTestContext};
use knox_host::editor::{Breakpoint, FinishedCommand, ShowDiff, ShowDocument};
use knox_types::{Location, Position};

use super::*;
use crate::terminal::shell_integration::{Command, ShellEvent};

type Heard<T> = Arc<Mutex<Vec<T>>>;

fn uri_json(uri: &str) -> Value {
    crate::uri::Uri::parse(uri).unwrap().to_json()
}

fn text(fixture: &Fixture, cx: &mut VisualTestContext, uri: &str) -> String {
    let uri = uri.to_owned();
    fixture.ask(cx, |editor| async move { editor.document_text(&uri).await }).unwrap()
}

#[gpui::test]
fn problems_come_with_who_found_them(cx: &mut TestAppContext) {
    let (fixture, cx) = open("diagnostics", cx);
    let uri = fixture.file("a b.ts", "let x\n");
    let heard: Heard<Vec<String>> = Heard::default();
    let hear = heard.clone();
    fixture.editor.on_did_change_problems(Arc::new(move |uris| hear.lock().unwrap().push(uris)));
    let marker = |code: Value| json!({ "severity": 8, "message": "wrong", "source": "ts", "code": code, "startLineNumber": 1, "startColumn": 5, "endLineNumber": 1, "endColumn": 6 });
    let markers = json!([[uri_json(&uri), [marker(json!("2304")), marker(json!({ "value": 7, "target": uri_json("https://example.com") })), marker(Value::Null)]]]);
    fixture.workbench.update(cx, |workbench, cx| workbench.change_many_markers("ts", &markers, cx));
    cx.run_until_parked();
    let of = uri.clone();
    let found = fixture.ask(cx, |editor| async move { editor.diagnostics(&of).await });
    let mut codes: Vec<_> = found.iter().map(|found| (found.source.as_deref(), found.code.as_deref())).collect();
    codes.sort();
    assert_eq!(codes, [(Some("ts"), None), (Some("ts"), Some("2304")), (Some("ts"), Some("7"))]);
    assert_eq!(found[0].problem.range.start, Position { line: 0, character: 4 });
    assert_eq!(*heard.lock().unwrap(), [vec![uri]]);
}

#[gpui::test]
fn commands_of_the_user_are_heard_and_those_of_knox_are_not(cx: &mut TestAppContext) {
    let (fixture, cx) = open("commands", cx);
    let heard: Heard<FinishedCommand> = Heard::default();
    let hear = heard.clone();
    fixture.editor.on_did_run_command(Arc::new(move |finished| hear.lock().unwrap().push(finished)));
    let run = |cx: &mut VisualTestContext, terminal: u32| {
        let command = Command { command_line: "make".into(), exit_code: Some(2), ..Command::default() };
        let shell_events = vec![ShellEvent::CommandExecuted(command.clone()), ShellEvent::ExecutionData("err".into()), ShellEvent::ExecutionData("or".into()), ShellEvent::CommandFinished(command)];
        fixture.workbench.update(cx, |workbench, _| workbench.terminal_output_to_host(terminal, crate::terminal::Processed { text: String::new(), shell_events, input_changed: false, render_hold_released: false }));
    };
    // Terminals without a shell: the test writes what theirs would.
    let open = |cx: &mut VisualTestContext| {
        fixture.workbench.update_in(cx, |workbench, window, cx| {
            let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: fixture.dir.clone(), ..Default::default() };
            workbench.add_terminal(launch, None, window, cx)
        })
    };
    let (users, own) = (open(cx), open(cx));
    fixture.workbench.update(cx, |workbench, _| workbench.knox.reports.own_terminals.lock().unwrap().insert(own));
    run(cx, own);
    assert!(heard.lock().unwrap().is_empty());
    run(cx, users);
    let heard = heard.lock().unwrap();
    let [FinishedCommand { command, output, exit_code }] = &heard[..] else { panic!("{} commands", heard.len()) };
    assert_eq!((command.as_str(), output.as_str(), *exit_code), ("make", "error", Some(2)));
}

#[gpui::test]
fn an_edit_of_several_files_is_saved_and_one_step_back(cx: &mut TestAppContext) {
    let (fixture, cx) = open("rename", cx);
    let (a, b) = (fixture.file("a.ts", "let old = 1;\n"), fixture.file("b.ts", "use(old);\n"));
    let request = ShowDocument { uri: a.clone(), preview: Some(false), ..ShowDocument::default() };
    fixture.ask(cx, |editor| async move { editor.show_document(request).await });
    let edit = |uri: &str, column: u32, version: Value| json!({ "resource": uri_json(uri), "versionId": version, "textEdit": { "text": "new", "range": { "startLineNumber": 1, "startColumn": column, "endLineNumber": 1, "endColumn": column + 3 } } });
    let both = json!({ "edits": [edit(&a, 5, json!(1)), edit(&b, 5, Value::Null)] });
    assert!(fixture.ask(cx, |editor| async move { editor.apply_workspace_edit(both).await }));
    let on_disk = |name: &str| std::fs::read_to_string(fixture.dir.join(name)).unwrap();
    assert_eq!((on_disk("a.ts"), on_disk("b.ts")), ("let new = 1;\n".into(), "use(new);\n".into()));

    let late = json!({ "edits": [edit(&a, 5, json!(1))] });
    assert!(!fixture.ask(cx, |editor| async move { editor.apply_workspace_edit(late).await }), "a.ts has another version now");
    assert_eq!(on_disk("a.ts"), "let new = 1;\n");

    fixture.run(cx, "undo");
    cx.run_until_parked();
    // It asks whether to undo all files.
    fixture.workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
    cx.run_until_parked();
    assert_eq!((text(&fixture, cx, &a), text(&fixture, cx, &b)), ("let old = 1;\n".into(), "use(old);\n".into()));
}

#[gpui::test]
fn a_comparison_closes_and_its_file_stays(cx: &mut TestAppContext) {
    let (fixture, cx) = open("comparison", cx);
    let (file, copy) = (fixture.file("a b.txt", "one\n"), fixture.file("copy of a.txt", "two\n"));
    let request = ShowDocument { uri: file.clone(), preview: Some(false), ..ShowDocument::default() };
    fixture.ask(cx, |editor| async move { editor.show_document(request).await });
    let (diff, modified) = (ShowDiff { left: file.clone(), right: copy.clone(), title: "Original ↔ Proposed".into() }, copy.clone());
    fixture.ask(cx, |editor| async move { editor.show_diff(diff).await });
    let comparisons = |cx: &mut VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| workbench.editors.diffs.len());
    assert_eq!(comparisons(cx), 1);
    fixture.ask(cx, |editor| async move { editor.close_comparison("file:///elsewhere").await?; editor.close_comparison(&modified).await });
    assert_eq!(comparisons(cx), 0);
    let shown = fixture.ask(cx, |editor| async move { editor.visible_documents().await });
    assert_eq!(shown, [file]);
}

#[gpui::test]
fn breakpoints_keep_their_conditions(cx: &mut TestAppContext) {
    let (fixture, cx) = open("conditions", cx);
    let uri = fixture.file("a b.ts", "one\ntwo\n");
    let wanted = Breakpoint { location: Some(Location { filepath: uri, position: Position { line: 1, character: 0 } }), enabled: true, condition: Some("x > 1".into()), hit_condition: Some("3".into()), log_message: Some("at {x}".into()), ..Default::default() };
    let (new, nowhere) = (wanted.clone(), Breakpoint::default());
    fixture.ask(cx, |editor| async move { editor.add_breakpoints(vec![nowhere, new]).await });
    let mut there = fixture.ask(cx, |editor| async move { editor.breakpoints().await });
    assert!(there.iter().all(|breakpoint| !std::mem::take(&mut breakpoint.id.clone()).is_empty()));
    there.iter_mut().for_each(|breakpoint| breakpoint.id.clear());
    assert_eq!(there, [wanted]);
}
