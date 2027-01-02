// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Runs one message of a user through the whole agent and collects the result (`eval/harness.ts`).

use crate::commands::{self, Commands};
use crate::rust_metrics::RustMetrics;
use anyhow::bail;
use async_trait::async_trait;
use knox_agent::turn::agent_loop::render_items;
use knox_checkpoints::host::{Choice, Host, Level, Progress, Question};
use knox_checkpoints::manager::CheckpointManager;
use knox_config::policy::paths::{home_dir, is_outside_workspace};
use knox_core::features::Features;
use knox_core::memory::Switches;
use knox_core::testing::{Guard, Setup, TestHost, World, answer, says, turn};
use knox_llm::catalog::pricing::Usage;
use knox_llm::testing::Reply;
use knox_tools::testing::git_in;
use knox_types::protocol::events::{ChatTurnEvent, StoppedReason};
use knox_types::protocol::turn::{RunChatTurn, StartTurn};
use knox_types::{ChatHistoryItem, IdeSettings, ToolSetting};
use knox_util::testing::GlobalDir;
use knox_util::uri;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Texts by their path in the workspace, with `/`.
pub type Files = BTreeMap<String, String>;

pub fn files<const N: usize>(files: [(&str, &str); N]) -> Files {
    files.map(|(name, text)| (name.to_string(), text.to_string())).into()
}

/// The model that works on a task.
pub enum Model {
    /// Gives these answers one after the other, and says nothing after the last.
    Script(Vec<Reply>),
    /// Gets the number of requests before and the body of each request.
    Answers(Box<dyn Fn(usize, &Value) -> Reply + Send + Sync>),
    /// A model as `config.yaml` describes it, by its name there.
    Real { name: String, yaml: String },
}

/// An answer of a script that calls tools.
pub fn step<const N: usize>(calls: [(&str, Value); N]) -> Reply {
    let calls: Vec<_> = calls
        .iter()
        .enumerate()
        .map(|(index, (name, args))| {
            let id = format!("{name}-{index}");
            json!({ "index": index, "id": id, "type": "function", "function": { "name": name, "arguments": args.to_string() } })
        })
        .collect();
    answer(&[json!({ "role": "assistant", "content": "", "tool_calls": calls })])
}

pub struct Task {
    /// The chat before the message.
    pub history: Vec<ChatHistoryItem>,
    pub prompt: String,
    pub files: Files,
    pub model: Model,
    /// What `config.yaml` has besides the models, such as the `agent:` part.
    pub config: String,
    pub settings: IdeSettings,
    /// Tools that the agent does not have.
    pub without: Vec<&'static str>,
    /// The agent has an empty Memory Brain.
    pub memory: bool,
    /// The files are the first commit of a repository.
    pub git: bool,
    /// Without it the commands of a script run, but cargo does not use the network. Those of a real model never run.
    pub commands: Option<Commands>,
    /// How many tokens a scripted model takes.
    pub context_length: Option<u64>,
}

impl Task {
    pub fn new(prompt: &str, files: Files, model: Model) -> Self {
        Self {
            history: Vec::new(),
            prompt: prompt.into(),
            files,
            model,
            config: String::new(),
            settings: IdeSettings::default(),
            without: Vec::new(),
            memory: false,
            git: false,
            commands: None,
            context_length: None,
        }
    }

    pub fn scripted<const N: usize>(prompt: &str, files: Files, script: [Reply; N]) -> Self {
        Self::new(prompt, files, Model::Script(script.into()))
    }

    pub fn with_config(mut self, config: &str) -> Self {
        self.config = config.into();
        self
    }

    pub fn with_commands(mut self, commands: impl Fn(&str, &Files) -> Option<commands::Answer> + Send + Sync + 'static) -> Self {
        self.commands = Some(Arc::new(commands));
        self
    }

    pub async fn run(self) -> Outcome {
        Agent::open(self).await.run().await
    }
}

/// A call of a tool and its result.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Call {
    pub name: String,
    pub args: Map<String, Value>,
    pub ok: bool,
    pub error: Option<String>,
    /// What the tool gave back, as the model reads it.
    pub output: String,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub stopped: StoppedReason,
    /// Answers of the model that called tools or were not taken for the end.
    pub steps: u32,
    pub summary: String,
    pub files: Files,
    pub calls: Vec<Call>,
    /// The bodies of the requests to a scripted model.
    pub requests: Vec<Value>,
    pub usage: Usage,
    /// For a workspace with a `Cargo.toml`.
    pub rust: Option<RustMetrics>,
}

impl Outcome {
    pub fn names(&self) -> Vec<&str> {
        self.calls.iter().map(|call| call.name.as_str()).collect()
    }

    pub fn file(&self, name: &str) -> &str {
        self.files.get(name).map_or("", String::as_str)
    }
}

/// An agent in a folder of its own, with an empty home and real checkpoints.
pub struct Agent {
    pub world: World,
    pub checkpoints: Arc<CheckpointManager>,
    message: String,
    turn: RunChatTurn,
}

impl Agent {
    pub async fn open(task: Task) -> Self {
        let Task { mut history, prompt, files, model, config, settings, without, memory, git, commands, context_length } = task;
        let is_real = matches!(model, Model::Real { .. });
        // The store of the checkpoints takes its place when it is made.
        let (home, host) = (GlobalDir::new(), Arc::new(QuietHost::default()));
        let checkpoints = CheckpointManager::new(host.clone());
        let ripgrep = std::env::var_os("KNOX_TEST_RG").map(PathBuf::from).unwrap_or_default();
        let setup = Setup {
            files,
            config,
            settings,
            // A real model could write hooks, which are commands.
            host: TestHost { untrusted: is_real, ..Default::default() },
            features: Features { ripgrep, ..Default::default() },
            checkpoints: Some(checkpoints.clone()),
            home: Some(home),
            context_length,
            memory: memory.then(Switches::default),
            has_jev: false,
        };
        let mut name = "fake".to_string();
        let world = match model {
            Model::Script(script) => World::new(setup, &["fake"], move |_, before, _| script.get(before).cloned().unwrap_or_else(|| says(""))).await,
            Model::Answers(answers) => World::new(setup, &["fake"], move |_, before, body| answers(before, body)).await,
            Model::Real { name: real, yaml } => {
                name = real;
                World::with_models(setup, &yaml).await
            }
        };
        *host.0.lock().unwrap() = vec![world.dir.path().to_string_lossy().into_owned()];
        checkpoints.open().await;
        if git {
            git_in(world.dir.path(), &["init", "-q", "-b", "main"]);
            commit(world.dir.path(), "Start");
        }
        let commands = if is_real {
            *world.desk.guard.lock().unwrap() = Some(only_in(&[world.dir.path(), world.home.path()]));
            let (answers, no_shell) = (commands.unwrap_or_else(commands::no_shell), commands::no_shell());
            Some(Arc::new(move |command: &str, files: &Files| answers(command, files).or_else(|| no_shell(command, files))) as Commands)
        } else {
            commands
        };
        commands::answer(world.core.tools.shell_jobs(), world.dir.path().into(), commands);
        let message = turn(&prompt);
        history.extend(message.history);
        let mut turn = RunChatTurn { history, model_title: name, ..message };
        turn.tool_settings = Some(without.into_iter().map(|name| (name.to_string(), ToolSetting::Disabled)).collect());
        Self { world, checkpoints, message: prompt, turn }
    }

    /// The workspace.
    pub fn folder(&self) -> &Path {
        self.world.dir.path()
    }

    /// Sends the message and waits for the end of the turn.
    pub async fn run(&self) -> Outcome {
        let session_id = self.turn.session_id.clone();
        self.world.ask(StartTurn { session_id, user_message: self.message.clone(), ..Default::default() }).await;
        let ended = self.world.ask(self.turn.clone()).await;
        let (mut calls, mut usage) = (Vec::new(), Usage::default());
        for event in self.world.turn_events(&self.turn.session_id) {
            match event {
                ChatTurnEvent::Step(step) => calls.extend(step.results.into_iter().map(|result| Call {
                    name: result.call.name,
                    args: result.call.args,
                    ok: result.ok,
                    error: result.error,
                    output: render_items(&result.output),
                })),
                ChatTurnEvent::PromptLog(log) => {
                    let used = log.usage.unwrap_or_default();
                    let from_cache = used.cache_read_tokens.unwrap_or(0) + used.cache_write_tokens.unwrap_or(0);
                    usage.prompt_tokens += used.prompt_tokens.unwrap_or(0).saturating_sub(from_cache);
                    usage.generated_tokens += used.completion_tokens.unwrap_or(0);
                    usage.cache_read_tokens += used.cache_read_tokens.unwrap_or(0);
                    usage.cache_write_tokens += used.cache_write_tokens.unwrap_or(0);
                }
                _ => {}
            }
        }
        let files = files_in(self.folder());
        let rust = files.contains_key("Cargo.toml").then(|| RustMetrics::of(&calls));
        Outcome {
            stopped: serde_json::from_value(ended.stopped_reason.into()).expect("a reason of the loop"),
            steps: ended.steps,
            summary: ended.summary,
            files,
            calls,
            requests: self.world.requests(&self.turn.model_title),
            usage,
            rust,
        }
    }
}

/// Commits everything as somebody whose name the tests know.
pub fn commit(folder: &Path, message: &str) -> String {
    git_in(folder, &["add", "-A"]);
    git_in(folder, &["-c", "user.name=knox", "-c", "user.email=knox@example.com", "-c", "commit.gpgsign=false", "commit", "-qm", message]);
    git_in(folder, &["rev-parse", "--short", "HEAD"])
}

/// Keeps an agent in these folders.
fn only_in(folders: &[&Path]) -> Guard {
    let folders: Vec<_> = folders.iter().map(|folder| uri::from_path(folder)).collect();
    Arc::new(move |_, file| {
        let is_outside = is_outside_workspace(&uri::to_path(&file).to_string_lossy(), &folders, &home_dir());
        Box::pin(async move { if is_outside { bail!("{file} is outside of the workspace") } else { Ok(()) } })
    })
}

/// The texts of a workspace, without what git and the compilers keep there.
pub fn files_in(folder: &Path) -> Files {
    let (mut found, mut folders) = (Files::new(), vec![folder.to_path_buf()]);
    while let Some(next) = folders.pop() {
        for entry in fs::read_dir(next).into_iter().flatten().flatten() {
            let (path, name) = (entry.path(), entry.file_name());
            if path.is_dir() {
                if name != ".git" && name != "target" {
                    folders.push(path);
                }
            } else if let (Ok(text), Ok(name)) = (fs::read_to_string(&path), path.strip_prefix(folder)) {
                found.insert(name.to_string_lossy().replace('\\', "/"), text);
            }
        }
    }
    found
}

/// An editor for the checkpoints that has folders and nobody who answers.
#[derive(Default)]
struct QuietHost(Mutex<Vec<String>>);

struct Quiet;

impl Progress for Quiet {
    fn report(&self, _percent: f64, _message: &str) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

#[async_trait]
impl Host for QuietHost {
    fn workspace_folders(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
    fn setting(&self, _: &str) -> Option<Value> {
        None
    }
    async fn set_setting(&self, _: &str, _: Option<Value>) -> anyhow::Result<()> {
        Ok(())
    }
    fn unsaved_files(&self) -> Vec<String> {
        Vec::new()
    }
    fn machine_id(&self) -> String {
        "eval".into()
    }
    async fn secret(&self, _: &str) -> anyhow::Result<Option<String>> {
        Ok(None)
    }
    async fn set_secret(&self, _: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn notify(&self, _: Level, _: &str) {}
    async fn ask(&self, _: Question) -> Option<usize> {
        None
    }
    async fn choose(&self, _: &str, _: Vec<Choice>) -> Option<usize> {
        None
    }
    fn progress(&self, _: &str) -> Box<dyn Progress> {
        Box::new(Quiet)
    }
}
