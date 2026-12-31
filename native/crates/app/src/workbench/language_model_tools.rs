// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The workbench's side of the tools of `vscode.lm`: workbench/api/browser/mainThreadLanguageModelTools.ts with the part of
//! languageModelToolsService.ts and languageModelToolsContribution.ts that extensions need. The tools are Knox's and those
//! that extensions contribute or define.
//!
//! Any extension can call any tool. One of Knox's runs only through `call_tool_for_extension`, where the settings of the
//! user, the policy and the hooks decide. One of an extension asks what its `prepareInvocation` wants to be asked.

use std::collections::{HashMap, HashSet};

use exthost::rpc::WITH_BUFFERS_KEY;
use exthost::scan::ScannedExtension;
use exthost::session::ForwardedRequest;
use gpui::{AsyncWindowContext, Context, PromptLevel, WeakEntity, Window};
use knox_host::lm;
use knox_types::{CancellationToken, ToolCallError, ToolCallErrorCode};
use serde_json::{Value, json};

use super::Workbench;
use super::knox::EXTENSION_ID;
use super::language_models::{answer_later, extension_label, identifier, restore_buffers};
use crate::commands::{Outcome, error_value};
use crate::dialog::{InTests, show_message_box_custom};
use crate::markdown::{MarkdownString, parse, plain_text};
use crate::nls::localize_key;

const HOST: &str = "ExtHostLanguageModelTools";
/// The contributed tools, under upstream's name and the one of KnoxCoder 2.x.
const CONTRIBUTIONS: [&str; 2] = ["languageModelTools", "textModelApiTools"];
const ACTIVATION_EVENTS: [&str; 2] = ["onLanguageModelTool", "onTextModelApiTool"];
/// What a name and a tag may only start with in an extension that has this proposal.
const RESERVED: [&str; 2] = ["copilot_", "vscode_"];
const PRIVATE_PROPOSAL: &str = "chatParticipantPrivate";

#[derive(Default)]
pub(crate) struct LanguageModelTools {
    /// The contributed tools that have an implementation in the extension host.
    implemented: HashSet<String>,
    /// The tools of `registerToolDefinition`, which nobody contributed.
    defined: Vec<Value>,
    /// The tools as the host last heard of them, once it has asked.
    told: Option<Vec<Value>>,
    /// Calls that the host can still cancel, by the id of its request.
    calls: HashMap<u32, CancellationToken>,
    last_call: u64,
}

impl LanguageModelTools {
    /// The host that asked is gone.
    pub(super) fn stop(&mut self) {
        for cancel in std::mem::take(self).calls.values() {
            cancel.cancel();
        }
    }
}

/// `CancellationError`.
fn canceled() -> Value {
    json!({ "$isError": true, "name": "Canceled", "message": "Canceled", "stack": "" })
}

fn tool_error(error: &ToolCallError) -> Value {
    if error.code == ToolCallErrorCode::Cancelled { canceled() } else { error_value(&error.message) }
}

/// The tools of Knox as `lm.tools` lists them.
fn knox_tools() -> impl Iterator<Item = Value> {
    lm::tools().into_iter().map(|tool| {
        json!({
            "id": tool.name(),
            "displayName": lm::display_name(&tool),
            "tags": lm::tool_tags(&tool),
            "modelDescription": tool.function.description,
            "inputSchema": tool.function.parameters,
            "source": { "type": "extension", "label": "Knox", "extensionId": identifier(EXTENSION_ID) },
        })
    })
}

/// `LanguageModelToolsExtensionPointHandler`: a contribution as the host sees it, or why it is none.
fn contributed_tool(extension: &ScannedExtension, raw: &Value) -> Result<Value, String> {
    let text = |key: &str| raw[key].as_str().filter(|text| !text.is_empty());
    let failed = |reason: &str| Err(format!("Extension '{}' CANNOT register tool {reason}", extension.id));
    let (Some(name), Some(model_description), Some(display_name)) = (text("name"), text("modelDescription"), text("displayName")) else {
        return failed(&format!("without name, modelDescription, and displayName: {raw}"));
    };
    if !name.chars().all(|char| char.is_ascii_alphanumeric() || matches!(char, '_' | '-')) {
        return failed(&format!("with invalid id: {name}. The id must match /^[\\w-]+$/."));
    }
    if raw["canBeReferencedInPrompt"] == true && text("toolReferenceName").is_none() {
        return failed(&format!("with 'canBeReferencedInPrompt' set without a 'toolReferenceName': {raw}"));
    }
    let proposals = extension.description["enabledApiProposals"].as_array();
    let is_private = proposals.is_some_and(|proposals| proposals.iter().any(|proposal| proposal == PRIVATE_PROPOSAL));
    if !is_private && RESERVED.iter().any(|prefix| name.starts_with(prefix)) {
        return failed("with name starting with \"vscode_\" or \"copilot_\"");
    }
    let mut tool = json!({
        "id": name,
        "displayName": display_name,
        "modelDescription": model_description,
        "source": { "type": "extension", "label": extension_label(&extension.description), "extensionId": identifier(&extension.id) },
    });
    for key in ["toolReferenceName", "tags", "userDescription", "inputSchema"] {
        if !raw[key].is_null() {
            tool[key] = raw[key].clone();
        }
    }
    Ok(tool)
}

/// `renderAsPlaintext` of a string or an `IMarkdownString`.
fn as_text(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.clone(),
        Value::Object(_) => plain_text(&parse(&MarkdownString::from_value(value))),
        _ => return None,
    };
    Some(text).filter(|text| !text.is_empty())
}

impl Workbench {
    pub(crate) fn handle_language_model_tools_request(&mut self, request: ForwardedRequest, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let arg = |index: usize| request.args.get(index).unwrap_or(&Value::Null);
        let name = || arg(0).as_str().unwrap_or_default().to_owned();
        match request.method.as_str() {
            "$getTools" => {
                let tools = self.tools_for_extensions();
                self.language_model_tools.told = Some(tools.clone());
                Outcome::Ready(Ok(json!(tools)))
            }
            "$invokeTool" => self.invoke_tool(request.req, arg(0).clone(), window, cx),
            // The options of the call are where its extension is.
            "$countTokensForInvocation" => Outcome::Pending(self.host.call_cancellable(HOST, "$countTokensForInvocation", vec![arg(0).clone(), arg(1).clone()])),
            "$registerTool" => {
                let name = name();
                if !self.tools_of_extensions().iter().any(|tool| tool["id"] == *name) {
                    return Outcome::error(format!("Tool \"{name}\" was not contributed."));
                }
                if !self.language_model_tools.implemented.insert(name.clone()) {
                    return Outcome::error(format!("Tool \"{name}\" already has an implementation."));
                }
                Outcome::done()
            }
            "$registerToolWithDefinition" => {
                let definition = arg(1);
                let name = definition["id"].as_str().unwrap_or_default().to_owned();
                if name.is_empty() || self.tools_for_extensions().iter().any(|tool| tool["id"] == *name) || is_knox_tool(&name) {
                    return Outcome::error(format!("Tool \"{name}\" is already registered."));
                }
                let mut tool = json!({});
                for key in ["id", "displayName", "toolReferenceName", "legacyToolReferenceFullNames", "tags", "userDescription", "modelDescription", "inputSchema", "source"] {
                    if !definition[key].is_null() {
                        tool[key] = definition[key].clone();
                    }
                }
                self.language_model_tools.defined.push(tool);
                self.language_model_tools.implemented.insert(name);
                self.tell_of_tools();
                Outcome::done()
            }
            "$unregisterTool" => {
                let name = name();
                self.language_model_tools.implemented.remove(&name);
                self.language_model_tools.defined.retain(|tool| tool["id"] != *name);
                self.tell_of_tools();
                Outcome::done()
            }
            // `$acceptToolProgress`: only a chat shows it.
            _ => Outcome::done(),
        }
    }

    /// The host has dropped a call, if it was one of a tool.
    pub(crate) fn cancel_tool_call(&mut self, request: u32) {
        if let Some(cancel) = self.language_model_tools.calls.remove(&request) {
            cancel.cancel();
        }
    }

    /// The tools that the running extensions contribute or have defined. The names of Knox's tools are its own, also where Knox is off.
    fn tools_of_extensions(&self) -> Vec<Value> {
        let mut tools: Vec<Value> = Vec::new();
        let raw = self.extensions.iter().flat_map(|extension| {
            let points = CONTRIBUTIONS.iter().filter_map(|point| extension.description["contributes"][point].as_array());
            points.flatten().map(move |raw| (extension, raw))
        });
        for tool in raw.filter_map(|(extension, raw)| contributed_tool(extension, raw).ok()).chain(self.language_model_tools.defined.iter().cloned()) {
            if !is_knox_tool(tool["id"].as_str().unwrap_or_default()) && !tools.iter().any(|known| known["id"] == tool["id"]) {
                tools.push(tool);
            }
        }
        tools
    }

    /// `getToolDtos`.
    fn tools_for_extensions(&self) -> Vec<Value> {
        let own = self.knox_for_extensions().is_some().then(knox_tools);
        own.into_iter().flatten().chain(self.tools_of_extensions()).collect()
    }

    /// `onDidChangeTools`, for a host that has asked for them.
    pub(super) fn tell_of_tools(&mut self) {
        if self.language_model_tools.told.is_none() {
            return;
        }
        let tools = self.tools_for_extensions();
        if self.language_model_tools.told.as_ref() != Some(&tools) {
            self.host.send(HOST, "$onDidChangeTools", vec![json!(tools)]);
            self.language_model_tools.told = Some(tools);
        }
    }

    /// Says why a contributed tool is not there (`extension.collector.error`).
    pub(super) fn report_language_model_tools(&self) {
        for extension in &self.extensions {
            for raw in CONTRIBUTIONS.iter().filter_map(|point| extension.description["contributes"][point].as_array()).flatten() {
                if let Err(error) = contributed_tool(extension, raw) {
                    eprintln!("[{}]: {error}", extension.id);
                }
            }
        }
    }

    /// `invokeTool`. Without a chat there is no `toolInvocationToken`.
    fn invoke_tool(&mut self, request: u32, call: Value, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let name = call["toolId"].as_str().unwrap_or_default().to_owned();
        let cancel = CancellationToken::new();
        if is_knox_tool(&name) {
            let Some(knox) = self.knox_for_extensions() else { return Outcome::error(format!("Tool {name} was not contributed")) };
            self.language_model_tools.calls.insert(request, cancel.clone());
            self.language_model_tools.last_call += 1;
            let id = format!("lm-{name}-{}-{}", knox_util::clock::now_ms(), self.language_model_tools.last_call);
            let work = knox_host::runtime().spawn(async move {
                let model = knox.model_title_for_extensions().await;
                knox.call_tool_for_extension(lm::tool_call(&name, &call["parameters"], Some(id)), model, cancel).await
            });
            return answer_later(cx, async move |workbench, cx| {
                let result = work.await;
                let _ = workbench.update(cx, |workbench, _| workbench.language_model_tools.calls.remove(&request));
                match result {
                    Ok(Ok(items)) => Ok(json!({ "content": [{ "kind": "text", "value": lm::tool_result_text(&items) }] })),
                    Ok(Err(error)) => Err(tool_error(&error)),
                    Err(error) => Err(error_value(&error.to_string())),
                }
            });
        }
        if !self.tools_of_extensions().iter().any(|tool| tool["id"] == *name) {
            return Outcome::error(format!("Tool {name} was not contributed"));
        }
        self.language_model_tools.calls.insert(request, cancel.clone());
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let result = cancel.run_until_cancelled(invoke_tool_of_extension(&workbench, name, call, cx)).await;
            let _ = workbench.update(cx, |workbench, _| workbench.language_model_tools.calls.remove(&request));
            // The host may be gone.
            let _ = sender.send(result.unwrap_or_else(|| Err(canceled())));
        })
        .detach();
        Outcome::Pending(receiver)
    }
}

fn is_knox_tool(name: &str) -> bool {
    lm::tools().iter().any(|tool| tool.name() == name)
}

/// Dropping this cancels what the host does for it.
async fn invoke_tool_of_extension(workbench: &WeakEntity<Workbench>, name: String, call: Value, cx: &mut AsyncWindowContext) -> Result<Value, Value> {
    /// The window or the host has gone.
    fn gone<E>(_: E) -> Value {
        canceled()
    }
    let is_implemented = |cx: &mut AsyncWindowContext| workbench.update(cx, |workbench, _| workbench.language_model_tools.implemented.contains(&name)).map_err(gone);
    if !is_implemented(cx)? {
        let events = ACTIVATION_EVENTS.map(|event| format!("{event}:{name}"));
        let activated = workbench.update(cx, |workbench, _| events.map(|event| workbench.host.activate_by_event(&event))).map_err(gone)?;
        futures::future::join_all(activated).await;
        if !is_implemented(cx)? {
            return Err(error_value(&format!("Tool {name} does not have an implementation registered.")));
        }
    }
    let context = json!({ "parameters": call["parameters"], "toolCallId": call["callId"] });
    let ask = |method: &'static str, args: Vec<Value>, cx: &mut AsyncWindowContext| workbench.update(cx, |workbench, _| workbench.host.call_cancellable(HOST, method, args)).map_err(gone);
    let prepared = ask("$prepareToolInvocation", vec![json!(name), context], cx)?.await.map_err(gone)??;
    let messages = &prepared["confirmationMessages"];
    if let Some(title) = as_text(&messages["title"]) {
        let detail = as_text(&messages["message"]);
        let (yes, cancel) = (localize_key(Some("vs/platform/dialogs/common/dialogs#yesButton"), "&&Yes"), localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel"));
        let answer = workbench.update_in(cx, |_, window, cx| show_message_box_custom(window, InTests::Confirm, PromptLevel::Info, &title, detail.as_deref(), &[&yes, &cancel], cx)).map_err(gone)?;
        if !matches!(answer.await, Ok((0, _))) {
            return Err(canceled());
        }
    }
    let mut result = ask("$invokeTool", vec![call], cx)?.await.map_err(gone)??;
    restore_buffers(&mut result["content"]);
    let mut answer = json!({ "content": result["content"] });
    for key in ["toolMetadata", "toolResultError"] {
        if !result[key].is_null() {
            answer[key] = result[key].take();
        }
    }
    Ok(json!({ WITH_BUFFERS_KEY: answer }))
}
