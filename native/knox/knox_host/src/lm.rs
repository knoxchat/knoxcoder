// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's models and tools for other extensions (`host/lm`): `vscode.lm` and the exports of `vscode.knox` end here.
//!
//! Any extension can ask, so nothing here takes its word. A model is told about by [`ModelInfo`], which has no field for a key, an address or a
//! header. A tool runs only through [`Window::call_tool_for_extension`]. The workbench asks the user before an extension uses a model.
//!
//! Messages, options and answers are the JSON of upstream's protocol (`IChatMessage`, `IChatResponsePart`).

use crate::{TEXTS, Window};
use anyhow::{Context as _, Result};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures::StreamExt;
use knox_agent::turn::{CallPieces, can_run_in_parallel};
use knox_config::tool_names;
use knox_llm::messages::content::render;
use knox_tools::context::CallOptions;
use knox_tools::{Args, args, registry};
use knox_types::protocol::core::{ToolsCall, ToolsCancel};
use knox_types::protocol::turn::EvaluateToolPolicy;
use knox_types::{
    AssistantMessage, CancellationToken, ChatMessage, ChatStreamItem, CompletionOptions, ContextItem, FunctionCall, FunctionCallDelta, FunctionTag, ImageUrl,
    Llm, MessageContent, MessagePart, ModelDescription, ModelRole, PermissionMode, Tool, ToolCall, ToolCallDelta, ToolCallError, ToolCallErrorCode, ToolChoice,
    ToolChoiceFunction, ToolFunction, ToolSetting,
};
use knox_util::js;
use knox_util::log::Logger;
use knox_util::redact::{REDACTED, redact_secrets};
use serde_json::{Value, json};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

const LOG: Logger = Logger("LanguageModels");

/// The vendor of Knox's models.
pub const VENDOR: &str = "knox";

/// `ChatMessageRole` of upstream's protocol; the rest is the user.
const SYSTEM: u64 = 0;
const ASSISTANT: u64 = 2;

/// `LanguageModelChatToolMode.Required`.
const TOOL_REQUIRED: u64 = 2;

const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 4_096;

/// The dialog scrolls, so this only keeps a huge text out of the layout.
const MAX_ARGUMENTS: usize = 20_000;
const MAX_DESCRIPTION: usize = 300;

/// A shorter one is no secret, and would be cut out of words.
const MIN_SECRET: usize = 8;

const STOP_AGAIN: Duration = Duration::from_millis(100);

/// All that an extension learns of a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    /// Its title in the config.
    pub id: String,
    pub name: String,
    pub family: String,
    pub version: String,
    pub tooltip: String,
    pub detail: String,
    pub max_input_tokens: u64,
    pub max_output_tokens: u64,
    pub takes_images: bool,
}

impl ModelInfo {
    fn new(entry: &ModelDescription, model: &dyn Llm) -> Self {
        let name = if entry.title.is_empty() { &entry.model } else { &entry.title };
        Self {
            id: name.clone(),
            name: name.clone(),
            family: entry.model.clone(),
            // 2.x gave the id of the machine here, which would let every extension recognize the user.
            version: "1".into(),
            tooltip: format!("{} / {}", entry.provider, entry.model),
            detail: entry.provider.clone(),
            max_input_tokens: model.context_length(),
            max_output_tokens: model.completion_options().max_tokens.unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS),
            takes_images: model.supports_images(),
        }
    }
}

/// Why a model did not answer, for `LanguageModelError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelError {
    /// There is no such model.
    pub not_found: bool,
    pub message: String,
}

impl fmt::Display for ModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ModelError {}

impl ModelError {
    /// Providers repeat parts of a request in their errors.
    fn of(error: &anyhow::Error, model: &ModelDescription) -> Self {
        let mut message = format!("{error:#}");
        let headers = model.request_options.iter().flat_map(|options| &options.headers).flat_map(|headers| headers.values());
        for secret in model.api_key.iter().chain(headers).filter(|secret| js::len(secret) >= MIN_SECRET) {
            message = message.replace(secret.as_str(), REDACTED);
        }
        Self { not_found: false, message: redact_secrets(&message).into_owned() }
    }
}

/// The tools that extensions see (`listKnoxLmToolCatalog`): the built-in ones. What the user has turned off is refused when it is called.
pub fn tools() -> Vec<Tool> {
    registry::basic_tools()
}

pub fn tool_tags(tool: &Tool) -> [&'static str; 2] {
    [VENDOR, if tool.readonly { "readonly" } else { "mutating" }]
}

/// `parseLmToolInput`.
fn tool_input(input: &Value) -> Value {
    if input.is_object() { input.clone() } else { json!({}) }
}

/// `buildToolsCallRequest`: the call that `lm.invokeTool` stands for.
pub fn tool_call(name: &str, input: &Value, id: Option<String>) -> ToolCall {
    let arguments = js::stringify(&tool_input(input)).unwrap_or_default();
    ToolCall { id: id.unwrap_or_else(|| format!("lm-{name}")), function: FunctionCall { name: name.into(), arguments }, ..Default::default() }
}

/// `contextItemsToToolResultText`.
pub fn tool_result_text(items: &[ContextItem]) -> String {
    let text = |item: &ContextItem| if item.name.is_empty() { item.content.clone() } else { format!("{}\n{}", item.name, item.content) };
    let texts: Vec<String> = items.iter().map(|item| js::trim(&text(item)).to_string()).filter(|text| !text.is_empty()).collect();
    texts.join("\n\n")
}

/// `completionOptionsForLmRequest`: the tools of a request, for the model only. Knox does not run them.
fn completion_options(options: &Value) -> CompletionOptions {
    let text = |value: &Value| value.as_str().filter(|text| !text.is_empty()).map(str::to_string);
    let tool = |tool: &Value| {
        let name = text(&tool["name"])?;
        let description = text(&tool["description"]).unwrap_or_else(|| name.clone());
        let parameters = Some(&tool["inputSchema"]).filter(|schema| schema.is_object()).cloned();
        Some(Tool {
            function: ToolFunction { name: name.clone(), description: Some(description.clone()), parameters, ..Default::default() },
            display_title: name,
            would_like_to: Some(description.clone()),
            is_currently: Some(description.clone()),
            has_already: Some(description),
            readonly: true,
            group: "lm".into(),
            ..Default::default()
        })
    };
    let tools: Vec<Tool> = options["tools"].as_array().into_iter().flatten().filter_map(tool).collect();
    let first = tools.first().filter(|_| options["toolMode"].as_u64() == Some(TOOL_REQUIRED));
    let tool_choice = first.map(|tool| ToolChoice { kind: FunctionTag::Function, function: ToolChoiceFunction { name: tool.name().into() } });
    CompletionOptions { tool_choice, tools: (!tools.is_empty()).then_some(tools), ..Default::default() }
}

/// The parts of a message with this `type`.
fn parts_of<'a>(message: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    message["content"].as_array().into_iter().flatten().filter(move |part| part["type"] == kind)
}

fn joined_text<'a>(parts: impl Iterator<Item = &'a Value>) -> String {
    parts.filter_map(|part| part["value"].as_str()).collect()
}

/// A `VSBuffer`, as the app reads it: a list of bytes, or base64.
fn image_url(image: &Value) -> Option<String> {
    let data = match (&image["data"], image["data"]["$vsbuffer"].as_str()) {
        (_, Some(base64)) => base64.to_string(),
        (Value::Array(bytes), None) => {
            let bytes: Option<Vec<u8>> = bytes.iter().map(|byte| u8::try_from(byte.as_u64()?).ok()).collect();
            STANDARD.encode(bytes?)
        }
        _ => return None,
    };
    Some(format!("data:{};base64,{data}", image["mimeType"].as_str()?))
}

/// `lmMessagesToChatMessages`.
fn chat_messages(messages: &Value) -> Vec<ChatMessage> {
    let mut chat = Vec::new();
    for message in messages.as_array().into_iter().flatten() {
        let text = joined_text(parts_of(message, "text"));
        match message["role"].as_u64() {
            Some(SYSTEM) => chat.push(ChatMessage::system(text)),
            Some(ASSISTANT) => {
                let calls = parts_of(message, "tool_use").zip(0..).map(|(part, index)| {
                    let call = tool_call(part["name"].as_str().unwrap_or_default(), &part["parameters"], part["toolCallId"].as_str().map(str::to_string));
                    let function = FunctionCallDelta { name: Some(call.function.name), arguments: Some(call.function.arguments) };
                    ToolCallDelta { id: Some(call.id), kind: Some(FunctionTag::Function), index: Some(index), function: Some(function) }
                });
                let calls: Vec<ToolCallDelta> = calls.collect();
                let tool_calls = (!calls.is_empty()).then_some(calls);
                chat.push(ChatMessage::Assistant(AssistantMessage { content: text.into(), tool_calls, ..Default::default() }));
            }
            _ => {
                let before = chat.len();
                for result in parts_of(message, "tool_result") {
                    let parts = result["value"].as_array().into_iter().flatten().filter(|part| part["type"] == "text");
                    chat.push(ChatMessage::tool(result["toolCallId"].as_str().unwrap_or_default(), joined_text(parts)));
                }
                let images: Vec<String> = parts_of(message, "image_url").filter_map(|part| image_url(&part["value"])).collect();
                if !images.is_empty() {
                    let images = images.into_iter().map(|url| MessagePart::ImageUrl { image_url: ImageUrl { url } });
                    let text = (!text.is_empty()).then_some(MessagePart::Text { text });
                    chat.push(ChatMessage::user(MessageContent::Parts(text.into_iter().chain(images).collect())));
                } else if !text.is_empty() || chat.len() == before {
                    chat.push(ChatMessage::user(text));
                }
            }
        }
    }
    chat
}

/// From the chunks of an answer to the parts that the extension gets (`chatChunkToLmParts`). Thoughts and results of tools are not for it.
#[derive(Default)]
struct Answer(CallPieces);

impl Answer {
    /// The text of a chunk. A tool call comes in pieces over many chunks, so it is told at the end; 2.x told its first piece, without arguments.
    fn push(&mut self, chunk: ChatMessage) -> Option<Value> {
        if matches!(chunk, ChatMessage::Thinking(_) | ChatMessage::Tool(_)) {
            return None;
        }
        let text = render(&chunk).into_owned();
        if let ChatMessage::Assistant(message) = chunk {
            message.tool_calls.into_iter().flatten().for_each(|piece| self.0.push(piece));
        }
        (!text.is_empty()).then(|| json!({ "type": "text", "value": text }))
    }

    fn calls(self) -> Vec<Value> {
        let part = |call: ToolCallDelta| {
            let function = call.function?;
            let name = function.name.filter(|name| !name.is_empty())?;
            let input = args::parse(&function.arguments.unwrap_or_default().into(), &name).map(|parsed| parsed.args).unwrap_or_default();
            let id = call.id.filter(|id| !id.is_empty()).unwrap_or_else(|| format!("lm-{name}"));
            Some(json!({ "type": "tool_use", "toolCallId": id, "name": name, "parameters": input }))
        };
        self.0.finish().into_iter().filter_map(part).collect()
    }
}

/// What the user reads before a call runs.
#[derive(Debug, PartialEq, Eq)]
struct Question {
    title: String,
    detail: String,
}

/// The start of a text that the user must judge, and how much of it is missing.
fn shortened(text: &str, max: usize) -> String {
    let left_out = js::len(text).saturating_sub(max);
    if left_out == 0 {
        return text.into();
    }
    format!("{}…\n({})", js::truncate(text, max), TEXTS.t_with("lm.leftOut", &[("count", &left_out.to_string())]))
}

impl Question {
    /// `createKnoxLmTool`, `confirmationMessages`. 2.x showed only what the tool is for, not what this call would do.
    fn new(tool: &Tool, args: &Args) -> Self {
        let args = shortened(&js::stringify_pretty(args).unwrap_or_default(), MAX_ARGUMENTS);
        let description = tool.function.description.as_deref().unwrap_or_default();
        let more = if js::len(description) > MAX_DESCRIPTION { "…" } else { "" };
        Self {
            title: TEXTS.t_with("lm.allowTool", &[("tool", &display_name(tool))]),
            detail: format!("{}\n\n{args}\n\n{}{more}", TEXTS.t("lm.askedByExtension"), js::truncate(description, MAX_DESCRIPTION)),
        }
    }
}

pub fn display_name(tool: &Tool) -> &str {
    if tool.display_title.is_empty() { tool.name() } else { &tool.display_title }
}

impl Window {
    /// The models that the config has for the chat (`provideTextModelApiChatInformation`).
    pub async fn models_for_extensions(&self) -> Vec<ModelInfo> {
        let loaded = self.config.load().await;
        let (Some(config), Some(core)) = (&loaded.config, self.core()) else { return Vec::new() };
        let settings = &config.settings;
        let entries = settings.models_by_role.get(&ModelRole::Chat).filter(|models| !models.is_empty()).unwrap_or(&settings.models);
        let mut infos = Vec::new();
        for entry in entries {
            match core.model(&entry.title).await {
                Ok(model) => infos.push(ModelInfo::new(entry, &*model)),
                Err(error) => LOG.warn(format_args!("{}: {}", entry.title, ModelError::of(&error, entry))),
            }
        }
        infos
    }

    /// The model with this id, else the one that is selected for the chat, else the first. It has the prompt of the config, but not the
    /// instruction files of the project, which are for Knox's own agent.
    async fn model_for_extension(&self, id: &str) -> Result<Arc<dyn Llm>, ModelError> {
        let loaded = self.config.load().await;
        let not_found = || ModelError { not_found: true, message: format!("No Knox model configured (looked up {id}).") };
        let settings = &loaded.config.as_ref().ok_or_else(not_found)?.settings;
        let is_meant = |entry: &&ModelDescription| if entry.title.is_empty() { entry.model == id } else { entry.title == id };
        let selected = || settings.selected_model_by_role.get(&ModelRole::Chat).and_then(Option::as_ref);
        let entry = settings.models.iter().find(is_meant).or_else(selected).or_else(|| settings.models.first()).ok_or_else(not_found)?;
        self.llm(entry).await.map_err(|error| ModelError::of(&error, entry))
    }

    /// Answers a request of an extension; `on_part` gets the parts of the answer as they come.
    pub async fn chat_for_extension(
        &self,
        model_id: &str,
        messages: &Value,
        options: &Value,
        cancel: CancellationToken,
        mut on_part: impl FnMut(Value) + Send,
    ) -> Result<(), ModelError> {
        let model = self.model_for_extension(model_id).await?;
        let work = async {
            let mut stream = model.stream_chat(chat_messages(messages), cancel.clone(), completion_options(options)).await?;
            let mut answer = Answer::default();
            while let Some(item) = stream.next().await {
                if let ChatStreamItem::Chunk(chunk) = item?
                    && let Some(part) = answer.push(chunk)
                {
                    on_part(part);
                }
            }
            anyhow::Ok(answer)
        };
        let answer = tokio::select! {
            answer = work => answer.map_err(|error| ModelError::of(&error, model.description()))?,
            () = cancel.cancelled() => return Ok(()),
        };
        answer.calls().into_iter().for_each(on_part);
        Ok(())
    }

    /// The tokens of a text or of the text of a message.
    pub async fn count_tokens_for_extension(&self, model_id: &str, value: &Value) -> Result<usize, ModelError> {
        let text = value.as_str().map_or_else(|| joined_text(parts_of(value, "text")), str::to_string);
        Ok(self.model_for_extension(model_id).await?.count_tokens(&text))
    }

    /// The title of the model that calls of extensions run with (`selectedModelTitle`).
    pub async fn model_title_for_extensions(&self) -> String {
        let loaded = self.config.load().await;
        let settings = loaded.config.as_ref().map(|config| &config.settings);
        let selected = settings.and_then(|settings| settings.selected_model_by_role.get(&ModelRole::Chat)?.as_ref().or(settings.models.first()));
        selected.map_or_else(|| "default".into(), |model| model.title.clone())
    }

    /// Runs a tool that an extension asks for, in the place of the user: the only way there is for extensions.
    ///
    /// The settings of the user and the policy decide as they do for the agent, but the Auto mode of the chat does not count, because it is
    /// about what the user has just asked the agent for. What changes something is a question, unless the user has set the tool to run
    /// without one. `tools/call` then applies the policy and the hooks to what really runs.
    pub async fn call_tool_for_extension(&self, call: ToolCall, model_title: String, cancel: CancellationToken) -> Result<Vec<ContextItem>, ToolCallError> {
        let requested = call.function.name.clone();
        let failed = |error: anyhow::Error| ToolCallError::from_error(&error, &requested);
        // The user has to see what runs: the call goes on under the name and with the arguments that the question is about.
        let parsed = args::parse(&call.function.arguments.clone().into(), &requested)?.args;
        let name = tool_names::resolve_call(&requested, Some(&parsed)).into_owned();
        let args = args::normalize(registry::find(&name), parsed, &CallOptions::default());
        let Some(tool) = self.tool_for_extension(&name).await else {
            return Err(ToolCallError::new(ToolCallErrorCode::ToolNotFound, &name, tool_names::unknown_tool_error(&name)));
        };
        let choices = self.editor.tool_choices().await.map_err(failed)?;
        let choice = choices.settings.get(&name).copied();
        let told = |key: &str| TEXTS.t_with(key, &[("tool", &display_name(&tool))]);
        if choice == Some(ToolSetting::Disabled) || choices.excluded_groups.contains(&tool.group) {
            return Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, &name, told("lm.toolIsOff")));
        }
        let policy = EvaluateToolPolicy {
            tool_name: name.clone(),
            args: Some(args.clone().into()),
            permission_mode: PermissionMode::AcceptEdits,
            tool_settings: Some(choices.settings),
            ..Default::default()
        };
        let decision = self.messenger.request(policy).await.map_err(failed)?;
        if decision.hard_deny {
            let reason = decision.reason.unwrap_or_default();
            return Err(ToolCallError::new(ToolCallErrorCode::PermissionDenied, &name, reason));
        }
        let only_reads = can_run_in_parallel(Some(&tool), &args);
        if !decision.auto_approved || !(only_reads || choice == Some(ToolSetting::AllowedWithoutPermission)) {
            let Question { title, detail } = Question::new(&tool, &args);
            let button = TEXTS.t("lm.allow");
            let is_allowed = tokio::select! {
                answer = self.editor.confirm_with_detail(&title, &detail, &button) => answer.map_err(failed)?,
                () = cancel.cancelled() => return Err(ToolCallError::cancelled(&name, format!("Tool \"{name}\" cancelled"))),
            };
            if !is_allowed {
                // As upstream, where a refusal is a `CancellationError`.
                return Err(ToolCallError::cancelled(&name, told("lm.toolRefused")));
            }
        }

        let arguments = js::stringify(&args).map_err(|error| failed(error.into()))?;
        // Without an id, cancelling the call would stop everything that runs in the window.
        let id = Some(call.id).filter(|id| !js::trim(id).is_empty()).unwrap_or_else(|| format!("lm-{name}"));
        let stop = ToolsCancel { tool_call_id: Some(id.clone()), session_id: None };
        let tool_call = ToolCall { id, function: FunctionCall { name, arguments }, ..Default::default() };
        let work = self.messenger.request(ToolsCall { tool_call, selected_model_title: model_title, ..Default::default() });
        let mut work = std::pin::pin!(work);
        let output = loop {
            // The tool ends its processes itself, and answers that it was stopped. A call that has just begun is not known yet, so it is told again.
            let stopping = async {
                cancel.cancelled().await;
                self.messenger.request(stop.clone()).await?;
                tokio::time::sleep(STOP_AGAIN).await;
                anyhow::Ok(())
            };
            tokio::select! {
                output = &mut work => break output,
                stopped = stopping => stopped.map_err(failed)?,
            }
        };
        Ok(output.map_err(failed)?.context_items)
    }

    /// A tool that a call can mean: a built-in one, or one of the config. Whether it is offered now is decided when it is called.
    async fn tool_for_extension(&self, name: &str) -> Option<Tool> {
        let loaded = self.config.load().await;
        let configured = loaded.config.as_ref().and_then(|config| config.settings.tools.iter().find(|tool| tool.name() == name).cloned());
        configured.or_else(|| registry::find(name).map(|tool| tool.definition()))
    }

    /// The commands of 2.x that run a tool: `{ toolCall, selectedModelTitle }`, and the context items it gives.
    pub async fn run_tool_command(&self, params: &Value, cancel: CancellationToken) -> Result<Vec<ContextItem>> {
        let call = &params["toolCall"];
        let text = |value: &Value| value.as_str().map(str::to_string);
        let name = text(&call["function"]["name"]).filter(|name| !js::trim(name).is_empty()).context("The call names no tool")?;
        let arguments = match &call["function"]["arguments"] {
            Value::String(arguments) => arguments.clone(),
            input => js::stringify(&tool_input(input))?,
        };
        // The id is how the call is cancelled, so it may not be empty.
        let id = text(&call["id"]).map(|id| js::trim(&id).to_string()).filter(|id| !id.is_empty()).unwrap_or_else(|| format!("knox-api-{name}"));
        let model_title = match text(&params["selectedModelTitle"]) {
            Some(title) => title,
            None => self.model_title_for_extensions().await,
        };
        let call = ToolCall { id, function: FunctionCall { name, arguments }, ..Default::default() };
        Ok(self.call_tool_for_extension(call, model_title, cancel).await?)
    }
}

#[cfg(test)]
mod tests;
