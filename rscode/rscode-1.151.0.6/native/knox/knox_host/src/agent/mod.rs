// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a window does for the agent beside its tools (`host/agent`): the agent mode, the preview of changes, checks after
//! edits, refactorings, the debugger, red builds and screenshots.

pub(crate) mod debugging;
pub(crate) mod diagnostics;
mod document;
pub(crate) mod mode;
mod red_build;
pub(crate) mod refactoring;
pub(crate) mod screenshot;
pub(crate) mod shadow;
#[cfg(test)]
mod tests;
mod verification;

use crate::Window;
use crate::ide::uri_text;
use anyhow::{Result, bail};
use knox_checkpoints::events::Subscription;
use knox_checkpoints::manager::CheckpointManager;
use knox_types::{CancellationToken, CompletionOptions, Llm};
use knox_util::js;
use knox_util::log::Logger;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::hash::Hash;
use std::sync::{Arc, Mutex, OnceLock};

const LOG: Logger = Logger("Agent");

/// What the window remembers for the agent.
#[derive(Default)]
pub(crate) struct Agent {
    mode: Mutex<mode::Mode>,
    shadow: shadow::ShadowWorkspace,
    checks: diagnostics::Checks,
    verifications: verification::Verifications,
    red_builds: red_build::RedBuilds,
    debugging: debugging::Debugging,
    captures: screenshot::Captures,
    checkpoints: OnceLock<(Arc<CheckpointManager>, Subscription)>,
    /// Answers in place of the models of the config.
    #[cfg(test)]
    pub model: Mutex<Option<Arc<dyn Llm>>>,
}

pub(crate) fn serve(window: &Arc<Window>) {
    mode::serve(window);
    diagnostics::serve(window);
    red_build::serve(window);
}

impl Window {
    async fn model_titled(&self, title: Option<&str>) -> Result<Arc<dyn Llm>> {
        #[cfg(test)]
        if let Some(model) = self.agent.model.lock().unwrap().clone() {
            return Ok(model);
        }
        let config = self.config.config().await?;
        self.llm(config.model(title)?).await
    }

    /// One answer (`knox.llmComplete`) of the model with this title, or of the first one when there is none.
    async fn complete(&self, prompt: String, title: Option<&str>, max_tokens: Option<u64>, cancel: &CancellationToken) -> Result<String> {
        let model = self.model_titled(title).await?;
        let options = CompletionOptions { max_tokens, ..Default::default() };
        tokio::select! {
            () = cancel.cancelled() => bail!("Aborted"),
            answer = model.complete(prompt, cancel.clone(), options) => answer,
        }
    }

    /// Tells keybindings and menus (`setContext`).
    async fn set_context(&self, key: &str, value: bool) {
        if let Err(error) = self.editor.run_command("_setContext", vec![json!(key), json!(value)]).await {
            LOG.warn(format!("The context {key} was not set: {error:#}"));
        }
    }
}

/// A temporary folder that goes with the value. Other accounts of the machine cannot look into it.
fn private_folder(prefix: &str) -> std::io::Result<tempfile::TempDir> {
    let mut folder = tempfile::Builder::new();
    folder.prefix(prefix);
    #[cfg(unix)]
    folder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    folder.tempdir()
}

/// Something that must not run twice at once, until the guard goes.
struct Busy<K: Eq + Hash>(Mutex<HashSet<K>>);

struct Running<'a, K: Eq + Hash>(&'a Busy<K>, K);

impl<K: Eq + Hash> Default for Busy<K> {
    fn default() -> Self {
        Self(Mutex::default())
    }
}

impl<K: Eq + Hash + Clone> Busy<K> {
    /// `None` when it runs already.
    fn start(&self, key: K) -> Option<Running<'_, K>> {
        self.0.lock().unwrap().insert(key.clone()).then(|| Running(self, key))
    }
}

impl<K: Eq + Hash> Drop for Running<'_, K> {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().remove(&self.1);
    }
}

/// The file of a command's argument: a path or a URI, `UriComponents`, or an object that has one of them as `key`.
fn file_argument(argument: Option<&Value>, key: &str) -> Option<String> {
    let file = |value: &Value| uri_text(value).or_else(|| value["fsPath"].as_str().map(str::to_owned)).filter(|file| !file.is_empty());
    let argument = argument?;
    file(argument).or_else(|| file(argument.get(key)?))
}

/// The model that a command names.
fn title_argument(argument: Option<&Value>) -> Option<&str> {
    argument?["selectedModelTitle"].as_str().filter(|title| !title.is_empty())
}

/// The word after the opening fence.
fn after_fence(text: &str) -> Option<&str> {
    let (word, rest) = text.strip_prefix("```")?.split_once('\n')?;
    word.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_+-".contains(&byte)).then_some(rest)
}

/// The code of an answer that is one fenced block.
fn fenced(answer: &str) -> Option<&str> {
    after_fence(js::trim(answer))?.strip_suffix("```")
}

/// The object in an answer, which may have a fence or words around it.
fn json_object(answer: &str) -> Option<Map<String, Value>> {
    let answer = js::trim(answer);
    let first_block = after_fence(answer).and_then(|rest| rest.split_once("```")).map(|(block, _)| block);
    let braces = answer.find('{').zip(answer.rfind('}')).filter(|(start, end)| start < end).map(|(start, end)| &answer[start..=end]);
    [first_block, fenced(answer), Some(answer), braces].into_iter().flatten().find_map(|text| serde_json::from_str(text).ok())
}
