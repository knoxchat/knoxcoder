// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Commands of the agent that do not run: a function says what they print and how they end. The rest is as for any command, with a job, a
//! shell, the output and the exit code.

use crate::harness::{Files, files_in};
use knox_shell::jobs::ShellJobs;
use knox_util::testing::TempDir;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// What happens in place of a command.
#[derive(Clone, Debug)]
pub enum Answer {
    /// It prints this and ends with this code.
    Exit(i32, String),
    /// This runs in its place.
    Run(String),
}

/// Gets a command and the files of the workspace. `None` runs the command.
pub type Commands = Arc<dyn Fn(&str, &Files) -> Option<Answer> + Send + Sync>;

pub fn exit(code: i32, output: &str) -> Option<Answer> {
    Some(Answer::Exit(code, output.into()))
}

/// For tasks that need no command, so that the model looks for another way.
pub fn no_shell() -> Commands {
    Arc::new(|_, _| exit(127, "No shell is available in this sandbox. Use the search, glob, read and edit tools."))
}

/// The line of a real command as in a terminal: without what the cargo that runs a test told it, and cargo stays away from the network.
fn alone(line: &str) -> String {
    const OURS: [&str; 7] = [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
        "CARGO_BUILD_RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_INCREMENTAL",
        "RUSTFLAGS",
    ];
    if cfg!(windows) {
        let cleared: String = OURS.iter().map(|name| format!("set \"{name}=\" & ")).collect();
        format!("{cleared}set \"CARGO_NET_OFFLINE=true\" & {line}")
    } else {
        format!("unset {}; export CARGO_NET_OFFLINE=true; {line}", OURS.join(" "))
    }
}

/// Lets `commands` answer the jobs of a core that works in `workspace`. The others run.
pub(crate) fn answer(jobs: &ShellJobs, workspace: PathBuf, commands: Option<Commands>) {
    let (outputs, number) = (TempDir::new("eval-output"), AtomicU64::new(0));
    jobs.stand_in(Arc::new(move |command, line| {
        let answer = commands.as_ref().and_then(|commands| commands(command, &files_in(&workspace)));
        let (code, text) = match answer {
            Some(Answer::Exit(code, text)) => (code, text),
            // The line also goes to the folder of the command, and says where that ended.
            Some(Answer::Run(other)) => return Some(alone(&line.replacen(command, &other, 1))),
            None => return Some(alone(line)),
        };
        let output = outputs.path().join(number.fetch_add(1, Ordering::Relaxed).to_string());
        // Without the file the job says so, and the task fails.
        let _ = std::fs::write(&output, text);
        Some(if cfg!(windows) { format!("type \"{}\" & exit /b {code}", output.display()) } else { format!("cat '{}'; exit {code}", output.display()) })
    }));
}
