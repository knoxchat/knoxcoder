// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/issue`: writes an issue for GitHub and links to its form there (`draftIssue.ts`).

use super::{Call, Output};
use async_stream::try_stream;
use futures::StreamExt;
use knox_config::text::unquote;
use knox_types::{ChatMessage, CompletionOptions};
use knox_util::i18n::t;
use knox_util::js;

const TITLE_TOKENS: u64 = 20;

fn body_prompt(input: &str, title: &str) -> String {
    format!(
        "You will be asked to generate the body of a GitHub issue given a user request. You should follow these rules:
- Be descriptive but do not make up details
- If the the user request includes any code snippets that are relevant, reference them in code blocks
- Describe step by step how to reproduce the problem
- Describe the ideal solution to the problem
- Describe the expected behavior after the issue has been resolved
- This issue will be read by a team member
- Use markdown formatting, but you do not need to surround the entire body with triple backticks
{{additional_instructions}}

Here is the user request: '{input}'

Title: {title}

Body:\n\n"
    )
}

pub fn run(call: Call) -> Output {
    try_stream! {
        let Some(repository) = call.params.text("repositoryUrl") else {
            yield t("repositoryUrlRequired");
            return;
        };
        let (input, cx) = (&call.input, &call.cx);
        let prompt = format!(
            "Generate a title for the GitHub issue requested in this user input: '{input}'. Use no more than 20 words and output nothing other than the title. Do not surround it with quotes. The title is: "
        );
        let options = CompletionOptions { max_tokens: Some(TITLE_TOKENS), ..CompletionOptions::default() };
        let title = cx.llm.complete(prompt, cx.cancel.clone(), options).await?;
        let title = format!("{}\n\n", unquote(&title));
        yield title.clone();

        let mut messages = cx.history.clone();
        messages.push(ChatMessage::user(body_prompt(input, &title)));
        let mut answer = call.ask(messages).await?;
        let mut body = String::new();
        while let Some(chunk) = answer.next().await.transpose()? {
            body += &chunk;
            yield chunk;
        }
        let [title, body] = [&title, &body].map(|text| js::encode_uri_component(text));
        yield format!("\n\n[Link to draft of issue]({repository}/issues/new?title={title}&body={body})");
    }
    .boxed()
}
