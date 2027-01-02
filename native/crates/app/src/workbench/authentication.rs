//! Sign-in for extensions, the window's side of `vscode.authentication`: workbench/api/browser/mainThreadAuthentication.ts
//! and the services below it (workbench/services/authentication/browser: authenticationService.ts,
//! authenticationAccessService.ts, authenticationUsageService.ts, authenticationExtensionsService.ts).
//!
//! An extension is the provider of an account and keeps its tokens: vscode.github-authentication does for GitHub. This side asks the
//! user which extension may use which account, and remembers the answers under upstream's keys, so those given in KnoxCoder 2.x count.
//!
//! An extension may also ask without interrupting the user. Upstream counts these requests on its Accounts icon. KnoxCoder 2.x had no such
//! icon and so lost them; here [`MANAGE_ACCOUNTS`] lists them first.

use std::time::Duration;

use exthost::rpc::undefined;
use exthost::session::ForwardedRequest;
use futures::FutureExt;
use futures::channel::oneshot;
use gpui::{AsyncWindowContext, Context, PromptLevel, WeakEntity, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::language_models::{access, extension_label};
use super::opener::{OpenOptions, Target};
use crate::commands::{Outcome, error_value};
use crate::dialog::{InTests, show_message_box};
use crate::nls::{localize_args, localize_key};
use config::uri::Uri;

mod manage;
#[cfg(test)]
mod tests;

pub use manage::palette_commands;

const HOST: &str = "ExtHostAuthentication";
/// `tryActivateProvider`: how long an extension has to register its provider once it is active.
const REGISTRATION_TIME: Duration = Duration::from_secs(5);

type Window_ = AsyncWindowContext;
type Answer<T = Value> = Result<T, Value>;

/// `IAuthenticationProvider`, which lives in the extension host.
#[derive(Clone, PartialEq, Debug)]
struct Provider {
    id: String,
    label: String,
    has_many_accounts: bool,
    /// `authorizationServers`, each a URI or a glob.
    servers: Vec<String>,
}

/// What an extension asks an account for.
#[derive(Clone, PartialEq, Debug)]
struct Request {
    provider: String,
    extension: String,
    extension_name: String,
    /// A list, or an `IAuthenticationWwwAuthenticateRequest`.
    scopes: Value,
    /// `IAuthenticationProviderSessionOptions`.
    options: Value,
}

/// A request that waits until the user looks for it.
#[derive(Clone, PartialEq, Debug)]
struct Waiting {
    request: Request,
    /// `possibleSessions` of a request for access; none of a request to sign in.
    sessions: Vec<Value>,
}

#[derive(Default)]
pub(crate) struct Authentication {
    providers: Vec<Provider>,
    /// Who waits for the provider with this id.
    expected: Vec<(String, oneshot::Sender<()>)>,
    waiting: Vec<Waiting>,
}

impl Authentication {
    fn provider(&self, id: &str) -> Option<&Provider> {
        self.providers.iter().find(|provider| provider.id == id)
    }

    fn register(&mut self, details: &Value) {
        let text = |key: &str| details[key].as_str().unwrap_or_default().to_owned();
        let servers = details["supportedAuthorizationServers"].as_array().into_iter().flatten().filter_map(server_text).collect();
        let provider = Provider { id: text("id"), label: text("label"), has_many_accounts: details["supportsMultipleAccounts"] == true, servers };
        self.providers.retain(|known| known.id != provider.id);
        let (arrived, expected) = std::mem::take(&mut self.expected).into_iter().partition(|(id, _)| *id == provider.id);
        self.expected = expected;
        self.providers.push(provider);
        for (_, sender) in arrived {
            let _ = sender.send(());
        }
    }

    fn unregister(&mut self, id: &str) {
        self.providers.retain(|provider| provider.id != id);
        self.waiting.retain(|waiting| waiting.request.provider != id);
    }

    /// `updateNewSessionRequests` and `updateAccessRequests`.
    fn sessions_changed(&mut self, provider: &str, event: &Value) {
        let of = |kind: &str| event[kind].as_array().cloned().unwrap_or_default();
        let (added, removed) = (of("added"), of("removed"));
        self.waiting.retain_mut(|waiting| {
            if waiting.request.provider != provider {
                return true;
            }
            if waiting.sessions.is_empty() {
                return !added.iter().any(|session| same_scopes(&session["scopes"], &waiting.request.scopes));
            }
            waiting.sessions.retain(|session| !removed.iter().any(|gone| gone["id"] == session["id"]));
            !waiting.sessions.is_empty()
        });
    }

    fn wait(&mut self, waiting: Waiting) {
        let is_known = |known: &Waiting| known.request == waiting.request && known.sessions.is_empty() == waiting.sessions.is_empty();
        if !self.waiting.iter().any(is_known) {
            self.waiting.push(waiting);
        }
    }

    /// The host that registered the providers is gone.
    pub(super) fn stop(&mut self) {
        *self = Self::default();
    }
}

/// `scopesMatch`, whatever the order.
fn same_scopes(one: &Value, other: &Value) -> bool {
    let sorted = |scopes: &Value| {
        let mut scopes: Vec<String> = scopes.as_array()?.iter().filter_map(|scope| scope.as_str().map(str::to_owned)).collect();
        scopes.sort();
        Some(scopes)
    };
    sorted(one).is_some_and(|one| sorted(other) == Some(one))
}

/// A `UriComponents` among the options, which may not be there.
fn uri_of(value: &Value) -> Option<Uri> {
    value["scheme"].as_str().and_then(|_| Uri::from_json(value).ok())
}

/// `URI.toString(true)`.
fn server_text(server: &Value) -> Option<String> {
    uri_of(server).map(|uri| uri.to_string(true))
}

fn canceled() -> Value {
    json!({ "$isError": true, "name": "Canceled", "message": "Canceled", "stack": "Canceled: Canceled" })
}

fn is_canceled(error: &Value) -> bool {
    error["name"] == "Canceled"
}

fn account_label(session: &Value) -> &str {
    session["account"]["label"].as_str().unwrap_or_default()
}

fn not_registered(provider: &str) -> Value {
    error_value(&format!("No authentication provider '{provider}' is currently registered."))
}

/// A button, or an object with the texts of its question.
fn wants(options: &Value, option: &str) -> bool {
    options[option] == true || options[option].is_object()
}

/// The keys under which an account's lists are in application storage.
fn access_key(provider: &str, account: &str) -> String {
    format!("{provider}-{account}")
}

fn usage_key(provider: &str, account: &str) -> String {
    format!("{provider}-{account}-usages")
}

/// An outcome that a task finds out while the window may ask the user.
fn answer_in(window: &mut Window, cx: &mut Context<Workbench>, work: impl AsyncFnOnce(WeakEntity<Workbench>, &mut Window_) -> Answer + 'static) -> Outcome {
    let (sender, receiver) = oneshot::channel();
    cx.spawn_in(window, async move |workbench, cx| {
        // The host may be gone.
        let _ = sender.send(work(workbench, cx).await);
    })
    .detach();
    Outcome::Pending(receiver)
}

fn update<T>(workbench: &WeakEntity<Workbench>, cx: &mut Window_, change: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>) -> T) -> Answer<T> {
    workbench.update_in(cx, change).map_err(|_| canceled())
}

impl Workbench {
    pub(crate) fn handle_authentication_request(&mut self, request: ForwardedRequest, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let args = request.args;
        let text = |index: usize| args.get(index).and_then(Value::as_str).unwrap_or_default().to_owned();
        let provider = text(0);
        // The owners of language models are providers that sign nobody in.
        if provider.starts_with(access::PREFIX) {
            return match request.method.as_str() {
                "$getSession" => self.language_model_session(&args, window, cx),
                "$getAccounts" => Outcome::Ready(Ok(json!([]))),
                _ => Outcome::done(),
            };
        }
        match request.method.as_str() {
            "$registerAuthenticationProvider" => {
                self.authentication.register(args.first().unwrap_or(&Value::Null));
                Outcome::done()
            }
            "$unregisterAuthenticationProvider" => {
                self.authentication.unregister(&provider);
                Outcome::done()
            }
            "$ensureProvider" if self.authentication.provider(&provider).is_some() => Outcome::done(),
            "$ensureProvider" => Outcome::Pending(self.activate_provider(&provider)),
            "$sendDidChangeSessions" => {
                if let Some(label) = self.authentication.provider(&provider).map(|provider| provider.label.clone()) {
                    self.authentication.sessions_changed(&provider, args.get(1).unwrap_or(&Value::Null));
                    self.host.send(HOST, "$onDidChangeAuthenticationSessions", vec![json!(provider), json!(label)]);
                }
                Outcome::done()
            }
            "$getSession" => self.authentication_session(&args, window, cx),
            "$getAccounts" => answer_in(window, cx, async move |workbench, cx| accounts(&workbench, &provider, cx).await.map(Value::Array)),
            "$removeSession" if self.authentication.provider(&provider).is_none() => Outcome::Ready(Err(not_registered(&provider))),
            "$removeSession" => Outcome::Pending(self.host.call(HOST, "$removeSession", vec![json!(provider), json!(text(1))])),
            // The rest serves the sign-in of MCP servers, which the editor does not have.
            _ => Outcome::done(),
        }
    }

    /// `ActivationKind.Immediate`: an extension that asks for an account while it starts would wait for itself otherwise.
    fn activate_provider(&self, provider: &str) -> oneshot::Receiver<Answer> {
        self.host.call("ExtHostExtensionService", "$activateByEvent", vec![json!(format!("onAuthenticationRequest:{provider}")), json!(1)])
    }

    /// `$getSession`, and `prepareSessionRequest` in front of it.
    fn authentication_session(&mut self, args: &[Value], window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let text = |index: usize| args.get(index).and_then(Value::as_str).unwrap_or_default();
        let options = args.get(4).cloned().unwrap_or_default();
        for (one, other) in [("forceNewSession", "createIfNone"), ("forceNewSession", "silent"), ("createIfNone", "silent")] {
            if wants(&options, one) && wants(&options, other) {
                return Outcome::error(format!("Invalid combination of options. Please remove one of the following: {one}, {other}"));
            }
        }
        // The name of the extension that runs: the caller could give another.
        let Some(extension_name) = self.running_extension(text(2)).map(|extension| extension_label(&extension.description).to_owned()) else { return Outcome::done() };
        // What only the workbench may set does not get through.
        let is_own = |name: &str| ["clearSessionPreference", "createIfNone", "forceNewSession", "silent"].contains(&name) || name.starts_with("_workbench");
        let kept = options.as_object().into_iter().flatten().filter(|(name, value)| !is_own(name) && !value.is_null()).map(|(name, value)| (name.clone(), value.clone())).collect();
        let request = Request { provider: text(0).to_owned(), extension: text(2).to_lowercase(), extension_name, scopes: args.get(1).cloned().unwrap_or_default(), options: Value::Object(kept) };
        answer_in(window, cx, async move |workbench, cx| {
            let Some(session) = session(&workbench, &request, &options, cx).await? else { return Ok(undefined()) };
            update(&workbench, cx, |workbench, _, _| workbench.add_account_usage(&request, &session))?;
            Ok(session)
        })
    }

    /// `readAllowedExtensions`: `AllowedExtension`s.
    pub(super) fn allowed_extensions(&self, key: &str) -> Vec<Value> {
        self.stored_list(key)
    }

    fn stored_list(&self, key: &str) -> Vec<Value> {
        let mut storage = self.application_storage.lock().unwrap();
        storage.refresh();
        storage.get(key).and_then(|list| serde_json::from_str(list).ok()).unwrap_or_default()
    }

    /// `isAccessAllowed`; `None` when the user was never asked.
    fn account_access(&self, provider: &str, account: &str, extension: &str) -> Option<bool> {
        self.allowed_extensions(&access_key(provider, account)).iter().find(|entry| entry["id"] == extension).map(access::is_allowed)
    }

    fn allows(&self, request: &Request, session: &Value) -> bool {
        self.account_access(&request.provider, account_label(session), &request.extension) == Some(true)
    }

    /// `updateAllowedExtensions`: `(id, name, allowed)` of each extension.
    fn set_account_access(&mut self, provider: &str, account: &str, extensions: &[(&str, &str, bool)]) {
        let key = access_key(provider, account);
        let mut list = self.allowed_extensions(&key);
        for (id, name, allowed) in extensions {
            match list.iter_mut().find(|entry| entry["id"] == *id) {
                Some(entry) => (entry["allowed"], entry["name"]) = (json!(allowed), json!(name)),
                None => list.push(json!({ "id": id, "name": name, "allowed": allowed })),
            }
        }
        self.application_storage.lock().unwrap().set(&key, json!(list).to_string());
        self.host.send(HOST, "$onDidChangeAuthenticationSessions", vec![json!(provider), json!(account)]);
    }

    /// `getAccountPreference`: the account that the extension uses, in this workspace or in all.
    fn account_preference(&self, extension: &str, provider: &str) -> Option<String> {
        let key = format!("{extension}-{provider}");
        let own = self.workspace_storage.lock().unwrap().get(&key).map(str::to_owned);
        own.or_else(|| self.application_storage.lock().unwrap().get(&key).map(str::to_owned))
    }

    /// `updateAccountPreference`; `None` is `removeAccountPreference`.
    fn set_account_preference(&mut self, extension: &str, provider: &str, account: Option<&str>) {
        let key = format!("{extension}-{provider}");
        for storage in [&self.workspace_storage, &self.application_storage] {
            let mut storage = storage.lock().unwrap();
            match account {
                Some(account) => storage.set(&key, account.to_owned()),
                None => storage.delete(&key),
            }
        }
        if let (Some(_), Some(provider)) = (account, self.authentication.provider(provider)) {
            self.host.send(HOST, "$onDidChangeAuthenticationSessions", vec![json!(provider.id), json!(provider.label), json!([extension])]);
        }
    }

    /// The user has given `request` this session.
    fn give_session(&mut self, request: &Request, session: &Value) {
        let account = account_label(session).to_owned();
        self.set_account_access(&request.provider, &account, &[(&request.extension, &request.extension_name, true)]);
        self.authentication.sessions_changed(&request.provider, &json!({ "added": [session] }));
        // `removeAllowedAccessRequests`.
        self.authentication.waiting.retain(|waiting| {
            let is_answered = waiting.request.extension == request.extension && waiting.sessions.iter().any(|session| account_label(session) == account);
            waiting.request.provider != request.provider || !is_answered
        });
        self.set_account_preference(&request.extension, &request.provider, Some(&account));
    }

    /// `addAccountUsage`.
    fn add_account_usage(&mut self, request: &Request, session: &Value) {
        let key = usage_key(&request.provider, account_label(session));
        let mut usages = self.stored_list(&key);
        usages.retain(|usage| usage["extensionId"] != request.extension);
        usages.push(json!({ "extensionId": request.extension, "extensionName": request.extension_name, "scopes": session["scopes"], "lastUsed": now() }));
        self.application_storage.lock().unwrap().set(&key, json!(usages).to_string());
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |time| time.as_millis() as i64)
}

/// A method of the provider's extension.
async fn ask_host(workbench: &WeakEntity<Workbench>, method: &'static str, args: Vec<Value>, cx: &mut Window_) -> Answer {
    update(workbench, cx, |workbench, _, _| workbench.host.call(HOST, method, args))?.await.unwrap_or_else(|_| Err(canceled()))
}

/// The registered provider, for which its extension starts when it has to: `tryActivateProvider`.
async fn provider(workbench: &WeakEntity<Workbench>, id: &str, cx: &mut Window_) -> Answer<Provider> {
    let registered = |workbench: &mut Workbench| workbench.authentication.provider(id).cloned();
    let (activation, arrival) = match update(workbench, cx, |workbench, _, _| {
        registered(workbench).ok_or_else(|| {
            let (sender, arrival) = oneshot::channel();
            workbench.authentication.expected.push((id.to_owned(), sender));
            (workbench.activate_provider(id), arrival)
        })
    })? {
        Ok(provider) => return Ok(provider),
        Err(waits) => waits,
    };
    let mut arrival = arrival.fuse();
    futures::select_biased! {
        _ = arrival => {}
        activated = activation.fuse() => {
            if let Ok(Err(error)) = activated {
                return Err(error);
            }
            let time = cx.background_executor().timer(REGISTRATION_TIME);
            futures::select_biased! {
                _ = arrival => {}
                _ = time.fuse() => return Err(error_value(&format!("Timed out waiting for authentication provider '{id}' to register."))),
            }
        }
    }
    update(workbench, cx, |workbench, _, _| registered(workbench))?.ok_or_else(|| not_registered(id))
}

/// `getSessions` of authenticationService.ts.
async fn sessions(workbench: &WeakEntity<Workbench>, id: &str, scopes: &Value, options: Value, cx: &mut Window_) -> Answer<Vec<Value>> {
    let provider = provider(workbench, id, cx).await?;
    if let Some(server) = server_text(&options["authorizationServer"]) {
        let matches = |known: &String| known.eq_ignore_ascii_case(&server) || files::glob::match_pattern(&known.to_lowercase(), &server.to_lowercase(), Default::default());
        if !provider.servers.iter().any(matches) {
            return Err(error_value(&format!("The authentication provider '{id}' does not support the authorization server '{server}'.")));
        }
    }
    if scopes.is_object() {
        return Err(error_value(&format!("The authentication provider '{id}' does not support getting sessions from challenges.")));
    }
    let scopes = if scopes.is_null() { undefined() } else { scopes.clone() };
    match ask_host(workbench, "$getSessions", vec![json!(id), scopes, options], cx).await? {
        Value::Array(sessions) => Ok(sessions),
        _ => Ok(Vec::new()),
    }
}

/// `getAccounts`: one of each name.
async fn accounts(workbench: &WeakEntity<Workbench>, provider: &str, cx: &mut Window_) -> Answer<Vec<Value>> {
    let mut accounts: Vec<Value> = Vec::new();
    for session in sessions(workbench, provider, &Value::Null, json!({}), cx).await? {
        if !accounts.iter().any(|account| account["label"] == session["account"]["label"]) {
            accounts.push(session["account"].clone());
        }
    }
    Ok(accounts)
}

async fn create_session(workbench: &WeakEntity<Workbench>, request: &Request, account: Option<&Value>, cx: &mut Window_) -> Answer {
    provider(workbench, &request.provider, cx).await?;
    let mut options = request.options.clone();
    options["activateImmediate"] = json!(true);
    if let Some(account) = account {
        options["account"] = account.clone();
    }
    ask_host(workbench, "$createSession", vec![json!(request.provider), request.scopes.clone(), options], cx).await
}

/// `doGetSession`.
async fn session(workbench: &WeakEntity<Workbench>, request: &Request, options: &Value, cx: &mut Window_) -> Answer<Option<Value>> {
    let (creates, forces) = (wants(options, "createIfNone"), wants(options, "forceNewSession"));
    let mut asked = request.options.clone();
    asked["silent"] = json!(!creates && !forces);
    let sessions = sessions(workbench, &request.provider, &request.scopes, asked, cx).await?;
    let account = Some(&request.options["account"]).filter(|account| account.is_object());
    let (provider, preferred, allowed) = update(workbench, cx, |workbench, _, _| {
        let provider = workbench.authentication.provider(&request.provider).cloned().ok_or_else(|| not_registered(&request.provider))?;
        if options["clearSessionPreference"] == true {
            workbench.set_account_preference(&request.extension, &request.provider, None);
        }
        // An account that was passed in comes before the one the extension uses.
        let preferred = match account {
            Some(_) => sessions.first(),
            None => workbench.account_preference(&request.extension, &request.provider).and_then(|label| sessions.iter().find(|session| account_label(session) == label)),
        };
        let allowed: Vec<&Value> = sessions.iter().filter(|session| workbench.allows(request, session)).collect();
        Ok::<_, Value>((provider, preferred, allowed))
    })??;

    if !forces {
        if let Some(preferred) = preferred.filter(|preferred| allowed.contains(preferred)) {
            return Ok(Some(preferred.clone()));
        }
        if let Some(only) = sessions.first().filter(|only| !provider.has_many_accounts && allowed.contains(only)) {
            return Ok(Some(only.clone()));
        }
    }
    if creates || forces {
        let texts = if options["forceNewSession"].is_object() { &options["forceNewSession"] } else { &options["createIfNone"] };
        if !allows_login(workbench, &provider, &request.extension_name, forces && !sessions.is_empty(), texts, cx).await? {
            return Err(error_value("User did not consent to login."));
        }
        let session = match sessions.first() {
            Some(first) if !forces => {
                if provider.has_many_accounts && account.is_none() {
                    select_session(workbench, &provider, request, &sessions, cx).await?
                } else {
                    first.clone()
                }
            }
            _ => {
                let wanted = account.or(preferred.map(|session| &session["account"]));
                loop {
                    let session = create_session(workbench, request, wanted, cx).await?;
                    let Some(wanted) = wanted.and_then(|account| account["label"].as_str()).filter(|wanted| *wanted != account_label(&session)) else { break session };
                    if keeps_account(workbench, account_label(&session), wanted, cx).await? {
                        break session;
                    }
                }
            }
        };
        update(workbench, cx, |workbench, _, _| workbench.give_session(request, &session))?;
        return Ok(Some(session));
    }
    if let (None, [only]) = (preferred, allowed.as_slice()) {
        return Ok(Some((*only).clone()));
    }
    if options["silent"] != true {
        let waiting = Waiting { request: request.clone(), sessions };
        update(workbench, cx, |workbench, _, _| workbench.authentication.wait(waiting))?;
    }
    Ok(None)
}

/// A question with these buttons; `None` is Cancel, which comes last.
async fn choose_button(workbench: &WeakEntity<Workbench>, level: PromptLevel, message: &str, detail: Option<&str>, buttons: &[&str], cx: &mut Window_) -> Answer<Option<usize>> {
    let cancel = localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel");
    let all: Vec<&str> = buttons.iter().copied().chain([cancel.as_ref()]).collect();
    let answer = update(workbench, cx, |_, window, cx| show_message_box(window, InTests::Refuse, level, message, detail, &all, None, cx))?;
    Ok(answer.await.ok().map(|(button, _)| button).filter(|button| *button < buttons.len()))
}

fn text(key: &str, default: &'static str) -> String {
    localize_key(Some(&format!("vs/workbench/api/browser/mainThreadAuthentication#{key}")), default).into_owned()
}

fn text_with(key: &str, default: &'static str, args: &[&str]) -> String {
    localize_args(&format!("vs/workbench/api/browser/mainThreadAuthentication#{key}"), default, args)
}

/// `loginPrompt`.
async fn allows_login(workbench: &WeakEntity<Workbench>, provider: &Provider, extension: &str, again: bool, texts: &Value, cx: &mut Window_) -> Answer<bool> {
    let names = [extension, provider.label.as_str()];
    let message = if again {
        text_with("confirmRelogin", "The extension '{0}' wants you to sign in again using {1}.", &names)
    } else {
        text_with("confirmLogin", "The extension '{0}' wants to sign in using {1}.", &names)
    };
    let more = uri_of(&texts["learnMore"]);
    let (allow, learn) = (text("allow", "&&Allow"), text("learnMore", "Learn more"));
    let buttons: &[&str] = if more.is_some() { &[&allow, &learn] } else { &[&allow] };
    loop {
        match choose_button(workbench, PromptLevel::Info, &message, texts["detail"].as_str(), buttons, cx).await? {
            Some(0) => return Ok(true),
            Some(_) => {
                // The question comes back while the page opens.
                if let Some(more) = more.clone() {
                    update(workbench, cx, |workbench, window, cx| drop(workbench.open_link(Target::Uri(more), OpenOptions { open_external: true, ..OpenOptions::default() }, window, cx)))?;
                }
            }
            None => return Ok(false),
        }
    }
}

/// `continueWithIncorrectAccountPrompt`: whether the user stays with the account that is not the one asked for.
async fn keeps_account(workbench: &WeakEntity<Workbench>, chosen: &str, wanted: &str, cx: &mut Window_) -> Answer<bool> {
    let detail = text_with("incorrectAccountDetail", "The chosen account, {0}, does not match the requested account, {1}.", &[chosen, wanted]);
    let (keep, login) = (text_with("keep", "Keep {0}", &[chosen]), text_with("loginWith", "Login with {0}", &[wanted]));
    let picked = choose_button(workbench, PromptLevel::Warning, &text("incorrectAccount", "Incorrect account detected"), Some(&detail), &[&keep, &login], cx).await?;
    picked.map(|button| button == 0).ok_or_else(canceled)
}

/// `selectSession` of authenticationExtensionsService.ts.
async fn select_session(workbench: &WeakEntity<Workbench>, provider: &Provider, request: &Request, sessions: &[Value], cx: &mut Window_) -> Answer {
    let all = accounts(workbench, &provider.id, cx).await?;
    let mut offered: Vec<&Value> = Vec::new();
    for session in sessions {
        if !offered.iter().any(|known| account_label(known) == account_label(session)) {
            offered.push(session);
        }
    }
    let others: Vec<&Value> = all.iter().filter(|account| !offered.iter().any(|session| session["account"]["label"] == account["label"])).collect();
    let picked = update(workbench, cx, |workbench, window, cx| {
        let accounts = offered.iter().map(|session| account_label(session)).chain(others.iter().filter_map(|account| account["label"].as_str()));
        workbench.pick_account(&request.extension_name, &provider.label, accounts, window, cx)
    })?;
    let Some(picked) = picked.await.ok().and_then(Result::ok).and_then(|picked| picked.as_u64()) else { return Err(canceled()) };
    match offered.get(picked as usize) {
        Some(session) => Ok((*session).clone()),
        None => create_session(workbench, request, others.get(picked as usize - offered.len()).copied(), cx).await,
    }
}
