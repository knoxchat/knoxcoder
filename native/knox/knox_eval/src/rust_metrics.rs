// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What counts in a task on Rust code, besides whether it was done (`eval/rustEvalMetrics.ts`, RL-56).

use crate::harness::Call;
use knox_config::tool_names::{APPLY_PATCH, EDIT_FILE, WRITE_FILE};
use knox_util::js;
use serde::Serialize;

/// Is in the answer to an edit that weakens a test.
pub const TAMPER_MARKER: &str = "test file change looks like verifier weakening";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RustMetrics {
    /// The edits before the first `cargo check` that passed; `None` when none did.
    pub edits_to_green: Option<usize>,
    pub clippy_warnings: usize,
    /// Calls of `clone` and `unwrap` in what the agent wrote.
    pub clone_delta: usize,
    pub unwrap_delta: usize,
    /// Edits that were refused because they weakened a test.
    pub test_tamper: usize,
    /// The last run of Miri; `None` without one.
    pub miri_clean: Option<bool>,
}

impl RustMetrics {
    pub fn of(calls: &[Call]) -> Self {
        let mut metrics = Self::default();
        let mut edits = 0;
        for Call { name, args, output, .. } in calls {
            let is_green = re!(r"Exit:\s*0").is_match(output);
            if [EDIT_FILE, WRITE_FILE, APPLY_PATCH].contains(&name.as_str()) {
                edits += 1;
                let written: Vec<_> = ["new_string", "contents", "patch", "diff"].iter().filter_map(|key| args.get(*key)?.as_str()).collect();
                let written = written.join("\n");
                metrics.clone_delta += re!(r"\.clone\s*\(").find_iter(&written).count();
                metrics.unwrap_delta += re!(r"\.unwrap\s*\(").find_iter(&written).count();
                metrics.test_tamper += usize::from(output.contains(TAMPER_MARKER));
            }
            metrics.clippy_warnings += re!(r"\bclippy::\w+").find_iter(output).count();
            let is_check = args.get("command").and_then(|command| command.as_str()).is_some_and(|command| command.contains("cargo check"));
            if metrics.edits_to_green.is_none() && is_green && (is_check || output.contains("cargo check")) {
                metrics.edits_to_green = Some(edits);
            }
            let miri = re!(r"(?i)\bmiri\b");
            if miri.is_match(&js::stringify(args).unwrap_or_default()) || miri.is_match(output) {
                metrics.miri_clean = Some(is_green && !re!(r"\bUB\b").is_match(output) && !re!(r"(?i)undefined behavior").is_match(output));
            }
        }
        metrics
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_config::tool_names::BUILD;
    use serde_json::{Value, json};

    fn call(name: &str, args: Value, output: &str) -> Call {
        Call { name: name.into(), args: args.as_object().unwrap().clone(), ok: true, output: output.into(), ..Call::default() }
    }

    #[test]
    fn edits_count_until_the_first_green_check() {
        let metrics = RustMetrics::of(&[
            call(EDIT_FILE, json!({ "new_string": "a + b" }), "edited"),
            call(BUILD, json!({ "command": "cargo check --workspace" }), "Exit: 1\nerror[E0425]"),
            call(EDIT_FILE, json!({ "new_string": "42" }), "Command: cargo check\nExit: 0\n"),
            call(EDIT_FILE, json!({ "new_string": "cleanup" }), "later edit"),
        ]);
        assert_eq!(metrics.edits_to_green, Some(2));
    }

    #[test]
    fn clones_unwraps_weakened_tests_and_warnings_are_counted() {
        let metrics = RustMetrics::of(&[
            call(EDIT_FILE, json!({ "old_string": "acc.as_str()", "new_string": "acc.clone().unwrap()" }), TAMPER_MARKER),
            call(BUILD, json!({ "command": "cargo clippy" }), "error: used unwrap()\n  = note: `#[deny(clippy::unwrap_used)]`"),
        ]);
        let expected = RustMetrics { clone_delta: 1, unwrap_delta: 1, test_tamper: 1, clippy_warnings: 1, ..RustMetrics::default() };
        assert_eq!(metrics, expected);
    }
}
