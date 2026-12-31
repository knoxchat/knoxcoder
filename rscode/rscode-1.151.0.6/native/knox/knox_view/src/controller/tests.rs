// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A window without an editor: it keeps what the views store and ask, and answers as a test says.

mod checkpoints;
mod composer;
mod config;
mod memory;
mod org;
mod panels;
mod recipes;
mod sessions;
mod tools;
mod turns;

use std::collections::VecDeque;
use std::sync::OnceLock;

use async_trait::async_trait;
use futures::StreamExt;
use knox_types::protocol::core::*;
use knox_types::protocol::events::UiEvent;
use knox_types::protocol::host::*;
use knox_types::protocol::turn::*;
use knox_types::{ChatMessage, ChatRole, ChatStream, ChatStreamItem, Ide, ToolStatus};
use knox_util::fs_ide::FileSystemIde;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::*;
use crate::host::Scope;
use crate::state::{ChatState, HistoryItem, ToolCall};

type Reply = Box<dyn Fn(&Window, &Value) -> Result<Value> + Send + Sync>;
type Listener = Arc<dyn Fn(Scope, &str) -> bool + Send + Sync>;

struct Window {
    ide: Arc<FileSystemIde>,
    stored: Mutex<HashMap<(Scope, String), String>>,
    listeners: Mutex<Vec<Listener>>,
    /// Commands of the editor, with their arguments.
    commands: Mutex<Vec<(String, Vec<Value>)>>,
    copied: Mutex<Vec<String>>,
    chat_session: Mutex<Option<String>>,
    /// Every request, in order.
    sent: Mutex<Vec<(&'static str, Value)>>,
    replies: Mutex<HashMap<&'static str, Arc<Reply>>>,
    /// What the model streams, one list per request.
    streams: Mutex<VecDeque<Vec<ChatStreamItem>>>,
    messenger: OnceLock<Arc<Messenger>>,
    views: Mutex<Vec<Arc<Controller>>>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap()
}

#[async_trait]
impl ViewHost for Window {
    fn stored(&self, scope: Scope, key: &str) -> Option<String> {
        locked(&self.stored).get(&(scope, key.to_string())).cloned()
    }

    fn store(&self, scope: Scope, key: &str, value: Option<&str>) {
        let key = (scope, key.to_string());
        let previous = match value {
            Some(value) => locked(&self.stored).insert(key.clone(), value.into()),
            None => locked(&self.stored).remove(&key),
        };
        if previous.as_deref() != value {
            let listeners = locked(&self.listeners).clone();
            listeners.iter().for_each(|listener| _ = listener(scope, &key.1));
        }
    }

    fn on_did_store(&self, listener: Listener) {
        locked(&self.listeners).push(listener);
    }

    fn locale(&self) -> String {
        "en".into()
    }

    async fn execute_command(&self, id: &str, args: Vec<Value>) -> Result<Value> {
        locked(&self.commands).push((id.into(), args));
        Ok(Value::Null)
    }

    fn copy_text(&self, text: &str) {
        locked(&self.copied).push(text.into());
    }

    fn ide(&self) -> Arc<dyn Ide> {
        self.ide.clone()
    }

    fn chat_session(&self) -> Option<String> {
        locked(&self.chat_session).clone()
    }

    async fn stream_chat(&self, request: StreamChat, _cancel: CancellationToken) -> Result<ChatStream> {
        let command = request.slash_command.map(|call| {
            let SlashCommandCall { command, input, context_items, history_index, selected_code } = call;
            json!({ "command": command, "input": input, "contextItems": context_items, "historyIndex": history_index, "selectedCode": selected_code })
        });
        let sent = json!({ "messages": request.messages, "completionOptions": request.completion_options, "title": request.title, "slashCommand": command });
        locked(&self.sent).push(("llm/streamChat", sent));
        let items = locked(&self.streams).pop_front().context("no model")?;
        Ok(futures::stream::iter(items.into_iter().map(Ok)).boxed())
    }
}

impl Window {
    fn new(folder: &str) -> Arc<Self> {
        let window = Arc::new(Self {
            ide: Arc::new(FileSystemIde::new(folder)),
            stored: Mutex::default(),
            listeners: Mutex::default(),
            commands: Mutex::default(),
            copied: Mutex::default(),
            chat_session: Mutex::default(),
            sent: Mutex::default(),
            replies: Mutex::default(),
            streams: Mutex::default(),
            messenger: OnceLock::new(),
            views: Mutex::default(),
        });
        let views = Arc::downgrade(&window);
        let messenger = Arc::new(Messenger::new(Arc::new(move |event| views.upgrade().unwrap().send(&event))));
        macro_rules! answer {
            ($($request:ident)*) => { $(window.answer::<$request>(&messenger);)* };
        }
        answer!(
            Abort AcceptDiff AgentHooks AgentJobs AgentReview AgentWorktree AnalyzeCheckpoint ApplyToFile BatchAcceptAll BatchAcceptSelected
            BatchGetPendingFiles BatchRejectAll BatchRejectSelected BrainArchiveMemories BrainArchiveMemory BrainCancelAutonomousLoop BrainConsolidate
            BrainDashboardGet BrainDeleteMemories BrainDeleteMemory BrainDispatch BrainExploreGraph BrainExport BrainGetConfig BrainGetEbbinghausStats
            BrainGetEffectiveContext BrainGetMetricsTrend BrainGetPhaseStatus BrainGetReviewDue BrainGetSessionHistory BrainGraphStats BrainHeal BrainImport
            BrainLastInject BrainListEntities BrainListSessions BrainMismatchMemory BrainOptimize BrainPinMemories BrainPinMemory BrainRecordSoulEvent
            BrainResolveAutonomousTool BrainRunAutonomousLoop BrainSearchBacklogs BrainSearchEntities BrainSearchMemories BrainStoreMemory BrainTrackSession
            BrainUnpinMemories BrainUnpinMemory BrainUpdateConfig BrainUpdateMemory BrainUseSessionAsContext BuildAgentRequest CancelChatTurn CheckoutCheckpoint
            CheckpointGraphGet CheckpointWorkingTree CherryPickCheckpoint ComputeCheckpointDiff ConfigAddModel ConfigAddPrompt ConfigDeleteModel
            ConfigGetSerializedProfileInfo ConfigListProfiles ConfigNewPromptFile ConfigRefreshProfiles ConfigUpdateSelectedModel ConfigUpdateSharedConfig
            CopyCheckpointFilePath CreateCheckpointBranch CreateCheckpointForMessage DeleteCheckpointBranch DeleteCheckpoints DescribeChat
            DidChangeSelectedProfile EditExit EditSendPrompt EvaluateToolPolicy ExportCheckpoint ExportPatch FinishTurn GetAutoContext GetCheckpointConfig
            GetCheckpointDetails GetCheckpointForMessage GetCheckpointForStableId GetCheckpointGraphShell GetCheckpointGraphUiState GetCheckpointTimeline
            GetContextItems GetMemoryViewUiState GetPerformanceDashboard GetPreviousCheckpoint GetReasoningEffortPrefs GetSharedCheckpointBundles
            GetSymbolsForFiles HistoryDelete HistoryList HistoryLoad HistorySave HistorySearch HydrateAssistant ImportSharedBundle KnoxListModels
            KnoxOAuthCancel KnoxOAuthSignOut KnoxOAuthStart KnoxOAuthStatusGet ListCheckpoints LoadSubmenuItems MaterializeWorktree MemoryBrainSettingsGet
            MemoryBrainSettingsSet MemoryBuildContext MergeCheckpointBranches OpenCheckpointFileAtRevision OpenCheckpointFileDiff OpenCheckpointWorkingFile
            OpenGitChange OpenRouterListModels OpenRouterOAuthCancel OpenRouterOAuthSignOut OpenRouterOAuthStart OpenRouterOAuthStatusGet OrgAction OrgArtifact
            OrgAuditExport OrgBoard OrgCharterCustomize OrgConfig OrgConfigSet OrgInsightsGet OrgLedger OrgRun OrgSettingsGet OrgSettingsSet OrgTicketDiffGet
            PinCheckpoint PreviewRestore RecipeListGet RecipePatch RecipePreviewGet RecipePromoteSkill RecipeRefuse RecipeReplay RecipeSave RecipeSetStatus
            RecipeSettingsGet RecipeSettingsSet RejectDiff RenameCheckpointBranch RestoreCheckpoint RestoreCheckpointFiles RevealSharedBundle RevertCheckpoint
            RunChatTurn RunCheckpointGraphAction SaveCheckpointConfig SaveCheckpointGraphUiState SaveMemoryViewUiState SearchFiles SetActiveChatSession
            SetActiveCheckpointWorkspace SetAgentMode SetCheckpointTag SetGuiLanguage ShareCheckpoints ShowStagedDiff StartTurn SuggestCheckpointGroups
            SwitchCheckpointBranch ToolsCancel UpdateReasoningEffortPrefs UpdateTurnPermissions
        );
        _ = window.messenger.set(messenger);
        window
    }

    fn answer<R: Request + Serialize>(self: &Arc<Self>, messenger: &Messenger)
    where
        R::Response: DeserializeOwned,
    {
        let window = Arc::downgrade(self);
        messenger.on(move |request: R| {
            let window = window.upgrade().unwrap();
            let request = json!(request);
            locked(&window.sent).push((R::NAME, request.clone()));
            let reply = locked(&window.replies).get(R::NAME).cloned();
            async move {
                let reply = reply.with_context(|| format!("{} has no answer", R::NAME))?;
                Ok(serde_json::from_value(reply(&window, &request)?)?)
            }
        });
    }

    fn reply(&self, name: &'static str, answer: Value) {
        self.reply_with(name, move |_, _| Ok(answer.clone()));
    }

    fn reply_with(&self, name: &'static str, answer: impl Fn(&Window, &Value) -> Result<Value> + Send + Sync + 'static) {
        locked(&self.replies).insert(name, Arc::new(Box::new(answer)));
    }

    /// Tells every view, as the host does.
    fn send(&self, event: &UiEvent) {
        let views = locked(&self.views).clone();
        views.iter().for_each(|view| view.handle_event(event.clone()));
    }

    /// Opens a view and lets it load.
    async fn open(self: &Arc<Self>, route: Option<Route>) -> Arc<Controller> {
        let view = Controller::start(route, self.clone(), self.messenger.get().unwrap().clone(), Handle::current());
        locked(&self.views).push(view.clone());
        settle().await;
        view
    }

    async fn chat(self: &Arc<Self>) -> Arc<Controller> {
        self.open(None).await
    }

    /// The payloads of the requests `name` so far.
    fn sent(&self, name: &str) -> Vec<Value> {
        locked(&self.sent).iter().filter(|(sent, _)| *sent == name).map(|(_, payload)| payload.clone()).collect()
    }

    fn forget_sent(&self) {
        locked(&self.sent).clear();
    }

    fn commands(&self) -> Vec<String> {
        locked(&self.commands).iter().map(|(id, _)| id.clone()).collect()
    }

    fn saved(&self, scope: Scope, key: &str) -> Value {
        self.stored(scope, key).map_or(Value::Null, |text| serde_json::from_str(&text).unwrap())
    }
}

/// Lets everything run that does not wait for a timer.
async fn settle() {
    tokio::time::sleep(Duration::from_millis(1)).await;
}

async fn wait(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
}

fn item(id: &str, role: ChatRole, content: &str) -> HistoryItem {
    HistoryItem { id: id.into(), ..HistoryItem::new(role, content) }
}

fn user(id: &str, content: &str) -> HistoryItem {
    item(id, ChatRole::User, content)
}

fn reply(id: &str, content: &str) -> HistoryItem {
    item(id, ChatRole::Assistant, content)
}

/// A reply with calls that wait: id, name and arguments.
fn calling(calls: &[(&str, &str, &str)]) -> HistoryItem {
    let call = |(id, name, args): &(&str, &str, &str)| ToolCall::new(*id, *name, *args, ToolStatus::Generated);
    HistoryItem { tool_calls: calls.iter().map(call).collect(), ..reply("a", "") }
}

/// A configuration as the host sends it.
fn profile(config: Value, errors: Value) -> Value {
    json!({ "result": { "config": config, "errors": errors, "configLoadInterrupted": false }, "profileId": null })
}

impl Controller {
    fn chat<T>(&self, read: impl FnOnce(&ChatState) -> T) -> T {
        self.store.read(|state| read(&state.chat))
    }

    /// Opens a session with these messages, without the host.
    fn show(&self, session_id: &str, title: &str, history: Vec<HistoryItem>) {
        self.store.update(|state| {
            state.chat.reset(session_id.into());
            state.chat.title = title.into();
            state.chat.history.set(history);
        });
    }

    fn contents(&self) -> Vec<String> {
        self.chat(|chat| chat.history.iter().map(|item| item.content.clone()).collect())
    }

    fn type_text(&self, text: &str) {
        self.store.update(|state| state.composer.set_text(text));
    }

    /// Types and sends.
    async fn say(self: &Arc<Self>, text: &str) {
        self.type_text(text);
        self.send(false);
        settle().await;
    }

    fn use_config(self: &Arc<Self>, config: Value) {
        self.handle_event(UiEvent::ConfigUpdate(Box::new(serde_json::from_value(profile(config, Value::Null)).unwrap())));
    }
}
