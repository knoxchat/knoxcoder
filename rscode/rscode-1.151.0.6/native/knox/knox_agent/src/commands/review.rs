// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/review`: feedback on the code of the last message, or on the changes with `--diff` (`review.ts`).

use super::{Call, Output};
use async_stream::try_stream;
use futures::StreamExt;
use knox_types::{ChatMessage, MessageContent, MessagePart};
use knox_util::js;

const PROMPT: &str = "
     Review the following code, focusing on Readability, Maintainability, Code Smells, Speed, and Memory Performance. Provide feedback with these guidelines:

     Tone: Friendly casual tone of a fellow engineer, ensure the feedback is clear and focused on practical improvements.
     Orderly Analysis: Address the code sequentially, from top to bottom, to ensure a thorough review without skipping any parts.
     Descriptive Feedback: Avoid referencing line numbers directly, as they may vary. Instead, describe the code sections or specific constructs that need attention, explaining the reasons clearly.
     Provide Examples: For each issue identified, offer an example of how the code could be improved or rewritten for better clarity, performance, or maintainability.
     Your response should be structured to first identify the issue, then explain why it’s a problem, and finally, offer a solution with example code.";

/// The text of the last message of the user, with its parts one after the other.
fn last_of_user(history: &[ChatMessage]) -> String {
    let content = history.iter().rev().find_map(|message| if let ChatMessage::User { content } = message { Some(content) } else { None });
    match content {
        None => String::new(),
        Some(MessageContent::Text(text)) => text.clone(),
        Some(MessageContent::Parts(parts)) => {
            parts.iter().filter_map(|part| if let MessagePart::Text { text } = part { Some(text.as_str()) } else { None }).collect()
        }
    }
}

pub fn run(call: Call) -> Output {
    try_stream! {
        let code = if call.input.contains("--diff") {
            let diff = call.cx.ide.diff(true).await?;
            if diff.is_empty() {
                yield "No changes detected in git diff. Stage or modify some files first.".to_string();
                return;
            }
            diff.join("\n")
        } else {
            last_of_user(&call.cx.history).replacen("\\review", "", 1)
        };
        if js::trim(&code).is_empty() {
            yield "No code to review. Provide code in the chat or use `/review --diff` to review git changes.".to_string();
            return;
        }
        let mut answer = call.ask(vec![ChatMessage::user(format!("{PROMPT} \r\n {code}"))]).await?;
        while let Some(chunk) = answer.next().await.transpose()? {
            yield chunk;
        }
    }
    .boxed()
}
