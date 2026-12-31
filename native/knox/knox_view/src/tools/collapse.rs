// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which cards fold when they are done (K-041).

use knox_types::ToolStatus;
use knox_util::js;

use super::output;
use crate::activity::ActivityKind;
use crate::state::ToolCall;

const MAX_LINES: usize = 12;
const MAX_CHARS: usize = 1500;

/// A long result of reading or searching folds. Edits, commands and questions stay open.
fn folds_by_itself(call: &ToolCall) -> bool {
    let kind = ActivityKind::of_tool(&call.name, &call.parsed_args);
    if call.status != ToolStatus::Done || !matches!(kind, ActivityKind::Read | ActivityKind::Search | ActivityKind::Other) {
        return false;
    }
    let output = output::text(call);
    js::len(&output) > MAX_CHARS || output.split('\n').count() > MAX_LINES
}

/// Whether the card is folded: what the user chose, else by itself.
pub fn is_collapsed(call: &ToolCall) -> bool {
    call.collapsed.unwrap_or_else(|| folds_by_itself(call))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_results_fold_unless_the_user_opened_them() {
        use ToolStatus::*;
        let long = (0..40).map(|line| format!("line {line}")).collect::<Vec<_>>().join("\n");
        let wide = "x".repeat(5000);
        for (name, output, status, chosen, expected) in [
            ("builtin_read_file", long.as_str(), Done, None, true),
            ("builtin_exact_search", &long, Done, None, true),
            ("builtin_read_file", "one\ntwo", Done, None, false),
            ("builtin_edit_file", &long, Done, None, false),
            ("builtin_run_terminal_command", &long, Done, None, false),
            ("builtin_ask_user", &long, Done, None, false),
            ("builtin_read_file", &long, Calling, None, false),
            ("builtin_read_file", &long, Errored, None, false),
            ("builtin_read_file", &wide, Done, None, true),
            ("builtin_read_file", &long, Done, Some(false), false),
            ("builtin_read_file", "a", Done, Some(true), true),
        ] {
            let call = ToolCall { output: Some(output.into()), collapsed: chosen, ..ToolCall::new("t", name, "{}", status) };
            assert_eq!(is_collapsed(&call), expected, "{name} {status:?} {chosen:?}");
        }
    }
}
