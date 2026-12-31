// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The slash commands that code runs (KN-092, `core/commands`). The prompts of the user are commands, too, but the chat expands them.

mod autonomous;
mod changelog;
mod cmd;
mod commit;
mod draft_issue;
mod hooks;
mod http;
mod init;
mod instructions;
mod pr;
mod review;
mod share;
mod skills;
#[cfg(test)]
mod tests;

use crate::context::ContextServices;
use crate::context::params::Params;
use crate::edit::lines::chat_text;
use anyhow::{Result, anyhow};
use futures::stream::BoxStream;
use futures::{StreamExt, TryStreamExt, future, stream};
use knox_config::config::KnoxConfig;
use knox_config::skills::Skills;
use knox_types::protocol::core::SlashCommandCall;
use knox_types::{AgentPolicy, CancellationToken, ChatMessage, CompletionOptions, Ide, Llm, SlashCommandDescription};
use knox_util::i18n::{t, t_with};
use knox_util::uri;
use std::path::PathBuf;
use std::sync::Arc;

/// Parts of the answer to show, none of them empty. Dropping it ends the command.
pub type Output = BoxStream<'static, Result<String>>;

/// What a command may use.
#[derive(Clone)]
pub struct CommandContext {
    pub ide: Arc<dyn Ide>,
    pub llm: Arc<dyn Llm>,
    /// The messages of the chat, the command among them.
    pub history: Vec<ChatMessage>,
    pub cancel: CancellationToken,
    pub services: Arc<ContextServices>,
    /// None before they are loaded.
    pub skills: Option<Arc<Skills>>,
    /// The user trusts the workspace, so its hooks run.
    pub is_trusted: bool,
    /// What `/cmd` must not run.
    pub policy: AgentPolicy,
}

/// One call of a command.
struct Call {
    /// The message.
    input: String,
    params: Params,
    cx: CommandContext,
}

impl Call {
    /// The answer of the model to `messages`. Its thoughts are not part of a commit message or a review.
    async fn ask(&self, messages: Vec<ChatMessage>) -> Result<BoxStream<'static, Result<String>>> {
        Ok(chat_text(self.cx.llm.stream_chat(messages, self.cx.cancel.clone(), CompletionOptions::default()).await?))
    }

    async fn first_folder(&self) -> Result<Option<PathBuf>> {
        Ok(self.cx.ide.workspace_dirs().await?.first().map(|dir| uri::to_path(dir)))
    }
}

struct Builtin {
    name: &'static str,
    description: fn() -> String,
    run: fn(Call) -> Output,
}

const BUILTINS: [Builtin; 13] = [
    Builtin { name: "autonomous", description: || t("autonomousSlashCommand"), run: autonomous::run },
    Builtin { name: "issue", description: || t("draftGithubIssue"), run: draft_issue::run },
    Builtin { name: "share", description: || t("exportChatSession"), run: share::run },
    Builtin { name: "cmd", description: || t("generateShellCommand"), run: cmd::run },
    Builtin { name: "http", description: || t("callHttpEndpoint"), run: http::run },
    Builtin { name: "commit", description: || t("generateCommitMessage"), run: commit::run },
    Builtin { name: "review", description: || t("reviewCode"), run: review::run },
    Builtin { name: "pr", description: || "Generate a PR description from current branch changes".into(), run: pr::run },
    Builtin { name: "changelog", description: || "Generate a changelog from recent git history".into(), run: changelog::run },
    Builtin { name: "skills", description: || "List all loaded skills and their sources".into(), run: skills::run },
    Builtin { name: "init", description: || "Create AGENTS.md from this repository (use --force to overwrite)".into(), run: init::run },
    Builtin { name: "instructions", description: || "Show loaded rules, AGENTS.md files and skills with their token cost".into(), run: instructions::run },
    Builtin { name: "hooks", description: || "Show configured lifecycle hooks and the recent hook audit log".into(), run: hooks::run },
];

/// The built-in commands as the UI lists them.
pub fn descriptions() -> Vec<SlashCommandDescription> {
    let describe = |command: &Builtin| SlashCommandDescription { name: command.name.into(), description: (command.description)(), prompt: None, params: None };
    BUILTINS.iter().map(describe).collect()
}

/// The part of [`knox_config::config::Complete`] for commands. One of the user with the same name stays.
pub fn add_to_config(config: &mut KnoxConfig) {
    config.add_commands(descriptions());
}

/// Runs a command of the config (`commands`).
pub fn run(commands: &[SlashCommandDescription], call: SlashCommandCall, cx: CommandContext) -> Output {
    let SlashCommandDescription { name, params, .. } = call.command;
    let Some(command) = commands.iter().find(|command| command.name == name) else { return fail(t_with("unknownSlashCommand", &[("name", &name)])) };
    if command.prompt.is_some() {
        return fail(format!("Slash command \"/{name}\" is prompt-based and must be expanded client-side, not executed via run()"));
    }
    let Some(builtin) = BUILTINS.iter().find(|builtin| builtin.name == name) else { return fail(t_with("unknownSlashCommand", &[("name", &name)])) };
    let params = Params::from(params.map(serde_json::Value::Object).as_ref());
    (builtin.run)(Call { input: call.input, params, cx }).try_filter(|text| future::ready(!text.is_empty())).boxed()
}

fn fail(message: String) -> Output {
    stream::once(future::ready(Err(anyhow!(message)))).boxed()
}

/// An answer that is there at once.
fn say(text: impl Into<String>) -> Output {
    stream::once(future::ready(Ok(text.into()))).boxed()
}

/// An answer that needs a moment, in one piece.
fn answer(text: impl Future<Output = Result<String>> + Send + 'static) -> Output {
    stream::once(text).boxed()
}
