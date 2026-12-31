// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/share`: writes the chat as Markdown, without secrets, and opens it (`share.ts`).

use super::{Call, Output};
use crate::language_info;
use anyhow::{Context as _, Result};
use async_stream::try_stream;
use futures::StreamExt;
use knox_config::policy::paths::home_dir;
use knox_llm::messages::content;
use knox_types::{ChatMessage, ChatRole};
use knox_util::i18n::{t, t_with};
use knox_util::redact::redact_secrets;
use knox_util::{clock, js, links, paths, uri};
use std::path::PathBuf;

/// The name of a file after a fence becomes a comment in the code, and the fence gets the language.
fn name_languages(text: &str) -> String {
    let named = re!(r"```((.*?\.(\w+))\s*.*)\n")
        .replace_all(text, |found: &regex::Captures| format!("```{}\n{} {}\n", &found[3], language_info::of_uri(&found[2]).line_comment, &found[1]));
    named.replace("```\n```", "```\n\n```")
}

fn transcript(messages: &[ChatMessage], time: &str) -> String {
    let mut text = format!("### [Knox](https://knoxos.com) {}\n Exported: {time}", t("knoxSessionTranscript"));
    // 2.x wrote the system prompt too, as if the assistant had said it. The rules and memories of the user are in it.
    for message in messages.iter().filter(|message| message.role() != ChatRole::System) {
        let is_user = message.role() == ChatRole::User;
        let mut content = content::render(message).into_owned();
        if is_user {
            content = name_languages(&content);
        }
        let quoted: Vec<String> = content.split('\n').map(|line| format!("> {line}")).collect();
        text += &format!("\n\n#### {}\n\n{}", if is_user { "_User_" } else { "_Assistant_" }, quoted.join("\n"));
    }
    text
}

impl Call {
    /// `outputDir` of the config, which may lead out of the workspace because the user wrote it; else the folder of Knox.
    pub(super) async fn output_folder(&self) -> Result<PathBuf> {
        let Some(folder) = self.params.text("outputDir") else { return Ok(paths::global()) };
        if let Some(rest) = folder.strip_prefix('~') {
            return Ok(PathBuf::from(home_dir()).join(rest.trim_start_matches(['/', '\\'])));
        }
        let folder = folder
            .strip_prefix('.')
            .filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']))
            .map_or(&*folder, |rest| rest.trim_start_matches(['/', '\\']));
        Ok(self.first_folder().await?.unwrap_or_else(paths::global).join(folder))
    }
}

pub fn run(call: Call) -> Output {
    try_stream! {
        // `2026-01-02T03:04:05.678Z`
        let now = js::iso_string(clock::now_ms());
        // The last message is the command.
        let messages = call.cx.history.split_last().map_or(&[][..], |(_, messages)| messages);
        let text = transcript(messages, &format!("{} {} UTC", &now[..10], &now[11..19]));
        let folder = call.output_folder().await?;
        std::fs::create_dir_all(&folder).with_context(|| format!("Cannot create {}", folder.display()))?;
        let file = folder.join(format!("{}_session.md", now[..19].replace(['-', ':'], "")));
        let target = uri::from_path(&file);
        call.cx.ide.write_file(&target, &redact_secrets(&text)).await?;
        call.cx.ide.open_file(&target).await?;
        let saved = t_with("sessionTranscriptSaved", &[("path", &file.display())]);
        let link = t_with("sessionTranscriptShareLink", &[("link", &links::share(&file))]);
        yield saved;
        yield format!("\n\n{link}");
    }
    .boxed()
}
