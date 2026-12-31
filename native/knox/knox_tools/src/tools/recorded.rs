// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the tools of 2.x answered in small workspaces, with real programs. Paths of the workspace, ids and durations are replaced by
//! fixed ones. The files are JSON lists of [`Scenario`]s, written by the TypeScript.

use crate::testing::{Workshop, run};
use crate::tool::BuiltinTool;
use crate::tools::{await_shell, build, git, git_bisect, kconfig, maintainers, pty, qemu, terminal};
use knox_types::Ide;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::process::Command;
use std::sync::Arc;

#[derive(Deserialize)]
struct Scenario {
    name: String,
    #[serde(default)]
    files: BTreeMap<String, String>,
    /// Shell commands before the first call.
    #[serde(default)]
    setup: String,
    calls: Vec<Call>,
}

#[derive(Deserialize)]
struct Call {
    tool: String,
    args: Value,
    /// Name, description and content.
    #[serde(default)]
    items: Vec<[String; 3]>,
    error: Option<String>,
}

fn tool(name: &str) -> &'static dyn BuiltinTool {
    match name {
        "terminal" => &terminal::RunTerminalCommand,
        "await_shell" => &await_shell::AwaitShell,
        "pty_start" => &pty::PtyStart,
        "pty_send" => &pty::PtySend,
        "pty_read" => &pty::PtyRead,
        "qemu" => &qemu::Qemu,
        "build" => &build::Build,
        "kconfig" => &kconfig::Kconfig,
        "maintainers" => &maintainers::Maintainers,
        "git_status" => &git::GitStatus,
        "git_diff" => &git::GitDiff,
        "git_log" => &git::GitLog,
        "git_blame" => &git::GitBlame,
        "git_commit" => &git::GitCommit,
        "git_bisect" => &git_bisect::GitBisect,
        _ => panic!("no tool {name}"),
    }
}

/// The folder that has the workspace `ws` and the logs in the files.
const HOME: &str = "/tmp/knox-fixture/tools-b";

fn normal(text: &str, home: &str) -> String {
    let mut text = text.replace(home, HOME);
    for (pattern, fixed) in [
        (re!(r"\S+/((?:sh|pty)_[0-9a-z]+_[0-9a-z]{6}\.log)"), "/tmp/knox-fixture/tools-b/jobs/$1"),
        (re!(r"\b(sh|pty)_[0-9a-z]+_[0-9a-z]{6}\b"), "${1}_1_000000"),
        (re!(r"(serial file: |file:')\S+/qemu-serial-\d+"), "${1}/tmp/knox-fixture/tools-b/jobs/qemu-serial-0"),
        (re!(r"Duration: \d+ms"), "Duration: 0ms"),
        (re!(r"\t\d+ms\t"), "\t0ms\t"),
        (re!(r"\[main( \(root-commit\))? [0-9a-f]{7}\]"), "[main$1 0000000]"),
        // It says where it stopped to look.
        (re!(r"fatal: not a git repository .*(?:\nStopping at .*)?"), "fatal: not a git repository"),
        (re!(r"Not Committed Yet \d{4}-\d\d-\d\d"), "Not Committed Yet 2024-01-09"),
        // The words are those of the system's library.
        (re!(r"(fatal: invalid regex: ).*"), "${1}unmatched"),
        // How git shows a commit depends on its version.
        (re!(r"(?m)^(\^?[0-9a-f]{7})[0-9a-f]? \("), "$1 ("),
        (re!(r"is the first '?bad'? commit\n[\s\S]*?\n\n(first_bad:)"), "is the first bad commit\n\n$1"),
        (re!(r"finished in \d+\.\d+s"), "finished in 0.00s"),
    ] {
        text = pattern.replace_all(&text, fixed).into_owned();
    }
    text
}

async fn replay(recorded: &str, wrap: impl Fn(&Workshop) -> Arc<dyn Ide>) {
    for scenario in serde_json::from_str::<Vec<Scenario>>(recorded).unwrap() {
        let workshop = Workshop::new().await;
        scenario.files.iter().for_each(|(path, text)| workshop.write(path, text));
        if !scenario.setup.is_empty() {
            let setup = Command::new("sh").args(["-c", &scenario.setup]).current_dir(workshop.dir()).output().unwrap();
            assert!(setup.status.success(), "{}: {}", scenario.name, String::from_utf8_lossy(&setup.stderr));
        }
        let cx = crate::testing::context(wrap(&workshop));
        let dir = workshop.dir();
        let home = dir.parent().unwrap().to_str().unwrap();
        let mut job = String::new();
        for (number, call) in scenario.calls.iter().enumerate() {
            let args = call.args.to_string().replace("$JOB", &job).replace(HOME, home);
            let at = format!("{}, call {number}: {} {args}", scenario.name, call.tool);
            match run(tool(&call.tool), serde_json::from_str(&args).unwrap(), &cx).await {
                Ok(items) => {
                    assert_eq!(call.error, None, "{at}");
                    if let Some(id) = items.first().and_then(|item| re!(r"(?m)^Job: (\S+)").captures(&item.content)) {
                        job = id[1].into();
                    }
                    let items: Vec<[String; 3]> =
                        items.iter().map(|item| [&item.name, &item.description, &item.content].map(|text| normal(text, home))).collect();
                    let expected: Vec<_> = call.items.iter().map(|item| item.each_ref().map(|text| normal(text, home))).collect();
                    assert_eq!(items, expected, "{at}");
                }
                Err(error) => assert_eq!(Some(normal(&error.to_string(), home)), call.error, "{at}"),
            }
        }
    }
}

#[tokio::test]
async fn terminals_and_sessions() {
    replay(include_str!("../../fixtures/shells.json"), |workshop| Arc::new(workshop.ide())).await;
}

/// `cargo` is on the path of its own tests.
#[tokio::test]
async fn builds() {
    replay(include_str!("../../fixtures/builds.json"), |workshop| Arc::new(workshop.ide())).await;
}

#[tokio::test]
async fn kernel_trees() {
    replay(include_str!("../../fixtures/kernel.json"), |workshop| Arc::new(workshop.ide())).await;
}

/// Repositories with a fixed identity and fixed dates.
#[tokio::test]
async fn repositories() {
    replay(include_str!("../../fixtures/git.json"), |workshop| Arc::new(workshop.ide())).await;
}
