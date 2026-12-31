// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A model that follows a script, and seats that run on it.

use crate::chart::{OrgChart, OrgPreset};
use crate::department::Office;
use crate::jobs::SeatJobs;
use crate::policy::session_catalog;
use crate::seat::{SeatKit, SeatSessions};
use crate::staffing::Staffing;
use crate::trees::TicketTree;
use anyhow::{Result, bail};
use async_trait::async_trait;
use futures::{StreamExt, stream};
use knox_agent::turn::agent_loop::LoopOptions;
use knox_brain::thompson::Seeded;
use knox_config::permissions::PermissionGate;
use knox_tools::context::{Services, ToolContext};
use knox_tools::registry::{Offer, basic_tools};
use knox_types::*;
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::TempDir;
use knox_util::uri;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

/// One answer.
#[derive(Clone, Debug, Default)]
pub struct Answer {
    pub text: String,
    pub calls: Vec<(String, Value)>,
    /// Tokens of the prompt and of the answer, as the provider counts them.
    pub usage: Option<(u64, u64)>,
}

pub fn says(text: impl Into<String>) -> Answer {
    Answer { text: text.into(), ..Answer::default() }
}

pub fn calls(name: &str, args: Value) -> Answer {
    Answer { calls: vec![(name.into(), args)], ..Answer::default() }
}

/// What the model was asked.
#[derive(Clone, Debug)]
pub struct Request {
    pub messages: Vec<ChatMessage>,
    pub options: CompletionOptions,
}

impl Request {
    pub fn tools(&self) -> Vec<&str> {
        self.options.tools.iter().flatten().map(Tool::name).collect()
    }

    /// Who asks.
    pub fn seat(&self) -> String {
        let system = self.messages.first().map(knox_llm::messages::content::render).unwrap_or_default();
        system.split_once("You hold seat \"").and_then(|(_, rest)| rest.split_once('"')).map_or("?", |(seat, _)| seat).into()
    }

    /// The text of all messages.
    pub fn text(&self) -> String {
        self.messages.iter().map(knox_llm::messages::content::render).collect::<Vec<_>>().join("\n")
    }
}

type Script = dyn Fn(usize, &Request) -> Result<Answer> + Send + Sync;

pub struct Model {
    description: ModelDescription,
    script: Box<Script>,
    pub requests: Mutex<Vec<Request>>,
}

impl Model {
    /// The script gets the number of the request, from 0.
    pub fn new(script: impl Fn(usize, &Request) -> Result<Answer> + Send + Sync + 'static) -> Arc<Self> {
        let options = CompletionOptions { max_tokens: Some(1_000), ..CompletionOptions::default() };
        let description = ModelDescription {
            title: "Scripted".into(),
            provider: "mock".into(),
            model: "claude-sonnet".into(),
            completion_options: Some(options),
            ..ModelDescription::default()
        };
        Arc::new(Self { description, script: Box::new(script), requests: Mutex::default() })
    }

    /// A script for each seat. Its name is in the prompt of its charter. `on_turn` hears of each request before it is answered.
    pub fn of_seats(scripts: impl IntoIterator<Item = (&'static str, Vec<Answer>)>, on_turn: impl Fn(&str) + Send + Sync + 'static) -> Arc<Self> {
        let scripts: Mutex<HashMap<&str, VecDeque<Answer>>> = Mutex::new(scripts.into_iter().map(|(seat, answers)| (seat, answers.into())).collect());
        Self::new(move |_, request| {
            let seat = request.seat();
            on_turn(&seat);
            Ok(scripts.lock().get_mut(seat.as_str()).and_then(VecDeque::pop_front).unwrap_or_else(|| says("(no script)")))
        })
    }

    /// One answer after the other, and then the last one again.
    pub fn with(answers: impl IntoIterator<Item = Answer>) -> Arc<Self> {
        let answers: Vec<Answer> = answers.into_iter().collect();
        Self::new(move |at, _| Ok(answers[at.min(answers.len() - 1)].clone()))
    }

    pub fn asked(&self) -> usize {
        self.requests.lock().len()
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
        200_000
    }
    async fn stream_chat(&self, messages: Vec<ChatMessage>, _: CancellationToken, options: CompletionOptions) -> Result<ChatStream> {
        let request = Request { messages, options };
        let at = {
            let mut requests = self.requests.lock();
            requests.push(request.clone());
            requests.len() - 1
        };
        let answer = (self.script)(at, &request)?;
        let mut items = Vec::new();
        if !answer.text.is_empty() {
            items.push(Ok(ChatStreamItem::Chunk(ChatMessage::assistant(answer.text))));
        }
        for (n, (name, args)) in answer.calls.into_iter().enumerate() {
            let function = FunctionCallDelta { name: Some(name), arguments: Some(args.to_string()) };
            let call = ToolCallDelta { id: Some(format!("call_{at}_{n}")), kind: Some(FunctionTag::Function), index: None, function: Some(function) };
            let message = AssistantMessage { tool_calls: Some(vec![call]), ..AssistantMessage::default() };
            items.push(Ok(ChatStreamItem::Chunk(ChatMessage::Assistant(message))));
        }
        if let Some((prompt, completion)) = answer.usage {
            let usage = PromptUsage { prompt_tokens: Some(prompt), completion_tokens: Some(completion), ..PromptUsage::default() };
            items.push(Ok(ChatStreamItem::Done(Box::new(PromptLog { usage: Some(usage), ..PromptLog::default() }))));
        }
        Ok(stream::iter(items).boxed())
    }
    async fn stream_complete(&self, _: String, _: CancellationToken, _: CompletionOptions) -> Result<TextStream> {
        bail!("not scripted")
    }
    async fn chat(&self, _: Vec<ChatMessage>, _: CancellationToken, _: CompletionOptions) -> Result<ChatMessage> {
        bail!("not scripted")
    }
    async fn complete(&self, _: String, _: CancellationToken, _: CompletionOptions) -> Result<String> {
        bail!("not scripted")
    }
    async fn list_models(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn count_tokens(&self, text: &str) -> usize {
        text.len() / 4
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

/// A folder of the user, with a checkout of KX-1 beside it.
pub struct Desk {
    folder: TempDir,
}

impl Desk {
    pub fn new(files: &[(&str, &str)]) -> Self {
        let desk = Self { folder: TempDir::new("org-desk") };
        for root in [desk.workspace(), desk.checkout()] {
            fs::create_dir_all(&root).unwrap();
            for (path, text) in files {
                let at = root.join(path);
                fs::create_dir_all(at.parent().unwrap()).unwrap();
                fs::write(at, text).unwrap();
            }
        }
        desk
    }

    pub fn workspace(&self) -> PathBuf {
        self.folder.path().join("ws")
    }

    pub fn checkout(&self) -> PathBuf {
        self.folder.path().join("KX-1")
    }

    pub fn tree(&self) -> TicketTree {
        TicketTree { ticket_id: "KX-1".into(), branch: "knox/KX-1".into(), path: self.checkout(), ..TicketTree::default() }
    }

    /// Seats on this model that may do what Auto allows.
    pub fn seats(&self, office: &Office, model: Arc<Model>) -> SeatSessions {
        let permissions = PermissionGate { mode: PermissionMode::FullAuto, unattended: true, ..PermissionGate::default() };
        let editor = Arc::new(FileSystemIde::new(uri::from_path(&self.workspace())).with_remote_name("local"));
        let kit = SeatKit {
            context: ToolContext::new(editor, model, Arc::new(Services::default())),
            models: HashMap::new(),
            catalog: session_catalog(&Offer::default().select(basic_tools()), &permissions),
            permissions,
            options: LoopOptions::default(),
            workspace_dir: self.workspace(),
            repos: BTreeMap::new(),
            memory_session: None,
        };
        SeatSessions {
            office: office.clone(),
            memory: None,
            kit,
            staffing: Staffing::new(office.clone(), Seeded::new(1)),
            jobs: SeatJobs::default(),
            run_id: "r1".into(),
        }
    }
}

/// The chart of every preset.
pub fn charts() -> impl Iterator<Item = (OrgPreset, OrgChart)> {
    OrgPreset::ALL.iter().map(|preset| (*preset, super::chart(*preset)))
}
