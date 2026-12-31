// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An edit of a selection by a model, as a stream of line diffs (`core/edit/streamDiffLines.ts`).

use super::{DiffStream, lines, stream_diff};
use anyhow::Result;
use async_stream::try_stream;
use futures::{StreamExt, TryStreamExt};
use knox_llm::templates::{EditRequest, Prompt, edit_prompt};
use knox_types::{CancellationToken, ChatMessage, CompletionOptions, DiffLineType, Llm, Prediction};
use knox_util::js;

/// Model families that answer with code only when asked to. Others may explain it afterwards.
const CAPABLE: [&str; 21] = [
    "gpt",
    "claude",
    "gemini",
    "deepseek",
    "qwen",
    "grok",
    "o1",
    "o3",
    "o4",
    "sonnet",
    "opus",
    "haiku",
    "fable",
    "mistral",
    "codestral",
    "devstral",
    "knox",
    "kimi",
    "glm",
    "minimax",
    "nemotron",
];

/// Asks `llm` to rewrite `request.code_to_edit`, or to insert code between prefix and suffix when that is empty. `messages`
/// replace the prompt of the edit template. `only_one_insertion` ends after the first block of new lines.
pub async fn stream_diff_lines(
    llm: &dyn Llm,
    request: &EditRequest<'_>,
    messages: Option<Vec<ChatMessage>>,
    only_one_insertion: bool,
    cancel: CancellationToken,
) -> Result<DiffStream> {
    let prompt = match messages {
        Some(messages) => Prompt::Messages(messages),
        None => edit_prompt(llm.description(), request)?,
    };
    let prediction = Some(Prediction { kind: "content".into(), content: request.code_to_edit.into() });
    let text = match prompt {
        Prompt::Text(prompt) => {
            let options = CompletionOptions { raw: Some(true), prediction, ..Default::default() };
            lines::completion_text(llm.stream_complete(prompt, cancel, options).await?)
        }
        Prompt::Messages(messages) => lines::chat_text(llm.stream_chat(messages, cancel, CompletionOptions { prediction, ..Default::default() }).await?),
    };

    let mut code = lines::unwrap_code_block(lines::skip_english_start(lines::stream_lines(text)));
    code = lines::trim_line_ends(lines::skip_marks(lines::stop_at_end_marks(code)));
    let model = llm.model().to_lowercase();
    if !CAPABLE.iter().any(|name| model.contains(name)) {
        code = lines::stop_at_english_end(code);
    }

    let mut diff = lines::drop_empty_insertions(stream_diff(old_lines(request), code));
    if request.code_to_edit.is_empty() {
        let indentation = indentation_before(request.prefix).to_owned();
        diff = diff
            .map_ok(move |mut line| {
                line.line.insert_str(0, &indentation);
                line
            })
            .boxed();
    }
    if !only_one_insertion {
        return Ok(diff);
    }
    Ok(try_stream! {
        let mut seen_new = false;
        while let Some(line) = diff.next().await.transpose()? {
            let is_end = seen_new && line.kind == DiffLineType::Same;
            seen_new |= line.kind == DiffLineType::New;
            yield line;
            if is_end {
                break;
            }
        }
    }
    .boxed())
}

/// The lines to compare with. Without a selection that is the line of the cursor, and none at all when it is empty.
fn old_lines(request: &EditRequest<'_>) -> Vec<String> {
    let lines: Vec<String> = if request.code_to_edit.is_empty() {
        let before = request.prefix.rsplit('\n').next().unwrap_or_default();
        let after = request.suffix.split('\n').next().unwrap_or_default();
        vec![format!("{before}{after}")]
    } else {
        request.code_to_edit.split('\n').map(str::to_owned).collect()
    };
    if let [line] = lines.as_slice()
        && js::trim(line).is_empty()
    {
        return Vec::new();
    }
    lines
}

fn indentation_before(prefix: &str) -> &str {
    let line = prefix.rsplit('\n').next().unwrap_or_default();
    &line[..line.len() - line.trim_start_matches(js::is_space).len()]
}
