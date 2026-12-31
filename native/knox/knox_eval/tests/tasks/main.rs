// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The golden tasks: a scripted model works on a small folder through the whole agent, and the files, the exit codes and what the model was
//! told are as they have to be.

macro_rules! re {
    ($pattern:expr) => {
        knox_util::js::regex($pattern)
    };
}

mod compaction;
mod golden;
mod honesty;
mod live;
mod migration;
mod recipes;
mod rust;
mod systems;
mod tools;

use std::process::{Command, Stdio};

/// Whether a program is there. A task that needs one says why it does not run.
fn has(program: &str, argument: &str) -> bool {
    let found = Command::new(program).arg(argument).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|status| status.success());
    if !found {
        println!("skipped: there is no {program} here");
    }
    found
}
