// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A model and a host that follow a script, for the tests of the loop.

use super::agent_loop::LoopHost;
use anyhow::{Error, Result, anyhow, bail};
use async_stream::try_stream;
use async_trait::async_trait;
use futures::StreamExt;
use knox_llm::Jev;
use knox_llm::oauth::session::SessionKeys;
use knox_types::protocol::events::{ChatTurnEvent, LoopToolCall};
use knox_types::*;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A part of a streamed answer.
#[derive(Clone)]
pub enum Piece {
    Say(String),
    Think(String),
    /// Id, name and arguments, all in one chunk.
    Call(Option<String>, String, String),
    Chunk(ChatMessage),
    /// The provider's count of the prompt.
    Usage(u64),
    Fail(Arc<dyn Fn() -> Error + Send + Sync>),
    /// Cancels, and goes on as a provider that does not notice.
    Cancel(CancellationToken),
    /// Nothing more comes.
    Hang,
}

pub fn say(text: &str) -> Piece {
    Piece::Say(text.into())
}

pub fn call(id: &str, name: &str, args: Value) -> Piece {
    Piece::Call(Some(id.into()), name.into(), args.to_string())
}

pub fn fail(message: &str) -> Piece {
    let message = message.to_string();
    Piece::Fail(Arc::new(move || anyhow!("{message}")))
}

/// Gives one answer after the other, and then the last one again.
pub struct Model {
    description: ModelDescription,
    context_length: u64,
    script: Box<dyn Fn(usize, &[ChatMessage]) -> Vec<Piece> + Send + Sync>,
    requests: Mutex<Vec<Request>>,
    asked: AtomicUsize,
    keeps_requests: bool,
    open: Arc<AtomicUsize>,
}

#[derive(Clone)]
pub struct Request {
    pub messages: Vec<ChatMessage>,
    pub options: CompletionOptions,
}

impl Request {
    pub fn tools(&self) -> Option<Vec<&str>> {
        self.options.tools.as_ref().map(|tools| tools.iter().map(Tool::name).collect())
    }
}

struct Open(Arc<AtomicUsize>);

impl Drop for Open {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Model {
    pub fn new(script: impl IntoIterator<Item = Vec<Piece>>) -> Self {
        let script: Vec<Vec<Piece>> = script.into_iter().collect();
        Self::with_script(move |round, _| script.get(round.min(script.len().saturating_sub(1))).cloned().unwrap_or_default())
    }

    pub fn with_script(script: impl Fn(usize, &[ChatMessage]) -> Vec<Piece> + Send + Sync + 'static) -> Self {
        let options = CompletionOptions { max_tokens: Some(1_000), ..Default::default() };
        Self {
            description: ModelDescription {
                title: "Scripted".into(),
                provider: "mock".into(),
                model: "claude-sonnet".into(),
                completion_options: Some(options),
                ..Default::default()
            },
            context_length: 32_000,
            script: Box::new(script),
            requests: Mutex::default(),
            asked: AtomicUsize::new(0),
            keeps_requests: true,
            open: Arc::default(),
        }
    }

    pub fn with_context_length(self, context_length: u64) -> Self {
        Self { context_length, ..self }
    }

    /// Does not keep what it is asked.
    pub fn without_requests(self) -> Self {
        Self { keeps_requests: false, ..self }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    pub fn count(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    /// Streams that nobody has read to the end or dropped.
    pub fn open_streams(&self) -> usize {
        self.open.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Llm for Model {
    fn description(&self) -> &ModelDescription {
        &self.description
    }

    fn unique_id(&self) -> &str {
        "scripted"
    }

    fn context_length(&self) -> u64 {
        self.context_length
    }

    async fn stream_chat(&self, messages: Vec<ChatMessage>, _: CancellationToken, options: CompletionOptions) -> Result<ChatStream> {
        let pieces = (self.script)(self.asked.fetch_add(1, Ordering::SeqCst), &messages);
        if self.keeps_requests {
            self.requests.lock().unwrap().push(Request { messages, options });
        }
        self.open.fetch_add(1, Ordering::SeqCst);
        let open = Open(Arc::clone(&self.open));
        Ok(try_stream! {
            let _open = open;
            for piece in pieces {
                match piece {
                    Piece::Say(text) => yield ChatStreamItem::Chunk(ChatMessage::assistant(text)),
                    Piece::Think(text) => yield ChatStreamItem::Chunk(ChatMessage::Thinking(ThinkingMessage { content: text.into(), ..Default::default() })),
                    Piece::Call(id, name, arguments) => {
                        let function = FunctionCallDelta { name: Some(name), arguments: Some(arguments) };
                        let call = ToolCallDelta { id, kind: Some(FunctionTag::Function), index: None, function: Some(function) };
                        yield ChatStreamItem::Chunk(ChatMessage::Assistant(AssistantMessage { tool_calls: Some(vec![call]), ..Default::default() }));
                    }
                    Piece::Chunk(chunk) => yield ChatStreamItem::Chunk(chunk),
                    Piece::Usage(tokens) => {
                        let usage = PromptUsage { prompt_tokens: Some(tokens), ..Default::default() };
                        yield ChatStreamItem::Done(Box::new(PromptLog { usage: Some(usage), ..Default::default() }));
                    }
                    Piece::Fail(error) => Err(error())?,
                    Piece::Cancel(cancel) => cancel.cancel(),
                    Piece::Hang => std::future::pending().await,
                }
            }
        }
        .boxed())
    }

    async fn stream_complete(&self, _: String, _: CancellationToken, _: CompletionOptions) -> Result<TextStream> {
        bail!("not scripted")
    }

    async fn chat(&self, _: Vec<ChatMessage>, _: CancellationToken, _: CompletionOptions) -> Result<ChatMessage> {
        bail!("not scripted")
    }

    async fn complete(&self, _: String, _: CancellationToken, _: CompletionOptions) -> Result<String> {
        Ok("Earlier work.".into())
    }

    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn count_tokens(&self, text: &str) -> usize {
        knox_llm::messages::tokens::count_tokens(text)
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

pub fn tool(name: &str, readonly: bool) -> Tool {
    let mut tool = Tool { readonly, ..Default::default() };
    tool.function.name = name.into();
    tool
}

pub fn output(text: impl Into<String>) -> Result<Vec<ContextItem>, ToolCallError> {
    Ok(vec![ContextItem::new("out", "ok", text)])
}

type Run = dyn Fn(&str, &Value) -> Result<Vec<ContextItem>, ToolCallError> + Send + Sync;

/// Runs tools with a function, and remembers what happened.
pub struct Host {
    run: Box<Run>,
    delay: Duration,
    pub events: Mutex<Vec<ChatTurnEvent>>,
    /// The names of the tools that ran, and their arguments.
    pub ran: Mutex<Vec<(String, Value)>>,
    active: AtomicUsize,
    pub most_active: AtomicUsize,
    pub on_event: Mutex<Option<Box<dyn Fn(&ChatTurnEvent) + Send + Sync>>>,
}

impl Host {
    pub fn new(run: impl Fn(&str, &Value) -> Result<Vec<ContextItem>, ToolCallError> + Send + Sync + 'static) -> Self {
        Self {
            run: Box::new(run),
            delay: Duration::ZERO,
            events: Mutex::default(),
            ran: Mutex::default(),
            active: AtomicUsize::new(0),
            most_active: AtomicUsize::new(0),
            on_event: Mutex::default(),
        }
    }

    pub fn saying(text: &'static str) -> Self {
        Self::new(move |_, _| output(text))
    }

    pub fn with_delay(self, delay: Duration) -> Self {
        Self { delay, ..self }
    }

    pub fn when(self, on_event: impl Fn(&ChatTurnEvent) + Send + Sync + 'static) -> Self {
        *self.on_event.lock().unwrap() = Some(Box::new(on_event));
        self
    }

    pub fn events(&self) -> Vec<ChatTurnEvent> {
        self.events.lock().unwrap().clone()
    }

    pub fn ran(&self) -> Vec<String> {
        self.ran.lock().unwrap().iter().map(|(name, _)| name.clone()).collect()
    }
}

struct Active<'a>(&'a AtomicUsize);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl LoopHost for Host {
    fn emit(&self, event: ChatTurnEvent) {
        if let Some(on_event) = &*self.on_event.lock().unwrap() {
            on_event(&event);
        }
        self.events.lock().unwrap().push(event);
    }

    async fn run(&self, tool: &Tool, call: &LoopToolCall) -> Result<Vec<ContextItem>, ToolCallError> {
        let args = Value::Object(call.args.clone());
        self.ran.lock().unwrap().push((tool.name().into(), args.clone()));
        self.most_active.fetch_max(self.active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        let _active = Active(&self.active);
        // Tools wait for something, so that others start in between.
        tokio::task::yield_now().await;
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        (self.run)(tool.name(), &args)
    }
}

/// An HTTP server on this machine that answers each request with a head and a body, until it is dropped.
pub struct Server {
    pub address: String,
    received: Arc<Mutex<Vec<(String, String)>>>,
}

impl Server {
    pub fn start(answer: impl Fn(&str) -> (&'static str, String) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let received = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::downgrade(&received);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (Ok(stream), Some(received)) = (stream, requests.upgrade()) else { return };
                let mut request = BufReader::new(stream);
                let (head, body) = read_request(&mut request);
                let (kind, answer) = answer(&body);
                received.lock().unwrap().push((head, body));
                let head = format!("HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", answer.len());
                request.get_mut().write_all(format!("{head}{answer}").as_bytes()).unwrap();
            }
        });
        Self { address, received }
    }

    /// The head and the body of each request.
    pub fn received(&self) -> Vec<(String, String)> {
        self.received.lock().unwrap().clone()
    }

    pub fn count(&self) -> usize {
        self.received.lock().unwrap().len()
    }
}

fn read_request(request: &mut BufReader<TcpStream>) -> (String, String) {
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        if request.read_line(&mut head).unwrap() == 0 {
            break;
        }
    }
    let length = head.lines().find_map(|line| line.to_lowercase().strip_prefix("content-length:")?.trim().parse().ok()).unwrap_or(0);
    let mut body = vec![0; length];
    request.read_exact(&mut body).unwrap();
    (head, String::from_utf8(body).unwrap())
}

/// Jev that always gives these answers, and whose failures count.
pub fn jev(answers: Value) -> (Jev, Server) {
    let server = Server::start(move |_| ("application/json", json!({"model": "m", "answers": answers}).to_string()));
    let jev = Jev::with_origin(SessionKeys::default(), Some(format!("http://{}", server.address)));
    jev.configure(Some(&serde_json::from_value(json!({"enabled": true, "apiKey": "k", "failOpen": false})).unwrap()), &[]);
    (jev, server)
}

/// Answers of the user to the questions of a turn, in order; the last one counts for the rest.
pub fn answering(session_id: &'static str, answers: &[(bool, bool)]) -> impl Fn(&ChatTurnEvent) + Send + Sync + use<> {
    let answers = Mutex::new(answers.iter().copied().collect::<VecDeque<_>>());
    move |event| {
        if let ChatTurnEvent::ToolAsk { call_id, awaits_user: false, .. } = event {
            let mut answers = answers.lock().unwrap();
            let (allow, always) = if answers.len() > 1 { answers.pop_front().unwrap() } else { answers[0] };
            let decision = knox_config::permissions::approval::ApprovalDecision { allow, always };
            assert!(knox_config::permissions::approval::resolve(session_id, call_id, decision));
        }
    }
}
