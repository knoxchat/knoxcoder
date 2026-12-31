// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Models of the providers behind [`Llm`] (`core/llm/index.ts`, `core/llm/llms`, `pkg/openai-adapters`).
//!
//! [`Models`] makes a [`Model`] from a description. Chats of OpenAI-compatible providers go the way of the OpenAI SDK, with
//! its retries; completions and Anthropic go the own way of `BaseLLM`, which explains errors better and does not retry.

mod anthropic;
pub mod body;
mod mock;
mod openai;
mod prompt_log;

pub(crate) use openai::{jitter, retry_after};

use crate::catalog::{Catalogs, ModelMetadata};
use crate::constants::{DEFAULT_CONTEXT_LENGTH, DEFAULT_MAX_TOKENS, DEFAULT_MODEL, UNLIMITED_CONTEXT, context_length_of_other_model, known_model};
use crate::http::attribution::OPENROUTER_ATTRIBUTION;
use crate::http::hosts::migrate_legacy_knox_api_base;
use crate::http::{Http, LlmError, LlmErrorKind, Request, sse};
use crate::messages::compile::{Compactor, CompileOptions, compile_chat_messages};
use crate::messages::content::{render, text_of};
use crate::messages::tokens::{count_tokens, prune_prompt_from_top};
use crate::oauth::session::SessionKeys;
use crate::templates::anthropic_prompt;
use crate::text_tools::TextToolParser;
use anyhow::{Result, anyhow};
use async_stream::try_stream;
use async_trait::async_trait;
use futures::StreamExt;
use futures::stream::BoxStream;
use knox_types::{
    CancellationToken, ChatMessage, ChatStream, ChatStreamItem, CompletionOptions, Llm, ModelDescription, PromptLog, PromptUsage, TextStream, TextStreamItem,
};
use knox_util::i18n::t_with;
use knox_util::js;
use knox_util::redact::redact_secrets;
use reqwest::Response;
use serde_json::{Map, Value};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Provider {
    Anthropic,
    OpenAi,
    KnoxChat,
    OpenRouter,
    /// Answers without a network: `requestOptions.extraBodyProperties.chatStream`, or a fixed text.
    Mock,
    Test,
}

impl Provider {
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "anthropic" => Self::Anthropic,
            "openai" => Self::OpenAi,
            "knoxchat" => Self::KnoxChat,
            "openrouter" => Self::OpenRouter,
            "mock" => Self::Mock,
            "test" => Self::Test,
            _ => return None,
        })
    }

    fn api_base(self) -> Option<&'static str> {
        match self {
            Self::Anthropic => Some("https://api.anthropic.com/v1/"),
            Self::OpenAi => Some("https://api.openai.com/v1/"),
            Self::KnoxChat => Some("https://api.knoxos.com/v1/"),
            Self::OpenRouter => Some("https://openrouter.ai/api/v1/"),
            Self::Mock | Self::Test => None,
        }
    }
}

/// Takes what models are asked and what they answer, for the prompt log. Secrets are blanked before.
pub type PromptLogger = Arc<dyn Fn(&str) + Send + Sync>;

/// What all models share. Cheap to clone.
#[derive(Clone, Default)]
pub struct Models {
    pub keys: SessionKeys,
    pub catalogs: Arc<Catalogs>,
    /// The agent's compaction, run on every chat before it is cut to the context.
    pub compactor: Option<Arc<dyn Compactor>>,
    pub prompt_log: Option<PromptLogger>,
}

impl Models {
    pub fn new(keys: SessionKeys) -> Self {
        Self { catalogs: Arc::new(Catalogs::new(&keys)), keys, ..Default::default() }
    }

    /// The model of a config entry. `system_message` of the description holds the merged rules. Fails for a provider that
    /// does not exist.
    pub fn from_description(&self, mut description: ModelDescription, unique_id: &str) -> Result<Model> {
        let provider =
            Provider::from_name(&description.provider).ok_or_else(|| anyhow!(t_with("unknownLlmProvider", &[("provider", &description.provider)])))?;
        if description.model.is_empty() {
            description.model = DEFAULT_MODEL.into();
        }
        if description.title.is_empty() {
            description.title = description.provider.clone();
        }
        description.api_key = self.keys.resolve(&description.provider, description.api_key.as_deref());
        let own_base = description.api_base.take().filter(|base| !base.is_empty());
        let base = match provider {
            // A config of before the move to knoxos.com may still name a former API host.
            Provider::KnoxChat => own_base.map(|base| migrate_legacy_knox_api_base(&base)),
            _ => own_base,
        };
        description.api_base = base.or_else(|| provider.api_base().map(str::to_string)).map(|base| if base.ends_with('/') { base } else { base + "/" });

        let known = known_model(&description.model);
        let configured = Configured {
            context_length: description.context_length.is_some(),
            max_tokens: description.completion_options.as_ref().is_some_and(|options| options.max_tokens.is_some()),
        };
        let context_length = description.context_length.or(known.as_ref().map(|known| known.context_length)).unwrap_or(DEFAULT_CONTEXT_LENGTH);
        let options = description.completion_options.get_or_insert_default();
        options.model = Some(description.model.clone());
        // All the model can write would leave less of the context for the question.
        let default_max = match (provider, known) {
            (Provider::Anthropic, _) => anthropic::DEFAULT_MAX_TOKENS,
            (_, Some(known)) => known.max_completion_tokens.min(context_length / 4),
            _ => DEFAULT_MAX_TOKENS,
        };
        options.max_tokens.get_or_insert(default_max);
        // An unlimited context has no number that others could read.
        description.context_length = (context_length != UNLIMITED_CONTEXT).then_some(context_length);
        if provider == Provider::OpenRouter {
            let headers = description.request_options.get_or_insert_default().headers.get_or_insert_default();
            let own = std::mem::take(headers);
            headers.extend(OPENROUTER_ATTRIBUTION.map(|(name, value)| (name.to_string(), value.to_string())));
            headers.extend(own);
        }
        Ok(Model(Arc::new(Inner {
            provider,
            http: Http::new(description.request_options.clone()),
            context_length: AtomicU64::new(context_length),
            configured,
            unique_id: unique_id.into(),
            description,
            shared: self.clone(),
        })))
    }
}

/// Which limits the config sets.
#[derive(Clone, Copy)]
struct Configured {
    context_length: bool,
    max_tokens: bool,
}

/// One configured model. Clones share it.
#[derive(Clone)]
pub struct Model(Arc<Inner>);

struct Inner {
    provider: Provider,
    description: ModelDescription,
    unique_id: String,
    /// Follows the live list of the provider.
    context_length: AtomicU64,
    configured: Configured,
    http: Http,
    shared: Models,
}

/// Text or messages of a model as they arrive.
type Chunks = BoxStream<'static, Result<ChatMessage>>;

/// What a request reports besides its messages.
#[derive(Default)]
struct Report {
    usage: Option<PromptUsage>,
    citations: Option<Vec<String>>,
}

type Reported = Arc<std::sync::Mutex<Report>>;

/// A completion or chat with its options resolved.
struct Prepared {
    options: CompletionOptions,
    /// The model's entry in the list of its server.
    metadata: Option<Arc<ModelMetadata>>,
    log: Option<PromptLogger>,
}

impl Prepared {
    fn log_completion(&self, completion: &str) {
        if let Some(log) = &self.log {
            log(&format!("Completion:\n{completion}\n\n"));
        }
    }
}

macro_rules! merge_options {
    ($base:ident, $over:ident: $($scalar:ident)*) => {
        CompletionOptions {
            $($scalar: $over.$scalar.or($base.$scalar),)*
            stop: joined($base.stop, $over.stop),
            tools: joined($base.tools, $over.tools),
            log: None,
        }
    };
}

fn joined<T>(first: Option<Vec<T>>, second: Option<Vec<T>>) -> Option<Vec<T>> {
    match (first, second) {
        (Some(mut first), Some(second)) => {
            first.extend(second);
            Some(first)
        }
        (first, second) => first.or(second),
    }
}

/// The options of a request on top of the model's. Stop words and tools add up.
fn merge(base: CompletionOptions, over: CompletionOptions) -> CompletionOptions {
    merge_options!(base, over: model temperature top_p top_k min_p presence_penalty frequency_penalty mirostat max_tokens num_threads use_mmap keep_alive
        raw stream prediction tool_choice reasoning reasoning_budget_tokens reasoning_effort web_search)
}

/// A name without its vendor: `openai/o1` → `o1`.
fn bare(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

impl Inner {
    async fn prepare(&self, options: CompletionOptions, cancel: &CancellationToken) -> Result<Prepared> {
        let log = self.shared.prompt_log.clone().filter(|_| options.log != Some(false)).map(prompt_log::without_secrets);
        let options = merge(self.description.completion_options.clone().unwrap_or_default(), options);
        let is_openai = matches!(self.provider, Provider::OpenAi | Provider::KnoxChat | Provider::OpenRouter);
        let (options, metadata) = if is_openai { self.use_live_limits(options, cancel).await? } else { (options, None) };
        Ok(Prepared { options, metadata, log })
    }

    fn model_of<'a>(&'a self, options: &'a CompletionOptions) -> &'a str {
        options.model.as_deref().unwrap_or(&self.description.model)
    }

    fn supports_completions(&self) -> bool {
        self.provider != Provider::OpenAi || self.legacy_completions() != Some(false)
    }

    /// `env.useLegacyCompletionsEndpoint` of the config.
    fn legacy_completions(&self) -> Option<bool> {
        self.description.env.as_ref()?.get("useLegacyCompletionsEndpoint")?.as_bool()
    }

    fn supports_images(&self) -> bool {
        self.shared.catalogs.supports_images(&self.description)
    }

    fn system_message(&self) -> Option<&str> {
        self.description.system_message.as_deref().map(js::trim).filter(|message| !message.is_empty())
    }

    /// The model takes one raw prompt in Claude's old format.
    fn is_templated(&self) -> bool {
        self.description.template.as_deref() == Some("anthropic") && self.provider != Provider::Mock
    }

    fn compile(&self, messages: Vec<ChatMessage>, options: &CompletionOptions) -> Result<Vec<ChatMessage>> {
        let own = self.context_length.load(Ordering::Relaxed);
        let model = self.model_of(options);
        let context_length = if model == self.description.model { own } else { context_length_of_other_model(model).unwrap_or(own) };
        let options = CompileOptions {
            context_length,
            max_tokens: options.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            supports_images: self.supports_images(),
            tools: options.tools.as_deref().unwrap_or_default(),
            system_message: self.description.system_message.as_deref(),
            compactor: self.shared.compactor.as_deref(),
        };
        compile_chat_messages(messages, options)
    }

    fn prompt_for_completion(&self, prompt: &str, options: &CompletionOptions) -> String {
        let max_tokens = options.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS);
        let prompt = prune_prompt_from_top(prompt, self.context_length.load(Ordering::Relaxed), max_tokens);
        if options.raw == Some(true) || !self.is_templated() {
            return prompt.into();
        }
        let system = self.system_message().map(ChatMessage::system);
        anthropic_prompt(&system.into_iter().chain([ChatMessage::user(prompt)]).collect::<Vec<_>>())
    }

    /// `_compilePromptForLog`.
    fn log_request(&self, prepared: &Prepared, prompt: &str) {
        let Some(log) = &prepared.log else { return };
        let mut options = Map::new();
        let context_length = self.context_length.load(Ordering::Relaxed);
        options.insert("contextLength".into(), if context_length == UNLIMITED_CONTEXT { Value::Null } else { context_length.into() });
        if let Ok(Value::Object(own)) = serde_json::to_value(&prepared.options) {
            options.extend(own);
        }
        let mut text = format!("##### Completion options #####\n{}", js::stringify_pretty(&options).unwrap_or_default());
        if let Some(options) = self.http.options() {
            text += &format!("\n\n##### Request options #####\n{}", js::stringify_pretty(&prompt_log::safe_options(options)).unwrap_or_default());
        }
        log(&format!("{text}\n\n##### Prompt #####\n{prompt}"));
    }

    fn prompt_log(&self, options: CompletionOptions, prompt: String, completion: String, usage: Option<PromptUsage>) -> PromptLog {
        PromptLog { model_title: self.description.title.clone(), completion_options: options, prompt, completion, usage, jev: None }
    }

    fn url(&self, endpoint: &str) -> Result<Url> {
        let base = self.description.api_base.as_deref().unwrap_or_default();
        Ok(Url::parse(base).and_then(|base| base.join(endpoint)).map_err(|error| anyhow!("Invalid apiBase \"{base}\": {error}"))?)
    }

    /// Sends a request the own way: no retry, because the agent tries a whole turn again, and errors that say what to do
    /// (`BaseLLM.fetch`).
    async fn fetch(&self, request: Request, cancel: &CancellationToken) -> Result<Response> {
        let response = self.http.send(request, cancel).await?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let (url, headers) = (redact_secrets(response.url().as_str()).into_owned(), response.headers().clone());
        let text = tokio::select! {
            () = cancel.cancelled() => return Err(LlmError::cancelled().into()),
            text = response.text() => text.map_err(|error| sse::body_error(&error))?,
        };
        let message = match explain(status.as_u16(), &url, text) {
            Explained::Whole(message) => message,
            Explained::Text(text) => {
                let reason = status.canonical_reason().map(|reason| format!(" {reason}")).unwrap_or_default();
                format!("HTTP {}{reason} from {url}\n\n{text}", status.as_u16())
            }
        };
        Err(LlmError::status(status.as_u16(), message, &headers).into())
    }

    /// The model's own stream of a compiled chat.
    async fn chunks(
        self: &Arc<Self>,
        messages: Vec<ChatMessage>,
        prepared: &Prepared,
        prompt: &str,
        cancel: CancellationToken,
        report: Reported,
    ) -> Result<Chunks> {
        if self.is_templated() {
            return self.completion(prompt, prepared, cancel).await;
        }
        match self.provider {
            Provider::Anthropic => self.anthropic_chat(messages, &prepared.options, cancel).await,
            Provider::OpenAi | Provider::KnoxChat | Provider::OpenRouter => self.openai_chat(messages, prepared, cancel, report).await,
            Provider::Mock => Ok(mock::chat(self.http.options(), &messages)),
            Provider::Test => Ok(mock::letters(mock::TEST_CHAT)),
        }
    }

    /// The model's own stream for one prompt.
    async fn completion(self: &Arc<Self>, prompt: &str, prepared: &Prepared, cancel: CancellationToken) -> Result<Chunks> {
        match self.provider {
            Provider::Anthropic => self.anthropic_chat(vec![ChatMessage::user(prompt)], &prepared.options, cancel).await,
            Provider::OpenAi | Provider::KnoxChat | Provider::OpenRouter => self.openai_completion(prompt, prepared, cancel).await,
            Provider::Mock => Ok(mock::once(mock::COMPLETION)),
            Provider::Test => Ok(mock::once(&mock::test_completion(prompt))),
        }
    }
}

async fn read_json(response: Response, cancel: &CancellationToken) -> Result<Value> {
    let text = tokio::select! {
        () = cancel.cancelled() => return Err(LlmError::cancelled().into()),
        text = response.text() => text.map_err(|error| sse::body_error(&error))?,
    };
    serde_json::from_str(&text)
        .map_err(|error| LlmError { cause: Some(error.to_string()), ..LlmError::new(LlmErrorKind::Response, "The answer of the model is no JSON.") }.into())
}

enum Explained {
    /// The whole message.
    Whole(String),
    /// What follows the status line.
    Text(String),
}

fn explain(status: u16, url: &str, text: String) -> Explained {
    if status != 404 {
        return Explained::Text(text);
    }
    if url.contains("/v1") {
        let is_openai = url.contains("api.openai.com");
        return Explained::Text(if is_openai { "You may need to add pre-paid credits before using the OpenAI API.".into() } else { text });
    }
    let error = serde_json::from_str::<Value>(&text).ok().and_then(|body| body["error"].as_str().map(|error| error.replace('"', "'")));
    let missing = error.as_deref().and_then(|error| re!(r"model '(.*)' not found").captures(error)).map(|found| found[1].to_string());
    match missing {
        // Ollama.
        Some(model) if url.contains("127.0.0.1:11434") => Explained::Whole(format!("The model \"{model}\" was not found.")),
        _ if text.contains("/api/chat") => Explained::Text("The /api/chat endpoint was not found.".into()),
        _ => Explained::Text("This may mean that you forgot to add '/v1' to the end of your 'apiBase' in config.json.".into()),
    }
}

/// `_formatChatMessages`: a chat as the prompt log shows it.
fn chat_for_log(messages: &[ChatMessage]) -> String {
    messages
        .iter()
        .map(|message| {
            let role = match message {
                ChatMessage::User { .. } => "user",
                ChatMessage::Assistant(_) => "assistant",
                ChatMessage::Thinking(_) => "thinking",
                ChatMessage::System { .. } => "system",
                ChatMessage::Tool(_) => "tool",
            };
            let calls = match message {
                ChatMessage::Assistant(assistant) => assistant.tool_calls.as_ref(),
                _ => None,
            };
            let text = match calls {
                Some(calls) => {
                    let function = |call: &knox_types::ToolCallDelta| call.function.clone().unwrap_or_default();
                    let line =
                        |function: knox_types::FunctionCallDelta| format!("{}({})", function.name.unwrap_or_default(), function.arguments.unwrap_or_default());
                    calls.iter().map(|call| line(function(call))).collect::<Vec<_>>().join("\n")
                }
                None => render(message).into_owned(),
            };
            format!("<{role}>\n{text}\n\n")
        })
        .collect()
}

#[async_trait]
impl Llm for Model {
    fn description(&self) -> &ModelDescription {
        &self.0.description
    }

    fn unique_id(&self) -> &str {
        &self.0.unique_id
    }

    /// In tokens; [`UNLIMITED_CONTEXT`] when the provider names no limit. A request may change it, as it reads the live list.
    fn context_length(&self) -> u64 {
        self.0.context_length.load(Ordering::Relaxed)
    }

    async fn stream_chat(&self, messages: Vec<ChatMessage>, cancel: CancellationToken, options: CompletionOptions) -> Result<ChatStream> {
        let model = self.0.clone();
        let mut prepared = model.prepare(options, &cancel).await?;
        // Streaming is not available with the old o1.
        if bare(model.model_of(&prepared.options)) == "o1" {
            prepared.options.stream = Some(false);
        }
        let messages = model.compile(messages, &prepared.options)?;
        let prompt = if model.is_templated() { anthropic_prompt(&messages) } else { chat_for_log(&messages) };
        model.log_request(&prepared, &prompt);

        let report = Reported::default();
        let mut chunks = model.chunks(messages, &prepared, &prompt, cancel, report.clone()).await?;
        Ok(try_stream! {
            let mut parser = TextToolParser::default();
            let (mut completion, mut thinking) = (String::new(), String::new());
            loop {
                let chunk = chunks.next().await.transpose()?;
                let is_last = chunk.is_none();
                let messages = match chunk {
                    Some(chunk) => parser.push(chunk),
                    None => parser.end(),
                };
                for message in messages {
                    match &message {
                        ChatMessage::Assistant(assistant) => completion += &text_of(&assistant.content),
                        ChatMessage::Thinking(thought) => thinking += &text_of(&thought.content),
                        _ => {}
                    }
                    yield ChatStreamItem::Chunk(message);
                }
                if is_last {
                    break;
                }
            }
            let Report { usage, citations } = std::mem::take(&mut *report.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            if let Some(log) = &prepared.log {
                if !thinking.is_empty() {
                    log(&format!("Thinking:\n{thinking}\n\n"));
                }
                prepared.log_completion(&completion);
                if let Some(citations) = citations {
                    let lines: Vec<String> = citations.iter().enumerate().map(|(at, citation)| format!("{}: {citation}", at + 1)).collect();
                    log(&format!("Citations:\n{}\n\n", lines.join("\n")));
                }
            }
            yield ChatStreamItem::Done(Box::new(model.prompt_log(prepared.options, prompt, completion, usage)));
        }
        .boxed())
    }

    async fn stream_complete(&self, prompt: String, cancel: CancellationToken, options: CompletionOptions) -> Result<TextStream> {
        let model = self.0.clone();
        let prepared = model.prepare(options, &cancel).await?;
        let prompt = model.prompt_for_completion(&prompt, &prepared.options);
        model.log_request(&prepared, &prompt);
        let chunks = model.completion(&prompt, &prepared, cancel).await;
        let mut chunks = chunks.inspect_err(|_| prepared.log_completion(""))?;
        Ok(try_stream! {
            let mut completion = String::new();
            while let Some(chunk) = chunks.next().await {
                let text = render(&chunk.inspect_err(|_| prepared.log_completion(&completion))?).into_owned();
                completion += &text;
                yield TextStreamItem::Chunk(text);
            }
            prepared.log_completion(&completion);
            yield TextStreamItem::Done(Box::new(model.prompt_log(prepared.options, prompt, completion, None)));
        }
        .boxed())
    }

    /// The text of the whole answer. Tool calls and thinking are left out.
    async fn chat(&self, messages: Vec<ChatMessage>, cancel: CancellationToken, options: CompletionOptions) -> Result<ChatMessage> {
        let mut stream = self.stream_chat(messages, cancel, options).await?;
        while let Some(item) = stream.next().await {
            if let ChatStreamItem::Done(log) = item? {
                return Ok(ChatMessage::assistant(log.completion));
            }
        }
        Ok(ChatMessage::assistant(""))
    }

    async fn complete(&self, prompt: String, cancel: CancellationToken, options: CompletionOptions) -> Result<String> {
        let mut stream = self.stream_complete(prompt, cancel, options).await?;
        while let Some(item) = stream.next().await {
            if let TextStreamItem::Done(log) = item? {
                return Ok(log.completion);
            }
        }
        Ok(String::new())
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        match self.0.provider {
            Provider::OpenAi | Provider::KnoxChat | Provider::OpenRouter => self.0.openai_models().await,
            Provider::Anthropic | Provider::Mock | Provider::Test => Ok(Vec::new()),
        }
    }

    fn count_tokens(&self, text: &str) -> usize {
        count_tokens(text)
    }

    fn supports_images(&self) -> bool {
        self.0.supports_images()
    }

    /// The live list knows more than the config.
    fn supports_web_search(&self) -> bool {
        let is_parameter = |name: &String| matches!(name.as_str(), "web_search" | "web_search_options");
        self.0.description.supported_parameters.iter().flatten().any(is_parameter)
            || self.capabilities().and_then(|capabilities| capabilities.web_search) == Some(true)
            || self.0.shared.catalogs.supports_web_search(&self.0.description)
    }

    fn supports_completions(&self) -> bool {
        self.0.supports_completions()
    }

    fn supports_prefill(&self) -> bool {
        self.0.provider == Provider::Anthropic
    }
}

#[cfg(test)]
mod tests;
