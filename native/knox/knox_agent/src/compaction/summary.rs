// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Summaries of the older messages of a chat: the important lines of each one, or what a model makes of them.

use super::loop_state::{job_ids, looks_like_build_log, summarize_build_log};
use super::relevance::role_name;
use knox_llm::messages::{content::render, markers, tokens::count_tokens};
use knox_shell::build::oops::{format_oops, parse_oops};
use knox_shell::build::qemu_monitor::{format_qemu_monitor, parse_qemu_monitor};
use knox_types::{CancellationToken, ChatMessage, CompletionOptions, Llm};
use knox_util::{js, log::Logger};
use std::collections::HashSet;
use std::time::Duration;

const LOG: Logger = Logger("Compaction");

fn cut(text: &str, max: usize, end: &str) -> String {
    if js::len(text) > max { format!("{}{end}", js::truncate(text, max)) } else { text.to_owned() }
}

/// The important lines of a message in about `max_chars` UTF-16 units (`heuristicSummarize`).
pub(super) fn summarize_message(message: &ChatMessage, max_chars: usize) -> String {
    let text = render(message);
    if js::len(&text) <= max_chars {
        return text.into_owned();
    }
    let summary = match message {
        ChatMessage::User { .. } => summarize_user(&text),
        ChatMessage::Assistant(_) => summarize_assistant(&text, max_chars),
        ChatMessage::Tool(_) => summarize_tool(&text, max_chars),
        ChatMessage::Thinking(_) => return cut(&text, max_chars.min(200), "..."),
        ChatMessage::System { .. } => return cut(&text, max_chars, "..."),
    };
    cut(&summary, max_chars, "...")
}

/// The first sentence, which is mostly the request, and which files and how much code came with it.
fn summarize_user(text: &str) -> String {
    let first = re!(r"^[^.!?\n]+[.!?]?").find(text);
    let mut parts = vec![first.map_or_else(|| js::truncate(text, 150), |found| js::trim(found.as_str())).to_owned()];
    let files = file_references(text);
    if !files.is_empty() {
        parts.push(format!("[Files: {}]", files.join(", ")));
    }
    if text.contains("```") {
        parts.push(format!("[Included {} code block(s)]", text.matches("```").count() / 2));
    }
    parts.join("\n")
}

fn file_references(text: &str) -> Vec<&str> {
    let mut files: Vec<&str> = Vec::new();
    for found in re!(r#"(?m)(?:^|\s|["'`(])([a-zA-Z0-9_\-./]+\.[a-zA-Z]{1,10})(?:\s|["'`)]|$|:)"#).captures_iter(text) {
        let file = found.get(1).map_or("", |file| file.as_str());
        if file.len() > 3 && !files.contains(&file) {
            files.push(file);
        }
    }
    files.truncate(10);
    files
}

/// The first paragraph, the first line of each code block and the last bullet points, which are often the conclusion.
fn summarize_assistant(text: &str, max_chars: usize) -> String {
    let paragraph = text.split("\n\n").next().unwrap_or_default();
    let mut parts = vec![cut(paragraph, max_chars / 2, "...")];
    let code: Vec<String> = re!(r"```(\w*)\n([\s\S]*?)```")
        .captures_iter(text)
        .map(|block| {
            let language = if block[1].is_empty() { "code" } else { &block[1] };
            format!("  [{language}] {}", js::trim(&block[2]).split('\n').next().unwrap_or_default())
        })
        .collect();
    if !code.is_empty() {
        parts.push("[Code changes:]".into());
        parts.extend(code.iter().take(5).cloned());
        if code.len() > 5 {
            parts.push(format!("  ...and {} more", code.len() - 5));
        }
    }
    let bullets: Vec<&str> = text.split('\n').filter(|line| re!(r"^\s*[-*]\s").is_match(line)).collect();
    parts.extend(bullets[bullets.len().saturating_sub(3)..].iter().map(|line| (*line).to_owned()));
    parts.join("\n")
}

/// The first lines, which mostly say how it went, and the errors. Of a build or a kernel, what went wrong.
fn summarize_tool(text: &str, max_chars: usize) -> String {
    if looks_like_build_log(text) {
        return summarize_build_log(text, max_chars);
    }
    let (oops, monitor) = (parse_oops(text), parse_qemu_monitor(text));
    if oops.is_some() || monitor.is_some() {
        let jobs = job_ids(text, 8);
        let jobs = (!jobs.is_empty()).then(|| format!("job_id: {}", jobs.join(", ")));
        let parts = [oops.as_ref().map(format_oops), monitor.as_ref().map(format_qemu_monitor), jobs];
        return parts.into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n");
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let header = lines[..lines.len().min(3)].join("\n");
    let has = |line: &str, words: &[&str]| {
        let line = line.to_lowercase();
        words.iter().any(|word| line.contains(word))
    };
    if has(text, &["error", "failed"]) {
        let errors: Vec<&str> = lines.iter().copied().filter(|line| has(line, &["error", "failed", "exception"])).take(5).collect();
        return format!("{header}\n[Error detected]\n{}", errors.join("\n"));
    }
    if lines.len() > 5 { format!("{header}\n[...{} more lines of output]", lines.len() - 3) } else { text.to_owned() }
}

fn is_protected_system(message: &ChatMessage) -> bool {
    matches!(message, ChatMessage::System { content } if markers::is_protected(content))
}

/// One line per message, up to `max_chars` (`buildConversationSummary`).
pub(super) fn summarize_heuristically(messages: &[ChatMessage], max_chars: usize) -> String {
    let mut summary = markers::CONVERSATION_SUMMARY.to_owned();
    let mut left = max_chars.saturating_sub(js::len(&summary));
    for message in messages.iter().filter(|message| !is_protected_system(message)) {
        let text = summarize_message(message, left.min(300));
        let line = format!("- {}: {}", role_name(message), text.split('\n').next().unwrap_or_default());
        let Some(rest) = left.checked_sub(js::len(&line)) else { break };
        summary.extend(["\n", &line]);
        left = rest;
    }
    summary
}

/// The messages as text for a model. A long one is cut, so that a single tool result does not take all the space.
fn transcript(messages: &[ChatMessage], max_tokens: usize) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut tokens = 0;
    for message in messages.iter().filter(|message| !is_protected_system(message)) {
        let mut body = render(message).into_owned();
        match message {
            ChatMessage::Assistant(_) if !message.tool_calls().is_empty() => {
                let names = message.tool_calls().iter().filter_map(|call| call.function.as_ref()?.name.as_deref());
                let names = names.filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ");
                body = js::trim(&format!("{body}\n[tool_calls: {names}]")).to_owned();
            }
            ChatMessage::Tool(result) => body = format!("[tool_result {}] {body}", result.tool_call_id),
            _ => {}
        }
        let (body_tokens, limit) = (count_tokens(&body), (max_tokens / 4).max(200));
        if body_tokens > limit {
            let length = (js::len(&body) as f64 * (limit as f64 / body_tokens as f64)).floor() as usize;
            body = format!("{}…", js::truncate(&body, length.max(100)));
        }
        let line = format!("{}: {body}", role_name(message).to_uppercase());
        tokens += count_tokens(&line) + 4;
        if tokens > max_tokens {
            if lines.is_empty() {
                lines.push(format!("{}…", js::truncate(&line, 500)));
            }
            break;
        }
        lines.push(line);
    }
    lines.join("\n\n")
}

pub(super) struct SummaryLimits {
    pub summary_tokens: usize,
    pub input_tokens: usize,
    pub time: Duration,
}

/// Lets a model write the summary. `None` when it fails, takes too long or says nothing, so that the caller summarizes itself.
pub(super) async fn summarize_with_model(llm: &dyn Llm, messages: &[ChatMessage], limits: &SummaryLimits, cancel: &CancellationToken) -> Option<String> {
    let transcript = transcript(messages, limits.input_tokens);
    if js::trim(&transcript).is_empty() {
        return None;
    }
    let max_chars = (limits.summary_tokens * 4).max(200);
    let prompt = format!(
        "You are compacting an earlier portion of a coding-agent conversation.
Write a concise summary that preserves:
- User goals and constraints
- Key decisions and file/symbol names
- Tool actions taken and their outcomes (success/failure)
- Last compiler/linker errors (file:line) and verifyCommand
- Active job_id values and QEMU/GDB session descriptors
- The current Task Execution Plan
- Last failing test name
- Last user intent sentence and last mutated file path
- Last recipe decision line, if any
- Open questions or unfinished work
Do NOT invent facts. Do NOT include the full tool output.
Stay under ~{} tokens (~{max_chars} characters).
Return plain text only (no markdown fencing).

Conversation to summarize:
{transcript}",
        limits.summary_tokens
    );
    let request = llm.complete(prompt, cancel.clone(), CompletionOptions::default());
    let text = match tokio::time::timeout(limits.time, request).await {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => {
            LOG.warn(format_args!("The model did not summarize the chat: {error:#}"));
            return None;
        }
        Err(_) => {
            LOG.warn("The model took too long to summarize the chat");
            return None;
        }
    };
    let text = js::trim(&text);
    (!text.is_empty()).then(|| format!("{}\n{}", markers::CONVERSATION_SUMMARY, cut(text, max_chars, "…")))
}

/// Tokens that a cut to `max_chars` saves, with the cut text, for a message that still does not fit.
pub(super) fn cut_message(message: &ChatMessage, tokens: usize, max_chars: usize) -> Option<(ChatMessage, usize)> {
    let summary = summarize_message(message, max_chars);
    let saved = tokens.checked_sub(count_tokens(&summary) + 4).filter(|saved| *saved > 20)?;
    let mut message = message.clone();
    match &mut message {
        ChatMessage::User { content } => *content = summary.into(),
        ChatMessage::Assistant(message) => message.content = summary.into(),
        ChatMessage::Thinking(message) => message.content = summary.into(),
        ChatMessage::System { content } => *content = summary,
        ChatMessage::Tool(message) => message.content = summary,
    }
    Some((message, saved))
}

/// Without doubles, in the order they were found.
pub(super) fn unique<'a>(items: impl Iterator<Item = &'a str>, max: usize) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    items.filter(|item| !item.is_empty() && seen.insert(*item)).take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{ScriptedLlm, gcc_log};

    const LIMITS: SummaryLimits = SummaryLimits { summary_tokens: 100, input_tokens: 2000, time: Duration::from_millis(50) };

    #[tokio::test(start_paused = true)]
    async fn marks_the_summary_of_a_model() {
        let llm = ScriptedLlm::new(["User asked for auth; assistant added JWT."]);
        let messages = [ChatMessage::user("Add auth"), ChatMessage::assistant("Added JWT middleware")];
        let summary = summarize_with_model(&llm, &messages, &LIMITS, &CancellationToken::new()).await;
        assert_eq!(summary.as_deref(), Some("[Conversation Summary]\nUser asked for auth; assistant added JWT."));
    }

    #[tokio::test(start_paused = true)]
    async fn gives_up_on_a_slow_model() {
        let llm = ScriptedLlm::new(["late"]).with_delay(Duration::from_secs(1));
        let messages = [ChatMessage::user("hi"), ChatMessage::assistant("yo")];
        assert_eq!(summarize_with_model(&llm, &messages, &LIMITS, &CancellationToken::new()).await, None);
        // The request stopped with it.
        assert_eq!(llm.open_requests(), 0);
    }

    #[test]
    fn leaves_protected_system_messages_out() {
        let messages =
            [ChatMessage::system("## Relevant Memory Context\n[pinned] secret"), ChatMessage::user("do the thing"), ChatMessage::assistant("did the thing")];
        assert_eq!(summarize_heuristically(&messages, 1500), "[Conversation Summary]\n- user: do the thing\n- assistant: did the thing");
    }

    #[test]
    fn counts_the_files_of_a_build_and_keeps_its_errors() {
        let summary = summarize_message(&ChatMessage::tool("t", gcc_log()), 500);
        assert!(summary.contains("make: 40 files") && summary.contains("mm/filemap.c") && summary.contains("copy_to_user"), "{summary}");
    }
}
