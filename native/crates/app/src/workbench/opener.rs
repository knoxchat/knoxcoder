//! The workbench's opener service: openerService.ts `open` with the link validator of trustedDomainsValidator.ts,
//! the folder opener of opener.contribution.ts, the app url opener of urlService.ts and the extension openers of
//! externalUriOpenerService.ts and mainThreadUriOpeners.ts.

use std::path::PathBuf;

use futures::channel::oneshot;
use gpui::{AsyncWindowContext, ClipboardItem, Context, PromptLevel, WeakEntity, Window};
use serde_json::{Value, json};

use super::Workbench;
use crate::commands::{Outcome, error_value};
use crate::dialog;
use crate::notifications::Severity;
use crate::quick_input::{Entry, Item, Kind, QuickInput};
use crate::trusted_domains::{self, is_url_domain_trusted, test_url_matches_glob};
use crate::uri::{Uri, encode_uri, percent_decode};

/// opener.ts `defaultExternalUriOpenerId`.
pub const DEFAULT_OPENER_ID: &str = "default";
/// externalUriOpener/common/configuration.ts `externalUriOpenersSettingId`.
const OPENERS_SETTING: &str = "workbench.externalUriOpeners";
/// `ViewColumn.Beside` (`SIDE_GROUP`).
const SIDE_GROUP: i64 = -2;

/// What `open` gets: a string keeps its exact text for the browser and the prompt, a uri is written out.
pub enum Target {
    Text(String),
    Uri(Uri),
}

impl Target {
    fn uri(&self) -> Result<Uri, String> {
        match self {
            Target::Text(text) => Uri::parse(text),
            Target::Uri(uri) => Ok(uri.clone()),
        }
    }

    /// `_resolveExternalUriOpenTarget` without resolvers: the port has no tunnels, and the workspace resolver of
    /// window.ts skips `openExternal` and the web links that reach it.
    fn href(&self) -> String {
        match self {
            Target::Text(text) => text.clone(),
            Target::Uri(uri) => encode_uri(&uri.to_string(true)),
        }
    }
}

/// opener.ts `OpenOptions`, the fields the port's callers set.
#[derive(Clone, Default)]
pub struct OpenOptions {
    pub open_external: bool,
    pub allow_commands: bool,
    /// A link in workspace content (an editor's links, a webview): command links need workspace trust, web links
    /// skip the trusted domains prompt in a trusted workspace.
    pub from_workspace: bool,
    pub contributed_openers: ContributedOpeners,
    /// `openToSide`: an editor opens beside the active group, an extension opener gets `ViewColumn.Beside`.
    pub open_to_side: bool,
    /// `openInModal` (1.151.0, #352736): an editor opens in the modal part (`MODAL_GROUP`), as does an extension
    /// opener's target.
    pub open_in_modal: bool,
}

/// `allowContributedOpeners`: `true`, or the id of the opener to use.
#[derive(Clone, Default, PartialEq)]
pub enum ContributedOpeners {
    #[default]
    No,
    Any,
    Preferred(String),
}

impl ContributedOpeners {
    pub fn from_json(value: &Value) -> ContributedOpeners {
        match value {
            Value::Bool(true) => ContributedOpeners::Any,
            Value::String(id) => ContributedOpeners::Preferred(id.clone()),
            _ => ContributedOpeners::No,
        }
    }
}

/// An opener an extension registered with `registerExternalUriOpener`.
#[derive(Clone)]
pub struct UriOpener {
    pub id: String,
    pub schemes: Vec<String>,
    pub label: String,
}

impl Workbench {
    /// openerService.ts `open`: answers whether an opener took the target.
    pub(crate) fn open_link(&mut self, target: Target, options: OpenOptions, window: &mut Window, cx: &mut Context<Self>) -> oneshot::Receiver<Result<Value, Value>> {
        let (sender, receiver) = oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let opened = open(&workbench, target, options, cx).await;
            let _ = sender.send(Ok(json!(opened)));
        })
        .detach();
        receiver
    }

    /// trustedDomainService.ts `trustedDomains`: the user's list, without those of the product.
    pub(super) fn trusted_domains(&self) -> Vec<String> {
        let mut storage = self.application_storage.lock().unwrap();
        storage.refresh();
        storage.get(trusted_domains::STORAGE_KEY).and_then(|domains| serde_json::from_str(domains).ok()).unwrap_or_default()
    }

    /// mainThreadWindow.ts `$openUri`: the string the extension passed when parsing it gives the same uri.
    pub(crate) fn api_open_uri(&mut self, args: &[Value], window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        // A missing argument reaches upstream as undefined, not a crash, so read each one tolerantly (#816).
        const NULL: Value = Value::Null;
        let at = |index: usize| args.get(index).unwrap_or(&NULL);
        let uri = match Uri::from_json(at(0)) {
            Ok(uri) => uri,
            Err(error) => return Outcome::Ready(Err(error_value(&error))),
        };
        let target = match at(1).as_str() {
            Some(text) if Uri::parse(text).is_ok_and(|parsed| parsed.to_string(false) == uri.to_string(false)) => Target::Text(text.to_owned()),
            _ => Target::Uri(uri),
        };
        let contributed_openers = ContributedOpeners::from_json(&at(2)["allowContributedOpeners"]);
        let options = OpenOptions { open_external: true, contributed_openers, open_to_side: at(2)["openToSide"] == true, open_in_modal: at(2)["openInModal"] == true, ..OpenOptions::default() };
        Outcome::Pending(self.open_link(target, options, window, cx))
    }

    /// mainThreadWindow.ts: `hostService.onDidChangeFocus` reaches `ExtHostWindow.$onDidChangeWindowFocus`.
    pub fn watch_window_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The title bar, the shell and the activity bar draw the inactive look.
        cx.observe_window_activation(window, |workbench, window, cx| {
            workbench.host.send("ExtHostWindow", "$onDidChangeWindowFocus", vec![json!(window.is_window_active())]);
            if window.is_window_active() {
                workbench.system_wide_window_activated();
                workbench.window_activated(None, cx);
            } else {
                workbench.cancel_keybinding_repeat();
                // A window blur also hides the access keys of a dialog.
                workbench.dialog_modifiers_changed(gpui::Modifiers::default(), cx);
            }
            cx.notify();
        })
        .detach();
    }

    /// `$registerUriOpener`.
    pub(crate) fn register_uri_opener(&mut self, args: &[Value]) -> Outcome {
        const NULL: Value = Value::Null;
        let at = |index: usize| args.get(index).unwrap_or(&NULL);
        let id = at(0).as_str().unwrap_or_default().to_owned();
        if self.urls.openers.iter().any(|opener| opener.id == id) {
            return Outcome::Ready(Err(error_value(&format!("Opener with id '{id}' already registered"))));
        }
        let schemes = at(1).as_array().into_iter().flatten().filter_map(|scheme| scheme.as_str().map(str::to_owned)).collect();
        let label = at(3).as_str().unwrap_or_default().to_owned();
        self.urls.openers.push(UriOpener { id, schemes, label });
        Outcome::done()
    }
}

async fn open(workbench: &WeakEntity<Workbench>, target: Target, options: OpenOptions, cx: &mut AsyncWindowContext) -> bool {
    let Ok(uri) = target.uri() else { return false };
    if uri.scheme == "internal" {
        return false;
    }
    let external = options.open_external || matches!(uri.scheme.as_str(), "mailto" | "http" | "https" | "vsls");
    let contributed = external && options.contributed_openers != ContributedOpeners::No && options.contributed_openers != ContributedOpeners::Preferred(DEFAULT_OPENER_ID.into());
    let href = target.href();
    if contributed && open_with_contributed_openers(workbench, &href, &uri, &options, cx).await {
        return true;
    }
    if !validate(workbench, &target, &uri, &options, cx).await {
        return false;
    }
    if !options.open_external && open_folder_link(workbench, &uri, cx) {
        return true;
    }
    if uri.scheme == super::url_handler::URL_PROTOCOL {
        return super::url_handler::handle_url(workbench, uri, &href, cx).await;
    }
    if external {
        let _ = workbench.update(cx, |workbench, cx| workbench.open_default_external(&href, cx));
        return true;
    }
    if uri.scheme == "command" {
        let _ = workbench.update_in(cx, |workbench, window, cx| run_command_link(workbench, &uri, options.allow_commands, window, cx));
        return true;
    }
    open_in_editor(workbench, uri, options.open_to_side, options.open_in_modal, cx).await
}

impl Workbench {
    /// window.ts `setDefaultExternalOpener`: `nativeHostService.openExternal` with `workbench.externalBrowser`.
    fn open_default_external(&mut self, href: &str, cx: &mut Context<Self>) {
        let browser = self.setting("workbench.externalBrowser");
        let browser = browser.as_str().unwrap_or_default();
        if browser.is_empty() || !matches!(href.split(':').next(), Some("http" | "https")) {
            cx.open_url(href);
            return;
        }
        // The `open` package runs `open -a <app> <url>` on macOS; a path that does not exist falls back to the shell.
        if (browser.contains('/') && !std::path::Path::new(browser).exists()) || std::process::Command::new("open").args(["-a", browser, href]).status().map_or(true, |status| !status.success()) {
            eprintln!("[opener] cannot open {href} in {browser}");
            cx.open_url(href);
        }
    }
}

/// opener.contribution.ts `WorkbenchOpenerContribution`: a link to a folder of the workspace reveals it in the Explorer.
fn open_folder_link(workbench: &WeakEntity<Workbench>, uri: &Uri, cx: &mut AsyncWindowContext) -> bool {
    if uri.scheme != "file" {
        return false;
    }
    let path = PathBuf::from(uri.fs_path());
    workbench
        .update_in(cx, |workbench, window, cx| {
            let inside = workbench.workspace().is_some_and(|workspace| workspace.folders.iter().any(|folder| folder.holds_file(&path)));
            if !inside || !path.is_dir() {
                return false;
            }
            workbench.execute_command("workbench.view.explorer", Vec::new(), window, cx);
            workbench.select_explorer_item(&path, window, cx);
            true
        })
        .unwrap_or(false)
}

/// openerService.ts `CommandOpener`: without `allowCommands` a command link does nothing, and no other opener runs.
fn run_command_link(workbench: &mut Workbench, uri: &Uri, allow_commands: bool, window: &mut Window, cx: &mut Context<Workbench>) {
    if !allow_commands {
        return;
    }
    let args = serde_json::from_str::<Value>(&percent_decode(&uri.query)).or_else(|_| serde_json::from_str::<Value>(&uri.query));
    let args = match args {
        Ok(Value::Array(args)) => args,
        Ok(arg) => vec![arg],
        Err(_) => Vec::new(),
    };
    let outcome = workbench.execute_command(&uri.path, args, window, cx);
    super::keyboard::report_failure(outcome, cx);
}

/// openerService.ts `EditorOpener` with opener.ts `extractSelection`: `#L<line>,<column>-L<line>,<column>`.
async fn open_in_editor(workbench: &WeakEntity<Workbench>, uri: Uri, open_to_side: bool, open_in_modal: bool, cx: &mut AsyncWindowContext) -> bool {
    let (selection, uri) = extract_selection(uri);
    let mut options = json!({});
    if let Some(selection) = selection {
        options["selection"] = selection;
    }
    // openerService.ts `EditorOpener`: `codeEditorService.openCodeEditor(..., openToSide, openInModal)`, the modal first.
    if open_in_modal {
        options["position"] = json!(super::modal_editor_group::MODAL_GROUP_POSITION);
    } else if open_to_side {
        options["position"] = json!(SIDE_GROUP);
    }
    // codeEditorService.ts opens an untyped input. Wait for the selected editor, including a provider's resolve.
    let Ok(outcome) = workbench.update_in(cx, |workbench, window, cx| workbench.open_with_resolver(&uri.to_json(), None, options, window, cx)) else { return false };
    let result = match outcome {
        Outcome::Ready(result) => result,
        Outcome::Pending(answer) => answer.await.unwrap_or(Ok(Value::Null)),
    };
    if let Err(error) = result {
        let _ = workbench.update(cx, |workbench, cx| {
            workbench.notify_error(error["message"].as_str().unwrap_or("Unable to open the editor").to_owned());
            cx.notify();
        });
    }
    true
}

pub(super) fn extract_selection(uri: Uri) -> (Option<Value>, Uri) {
    let fragment = uri.fragment.strip_prefix('L').unwrap_or(&uri.fragment);
    let number = |text: &str| -> Option<(u64, usize)> {
        let digits = text.chars().take_while(char::is_ascii_digit).count();
        text[..digits].parse().ok().map(|number| (number, digits))
    };
    let Some((start_line, read)) = number(fragment) else { return (None, uri) };
    let mut rest = &fragment[read..];
    let mut start_column = 1;
    if let Some((column, read)) = rest.strip_prefix(',').and_then(number) {
        start_column = column;
        rest = &rest[1 + read..];
    }
    let mut end = (start_line, start_column);
    if let Some(range_end) = rest.strip_prefix('-') {
        let range_end = range_end.strip_prefix('L').unwrap_or(range_end);
        if let Some((line, read)) = number(range_end) {
            let column = range_end[read..].strip_prefix(',').and_then(number).map_or(1, |(column, _)| column);
            end = (line, column);
        }
    }
    // applyTextEditorOptions: a selection without an end is the caret at its start.
    let selection = json!({ "startLineNumber": start_line, "startColumn": start_column, "endLineNumber": end.0, "endColumn": end.1 });
    let mut uri = uri;
    uri.fragment.clear();
    (Some(selection), uri)
}

/// trustedDomainsValidator.ts `validateLink`: a command link from the workspace asks for workspace trust, a web link
/// outside the trusted domains asks first.
async fn validate(workbench: &WeakEntity<Workbench>, target: &Target, uri: &Uri, options: &OpenOptions, cx: &mut AsyncWindowContext) -> bool {
    if uri.scheme == "command" && options.allow_commands && options.from_workspace {
        let message = json!({ "message": crate::nls::localize_key(Some("vs/workbench/contrib/url/browser/trustedDomainsValidator#commandWorkspaceTrust"), "Running a command from a link requires trusting this workspace.") });
        let Ok(trust) = workbench.update_in(cx, |workbench, window, cx| workbench.request_workspace_trust(&message, window, cx)) else { return false };
        let answer = match trust {
            Outcome::Ready(answer) => answer,
            Outcome::Pending(answer) => answer.await.unwrap_or(Ok(Value::Null)),
        };
        return answer == Ok(json!(true));
    }
    if uri.scheme != "http" && uri.scheme != "https" {
        return true;
    }
    let Ok(skip_prompt) = workbench.update(cx, |workbench, _| options.from_workspace && workbench.workspace_trust.is_trusted() && workbench.setting("workbench.trustedDomains.promptInTrustedWorkspace") != json!(true)) else { return false };
    if skip_prompt {
        return true;
    }
    let Ok(trusted) = workbench.update(cx, |workbench, _| workbench.trusted_domains()) else { return false };
    if is_url_domain_trusted(uri, &trusted) || is_url_domain_trusted(uri, &trusted_domains::defaults().map(Into::into).collect::<Vec<_>>()) {
        return true;
    }
    let (detail, custom) = external_link_prompt(target, uri);
    let buttons = [
        crate::nls::localize_key(Some("vs/workbench/contrib/url/browser/trustedDomainsValidator#open"), "&&Open"),
        crate::nls::localize_key(Some("vs/workbench/contrib/url/browser/trustedDomainsValidator#copy"), "&&Copy"),
        crate::nls::localize_key(Some("vs/workbench/contrib/url/browser/trustedDomainsValidator#configureTrustedDomains"), "Configure &&Trusted Domains"),
        crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel"),
    ];
    let buttons = buttons.each_ref().map(|label| label.as_ref());
    let message = crate::nls::localize_args("vs/workbench/contrib/url/browser/trustedDomainsValidator#openExternalLinkAt", "Do you want {0} to open the external website?", &[crate::product::name_long()]);
    let Ok(answer) = workbench.update_in(cx, |_, window, cx| {
        // A detail longer than 1,000 characters uses the custom dialog: a native message box does not scroll.
        match custom {
            true => dialog::show_message_box_custom(window, crate::dialog::InTests::Refuse, PromptLevel::Info, &message, Some(&detail), &buttons, cx),
            false => dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Info, &message, Some(&detail), &buttons, None, cx),
        }
    }) else {
        return false;
    };
    match answer.await {
        Ok((0, _)) => true,
        Ok((1, _)) => {
            let text = match target {
                Target::Text(text) => text.clone(),
                Target::Uri(uri) => uri.to_string(true),
            };
            let _ = cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string(text)));
            false
        }
        Ok((2, _)) => {
            let domain = format!("{}://{}", uri.scheme, uri.authority);
            let picked = configure_trusted_domains(workbench, trusted, domain, uri, cx).await;
            picked.iter().any(|domain| domain == "*") || is_url_domain_trusted(uri, &picked)
        }
        _ => false,
    }
}

/// trustedDomainsValidator.ts: a native message box grows without scrolling, so a longer detail uses the custom dialog.
const MAX_NATIVE_DIALOG_DETAIL_LENGTH: usize = 1000;

/// The confirmation's detail and whether it uses the custom dialog (`custom: detail.length > 1000`).
/// A string link shows as typed; a `URI` shows `formattedLink`.
pub(super) fn external_link_prompt(target: &Target, uri: &Uri) -> (String, bool) {
    let detail = match target {
        Target::Text(text) => text.clone(),
        Target::Uri(_) => formatted_link(uri),
    };
    let custom = detail.encode_utf16().nth(MAX_NATIVE_DIALOG_DETAIL_LENGTH).is_some();
    (detail, custom)
}

/// The link as the prompt shows it: the query and fragment shortened to keep it near 60 characters.
pub(super) fn formatted_link(uri: &Uri) -> String {
    let mut link = format!("{}://{}{}", uri.scheme, uri.authority, uri.path);
    let query = if uri.query.is_empty() { String::new() } else { format!("?{}", uri.query) };
    let fragment = if uri.fragment.is_empty() { String::new() } else { format!("#{}", uri.fragment) };
    let tail: Vec<char> = format!("{query}{fragment}").chars().collect();
    let remaining = 60usize.saturating_sub(link.chars().count());
    let keep = remaining.max(5).min(tail.len());
    if keep == tail.len() {
        link.extend(tail);
    } else {
        link.push(tail[0]);
        link.push_str("...");
        link.extend(&tail[tail.len() - keep + 1..]);
    }
    link
}

/// trustedDomains.ts `configureOpenerTrustedDomainsHandler`: the trusted domains after the pick.
async fn configure_trusted_domains(workbench: &WeakEntity<Workbench>, trusted: Vec<String>, domain: String, resource: &Uri, cx: &mut AsyncWindowContext) -> Vec<String> {
    let authority = Uri::parse(&domain).map(|uri| uri.authority).unwrap_or_default();
    let segments: Vec<&str> = authority.split('.').collect();
    let domain_end = segments[segments.len().saturating_sub(2)..].join(".");
    let is_number = |text: &str| !text.is_empty() && text.chars().all(|char| char.is_ascii_digit());
    let is_ip = segments.len() == 4 && segments.iter().all(|segment| is_number(segment) || is_number(segment.split(':').next().unwrap_or_default()));
    let mut choices = vec![(crate::nls::localize_args("vs/workbench/contrib/url/browser/trustedDomains#trustedDomain.trustDomain", "Trust {0}", &[&domain]), Some(domain.clone()))];
    if !is_ip {
        choices.push((
            crate::nls::localize_args("vs/workbench/contrib/url/browser/trustedDomains#trustedDomain.trustSubDomain", "Trust {0} and all its subdomains", &[&domain_end]),
            Some(format!("*.{domain_end}")),
        ));
    } else if authority.contains(':') {
        let base = authority.split(':').next().unwrap_or_default();
        choices.push((crate::nls::localize_args("vs/workbench/contrib/url/browser/trustedDomains#trustedDomain.trustAllPorts", "Trust {0} on all ports", &[base]), Some(format!("{base}:*"))));
    }
    choices.push((
        crate::nls::localize_key(Some("vs/workbench/contrib/url/browser/trustedDomains#trustedDomain.trustAllDomains"), "Trust all domains (disables link protection)").into(),
        Some("*".into()),
    ));
    choices.push((crate::nls::localize_key(Some("vs/workbench/contrib/url/browser/trustedDomains#trustedDomain.manageTrustedDomains"), "Manage Trusted Domains").into(), None));
    let items = choices.iter().enumerate().map(|(handle, (label, _))| Entry::Item(Item { handle: handle as i64, label: label.clone(), ..Item::default() })).collect();
    let mut input = QuickInput::new(0, Kind::QuickPick);
    input.set_items(items);
    input.set_active_items(&[0]);
    let Ok(picked) = workbench.update_in(cx, |workbench, window, cx| workbench.choose(input, window, cx)) else { return Vec::new() };
    let Some(index) = picked.await.ok().and_then(Result::ok).and_then(|picked| picked.as_u64()) else { return Vec::new() };
    match &choices[index as usize].1 {
        None => {
            let resource = resource.clone();
            let _ = workbench.update_in(cx, |workbench, window, cx| workbench.open_trusted_domains(Some(&resource), window, cx));
            trusted
        }
        Some(to_trust) if !trusted.contains(to_trust) => {
            let mut trusted = trusted;
            trusted.push(to_trust.clone());
            let _ = workbench.update(cx, |workbench, _| {
                let mut storage = workbench.application_storage.lock().unwrap();
                storage.delete(trusted_domains::CONTENT_STORAGE_KEY);
                storage.set(trusted_domains::STORAGE_KEY, serde_json::to_string(&trusted).expect("strings serialize"));
            });
            trusted
        }
        Some(_) => Vec::new(),
    }
}

/// externalUriOpenerService.ts `openExternal`: false lets the default opener run.
async fn open_with_contributed_openers(workbench: &WeakEntity<Workbench>, href: &str, source: &Uri, options: &OpenOptions, cx: &mut AsyncWindowContext) -> bool {
    let Ok(target) = Uri::parse(href) else { return false };
    // mainThreadUriOpeners.ts `getOpeners`: only web links, after the extensions that open them activate.
    if target.scheme != "http" && target.scheme != "https" {
        return false;
    }
    let Ok(activation) = workbench.update(cx, |workbench, _| workbench.host.activate_by_event(&format!("onOpenExternalUri:{}", target.scheme))) else { return false };
    let _ = activation.await;
    let Ok((openers, configured)) = workbench.update(cx, |workbench, _| {
        let openers: Vec<UriOpener> = workbench.urls.openers.iter().filter(|opener| opener.schemes.contains(&target.scheme)).cloned().collect();
        (openers, workbench.setting(OPENERS_SETTING))
    }) else {
        return false;
    };
    if openers.is_empty() {
        return false;
    }
    let preferred = match &options.contributed_openers {
        ContributedOpeners::Preferred(id) => Some(id.as_str()),
        _ => None,
    };
    let context = OpenContext { href, source, open_to_side: options.open_to_side, open_in_modal: options.open_in_modal };
    if let Some(requested) = requested_opener(&openers, &target, preferred, &configured) {
        return match requested {
            Requested::Default => false,
            Requested::Opener(opener) => {
                let Some(answer) = can_open(workbench, &opener, source, cx).await else { return false };
                open_with(workbench, &answer, &context, cx).await
            }
        };
    }
    let mut valid = Vec::new();
    for opener in openers {
        let Some(answer) = can_open(workbench, &opener, source, cx).await else { return false };
        if answer.priority > 0 {
            valid.push(answer);
        }
    }
    valid.sort_by(|a, b| b.priority.cmp(&a.priority));
    match choose_opener(&valid) {
        Choice::Default => false,
        Choice::Opener(chosen) => open_with(workbench, chosen, &context, cx).await,
        Choice::Prompt => prompt_for_opener(workbench, &valid, &context, cx).await,
    }
}

/// The link an extension opener gets (`IExternalUriOpenContext`).
struct OpenContext<'a> {
    href: &'a str,
    source: &'a Uri,
    open_to_side: bool,
    /// externalUriOpenerService.ts passes `openInModal` on to the open of an opener's `targetUri`.
    open_in_modal: bool,
}

/// `IValidOpener`: an opener with what its `canOpenExternalUri` answered.
struct ValidOpener {
    opener: UriOpener,
    priority: u64,
    target_uri: Option<Uri>,
}

/// `$canOpenUri`, `None` once the workbench is gone. ExternalUriOpenerPriority: None 0, Option 1, Default 2,
/// Preferred 3; a failing opener gets priority None.
async fn can_open(workbench: &WeakEntity<Workbench>, opener: &UriOpener, source: &Uri, cx: &mut AsyncWindowContext) -> Option<ValidOpener> {
    let answer = workbench.update(cx, |workbench, _| workbench.host.call("ExtHostUriOpeners", "$canOpenUri", vec![json!(opener.id), source.to_json()])).ok()?;
    let answer = answer.await.ok().and_then(Result::ok).unwrap_or_default();
    let (priority, target_uri) = can_open_result(&answer);
    Some(ValidOpener { opener: opener.clone(), priority, target_uri })
}

/// mainThreadUriOpeners.ts `canOpen` with `normalizeCanOpenResult`: a priority, or a priority and a `targetUri`.
fn can_open_result(answer: &Value) -> (u64, Option<Uri>) {
    match answer {
        Value::Object(result) => (result.get("priority").and_then(Value::as_u64).unwrap_or(0), result.get("targetUri").and_then(|uri| Uri::from_json(uri).ok())),
        _ => (answer.as_u64().unwrap_or(0), None),
    }
}

enum Requested {
    Default,
    Opener(UriOpener),
}

/// `getRequestedOpener`: the caller's preferred opener, else the first `workbench.externalUriOpeners` glob that
/// matches and names a registered opener or `default`.
fn requested_opener(openers: &[UriOpener], target: &Uri, preferred: Option<&str>, configured: &Value) -> Option<Requested> {
    if preferred == Some(DEFAULT_OPENER_ID) {
        return Some(Requested::Default);
    }
    if let Some(opener) = preferred.and_then(|id| openers.iter().find(|opener| opener.id == id)) {
        return Some(Requested::Opener(opener.clone()));
    }
    for (glob, id) in configured.as_object().into_iter().flatten() {
        if !test_url_matches_glob(target, glob) {
            continue;
        }
        if id == DEFAULT_OPENER_ID {
            return Some(Requested::Default);
        }
        if let Some(opener) = openers.iter().find(|opener| Some(opener.id.as_str()) == id.as_str()) {
            return Some(Requested::Opener(opener.clone()));
        }
    }
    None
}

enum Choice<'a> {
    Default,
    Opener(&'a ValidOpener),
    Prompt,
}

/// `chooseOpener`: a preferred opener wins, then a single opener of default priority; several prompt.
fn choose_opener(valid: &[ValidOpener]) -> Choice<'_> {
    if let Some(best) = valid.first().filter(|best| best.priority == 3) {
        return Choice::Opener(best);
    }
    let defaults: Vec<&ValidOpener> = valid.iter().filter(|valid| valid.priority == 2).collect();
    match defaults.as_slice() {
        [] => Choice::Default,
        [chosen] => Choice::Opener(chosen),
        _ => Choice::Prompt,
    }
}

/// `showOpenerPrompt`: the openers, the default browser, and a way to configure the default.
async fn prompt_for_opener(workbench: &WeakEntity<Workbench>, openers: &[ValidOpener], context: &OpenContext<'_>, cx: &mut AsyncWindowContext) -> bool {
    let mut items: Vec<Entry> = openers.iter().enumerate().map(|(handle, valid)| Entry::Item(Item { handle: handle as i64, label: valid.opener.label.clone(), ..Item::default() })).collect();
    let default_handle = openers.len() as i64;
    items.push(Entry::Item(Item {
        handle: default_handle,
        label: crate::nls::localize_key(Some("vs/workbench/contrib/externalUriOpener/common/externalUriOpenerService#selectOpenerDefaultLabel"), "Open in Default Browser").into(),
        ..Item::default()
    }));
    items.push(Entry::Separator(None));
    items.push(Entry::Item(Item {
        handle: default_handle + 1,
        label: crate::nls::localize_key(Some("vs/workbench/contrib/externalUriOpener/common/externalUriOpenerService#selectOpenerConfigureTitle"), "Configure default opener...").into(),
        ..Item::default()
    }));
    let mut input = QuickInput::new(0, Kind::QuickPick);
    input.placeholder = Some(crate::nls::localize_args(
        "vs/workbench/contrib/externalUriOpener/common/externalUriOpenerService#selectOpenerPlaceHolder",
        "How would you like to open: {0}",
        &[&Uri::parse(context.href).map(|uri| uri.to_string(false)).unwrap_or_else(|_| context.href.to_owned())],
    ));
    input.set_items(items);
    let Ok(picked) = workbench.update_in(cx, |workbench, window, cx| workbench.choose(input, window, cx)) else { return true };
    // A dismissed prompt still cancels the default opener.
    let Some(handle) = picked.await.ok().and_then(Result::ok).and_then(|picked| picked.as_i64()) else { return true };
    if handle == default_handle {
        return false;
    }
    if handle == default_handle + 1 {
        let args = vec![json!({ "revealSetting": { "key": OPENERS_SETTING, "edit": true } })];
        let _ = workbench.update_in(cx, |workbench, window, cx| {
            let outcome = workbench.execute_command("workbench.action.openSettingsJson", args, window, cx);
            super::keyboard::report_failure(outcome, cx);
        });
        return true;
    }
    open_with(workbench, &openers[handle as usize], context, cx).await
}

/// externalUriOpenerService.ts `openWithOpener`: an opener's `targetUri` opens here, beside when asked, except a web or
/// command link; without one, mainThreadUriOpeners.ts `openExternalUri`, where a failure offers the default opener.
async fn open_with(workbench: &WeakEntity<Workbench>, valid: &ValidOpener, context: &OpenContext<'_>, cx: &mut AsyncWindowContext) -> bool {
    let opener = &valid.opener;
    if let Some(target_uri) = &valid.target_uri {
        if ["http", "https", "command"].iter().any(|scheme| target_uri.scheme.eq_ignore_ascii_case(scheme)) {
            eprintln!("ExternalUriOpener '{}' returned unsupported targetUri scheme '{}'.", opener.id, target_uri.scheme);
            return false;
        }
        let options = OpenOptions { open_to_side: context.open_to_side, open_in_modal: context.open_in_modal, ..OpenOptions::default() };
        let Ok(opened) = workbench.update_in(cx, |workbench, window, cx| workbench.open_link(Target::Uri(target_uri.clone()), options, window, cx)) else { return false };
        return opened.await.ok().and_then(Result::ok) == Some(json!(true));
    }
    let Ok(resolved) = Uri::parse(context.href) else { return false };
    let mut open_context = json!({ "resolvedUri": resolved.to_json(), "sourceUri": context.source.to_json() });
    if context.open_to_side {
        open_context["viewColumn"] = json!(SIDE_GROUP);
    }
    let Ok(answer) = workbench.update(cx, |workbench, _| workbench.host.call("ExtHostUriOpeners", "$openUri", vec![json!(opener.id), open_context])) else { return true };
    let Ok(Err(error)) = answer.await else { return true };
    let error = error["message"].as_str().map_or_else(|| error.to_string(), |message| format!("Error: {message}"));
    let message = crate::nls::localize_args("vs/workbench/api/browser/mainThreadUriOpeners#openerFailedMessage", "Could not open uri with '{0}': {1}", &[&opener.id, &error]);
    let Ok(choice) = workbench.update(cx, |workbench, cx| {
        let choice = workbench.prompt_notification(
            Severity::Error,
            message,
            &[&crate::nls::localize_key(Some("vs/workbench/api/browser/mainThreadUriOpeners#openerFailedUseDefault"), "Open using default opener")],
        );
        cx.notify();
        choice
    }) else {
        return true;
    };
    if let Ok(Ok(Value::Number(_))) = choice.await {
        let options = OpenOptions { contributed_openers: ContributedOpeners::Preferred(DEFAULT_OPENER_ID.into()), ..OpenOptions::default() };
        let target = Target::Text(context.href.to_owned());
        let _ = workbench.update_in(cx, |workbench, window, cx| drop(workbench.open_link(target, options, window, cx)));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selection(link: &str) -> (Option<Value>, String) {
        let (selection, uri) = extract_selection(Uri::parse(link).unwrap());
        (selection, uri.to_string(false))
    }

    // openerService.test.ts `delegate to editorService, scheme:///fff#L123`.
    #[test]
    fn a_line_fragment_becomes_the_selection() {
        assert_eq!(selection("file:///somepath"), (None, "file:///somepath".into()));
        let caret = |line, column| Some(json!({ "startLineNumber": line, "startColumn": column, "endLineNumber": line, "endColumn": column }));
        assert_eq!(selection("file:///somepath#L23"), (caret(23, 1), "file:///somepath".into()));
        assert_eq!(selection("another:///somepath#L23,45"), (caret(23, 45), "another:/somepath".into()), "uri.ts writes `//` only for `file` or an authority");
        assert_eq!(selection("file:///somepath#23,45"), (caret(23, 45), "file:///somepath".into()));
        assert_eq!(selection("file:///somepath#23,-5").0, caret(23, 1));
        let range = json!({ "startLineNumber": 73, "startColumn": 84, "endLineNumber": 83, "endColumn": 52 });
        assert_eq!(selection("file:///some/file.js#L73,84-L83,52").0, Some(range));
        let range = json!({ "startLineNumber": 73, "startColumn": 1, "endLineNumber": 83, "endColumn": 1 });
        assert_eq!(selection("file:///some/file.js#73-83").0, Some(range));
        assert_eq!(selection("file:///somepath#top").0, None);
    }

    #[test]
    fn a_long_link_keeps_the_end_of_its_query() {
        let uri = Uri::parse("https://example.com/path?a=1").unwrap();
        assert_eq!(formatted_link(&uri), "https://example.com/path?a=1");
        let uri = Uri::parse(&format!("https://example.com/{}?q={}xyz", "p".repeat(50), "0".repeat(20))).unwrap();
        assert_eq!(formatted_link(&uri), format!("https://example.com/{}?...0xyz", "p".repeat(50)));
    }

    fn opener(id: &str) -> UriOpener {
        UriOpener { id: id.into(), schemes: vec!["https".into()], label: id.into() }
    }

    #[test]
    fn a_preferred_opener_wins_and_several_defaults_prompt() {
        let valid = |id: &str, priority| ValidOpener { opener: opener(id), priority, target_uri: None };
        let pick = |valid: &[ValidOpener]| match choose_opener(valid) {
            Choice::Default => "default".to_owned(),
            Choice::Opener(chosen) => chosen.opener.id.clone(),
            Choice::Prompt => "prompt".to_owned(),
        };
        assert_eq!(pick(&[]), "default");
        assert_eq!(pick(&[valid("a", 1)]), "default");
        assert_eq!(pick(&[valid("a", 2), valid("b", 1)]), "a");
        assert_eq!(pick(&[valid("a", 2), valid("b", 2)]), "prompt");
        assert_eq!(pick(&[valid("a", 3), valid("b", 2)]), "a");
    }

    /// mainThreadUriOpeners.ts `canOpen`: `$canOpenUri` answers a priority, or a priority and a `targetUri`.
    #[test]
    fn external_uri_opener_answers_a_priority_or_a_target_uri() {
        let target = json!({ "scheme": "github-pr", "authority": "microsoft", "path": "/vscode/123" });
        let (priority, target_uri) = can_open_result(&json!({ "priority": 3, "targetUri": target }));
        assert_eq!((priority, target_uri.map(|uri| uri.to_string(false))), (3, Some("github-pr://microsoft/vscode/123".to_owned())));
        assert_eq!(can_open_result(&json!(2)).0, 2);
        assert_eq!(can_open_result(&Value::Null).0, 0, "a failing opener");
    }

    /// externalUriOpenerService.test.ts "Should open targetUri through openerService when canOpen returns a targetUri"
    /// and "Should reject http/https/command targetUri schemes returned by canOpen".
    #[gpui::test]
    fn external_uri_opener_target_uri_opens_here_beside_and_never_a_web_or_command_link(cx: &mut gpui::TestAppContext) {
        let (workbench, cx, host, dir) = crate::workbench::goto_symbol::tests::open(cx, "external-uri-opener-target", "a");
        let pr = dir.join("pr.txt");
        std::fs::write(&pr, "pull request").unwrap();
        workbench.update(cx, |workbench, _| drop(workbench.register_uri_opener(&[json!("pr"), json!(["https"]), json!("ext"), json!("Open PR")])));
        let open = |target_uri: Value, cx: &mut gpui::VisualTestContext| {
            let options = OpenOptions { contributed_openers: ContributedOpeners::Any, open_to_side: true, ..OpenOptions::default() };
            let mut opened = workbench.update_in(cx, |workbench, window, cx| workbench.open_link(Target::Text("https://github.com/microsoft/vscode/pull/123".into()), options, window, cx));
            let mut methods = Vec::new();
            loop {
                cx.run_until_parked();
                let messages: Vec<_> = host.try_iter().collect();
                if messages.is_empty() {
                    break;
                }
                for message in messages {
                    methods.push(message.method);
                    let answer = match message.method {
                        "$canOpenUri" => json!({ "priority": 3, "targetUri": target_uri }),
                        _ => Value::Null,
                    };
                    if let Some(reply) = message.reply {
                        let _ = reply.send(Ok(answer));
                    }
                }
            }
            let groups = workbench.read_with(cx, |workbench, _| workbench.groups_in_grid_order().len());
            // A rejected `targetUri` falls back to the default opener, whose domain prompt stays open in tests.
            (opened.try_recv().ok().flatten().and_then(Result::ok), methods.contains(&"$openUri"), groups)
        };
        let file = json!({ "scheme": "file", "path": pr.to_string_lossy() });
        assert_eq!(open(file, cx), (Some(json!(true)), false, 2));
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().path.clone()), pr);
        for rejected in ["command", "HTTPS"] {
            let (_, opened_with_extension, groups) = open(json!({ "scheme": rejected, "path": "evil" }), cx);
            assert_eq!((opened_with_extension, groups), (false, 2), "{rejected}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_configured_glob_names_the_opener() {
        let openers = [opener("a"), opener("b")];
        let target = Uri::parse("https://localhost:3000/page").unwrap();
        let requested = |preferred, configured: Value| match requested_opener(&openers, &target, preferred, &configured) {
            None => "none".to_owned(),
            Some(Requested::Default) => "default".to_owned(),
            Some(Requested::Opener(opener)) => opener.id,
        };
        assert_eq!(requested(None, json!({})), "none");
        assert_eq!(requested(Some("b"), json!({})), "b");
        assert_eq!(requested(Some("default"), json!({ "localhost:3000": "a" })), "default");
        assert_eq!(requested(None, json!({ "localhost:3000": "a" })), "a");
        assert_eq!(requested(None, json!({ "localhost:*": "default" })), "default");
        assert_eq!(requested(None, json!({ "example.com": "a", "localhost:3000": "missing" })), "none");
    }

    /// trustedDomainsValidator.test.ts: a detail longer than 1,000 characters uses the custom dialog; a URI's query is shortened first.
    #[test]
    fn open_external_long_link_uses_the_custom_dialog() {
        let prefix = "https://example.com/";
        let at_threshold = format!("{prefix}{}", "a".repeat(1000 - prefix.len()));
        let over = format!("{prefix}{}", "a".repeat(1001 - prefix.len()));
        let long_query = Uri::parse(&format!("{prefix}oauth?scope={}", "a".repeat(1500))).unwrap();
        let long_path = Uri::parse(&format!("{prefix}{}", "a".repeat(1001))).unwrap();
        let prompt = |target: Target, uri: &Uri| external_link_prompt(&target, uri);
        let at = prompt(Target::Text(at_threshold.clone()), &Uri::parse(&at_threshold).unwrap());
        let above = prompt(Target::Text(over.clone()), &Uri::parse(&over).unwrap());
        let query = prompt(Target::Uri(long_query.clone()), &long_query);
        let path = prompt(Target::Uri(long_path.clone()), &long_path);
        assert_eq!(at, (at_threshold, false));
        assert_eq!(above, (over, true));
        let unicode = format!("{prefix}{}🙂", "a".repeat(999 - prefix.len()));
        assert!(prompt(Target::Text(unicode), &long_path).1, "the native limit counts UTF-16 units");
        assert!(!query.1);
        assert!(query.0.starts_with(&format!("{prefix}oauth?...")), "{}", query.0);
        assert_eq!(path, (long_path.to_string(true), true));
    }

    /// The long link's confirmation is the custom dialog, so its buttons stay on screen.
    #[gpui::test]
    fn open_external_long_link_opens_the_custom_dialog(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        let open = |link: String, cx: &mut gpui::VisualTestContext| {
            let options = OpenOptions { open_external: true, ..OpenOptions::default() };
            workbench.update_in(cx, |workbench, window, cx| drop(workbench.open_link(Target::Text(link), options, window, cx)));
            cx.run_until_parked();
            workbench.read_with(cx, |workbench, _| workbench.dialogs.first().map(|shown| shown.dialog.detail.clone()))
        };
        let prefix = "https://example.com/";
        let over = format!("{prefix}{}", "a".repeat(1001 - prefix.len()));
        assert_eq!(open(over.clone(), cx), Some(Some(over)));
    }

    // trustedDomainsValidator.test.ts: a workspace command link asks for trust, a trusted workspace skips the domain prompt.
    #[gpui::test]
    fn a_workspace_link_follows_workspace_trust(cx: &mut gpui::TestAppContext) {
        use std::sync::{Arc, Mutex};

        use crate::workspace_trust::{Startup, WorkspaceTrust};

        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (workbench, cx) = cx.add_window_view(|_, cx| {
            let mut workbench = Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx);
            let mut storage = storage::Storage::in_memory();
            let startup = Startup { enabled: true, workspace: None, empty_window_trusted: false, workspace_storage: &mut storage, user_data: std::path::Path::new("") };
            workbench.workspace_trust = WorkspaceTrust::new(Arc::new(Mutex::new(storage::Storage::in_memory())), startup);
            workbench
        });
        let mut open = |link: &str, from_workspace: bool, button: Option<usize>| {
            let options = OpenOptions { allow_commands: true, from_workspace, ..OpenOptions::default() };
            let mut opened = workbench.update_in(cx, |workbench, window, cx| workbench.open_link(Target::Text(link.into()), options, window, cx));
            cx.run_until_parked();
            if let Some(button) = button {
                workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(button, cx));
                cx.run_until_parked();
            }
            opened.try_recv().unwrap().unwrap().unwrap()
        };
        assert_eq!(open("command:noop", true, Some(2)), json!(false), "refused trust");
        assert_eq!(open("command:noop", true, Some(0)), json!(true), "granted trust");
        assert_eq!(open("https://example.com", true, None), json!(true), "trusted workspace link");
        // Linux tests have no X window (webview::supported needs the main thread), so the prompt is the custom dialog: Cancel.
        assert_eq!(open("https://example.com", false, Some(3)), json!(false), "the domain prompt refuses in tests");
    }

    // mainThreadWindow.ts `$openUri` passes `openToSide`; openerService.ts gives the opener `ViewColumn.Beside` (#351415).
    #[gpui::test]
    fn an_open_uri_to_the_side_gives_the_contributed_opener_the_column_beside(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let uri = Uri::parse("https://example.com/").unwrap();
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.register_uri_opener(&[json!("test.opener"), json!(["https"]), json!({}), json!("Test")]));
            drop(workbench.api_open_uri(&[uri.to_json(), json!("https://example.com/"), json!({ "allowContributedOpeners": "test.opener", "openToSide": true })], window, cx));
        });
        cx.run_until_parked();
        let activation = receiver.try_iter().find(|message| message.method == "$activateByEvent").unwrap();
        let _ = activation.reply.unwrap().send(Ok(Value::Null));
        cx.run_until_parked();
        let can_open = receiver.try_iter().find(|message| message.method == "$canOpenUri").unwrap();
        let _ = can_open.reply.unwrap().send(Ok(json!(2)));
        cx.run_until_parked();
        let opened = receiver.try_iter().find(|message| message.method == "$openUri").unwrap();
        assert_eq!(opened.args[1]["viewColumn"], json!(-2));
    }

    // mainThreadWindow.ts `$openUri` passes `openInModal` (#352736); externalUriOpenerService.ts `openWithOpener` opens
    // a contributed opener's `targetUri` with it, where openerService.ts `EditorOpener` puts the file in the modal editor
    // and `openToSide` gives way.
    #[gpui::test]
    fn an_open_uri_in_modal_opens_the_openers_target_in_the_modal_editor(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("rscode-open-uri-modal-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.md");
        std::fs::write(&file, "# a\n").unwrap();
        let (sender, receiver) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx));
        let uri = Uri::parse("https://example.com/").unwrap();
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.register_uri_opener(&[json!("test.opener"), json!(["https"]), json!({}), json!("Test")]));
            drop(workbench.api_open_uri(&[uri.to_json(), json!("https://example.com/"), json!({ "allowContributedOpeners": "test.opener", "openToSide": true, "openInModal": true })], window, cx));
        });
        cx.run_until_parked();
        let activation = receiver.try_iter().find(|message| message.method == "$activateByEvent").unwrap();
        let _ = activation.reply.unwrap().send(Ok(Value::Null));
        cx.run_until_parked();
        let can_open = receiver.try_iter().find(|message| message.method == "$canOpenUri").unwrap();
        let _ = can_open.reply.unwrap().send(Ok(json!({ "priority": 2, "targetUri": Uri::file(&file.to_string_lossy()).to_json() })));
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| {
            assert!(workbench.modal_group_open());
            assert_eq!(workbench.editors.active().unwrap().document().path, file);
            assert!(!workbench.editors.has_several_groups());
        });
        std::fs::remove_dir_all(dir).unwrap();
    }
}
