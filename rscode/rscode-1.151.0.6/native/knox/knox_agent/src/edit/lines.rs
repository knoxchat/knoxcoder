// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Filters that leave the code of a model's answer and drop what the model wrote around it
//! (`core/diff/streamTransforms/lineStream.ts`).

use super::{DiffStream, LineStream};
use anyhow::Result;
use async_stream::try_stream;
use futures::{StreamExt, TryStreamExt, future, stream::BoxStream};
use knox_llm::messages::content;
use knox_types::{ChatMessage, ChatStream, ChatStreamItem, DiffLine, DiffLineType, TextStream, TextStreamItem};
use knox_util::js;

/// The text of an answer. The model's thoughts are left out, they are not part of the code.
pub fn chat_text(stream: ChatStream) -> BoxStream<'static, Result<String>> {
    let text = |item| match item {
        ChatStreamItem::Chunk(ChatMessage::Thinking(_)) | ChatStreamItem::Done(_) => None,
        ChatStreamItem::Chunk(message) => Some(content::render(&message).into_owned()),
    };
    stream.try_filter_map(move |item| future::ok(text(item))).boxed()
}

pub fn completion_text(stream: TextStream) -> BoxStream<'static, Result<String>> {
    let text = |item| match item {
        TextStreamItem::Chunk(text) => Some(text),
        TextStreamItem::Done(_) => None,
    };
    stream.try_filter_map(move |item| future::ok(text(item))).boxed()
}

/// The lines of chunks of any size. The last one counts when it has text.
pub fn stream_lines(mut chunks: BoxStream<'static, Result<String>>) -> LineStream {
    try_stream! {
        let mut rest = String::new();
        while let Some(chunk) = chunks.next().await.transpose()? {
            rest += &chunk;
            if let Some(end) = rest.rfind('\n') {
                let complete = rest.drain(..=end).collect::<String>();
                for line in complete[..end].split('\n') {
                    yield line.to_owned();
                }
            }
        }
        if !rest.is_empty() {
            yield rest;
        }
    }
    .boxed()
}

const MARKERS_BEFORE_CODE: [&str; 4] = ["<COMPLETION>", "[CODE]", "<START EDITING HERE>", "{{FILL_HERE}}"];
const MARKER_AFTER_CODE: &str = "[/CODE]";
const LINES_TO_STOP_AT: [&str; 2] = ["# End of file.", "<STOP EDITING HERE"];
const LINE_TO_SKIP: &str = "</START EDITING HERE>";
const ENGLISH_START: [&str; 9] = ["here is", "here's", "sure, here", "sure thing", "sure!", "to fill", "certainly", "of course", "the code should"];
const ENGLISH_END: [&str; 4] = ["explanation:", "here is", "here's how", "the above"];

/// Drops a first line such as `Here is the code:`, and empty lines around it (`filterEnglishLinesAtStart`).
pub fn skip_english_start(mut lines: LineStream) -> LineStream {
    try_stream! {
        let first = loop {
            match lines.next().await.transpose()? {
                Some(line) if js::trim(&line).is_empty() => {}
                line => break line,
            }
        };
        if let Some(first) = first {
            if !is_english_start(&first) {
                yield first;
            } else if let Some(second) = lines.next().await.transpose()?.filter(|line| !js::trim(line).is_empty()) {
                yield second;
            }
        }
        while let Some(line) = lines.next().await.transpose()? {
            yield line;
        }
    }
    .boxed()
}

fn is_english_start(line: &str) -> bool {
    let line = js::trim(line).to_lowercase();
    // `def f():` ends like a sentence that introduces code.
    (line.ends_with(':') && !line.starts_with("def")) || ENGLISH_START.iter().any(|phrase| line.starts_with(phrase))
}

/// Takes the code out of a Markdown block (`filterCodeBlockLines`): drops the fence before it and ends with the bare fence after
/// it, which [`drop_empty_insertions`] drops from the diff.
pub fn unwrap_code_block(mut lines: LineStream) -> LineStream {
    try_stream! {
        let mut seen_code = false;
        let mut maybe_last_fence = None;
        while let Some(line) = lines.next().await.transpose()? {
            if !seen_code && (line.trim_start_matches(js::is_space).starts_with("```") || MARKERS_BEFORE_CODE.contains(&js::trim(&line))) {
                continue;
            }
            seen_code = true;
            if let Some(fence) = maybe_last_fence.take() {
                yield fence;
            }
            if line.trim_start_matches(js::is_space) == "```" {
                yield line;
                break;
            }
            if let Some((code, _)) = line.split_once(MARKER_AFTER_CODE) {
                yield code.trim_end_matches(js::is_space).to_owned();
                break;
            }
            if line.starts_with("```") {
                maybe_last_fence = Some(line);
            } else {
                yield line;
            }
        }
    }
    .boxed()
}

/// Ends before the first line that contains one of `marks`.
pub fn stop_at(mut lines: LineStream, marks: &'static [&'static str]) -> LineStream {
    try_stream! {
        while let Some(line) = lines.next().await.transpose()? {
            if marks.iter().any(|mark| line.contains(mark)) {
                break;
            }
            yield line;
        }
    }
    .boxed()
}

/// Ends at the marks that some models write after the code.
pub fn stop_at_end_marks(lines: LineStream) -> LineStream {
    stop_at(lines, &LINES_TO_STOP_AT)
}

/// Drops the mark that some models repeat from the prompt (`skipLines`).
pub fn skip_marks(lines: LineStream) -> LineStream {
    lines.try_filter(|line| future::ready(!line.starts_with(LINE_TO_SKIP))).boxed()
}

pub fn trim_line_ends(lines: LineStream) -> LineStream {
    lines.map_ok(|line| line.trim_end_matches(js::is_space).to_owned()).boxed()
}

/// Ends where the model starts to explain, after a closing fence (`filterEnglishLinesAtEnd`).
pub fn stop_at_english_end(mut lines: LineStream) -> LineStream {
    try_stream! {
        let mut code_ended = false;
        while let Some(line) = lines.next().await.transpose()? {
            code_ended |= js::trim(&line) == "```";
            if code_ended {
                let line = line.to_lowercase();
                if ENGLISH_END.iter().any(|phrase| line.starts_with(phrase)) {
                    break;
                }
            }
            yield line;
        }
    }
    .boxed()
}

/// Drops the first empty line, wherever it is (`filterLeadingNewline`).
pub fn drop_first_empty_line(lines: LineStream) -> LineStream {
    let mut dropped = false;
    lines
        .try_filter(move |line| {
            let is_dropped = !dropped && js::trim(line).is_empty();
            dropped |= is_dropped;
            future::ready(!is_dropped)
        })
        .boxed()
}

/// Drops new empty lines at the start and the end of a diff, and before a removed line
/// (`filterLeadingAndTrailingNewLineInsertion`).
pub fn drop_empty_insertions(mut diff: DiffStream) -> DiffStream {
    try_stream! {
        let mut is_first = true;
        let mut held: Vec<DiffLine> = Vec::new();
        while let Some(line) = diff.next().await.transpose()? {
            if line.kind == DiffLineType::New && is_useless(&line.line) {
                if !is_first {
                    held.push(line);
                }
            } else {
                if line.kind == DiffLineType::Old {
                    held.clear();
                }
                for line in held.drain(..) {
                    yield line;
                }
                yield line;
            }
            is_first = false;
        }
    }
    .boxed()
}

fn is_useless(line: &str) -> bool {
    let line = js::trim(line);
    line.is_empty() || line == "```" || line.to_lowercase().starts_with("// end")
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::stream;

    fn lines(text: &str) -> LineStream {
        stream::iter(text.split('\n').map(|line| Ok(line.to_owned())).collect::<Vec<_>>()).boxed()
    }

    async fn text(lines: LineStream) -> String {
        lines.try_collect::<Vec<_>>().await.unwrap().join("\n")
    }

    #[tokio::test]
    async fn joins_chunks_to_lines() {
        for (chunks, expected) in [
            (vec!["a\nb", "c\n", "d"], vec!["a", "bc", "d"]),
            (vec!["a\n\nb\n"], vec!["a", "", "b"]),
            (vec!["a", "b", "\n", "\n"], vec!["ab", ""]),
            (vec![], vec![]),
        ] {
            let chunks = stream::iter(chunks.into_iter().map(|chunk| Ok(chunk.to_owned())).collect::<Vec<_>>()).boxed();
            assert_eq!(stream_lines(chunks).try_collect::<Vec<_>>().await.unwrap(), expected);
        }
    }

    #[tokio::test]
    async fn takes_the_code_out_of_an_answer() {
        let cases: [(fn(LineStream) -> LineStream, &str, &str); 14] = [
            (skip_english_start, "\n\nHere is the code:\n\na\n\nb", "a\n\nb"),
            (skip_english_start, "Sure! I can.\na", "a"),
            (skip_english_start, "def f():\n  pass", "def f():\n  pass"),
            (skip_english_start, "a\n\nHere is", "a\n\nHere is"),
            (unwrap_code_block, "```ts\na\n```", "a\n```"),
            (unwrap_code_block, "[CODE]\n```\na\n```ts\nb", "a\n```ts\nb"),
            (unwrap_code_block, "a\n```ts", "a"),
            (unwrap_code_block, "a  [/CODE] b\nc", "a"),
            (stop_at_end_marks, "a\n  # End of file. x\nb", "a"),
            (skip_marks, "a\n</START EDITING HERE>\nb", "a\nb"),
            (trim_line_ends, "a \t\n  b", "a\n  b"),
            (stop_at_english_end, "The above\n```\nExplanation: x\nb", "The above\n```"),
            (drop_first_empty_line, "a\n \nb\n\nc", "a\nb\n\nc"),
            (drop_first_empty_line, "\n\na", "\na"),
        ];
        for (filter, input, expected) in cases {
            assert_eq!(text(filter(lines(input))).await, expected, "{input:?}");
        }
    }
}
