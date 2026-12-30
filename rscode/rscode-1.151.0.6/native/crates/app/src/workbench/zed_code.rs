//! The code of the window's Zed extensions (`zed_extensions`, docs/extensions.md "Zed extensions"): an instance
//! per running Zed extension with an `extension.wasm`, made by its first call, stopped when the extension stops
//! running or another version takes its place; and the `_zed.*` commands through which the bridge extension asks for
//! its language servers and debug adapters. No call runs on the main thread, and none in Restricted Mode.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use config::configuration::Overrides;
use config::service::Settings;
use exthost::scan::ScannedExtension;
use exthost::zed_manifest::{CODE_KEY, MANIFEST_KEY, NAME_KEY};
use futures::FutureExt;
use gpui::Context;
use serde_json::{Map, Value, json};
use zed_extensions::settings::BinarySettings;
use zed_extensions::{Completion, DebugRequestKind, DebugTaskDefinition, Endpoints, Error, Extension, ExtensionInfo, InstallationStatus, Limits, Project, TcpTemplate, Worktree};

use super::Workbench;
use crate::commands::Outcome;

const BRIDGE_EXTENSIONS_CHANGED: &str = "_zedSupport.extensionsChanged";

pub(crate) const RESTRICTED_MODE: &str = "Trust the workspace to start Zed language servers and debug adapters.";

/// `<level>` of an error line in an extension's log (log.ts `LogLevel.Error`).
const LOG_ERROR: u8 = 5;

type Statuses = Arc<Mutex<HashMap<(String, String), InstallationStatus>>>;

#[derive(Default)]
pub(crate) struct ZedCode {
    /// Where the GitHub releases and npm packages come from.
    pub endpoints: Endpoints,
    /// The instances by extension identifier.
    instances: HashMap<String, Target>,
    /// How long a call's parts may take.
    pub limits: Limits,
    /// The environment the worktrees see: the app's, read once.
    shell_env: OnceLock<Arc<Vec<(String, String)>>>,
    statuses: Statuses,
}

impl ZedCode {
    /// Stops the instances of the extensions that no longer run, or run from another folder (an update), and forgets
    /// the installation status of the servers of the extensions that no longer run.
    fn retain_running(&mut self, previous: &[ScannedExtension], running: &[ScannedExtension]) {
        self.instances.retain(|id, target| {
            // The component receives the resolved language IDs only when it is created.
            let keep = previous.iter().find(|old| old.id == *id).is_some_and(|old| {
                running.iter().any(|new| new.id == *id && new.location == target.location && new.description["contributes"]["languages"] == old.description["contributes"]["languages"])
            });
            if !keep {
                target.instance.stop();
            }
            keep
        });
        self.statuses.lock().unwrap().retain(|(id, _), _| running.iter().any(|running| running.id == *id));
    }

    /// The instance of a running Zed extension with code, made now if it has none.
    fn target(&mut self, settings: &Arc<Mutex<Settings>>, extension: &ScannedExtension) -> Option<Target> {
        if let Some(target) = self.instances.get(&extension.id) {
            return Some(target.clone());
        }
        if extension.description[CODE_KEY] != true {
            return None;
        }
        let languages = extension.description["contributes"]["languages"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|language| Some((language[NAME_KEY].as_str()?.to_owned(), language["id"].as_str()?.to_owned())))
            .collect();
        let work_dir = settings.lock().unwrap().user_home().join("globalStorage").join(&extension.id);
        let info = ExtensionInfo { id: extension.id.clone(), languages, location: extension.location.clone(), work_dir };
        let host = Arc::new(AppHost { settings: settings.clone(), statuses: self.statuses.clone() });
        let instance = Arc::new(Extension::new(info, host, self.endpoints.clone(), self.limits));
        let target = Target { instance, location: extension.location.clone(), source: Arc::new(Source { id: extension.id.clone(), name: display_name(extension) }) };
        self.instances.insert(extension.id.clone(), target.clone());
        Some(target)
    }
}

/// A running Zed extension's instance, and the folder of the version it runs.
#[derive(Clone)]
struct Target {
    instance: Arc<Extension>,
    location: PathBuf,
    source: Arc<Source>,
}

/// The extension a failure is reported against.
struct Source {
    id: String,
    name: String,
}

/// A command's answer, and the failures of the other extensions it asked on the way, which leave their part out.
struct Reply {
    failures: Vec<(Arc<Source>, Error)>,
    result: Result<Value, Error>,
}

impl From<Result<Value, Error>> for Reply {
    fn from(result: Result<Value, Error>) -> Self {
        Reply { failures: Vec::new(), result }
    }
}

/// The settings and the installation progress the extensions' code reads and reports, from their threads.
struct AppHost {
    settings: Arc<Mutex<Settings>>,
    statuses: Statuses,
}

impl zed_extensions::Configuration for AppHost {
    fn configuration(&self, key: &str, language: Option<&str>, resource: Option<&Path>) -> Option<Value> {
        self.settings.lock().unwrap().get_value(Some(key), &Overrides { override_identifier: language, resource })
    }
}

impl zed_extensions::Host for AppHost {
    fn installation_status(&self, extension_id: &str, server: &str, status: InstallationStatus) {
        self.statuses.lock().unwrap().insert((extension_id.to_owned(), server.to_owned()), status);
    }
}

/// The language servers of the running Zed extensions with code, as `_zed.languageServers` answers: languages by the
/// window's language ids, each with the language id the server is told (the manifest's `language_ids`, else Zed's
/// rule). An opt-in language is not among a server's languages: Zed starts it for one only when the
/// user lists it, which this editor has no setting for (port/notes.md "Zed wasm host").
pub(crate) fn language_servers(extensions: &[ScannedExtension], language: Option<&str>) -> Vec<Value> {
    let mut servers = Vec::new();
    for extension in extensions.iter().filter(|extension| extension.description[CODE_KEY] == true) {
        let Some(entries) = extension.description[MANIFEST_KEY]["language_servers"].as_object() else { continue };
        for (server, entry) in entries {
            let opt_in: Vec<String> = entry["opt_in_languages"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|name| language_id(extension, name)).collect();
            let names: Vec<&str> = match entry["languages"].as_array() {
                Some(languages) => languages.iter().filter_map(Value::as_str).collect(),
                None => entry["language"].as_str().into_iter().collect(),
            };
            let languages: Vec<String> = names.iter().map(|name| language_id(extension, name)).filter(|id| !opt_in.contains(id)).collect();
            if language.is_some_and(|language| !languages.iter().any(|id| id == language)) {
                continue;
            }
            let language_ids: Map<String, Value> = names.iter().map(|name| (language_id(extension, name), entry["language_ids"].get(*name).cloned().unwrap_or_else(|| json!(exthost::zed_manifest::language_id(name))))).collect();
            servers.push(json!({
                "codeActionKinds": entry.get("code_action_kinds").cloned().unwrap_or(Value::Null),
                "extensionId": extension.id,
                "extensionName": display_name(extension),
                "languageIds": language_ids,
                "languages": languages,
                "name": entry["name"].as_str().unwrap_or(server),
                "optInLanguages": opt_in,
                "server": server,
            }));
        }
    }
    servers
}

/// The debug adapters of the running Zed extensions with code, as `_zed.debugAdapters` answers: those that contribute
/// a debugger, which a schema makes (an adapter without one is an extension message).
pub(crate) fn debug_adapters(extensions: &[ScannedExtension]) -> Vec<Value> {
    let zed_with_code = extensions.iter().filter(|extension| extension.description[CODE_KEY] == true && extension.description.get(MANIFEST_KEY).is_some());
    zed_with_code
        .flat_map(|extension| {
            let debuggers = extension.description["contributes"]["debuggers"].as_array().into_iter().flatten();
            debuggers.filter_map(move |debugger| Some(json!({ "adapter": debugger["type"].as_str()?, "extensionId": extension.id, "extensionName": display_name(extension) })))
        })
        .collect()
}

/// A Zed language name of the extension as the window's language id.
fn language_id(extension: &ScannedExtension, name: &str) -> String {
    let languages = extension.description["contributes"]["languages"].as_array().into_iter().flatten();
    languages
        .clone()
        .find(|language| language[NAME_KEY].as_str().is_some_and(|zed_name| zed_name.eq_ignore_ascii_case(name)))
        .and_then(|language| language["id"].as_str().map(str::to_owned))
        .unwrap_or_else(|| exthost::zed_manifest::language_id(name))
}

fn display_name(extension: &ScannedExtension) -> String {
    extension.description["displayName"].as_str().or_else(|| extension.description["name"].as_str()).unwrap_or(&extension.id).to_owned()
}

/// The Zed language name of a window's language id, else the server's first language: what a server of API 0.0.1 to
/// 0.0.5 is told it serves.
fn zed_language_name(extension: &ScannedExtension, server: &str, language: Option<&str>) -> String {
    let languages = extension.description["contributes"]["languages"].as_array().into_iter().flatten();
    let named = language.and_then(|language| languages.clone().find(|entry| entry["id"] == language).and_then(|entry| entry[NAME_KEY].as_str()));
    let entry = &extension.description[MANIFEST_KEY]["language_servers"][server];
    let first = entry["languages"].get(0).or(entry.get("language")).and_then(Value::as_str);
    named.or(first).or(language).unwrap_or_default().to_owned()
}

fn status_value(status: Option<&InstallationStatus>) -> Value {
    match status {
        Some(InstallationStatus::CheckingForUpdate) => json!({ "status": "checkingForUpdate" }),
        Some(InstallationStatus::Downloading) => json!({ "status": "downloading" }),
        Some(InstallationStatus::Failed(message)) => json!({ "message": message, "status": "failed" }),
        Some(InstallationStatus::None) | None => json!({ "status": "none" }),
    }
}

/// An LSP `CompletionItem` as the extension sees it.
fn completion(item: &Value) -> Completion {
    let text = |value: &Value| value.as_str().map(str::to_owned);
    Completion {
        detail: text(&item["detail"]),
        insert_text_format: item["insertTextFormat"].as_u64().map(|format| format as u32),
        kind: item["kind"].as_u64().map(|kind| kind as u32),
        label: item["label"].as_str().unwrap_or_default().to_owned(),
        label_description: text(&item["labelDetails"]["description"]),
        label_detail: text(&item["labelDetails"]["detail"]),
    }
}

fn env_object(env: &[(String, String)]) -> Value {
    Value::Object(env.iter().map(|(key, value)| (key.clone(), Value::String(value.clone()))).collect())
}

impl Workbench {
    pub(super) fn register_zed_extension_commands(&mut self) {
        self.commands.register("_zed.languageServers", |workbench, args, _, _| {
            let language = args.first().and_then(Value::as_str);
            Outcome::Ready(Ok(Value::Array(language_servers(&workbench.extensions, language))))
        });
        self.commands.register("_zed.languageServerStatus", |workbench, args, _, _| {
            let request = args.first().cloned().unwrap_or_default();
            let key = (request["extensionId"].as_str().unwrap_or_default().to_owned(), request["server"].as_str().unwrap_or_default().to_owned());
            Outcome::Ready(Ok(status_value(workbench.zed_code.statuses.lock().unwrap().get(&key))))
        });
        self.commands.register("_zed.languageServerCommand", |workbench, args, _, cx| workbench.zed_language_server_command(args, cx));
        self.commands.register("_zed.languageServerInitializationOptions", |workbench, args, _, cx| workbench.zed_initialization_options(args, cx));
        self.commands.register("_zed.languageServerSchemas", |workbench, args, _, cx| workbench.zed_language_server_schemas(args, cx));
        self.commands.register("_zed.languageServerWorkspaceConfiguration", |workbench, args, _, cx| workbench.zed_workspace_configuration(args, cx));
        self.commands.register("_zed.completionLabels", |workbench, args, _, cx| workbench.zed_completion_labels(args, cx));
        self.commands.register("_zed.debugAdapter", |workbench, args, _, cx| workbench.zed_debug_adapter(args, cx));
        self.commands.register("_zed.debugAdapters", |workbench, _, _, _| Outcome::Ready(Ok(Value::Array(debug_adapters(&workbench.extensions)))));
    }

    /// `{ command, args, env }` of a language server: `<server>.binary.path` with its arguments and environment when
    /// the user set it, else what the extension returns, after which its installation status is `none` again.
    fn zed_language_server_command(&mut self, args: Vec<Value>, cx: &mut Context<Self>) -> Outcome {
        let request = args.into_iter().next().unwrap_or_default();
        let server = request["server"].as_str().unwrap_or_default().to_owned();
        let target = match self.zed_target(&request) {
            Ok(target) => target,
            Err(outcome) => return outcome,
        };
        let (project, resource) = self.zed_project(&request);
        let binary = BinarySettings::read(&SettingsHost(&self.settings.lock().unwrap()), &server, Some(&resource));
        if let Some(path) = binary.path {
            let env = binary.env.unwrap_or_default();
            return Outcome::Ready(Ok(json!({ "args": binary.arguments.unwrap_or_default(), "command": path, "env": env_object(&env) })));
        }
        let language = self.zed_language_name(&target, &server, request["language"].as_str());
        let statuses = self.zed_code.statuses.clone();
        let key = (target.source.id.clone(), server.clone());
        let call = target.instance.language_server_command(server, language, project);
        let answer = async move {
            let command = call.await?;
            statuses.lock().unwrap().insert(key, InstallationStatus::None);
            Ok(json!({ "args": command.args, "command": command.command, "env": env_object(&command.env) }))
        };
        self.zed_pending(target.source, cx, answer.map(Reply::from))
    }

    /// The extension's initialization options with every other running server's additions, the user's
    /// `<server>.initializationOptions` over them (`null` when there are none).
    fn zed_initialization_options(&mut self, args: Vec<Value>, cx: &mut Context<Self>) -> Outcome {
        let request = args.into_iter().next().unwrap_or_default();
        let server = request["server"].as_str().unwrap_or_default().to_owned();
        let target = match self.zed_target(&request) {
            Ok(target) => target,
            Err(outcome) => return outcome,
        };
        let (project, resource) = self.zed_project(&request);
        let user = zed_extensions::settings::user_object(&SettingsHost(&self.settings.lock().unwrap()), &format!("{server}.initializationOptions"), Some(&resource));
        let language = self.zed_language_name(&target, &server, request["language"].as_str());
        let own = target.instance.language_server_initialization_options(server.clone(), language, project.clone());
        let additions = self.zed_additions(&target, &server, &project, |instance, other, project| instance.language_server_additional_initialization_options(other, server.clone(), project));
        self.zed_pending(target.source, cx, async move {
            let (additional, failures) = collect(additions).await;
            let result = own.await.map(|own| zed_extensions::settings::initialization_options(own, additional, user).unwrap_or(Value::Null));
            Reply { failures, result }
        })
    }

    /// The extension's workspace configuration with every other running server's additions.
    fn zed_workspace_configuration(&mut self, args: Vec<Value>, cx: &mut Context<Self>) -> Outcome {
        let request = args.into_iter().next().unwrap_or_default();
        let server = request["server"].as_str().unwrap_or_default().to_owned();
        let target = match self.zed_target(&request) {
            Ok(target) => target,
            Err(outcome) => return outcome,
        };
        let (project, _) = self.zed_project(&request);
        let own = target.instance.language_server_workspace_configuration(server.clone(), project.clone());
        let additions = self.zed_additions(&target, &server, &project, |instance, other, project| instance.language_server_additional_workspace_configuration(other, server.clone(), project));
        self.zed_pending(target.source, cx, async move {
            let (additional, failures) = collect(additions).await;
            let result = own.await.map(|own| zed_extensions::settings::workspace_configuration(own, additional));
            Reply { failures, result }
        })
    }

    /// The JSON schemas of a server's initialization options and workspace configuration (API 0.8.0), `null` each
    /// where the extension gives none.
    fn zed_language_server_schemas(&mut self, args: Vec<Value>, cx: &mut Context<Self>) -> Outcome {
        let request = args.into_iter().next().unwrap_or_default();
        let server = request["server"].as_str().unwrap_or_default().to_owned();
        let target = match self.zed_target(&request) {
            Ok(target) => target,
            Err(outcome) => return outcome,
        };
        let (project, _) = self.zed_project(&request);
        let options = target.instance.language_server_initialization_options_schema(server.clone(), project.clone());
        let configuration = target.instance.language_server_workspace_configuration_schema(server, project);
        let answer = async move { Ok(json!({ "initializationOptions": options.await?, "workspaceConfiguration": configuration.await? })) };
        self.zed_pending(target.source, cx, answer.map(Reply::from))
    }

    /// One entry per LSP completion item: `null`, or the extension's label as plain text, `label` the part it filters
    /// on and `detail` what follows it.
    fn zed_completion_labels(&mut self, args: Vec<Value>, cx: &mut Context<Self>) -> Outcome {
        let request = args.into_iter().next().unwrap_or_default();
        let target = match self.zed_target(&request) {
            Ok(target) => target,
            Err(outcome) => return outcome,
        };
        let completions = request["completions"].as_array().into_iter().flatten().map(completion).collect();
        let call = target.instance.labels_for_completions(request["server"].as_str().unwrap_or_default().to_owned(), completions);
        let answer = async move {
            let labels = call.await?;
            Ok(Value::Array(
                labels
                    .into_iter()
                    .map(|label| match label {
                        Some(label) => {
                            let range = label.filter_range.clone();
                            let (filter, detail) = match label.text.get(range.clone()) {
                                Some(filter) if range.start == 0 => (filter.to_owned(), label.text[range.end..].to_owned()),
                                _ => (label.text.clone(), String::new()),
                            };
                            json!({ "detail": detail, "filterRange": [range.start, range.end], "label": filter, "text": label.text })
                        }
                        None => Value::Null,
                    })
                    .collect(),
            ))
        };
        self.zed_pending(target.source, cx, answer.map(Reply::from))
    }

    /// How to start a Zed debug adapter for a launch configuration: `request`, `command`, `args`, `env`, `cwd`, or
    /// `connection` (`host`, `port`, `timeout`) for TCP, and the request's arguments as `configuration`. A
    /// configuration without `request` gets the one `dap-request-kind` answers; `<adapter>.binary.path` is the
    /// user-installed adapter.
    fn zed_debug_adapter(&mut self, args: Vec<Value>, cx: &mut Context<Self>) -> Outcome {
        let request = args.into_iter().next().unwrap_or_default();
        let target = match self.zed_target(&request) {
            Ok(target) => target,
            Err(outcome) => return outcome,
        };
        let (project, resource) = self.zed_project(&request);
        let adapter = request["adapter"].as_str().unwrap_or_default().to_owned();
        let mut configuration = request["configuration"].clone();
        let user_installed_path = BinarySettings::read(&SettingsHost(&self.settings.lock().unwrap()), &adapter, Some(&resource)).path;
        let tcp = &configuration["tcp_connection"];
        let tcp_connection = tcp.is_object().then(|| TcpTemplate {
            host: tcp["host"].as_str().and_then(|host| host.parse().ok()),
            port: tcp["port"].as_u64().and_then(|port| u16::try_from(port).ok()),
            timeout: tcp["timeout"].as_u64(),
        });
        let label = configuration["name"].as_str().unwrap_or(&adapter).to_owned();
        let kind = (!matches!(configuration["request"].as_str(), Some("attach" | "launch"))).then(|| target.instance.dap_request_kind(adapter.clone(), configuration.clone()));
        let instance = target.instance.clone();
        let answer = async move {
            if let Some(kind) = kind {
                configuration["request"] = json!(request_name(kind.await?));
            }
            let definition = DebugTaskDefinition { adapter: adapter.clone(), config: configuration.to_string(), label, tcp_connection };
            let binary = instance.get_dap_binary(adapter, definition, user_installed_path, project).await?;
            let configuration: Value = serde_json::from_str(&binary.configuration).map_err(|error| Error::new(format!("the debug adapter's configuration is not JSON: {error}")))?;
            let connection = binary.connection.map(|connection| json!({ "host": connection.host.to_string(), "port": connection.port, "timeout": connection.timeout }));
            Ok(json!({ "args": binary.arguments, "command": binary.command, "configuration": configuration, "connection": connection, "cwd": binary.cwd, "env": env_object(&binary.envs), "request": request_name(binary.request) }))
        };
        self.zed_pending(target.source, cx, answer.map(Reply::from))
    }

    /// The running Zed extension `request.extensionId` with its instance, made now if it has none; an error outcome
    /// in Restricted Mode, for an unknown extension or one without code.
    fn zed_target(&mut self, request: &Value) -> Result<Target, Outcome> {
        if !self.workspace_trust.is_trusted() {
            return Err(Outcome::error(RESTRICTED_MODE));
        }
        let id = request["extensionId"].as_str().unwrap_or_default();
        if let Some(target) = self.zed_code.instances.get(id) {
            return Ok(target.clone());
        }
        let Some(extension) = self.extensions.iter().find(|extension| extension.id.eq_ignore_ascii_case(id) && extension.description.get(MANIFEST_KEY).is_some()) else {
            return Err(Outcome::error(format!("'{id}' is not a running Zed extension")));
        };
        self.zed_code.target(&self.settings, extension).ok_or_else(|| Outcome::error(format!("'{}' has no code", display_name(extension))))
    }

    /// The Zed language name `zed_language_name` gives for the target's server.
    fn zed_language_name(&self, target: &Target, server: &str, language: Option<&str>) -> String {
        self.extensions.iter().find(|extension| extension.id == target.source.id).map(|extension| zed_language_name(extension, server, language)).unwrap_or_default()
    }

    /// The workspace folders as worktrees, `request.folder` the current one (added when it is none of them), and
    /// that folder.
    fn zed_project(&self, request: &Value) -> (Project, PathBuf) {
        let shell_env = self.zed_code.shell_env.get_or_init(|| Arc::new(std::env::vars().collect())).clone();
        let mut worktrees: Vec<Worktree> = self.workspace().into_iter().flat_map(|workspace| &workspace.folders).filter_map(|folder| folder.local_path()).enumerate().map(|(index, root)| Worktree { id: index as u64, root: root.to_path_buf(), shell_env: shell_env.clone() }).collect();
        let folder = request["folder"].as_str().map(PathBuf::from);
        let root = folder.or_else(|| worktrees.first().map(|worktree| worktree.root.clone())).unwrap_or_else(|| self.settings.lock().unwrap().user_home().to_path_buf());
        let current = match worktrees.iter().find(|worktree| worktree.root == root) {
            Some(worktree) => worktree.id,
            None => {
                let id = worktrees.len() as u64;
                worktrees.push(Worktree { id, root: root.clone(), shell_env });
                id
            }
        };
        (Project { worktree: current, worktrees }, root)
    }

    /// The calls asking every other running server with code for its additions to `server`'s options, each with the
    /// extension it asks.
    fn zed_additions<F>(&mut self, target: &Target, server: &str, project: &Project, mut call: impl FnMut(&Extension, String, Project) -> F) -> Vec<(Arc<Source>, F)> {
        let mut calls = Vec::new();
        for extension in &self.extensions {
            let Some(servers) = extension.description[MANIFEST_KEY]["language_servers"].as_object() else { continue };
            let mut other_target = None;
            for other in servers.keys().filter(|other| !(extension.id == target.source.id && *other == server)) {
                let Some(other_target) = other_target.get_or_insert_with(|| self.zed_code.target(&self.settings, extension)) else { break };
                calls.push((other_target.source.clone(), call(&other_target.instance, other.clone(), project.clone())));
            }
        }
        calls
    }

    /// Stops the instances of the Zed extensions that stop running and, when the Zed extensions change, has the bridge
    /// read them again: the host's `extensions.onDidChange` fires before the window knows the extensions it answers for.
    pub(super) fn set_running_zed_extensions(&mut self, running: &[ScannedExtension]) {
        self.zed_code.retain_running(&self.extensions, running);
        fn zed_extensions(extensions: &[ScannedExtension]) -> impl Iterator<Item = (&str, &Path, &Value)> {
            extensions.iter().filter(|extension| extension.description.get(MANIFEST_KEY).is_some()).map(|extension| (extension.id.as_str(), extension.location.as_path(), &extension.description["contributes"]["languages"]))
        }
        if self.extension_commands.contains_key(BRIDGE_EXTENSIONS_CHANGED) && zed_extensions(&self.extensions).ne(zed_extensions(running)) {
            drop(self.host.call("ExtHostCommands", "$executeContributedCommand", vec![json!(BRIDGE_EXTENSIONS_CHANGED)]));
        }
    }

    /// Answers when `call` finishes. A failure is the command's error and a line in the log of the extension it came
    /// from; another extension's failure on the way only that line. The bridge, which makes every call, shows the
    /// failure where it matters.
    fn zed_pending(&mut self, source: Arc<Source>, cx: &mut Context<Self>, call: impl Future<Output = Reply> + 'static) -> Outcome {
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn(async move |workbench, cx| {
            let Reply { failures, result } = call.await;
            let failed = result.as_ref().err().map(|error| (source, error.clone()));
            if failed.is_some() || !failures.is_empty() {
                let _ = workbench.update(cx, |workbench, _| {
                    for (source, error) in failures.iter().chain(&failed) {
                        workbench.zed_log_failure(source, error);
                    }
                });
            }
            let _ = sender.send(result.map_err(|error| crate::commands::error_value(&error.message)));
        })
        .detach();
        Outcome::Pending(receiver)
    }

    fn zed_log_failure(&mut self, source: &Source, error: &Error) {
        let Source { id, name } = source;
        if let Some(folder) = self.window_logs_folder() {
            let file = folder.join("exthost").join(id).join(format!("{name}.log"));
            if !self.output.loggers.iter().any(|logger| logger.file == file) {
                self.output.create_logger(file.clone(), &file.to_string_lossy(), &json!({ "extensionId": id, "id": id, "name": name }));
            }
            let _ = self.output.log(&file, &[(LOG_ERROR, error.detail.clone())]);
        }
    }
}

fn request_name(kind: DebugRequestKind) -> &'static str {
    match kind {
        DebugRequestKind::Attach => "attach",
        DebugRequestKind::Launch => "launch",
    }
}

/// The settings as `zed_extensions::settings` reads them on the main thread.
struct SettingsHost<'a>(&'a Settings);

impl zed_extensions::Configuration for SettingsHost<'_> {
    fn configuration(&self, key: &str, language: Option<&str>, resource: Option<&Path>) -> Option<Value> {
        self.0.get_value(Some(key), &Overrides { override_identifier: language, resource })
    }
}

/// The additions that came, and the failures of those that did not, which Zed's host logs and leaves out.
async fn collect<F: Future<Output = Result<Option<Value>, Error>>>(calls: Vec<(Arc<Source>, F)>) -> (Vec<Value>, Vec<(Arc<Source>, Error)>) {
    let mut values = Vec::new();
    let mut failures = Vec::new();
    for (source, call) in calls {
        match call.await {
            Ok(value) => values.extend(value),
            Err(error) => failures.push((source, error)),
        }
    }
    (values, failures)
}

#[cfg(test)]
mod tests;
