// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The exports of `vscode.knox` for other extensions, `getAPI(1)` of `api/knox.d.ts` (`host/activation/{api,knoxPublicApi}.ts`).
//!
//! The object itself lives in the extension host (`extHostKnox.ts` in port/patches) and only passes calls on. It hears of news through
//! [`Editor::tell_extensions`] and answers for context providers through [`Editor::ask_extensions`]. Tools run through [`crate::lm`].
//!
//! Every extension can call all of this, with any arguments, and every one of them hears every event. So nothing here says a key, a header or
//! what a session holds.

use crate::window::resource;
use crate::{Editor, Window};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use knox_agent::context::{ContextProvider, ProviderContext};
use knox_types::protocol::events::{UiEvent, UiSink};
use knox_types::protocol::host::{
    AcceptDiff, BatchAcceptAll, BatchAcceptSelected, BatchGetPendingFiles, BatchRejectAll, BatchRejectSelected, EditExit, InsertAtCursor, OpenGitChange,
    RejectDiff, ShowStagedDiff,
};
use knox_types::{ContextItem, ContextItemUri, ContextItemUriType, ContextProviderDescription, ContextProviderType, ContextSubmenuItem, Ide};
use knox_util::crypto;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// The user waits for the items of a provider with the message.
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(30);

/// Messages of the host to its page, which an extension may still send: nothing answered them in 2.x.
const UNANSWERED: [&str; 4] = ["userInput", "newSession", "focusKnoxInput", "focusKnoxInputWithoutClear"];

/// Passes the events of a window on to its views, and those of the API to the extensions as well.
pub(crate) struct ApiEvents {
    pub views: Arc<dyn UiSink>,
    pub editor: Arc<dyn Editor>,
}

impl UiSink for ApiEvents {
    fn send(&self, event: UiEvent) {
        if let Some(request) = told_of(&event) {
            self.editor.tell_extensions(request);
        }
        self.views.send(event);
    }
}

/// `onDidReceiveGuiMessage` told extensions of everything that the page was sent, the config with its keys and the messages of the chat
/// included. These four are what the API itself starts.
fn told_of(event: &UiEvent) -> Option<Value> {
    let message = |kind: &str, data: Value| Some(message(kind, &crypto::uuid(), data));
    match event {
        UiEvent::AgentModeChanged { active } => Some(json!({ "kind": "agentMode", "active": active })),
        UiEvent::UserInput { input } => message("userInput", json!({ "input": input })),
        UiEvent::NewSession { prompt: None } => message("newSession", Value::Null),
        UiEvent::FocusInput { clear: true } => message("focusKnoxInput", Value::Null),
        UiEvent::FocusInput { clear: false } => message("focusKnoxInputWithoutClear", Value::Null),
        _ => None,
    }
}

fn message(kind: &str, id: &str, data: Value) -> Value {
    let mut message = json!({ "messageType": kind, "messageId": id });
    if !data.is_null() {
        message["data"] = data;
    }
    json!({ "kind": "message", "message": message })
}

/// `String(value ?? "")`.
fn text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        value => value.to_string(),
    }
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

/// `toPublicContextItems`.
fn context_item(item: &Value) -> ContextItem {
    let uri = item["uri"]["value"].as_str().map(|value| {
        let kind = if item["uri"]["type"] == "url" { ContextItemUriType::Url } else { ContextItemUriType::File };
        ContextItemUri { kind, value: value.into() }
    });
    ContextItem { uri, ..ContextItem::new(text(&item["name"]), text(&item["description"]), text(&item["content"])) }
}

/// `asSubmenuItems`.
fn submenu_item(index: usize, item: &Value) -> ContextSubmenuItem {
    let id = if item["id"].is_null() { index.to_string() } else { text(&item["id"]) };
    let title = [&item["title"], &item["name"]].into_iter().find(|title| !title.is_null()).map_or_else(|| id.clone(), text);
    ContextSubmenuItem { id, title, description: text(&item["description"]), icon: None, metadata: None }
}

/// A context provider of an extension (`wrapCustomContextProvider`). Its functions are in the extension host.
struct Provider {
    /// How the object there knows it.
    index: u64,
    title: String,
    display_title: String,
    editor: Arc<dyn Editor>,
}

impl Provider {
    async fn ask(&self, mut request: Value) -> Result<Value> {
        request["provider"] = json!(self.index);
        tokio::time::timeout(PROVIDER_TIMEOUT, self.editor.ask_extensions(request)).await.with_context(|| format!("\"{}\" did not answer", self.title))?
    }
}

#[async_trait]
impl ContextProvider for Provider {
    fn description(&self) -> ContextProviderDescription {
        ContextProviderDescription {
            title: self.title.clone(),
            display_title: self.display_title.clone(),
            description: String::new(),
            render_inline_as: None,
            kind: ContextProviderType::Normal,
            category: None,
        }
    }

    /// 2.x also gave the config with its keys, the model and the editor.
    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let extras = json!({ "fullInput": cx.full_input, "selectedCode": cx.selected_code });
        let items = self.ask(json!({ "kind": "items", "query": query, "extras": extras })).await?;
        Ok(list(&items).map(context_item).collect())
    }

    async fn submenu(&self, _: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let items = self.ask(json!({ "kind": "submenu" })).await?;
        Ok(list(&items).enumerate().map(|(index, item)| submenu_item(index, item)).collect())
    }
}

impl Window {
    /// `registerCustomContextProvider`: `{ provider, title, displayTitle }`, where `provider` is the number that the object gave it.
    pub async fn add_context_provider(&self, provider: &Value) -> Result<()> {
        let core = self.core().context("Knox has no agent here")?;
        let index = provider["provider"].as_u64().context("The context provider has no number")?;
        let title = provider["title"].as_str().filter(|title| !title.is_empty()).context("The context provider has no title")?.to_owned();
        let display_title = provider["displayTitle"].as_str().unwrap_or(&title).to_owned();
        core.add_context_provider(Arc::new(Provider { index, title, display_title, editor: self.editor.clone() })).await
    }

    /// The extension host with the providers has gone, or Knox has.
    pub async fn drop_context_providers(&self) {
        if let Some(core) = self.core() {
            core.drop_added_context_providers().await;
        }
    }

    /// `handleGuiMessage`: a message as the page of the chat sent it. In 2.x an extension could send all of them, so it could run tools
    /// without a question, write the config and read sessions. Now it is only those of [`Window::do_as_page`]. The answer is an event under
    /// the same id.
    pub async fn handle_gui_message(&self, gui_message: &Value) -> Result<()> {
        let (Some(kind), Some(id)) = (gui_message["messageType"].as_str(), gui_message["messageId"].as_str()) else {
            bail!("A message for Knox needs a \"messageType\" and a \"messageId\"");
        };
        if UNANSWERED.contains(&kind) {
            return Ok(());
        }
        let Some(result) = self.do_as_page(kind, &gui_message["data"]).await else { bail!("Knox does not take the message \"{kind}\" from an extension") };
        let mut data = json!({ "done": true, "status": if result.is_ok() { "success" } else { "error" } });
        match result {
            Ok(Value::Null) => {}
            Ok(content) => data["content"] = content,
            Err(error) => data["error"] = json!(format!("{error:#}")),
        }
        self.editor.tell_extensions(message(kind, id, data));
        Ok(())
    }

    /// The messages whose effect every extension can have without Knox, by the function of `vscode` or the command that is named above
    /// each. `None` for any other: tools, config, models, accounts, sessions, memory, checkpoints and the Department are the user's, and what
    /// files, terminals and searches hold would reach every extension that listens for answers.
    async fn do_as_page(&self, kind: &str, data: &Value) -> Option<Result<Value>> {
        let result = async {
            let field = |name: &str| data[name].as_str().map(str::to_owned).with_context(|| format!("The message \"{kind}\" has no \"{name}\""));
            let optional = |name: &str| data[name].as_str().map(str::to_owned);
            let line =
                |name: &str| data[name].as_u64().and_then(|line| u32::try_from(line).ok()).with_context(|| format!("The message \"{kind}\" has no \"{name}\""));
            let files = || list(&data["fileUris"]).filter_map(Value::as_str).map(str::to_owned).collect();
            let nothing = |()| Value::Null;
            let run = async |id: &str| self.editor.run_command(id, Vec::new()).await.map(|_| Value::Null);
            let messenger = &self.messenger;
            anyhow::Ok(Some(match kind {
                // `window.showTextDocument`
                "showFile" => self.ide.open_file(&resource(&field("filepath")?)).await.map(nothing)?,
                "openFile" => self.ide.open_file(&resource(&field("path")?)).await.map(nothing)?,
                "showLines" => self.ide.show_lines(&resource(&field("filepath")?), line("startLine")?, line("endLine")?).await.map(nothing)?,
                // `env.openExternal`, with the question about the domain that it asks
                "openUrl" => self.ide.open_url(data.as_str().context("The message \"openUrl\" has no address")?).await.map(nothing)?,
                // `git.openChange`
                "openGitChange" => messenger.request(OpenGitChange { uri: field("uri")?, staged: data["staged"] == true }).await.map(nothing)?,
                // `vscode.diff` with a `TextDocumentContentProvider`
                "showStagedDiff" => {
                    let request = ShowStagedDiff { file_uri: field("fileUri")?, before: optional("before"), after: optional("after") };
                    messenger.request(request).await.map(nothing)?
                }
                // `workbench.action.focusActiveEditorGroup`
                "focusEditor" => run("workbench.action.focusActiveEditorGroup").await?,
                // `TextEditor.edit`
                "insertAtCursor" => messenger.request(InsertAtCursor { text: field("text")? }).await.map(nothing)?,
                // `env.clipboard.writeText`
                "copyText" => self.editor.copy_text(&field("text")?).await.map(nothing)?,
                // `knoxchat.acceptDiff` and `knoxchat.rejectDiff`
                "acceptDiff" => messenger.request(AcceptDiff { filepath: field("filepath")?, stream_id: optional("streamId") }).await.map(nothing)?,
                "rejectDiff" => messenger.request(RejectDiff { filepath: field("filepath")?, stream_id: optional("streamId") }).await.map(nothing)?,
                // `knox.batch.acceptAll`, `knox.batch.rejectAll`, and the two above for each file. The answers count files.
                "batch/acceptAll" => json!(messenger.request(BatchAcceptAll {}).await?),
                "batch/rejectAll" => json!(messenger.request(BatchRejectAll {}).await?),
                "batch/acceptSelected" => json!(messenger.request(BatchAcceptSelected { file_uris: files() }).await?),
                "batch/rejectSelected" => json!(messenger.request(BatchRejectSelected { file_uris: files() }).await?),
                // The files are open, so they are in `workspace.textDocuments`; the answer adds how many changes each has.
                "batch/getPendingFiles" => json!(messenger.request(BatchGetPendingFiles {}).await?),
                // `knoxchat.exitEditMode`
                "edit/exit" => messenger.request(EditExit { should_focus_editor: data["shouldFocusEditor"] == true }).await.map(nothing)?,
                // `workbench.action.reloadWindow`
                "reloadWindow" => run("workbench.action.reloadWindow").await?,
                // `knoxchat.viewLogs`, which is what the button of 2.x did
                "toggleDevTools" => run("knoxchat.viewLogs").await?,
                _ => return Ok(None),
            }))
        };
        result.await.transpose()
    }
}

#[cfg(test)]
mod tests;
