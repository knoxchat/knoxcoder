// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Server-sent events of chat streams (`pkg/fetch/stream.ts`, `core/llm/stream.ts` and the stream of the OpenAI SDK).

use super::error::{LlmError, LlmErrorKind, root_cause, truthy};
use anyhow::Result;
use async_stream::try_stream;
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use knox_types::CancellationToken;
use knox_util::i18n::t_with;
use knox_util::{i18n::t, js};
use reqwest::Response;
use serde_json::Value;

/// How to treat a line that cannot be read, and an `event: error`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// Each `data:` line stands alone. A malformed one is skipped, because it must not end the rest of the answer.
    Lines,
    /// Whole events, as the OpenAI SDK reads them: malformed JSON is an error, and `event: error` is one too.
    Events,
}

/// Cuts bytes into lines at `\n`, `\r\n` and `\r`, wherever the chunks end.
#[derive(Debug, Default)]
struct Lines {
    pending: Vec<u8>,
    after_cr: bool,
    started: bool,
}

impl Lines {
    fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        let mut lines = Vec::new();
        for &byte in chunk {
            let after_cr = std::mem::replace(&mut self.after_cr, byte == b'\r');
            match byte {
                b'\n' if after_cr => {}
                b'\n' | b'\r' => lines.push(self.take()),
                _ => self.pending.push(byte),
            }
        }
        lines
    }

    fn take(&mut self) -> String {
        let bytes = std::mem::take(&mut self.pending);
        let line = String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
        let first = !std::mem::replace(&mut self.started, true);
        match line.strip_prefix('\u{feff}') {
            Some(rest) if first => rest.to_string(),
            _ => line,
        }
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Item {
    Data(Value),
    End,
}

/// One line of a stream read as [`Reading::Lines`] (`parseSseLine`). Comments and pings must not end the stream.
pub(crate) fn parse_line(line: &str) -> Result<Option<Item>, LlmError> {
    let Some(payload) = line.strip_prefix("data:") else { return Ok(None) };
    match payload.trim() {
        "" => return Ok(None),
        "[DONE]" => return Ok(Some(Item::End)),
        _ => {}
    }
    let Ok(data) = serde_json::from_str::<Value>(payload) else { return Ok(None) };
    if let Some(error) = data.get("error").filter(|error| truthy(error)) {
        return Err(LlmError {
            code: error_code(error),
            ..LlmError::new(LlmErrorKind::Response, t_with("errorStreamingResponse", &[("error", &error_text(error))]))
        });
    }
    Ok(truthy(&data).then_some(Item::Data(data)))
}

/// The readable part of a provider's error value.
fn error_text(error: &Value) -> String {
    match error {
        Value::String(text) => text.clone(),
        _ => error.get("message").and_then(Value::as_str).filter(|message| !message.is_empty()).map_or_else(|| error.to_string(), str::to_string),
    }
}

pub(crate) fn error_code(error: &Value) -> Option<String> {
    match error.get("code")? {
        Value::String(code) => Some(code.clone()),
        Value::Number(code) => Some(code.to_string()),
        _ => None,
    }
}

/// Collects lines into events for [`Reading::Events`].
#[derive(Debug, Default)]
struct Events {
    event: Option<String>,
    data: Vec<String>,
}

impl Events {
    fn line(&mut self, line: &str) -> Result<Option<Item>, LlmError> {
        if line.is_empty() {
            return self.finish();
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = Some(value.to_string()),
            "data" => self.data.push(value.to_string()),
            // A comment starts with the colon; ids and retry times mean nothing here.
            _ => {}
        }
        Ok(None)
    }

    fn finish(&mut self) -> Result<Option<Item>, LlmError> {
        let (event, data) = (self.event.take(), std::mem::take(&mut self.data).join("\n"));
        if event.is_none() && data.is_empty() {
            return Ok(None);
        }
        if data.trim() == "[DONE]" {
            return Ok(Some(Item::End));
        }
        let data: Value = serde_json::from_str(&data).map_err(|error| LlmError {
            cause: Some(error.to_string()),
            ..LlmError::new(LlmErrorKind::Response, "Error reading response: malformed server-sent event JSON.")
        })?;
        let error = data.get("error").filter(|error| truthy(error));
        if error.is_some() || event.as_deref() == Some("error") {
            let error = error.unwrap_or(&data);
            return Err(LlmError { code: error_code(error), ..LlmError::new(LlmErrorKind::Response, api_error_message(None, Some(error), None)) });
        }
        Ok(Some(Item::Data(data)))
    }
}

/// `APIError.makeMessage` of the OpenAI SDK: `402 No credits`.
pub(crate) fn api_error_message(status: Option<u16>, error: Option<&Value>, text: Option<&str>) -> String {
    let message = match error.filter(|error| truthy(error)) {
        Some(error) => match error.get("message").filter(|message| truthy(message)) {
            Some(Value::String(message)) => Some(message.clone()),
            Some(message) => js::stringify(message).ok(),
            None => js::stringify(error).ok(),
        },
        None => text.filter(|text| !text.is_empty()).map(str::to_string),
    };
    match (status, message) {
        (Some(status), Some(message)) => format!("{status} {message}"),
        (Some(status), None) => format!("{status} status code (no body)"),
        (None, Some(message)) => message,
        (None, None) => "(no status code or body)".into(),
    }
}

/// The error of a body that broke off. Its text is Node's, which the agent's retry rules know.
pub(crate) fn body_error(error: &reqwest::Error) -> LlmError {
    let cause = root_cause(error);
    let error = if error.is_timeout() {
        LlmError::new(LlmErrorKind::Timeout, "Request timed out.")
    } else {
        LlmError::new(LlmErrorKind::Connection, "Premature close")
    };
    LlmError { cause: Some(cause), ..error }
}

/// The JSON values of a response. Ends at `[DONE]` or with the body; ends with an error when cancelled.
pub fn stream(response: Response, reading: Reading, cancel: CancellationToken) -> BoxStream<'static, Result<Value>> {
    try_stream! {
        if response.status() != 200 {
            let (status, headers) = (response.status().as_u16(), response.headers().clone());
            let text = response.text().await.map_err(|error| body_error(&error))?;
            let message = if text.is_empty() { t("noResponseBody") } else { text };
            Err(LlmError::status(status, message, &headers))?;
            return;
        }
        let mut body = Box::pin(chunks(response, cancel));
        let mut lines = Lines::default();
        let mut events = Events::default();
        let mut read = |line: &str| match reading {
            Reading::Lines => parse_line(line),
            Reading::Events => events.line(line),
        };
        while let Some(chunk) = body.next().await {
            for line in lines.push(&chunk?) {
                match read(&line)? {
                    Some(Item::Data(data)) => yield data,
                    Some(Item::End) => return,
                    None => {}
                }
            }
        }
        // The last event counts without its blank line, and the last line without its end.
        for line in [lines.take(), String::new()] {
            if let Some(Item::Data(data)) = read(&line)? {
                yield data;
            }
        }
    }
    .boxed()
}

fn chunks(response: Response, cancel: CancellationToken) -> impl Stream<Item = Result<bytes::Bytes, LlmError>> {
    async_stream::stream! {
        let mut body = response.bytes_stream();
        loop {
            let chunk = tokio::select! {
                biased;
                () = cancel.cancelled() => Some(Err(LlmError::cancelled())),
                chunk = body.next() => chunk.map(|chunk| chunk.map_err(|error| body_error(&error))),
            };
            let Some(chunk) = chunk else { break };
            let failed = chunk.is_err();
            yield chunk;
            if failed {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(reading: Reading, text: &str) -> Vec<Result<Value, String>> {
        // Every way to cut the bytes gives the same result.
        let whole = read_chunks(reading, &[text.as_bytes()]);
        for size in [1, 2, 7] {
            assert_eq!(read_chunks(reading, &text.as_bytes().chunks(size).collect::<Vec<_>>()), whole);
        }
        whole
    }

    fn read_chunks(reading: Reading, chunks: &[&[u8]]) -> Vec<Result<Value, String>> {
        let (mut lines, mut events, mut out) = (Lines::default(), Events::default(), Vec::new());
        let mut all: Vec<String> = chunks.iter().flat_map(|chunk| lines.push(chunk)).collect();
        all.extend([lines.take(), String::new()]);
        for line in all {
            match if reading == Reading::Lines { parse_line(&line) } else { events.line(&line) } {
                Ok(Some(Item::Data(data))) => out.push(Ok(data)),
                Ok(Some(Item::End)) => return out,
                Ok(None) => {}
                Err(error) => {
                    out.push(Err(error.message));
                    return out;
                }
            }
        }
        out
    }

    #[test]
    fn a_ping_is_not_the_end_of_the_stream() {
        for line in [": ping", ": ping - 2026-08-16", ": OPENROUTER PROCESSING", ": keep-alive", "event: message", "data: ", "data: {not-json"] {
            assert_eq!(parse_line(line), Ok(None), "{line}");
        }
        assert_eq!(parse_line("data: [DONE]"), Ok(Some(Item::End)));
        assert_eq!(parse_line("data:[DONE]"), Ok(Some(Item::End)));
        let chunk = json!({"choices": [{"delta": {"content": "hi"}}]});
        assert_eq!(parse_line(&format!("data: {chunk}")), Ok(Some(Item::Data(chunk))));
    }

    #[test]
    fn provider_errors_are_surfaced() {
        let message = |line: &str| parse_line(line).unwrap_err().message;
        assert_eq!(message(r#"data: {"error":"rate limited"}"#), "Error streaming response: rate limited");
        assert_eq!(message(r#"data: {"error":{"message":"No credits","code":402}}"#), "Error streaming response: No credits");
        assert_eq!(parse_line(r#"data: {"error":null}"#), Ok(Some(Item::Data(json!({"error": null})))));
    }

    /// The expected values are what the TypeScript version (OpenAI SDK 7.82.1 and `streamSse`) gave for the same bytes.
    #[test]
    fn both_readings_of_the_same_bytes() {
        let a = || Ok(json!({"choices": [{"delta": {"content": "a"}}]}));
        let b = || Ok(json!({"choices": [{"delta": {"content": "b"}}]}));
        let error = |text: &str| Err(text.to_string());
        const A: &str = r#"data: {"choices":[{"delta":{"content":"a"}}]}"#;
        const B: &str = r#"data: {"choices":[{"delta":{"content":"b"}}]}"#;
        for (text, events, lines) in [
            (format!("{A}\n\n{B}"), vec![a(), b()], vec![a(), b()]),
            (format!("{A}\n\n{B}\n"), vec![a(), b()], vec![a(), b()]),
            (format!("{A}\r\n\r\ndata: [DONE]\r\n\r\n"), vec![a()], vec![a()]),
            (format!("{A}\r\rdata: [DONE]\r\r"), vec![a()], vec![a()]),
            ("data: {\"choices\":[{\"delta\":\ndata: {\"content\":\"a\"}}]}\n\n".into(), vec![a()], vec![]),
            (format!(": OPENROUTER PROCESSING\n\n{A}\n\n: ping\n\ndata: [DONE]\n\n{B}\n\n"), vec![a()], vec![a()]),
            ("event: error\ndata: {\"message\":\"evt\"}\n\n".into(), vec![error("evt")], vec![Ok(json!({"message": "evt"}))]),
            ("data: {\"error\":\"str\"}\n\n".into(), vec![error("\"str\"")], vec![error("Error streaming response: str")]),
            ("data: {\"error\":{\"code\":5}}\n\n".into(), vec![error("{\"code\":5}")], vec![error("Error streaming response: {\"code\":5}")]),
            ("data: {\"error\":null,\"x\":1}\n\n".into(), vec![Ok(json!({"error": null, "x": 1}))], vec![Ok(json!({"error": null, "x": 1}))]),
            ("{\"error\":{\"message\":\"json not sse\"}}".into(), vec![], vec![]),
            (format!("{A}\n{B}\n\n"), vec![error("Error reading response: malformed server-sent event JSON.")], vec![a(), b()]),
            (format!("\u{feff}{A}\n\n"), vec![a()], vec![a()]),
            ("data: {\"x\":\"é😀\"}\n\n".into(), vec![Ok(json!({"x": "é😀"}))], vec![Ok(json!({"x": "é😀"}))]),
        ] {
            assert_eq!(read(Reading::Events, &text), events, "events of {text:?}");
            assert_eq!(read(Reading::Lines, &text), lines, "lines of {text:?}");
        }
    }

    #[test]
    fn messages_of_the_openai_sdk() {
        let message = |status, json: Value, text| api_error_message(status, Some(&json), text);
        assert_eq!(message(Some(402), json!({"message": "no money"}), None), "402 no money");
        assert_eq!(message(Some(404), json!({"detail": "nf"}), None), "404 {\"detail\":\"nf\"}");
        assert_eq!(message(Some(404), json!("text only"), None), "404 \"text only\"");
        assert_eq!(api_error_message(Some(401), None, Some("plain text")), "401 plain text");
        assert_eq!(api_error_message(Some(403), None, Some("")), "403 status code (no body)");
    }
}
