// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A chat request with a look at its answer (the second half of `core/llm/streamChat.ts`).

use super::{Jev, Judgment, LOG, prompt_log};
use anyhow::Result;
use async_stream::try_stream;
use futures::StreamExt;
use knox_types::{CancellationToken, ChatMessage, ChatStream, ChatStreamItem, CompletionOptions, Llm};
use knox_util::redact::redact_secrets;

impl Jev {
    /// Streams the answer of `model`. What Jev has to warn about comes as a last chunk, and the log at the end has the judgments
    /// in it but no secrets. `turn` is the judgment that [`Self::judge_turn`] made, with the skill that the turn was given.
    pub async fn stream_chat(
        &self,
        model: &dyn Llm,
        messages: Vec<ChatMessage>,
        options: CompletionOptions,
        turn: Option<(Judgment, Option<String>)>,
        cancel: CancellationToken,
    ) -> Result<ChatStream> {
        let mut answer = model.stream_chat(messages.clone(), cancel.clone(), options).await?;
        let jev = self.clone();
        Ok(try_stream! {
            while let Some(item) = answer.next().await {
                let mut log = match item? {
                    ChatStreamItem::Done(log) => log,
                    chunk => {
                        yield chunk;
                        continue;
                    }
                };
                let review = if cancel.is_cancelled() {
                    None
                } else {
                    // The answer is there, so whatever goes wrong now does not matter to the user.
                    jev.review(&messages, &log.completion, &cancel).await.inspect_err(|error| LOG.warn(format!("the answer was not checked: {error}"))).ok()
                };
                if let Some(warning) = review.as_ref().and_then(super::Review::warning) {
                    yield ChatStreamItem::Chunk(ChatMessage::assistant(format!("\n\n{warning}")));
                }
                let (judgment, skill) = turn.as_ref().map_or((None, None), |(judgment, skill)| (Some(judgment), skill.as_deref()));
                log.jev = prompt_log(judgment, skill, review.as_ref());
                log.prompt = redact_secrets(&log.prompt).into_owned();
                log.completion = redact_secrets(&log.completion).into_owned();
                yield ChatStreamItem::Done(log);
            }
        }
        .boxed())
    }
}
