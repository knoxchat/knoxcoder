// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The workbench's side of the models of `vscode.lm`: workbench/api/browser/mainThreadLanguageModels.ts and the part of
//! workbench/contrib/chat/common/languageModels.ts that extensions need. Knox's models are served here, and those of an
//! extension that contributes `languageModelChatProviders` by its own provider.
//!
//! Who may use a model is decided in [`access`], which `$tryStartChatRequest` asks again: the host asks too, but it runs the
//! code of extensions.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use exthost::rpc::{VSBUFFER_KEY, WITH_BUFFERS_KEY, undefined};
use exthost::session::ForwardedRequest;
use futures::StreamExt;
use futures::channel::{mpsc, oneshot};
use futures::future::join_all;
use gpui::{AsyncApp, Context, WeakEntity, Window};
use knox_host::lm::{ModelError, ModelInfo, VENDOR};
use knox_types::CancellationToken;
use serde_json::{Value, json};

use super::Workbench;
use super::knox::EXTENSION_ID;
use crate::commands::{Outcome, error_value};

pub(crate) mod access;

const HOST: &str = "ExtHostChatProvider";
/// The contributed vendors, under upstream's name and the one of KnoxCoder 2.x.
const CONTRIBUTIONS: [&str; 2] = ["languageModelChatProviders", "textModelApiAssistProviders"];
const ACTIVATION_EVENTS: [&str; 2] = ["onLanguageModelChatProvider", "onTextModelApiAssistProvider"];
/// The most parts of an answer that go to the host at once.
const MAX_PARTS: usize = 64;

#[derive(Default)]
pub(crate) struct LanguageModels {
    /// The vendors that have a provider in the extension host.
    providers: HashSet<String>,
    /// `_modelCache`: the `ILanguageModelChatMetadataAndIdentifier`s of every vendor that was asked.
    models: BTreeMap<String, Vec<Value>>,
    /// The identifiers of the models that the host last heard of.
    told: BTreeSet<String>,
    /// The requests without an end, by the id that the asking extension's side gave them.
    requests: HashMap<u64, CancellationToken>,
    /// Those that another extension answers: by the id that its side knows, the one of the asking side.
    provided: HashMap<u64, u64>,
    last_provided: u64,
}

impl LanguageModels {
    fn find(&self, identifier: &str) -> Option<&Value> {
        self.models.values().flatten().find(|model| model["identifier"] == identifier).map(|model| &model["metadata"])
    }

    /// The filter of `selectLanguageModels`.
    fn matching(&self, selector: &Value) -> Vec<Value> {
        let is_meant = |model: &&Value| ["vendor", "family", "version", "id"].iter().all(|key| selector[key].is_null() || selector[key] == model["metadata"][key]);
        self.models.values().flatten().filter(is_meant).map(|model| model["identifier"].clone()).collect()
    }

    /// The host that asked is gone.
    pub(super) fn stop(&mut self) {
        for cancel in std::mem::take(self).requests.values() {
            cancel.cancel();
        }
    }
}

/// `LanguageModelError` as the host reads it.
fn model_error(code: &str, message: &str) -> Value {
    json!({ "$isError": true, "name": "LanguageModelError", "code": code, "message": message, "stack": "" })
}

fn knox_error(error: &ModelError) -> Value {
    if error.not_found { model_error("NotFound", &error.message) } else { error_value(&error.message) }
}

/// `ExtensionIdentifier`.
pub(super) fn identifier(id: &str) -> Value {
    json!({ "value": id, "_lower": id.to_lowercase() })
}

/// The name that people know an extension by.
pub(super) fn extension_label(description: &Value) -> &str {
    description["displayName"].as_str().or(description["name"].as_str()).unwrap_or_default()
}

/// What the host learns of a model of Knox.
fn knox_model(model: &ModelInfo) -> Value {
    json!({
        "identifier": format!("{VENDOR}/{}", model.id),
        "metadata": {
            "extension": identifier(EXTENSION_ID),
            "vendor": VENDOR,
            "id": model.id,
            "name": model.name,
            "family": model.family,
            "version": model.version,
            "tooltip": model.tooltip,
            "detail": model.detail,
            "maxInputTokens": model.max_input_tokens,
            "maxOutputTokens": model.max_output_tokens,
            "auth": { "providerLabel": access::KNOX_LABEL },
            "isDefaultForLocation": {},
            "isUserSelectable": true,
            "capabilities": { "vision": model.takes_images, "toolCalling": true, "agentMode": true },
        },
    })
}

/// Buffers inside an argument arrive as lists of bytes, and the host needs them as buffers again.
pub(super) fn restore_buffers(parts: &mut Value) {
    for part in parts.as_array_mut().into_iter().flatten() {
        let holder = match part["type"].as_str().or(part["kind"].as_str()) {
            Some("tool_result") => {
                restore_buffers(&mut part["value"]);
                continue;
            }
            Some("image_url") => &mut part["value"],
            Some("data") if part["data"].is_null() => &mut part["value"],
            Some("data") => part,
            _ => continue,
        };
        if let Some(bytes) = holder["data"].as_array().and_then(|bytes| bytes.iter().map(|byte| u8::try_from(byte.as_u64()?).ok()).collect::<Option<Vec<u8>>>()) {
            holder["data"] = json!({ VSBUFFER_KEY: STANDARD.encode(bytes) });
        }
    }
}

/// An outcome that a task finds out.
pub(super) fn answer_later(
    cx: &mut Context<Workbench>,
    work: impl AsyncFnOnce(WeakEntity<Workbench>, &mut AsyncApp) -> Result<Value, Value> + 'static,
) -> Outcome {
    let (sender, receiver) = oneshot::channel();
    cx.spawn(async move |workbench, cx| {
        // The host may be gone.
        let _ = sender.send(work(workbench, cx).await);
    })
    .detach();
    Outcome::Pending(receiver)
}

impl Workbench {
    /// `MainThreadLanguageModels`, except for what the port does not have: file ignore providers.
    pub(crate) fn handle_language_models_request(&mut self, request: ForwardedRequest, _: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let mut args = request.args.into_iter();
        let mut next = || args.next().unwrap_or_default();
        match request.method.as_str() {
            "$registerLanguageModelProvider" => self.register_model_provider(next().as_str().unwrap_or_default()),
            "$unregisterProvider" => self.unregister_model_provider(next().as_str().unwrap_or_default()),
            "$onLMProviderChange" => {
                self.models_changed(next().as_str().unwrap_or_default().to_owned(), cx);
                Outcome::done()
            }
            "$selectChatModels" => self.select_chat_models(next(), cx),
            "$tryStartChatRequest" => {
                let (from, model, request, messages, options) = (next(), next(), next(), next(), next());
                self.start_chat_request(from, model.as_str().unwrap_or_default(), request.as_u64().unwrap_or_default(), messages, options, cx)
            }
            "$reportResponsePart" => {
                let (request, mut parts) = (next(), next());
                if let Some(asking) = request.as_u64().and_then(|request| self.language_models.provided.get(&request)) {
                    // One part, or a list of them.
                    match &mut parts {
                        Value::Array(_) => restore_buffers(&mut parts),
                        part => {
                            let mut list = json!([part.take()]);
                            restore_buffers(&mut list);
                            *part = list[0].take();
                        }
                    }
                    self.host.send(HOST, "$acceptResponsePart", vec![json!(asking), json!({ WITH_BUFFERS_KEY: parts })]);
                }
                Outcome::done()
            }
            "$reportResponseDone" => {
                let (request, error) = (next(), next());
                if let Some(asking) = request.as_u64().and_then(|request| self.language_models.provided.remove(&request)) {
                    self.end_chat_request(asking, (!error.is_null()).then_some(error));
                }
                Outcome::done()
            }
            "$cancelLanguageModelChatRequest" => {
                let request = next().as_u64().unwrap_or_default();
                if let Some(cancel) = self.language_models.requests.get(&request) {
                    cancel.cancel();
                    if let Some((provided, _)) = self.language_models.provided.iter().find(|(_, asking)| **asking == request) {
                        self.host.send(HOST, "$cancelLanguageModelChatRequest", vec![json!(provided)]);
                    }
                }
                Outcome::done()
            }
            "$countTokens" => self.count_model_tokens(next(), next(), cx),
            _ => Outcome::done(),
        }
    }

    /// The vendors that extensions contribute. Knox's name is its own, also where Knox is off.
    fn contributed_vendors(&self) -> BTreeSet<String> {
        let contributed = self.extensions.iter().flat_map(|extension| CONTRIBUTIONS.map(|point| &extension.description["contributes"][point]));
        let items = contributed.flat_map(|items| match items {
            Value::Array(items) => items.iter().collect(),
            Value::Object(_) => vec![items],
            _ => Vec::new(),
        });
        let vendors = items.filter_map(|item| item["vendor"].as_str().map(str::trim)).filter(|vendor| !vendor.is_empty() && *vendor != VENDOR);
        vendors.map(str::to_owned).collect()
    }

    /// `registerLanguageModelProvider`.
    fn register_model_provider(&mut self, vendor: &str) -> Outcome {
        if vendor == VENDOR || self.language_models.providers.contains(vendor) {
            return Outcome::error(format!("Chat model provider for vendor {vendor} is already registered."));
        }
        if !self.contributed_vendors().contains(vendor) {
            return Outcome::error(format!("Chat model provider uses UNKNOWN vendor {vendor}."));
        }
        self.language_models.providers.insert(vendor.to_owned());
        Outcome::done()
    }

    fn unregister_model_provider(&mut self, vendor: &str) -> Outcome {
        if self.language_models.providers.remove(vendor) {
            self.language_models.models.remove(vendor);
            self.tell_of_models();
        }
        Outcome::done()
    }

    /// Only another set of models is news: listeners select models again, which would never end otherwise.
    fn tell_of_models(&mut self) {
        let known: BTreeSet<String> = self.language_models.models.values().flatten().filter_map(|model| model["identifier"].as_str().map(str::to_owned)).collect();
        if known != self.language_models.told {
            self.language_models.told = known;
            self.host.send(HOST, "$onChatModelsChange", Vec::new());
        }
    }

    /// A provider has other models than before.
    pub(super) fn models_changed(&mut self, vendor: String, cx: &mut Context<Self>) {
        cx.spawn(async move |workbench, cx| resolve_models(&workbench, vendor, &mut cx.clone()).await).detach();
    }

    /// Knox has come or gone, or has another config.
    pub(super) fn knox_models_changed(&mut self, cx: &mut Context<Self>) {
        self.models_changed(VENDOR.to_owned(), cx);
    }

    fn set_models(&mut self, vendor: String, models: Vec<Value>) {
        if vendor == VENDOR {
            self.host.send(HOST, "$acceptWorkbenchModels", vec![json!(vendor), json!(models)]);
        }
        self.language_models.models.insert(vendor, models);
        self.tell_of_models();
    }

    /// `selectLanguageModels`.
    fn select_chat_models(&mut self, selector: Value, cx: &mut Context<Self>) -> Outcome {
        let vendors: Vec<String> = match selector["vendor"].as_str().filter(|vendor| !vendor.is_empty()) {
            Some(vendor) => vec![vendor.to_owned()],
            None => self.contributed_vendors().into_iter().chain([VENDOR.to_owned()]).collect(),
        };
        answer_later(cx, async move |workbench, cx| {
            join_all(vendors.into_iter().map(|vendor| {
                let (workbench, mut cx) = (workbench.clone(), cx.clone());
                async move { resolve_models(&workbench, vendor, &mut cx).await }
            }))
            .await;
            Ok(workbench.read_with(cx, |workbench, _| json!(workbench.language_models.matching(&selector))).unwrap_or_default())
        })
    }

    /// `$tryStartChatRequest`, which is over before the answer is.
    fn start_chat_request(&mut self, from: Value, model: &str, request: u64, mut messages: Value, options: Value, cx: &mut Context<Self>) -> Outcome {
        let Some(metadata) = self.language_models.find(model).cloned() else {
            return Outcome::error(format!("Chat provider for model {model} is not registered."));
        };
        if !self.may_use_model(from["value"].as_str().unwrap_or_default(), &metadata) {
            let message = format!("Language model '{model}' cannot be used by '{}'.", from["value"].as_str().unwrap_or_default());
            return Outcome::Ready(Err(model_error("NoPermissions", &message)));
        }
        let vendor = metadata["vendor"].as_str().unwrap_or_default();
        let cancel = CancellationToken::new();
        if vendor == VENDOR {
            let Some(knox) = self.knox_for_extensions() else { return Outcome::error(format!("Chat provider for model {model} is not registered.")) };
            self.language_models.requests.insert(request, cancel.clone());
            let id = metadata["id"].as_str().unwrap_or_default().to_owned();
            self.ask_knox_model(knox, id, request, messages, options, cancel, cx);
            return Outcome::done();
        }
        if !self.language_models.providers.contains(vendor) {
            return Outcome::error(format!("Chat provider for model {model} is not registered."));
        }
        self.language_models.requests.insert(request, cancel);
        self.language_models.last_provided += 1;
        let provided = self.language_models.last_provided;
        self.language_models.provided.insert(provided, request);
        for message in messages.as_array_mut().into_iter().flatten() {
            restore_buffers(&mut message["content"]);
        }
        let started = self.host.call_cancellable(HOST, "$startChatRequest", vec![json!(model), json!(provided), from, json!({ WITH_BUFFERS_KEY: messages }), options]);
        answer_later(cx, async move |workbench, cx| {
            let started = started.await.unwrap_or_else(|_| Err(error_value("Canceled")));
            if started.is_err() {
                let _ = workbench.update(cx, |workbench, _| {
                    workbench.language_models.provided.remove(&provided);
                    workbench.language_models.requests.remove(&request);
                });
            }
            started
        })
    }

    #[expect(clippy::too_many_arguments, reason = "the parts of one request")]
    fn ask_knox_model(&mut self, knox: Arc<knox_host::Window>, id: String, request: u64, messages: Value, options: Value, cancel: CancellationToken, cx: &mut Context<Self>) {
        let (sender, parts) = mpsc::unbounded();
        let answer = knox_host::runtime().spawn(async move {
            // The window may have closed.
            knox.chat_for_extension(&id, &messages, &options, cancel, move |part| drop(sender.unbounded_send(part))).await
        });
        cx.spawn(async move |workbench, cx| {
            let mut parts = parts.ready_chunks(MAX_PARTS);
            while let Some(parts) = parts.next().await {
                let told = workbench.update(cx, |workbench, _| {
                    if workbench.language_models.requests.contains_key(&request) {
                        workbench.host.send(HOST, "$acceptResponsePart", vec![json!(request), json!({ WITH_BUFFERS_KEY: parts })]);
                    }
                });
                if told.is_err() {
                    return;
                }
            }
            let error = match answer.await {
                Ok(answer) => answer.err().map(|error| knox_error(&error)),
                Err(error) => Some(error_value(&error.to_string())),
            };
            let _ = workbench.update(cx, |workbench, _| workbench.end_chat_request(request, error));
        })
        .detach();
    }

    fn end_chat_request(&mut self, request: u64, error: Option<Value>) {
        // A request of a host that is gone has no end in the new one.
        if self.language_models.requests.remove(&request).is_some() {
            self.host.send(HOST, "$acceptResponseDone", vec![json!(request), error.unwrap_or_else(undefined)]);
        }
    }

    /// `computeTokenLength`.
    fn count_model_tokens(&mut self, model: Value, value: Value, cx: &mut Context<Self>) -> Outcome {
        let identifier = model.as_str().unwrap_or_default();
        let Some(metadata) = self.language_models.find(identifier) else { return Outcome::error(format!("Chat model {identifier} could not be found.")) };
        if metadata["vendor"] != VENDOR {
            return Outcome::Pending(self.host.call_cancellable(HOST, "$provideTokenLength", vec![model, value]));
        }
        let id = metadata["id"].as_str().unwrap_or_default().to_owned();
        let Some(knox) = self.knox_for_extensions() else { return Outcome::error(format!("Chat model {identifier} could not be found.")) };
        let count = knox_host::runtime().spawn(async move { knox.count_tokens_for_extension(&id, &value).await });
        answer_later(cx, async move |_, _| match count.await {
            Ok(count) => count.map(|count| json!(count)).map_err(|error| knox_error(&error)),
            Err(error) => Err(error_value(&error.to_string())),
        })
    }
}

/// `_resolveAllLanguageModels`, without a question to the user (`silent`). A provider that fails has no models.
async fn resolve_models(workbench: &WeakEntity<Workbench>, vendor: String, cx: &mut AsyncApp) {
    // The window has closed, or nobody has these models.
    let _ = try_resolve_models(workbench, vendor, cx).await;
}

async fn try_resolve_models(workbench: &WeakEntity<Workbench>, vendor: String, cx: &mut AsyncApp) -> Option<()> {
    let models = if vendor == VENDOR {
        match workbench.read_with(cx, |workbench, _| workbench.knox_for_extensions()).ok()? {
            Some(knox) => knox_host::runtime().spawn(async move { knox.models_for_extensions().await }).await.ok()?.iter().map(knox_model).collect(),
            None => Vec::new(),
        }
    } else {
        let activated = workbench.update(cx, |workbench, _| {
            let waits = !workbench.language_models.providers.contains(&vendor) && workbench.contributed_vendors().contains(&vendor);
            let events = ACTIVATION_EVENTS.iter().filter(|_| waits).map(|event| format!("{event}:{vendor}"));
            events.map(|event| workbench.host.activate_by_event(&event)).collect::<Vec<_>>()
        });
        join_all(activated.ok()?).await;
        let asked = workbench.update(cx, |workbench, _| {
            let is_there = workbench.language_models.providers.contains(&vendor);
            is_there.then(|| workbench.host.call_cancellable(HOST, "$provideLanguageModelChatInfo", vec![json!(vendor), json!({ "silent": true })]))
        });
        match asked.ok()??.await {
            Ok(Ok(Value::Array(models))) => models,
            Ok(Err(error)) => {
                eprintln!("[LM] {vendor}: {}", error["message"].as_str().unwrap_or("the provider failed"));
                Vec::new()
            }
            _ => Vec::new(),
        }
    };
    workbench
        .update(cx, |workbench, _| {
            // It may have gone while it was asked.
            if vendor == VENDOR {
                let is_there = workbench.knox_for_extensions().is_some();
                workbench.set_models(vendor, if is_there { models } else { Vec::new() });
            } else if workbench.language_models.providers.contains(&vendor) {
                workbench.set_models(vendor, models);
            }
        })
        .ok()
}
