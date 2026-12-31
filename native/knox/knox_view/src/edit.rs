// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Edit mode (Ctrl+I): which code it changes, and what the model is told.

use knox_types::protocol::events::EditStatus;
use knox_types::{Position, Range, RangeInFileWithContents};

use crate::state::composer::{EditPosition, EditRange};
use crate::state::{ChatMode, CodeToEdit};

/// Whether an edit can go from `from` to `to`; the host's messages can come late.
pub fn can_become(from: EditStatus, to: EditStatus) -> bool {
    use EditStatus::*;
    matches!(
        (from, to),
        (NotStarted, Streaming) | (Streaming, Accepting) | (Accepting, Done | AcceptingFullDiff) | (AcceptingFullDiff, Done | Accepting) | (Done, NotStarted)
    )
}

fn is_same(a: &CodeToEdit, b: &CodeToEdit) -> bool {
    let lines = |code: &CodeToEdit| code.range.map(|range| (range.start.line, range.end.line));
    a.filepath == b.filepath && a.contents == b.contents && lines(a) == lines(b)
}

/// Adds `entries` that are not there yet.
pub fn add_code(code: &mut Vec<CodeToEdit>, entries: impl IntoIterator<Item = CodeToEdit>) {
    for entry in entries {
        if !code.iter().any(|it| is_same(it, &entry)) {
            code.push(entry);
        }
    }
}

impl From<RangeInFileWithContents> for CodeToEdit {
    fn from(code: RangeInFileWithContents) -> Self {
        let position = |at: Position| EditPosition { line: at.line, character: Some(at.character) };
        let range = EditRange { start: position(code.range.start), end: position(code.range.end) };
        Self { filepath: code.filepath, contents: Some(code.contents), range: Some(range) }
    }
}

impl From<&CodeToEdit> for RangeInFileWithContents {
    fn from(code: &CodeToEdit) -> Self {
        let position = |at: EditPosition| Position { line: at.line, character: at.character.unwrap_or(0) };
        let range = code.range.unwrap_or_default();
        Self {
            filepath: code.filepath.clone(),
            range: Range { start: position(range.start), end: position(range.end) },
            contents: code.contents.clone().unwrap_or_default(),
        }
    }
}

/// One selection: it streams into the editor. A file without a range is an edit of several files, which the chat makes.
pub fn is_single_range(mode: ChatMode, code: &[CodeToEdit]) -> bool {
    mode == ChatMode::Edit && matches!(code, [CodeToEdit { range: Some(_), .. }])
}

/// Leaving Edit mode puts the focus back where the user came from.
pub fn focuses_editor_on_exit(mode: ChatMode, code: &[CodeToEdit]) -> bool {
    mode == ChatMode::Edit && (code.is_empty() || is_single_range(mode, code))
}

/// What the model gets before the message of an edit of several files.
pub fn multifile_prompt(code: &[CodeToEdit]) -> String {
    let file = |code: &CodeToEdit| {
        let name = code.filepath.rsplit(['/', '\\']).next().unwrap_or_default();
        format!("``` {name}\n{}\n```", code.contents.as_deref().unwrap_or_default())
    };
    let files = code.iter().map(file).collect::<Vec<_>>().join("\n");
    format!(
        "You are an AI assistant designed to help software engineers make multi-file edits in their codebase. Your task is to generate the necessary code \
         changes for multiple files based on the engineer's request. Follow these guidelines:

1. Start with a brief introduction of the task you're about to perform. Do not start with any other preamble, such as \"Certainly!\"
2. When providing instructions, if a user needs to interact with a CLI, walk them through each step
3. Perform file edits in a logical, sequential ordering
4. For each file edit, provide a brief explanation of the changes
5. If the user submits a code block that contains a filename in the language specifier, always include the filename in any code block you generate based on \
         that file.
6. After providing all file changes, include a brief, sequential overview of the most important 3-5 edits

Here are the files to base your edits on:

<files>
{files}
</files>

Please provide the multi-file edit details based on the engineer's request below:"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(filepath: &str, range: Option<(u32, u32)>) -> CodeToEdit {
        let position = |line| EditPosition { line, character: None };
        CodeToEdit {
            filepath: filepath.into(),
            contents: Some("x".into()),
            range: range.map(|(start, end)| EditRange { start: position(start), end: position(end) }),
        }
    }

    #[test]
    fn an_edit_goes_through_its_states() {
        use EditStatus::*;
        assert!(can_become(NotStarted, Streaming) && can_become(Streaming, Accepting) && can_become(Accepting, AcceptingFullDiff));
        assert!(!can_become(NotStarted, Done) && !can_become(Done, Streaming));
    }

    #[test]
    fn code_is_added_once() {
        let mut all = vec![code("a.ts", Some((0, 1)))];
        add_code(&mut all, [code("a.ts", Some((0, 1))), code("a.ts", None), code("a.ts", Some((0, 2)))]);
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn a_selection_goes_to_the_editor_and_files_to_the_chat() {
        let (ranged, whole) = (code("a.ts", Some((0, 1))), code("/w/b.ts", None));
        assert!(is_single_range(ChatMode::Edit, std::slice::from_ref(&ranged)) && !is_single_range(ChatMode::Agent, std::slice::from_ref(&ranged)));
        assert!(!is_single_range(ChatMode::Edit, std::slice::from_ref(&whole)) && !is_single_range(ChatMode::Edit, &[ranged.clone(), ranged]));
        assert!(focuses_editor_on_exit(ChatMode::Edit, &[]) && !focuses_editor_on_exit(ChatMode::Edit, std::slice::from_ref(&whole)));
        let prompt = multifile_prompt(&[whole]);
        assert!(prompt.contains("<files>\n``` b.ts\nx\n```\n</files>\n\nPlease provide") && prompt.contains("the necessary code changes for multiple files"));
        assert!(prompt.contains("generate based on that file.\n6."), "{prompt}");
    }
}
