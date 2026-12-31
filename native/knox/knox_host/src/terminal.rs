// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

/// The last command with its output (`getTerminalContents`): the text ends with the prompt that waits for the next
/// command, and without shell integration it can start before the command, so it is cut at that prompt.
pub fn last_command(text: &str) -> String {
    let text = knox_util::js::trim(text);
    let mut lines: Vec<&str> = text.split('\n').collect();
    let prompt = lines.pop().map(knox_util::js::trim).unwrap_or_default();
    if prompt.is_empty() {
        return text.to_string();
    }
    let start = lines.iter().rposition(|line| knox_util::js::trim(line).starts_with(prompt)).unwrap_or(0);
    lines[start..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::last_command;

    #[test]
    fn cuts_at_the_prompt_of_the_last_command() {
        assert_eq!(last_command("$ ls\na b\n$ make\nerror: no rule\n$ "), "$ make\nerror: no rule");
        assert_eq!(last_command("$ make\nok\n$"), "$ make\nok");
    }

    #[test]
    fn keeps_everything_before_an_unknown_last_line() {
        assert_eq!(last_command("one\ntwo\nthree"), "one\ntwo");
        assert_eq!(last_command("  \n "), "");
    }
}
