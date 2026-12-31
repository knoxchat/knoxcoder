// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The cards of the calls.

use knox_types::protocol::turn::ProjectRule;
use knox_types::{PermissionMode, Tool, ToolFunction};
use knox_util::i18n::Language;
use serde_json::json;

use super::*;

fn tool(name: &str, title: &str, would: &str, has: &str) -> Tool {
    Tool {
        function: ToolFunction { name: name.into(), ..ToolFunction::default() },
        display_title: title.into(),
        would_like_to: Some(would.into()),
        has_already: Some(has.into()),
        group: "Built-In".into(),
        ..Tool::default()
    }
}

#[gpui::test]
fn a_change_counts_its_lines(cx: &mut TestAppContext) {
    let patch = [
        "*** Begin Patch",
        "*** Update File: i915.rs",
        "@@",
        " pub fn init() {",
        "+    let _ = modeset_self_test();",
        "*** Add File: vlan.rs",
        "+pub const GATE: &str = \"gate\";",
        "+fn vlan_self_test() -> bool {",
        "*** End Patch",
    ];
    let calling = |id: &str, name: &str, args: Value| using(vec![call(id, name, args, ToolStatus::Calling, "")]);
    let mut stage = chat(cx, calling("p", "builtin_apply_patch", json!({ "patch": patch.join("\n") })));
    stage.update(|state| state.chat.is_streaming = true);
    assert_eq!(named(&mut stage, "Label").into_iter().filter(|label| !label.is_empty()).collect::<Vec<_>>(), ["1 additions", "2 additions"]);
    let buttons = named(&mut stage, "Button");
    assert!(buttons.contains(&"i915.rs".into()) && buttons.contains(&"vlan.rs".into()), "{buttons:?}");
    show(&mut stage, calling("e", "builtin_edit_file", json!({ "filepath": "main.rs", "old_string": "old", "new_string": "new" })));
    assert!(named(&mut stage, "Label").contains(&"1 additions, 1 deletions".into()));
    show(&mut stage, calling("c", "builtin_create_new_file", json!({ "filepath": "src/new.rs", "contents": "one\ntwo" })));
    assert!(named(&mut stage, "Label").contains(&"2 additions".into()));
    assert!(stage.shows("src/new.rs") && stage.shows("one\ntwo"));
    // What is being written grows.
    show(&mut stage, calling("c", "builtin_create_new_file", json!({ "filepath": "src/new.rs", "contents": "one\ntwo\nthree" })));
    assert!(stage.shows("one\ntwo\nthree"));
}

#[gpui::test]
fn a_command_asks_when_the_host_says_so(cx: &mut TestAppContext) {
    let mut pending = call("sh", "builtin_run_terminal_command", json!({ "command": "node --check script.js" }), ToolStatus::Generated, "");
    let mut stage = chat(cx, using(vec![pending.clone()]));
    stage.update(|state| {
        state.chat.is_streaming = true;
        state.chat.permission_mode = PermissionMode::FullAuto;
        state.tools.tools = vec![tool("builtin_run_terminal_command", "Terminal", "run the following terminal command:", "ran:")];
    });
    assert!(!stage.shows("Approve"));
    pending.awaiting_approval = true;
    show(&mut stage, using(vec![pending.clone()]));
    let buttons = named(&mut stage, "Button");
    assert!(["Deny", "Always", "Approve"].iter().all(|name| buttons.iter().any(|label| label == name)), "{buttons:?}");
    let title = named(&mut stage, "Group").into_iter().find(|label| label.contains("terminal command")).unwrap();
    assert!(title.to_lowercase().contains("would like to") && !title.to_lowercase().contains("would like to would like to"), "{title}");
    press(&mut stage, "Button", "Approve");
    assert!(!stage.shows("Approve"));
    // Tab reaches the buttons, and Space presses one.
    pending.id = "sh2".into();
    show(&mut stage, using(vec![pending]));
    let is_allowed = |stage: &Stage| stage.state(|state| state.tools.session_allowlist.contains(&"builtin_run_terminal_command".into()));
    for _ in 0..40 {
        if is_allowed(&stage) {
            break;
        }
        // The workbench does this for Tab.
        stage.cx.update(|window, cx| window.focus_next(cx));
        stage.draw();
        if stage.focused().is_some_and(|node| node.label == "Always") {
            stage.press("space");
        }
    }
    assert!(is_allowed(&stage));
}

#[gpui::test]
fn a_question_names_the_rule_of_the_project(cx: &mut TestAppContext) {
    let rule = ProjectRule {
        folder: "file:///w".into(),
        file: "AGENTS.md".into(),
        pattern: "command: *".into(),
        project: "cloned".into(),
        shown: format!("AGENTS.md: always: command: {}", "* ".repeat(60)),
    };
    let mut asking = call("sh", "builtin_run_terminal_command", json!({ "command": "npm test" }), ToolStatus::Generated, "");
    (asking.awaiting_approval, asking.project_rule) = (true, Some(rule.clone()));
    let mut stage = chat(cx, using(vec![asking]));
    assert!(stage.shows("A file of “cloned” wants calls like this to run without a question:") && stage.shows(&rule.shown));
    // The usual answers come first, and all of it is in the chat.
    let width = stage.cx.update(|window, _| window.viewport_size().width);
    let (approve, text, allow) = (place(&mut stage, "Approve"), place(&mut stage, &rule.shown), place(&mut stage, "Allow Rule"));
    assert!(approve.bottom() <= text.top() && text.bottom() <= allow.top() && text.right() <= width, "{approve:?} {text:?} {allow:?}");
    press(&mut stage, "Button", "Keep Asking");
    assert!(!stage.shows("Allow Rule") && stage.shows("Approve"));
    let answers = stage.host.sent("knox/answerProjectRule");
    assert_eq!((answers.len(), &answers[0]["allow"], &answers[0]["rule"]["pattern"]), (1, &json!(false), &json!("command: *")));
}

#[gpui::test]
fn a_subagent_asks_below_the_call_that_started_it(cx: &mut TestAppContext) {
    let task = call("task", "builtin_task", json!({ "profile": "implement", "prompt": "Fix the parser" }), ToolStatus::Calling, "");
    let mut stage = chat(cx, using(vec![task]));
    let child = |id: &str| call(id, "builtin_run_terminal_command", json!({ "command": "rm -r target" }), ToolStatus::Generated, "");
    stage.update(|state| {
        state.chat.is_streaming = true;
        state.chat.child_calls = vec![child("n1"), child("n2")];
    });
    stage.draw();
    assert_eq!(stage.nodes().iter().filter(|node| node.label == "Approve").count(), 2);
    assert!(place(&mut stage, "Approve").top() > place(&mut stage, "Fix the parser").bottom());
    press(&mut stage, "Button", "Deny");
    let answers = stage.host.sent("brain/resolveAutonomousTool");
    assert_eq!((answers.len(), &answers[0]["callId"], &answers[0]["allow"]), (1, &json!("n1"), &json!(false)));
    press(&mut stage, "Button", "Approve");
    assert!(!stage.shows("Approve"));
    // A question is never without a place, also when its call is not known yet.
    show(&mut stage, vec![user("u", "go")]);
    stage.update(|state| state.chat.child_calls = vec![child("n3")]);
    assert!(stage.shows("Approve"));
}

#[gpui::test]
fn a_terminal_shows_the_end_while_it_runs(cx: &mut TestAppContext) {
    let run = |output: &str, status| using(vec![call("term", "builtin_run_terminal_command", json!({ "command": "seq 20" }), status, output)]);
    let mut stage = chat(cx, run("", ToolStatus::Calling));
    stage.update(|state| state.chat.is_streaming = true);
    assert!(stage.shows("seq 20"));
    show(&mut stage, run(&format!("\u{1b}[32mok\u{1b}[0m\n{}", lines("line", 20)), ToolStatus::Calling));
    let output = place(&mut stage, "line 19");
    assert!(!stage.shows("\u{1b}"), "colours are not text");
    let card = stage.nodes().into_iter().find(|node| node.role == "Group" && node.label == "Terminal").unwrap().bounds;
    assert!(card.size.height < px(180.) && output.size.height > px(300.), "{card:?} {output:?}");
    assert!(output.bottom() <= card.bottom(), "its end shows");
    // It folds, and shows what comes when it opens again.
    let fold = stage.nodes().into_iter().rfind(|node| node.label == "Collapse").unwrap();
    stage.click_at(fold.bounds.center());
    assert!(!stage.shows("line 19"));
    show(&mut stage, run(&lines("line", 21), ToolStatus::Calling));
    let fold = stage.nodes().into_iter().rfind(|node| node.label == "Expand").unwrap();
    stage.click_at(fold.bounds.center());
    assert!(stage.shows("line 20"));
    press(&mut stage, "Button", "Copy output");
    assert_eq!(*stage.host.copied.lock().unwrap(), [lines("line", 21)]);
    press(&mut stage, "Button", "Stop");
    assert_eq!(stage.host.sent("tools/cancel")[0]["toolCallId"], "term");
    assert_eq!(stage.state(|state| state.chat.history.tool("term").map(|call| call.status)), Some(ToolStatus::Canceled));
}

#[gpui::test]
fn each_kind_of_tool_has_its_card(cx: &mut TestAppContext) {
    let done = |name: &str, args: Value, output: &str| using(vec![call("t", name, args, ToolStatus::Done, output)]);
    let mut stage = chat(cx, done("builtin_build", json!({ "action": "test" }), "Compiling foo\nFinished test"));
    assert!(stage.shows("cargo test") && stage.shows("Compiling foo"));

    show(&mut stage, done("builtin_exact_search", json!({ "query": "hit" }), "src/a.ts\n10:const hit = 1;\n11-const skip = 2;"));
    assert!(stage.shows("hit") && stage.shows("const hit = 1;") && stage.shows("const skip = 2;"));
    show(&mut stage, done("builtin_exact_search", json!({ "query": "\u{1b}[31mfoo\u{1b}[0m" }), "No matches found"));
    assert!(stage.shows("foo") && stage.shows("No matches found") && !stage.shows("\u{1b}"));

    show(&mut stage, done("builtin_view_repo_map", json!({}), "src/main.ts\nsrc/lib.rs"));
    assert!(stage.shows("main.ts") && stage.shows("lib.rs"));

    let mut folder = call("t", "builtin_view_subdirectory", json!({ "directory_path": "src" }), ToolStatus::Done, "src/\n├── a.rs\n└── b/\n    └── c.rs");
    folder.output_items[0].name = Some("Structure".into());
    show(&mut stage, using(vec![folder.clone()]));
    assert!(stage.shows("a.rs") && stage.shows("c.rs"));
    folder.parsed_args.insert("directory_path".into(), "crates/parser".into());
    show(&mut stage, using(vec![folder]));
    // Its first letters alone say nothing.
    for (width, shows_path) in [(320., false), (900., true)] {
        stage.resize(width, 700.);
        assert_eq!(stage.nodes().iter().any(|node| node.label == "crates/parser"), shows_path, "{width}");
        assert!(stage.shows("parser"));
    }

    show(&mut stage, done("builtin_create_new_file", json!({ "filepath": "src/new.ts", "contents": "export const x = 1;" }), ""));
    assert!(named(&mut stage, "Button").iter().filter(|label| *label == "src/new.ts").count() == 2);

    show(&mut stage, done("builtin_task", json!({ "profile": "explore", "prompt": "Find the auth entrypoint" }), "auth.rs:12"));
    assert!(stage.shows("explore — Find the auth entrypoint") && stage.shows("auth.rs:12"));
    let live =
        call("t", "builtin_task", json!({ "profile": "explore", "prompt": "Find" }), ToolStatus::Calling, "child: started\nchild: step 1: builtin_read_file");
    show(&mut stage, using(vec![live]));
    assert_eq!(named(&mut stage, "Status"), ["child: step 1: builtin_read_file"]);
}

#[gpui::test]
fn the_title_says_what_becomes_of_a_call(cx: &mut TestAppContext) {
    let titles = |stage: &mut Stage| named(stage, "Group").into_iter().next().unwrap();
    let listing = |status: ToolStatus| {
        let mut listing = call("dir", "ls", json!({ "directory_path": "src" }), status, "");
        listing.parsed_args.insert("dir".into(), json!("src"));
        using(vec![listing])
    };
    let mut stage = chat(cx, listing(ToolStatus::Canceled));
    stage.update(|state| {
        let mut view = tool("builtin_view_subdirectory", "View Subdirectory", "View directory structure for \"{{{ directory_path }}}\"", "Viewed it");
        view.is_currently = Some("Getting directory structure for \"{{{ directory_path }}}\"".into());
        state.tools.tools = vec![view];
    });
    // The words of the catalog are read when the card is made.
    stage.view.update(stage.cx, |view, _| view.transcript.forget_look());
    stage.draw();
    for (status, words) in [
        (ToolStatus::Canceled, "Canceled: view directory structure for \"src\""),
        (ToolStatus::Generating, "Knox is preparing to view directory structure for \"src\""),
        (ToolStatus::Generated, "Knox would like to view directory structure for \"src\""),
        (ToolStatus::Calling, "Getting directory structure for \"src\""),
        (ToolStatus::Done, "Viewed it"),
        (ToolStatus::Errored, "Failed: view directory structure for \"src\""),
    ] {
        show(&mut stage, listing(status));
        let title = titles(&mut stage);
        assert!(title.contains(words), "{status:?}: {title}");
    }
    show(&mut stage, using(vec![call("empty", "", json!({}), ToolStatus::Errored, "Tool call \"\" failed")]));
    assert!(titles(&mut stage).contains("Agent Tool Usage"));
    assert_eq!(named(&mut stage, "Alert").len(), 1);
    assert!(stage.shows("Tool call \"\" failed"));
}

#[gpui::test]
fn a_long_read_opens_with_the_keyboard(cx: &mut TestAppContext) {
    let read = call("r", "builtin_read_file", json!({ "filepath": "a.ts" }), ToolStatus::Done, &lines("row", 40));
    let edit = call("e", "builtin_edit_file", json!({ "filepath": "a.ts", "old_string": "x", "new_string": "y\nz" }), ToolStatus::Done, "");
    let plan = call("p", "builtin_plan", json!({}), ToolStatus::Done, "ok");
    let mut stage = chat(cx, using(vec![read, edit, plan]));
    let count = |stage: &mut Stage| named(stage, "Button").iter().filter(|label| *label == "a.ts").count();
    assert_eq!(count(&mut stage), 1, "the read is closed, the edit is open");
    let head = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("Read File")).unwrap().bounds;
    // A click opens it and gives it the keyboard.
    stage.click_at(head.origin + point(px(60.), px(12.)));
    assert_eq!(count(&mut stage), 2);
    stage.press("enter");
    assert_eq!(count(&mut stage), 1);
    stage.press("space");
    assert_eq!(count(&mut stage), 2);
    // Down goes to the next card, Up back.
    stage.press("down enter");
    assert_eq!(count(&mut stage), 1);
    assert_eq!(stage.state(|state| state.chat.history.tool("e").unwrap().collapsed), Some(true));
    stage.press("down down up up enter");
    assert_eq!(count(&mut stage), 0);
}

#[gpui::test]
fn the_arguments_open(cx: &mut TestAppContext) {
    let mut stage = chat(cx, using(vec![call("g", "github_search", json!({ "query": "last line" }), ToolStatus::Done, "three issues")]));
    assert!(!stage.shows("last line"));
    press(&mut stage, "Button", "Show parameters");
    assert!(stage.shows("last line"));
    press(&mut stage, "Button", "Hide parameters");
    assert!(!stage.shows("last line"));
}

/// In a narrow chat a title loses its end or goes to the next line, but it does not become pieces of words.
#[gpui::test]
fn titles_stay_readable_in_a_narrow_chat(cx: &mut TestAppContext) {
    let search = |status| call("s", "github_search_issues", json!({ "query": "parser" }), status, "42 issues in the list");
    let edit = call("e", "builtin_read_file", json!({ "filepath": "src/a/long/path/to/some/folder/fit.rs" }), ToolStatus::Done, "one\ntwo");
    let mut stage = chat(cx, using(vec![search(ToolStatus::Done)]));
    let width = |stage: &mut Stage, name: &'static str| stage.cx.debug_bounds(name).map(|bounds| f32::from(bounds.size.width));
    stage.resize(900., 700.);
    let whole = ["tool-words", "tool-name", "tool-result"].map(|name| width(&mut stage, name).unwrap());
    for language in [Language::English, Language::Chinese] {
        stage.update(|state| state.language = language);
        for size in [280., 320., 360., 400.] {
            stage.resize(size, 700.);
            for status in [ToolStatus::Done, ToolStatus::Canceled, ToolStatus::Errored] {
                show(&mut stage, using(vec![search(status)]));
                let parts = ["tool-words", "tool-name", "tool-result"].map(|name| stage.cx.debug_bounds(name).unwrap());
                let shown = parts.map(|part| f32::from(part.size.width));
                // What is beside the title takes 130 px. The name has the whole line, and is cut only if it is longer.
                assert!(shown[1] >= whole[1].min(size - 130.) - 0.01 && shown[2] >= whole[2] - 0.01, "{language:?} {size} {status:?}: {shown:?} of {whole:?}");
                for (index, part) in parts.iter().enumerate() {
                    assert!(f32::from(part.right()) <= size, "{language:?} {size} {status:?}");
                    assert!(parts[index + 1..].iter().all(|other| !part.intersects(other)), "{language:?} {size} {status:?}: {parts:?}");
                }
            }
        }
    }
    // The folder gets shorter, not the name of the file.
    stage.resize(900., 700.);
    show(&mut stage, using(vec![edit]));
    let title = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("fit.rs")).unwrap();
    if stage.cx.debug_bounds("path-name").is_none() {
        stage.click_at(title.bounds.center());
        stage.draw();
    }
    let name = width(&mut stage, "path-name").unwrap();
    for size in [280., 320., 360., 400.] {
        stage.resize(size, 700.);
        // Edges are drawn on whole pixels, which moves them by up to a half.
        let shown = width(&mut stage, "path-name").unwrap();
        assert!((shown - name).abs() <= 0.5, "{size}: {shown} of {name}");
    }
}
