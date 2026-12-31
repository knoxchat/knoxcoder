// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/commit`: a message for the changes (`commit.ts`).

use super::{Call, Output};
use async_stream::try_stream;
use futures::StreamExt;
use knox_types::ChatMessage;
use knox_util::i18n::t;

const CONVENTIONAL: &str = "Analyze the above changes and generate a conventional commit message. Use conventional commit format:

<type>(<scope>): <subject>

<body>

Where type is one of: feat, fix, refactor, docs, test, chore, style, perf, ci, build, revert
Scope should be the main area affected (e.g., auth, api, ui).
Subject should be lowercase, imperative, no period, max 72 characters.
Body should have bullet points explaining key changes (max 5 bullets, each max 60 characters).

Output ONLY the commit message, nothing else.";

const PLAIN: &str = "Generate a commit message for the above set of changes. First, give a single sentence, no more than 80 characters. Then, after 2 line breaks, give a list of no more than 5 short bullet points, each no more than 40 characters. Output nothing except for the commit message, and don't surround it in quotes.";

pub fn run(call: Call) -> Output {
    try_stream! {
        let flag = |name| call.params.flag(name).unwrap_or(false);
        let diff = call.cx.ide.diff(flag("includeUnstaged")).await?;
        if diff.is_empty() {
            yield t("noChangesDetected");
            return;
        }
        let task = if call.input.contains("--conventional") || flag("conventional") { CONVENTIONAL } else { PLAIN };
        let mut answer = call.ask(vec![ChatMessage::user(format!("{}\n\n{task}", diff.join("\n")))]).await?;
        while let Some(chunk) = answer.next().await.transpose()? {
            yield chunk;
        }
    }
    .boxed()
}
