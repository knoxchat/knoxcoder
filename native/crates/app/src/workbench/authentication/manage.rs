//! The commands of workbench/contrib/authentication/browser/actions: which accounts there are, which extensions may use
//! them, and which of them an extension uses.

use gpui::{Context, PromptLevel, WeakEntity, Window};
use serde_json::{Value, json};

use super::{Answer, Request, Waiting, Window_, accounts, answer_in, choose_button, create_session, is_canceled, now, provider, sessions, update, usage_key};
use crate::command_palette::MenuItem;
use crate::commands::{Outcome, error_value};
use crate::nls::{localize_args, localize_key};
use crate::quick_input::{Button, Entry, Item, Kind, QuickInput};
use crate::timeline::from_now_ago;
use crate::workbench::Workbench;
use crate::workbench::language_models::{access, extension_label};
use futures::channel::oneshot;

pub const MANAGE_ACCOUNTS: &str = "workbench.action.manageAccounts";
pub const MANAGE_TRUSTED_EXTENSIONS: &str = "_manageTrustedExtensionsForAccount";
pub const MANAGE_PREFERENCES: &str = "_manageAccountPreferencesForExtension";
const SIGN_OUT: &str = "_signOutOfAccount";

const EXTENSIONS_SERVICE: &str = "services/authentication/browser/authenticationExtensionsService";
const ACCOUNTS: &str = "contrib/authentication/browser/actions/manageAccountsAction";
const TRUSTED: &str = "contrib/authentication/browser/actions/manageTrustedExtensionsForAccountAction";
const PREFERENCES: &str = "contrib/authentication/browser/actions/manageAccountPreferencesForExtensionAction";
const SIGNING_OUT: &str = "contrib/authentication/browser/actions/signOutOfAccountAction";

fn text(file: &str, key: &str, default: &'static str) -> String {
    localize_key(Some(&format!("vs/workbench/{file}#{key}")), default).into_owned()
}

fn text_with(file: &str, key: &str, default: &'static str, args: &[&str]) -> String {
    localize_args(&format!("vs/workbench/{file}#{key}"), default, args)
}

/// The items of the Command Palette.
pub fn palette_commands() -> Vec<MenuItem> {
    let item = |id: &str, file: &str, key: &str, title: &'static str| {
        let item = MenuItem {
            id: id.into(),
            title: text(file, key, title),
            category: Some(text(file, "accounts", "Accounts")),
            alias: None,
            description: None,
            when: None,
            precondition: None,
            source: None,
        };
        item.named_in_english(title, Some("Accounts"))
    };
    vec![
        item(MANAGE_ACCOUNTS, ACCOUNTS, "manageAccounts", "Manage Accounts"),
        item(MANAGE_TRUSTED_EXTENSIONS, TRUSTED, "manageTrustedExtensionsForAccount", "Manage Trusted Extensions For Account"),
        item(MANAGE_PREFERENCES, PREFERENCES, "manageAccountPreferenceForExtension", "Manage Extension Account Preferences..."),
    ]
}

/// An account with the provider it belongs to.
#[derive(Clone)]
struct Account {
    provider: String,
    provider_label: String,
    label: String,
}

/// The handle that a list of `choose` was left with.
async fn picked(list: Answer<oneshot::Receiver<Answer>>) -> Answer<Value> {
    Ok(list?.await.ok().and_then(Result::ok).unwrap_or_default())
}

fn pick_list(placeholder: String, items: impl IntoIterator<Item = Item>) -> QuickInput {
    let mut input = QuickInput::new(0, Kind::QuickPick);
    input.placeholder = Some(placeholder);
    input.match_on_description = true;
    input.set_items(items.into_iter().enumerate().map(|(index, item)| Entry::Item(Item { handle: index as i64, ..item })).collect());
    input
}

/// An extension activates when its event comes, and only then are its accounts known. One that fails has none.
async fn all_accounts(workbench: &WeakEntity<Workbench>, cx: &mut Window_) -> Answer<Vec<Account>> {
    let activations = update(workbench, cx, |workbench, _, _| {
        let contributed = workbench.extensions.iter().flat_map(|extension| extension.description["contributes"]["authentication"].as_array().into_iter().flatten());
        let ids: Vec<String> = contributed.filter_map(|provider| provider["id"].as_str().map(str::to_owned)).filter(|id| workbench.authentication.provider(id).is_none()).collect();
        ids.iter().map(|id| workbench.activate_provider(id)).collect::<Vec<_>>()
    })?;
    futures::future::join_all(activations).await;
    let providers = update(workbench, cx, |workbench, _, _| workbench.authentication.providers.clone())?;
    let mut all = Vec::new();
    for provider in providers {
        match accounts(workbench, &provider.id, cx).await {
            Ok(accounts) => all.extend(accounts.iter().map(|account| Account {
                provider: provider.id.clone(),
                provider_label: provider.label.clone(),
                label: account["label"].as_str().unwrap_or_default().to_owned(),
            })),
            Err(error) => eprintln!("[authentication] the accounts of {}: {}", provider.id, error["message"].as_str().unwrap_or_default()),
        }
    }
    Ok(all)
}

impl Account {
    fn item(&self) -> Item {
        Item { label: self.label.clone(), description: Some(self.provider_label.clone()), ..Item::default() }
    }

    fn of(args: &[Value]) -> Option<(String, String)> {
        let options = args.first()?;
        Some((options["providerId"].as_str()?.to_owned(), options["accountLabel"].as_str()?.to_owned()))
    }
}

impl Waiting {
    /// The titles of `requestNewSession` and `requestSessionAccess`.
    fn title(&self, provider: &str) -> String {
        let names = [provider, self.request.extension_name.as_str()];
        if self.sessions.is_empty() {
            text_with(EXTENSIONS_SERVICE, "signInRequest", "Sign in with {0} to use {1} (1)", &names)
        } else {
            text_with(EXTENSIONS_SERVICE, "accessRequest", "Grant access to {0} for {1}... (1)", &names)
        }
    }
}

impl Workbench {
    pub(in crate::workbench) fn register_authentication_commands(&mut self) {
        self.commands.register(MANAGE_ACCOUNTS, |_, _, window, cx| answer_in(window, cx, async |workbench, cx| manage_accounts(&workbench, cx).await));
        self.commands.register(MANAGE_TRUSTED_EXTENSIONS, |_, args, window, cx| {
            let account = Account::of(&args);
            answer_in(window, cx, async move |workbench, cx| manage_trusted_extensions(&workbench, account, cx).await)
        });
        self.commands.register(SIGN_OUT, |_, args, window, cx| {
            let Some((provider, account)) = Account::of(&args) else {
                return Outcome::error("Invalid arguments. Expected: { providerId: string; accountLabel: string }");
            };
            answer_in(window, cx, async move |workbench, cx| sign_out(&workbench, &provider, &account, cx).await)
        });
        self.commands.register(MANAGE_PREFERENCES, |_, args, window, cx| {
            let argument = |index: usize| args.get(index).and_then(Value::as_str).map(str::to_owned);
            let (extension, provider) = (argument(0), argument(1));
            answer_in(window, cx, async move |workbench, cx| manage_preferences(&workbench, extension, provider, cx).await)
        });
    }

    /// The list of `selectSession`: an account, or a new one as the last item.
    pub(super) fn pick_account<'a>(&mut self, extension: &str, provider: &str, accounts: impl Iterator<Item = &'a str>, window: &mut Window, cx: &mut Context<Self>) -> oneshot::Receiver<Answer> {
        let other = text(EXTENSIONS_SERVICE, "useOtherAccount", "Sign in to another account");
        let items = accounts.map(str::to_owned).chain([other]).map(|label| Item { label, ..Item::default() });
        let mut input = pick_list(text_with(EXTENSIONS_SERVICE, "getSessionPlateholder", "Select an account for '{0}' to use or Esc to cancel", &[extension]), items);
        input.ignore_focus_out = true;
        input.title = Some(text_with(EXTENSIONS_SERVICE, "selectAccount", "The extension '{0}' wants to access a {1} account", &[extension, provider]));
        self.choose(input, window, cx)
    }
}

/// `ManageAccountsAction`, with the requests that wait on top.
async fn manage_accounts(workbench: &WeakEntity<Workbench>, cx: &mut Window_) -> Answer {
    let all = all_accounts(workbench, cx).await?;
    loop {
        let waiting = update(workbench, cx, |workbench, _, _| workbench.authentication.waiting.clone())?;
        let list = update(workbench, cx, |workbench, window, cx| {
            let label = |id: &str| workbench.authentication.provider(id).map(|provider| provider.label.clone()).unwrap_or_default();
            let mut items: Vec<Item> = waiting.iter().map(|waiting| Item { label: waiting.title(&label(&waiting.request.provider)), ..Item::default() }).collect();
            items.extend(all.iter().map(Account::item));
            if items.is_empty() {
                items.push(Item { label: text(ACCOUNTS, "noActiveAccounts", "There are no active accounts."), ..Item::default() });
            }
            workbench.choose(pick_list(text(ACCOUNTS, "pickAccount", "Select an account to manage"), items), window, cx)
        });
        let Some(index) = picked(list).await?.as_u64().map(|index| index as usize) else { return Ok(Value::Null) };
        if let Some(waiting) = waiting.get(index) {
            return answer_waiting(workbench, waiting, cx).await;
        }
        let Some(account) = all.get(index - waiting.len()) else { return Ok(Value::Null) };
        let list = update(workbench, cx, |workbench, window, cx| {
            let labels = [text(ACCOUNTS, "manageTrustedExtensions", "Manage Trusted Extensions"), text(ACCOUNTS, "signOut", "Sign Out")];
            let mut input = pick_list(text(ACCOUNTS, "selectAction", "Select an action"), labels.map(|label| Item { label, ..Item::default() }));
            input.title = Some(text_with(ACCOUNTS, "manageAccount", "Manage '{0}'", &[&account.label]));
            let back = localize_key(Some("vs/platform/quickinput/browser/quickInput#quickInput.back"), "Back").into_owned();
            input.buttons = vec![Button { handle: -1, codicon: Some("quick-input-back".into()), tooltip: Some(back), ..Button::default() }];
            workbench.choose(input, window, cx)
        });
        match picked(list).await? {
            action if action == 0 => return manage_trusted_extensions(workbench, Some((account.provider.clone(), account.label.clone())), cx).await,
            action if action == 1 => return sign_out(workbench, &account.provider, &account.label, cx).await,
            action if action == "back" => {}
            _ => return Ok(Value::Null),
        }
    }
}

/// The commands behind the items of `requestNewSession` and `requestSessionAccess`.
async fn answer_waiting(workbench: &WeakEntity<Workbench>, waiting: &Waiting, cx: &mut Window_) -> Answer {
    let request = &waiting.request;
    let provider = provider(workbench, &request.provider, cx).await?;
    let session = match waiting.sessions.first() {
        None => create_session(workbench, request, None, cx).await,
        Some(_) if provider.has_many_accounts => super::select_session(workbench, &provider, request, &waiting.sessions, cx).await,
        Some(only) => {
            let account = super::account_label(only);
            let message = text_with(EXTENSIONS_SERVICE, "confirmAuthenticationAccess", "The extension '{0}' wants to access the {1} account '{2}'.", &[&request.extension_name, &provider.label, account]);
            let (allow, deny) = (text(EXTENSIONS_SERVICE, "allow", "&&Allow"), text(EXTENSIONS_SERVICE, "deny", "&&Deny"));
            match choose_button(workbench, PromptLevel::Info, &message, None, &[&allow, &deny], cx).await? {
                Some(0) => Ok(only.clone()),
                Some(_) => {
                    update(workbench, cx, |workbench, _, _| {
                        workbench.set_account_access(&request.provider, account, &[(&request.extension, &request.extension_name, false)]);
                        workbench.authentication.waiting.retain(|known| known != waiting);
                    })?;
                    return Ok(Value::Null);
                }
                None => return Ok(Value::Null),
            }
        }
    };
    match session {
        Ok(session) => {
            update(workbench, cx, |workbench, _, _| {
                workbench.give_session(request, &session);
                workbench.authentication.waiting.retain(|known| known != waiting);
                workbench.add_account_usage(request, &session);
            })?;
            Ok(Value::Null)
        }
        Err(error) if is_canceled(&error) => Ok(Value::Null),
        Err(error) => Err(error),
    }
}

/// `dialogService.info`.
async fn inform(workbench: &WeakEntity<Workbench>, message: String, cx: &mut Window_) -> Answer {
    let ok = localize_key(Some("vs/platform/dialogs/common/dialogs#okButton"), "&&OK");
    let shown = update(workbench, cx, |_, window, cx| crate::dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Info, &message, None, &[&ok], None, cx))?;
    let _ = shown.await;
    Ok(Value::Null)
}

/// `ManageTrustedExtensionsForAccountAction`.
async fn manage_trusted_extensions(workbench: &WeakEntity<Workbench>, account: Option<(String, String)>, cx: &mut Window_) -> Answer {
    let (provider, account) = match account {
        Some(account) => account,
        None => {
            let all = all_accounts(workbench, cx).await?;
            let shown = update(workbench, cx, |workbench, window, cx| {
                workbench.choose(pick_list(text(TRUSTED, "pickAccount", "Pick an account to manage trusted extensions for"), all.iter().map(Account::item)), window, cx)
            });
            let Some(account) = picked(shown).await?.as_u64().and_then(|index| all.get(index as usize)) else { return Ok(Value::Null) };
            (account.provider.clone(), account.label.clone())
        }
    };
    let (extensions, list) = update(workbench, cx, |workbench, window, cx| {
        let usages = workbench.stored_list(&usage_key(&provider, &account));
        let last_used = |id: &Value| usages.iter().find(|usage| usage["extensionId"] == *id).and_then(|usage| usage["lastUsed"].as_i64());
        // Those that are gone are not in the list.
        let known = workbench.allowed_extensions(&super::access_key(&provider, &account));
        let mut extensions: Vec<(String, String, bool, Option<i64>)> = known
            .iter()
            .filter_map(|entry| {
                let id = entry["id"].as_str()?;
                let name = extension_label(&workbench.running_extension(id)?.description).to_owned();
                Some((id.to_owned(), name, access::is_allowed(entry), last_used(&entry["id"])))
            })
            .collect();
        extensions.sort_by_key(|(.., used)| std::cmp::Reverse(used.unwrap_or_default()));
        if extensions.is_empty() {
            return (extensions, None);
        }
        let items = extensions.iter().map(|(_, name, allowed, used)| Item {
            label: name.clone(),
            description: Some(match used {
                Some(used) => text_with(TRUSTED, "accountLastUsedDate", "Last used this account {0}", &[&from_now_ago(*used, now())]),
                None => text(TRUSTED, "notUsed", "Has not used this account"),
            }),
            picked: *allowed,
            ..Item::default()
        });
        let mut input = pick_list(text(TRUSTED, "manageExtensions", "Choose which extensions can access this account"), items);
        input.title = Some(text(TRUSTED, "manageTrustedExtensions", "Manage Trusted Extensions"));
        input.can_select_many = true;
        let shown = workbench.choose(input, window, cx);
        (extensions, Some(shown))
    })?;
    let Some(list) = list else {
        return inform(workbench, text(TRUSTED, "noTrustedExtensions", "This account has not been used by any extensions."), cx).await;
    };
    if let Value::Array(checked) = picked(Ok(list)).await? {
        update(workbench, cx, |workbench, _, _| {
            let chosen: Vec<(&str, &str, bool)> = extensions.iter().enumerate().map(|(index, (id, name, ..))| (id.as_str(), name.as_str(), checked.contains(&json!(index)))).collect();
            workbench.set_account_access(&provider, &account, &chosen);
        })?;
    }
    Ok(Value::Null)
}

/// `SignOutOfAccountAction`.
async fn sign_out(workbench: &WeakEntity<Workbench>, provider: &str, account: &str, cx: &mut Window_) -> Answer {
    let all = sessions(workbench, provider, &Value::Null, json!({}), cx).await?;
    let usages = update(workbench, cx, |workbench, _, _| workbench.stored_list(&usage_key(provider, account)))?;
    let names: Vec<&str> = usages.iter().filter_map(|usage| usage["extensionName"].as_str()).collect();
    let message = if names.is_empty() {
        text_with(SIGNING_OUT, "signOutMessageSimple", "Sign out of '{0}'?", &[account])
    } else {
        text_with(SIGNING_OUT, "signOutMessage", "The account '{0}' has been used by: \n\n{1}\n\n Sign out from these extensions?", &[account, &names.join("\n")])
    };
    if choose_button(workbench, PromptLevel::Info, &message, None, &[&text(SIGNING_OUT, "signOut", "&&Sign Out")], cx).await? != Some(0) {
        return Ok(Value::Null);
    }
    for session in all.iter().filter(|session| super::account_label(session) == account) {
        super::ask_host(workbench, "$removeSession", vec![json!(provider), session["id"].clone()], cx).await?;
    }
    update(workbench, cx, |workbench, _, _| {
        let mut storage = workbench.application_storage.lock().unwrap();
        for key in [usage_key(provider, account), super::access_key(provider, account)] {
            storage.delete(&key);
        }
        drop(storage);
        workbench.host.send(super::HOST, "$onDidChangeAuthenticationSessions", vec![json!(provider), json!(account)]);
    })?;
    Ok(Value::Null)
}

/// `ManageAccountPreferencesForExtensionAction`.
async fn manage_preferences(workbench: &WeakEntity<Workbench>, extension: Option<String>, provider_id: Option<String>, cx: &mut Window_) -> Answer {
    let all = all_accounts(workbench, cx).await?;
    // Each extension, and the providers with an account that it has been allowed.
    let used: Vec<(String, String, Vec<(String, String)>)> = update(workbench, cx, |workbench, _, _| {
        let allowed = |id: &str| {
            let mut providers: Vec<(String, String)> = Vec::new();
            for account in &all {
                if workbench.account_access(&account.provider, &account.label, id) == Some(true) && !providers.iter().any(|(known, _)| *known == account.provider) {
                    providers.push((account.provider.clone(), account.provider_label.clone()));
                }
            }
            providers
        };
        let ids = workbench.extensions.iter().map(|extension| (extension.id.to_lowercase(), extension_label(&extension.description).to_owned()));
        ids.map(|(id, name)| (id.clone(), name, allowed(&id))).collect()
    })?;
    let extension = match extension {
        Some(extension) => extension.to_lowercase(),
        None => {
            let mut offered: Vec<&(String, String, Vec<(String, String)>)> = used.iter().filter(|(.., providers)| !providers.is_empty()).collect();
            offered.sort_by_key(|(_, name, _)| name.to_lowercase());
            let shown = update(workbench, cx, |workbench, window, cx| {
                let items = offered.iter().map(|(_, name, _)| Item { label: name.clone(), ..Item::default() });
                let mut input = pick_list(text(PREFERENCES, "selectExtension", "Select an extension to manage account preferences for"), items);
                input.title = Some(text(PREFERENCES, "pickAProviderTitle", "Manage Extension Account Preferences"));
                workbench.choose(input, window, cx)
            });
            let Some((id, ..)) = picked(shown).await?.as_u64().and_then(|index| offered.get(index as usize)) else { return Ok(Value::Null) };
            id.clone()
        }
    };
    let Some((_, name, providers)) = used.into_iter().find(|(id, ..)| *id == extension) else {
        return Err(error_value(&format!("No extension with id {extension}")));
    };
    let provider_id = match (provider_id, providers.as_slice()) {
        (Some(provider), _) => provider,
        (None, []) => return inform(workbench, text(PREFERENCES, "noAccountUsage", "This extension has not used any accounts yet."), cx).await,
        (None, [(only, _)]) => only.clone(),
        (None, _) => {
            let shown = update(workbench, cx, |workbench, window, cx| {
                let items = providers.iter().map(|(_, label)| Item { label: label.clone(), ..Item::default() });
                let mut input = pick_list(text(PREFERENCES, "selectProvider", "Select an authentication provider to manage account preferences for"), items);
                input.title = Some(text(PREFERENCES, "pickAProviderTitle", "Manage Extension Account Preferences"));
                workbench.choose(input, window, cx)
            });
            let Some((id, _)) = picked(shown).await?.as_u64().and_then(|index| providers.get(index as usize)) else { return Ok(Value::Null) };
            id.clone()
        }
    };
    let provider = provider(workbench, &provider_id, cx).await?;
    let accounts: Vec<&Account> = all.iter().filter(|account| account.provider == provider.id).collect();
    let (scopes, shown) = update(workbench, cx, |workbench, window, cx| {
        // `lastUsedScopes`, which a new account is asked for.
        let usages = accounts.iter().flat_map(|account| workbench.stored_list(&usage_key(&provider.id, &account.label))).filter(|usage| usage["extensionId"] == extension);
        let scopes = usages.max_by_key(|usage| usage["lastUsed"].as_i64()).map(|usage| usage["scopes"].clone()).filter(|scopes| provider.has_many_accounts && scopes.is_array());
        let current = workbench.account_preference(&extension, &provider.id);
        let mut items: Vec<Item> = accounts
            .iter()
            .map(|account| {
                let is_current = current.as_deref() == Some(&account.label);
                Item { label: account.label.clone(), description: is_current.then(|| text(PREFERENCES, "currentAccount", "Current account")), picked: is_current, ..Item::default() }
            })
            .collect();
        if scopes.is_some() {
            items.push(Item { label: text(PREFERENCES, "use new account", "Use a new account..."), ..Item::default() });
        }
        if items.is_empty() {
            items.push(Item { label: text(PREFERENCES, "noAccounts", "No accounts are currently used by this extension."), ..Item::default() });
        }
        let mut input = pick_list(text_with(PREFERENCES, "placeholder v2", "Manage '{0}' account preferences for {1}...", &[&name, &provider.label]), items);
        input.title = Some(text_with(PREFERENCES, "title", "'{0}' Account Preferences For This Workspace", &[&name]));
        input.sort_by_label = false;
        (scopes, workbench.choose(input, window, cx))
    })?;
    let Some(index) = picked(Ok(shown)).await?.as_u64().map(|index| index as usize) else { return Ok(Value::Null) };
    let account = match (accounts.get(index), scopes) {
        (Some(account), _) => account.label.clone(),
        (None, Some(scopes)) => {
            let request = Request { provider: provider.id.clone(), extension: extension.clone(), extension_name: name, scopes, options: json!({}) };
            super::account_label(&create_session(workbench, &request, None, cx).await?).to_owned()
        }
        (None, None) => return Ok(Value::Null),
    };
    update(workbench, cx, |workbench, _, _| {
        if workbench.account_preference(&extension, &provider.id).as_deref() != Some(&account) {
            workbench.set_account_preference(&extension, &provider.id, Some(&account));
        }
    })?;
    Ok(Value::Null)
}
