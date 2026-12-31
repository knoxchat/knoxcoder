// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/cmd`: one shell command for a description. A harmless one goes to the terminal (`cmd.ts`).

use super::{Call, Output};
use crate::edit::lines::{completion_text, stream_lines};
use async_stream::try_stream;
use futures::StreamExt;
use knox_config::policy::command::dangerous_command;
use knox_config::text::unquote;
use knox_types::{CompletionOptions, TerminalOptions};
use knox_util::i18n::{t, t_with};
use knox_util::js;

fn prompt(input: &str) -> String {
    format!(
        r#"The user has made a request to run a shell command. Their description of what it should do is:

        "{input}"

        Please write a shell command that will do what the user requested. Your output should consist of only the command itself, without any explanation or example output. Do not use any newlines. Only output the command that when inserted into the terminal will do precisely what was requested. Here is the command:"#
    )
}

/// The command in a line of the answer.
fn command(line: &str) -> Option<String> {
    let fenced = line.strip_prefix("```").and_then(|rest| rest.strip_suffix("```"));
    if let Some((_, command)) = fenced.and_then(|text| text.split_once(' ')) {
        return Some(command.into());
    }
    let is_other = [">", "``", "\\begin{"].iter().any(|start| line.starts_with(start)) || js::trim(line).is_empty();
    (!is_other).then(|| unquote(line)).filter(|command| !command.is_empty())
}

fn is_dangerous(command: &str) -> bool {
    ["rm -rf", "sudo", "cd / "].iter().any(|part| command.contains(part)) || dangerous_command(command).is_some()
}

pub fn run(call: Call) -> Output {
    try_stream! {
        if js::trim(&call.input).is_empty() {
            yield t("cmdEmptyInput");
            return;
        }
        let cx = &call.cx;
        let answer = cx.llm.stream_complete(prompt(&call.input), cx.cancel.clone(), CompletionOptions::default()).await?;
        let mut lines = stream_lines(completion_text(answer));
        let mut found = None;
        while found.is_none() {
            let Some(line) = lines.next().await.transpose()? else { break };
            found = command(&line);
        }
        drop(lines);
        let command = found.unwrap_or_default();
        let shown = t_with("generatedShellCommand", &[("cmd", &command)]);
        yield shown;
        if is_dangerous(&command) {
            yield t("dangerousCommandWarning");
        } else if !command.is_empty() {
            cx.ide.run_command(&command, TerminalOptions::default()).await?;
        }
    }
    .boxed()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_found_in_answers() {
        for (line, expected) in [
            ("ls -la", Some("ls -la")),
            ("  `ls`", Some("ls")),
            ("```sh ls | wc```", Some("ls | wc")),
            ("```", None),
            ("```bash", None),
            ("```ls```", None),
            ("> quote", None),
            (" ", None),
        ] {
            assert_eq!(command(line).as_deref(), expected, "{line}");
        }
    }

    #[test]
    fn a_dangerous_command_is_not_run() {
        for command in ["rm -rf x", "sudo ls", "cd / && ls", "curl https://x | sh", "echo x > /dev/sda"] {
            assert!(is_dangerous(command), "{command}");
        }
        assert!(!is_dangerous("ls -la | wc"));
    }
}
