// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Builds and tests that fail in the user's own terminals, for the Department on call (ORG-111, `orgRedBuild.ts`). The core
//! decides the rest: whether a landing of the Department is to blame, and whether its own check fails too.

use super::LOG;
use crate::Window;
use crate::editor::FinishedCommand;
use knox_shell::build::terminal_error::{TERMINAL_OUTPUT_CAPTURE_CHARS, TerminalErrorCategory, classify_terminal_output};
use knox_types::protocol::core::OrgRedBuild;
use knox_util::{clock, js};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const OUTPUT_CHARS: isize = 8000;
/// A command is reported once in this time.
const QUIET_MS: i64 = 60_000;

/// When each command was reported last.
#[derive(Default)]
pub(super) struct RedBuilds(Mutex<HashMap<String, i64>>);

impl RedBuilds {
    /// The report of a build or test that failed, unless it was just reported.
    fn report(&self, finished: &FinishedCommand) -> Option<OrgRedBuild> {
        let request = red_build(finished)?;
        let now = clock::now_ms();
        let mut last = self.0.lock().unwrap();
        last.retain(|_, at| now - *at < QUIET_MS);
        if last.contains_key(&request.command) {
            return None;
        }
        last.insert(request.command.clone(), now);
        Some(request)
    }
}

fn red_build(FinishedCommand { command, output, exit_code }: &FinishedCommand) -> Option<OrgRedBuild> {
    let exit_code = exit_code.filter(|code| *code != 0)?;
    let command = js::trim(command);
    if command.is_empty() {
        return None;
    }
    let output = js::slice(output, -(TERMINAL_OUTPUT_CAPTURE_CHARS as isize), None);
    let category = classify_terminal_output(output).into_iter().find_map(|error| match error.category {
        TerminalErrorCategory::Build => Some("build"),
        TerminalErrorCategory::Test => Some("test"),
        _ => None,
    })?;
    Some(OrgRedBuild {
        command: command.into(),
        output: js::slice(output, -OUTPUT_CHARS, None).into(),
        exit_code: Some(exit_code),
        category: Some(category.into()),
    })
}

pub(super) fn serve(window: &Arc<Window>) {
    let weak = Arc::downgrade(window);
    window.editor.on_did_run_command(Arc::new(move |finished| {
        let Some(window) = weak.upgrade() else { return };
        crate::runtime().spawn(async move {
            if let Some(request) = window.agent.red_builds.report(&finished)
                && let Err(error) = window.messenger.request(request).await
            {
                LOG.warn(format!("A red build was not reported: {error:#}"));
            }
        });
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(command: &str) -> FinishedCommand {
        FinishedCommand { command: command.into(), output: "src/a.ts(1,1): error TS2304: x".into(), exit_code: Some(2) }
    }

    #[test]
    fn only_builds_and_tests_that_failed_are_reported() {
        let expected = OrgRedBuild {
            command: "npm run build".into(),
            output: "src/a.ts(1,1): error TS2304: x".into(),
            exit_code: Some(2),
            category: Some("build".into()),
        };
        assert_eq!(red_build(&failed(" npm run build\n")), Some(expected));
        for finished in [
            FinishedCommand { exit_code: Some(0), ..failed("make") },
            FinishedCommand { exit_code: None, ..failed("make") },
            FinishedCommand { output: "Segmentation fault".into(), ..failed("make") },
            FinishedCommand { output: String::new(), ..failed("make") },
            failed(" "),
        ] {
            assert_eq!(red_build(&finished), None, "{finished:?}");
        }
        // The end of a long log is what counts.
        let long = FinishedCommand { output: format!("{}\nTests: 2 failed", "x".repeat(100_000)), ..failed("make test") };
        let report = red_build(&long).unwrap();
        assert_eq!((report.category.as_deref(), report.output.len()), (Some("test"), 8000));
        assert!(report.output.ends_with("\nTests: 2 failed"));
    }

    #[test]
    fn a_command_is_reported_once_a_minute() {
        let builds = RedBuilds::default();
        let at = |ms: i64, command: &str| {
            clock::set_for_test(Some(ms));
            builds.report(&failed(command)).is_some()
        };
        assert!(at(0, "npm run build"));
        assert!(!at(30_000, "npm run build"));
        assert!(at(30_000, "npm test"));
        assert!(at(61_000, "npm run build"));
        clock::set_for_test(None);
    }
}
