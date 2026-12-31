// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Help for the tests of this crate.

use crate::ast::Grammars;
use crate::edit::DiffStream;
use anyhow::{Result, bail};
use async_stream::try_stream;
use futures::{StreamExt, TryStreamExt, stream};
use knox_types::{
    AssistantMessage, CancellationToken, ChatMessage, ChatStream, ChatStreamItem, CompletionOptions, DiffLine, DiffLineType, FunctionCallDelta, FunctionTag,
    Llm, ModelDescription, TextStream, TextStreamItem, ToolCallDelta,
};
use knox_util::log::Logger;
use serde::de::DeserializeOwned;
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

const LOG: Logger = Logger("Test");

/// A file in `fixtures`, which the TypeScript wrote.
pub fn fixture<T: DeserializeOwned>(name: &str) -> T {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures").join(name);
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))).unwrap()
}

/// The log of the hooks, empty. It is one for the process, so a test that runs hooks or reads what ran has it for itself.
pub async fn hook_log() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let guard = LOCK.lock().await;
    knox_config::hooks::log::clear();
    guard
}

/// The grammars that 2.x downloads for its build (`node scripts/treeSitterGrammars.mts` in `extensions/knox`). They are not in
/// the repository, so a test without them ends early.
pub fn grammars() -> Option<Arc<Grammars>> {
    static GRAMMARS: LazyLock<Option<Arc<Grammars>>> = LazyLock::new(|| {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../knoxcoder/extensions/knox/.cache/tree-sitter-wasms");
        folder.is_dir().then(|| Arc::new(Grammars::new(folder)))
    });
    if GRAMMARS.is_none() {
        eprintln!("Skipped: knoxcoder/extensions/knox/.cache/tree-sitter-wasms is missing");
    }
    GRAMMARS.clone()
}

/// Each line with its sign, as in a unified diff.
pub fn signed(diff: &[DiffLine]) -> Vec<String> {
    let sign = |kind| match kind {
        DiffLineType::Same => ' ',
        DiffLineType::Old => '-',
        DiffLineType::New => '+',
    };
    diff.iter().map(|line| format!("{}{}", sign(line.kind), line.line)).collect()
}

pub async fn signed_stream(diff: DiffStream) -> Result<Vec<String>> {
    Ok(signed(&diff.try_collect::<Vec<_>>().await?))
}

pub fn assistant_with_call(content: &str, id: &str, name: &str, arguments: &str) -> ChatMessage {
    let function = FunctionCallDelta { name: Some(name.into()), arguments: Some(arguments.into()) };
    let call = ToolCallDelta { id: Some(id.into()), kind: Some(FunctionTag::Function), index: None, function: Some(function) };
    ChatMessage::Assistant(AssistantMessage { content: content.into(), tool_calls: Some(vec![call]), ..Default::default() })
}

/// The output of a kernel build that fails.
pub fn gcc_log() -> String {
    let compiled: String = (0..40).map(|i| format!("  CC      kernel/foo{i}.o\n")).collect();
    format!("{compiled}mm/filemap.c:42:5: error: implicit declaration of function 'copy_to_user'\nmake[2]: *** [mm/filemap.o] Error 1")
}

#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub prompt: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub options: CompletionOptions,
}

/// A model that gives prepared answers in chunks of a few characters, one answer per request.
pub struct ScriptedLlm {
    description: ModelDescription,
    answers: Mutex<VecDeque<String>>,
    requests: Mutex<Vec<Request>>,
    delay: Duration,
    context_length: u64,
    token_count: fn(&str) -> usize,
    open: Arc<AtomicUsize>,
}

fn ensure(is_running: bool) -> Result<()> {
    if is_running { Ok(()) } else { bail!("cancelled") }
}

/// Counts a request until its stream is gone.
struct Open(Arc<AtomicUsize>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ScriptedLlm {
    pub fn new<T: Into<String>>(answers: impl IntoIterator<Item = T>) -> Self {
        Self {
            description: ModelDescription { title: "Scripted".into(), provider: "mock".into(), model: "claude-sonnet".into(), ..Default::default() },
            answers: Mutex::new(answers.into_iter().map(Into::into).collect()),
            requests: Mutex::default(),
            delay: Duration::ZERO,
            context_length: 32_000,
            token_count: knox_llm::messages::tokens::count_tokens,
            open: Arc::default(),
        }
    }

    pub fn with_model(mut self, model: &str) -> Self {
        self.description.model = model.into();
        self
    }

    pub fn with_context_length(mut self, tokens: u64) -> Self {
        self.context_length = tokens;
        self
    }

    pub fn with_token_count(mut self, count: fn(&str) -> usize) -> Self {
        self.token_count = count;
        self
    }

    /// Waits this long before each chunk.
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    pub fn open_requests(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }

    fn answer(&self, request: Request, cancel: CancellationToken) -> Result<stream::BoxStream<'static, Result<String>>> {
        LOG.debug(format_args!("{request:?}"));
        self.requests.lock().unwrap().push(request);
        let Some(answer) = self.answers.lock().unwrap().pop_front() else { bail!("no answer left") };
        self.open.fetch_add(1, Ordering::SeqCst);
        let (open, delay) = (Open(self.open.clone()), self.delay);
        Ok(try_stream! {
            let _open = open;
            let text: Vec<char> = answer.chars().collect();
            for chunk in text.chunks(7) {
                let is_cancelled = tokio::time::timeout(delay, cancel.cancelled()).await.is_ok();
                ensure(!is_cancelled)?;
                yield chunk.iter().collect::<String>();
            }
        }
        .boxed())
    }
}

#[async_trait::async_trait]
impl Llm for ScriptedLlm {
    fn description(&self) -> &ModelDescription {
        &self.description
    }

    fn unique_id(&self) -> &str {
        "scripted"
    }

    fn context_length(&self) -> u64 {
        self.context_length
    }

    async fn stream_chat(&self, messages: Vec<ChatMessage>, cancel: CancellationToken, options: CompletionOptions) -> Result<ChatStream> {
        let answer = self.answer(Request { prompt: None, messages, options }, cancel)?;
        Ok(answer.map(|chunk| Ok(ChatStreamItem::Chunk(ChatMessage::assistant(chunk?)))).boxed())
    }

    async fn stream_complete(&self, prompt: String, cancel: CancellationToken, options: CompletionOptions) -> Result<TextStream> {
        let answer = self.answer(Request { prompt: Some(prompt), messages: Vec::new(), options }, cancel)?;
        Ok(answer.map(|chunk| Ok(TextStreamItem::Chunk(chunk?))).boxed())
    }

    async fn chat(&self, _: Vec<ChatMessage>, _: CancellationToken, _: CompletionOptions) -> Result<ChatMessage> {
        bail!("not scripted")
    }

    async fn complete(&self, prompt: String, cancel: CancellationToken, options: CompletionOptions) -> Result<String> {
        let mut answer = self.answer(Request { prompt: Some(prompt), messages: Vec::new(), options }, cancel)?;
        let mut text = String::new();
        while let Some(chunk) = answer.next().await {
            text += &chunk?;
        }
        Ok(text)
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn count_tokens(&self, text: &str) -> usize {
        (self.token_count)(text)
    }

    fn supports_images(&self) -> bool {
        false
    }

    fn supports_completions(&self) -> bool {
        true
    }

    fn supports_prefill(&self) -> bool {
        true
    }
}
