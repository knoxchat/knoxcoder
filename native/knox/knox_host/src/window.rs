// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox in one window (`host/extension/VsCodeExtension.ts`, `VsCodeMessenger.ts`): its config, and the answers to what the
//! chat and the pages ask the editor.

use crate::accounts::{Accounts, GlobalState};
use crate::agent::{self, Agent};
use crate::api::ApiEvents;
use crate::checkpoints::Checkpoints;
use crate::commands::edit;
use crate::completion::InlineCompletions;
use crate::connect::Connection;
use crate::secrets::SecretStorage;
use crate::{Editor, EditorIde, TEXTS};
use anyhow::{Context, Result};
use knox_agent::ast::Grammars;
use knox_agent::edit::assist::NextEditState;
use knox_config::config::{Complete, ConfigHandler};
use knox_llm::oauth::session::SessionKeys;
use knox_llm::oauth::{KnoxChat, OpenRouter};
use knox_llm::{Jev, Models};
use knox_types::protocol::Request;
use knox_types::protocol::events::UiSink;
use knox_types::protocol::host::{
    AcceptDiff, BatchAcceptAll, BatchAcceptSelected, BatchGetPendingFiles, BatchRejectAll, BatchRejectSelected, BatchResult, KnoxListModels,
    OpenRouterListModels, PendingFile, RejectDiff,
};
use knox_types::{Llm, ModelDescription, ToastType};
use knox_util::log::Logger;
use knox_util::messenger::Messenger;
use knox_util::uri;
use serde_json::json;
use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const LOG: Logger = Logger("Window");

/// What the windows of the app share.
pub struct Shared {
    /// Knox's folder below `globalStorage`.
    pub storage: PathBuf,
    pub secrets: Arc<SecretStorage>,
    /// Makes models of config entries. They use the keys of the accounts, and one list of models per provider.
    pub models: Models,
    pub accounts: Arc<Accounts>,
    pub grammars: Arc<Grammars>,
}

impl Shared {
    /// The one of this process for `storage`; the first window makes it and takes up the accounts of the last run.
    pub fn of_storage(storage: PathBuf, editor: &Arc<dyn Editor>) -> Arc<Self> {
        static SHARED: Mutex<BTreeMap<PathBuf, Arc<Shared>>> = Mutex::new(BTreeMap::new());
        let mut shared = SHARED.lock().unwrap();
        let make = || {
            let shared = Arc::new(Self::new(storage.clone(), editor.clone()));
            let accounts = shared.accounts.clone();
            crate::runtime().spawn(async move { accounts.restore().await });
            shared
        };
        shared.entry(storage.clone()).or_insert_with(make).clone()
    }

    /// `storage` is Knox's folder below `globalStorage`. Of `editor` only what is no window's own is used: the keychain and the
    /// global state.
    pub fn new(storage: PathBuf, editor: Arc<dyn Editor>) -> Self {
        knox_util::private::protect_global();
        let secrets = Arc::new(SecretStorage::new(storage.clone(), editor.clone()));
        let keys = SessionKeys::default();
        let state = Arc::new(GlobalState(editor));
        let accounts = Accounts::new(&keys, secrets.clone(), state, KnoxChat::from_env(false), OpenRouter::default());
        let grammars = Arc::new(Grammars::new(crate::GRAMMARS.get().cloned().unwrap_or_default()));
        Self { storage, secrets, models: Models::new(keys), accounts: Arc::new(accounts), grammars }
    }
}

pub struct Window {
    pub shared: Arc<Shared>,
    pub editor: Arc<dyn Editor>,
    pub ide: Arc<EditorIde>,
    pub messenger: Arc<Messenger>,
    pub config: Arc<ConfigHandler>,
    pub completions: Arc<InlineCompletions>,
    pub checkpoints: Checkpoints,
    /// Asked by the agent; shown in the status bar.
    pub(crate) judgments: Mutex<Option<Jev>>,
    /// The edit of a lens that waits for the user to accept it.
    pub(crate) next_edit: Mutex<Option<NextEditState>>,
    pub(crate) agent: Agent,
    /// `None` for a window without an agent.
    pub(crate) connection: Option<Connection>,
}

impl Window {
    /// `complete` adds to a config what the agent knows: models, tools and context providers. `ui` takes the events.
    pub fn new(shared: Arc<Shared>, editor: Arc<dyn Editor>, complete: Arc<dyn Complete>, ui: Arc<dyn UiSink>) -> Arc<Self> {
        Self::with_config(shared, editor, ui, PathBuf::new(), |ide, _| (Arc::new(ConfigHandler::new(ide.clone(), complete)), None))
    }

    pub(crate) fn with_config(
        shared: Arc<Shared>,
        editor: Arc<dyn Editor>,
        ui: Arc<dyn UiSink>,
        ripgrep: PathBuf,
        config: impl FnOnce(&Arc<EditorIde>, &Arc<Messenger>) -> (Arc<ConfigHandler>, Option<Connection>),
    ) -> Arc<Self> {
        let ide = Arc::new(EditorIde::new(editor.clone(), shared.secrets.clone(), ripgrep));
        let messenger = Arc::new(Messenger::new(Arc::new(ApiEvents { views: ui, editor: editor.clone() })));
        let (config, connection) = config(&ide, &messenger);
        let learning = connection.as_ref().map(Connection::learning);
        let checkpoints = Checkpoints::new(editor.clone(), messenger.clone(), shared.storage.clone(), learning);
        let window = Arc::new(Self {
            shared,
            editor,
            ide,
            messenger,
            config,
            completions: Arc::default(),
            checkpoints,
            judgments: Mutex::default(),
            next_edit: Mutex::default(),
            agent: Agent::default(),
            connection,
        });
        window.ide.set_window(&window);
        window.shared.accounts.serve(&window);
        window.serve_models();
        window.serve_diffs();
        window.serve_checkpoints();
        edit::serve(&window);
        agent::serve(&window);
        crate::providers::serve(&window, window.completions.clone());
        window
    }

    /// Answers `R` for as long as the window is open.
    pub(crate) fn on<R: Request, F>(self: &Arc<Self>, handler: impl Fn(Arc<Self>, R) -> F + Send + Sync + Copy + 'static)
    where
        F: Future<Output = Result<R::Response>> + Send + 'static,
    {
        let window = Arc::downgrade(self);
        self.messenger.on(move |request: R| {
            let window = window.upgrade();
            async move { handler(window.context("The window is closed")?, request).await }
        });
    }

    pub(crate) async fn llm(&self, model: &ModelDescription) -> Result<Arc<dyn Llm>> {
        let id = self.editor.machine_id().await.unwrap_or_default();
        Ok(Arc::new(self.shared.models.from_description(model.clone(), &id)?))
    }

    fn serve_models(&self) {
        let catalogs = self.shared.models.catalogs.clone();
        self.messenger.on(move |_: KnoxListModels| {
            let catalogs = catalogs.clone();
            async move { Ok(catalogs.knox.models().await.iter().map(|model| model.0.clone()).collect()) }
        });
        let catalogs = self.shared.models.catalogs.clone();
        self.messenger.on(move |_: OpenRouterListModels| {
            let catalogs = catalogs.clone();
            async move { Ok(catalogs.openrouter.models().await.iter().map(|model| model.0.clone()).collect()) }
        });
    }

    /// Changes shown in the text, one file at a time or all (KN-344).
    fn serve_diffs(&self) {
        self.on_diffs(|AcceptDiff { filepath, stream_id }| ("knoxchat.acceptDiff", filepath, stream_id));
        self.on_diffs(|RejectDiff { filepath, stream_id }| ("knoxchat.rejectDiff", filepath, stream_id));
        self.on_batch(true, |_: BatchAcceptAll| None);
        self.on_batch(false, |_: BatchRejectAll| None);
        self.on_batch(true, |request: BatchAcceptSelected| Some(request.file_uris));
        self.on_batch(false, |request: BatchRejectSelected| Some(request.file_uris));
        let editor = self.editor.clone();
        self.messenger.on(move |_: BatchGetPendingFiles| {
            let editor = editor.clone();
            async move {
                let pending = editor.pending_diffs().await?.into_iter();
                Ok(pending.map(|(filepath, num_diffs)| PendingFile { filepath, num_diffs, selected: true }).collect())
            }
        });
    }

    fn on_diffs<R: Request<Response = ()>>(&self, command: fn(R) -> (&'static str, String, Option<String>)) {
        let editor = self.editor.clone();
        self.messenger.on(move |request: R| {
            let editor = editor.clone();
            let (id, file, stream) = command(request);
            async move { editor.run_command(id, vec![json!(resource(&file)), json!(stream)]).await.map(drop) }
        });
    }

    fn on_batch<R: Request<Response = BatchResult>>(&self, accept: bool, files: fn(R) -> Option<Vec<String>>) {
        let editor = self.editor.clone();
        self.messenger.on(move |request: R| {
            let (editor, files) = (editor.clone(), files(request));
            async move { settle_files(&*editor, files, accept).await }
        });
    }
}

/// The chat names a file by its path or its URI.
pub(crate) fn resource(file: &str) -> String {
    if file.contains("://") { file.to_owned() } else { uri::editor_uri(Path::new(file)) }
}

/// Accepts or rejects the changes of `files`, or of every file. One that fails does not stop the others.
pub(crate) async fn settle_files(editor: &dyn Editor, files: Option<Vec<String>>, accept: bool) -> Result<BatchResult> {
    let files = match files {
        Some(files) => files,
        None => editor.pending_diffs().await?.into_iter().map(|(uri, _)| uri).collect(),
    };
    let mut result = BatchResult { total_files: files.len() as u32, ..Default::default() };
    for file in files {
        match settle(editor, &file, accept).await {
            Ok(()) => result.success_files += 1,
            Err(error) => {
                LOG.warn(format_args!("The changes of {file} are not settled: {error:#}"));
                result.failed_files.push(file);
            }
        }
    }
    if !result.failed_files.is_empty() {
        let action = if accept { "accept" } else { "reject" };
        let said = batch_failure(action, &result);
        editor.notify(ToastType::Warning, &said, &[]).await?;
    }
    Ok(result)
}

fn batch_failure(action: &str, result: &BatchResult) -> String {
    let failed = result.failed_files.len();
    let numbers: [(&str, &dyn Display); 4] = [("action", &action), ("success", &result.success_files), ("total", &result.total_files), ("failed", &failed)];
    TEXTS.t_with("diff.batchPartialFailure", &numbers)
}

async fn settle(editor: &dyn Editor, file: &str, accept: bool) -> Result<()> {
    editor.settle_diff(file, accept).await?;
    if accept { editor.save_document(file).await } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editor::{DiffEvent, StartDiff};
    use crate::testing::{FakeEditor, open_window};
    use knox_types::protocol::events::{ApplyState, UiEvent};
    use knox_types::{DiffLine, DiffLineType};
    use knox_util::testing::{GlobalDir, TempDir};

    /// A window with a finished change in each file.
    async fn window(name: &str, files: &[&str]) -> ((GlobalDir, TempDir), Arc<FakeEditor>, Arc<Window>, Arc<Mutex<Vec<UiEvent>>>) {
        let (home, dir) = (GlobalDir::new(), TempDir::new(name));
        let documents = files.iter().map(|file| (file.to_string(), "old".to_owned())).collect();
        let editor = Arc::new(FakeEditor { documents: Mutex::new(documents), ..Default::default() });
        let shared = Arc::new(Shared::new(dir.path().to_owned(), editor.clone()));
        let (window, events) = open_window(&shared, &editor);
        for file in files {
            let id = editor.start_diff(StartDiff { uri: file.to_string(), ..Default::default() }).await.unwrap().unwrap().id;
            let line = |kind, line: &str| DiffLine { kind, line: line.into() };
            editor.push_diff_lines(id, vec![line(DiffLineType::Old, "old"), line(DiffLineType::New, "new")]).await.unwrap();
            editor.finish_diff(id).await.unwrap();
        }
        ((home, dir), editor, window, events)
    }

    #[tokio::test]
    async fn pending_files_are_accepted_or_rejected_together() {
        let (_dirs, editor, window, _events) = window("batch", &["file:///a", "file:///b", "file:///c"]).await;
        let mut pending = window.messenger.request(BatchGetPendingFiles {}).await.unwrap();
        pending.sort_by(|a, b| a.filepath.cmp(&b.filepath));
        assert_eq!(pending[0], PendingFile { filepath: "file:///a".into(), num_diffs: 1, selected: true });
        assert_eq!(pending.len(), 3);
        let result = window.messenger.request(BatchRejectSelected { file_uris: vec!["file:///b".into()] }).await.unwrap();
        assert_eq!(result, BatchResult { total_files: 1, success_files: 1, failed_files: Vec::new() });
        let result = window.messenger.request(BatchAcceptAll {}).await.unwrap();
        assert_eq!((result.total_files, result.success_files), (2, 2));
        let documents = editor.documents.lock().unwrap().clone();
        assert_eq!([&documents["file:///a"], &documents["file:///b"], &documents["file:///c"]], ["new", "old", "new"]);
    }

    #[tokio::test]
    async fn the_commands_settle_the_files_they_are_given_or_all() {
        let (_dirs, editor, window, _events) = window("batch-commands", &["file:///a", "file:///b", "file:///c"]).await;
        let settled = |files: u32| json!({ "totalFiles": files, "successFiles": files, "failedFiles": [] });
        assert_eq!(window.run("knox.batch.acceptSelected", vec![json!(["file:///b"])]).await, settled(1));
        assert_eq!(window.run("knox.batch.rejectSelected", Vec::new()).await, settled(0));
        assert_eq!(window.run("knox.batch.rejectAll", Vec::new()).await, settled(2));
        let documents = editor.documents.lock().unwrap().clone();
        assert_eq!([&documents["file:///a"], &documents["file:///b"], &documents["file:///c"]], ["old", "new", "old"]);
        assert!(editor.toasts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_chat_hears_of_changes_and_settles_one_by_its_path() {
        let (_dirs, editor, window, events) = window("one", &[]).await;
        let state = ApplyState { stream_id: "s".into(), num_diffs: Some(1), ..Default::default() };
        editor.diff_listeners.lock().unwrap()[0](DiffEvent::State(state.clone()));
        assert_eq!(*events.lock().unwrap(), [UiEvent::ApplyState(state)]);
        window.messenger.request(AcceptDiff { filepath: "/w/a b.rs".into(), stream_id: Some("s".into()) }).await.unwrap();
        window.messenger.request(RejectDiff { filepath: "file:///w/c.rs".into(), stream_id: None }).await.unwrap();
        let commands = editor.commands.lock().unwrap().clone();
        assert_eq!(commands[0], ("knoxchat.acceptDiff".to_owned(), vec![json!("file:///w/a%20b.rs"), json!("s")]));
        assert_eq!(commands[1], ("knoxchat.rejectDiff".to_owned(), vec![json!("file:///w/c.rs"), json!(null)]));
    }
}
