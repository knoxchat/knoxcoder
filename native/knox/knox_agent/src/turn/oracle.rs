// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The last build or test in a transcript (RL-20, `lastOracle` in `core/agent/loop.ts`). While it has errors, an answer without tool calls
//! does not end the turn.

use knox_llm::messages::markers::{ORACLE_HOLD, PLAN_HOLD};
use knox_shell::build::diagnostics::{diagnostic_signature, parse_build_output};
use knox_types::ChatMessage;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Oracle {
    pub errors: u32,
    /// Which errors they are, so that the same ones are known again; `None` when no message could be read.
    pub signature: Option<String>,
}

/// The command of a terminal result, and whether it ended without an error.
fn ended_command(text: &str) -> Option<(&str, bool)> {
    let (_, [command, exit]) = re!(r"(?:^|\n)Command: ([\s\S]*?)\nStatus: exited\n(?:\w[^\n]*\n)*?Exit: (\d+)").captures(text)?.extract();
    Some((command, exit == "0"))
}

/// Only results of tools count, and not the notes of the loop itself. Many test runners say nothing that is known when all is well, so a
/// command that failed and later ended without an error is green: else no answer could end the turn.
pub fn last_oracle(messages: &[ChatMessage]) -> Option<Oracle> {
    let mut passed = Vec::new();
    messages.iter().rev().find_map(|message| {
        let ChatMessage::Tool(result) = message else { return None };
        let text = &result.content;
        if text.contains(ORACLE_HOLD) || text.contains(PLAN_HOLD) {
            return None;
        }
        let output = parse_build_output(text).distinct();
        if output.diagnostics.is_empty() && !re!(r"(?i)Build diagnostics").is_match(text) {
            passed.extend(ended_command(text).filter(|(_, is_ok)| *is_ok).map(|(command, _)| command));
            return None;
        }
        if ended_command(text).is_some_and(|(command, _)| passed.contains(&command)) {
            return Some(Oracle { errors: 0, signature: None });
        }
        let counted = re!(r"(?i)Build diagnostics:\s+(\d+)\s+error").captures(text).and_then(|found| found[1].parse().ok()).unwrap_or(0);
        let signature = Some(diagnostic_signature(text)).filter(|signature| signature != "ok");
        Some(Oracle { errors: counted.max(output.errors().count() as u32), signature })
    })
}
