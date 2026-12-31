// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The code that a mark such as `UNCHANGED CODE` stands for: found by the lines around it, or by a model.

use crate::edit::{LineStream, lines};
use anyhow::Result;
use knox_types::{CancellationToken, ChatMessage, CompletionOptions, Llm};

/// How many lines after the mark tell where the left out code ends.
pub(super) const LINES_BELOW: usize = 3;

/// The lines of `old` between the last line of `before` and the first lines of `after`. An empty `before` or `after` means the
/// start or the end of the file. `None` when the lines are not in the old code.
pub(super) fn replacement_by_matching<'a>(old: &'a [&'a str], before: &[String], after: &[String]) -> Option<&'a [&'a str]> {
    let after = &after[..after.len().min(LINES_BELOW)];
    let start = match before.last() {
        None => 0,
        // For the end of the file the last match, which leaves out the least.
        Some(line) if after.is_empty() => old.iter().rposition(|old| old == line)? + 1,
        Some(line) => old.iter().position(|old| old == line)? + 1,
    };
    if after.is_empty() {
        return Some(&old[start..]);
    }
    let length = old[start..].windows(after.len()).position(|lines| lines == after)?;
    Some(&old[start..start + length])
}

const REPLACE_HERE: &str = "// REPLACE HERE //";

pub(super) async fn replacement_by_model(llm: &dyn Llm, old_code: &str, before: &[String], after: &[String], cancel: CancellationToken) -> Result<LineStream> {
    let (before, after) = (before.join("\n"), after.join("\n"));
    let request = format!(
        "ORIGINAL CODE:
```
{old_code}
```

UPDATED CODE:
```
{before}
{REPLACE_HERE}
{after}
```

Above is an original version of a file, followed by a newer version that is in the process of being written. The new version contains a section which is \
exactly the same as in the original code, and has been marked with \"{REPLACE_HERE}\". Your task is to give the exact snippet of code from the original code \
that should replace \"{REPLACE_HERE}\" in the new version.

Your output should be a single code block. We will paste the contents of that code block directly into the new version, so make sure that it has correct \
indentation."
    );
    let answer = format!("Here is the snippet of code that will replace \"{REPLACE_HERE}\" in the new version:\n```");
    let messages = vec![ChatMessage::user(request), ChatMessage::assistant(answer)];
    let stream = llm.stream_chat(messages, cancel, CompletionOptions::default()).await?;
    Ok(lines::stop_at(lines::drop_first_empty_line(lines::stream_lines(lines::chat_text(stream))), &["```"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: &str = "import a from 'a';\n\nfunction keep() {\n  return 1;\n}\n\nfunction change() {\n  return 2;\n}\n\nfunction tail() {\n  return 3;\n}";

    #[track_caller]
    fn check(before: &str, after: &str, expected: Option<&str>) {
        let lines = |text: &str| -> Vec<String> { if text.is_empty() { Vec::new() } else { text.split('\n').map(str::to_owned).collect() } };
        let old: Vec<&str> = OLD.split('\n').collect();
        assert_eq!(replacement_by_matching(&old, &lines(before), &lines(after)).map(|lines| lines.join("\n")).as_deref(), expected);
    }

    #[test]
    fn fills_a_gap_in_the_middle_from_the_lines_around_it() {
        check("function keep() {\n  return 1;\n}", "function change() {\n  return 2;\n}", Some(""));
    }

    #[test]
    fn fills_a_gap_at_the_top_of_the_file() {
        check("", "function change() {\n  return 2;\n}\n\nfunction tail() {", Some("import a from 'a';\n\nfunction keep() {\n  return 1;\n}\n"));
    }

    #[test]
    fn fills_a_gap_at_the_end_of_the_file() {
        check("function change() {\n  return 2;\n}\n", "", Some("function tail() {\n  return 3;\n}"));
    }

    #[test]
    fn takes_the_whole_file_when_all_of_it_is_unchanged() {
        check("", "", Some(OLD));
    }

    #[test]
    fn finds_nothing_when_the_lines_are_not_in_the_old_file() {
        check("", "function doesNotExist() {\n  return 0;\n}", None);
        check("nothing", "}", None);
        check("nothing", "", None);
    }
}
