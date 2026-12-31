// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A language model as the agent, memory and tools call it (`ILLM` in `core/index.d.ts`). `knox_llm` implements it.

use crate::{CacheBehavior, CancellationToken, ChatMessage, CompletionOptions, ModelCapability, ModelDescription, PromptLog, RequestOptions};
use anyhow::Result;
use async_trait::async_trait;
use futures::stream::BoxStream;

/// One item of a chat stream. TypeScript's generator returned the log; here it is the last item.
#[derive(Clone, Debug, PartialEq)]
pub enum ChatStreamItem {
    Chunk(ChatMessage),
    Done(Box<PromptLog>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum TextStreamItem {
    Chunk(String),
    Done(Box<PromptLog>),
}

pub type ChatStream = BoxStream<'static, Result<ChatStreamItem>>;
pub type TextStream = BoxStream<'static, Result<TextStreamItem>>;

#[async_trait]
pub trait Llm: Send + Sync {
    /// Everything the config says about the model: id, title, keys, capabilities, options.
    fn description(&self) -> &ModelDescription;
    fn unique_id(&self) -> &str;
    fn context_length(&self) -> u64;

    fn provider(&self) -> &str {
        &self.description().provider
    }
    fn model(&self) -> &str {
        &self.description().model
    }
    fn title(&self) -> &str {
        &self.description().title
    }
    fn completion_options(&self) -> CompletionOptions {
        self.description().completion_options.clone().unwrap_or_default()
    }
    fn request_options(&self) -> Option<&RequestOptions> {
        self.description().request_options.as_ref()
    }
    fn capabilities(&self) -> Option<&ModelCapability> {
        self.description().capabilities.as_ref()
    }
    fn cache_behavior(&self) -> Option<&CacheBehavior> {
        self.description().cache_behavior.as_ref()
    }

    /// Dropping the stream or cancelling `cancel` closes the connection.
    async fn stream_chat(&self, messages: Vec<ChatMessage>, cancel: CancellationToken, options: CompletionOptions) -> Result<ChatStream>;
    async fn stream_complete(&self, prompt: String, cancel: CancellationToken, options: CompletionOptions) -> Result<TextStream>;
    async fn chat(&self, messages: Vec<ChatMessage>, cancel: CancellationToken, options: CompletionOptions) -> Result<ChatMessage>;
    async fn complete(&self, prompt: String, cancel: CancellationToken, options: CompletionOptions) -> Result<String>;
    async fn list_models(&self) -> Result<Vec<String>>;

    fn count_tokens(&self, text: &str) -> usize;
    fn supports_images(&self) -> bool;
    /// The provider itself can search the web. This is what the config says; a model with a live catalog knows more.
    fn supports_web_search(&self) -> bool {
        let listed = self.description().supported_parameters.iter().flatten().any(|name| matches!(name.as_str(), "web_search" | "web_search_options"));
        listed || self.capabilities().and_then(|capabilities| capabilities.web_search) == Some(true)
    }
    fn supports_completions(&self) -> bool;
    fn supports_prefill(&self) -> bool;
}
