// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::assist::{AssistKind, diagnostic_prompt, find_assist_targets, next_edit_prompt};
use super::*;
use crate::testing::{ScriptedLlm, fixture, signed_stream};
use futures::{StreamExt, stream};
use knox_llm::templates::EditRequest;
use knox_types::{CancellationToken, ChatMessage, DiffLineType};
use knox_util::js;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

/// What 2.x makes of the same input.
#[derive(Deserialize)]
struct Fixture {
    stream_diff: Vec<DiffCase>,
    edits: Vec<EditCase>,
    assist: Vec<AssistCase>,
    prompts: Prompts,
}

#[derive(Deserialize)]
struct DiffCase {
    old: String,
    new: String,
    diff: Vec<String>,
}

#[derive(Deserialize)]
struct EditCase {
    prefix: String,
    selected: String,
    suffix: String,
    model: String,
    language: String,
    only_one_insertion: bool,
    overridden: bool,
    answer: String,
    request: Value,
    diff: Vec<String>,
}

#[derive(Deserialize)]
struct AssistCase {
    text: String,
    language: String,
    /// The kind, the first and last line, the line of the code lens, the title and the prompt.
    targets: Vec<(String, usize, usize, usize, String, String)>,
}

#[derive(Deserialize)]
struct Prompts {
    diagnostic: String,
    next: String,
}

#[tokio::test]
async fn compares_arriving_lines_like_2x() {
    for case in fixture::<Fixture>("edit.json").stream_diff {
        let lines = |text: &str| -> Vec<String> { text.split('\n').map(str::to_owned).collect() };
        let new_lines = stream::iter(lines(&case.new).into_iter().map(Ok)).boxed();
        let diff = signed_stream(stream_diff(lines(&case.old), new_lines)).await.unwrap();
        assert_eq!(diff, case.diff, "\n{}\n---\n{}", case.old, case.new);
    }
}

#[tokio::test]
async fn edits_like_2x() {
    for (at, case) in fixture::<Fixture>("edit.json").edits.into_iter().enumerate() {
        let llm = ScriptedLlm::new([case.answer]).with_model(&case.model);
        let request =
            EditRequest { user_input: "Improve it", prefix: &case.prefix, code_to_edit: &case.selected, suffix: &case.suffix, language: &case.language };
        let messages = case.overridden.then(|| vec![ChatMessage::user("Do it")]);
        let diff = stream_diff_lines(&llm, &request, messages, case.only_one_insertion, CancellationToken::new()).await.unwrap();
        assert_eq!(signed_stream(diff).await.unwrap(), case.diff, "case {at}");

        let [sent] = llm.requests().try_into().unwrap();
        let sent_request = sent.prompt.map_or_else(|| json!(sent.messages), Value::from);
        if js::trim(&case.selected).is_empty() {
            // The template for an insertion had the indentation of its source code in 2.x.
            let trimmed = |request: Value| request.as_str().map(|text| text.lines().map(js::trim).collect::<Vec<_>>().join("\n"));
            assert_eq!(trimmed(sent_request), trimmed(case.request), "case {at}");
        } else {
            assert_eq!(sent_request, case.request, "case {at}");
        }
        assert_eq!(sent.options.prediction.unwrap().content, json!(case.selected));
    }
}

#[test]
fn finds_assist_targets_like_2x() {
    let fixture = fixture::<Fixture>("edit.json");
    for case in fixture.assist {
        let kind = |kind| match kind {
            AssistKind::EmptyFile => "emptyFile",
            AssistKind::Stub => "stub",
            AssistKind::Todo => "todo",
            AssistKind::Diagnostic => "diagnostic",
        };
        let targets: Vec<_> = find_assist_targets(&case.text, &case.language)
            .into_iter()
            .map(|target| (kind(target.kind).to_owned(), target.start_line, target.end_line, target.lens_line, target.title.to_owned(), target.prompt))
            .collect();
        assert_eq!(targets, case.targets, "\n{}", case.text);
    }
    assert_eq!(diagnostic_prompt("x is 1"), fixture.prompts.diagnostic);
    assert_eq!(next_edit_prompt(&"é".repeat(400)), fixture.prompts.next);
}

fn request(code: &str) -> EditRequest<'_> {
    EditRequest { user_input: "Improve it", prefix: "", code_to_edit: code, suffix: "", language: "" }
}

#[tokio::test(start_paused = true)]
async fn stops_the_model_with_the_stream() {
    let llm = ScriptedLlm::new(["one\ntwo\nthree\nfour\n".repeat(20)]).with_delay(Duration::from_secs(1));
    let mut diff = stream_diff_lines(&llm, &request("one\n2"), None, false, CancellationToken::new()).await.unwrap();
    assert_eq!(diff.next().await.unwrap().unwrap(), DiffLine { kind: DiffLineType::Same, line: "one".into() });
    assert_eq!(llm.open_requests(), 1);
    drop(diff);
    assert_eq!(llm.open_requests(), 0);
}

#[tokio::test(start_paused = true)]
async fn ends_with_an_error_when_cancelled() {
    let llm = ScriptedLlm::new(["one\ntwo\nthree\nfour\n".repeat(20)]).with_delay(Duration::from_secs(1));
    let cancel = CancellationToken::new();
    let mut diff = stream_diff_lines(&llm, &request("one\n2"), None, false, cancel.clone()).await.unwrap();
    assert!(diff.next().await.unwrap().is_ok());
    cancel.cancel();
    // Not an end, which would count the rest of the old lines as removed.
    let rest: Vec<_> = diff.collect().await;
    assert_eq!(rest.last().unwrap().as_ref().unwrap_err().to_string(), "cancelled");
    assert!(!rest.iter().flatten().any(|line| line.kind == DiffLineType::Old && line.line == "2"));
    assert_eq!(llm.open_requests(), 0);
}

#[tokio::test]
async fn leaves_out_what_the_model_thinks() {
    // 2.x wrote it into the file.
    let thinking: ChatMessage = serde_json::from_value(json!({"role": "thinking", "content": "Let me see.\n"})).unwrap();
    let items = [thinking, ChatMessage::assistant("a\nb")].map(|message| Ok(knox_types::ChatStreamItem::Chunk(message)));
    let lines: Vec<String> = lines::stream_lines(lines::chat_text(stream::iter(items).boxed())).map(Result::unwrap).collect().await;
    assert_eq!(lines, ["a", "b"]);
}
