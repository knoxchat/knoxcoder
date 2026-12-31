// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The models of the config, and answers of a model without the agent loop (`core/core/llm.ts`, `core/llm/streamChat.ts`).

use crate::{Core, lock};
use anyhow::{Context as _, Result};
use futures::StreamExt;
use knox_agent::commands::{self, CommandContext};
use knox_agent::compaction::{COMPACT_TRIGGER_RATIO, CompactionConfig, TurnCompaction, compact_with_model};
use knox_agent::edit::{DiffStream, stream_diff_lines};
use knox_agent::turn::budget::{self, Block, Kind};
use knox_config::agent_profile::WorkspaceKind;
use knox_config::config::KnoxConfig;
use knox_config::policy::config_policy;
use knox_config::skills::{self, Skills};
use knox_config::skills::{TurnInput, matched_hint, no_skill_hint, picked_hint, select_for_turn};
use knox_config::text::chat_title;
use knox_config::{rules, tool_names};
use knox_llm::Models;
use knox_llm::jev::{self, Judgment, SkillAdvice};
use knox_llm::messages::compile::Budget;
use knox_llm::messages::content::render;
use knox_llm::messages::tokens::count_tool_tokens;
use knox_llm::templates::EditRequest;
use knox_types::protocol::core::{ClipboardCacheAdd, DescribeChat, LlmComplete, LlmListModels, StreamChat, StreamDiffLines};
use knox_types::protocol::events::{CompactionApplied, UiEvent};
use knox_types::{AgentProfile, CancellationToken, ChatMessage, ChatStream, ChatStreamItem, CompletionOptions, Llm, ModelDescription, ModelRole};
use knox_util::i18n::{t, t_with};
use knox_util::log::Logger;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const LOG: Logger = Logger("Chat");

/// Room in the context for what the count of tokens misses.
const SAFETY_BUFFER: u64 = 350;
const DEFAULT_MAX_TOKENS: u64 = 2_048;

/// The models of the current config, each made once: a model learns its limits from the list of its provider, and keeps its connections.
pub(crate) struct ModelCache {
    models: Models,
    made: Mutex<Option<(Arc<KnoxConfig>, HashMap<String, Arc<dyn Llm>>)>>,
}

impl ModelCache {
    pub fn new(models: Models) -> Self {
        Self { models, made: Mutex::default() }
    }

    pub fn catalogs(&self) -> &knox_llm::catalog::Catalogs {
        &self.models.catalogs
    }

    fn get(&self, config: &Arc<KnoxConfig>, title: &str) -> Option<Arc<dyn Llm>> {
        let made = lock(&self.made);
        let (of, models) = made.as_ref()?;
        Arc::ptr_eq(of, config).then(|| models.get(title).cloned()).flatten()
    }

    fn make(&self, config: &Arc<KnoxConfig>, entry: &ModelDescription, unique_id: &str) -> Result<Arc<dyn Llm>> {
        // The system prompt has the instruction files of the project too. In 2.x they were read after the models were made, so no model got them.
        let description = ModelDescription { system_message: config.settings.system_message.clone(), ..entry.clone() };
        let model: Arc<dyn Llm> = Arc::new(self.models.from_description(description, unique_id)?);
        let mut made = lock(&self.made);
        if !made.as_ref().is_some_and(|(of, _)| Arc::ptr_eq(of, config)) {
            *made = Some((Arc::clone(config), HashMap::new()));
        }
        if let Some((_, models)) = &mut *made {
            return Ok(Arc::clone(models.entry(entry.title.clone()).or_insert(model)));
        }
        Ok(model)
    }
}

pub(crate) fn serve(core: &Arc<Core>) {
    core.on(|core, request: ClipboardCacheAdd| async move {
        if lock(&core.context.clipboard).add(&request.content) {
            core.messenger.send(UiEvent::RefreshSubmenuItems { providers: Some(vec!["clipboard".into()]) });
        }
        Ok(())
    });
    core.on(|core, request: LlmComplete| async move {
        core.model(&request.title).await?.complete(request.prompt, core.closed.child_token(), request.completion_options).await
    });
    core.on(|core, request: LlmListModels| async move {
        let Some(config) = core.current_config().await else { return Ok(Some(Vec::new())) };
        let models = &config.settings.models;
        let found = models.iter().find(|model| model.title == request.title).or_else(|| models.iter().find(|model| model.title.starts_with(&request.title)));
        let Some(found) = found else { return Ok(None) };
        let listed = async { core.model_of(&config, Some(&found.title)).await?.list_models().await }.await;
        Ok(listed.inspect_err(|error| LOG.debug(format_args!("Error listing models: {error:#}"))).ok())
    });
    core.on(|core, request: DescribeChat| async move {
        chat_title(&*core.model(&request.selected_model_title).await?, &request.text, core.closed.child_token()).await
    });
}

/// What a chat is about, as far as it chooses skills.
struct Chosen {
    judgment: Option<Judgment>,
    skills: Option<Arc<Skills>>,
    active: Vec<String>,
    workspace: Option<WorkspaceKind>,
}

impl Chosen {
    /// What the model is told besides the chat: skills that fit, whether to ask first, and what to be careful with.
    fn hints(&self, messages: &[ChatMessage]) -> String {
        let user = messages.iter().rev().find(|message| matches!(message, ChatMessage::User { .. })).map(|message| render(message).into_owned());
        let advice = self.judgment.as_ref().map(|judgment| &judgment.skill);
        let picked = advice.and_then(|advice| if let SkillAdvice::Use(name) = advice { Some(name.as_str()) } else { None });
        let visible = || self.skills.iter().flat_map(|skills| skills.visible(&self.active));
        let matched = user.map(|message| {
            let profile = self.judgment.as_ref().and_then(|judgment| judgment.profile);
            let input = TurnInput { message: &message, active: &self.active, picked, profile, workspace: self.workspace };
            matched_hint(&select_for_turn(visible(), input))
        });
        let skill = matched.filter(|hint| !hint.is_empty()).or_else(|| match advice? {
            SkillAdvice::None => None,
            SkillAdvice::NoneFits => Some(no_skill_hint().into()),
            SkillAdvice::Use(name) => visible().find(|skill| skill.name == *name).map(picked_hint),
        });
        let others = self.judgment.iter().flat_map(Judgment::hints).map(str::to_string);
        skill.into_iter().chain(others).collect::<Vec<_>>().join("\n\n")
    }
}

impl Core {
    /// The model with this title, or the first one.
    pub async fn model(&self, title: &str) -> Result<Arc<dyn Llm>> {
        self.model_of(&self.config.config().await?, Some(title)).await
    }

    pub(crate) async fn model_of(&self, config: &Arc<KnoxConfig>, title: Option<&str>) -> Result<Arc<dyn Llm>> {
        let entry = config.model(title)?;
        if let Some(model) = self.models.get(config, &entry.title) {
            return Ok(model);
        }
        let unique_id = self.ide.unique_id().await?;
        self.models.make(config, entry, &unique_id)
    }

    /// `config.selectedModelByRole`.
    pub(crate) async fn selected_model(&self, config: &Arc<KnoxConfig>, role: ModelRole) -> Option<Arc<dyn Llm>> {
        let selected = config.settings.selected_model_by_role.get(&role)?.as_ref()?;
        self.model_of(config, Some(&selected.title)).await.inspect_err(|error| LOG.warn(format_args!("{}: {error:#}", selected.title))).ok()
    }

    /// `None`: it is broken, which the UI shows by itself.
    pub(crate) async fn current_config(&self) -> Option<Arc<KnoxConfig>> {
        self.config.load().await.config.clone()
    }

    /// The config, or an error for the user.
    pub(crate) async fn loaded_config(&self) -> Result<Arc<KnoxConfig>> {
        self.current_config().await.with_context(|| t("configNotLoaded"))
    }

    /// The files that are open or in use, which decide which skills there are.
    pub(crate) async fn active_paths(&self) -> Vec<String> {
        rules::active_paths(&*self.ide).await
    }

    /// Tells the UI, and the memory, that a chat got shorter.
    fn chat_got_shorter(&self, compaction: CompactionApplied) {
        self.messenger.send(UiEvent::CompactionApplied(compaction.clone()));
        let memory = Arc::clone(&self.memory);
        self.spawn(async move { memory.compacted(&compaction).await });
    }

    /// An answer of the model without the agent loop, or the output of a slash command (`llm/streamChat`).
    pub async fn stream_chat(&self, request: StreamChat, cancel: CancellationToken) -> Result<ChatStream> {
        let StreamChat { messages, completion_options: mut options, title, slash_command } = request;
        let config = self.loaded_config().await?;
        let experimental = config.settings.experimental.clone().unwrap_or_default();
        let mut chosen = Chosen {
            judgment: None,
            skills: self.tools.skills.get(),
            active: self.active_paths().await,
            workspace: WorkspaceKind::of_workspace(&*self.ide).await,
        };
        let has_tools = options.tools.as_ref().is_some_and(|tools| !tools.is_empty());
        if let Some(turn) = jev::Turn::of_chat(&messages, has_tools) {
            let skills: Vec<jev::Skill> = chosen
                .skills
                .iter()
                .flat_map(|skills| skills.visible(&chosen.active))
                .map(|skill| jev::Skill { name: &skill.name, description: &skill.description, content: &skill.content })
                .collect();
            let is_auto = experimental.agent_profile_setting.or(experimental.agent_profile) == Some(AgentProfile::Auto);
            let turn = jev::Turn { skills: &skills, auto_profile: is_auto.then(|| chosen.workspace.into()), ..turn };
            let judgment = self.jev.judge_turn(&turn, &cancel).await?;
            LOG.info(format_args!("Using the model of the chat ({:?}): {}", judgment.source, judgment.reason));
            judgment.apply(&mut options);
            chosen.judgment = Some(judgment);
        }
        let llm = self.model_of(&config, Some(&title)).await?;

        if let Some(call) = slash_command {
            let known = &config.settings.slash_commands;
            if !known.iter().any(|command| command.name == call.command.name) {
                anyhow::bail!(t_with("unknownSlashCommand", &[("name", &call.command.name)]));
            }
            let cx = CommandContext {
                ide: Arc::clone(&self.ide),
                llm,
                history: messages,
                cancel,
                services: Arc::clone(&self.context),
                skills: chosen.skills,
                is_trusted: self.host.is_trusted(),
                policy: config_policy(Some(&experimental)),
            };
            return Ok(commands::run(known, call, cx).map(|text| Ok(ChatStreamItem::Chunk(ChatMessage::assistant(text?)))).boxed());
        }

        for tool in options.tools.iter_mut().flatten().filter(|tool| tool.name() == tool_names::SKILL) {
            let visible = chosen.skills.iter().flat_map(|skills| skills.visible(&chosen.active));
            tool.function.description = Some(skills::tool_description(visible));
        }
        let hints = chosen.hints(&messages);
        let compaction = TurnCompaction::default();
        let mut messages = messages;
        if experimental.use_llm_summarization == Some(true) {
            messages = self.summarize(&config, messages, &*llm, &options, &compaction, &cancel).await;
        }
        if !hints.is_empty() {
            messages = budget::pack(messages, vec![Block::new(Kind::Skill, hints)], budget::cap());
        }
        let turn = chosen.judgment.map(|judgment| {
            let picked = if let SkillAdvice::Use(name) = &judgment.skill { Some(name.clone()) } else { None };
            (judgment, picked)
        });
        let answer = compaction.scope(self.jev.stream_chat(&*llm, messages, options, turn, cancel)).await?;
        if let Some(event) = compaction.take_last() {
            self.chat_got_shorter(event);
        }
        Ok(answer)
    }

    /// Shortens a long chat with a summary that a model writes. When that fails, packing the request shortens it without one.
    async fn summarize(
        &self,
        config: &Arc<KnoxConfig>,
        messages: Vec<ChatMessage>,
        llm: &dyn Llm,
        options: &CompletionOptions,
        compaction: &TurnCompaction,
        cancel: &CancellationToken,
    ) -> Vec<ChatMessage> {
        let writer = self.selected_model(config, ModelRole::Summarize).await;
        let budget = Budget {
            context_length: llm.context_length(),
            max_tokens: options.max_tokens.or(llm.completion_options().max_tokens).unwrap_or(DEFAULT_MAX_TOKENS),
            tool_tokens: count_tool_tokens(options.tools.as_deref().unwrap_or_default()) as u64,
            safety_buffer: SAFETY_BUFFER,
        };
        let settings = CompactionConfig { max_history_ratio: COMPACT_TRIGGER_RATIO, ..Default::default() };
        let shorter = compact_with_model(messages.clone(), budget, settings, Some(writer.as_deref().unwrap_or(llm)), Some(&self.jev), cancel).await;
        match shorter {
            Ok(shorter) => {
                compaction.record(&shorter);
                if shorter.tokens_saved > 0 { shorter.messages } else { messages }
            }
            Err(error) => {
                LOG.warn(format_args!("LLM summarization failed; falling back to heuristic: {error:#}"));
                messages
            }
        }
    }

    /// An edit of a selection, as a stream of line diffs (`streamDiffLines`).
    pub async fn stream_diff_lines(&self, request: StreamDiffLines, cancel: CancellationToken) -> Result<DiffStream> {
        let config = self.config.config().await?;
        let llm = self.model_of(&config, request.model_title.as_deref()).await?;
        let edit = EditRequest {
            user_input: &request.input,
            prefix: &request.prefix,
            code_to_edit: &request.highlighted,
            suffix: &request.suffix,
            language: request.language.as_deref().unwrap_or_default(),
        };
        stream_diff_lines(&*llm, &edit, None, false, cancel).await
    }
}
