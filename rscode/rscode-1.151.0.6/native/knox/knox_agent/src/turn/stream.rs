// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! One answer of the model (`collectAssistantTurn` in `core/agent/loop.ts`).

use super::agent_loop::{LoopHost, LoopOptions};
use super::calls::CallPieces;
use super::history::History;
use super::retry::is_transient;
use anyhow::Result;
use futures::StreamExt;
use knox_llm::text_tools::hydrate;
use knox_types::protocol::events::{ChatTurnEvent, StreamRetry};
use knox_types::{AssistantMessage, CancellationToken, ChatMessage, ChatStreamItem, CompletionOptions, Llm, MessageContent, Tool};
use knox_util::js;
use std::sync::Arc;

pub(super) struct Rounds<'a> {
    pub llm: Arc<dyn Llm>,
    pub host: &'a dyn LoopHost,
    pub options: &'a LoopOptions,
    pub cancel: &'a CancellationToken,
}

/// What has come of an answer.
#[derive(Default)]
struct Partial {
    text: String,
    calls: CallPieces,
    has_shown: bool,
}

impl Rounds<'_> {
    /// Streams the next answer. A stream that breaks for a passing reason starts again from nothing, so that half a call never runs. After a
    /// cancellation this returns what there is, whether or not the provider has noticed.
    pub async fn next(&self, history: &mut History<'_>, tools: Vec<Tool>) -> Result<AssistantMessage> {
        let retry = &self.options.retry;
        let max_attempts = retry.max_attempts.max(1);
        let fallback = |attempt| self.options.fallback.as_ref().filter(|_| retry.uses_fallback(attempt));
        let mut partial = Partial::default();
        for attempt in 1..=max_attempts {
            partial = Partial::default();
            let streamed = self.cancel.run_until_cancelled(self.stream(fallback(attempt).unwrap_or(&self.llm), history, &tools, &mut partial)).await;
            let error = match streamed {
                None | Some(Ok(())) => break,
                Some(Err(_)) if self.cancel.is_cancelled() => break,
                Some(Err(error)) if attempt == max_attempts || !is_transient(&error) => return Err(error),
                Some(Err(error)) => error,
            };
            let delay = retry.delay(attempt, &error, fastrand::f64());
            self.host.emit(ChatTurnEvent::Retry(StreamRetry {
                attempt: attempt + 1,
                max_attempts,
                delay_ms: delay.as_millis() as u64,
                error: js::truncate(&error.to_string(), 300).into(),
                using_fallback: fallback(attempt + 1).is_some(),
                discarded_partial: partial.has_shown,
            }));
            if self.cancel.run_until_cancelled(tokio::time::sleep(delay)).await.is_none() {
                break;
            }
        }
        let (content, calls) = hydrate(&partial.text, partial.calls.finish());
        Ok(AssistantMessage { content: content.into(), tool_calls: (!calls.is_empty()).then_some(calls), ..Default::default() })
    }

    async fn stream(&self, llm: &Arc<dyn Llm>, history: &mut History<'_>, tools: &[Tool], partial: &mut Partial) -> Result<()> {
        let options = CompletionOptions { tools: (!tools.is_empty()).then(|| tools.to_vec()), ..self.options.completion.clone() };
        let mut stream = llm.stream_chat(history.messages.clone(), self.cancel.clone(), options).await?;
        while let Some(item) = stream.next().await {
            // The provider may have more that is ready.
            if self.cancel.is_cancelled() {
                break;
            }
            match item? {
                ChatStreamItem::Chunk(chunk) => {
                    partial.has_shown = true;
                    if let ChatMessage::Assistant(message) = &chunk {
                        if let MessageContent::Text(text) = &message.content {
                            partial.text += text;
                        }
                        message.tool_calls.iter().flatten().for_each(|piece| partial.calls.push(piece.clone()));
                    }
                    self.host.emit(ChatTurnEvent::Chunk(chunk));
                }
                ChatStreamItem::Done(log) => {
                    if let Some(tokens) = log.usage.as_ref().and_then(|usage| usage.prompt_tokens).filter(|tokens| *tokens > 0) {
                        history.observe_usage(tokens, tools);
                    }
                    self.host.emit(ChatTurnEvent::PromptLog(log));
                }
            }
        }
        Ok(())
    }
}
