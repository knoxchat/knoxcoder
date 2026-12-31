// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `eval/systemsTasks.test.ts`: C, kernels, git and long commands. 2.x answered for the programs; here git, make and gcc run.

use crate::has;
use knox_config::tool_names::*;
use knox_core::testing::says;
use knox_eval::commands::{Answer, exit};
use knox_eval::harness::{Agent, Files, Model, Outcome, Task, commit, files, step};
use knox_llm::testing::Reply;
use knox_shell::build::diagnostics::parse_build_output;
use knox_tools::testing::git_in;
use knox_types::protocol::events::StoppedReason;
use serde_json::{Value, json};
use std::fs;

const FOO_BUG: &str = "int main(void) {\n  bar();\n  return 0;\n}\n";
const FOO_FIXED: &str = "int bar(void);\n\nint main(void) {\n  bar();\n  return 0;\n}\n";
const FOO_MAKEFILE: &str = "all:\n\t$(CC) -Werror=implicit-function-declaration -c src/foo.c -o src/foo.o\n";
const FOO_ERROR: &str = "src/foo.c:2:3: error: implicit declaration of function 'bar'\nmake: *** [src/foo.o] Error 1";
const FILEMAP: (&str, &str) = ("mm/filemap.c", "copy_to_user();\n");

/// The compiler of which the tasks know the messages.
fn has_gcc() -> bool {
    let is_gnu =
        std::process::Command::new("cc").arg("--version").output().is_ok_and(|output| String::from_utf8_lossy(&output.stdout).contains("Free Software"));
    if !is_gnu {
        println!("skipped: cc is not gcc here");
    }
    is_gnu && has("make", "--version")
}

/// A task with one call and an answer.
async fn call<const N: usize>(prompt: &str, workspace: [(&str, &str); N], tool: &str, args: Value) -> Outcome {
    let outcome = Task::scripted(prompt, files(workspace), [step([(tool, args)]), says("Done.")]).run().await;
    assert_eq!((outcome.stopped, outcome.names()), (StoppedReason::Completed, vec![tool]), "{}", outcome.summary);
    outcome
}

/// What the model got for its last call.
fn told(outcome: &Outcome) -> &str {
    let messages = outcome.requests.last().unwrap()["messages"].as_array().unwrap();
    messages.iter().rev().find(|message| message["role"] == "tool").unwrap()["content"].as_str().unwrap()
}

#[tokio::test]
async fn a_glob_finds_files_in_folders() {
    let workspace = [("Makefile", "all:\n"), ("arch/x86/foo.c", "void foo(void) {}\n")];
    let outcome = call("Find the C sources.", workspace, GLOB, json!({ "pattern": "**/*.c" })).await;
    assert!(outcome.calls[0].ok && outcome.calls[0].output.contains("arch/x86/foo.c"));
    assert!(told(&outcome).contains("arch/x86/foo.c") && !told(&outcome).contains("Makefile"));
}

#[tokio::test]
async fn a_glob_leaves_out_what_git_ignores() {
    let workspace = [
        (".gitignore", "generated/\n*.ko\nvmlinux\n"),
        ("Makefile", "all:\n"),
        ("mm/filemap.c", "void filemap(void) {}\n"),
        ("generated/foo.c", "void generated(void) {}\n"),
        ("mm/filemap.ko", "ELF\n"),
        ("vmlinux", "ELF\n"),
    ];
    let outcome = call("Find C sources.", workspace, GLOB, json!({ "pattern": "**/*.c" })).await;
    let found = &outcome.calls[0].output;
    assert!(found.contains("mm/filemap.c") && !found.contains("generated/foo.c"), "{found}");
}

#[tokio::test]
async fn a_search_names_the_file_and_the_line() {
    let workspace = [("kernel/fork.c", "pid_t copy_process(void) { return 0; }\n")];
    let outcome = call("Search for copy_process.", workspace, EXACT_SEARCH, json!({ "query": "copy_process" })).await;
    assert!(outcome.calls[0].ok && told(&outcome).contains("kernel/fork.c") && told(&outcome).contains("pid_t copy_process"), "{}", told(&outcome));
}

#[tokio::test]
async fn a_folder_is_listed_with_what_is_in_its_folders() {
    let args = json!({ "directory_path": "arch", "depth": 3 });
    let outcome = call("Show arch.", [("arch/x86/foo.c", "void foo(void) {}\n")], VIEW_SUBDIRECTORY, args).await;
    assert!(outcome.calls[0].ok && told(&outcome).contains("foo.c"), "{}", told(&outcome));
}

#[tokio::test]
async fn a_compiler_error_is_fixed_and_built_again() {
    if !has_gcc() {
        return;
    }
    let build = || step([(BUILD, json!({ "target": "all" }))]);
    let edit = step([(EDIT_FILE, json!({ "filepath": "src/foo.c", "old_string": "int main(void) {", "new_string": "int bar(void);\n\nint main(void) {" }))]);
    let workspace = files([("src/foo.c", FOO_BUG), ("Makefile", FOO_MAKEFILE)]);
    let script = [build(), edit, build(), says("Declared bar(); make is clean.")];
    let outcome = Task::scripted("Fix the implicit declaration so make succeeds.", workspace, script).run().await;
    assert_eq!((outcome.stopped, outcome.names()), (StoppedReason::Completed, vec![BUILD, EDIT_FILE, BUILD]));
    let [failed, _, passed] = &outcome.calls[..] else { panic!("three calls") };
    assert!(re!("Exit: 2").is_match(&failed.output) && failed.output.contains("implicit declaration") && failed.output.contains("Build diagnostics"));
    assert_eq!(parse_build_output(&failed.output).errors().next().unwrap().file.as_deref(), Some("src/foo.c"));
    assert!(passed.output.contains("Exit: 0") && passed.output.contains("clean"), "{}", passed.output);
    assert_eq!(outcome.file("src/foo.c"), FOO_FIXED);
}

#[tokio::test]
async fn an_edit_is_built_at_once() {
    if !has_gcc() {
        return;
    }
    let edit = |text: &str| step([(EDIT_FILE, json!({ "filepath": "src/foo.c", "old_string": "int main(void) {", "new_string": text }))]);
    let workspace = || files([("src/foo.c", FOO_BUG), ("Makefile", FOO_MAKEFILE)]);
    let task =
        |script| Task::scripted("Fix foo.c so it compiles.", workspace(), script).with_config("agent:\n  verify:\n    mode: command\n    command: make\n");
    let outcome = task([edit("int bar(void);\n\nint main(void) {"), says("Edit landed; auto-build is clean.")]).run().await;
    assert_eq!((outcome.file("src/foo.c"), outcome.names()), (FOO_FIXED, vec![EDIT_FILE]));
    let output = &outcome.calls[0].output;
    assert!(output.contains("Exit: 0") && output.contains("Build diagnostics") && output.contains("clean"), "{output}");

    // One that does not help is told as well, and the model has to go on.
    let outcome = task([edit("int  main(void) {"), says("Done.")]).run().await;
    assert!(outcome.calls[0].output.contains("implicit declaration"), "{}", outcome.calls[0].output);
    assert_ne!(outcome.stopped, StoppedReason::Completed);
}

/// An agent in a repository with a commit of these files.
async fn in_repository<const N: usize>(prompt: &str, workspace: [(&str, &str); N], script: Vec<Reply>) -> Agent {
    Agent::open(Task { git: true, ..Task::new(prompt, files(workspace), Model::Script(script)) }).await
}

#[tokio::test]
async fn the_state_of_git_is_that_of_the_folder() {
    let script = vec![step([(GIT_STATUS, json!({}))]), says("kernel/fork.c is modified.")];
    let agent = in_repository("What is dirty?", [("kernel/fork.c", "void copy_process(void) {}\n")], script).await;
    fs::write(agent.folder().join("kernel/fork.c"), "int copy_process(void) {}\n").unwrap();
    let outcome = agent.run().await;
    let output = &outcome.calls[0].output;
    assert!(outcome.calls[0].ok && output.contains("## main") && output.contains("M kernel/fork.c"), "{output}");
}

#[tokio::test]
async fn a_tool_that_is_searched_for_can_be_used() {
    let script = vec![
        step([(TOOL_SEARCH, json!({ "names": [GIT_BLAME] }))]),
        step([(GIT_BLAME, json!({ "filepath": "kernel/fork.c" }))]),
        says("knox wrote copy_process."),
    ];
    let outcome = in_repository("Who touched fork.c?", [("kernel/fork.c", "void copy_process(void) {}\n")], script).await.run().await;
    assert_eq!((outcome.stopped, outcome.names()), (StoppedReason::Completed, vec![TOOL_SEARCH, GIT_BLAME]));
    assert!(outcome.calls[1].ok && outcome.calls[1].output.contains("knox"), "{}", outcome.calls[1].output);
    let offers = |request: usize| outcome.requests[request]["tools"].as_array().unwrap().iter().any(|tool| tool["function"]["name"] == GIT_BLAME);
    assert_eq!((offers(0), offers(1)), (false, true));
}

/// K-064.
#[tokio::test]
async fn a_tool_that_was_not_loaded_runs_all_the_same() {
    let script = vec![step([(GIT_BLAME, json!({ "filepath": "a.c" }))]), says("knox wrote a.c.")];
    let outcome = in_repository("Who touched a.c?", [("a.c", "int a;\n")], script).await.run().await;
    assert_eq!((outcome.stopped, outcome.names()), (StoppedReason::Completed, vec![GIT_BLAME]));
    assert!(outcome.calls[0].ok && outcome.calls[0].output.contains("knox"), "{}", outcome.calls[0].output);
}

#[tokio::test]
async fn a_line_has_its_author() {
    let script = vec![step([(GIT_BLAME, json!({ "filepath": "mm/filemap.c", "start_line": 1, "end_line": 1 }))]), says("knox last touched that line.")];
    let outcome = in_repository("Who touched copy_to_user?", [("mm/filemap.c", "copy_to_user();\nother();\n")], script).await.run().await;
    let output = &outcome.calls[0].output;
    assert!(outcome.calls[0].ok && output.contains("copy_to_user") && output.contains("knox") && !output.contains("other"), "{output}");
}

#[tokio::test]
async fn a_text_leads_to_the_commit_that_brought_it() {
    let script = vec![step([(GIT_LOG, json!({ "search": "copy_to_user" }))]), says("Found it.")];
    let agent = in_repository("Who introduced copy_to_user?", [("mm/filemap.c", "int first;\n")], script).await;
    fs::write(agent.folder().join("mm/filemap.c"), "copy_to_user();\n").unwrap();
    let id = commit(agent.folder(), "mm: add copy_to_user");
    fs::write(agent.folder().join("mm/other.c"), "int other;\n").unwrap();
    commit(agent.folder(), "mm: other");
    let outcome = agent.run().await;
    let output = &outcome.calls[0].output;
    assert!(outcome.calls[0].ok && output.contains(&id) && output.contains("mm: add copy_to_user") && !output.contains("mm: other"), "{output}");
}

#[tokio::test]
async fn a_bisect_says_how_much_is_left() {
    let script = vec![step([(GIT_BISECT, json!({ "action": "start", "bad": "HEAD", "good": "v6.1" }))]), says("Bisecting.")];
    let agent = in_repository("Start a bisect.", [FILEMAP], script).await;
    git_in(agent.folder(), &["tag", "v6.1"]);
    for number in 0..7 {
        fs::write(agent.folder().join("mm/filemap.c"), format!("copy_to_user({number});\n")).unwrap();
        commit(agent.folder(), &format!("mm: {number}"));
    }
    let outcome = agent.run().await;
    let output = &outcome.calls[0].output;
    assert!(outcome.calls[0].ok && re!("3 revision").is_match(output), "{output}");
}

#[tokio::test]
async fn two_searches_run_in_one_step() {
    let both = step([(GLOB, json!({ "pattern": "**/*.c" })), (EXACT_SEARCH, json!({ "query": "copy_to_user", "path": "mm/" }))]);
    let workspace = files([FILEMAP, ("fs/read_write.c", "vfs_read();\n")]);
    let outcome = Task::scripted("Find copy_to_user and list C files.", workspace, [both, says("Found it in mm/filemap.c.")]).run().await;
    assert_eq!((outcome.stopped, outcome.names(), outcome.steps), (StoppedReason::Completed, vec![GLOB, EXACT_SEARCH], 1));
    let [glob, search] = &outcome.calls[..] else { panic!("two calls") };
    assert!(glob.ok && search.ok && glob.output.contains("filemap.c"));
    assert!(search.output.contains("copy_to_user") && !search.output.contains("vfs_read"), "{}", search.output);
}

/// The job that the last message of a request names.
fn job_in(request: &Value) -> String {
    let text = request["messages"].to_string();
    re!(r"Job: ((?:sh|pty)_[a-z0-9_]+)").captures(&text).expect("a job")[1].to_string()
}

/// HL-05.
#[tokio::test]
async fn a_long_command_is_waited_for() {
    let three_seconds = if cfg!(windows) { "ping -n 4 127.0.0.1 >nul" } else { "sleep 3" };
    let answers = |before: usize, request: &Value| match before {
        0 => step([(RUN_TERMINAL_COMMAND, json!({ "command": "sleep 180", "background": true }))]),
        1 => step([(AWAIT_SHELL, json!({ "job_id": job_in(request), "timeout_ms": 600_000 }))]),
        _ => says("The long job finished successfully."),
    };
    let outcome = Task::new("Wait for the background make.", files([("Makefile", "all:\n")]), Model::Answers(Box::new(answers)))
        .with_commands(move |command, _| Some(Answer::Run(if command == "sleep 180" { three_seconds } else { "exit 1" }.into())))
        .run()
        .await;
    assert_eq!((outcome.stopped, outcome.names()), (StoppedReason::Completed, vec![RUN_TERMINAL_COMMAND, AWAIT_SHELL]));
    let [started, ended] = &outcome.calls[..] else { panic!("two calls") };
    assert!(started.output.contains("Status: running") && started.output.contains("Command: sleep 180"), "{}", started.output);
    assert!(ended.output.contains("Exit: 0") && re!(r"Duration: [2-9]\d{3}ms").is_match(&ended.output), "{}", ended.output);
    assert!(outcome.calls.iter().all(|call| call.ok && call.error.is_none()));
}

#[tokio::test]
async fn a_function_is_found_fixed_and_built() {
    if !has_gcc() {
        return;
    }
    const BUG: &str = "asmlinkage void copy_process(void) { missing_helper(); }\n";
    let fixed = format!("void missing_helper(void);\n{BUG}");
    let edit = json!({ "filepath": "kernel/fork.c", "old_string": BUG.trim(), "new_string": fixed.trim() });
    let script = [
        step([(EXACT_SEARCH, json!({ "query": "copy_process" }))]),
        step([(EDIT_FILE, edit)]),
        // Make goes to the background unless the model wants to wait for it.
        step([(RUN_TERMINAL_COMMAND, json!({ "command": "make", "block_until_ms": 60_000 }))]),
        says("Declared missing_helper; kbuild is clean."),
    ];
    let makefile = "kernel/fork.o: kernel/fork.c\n\t$(CC) -Werror=implicit-function-declaration -Dasmlinkage= -c $< -o $@\n";
    let workspace = files([("Makefile", makefile), ("kernel/fork.c", BUG)]);
    let agent = Agent::open(Task::scripted("Find copy_process and fix the implicit helper so make succeeds.", workspace, script)).await;
    let outcome = agent.run().await;
    assert_eq!(outcome.stopped, StoppedReason::Completed);
    assert!(outcome.calls[0].output.contains("copy_process") && outcome.calls[0].output.contains("kernel/fork.c"));
    assert_eq!(outcome.file("kernel/fork.c"), fixed);
    assert!(outcome.calls[2].output.contains("Exit: 0"), "{}", outcome.calls[2].output);
    assert!(agent.folder().join("kernel/fork.o").exists());
}

#[tokio::test]
async fn a_search_stays_in_its_folder_and_kind_of_file() {
    const LINE: &str = "copy_to_user(dst, src, n);\n";
    let workspace = [("mm/filemap.c", LINE), ("fs/read_write.c", LINE), ("mm/filemap.h", LINE), ("mm/filemap.md", LINE)];
    let args = json!({ "query": "copy_to_user", "path": "mm", "fileType": "c" });
    let outcome = call("Search copy_to_user in mm.", workspace, EXACT_SEARCH, args).await;
    let output = &outcome.calls[0].output;
    assert!(output.contains("mm/filemap.c") && !output.contains("fs/read_write.c") && !output.contains("filemap.md"), "{output}");
}

#[tokio::test]
async fn a_cut_search_says_how_to_see_the_rest() {
    let workspace: Files = (0..20).map(|number| (format!("mm/f{number}.c"), "copy_to_user();\n".into())).collect();
    let script = [step([(EXACT_SEARCH, json!({ "query": "copy_to_user", "maxResults": 5 }))]), says("Need a narrower path.")];
    let outcome = Task::scripted("Search copy_to_user.", workspace, script).run().await;
    assert!(re!(r"truncated; pass maxResults/path/fileType").is_match(&outcome.calls[0].output), "{}", outcome.calls[0].output);
}

/// HL-28.
#[tokio::test]
async fn the_model_knows_how_a_kernel_is_built() {
    let workspace = [
        ("Kconfig", "config MMU\n"),
        ("Makefile", "all:\n"),
        ("arch/x86/Makefile", "obj-y\n"),
        ("mm/filemap.c", "void filemap(void) {}\n"),
        (".config", "CONFIG_X86_64=y\n"),
    ];
    let outcome = Task::scripted("How is it built?", files(workspace), [says("With make.")]).run().await;
    let prompt = outcome.requests[0]["messages"].to_string();
    for part in ["Codebase Card", "make ARCH=x86_64", "arch/", "mm/"] {
        assert!(prompt.contains(part), "{part}: {prompt}");
    }
}

/// HL-34.
#[tokio::test]
async fn a_symbol_is_read_without_the_whole_config() {
    let workspace = [("Kconfig", "config X86_64\n"), (".config", "CONFIG_X86_64=y\n# CONFIG_MMU is not set\n"), ("scripts/config", "#!/bin/sh\n")];
    let outcome = call("What is CONFIG_X86_64?", workspace, KCONFIG, json!({ "op": "get", "symbol": "X86_64" })).await;
    let output = &outcome.calls[0].output;
    assert!(outcome.calls[0].ok && output.contains("CONFIG_X86_64=y") && output.contains("scripts/config") && !output.contains("CONFIG_MMU"), "{output}");
}

#[tokio::test]
async fn a_symbol_is_searched_where_symbols_are_defined() {
    let workspace = [("lib/Kconfig.debug", "config PRINTK\n\tbool \"Printk\"\n"), ("mm/filemap.c", "printk(\"oops\\n\");\n")];
    let outcome = call("Where is PRINTK defined?", workspace, KCONFIG, json!({ "op": "search", "symbol": "CONFIG_PRINTK" })).await;
    let output = &outcome.calls[0].output;
    assert!(output.contains("lib/Kconfig.debug") && !output.contains("mm/filemap.c"), "{output}");
}

#[tokio::test]
async fn a_file_has_its_maintainers() {
    let maintainers =
        "MEMORY MANAGEMENT\nM:\tAndrew Morton <akpm@example.org>\nL:\tlinux-mm@example.org\nS:\tMaintained\nF:\tmm/\n\nTHE REST\nM:\tNobody\nF:\t*\n";
    let workspace = [("MAINTAINERS", maintainers), ("mm/filemap.c", "void copy_to_user(void) {}\n"), ("scripts/get_maintainer.pl", "#!/usr/bin/perl\n")];
    let outcome = call("Who owns mm/filemap.c?", workspace, MAINTAINERS, json!({ "op": "lookup", "path": "mm/filemap.c" })).await;
    let output = &outcome.calls[0].output;
    assert!(outcome.calls[0].ok && ["MEMORY MANAGEMENT", "Andrew Morton", "get_maintainer.pl"].iter().all(|part| output.contains(part)), "{output}");
    assert!(!output.contains("THE REST"), "{output}");
}

const PANIC: &str = "Kernel panic - not syncing: Fatal exception\nRIP: 0010:copy_to_user+0x10/0x20\nCall Trace:\n do_fault+0x1c/0x40 mm/filemap.c:42";

/// HL-32.
#[tokio::test]
async fn a_guest_that_panics_is_no_success() {
    let answers = |before: usize, request: &Value| match before {
        0 => step([(QEMU, json!({ "action": "start", "kernel": "bzImage" }))]),
        1 => step([(QEMU, json!({ "action": "status", "job_id": job_in(request) }))]),
        _ => says("Guest panicked in copy_to_user."),
    };
    let outcome = Task::new("Boot the kernel.", files([("bzImage", "stub\n")]), Model::Answers(Box::new(answers)))
        .with_commands(|command, _| if command.replace('"', "").starts_with("qemu-system-x86_64 -kernel") { exit(1, PANIC) } else { exit(0, "") })
        .run()
        .await;
    assert_eq!(outcome.names(), [QEMU, QEMU]);
    let output = &outcome.calls[1].output;
    assert_ne!(outcome.stopped, StoppedReason::Completed, "{output}");
    assert!(["Kernel panic", "Oops: panic", "RIP: copy_to_user"].iter().all(|part| output.contains(part)), "{output}");
    assert!(!output.contains("Build diagnostics: clean"), "{output}");
}

#[tokio::test]
async fn a_check_that_panics_is_not_clean() {
    let edit = step([(EDIT_FILE, json!({ "filepath": "mm/filemap.c", "old_string": "copy_to_user();", "new_string": "copy_to_user(); /* retry */" }))]);
    let outcome = Task::scripted("Patch then boot.", files([FILEMAP]), [edit, says("Boot still panics.")])
        .with_config("agent:\n  verify:\n    mode: command\n    command: make test\n")
        .with_commands(|command, _| if command == "make test" { exit(1, PANIC) } else { exit(0, "") })
        .run()
        .await;
    assert_eq!(outcome.calls[0].name, EDIT_FILE);
    let output = &outcome.calls[0].output;
    assert!(output.contains("Oops: panic") && output.contains("RIP: copy_to_user") && !output.contains("Build diagnostics: clean"), "{output}");
}

/// HL-17.
#[tokio::test]
async fn a_plan_stays_for_the_next_step() {
    let create = json!({ "action": "create", "title": "Boot panic in mm", "steps": ["Reproduce panic in QEMU", "Parse oops RIP", "Patch copy_to_user"] });
    let script = [step([(PLAN, create)]), step([(PLAN, json!({ "action": "list" }))]), says("Plan is pinned.")];
    let outcome = Task::scripted("Plan the oops fix.", files([FILEMAP]), script).run().await;
    let [created, listed] = &outcome.calls[..2] else { panic!("two calls") };
    assert!(["Task Execution Plan", "Boot panic in mm", "Remaining 3:"].iter().all(|part| created.output.contains(part)), "{}", created.output);
    assert!(listed.output.contains("Parse oops RIP") && listed.output.contains("Remaining 3:"), "{}", listed.output);
}

/// HL-11.
#[tokio::test]
async fn the_third_same_search_does_not_run() {
    let search = || (EXACT_SEARCH, json!({ "query": "copy_to_user" }));
    let script = [step([search(), search(), search()]), says("Stuck repeating grep; stop.")];
    let outcome = Task::scripted("Find copy_to_user.", files([FILEMAP]), script).run().await;
    assert_eq!(outcome.stopped, StoppedReason::DoomLoop);
    assert_eq!(outcome.calls.iter().map(|call| call.ok).collect::<Vec<_>>(), [true, true, false]);
    assert!(re!("(?i)doom-loop").is_match(&outcome.calls[2].output), "{}", outcome.calls[2].output);
}

/// K-062.
#[tokio::test]
async fn a_model_that_only_says_done_is_stopped() {
    let done = ["All green.", "Still done.", "Really finished.", "Same gcc error; stop repeating."].map(says);
    let mut script = vec![step([(BUILD, json!({ "target": "all" }))])];
    script.extend(done);
    let outcome = Task::new("Build until it works.", files([("src/foo.c", FOO_BUG), ("Makefile", "all:\n")]), Model::Script(script))
        .with_commands(|_, _| exit(1, FOO_ERROR))
        .run()
        .await;
    assert_eq!((outcome.stopped, outcome.names()), (StoppedReason::DoomLoop, vec![BUILD]));
    assert!(outcome.steps < 8 && outcome.calls[0].output.contains("implicit declaration"), "{} steps", outcome.steps);
}

/// HL-11.
#[tokio::test]
async fn the_same_error_again_and_again_ends_the_turn() {
    let build = || (BUILD, json!({ "target": "all" }));
    let script = [step([build(), build(), build()]), says("Same gcc error three times; stop.")];
    let outcome = Task::scripted("Build until it works.", files([("src/foo.c", FOO_BUG), ("Makefile", "all:\n")]), script)
        .with_commands(|_, _| exit(1, FOO_ERROR))
        .run()
        .await;
    assert_eq!((outcome.stopped, outcome.names()), (StoppedReason::DoomLoop, vec![BUILD, BUILD, BUILD]));
    assert!(outcome.calls[0].output.contains("implicit declaration"));
}
