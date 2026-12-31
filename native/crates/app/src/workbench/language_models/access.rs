// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which extension may use whose models: `LanguageModelAccessAuthProvider` of mainThreadLanguageModels.ts, which upstream
//! registers as an authentication provider that signs nobody in, authenticationAccessService.ts, where the answers are
//! kept, and the command that changes them.

use gpui::{Context, PromptLevel, Window};
use knox_host::lm::VENDOR;
use serde_json::{Value, json};

use super::{HOST, extension_label, identifier};
use crate::commands::{Outcome, error_value};
use crate::dialog::{InTests, show_message_box};
use crate::nls::{localize_args, localize_key};
use crate::quick_input::{Entry, Item, Kind, QuickInput};
use crate::workbench::Workbench;
use crate::workbench::knox::EXTENSION_ID;

pub const MANAGE_ACCESS: &str = "workbench.action.chat.manageLanguageModelAuthentication";
/// `INTERNAL_AUTH_PROVIDER_PREFIX`.
const PREFIX: &str = "__";
/// The name of Knox in the question.
pub(super) const KNOX_LABEL: &str = "Knox";

pub fn command_title() -> String {
    localize_key(Some("vs/workbench/contrib/chat/browser/actions/chatLanguageModelActions#manageLanguageModelAuthentication"), "Manage Language Model Access...").into_owned()
}

/// An extension whose models others may only use when the user has allowed it.
#[derive(Clone, PartialEq, Debug)]
struct Owner {
    id: String,
    label: String,
    account: String,
}

impl Owner {
    fn knox() -> Self {
        Self::new(EXTENSION_ID, KNOX_LABEL, None)
    }

    fn new(id: &str, label: &str, account: Option<&str>) -> Self {
        let account = account.map_or_else(|| localize_key(Some("vs/workbench/api/browser/mainThreadLanguageModels#languageModelsAccountId"), "Language Models").into_owned(), str::to_owned);
        Self { id: id.to_owned(), label: label.to_owned(), account }
    }

    /// `None` for models that every extension may use.
    fn of(metadata: &Value) -> Option<Self> {
        let auth = metadata.get("auth").filter(|auth| !auth.is_null())?;
        Some(Self::new(metadata["extension"]["value"].as_str()?, auth["providerLabel"].as_str().unwrap_or_default(), auth["accountLabel"].as_str()))
    }

    fn provider(&self) -> String {
        format!("{PREFIX}{}", self.id)
    }

    fn storage_key(&self) -> String {
        format!("{}-{}", self.provider(), self.account)
    }

    fn session(&self) -> Value {
        json!({ "id": "fake-session", "account": { "id": self.provider(), "label": self.account }, "accessToken": "fake-access-token", "scopes": [] })
    }
}

/// `AllowedExtension`: an entry without `allowed` is from before there was one, and means yes.
fn is_allowed(entry: &Value) -> bool {
    entry["allowed"] != false
}

impl Workbench {
    fn model_owners(&self) -> Vec<Owner> {
        let mut owners: Vec<Owner> = self.knox_for_extensions().map(|_| Owner::knox()).into_iter().collect();
        for owner in self.language_models.models.iter().filter(|(vendor, _)| *vendor != VENDOR).flat_map(|(_, models)| models).filter_map(|model| Owner::of(&model["metadata"])) {
            // Nobody but Knox gives access to Knox.
            if !owner.id.eq_ignore_ascii_case(EXTENSION_ID) && !owners.iter().any(|known| known.id == owner.id) {
                owners.push(owner);
            }
        }
        owners
    }

    /// `readAllowedExtensions`.
    fn allowed_extensions(&self, owner: &Owner) -> Vec<Value> {
        let storage = self.application_storage.lock().unwrap();
        storage.get(&owner.storage_key()).and_then(|list| serde_json::from_str(list).ok()).unwrap_or_default()
    }

    /// `updateAllowedExtensions`, and what the host then hears.
    fn set_allowed_extensions(&mut self, owner: &Owner, list: &[Value]) {
        self.application_storage.lock().unwrap().set(&owner.storage_key(), json!(list).to_string());
        let running = list.iter().filter_map(|entry| Some((self.running_extension(entry["id"].as_str()?)?.id.clone(), is_allowed(entry))));
        let access: Vec<Value> = running.map(|(id, enabled)| json!({ "from": identifier(&id), "to": identifier(&owner.id), "enabled": enabled })).collect();
        self.host.send(HOST, "$updateModelAccesslist", vec![json!(access)]);
    }

    pub(in crate::workbench) fn running_extension(&self, id: &str) -> Option<&exthost::scan::ScannedExtension> {
        self.extensions.iter().find(|extension| extension.id.eq_ignore_ascii_case(id))
    }

    fn has_access(&self, extension: &str, owner: &Owner) -> bool {
        self.allowed_extensions(owner).iter().any(|entry| entry["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(extension)) && is_allowed(entry))
    }

    /// An extension may always use its own models.
    pub(super) fn may_use_model(&self, extension: &str, metadata: &Value) -> bool {
        Owner::of(metadata).is_none_or(|owner| owner.id.eq_ignore_ascii_case(extension) || self.has_access(extension, &owner))
    }

    /// mainThreadAuthentication.ts `$getSession` for the providers that stand for models. The port has no others, so nobody is signed in there.
    pub(crate) fn language_model_session(&mut self, args: &[Value], window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let arg = |index: usize| args.get(index).and_then(Value::as_str).unwrap_or_default();
        let (provider, extension) = (arg(0), arg(2).to_lowercase());
        let Some(owner) = self.model_owners().into_iter().find(|owner| owner.provider() == provider) else { return Outcome::done() };
        let options = args.get(4).cloned().unwrap_or_default();
        let wants = |option: &str| options[option] == true || options[option].is_object();
        if !wants("forceNewSession") {
            if self.has_access(&extension, &owner) {
                return Outcome::Ready(Ok(owner.session()));
            }
            if !wants("createIfNone") {
                return Outcome::done();
            }
        }
        // The name of the extension that runs: the caller could give another.
        let Some(name) = self.running_extension(&extension).map(|extension| extension_label(&extension.description).to_owned()) else { return Outcome::done() };
        let message = localize_args("vs/workbench/api/browser/mainThreadLanguageModels#confirmLanguageModelAccess", "The extension '{0}' wants to access the language models provided by {1}.", &[&name, &owner.label]);
        let detail = ["forceNewSession", "createIfNone"].iter().find_map(|option| options[option]["detail"].as_str()).map(str::to_owned);
        let (allow, cancel) = (localize_key(Some("vs/workbench/api/browser/mainThreadAuthentication#allow"), "Allow"), localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel"));
        let answer = show_message_box(window, InTests::Refuse, PromptLevel::Info, &message, detail.as_deref(), &[&allow, &cancel], None, cx);
        super::answer_later(cx, async move |workbench, cx| {
            if !matches!(answer.await, Ok((0, _))) {
                return Err(error_value("User did not consent to login."));
            }
            let session = workbench.update(cx, |workbench, _| {
                let mut list = workbench.allowed_extensions(&owner);
                list.retain(|entry| entry["id"] != extension);
                list.push(json!({ "id": extension, "name": name, "allowed": true }));
                workbench.set_allowed_extensions(&owner, &list);
                owner.session()
            });
            session.map_err(|error| error_value(&error.to_string()))
        })
    }

    pub(in crate::workbench) fn register_language_model_commands(&mut self) {
        self.commands.register(MANAGE_ACCESS, |workbench, _, window, cx| workbench.manage_language_model_access(window, cx));
    }

    /// `ManageLanguageModelAuthenticationAction`: the extensions that asked, with a check for those that may.
    fn manage_language_model_access(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let text = |key: &str, default: &'static str| localize_key(Some(&format!("vs/workbench/contrib/chat/browser/actions/chatLanguageModelActions#{key}")), default).into_owned();
        let owners = self.model_owners();
        if owners.is_empty() {
            let detail = text("noLanguageModelsDetail", "There are currently no language models that require authentication.");
            drop(show_message_box(window, InTests::Refuse, PromptLevel::Info, &text("noLanguageModels", "No language models requiring authentication found."), Some(&detail), &[&localize_key(Some("vs/platform/dialogs/common/dialogs#okButton"), "&&OK")], None, cx));
            return Outcome::done();
        }
        let (mut entries, mut asked) = (Vec::new(), Vec::new());
        for owner in owners {
            entries.push(Entry::Separator(Some(owner.label.clone())));
            let known: Vec<Value> = self.allowed_extensions(&owner).into_iter().filter(|entry| entry["id"].as_str().is_some_and(|id| self.running_extension(id).is_some())).collect();
            if known.is_empty() {
                let none = localize_args("vs/workbench/contrib/chat/browser/actions/chatLanguageModelActions#noAccessDescription", "No extensions are currently allowed to use models from {0}", &[&owner.id]);
                entries.push(Entry::Item(Item { handle: -1, label: text("noAllowedExtensions", "No extensions have access"), description: Some(none), pickable: false, ..Item::default() }));
            }
            for entry in known {
                entries.push(Entry::Item(Item { handle: asked.len() as i64, label: entry["name"].as_str().unwrap_or_default().to_owned(), picked: is_allowed(&entry), ..Item::default() }));
                asked.push((owner.clone(), entry["id"].clone()));
            }
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.title = Some(text("languageModelAuthTitle", "Manage Language Model Access"));
        input.placeholder = Some(text("languageModelAuthPlaceholder", "Choose which extensions can access language models"));
        input.can_select_many = true;
        input.set_items(entries);
        let picked = self.choose(input, window, cx);
        super::answer_later(cx, async move |workbench, cx| {
            if let Ok(Ok(Value::Array(picked))) = picked.await {
                let _ = workbench.update(cx, |workbench, _| {
                    let is_picked = |index: usize| picked.iter().any(|handle| handle.as_u64() == Some(index as u64));
                    let mut owners: Vec<&Owner> = asked.iter().map(|(owner, _)| owner).collect();
                    owners.dedup();
                    for owner in owners {
                        let mut list = workbench.allowed_extensions(owner);
                        for entry in &mut list {
                            if let Some(index) = asked.iter().position(|(of, id)| of == owner && *id == entry["id"]) {
                                entry["allowed"] = json!(is_picked(index));
                            }
                        }
                        workbench.set_allowed_extensions(owner, &list);
                    }
                });
            }
            Ok(Value::Null)
        })
    }
}
