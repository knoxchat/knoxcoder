// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a built-in tool is.

use crate::context::{CallOptions, ToolContext};
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use knox_shell::jobs::{TOOL_TIMEOUT_SLACK_MS, parse_block_until_ms};
use knox_types::{ContextItem, ContextItemUri, ContextItemUriType, Tool, ToolFunction};
use knox_util::i18n::{CORE, Language, language, t_with};
use knox_util::js;
use serde_json::{Map, Value};
use std::borrow::Cow;
use std::time::Duration;

/// The arguments of a call.
pub type Args = Map<String, Value>;

/// `BUILT_IN_GROUP_NAME`: a key of the translations.
pub const BUILT_IN_GROUP: &str = "permissions";

/// What the model and the user see of a tool. Name, description and schema are a contract with models: the tests hold
/// them against those of 2.x.
pub struct Spec {
    pub name: &'static str,
    /// Keys of the translations: the title, then what Knox would like to do, is doing and has done. `{{{ filepath }}}` in them is filled
    /// in with an argument.
    pub titles: [&'static str; 4],
    /// The tool changes nothing, so it runs without asking.
    pub readonly: bool,
    /// A key of the translations, or the name itself.
    pub group: &'static str,
    pub description: Cow<'static, str>,
    /// JSON Schema.
    pub parameters: Value,
}

impl Spec {
    /// The entry on the model's list, with titles in `language`.
    pub fn tool(self, language: Language) -> Tool {
        let text = |key: &str| CORE.translate(language, key, &[]);
        let [title, wants, runs, ran] = self.titles;
        Tool {
            function: ToolFunction {
                name: self.name.into(),
                description: Some(self.description.into_owned()),
                parameters: Some(self.parameters),
                strict: None,
            },
            display_title: text(title),
            would_like_to: Some(text(wants)),
            is_currently: Some(text(runs)),
            has_already: Some(text(ran)),
            readonly: self.readonly,
            group: text(self.group),
            ..Tool::default()
        }
    }
}

/// What a call can change, which decides about locks, checkpoints, verification and retries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Nothing in the workspace, or nothing that a second try would repeat.
    None,
    /// Something outside the files, such as the input of a running program. Not tried again after a timeout.
    Acts,
    /// Runs programs, which can change any file: the first call of a turn makes a checkpoint. Not tried again after a timeout.
    RunsPrograms,
    /// Changes the files [`BuiltinTool::written_paths`] names: locked while it runs, recorded for undo, and verified after.
    Edits,
}

impl Effect {
    /// `isWriteOperation`: a second try would repeat a change.
    pub fn is_change(self) -> bool {
        self != Self::None
    }

    /// `shouldVerifyTool`.
    pub fn edits(self) -> bool {
        self == Self::Edits
    }

    /// `shouldCheckpointTool`.
    pub fn needs_checkpoint(self) -> bool {
        matches!(self, Self::RunsPrograms | Self::Edits)
    }
}

/// Lines that were part of a path argument: `src/main.rs:10-20`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathLines {
    pub start: u32,
    pub end: Option<u32>,
}

/// One tool: a unit struct in its own file, listed in [`crate::registry::ALL`]. Everything the pipeline has to know about it is here.
#[async_trait]
pub trait BuiltinTool: Send + Sync {
    fn spec(&self) -> Spec;

    fn effect(&self) -> Effect {
        Effect::None
    }

    /// Other names that models use for an argument, `(name, others)`. The first of them with a value counts when the name itself has none.
    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[]
    }

    /// Defaults and shapes that aliases cannot express. Runs after them, before paths are cleaned and types are checked.
    fn normalize(&self, _args: &mut Args, _options: &CallOptions) {}

    /// The path argument `key` ended in line numbers, which were cut off.
    fn take_lines(&self, _args: &mut Args, _key: &str, _lines: PathLines) {}

    /// The tool reads loose input itself, so wrong types are not an error.
    fn accepts_loose_types(&self) -> bool {
        false
    }

    /// `None`: the limit of the session, 30 seconds unless set.
    fn timeout(&self, _args: &Args) -> Option<Duration> {
        None
    }

    /// The files an [`Effect::Edits`] call writes or deletes, as its arguments name them.
    fn written_paths(&self, args: &Args) -> Vec<String> {
        first_path(args, &["target_file", "filepath", "file_path", "path"])
    }

    /// Does the work. The arguments are complete and of the right types, and the policy allows them. An error that is no
    /// [`ToolCallError`](knox_types::ToolCallError) is classified by its text.
    ///
    /// The future is dropped at a timeout and, unless the tool edits files, when the user stops the turn: processes and requests must end
    /// with it. A tool that edits files looks at `cx.cancel` itself, and gets a moment to put things in order.
    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>>;
}

impl dyn BuiltinTool {
    pub fn name(&self) -> &'static str {
        self.spec().name
    }

    pub fn definition(&self) -> Tool {
        self.spec().tool(language())
    }
}

/// The first of these arguments with a text in it.
pub fn first_path(args: &Args, keys: &[&str]) -> Vec<String> {
    keys.iter().find_map(|key| text(args, key)).map(str::to_string).into_iter().collect()
}

/// `isMissingToolArg`: a blank string counts as missing, because placeholders are not accepted.
pub fn is_missing(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::String(text)) => js::trim(text).is_empty(),
        Some(_) => false,
    }
}

/// A text argument without the space around it; `None` when there is nothing in it.
pub fn text<'a>(args: &'a Args, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty())
}

pub fn flag(args: &Args, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

pub fn number(args: &Args, key: &str) -> Option<f64> {
    args.get(key).and_then(Value::as_f64)
}

/// A text argument that has to be there. The pipeline has checked it, so the error is for tools that call a tool directly.
pub fn required<'a>(args: &'a Args, key: &str) -> Result<&'a str> {
    text(args, key).ok_or_else(|| anyhow!(t_with("missingRequiredParam", &[("param", &key)])))
}

/// The last part of a path, which names an item for the user. 2.x left the name of a relative path empty.
pub fn base_name(path: &str) -> &str {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path)
}

/// An item about a file, which opens it with a click.
pub fn file_item(name: impl Into<String>, description: impl Into<String>, content: impl Into<String>, uri: &str) -> ContextItem {
    ContextItem { uri: Some(ContextItemUri { kind: ContextItemUriType::File, value: uri.into() }), ..ContextItem::new(name, description, content) }
}

/// `resolveToolTimeoutMs` for a tool that waits as long as its arguments say: `base`, or longer than that wait.
pub fn wait_limit(args: &Args, base: Duration, default_wait_ms: u64) -> Duration {
    let wait = ["timeout_ms", "timeout", "block_until_ms"].iter().find_map(|key| args.get(*key).filter(|value| !value.is_null()));
    match wait.map_or(default_wait_ms, |wait| parse_block_until_ms(Some(wait))) {
        0 => base,
        wait => base.max(Duration::from_millis(wait.saturating_add(TOOL_TIMEOUT_SLACK_MS))),
    }
}
