//! Main-thread side of one extension host session: init data, the startup calls the
//! workbench's MainThread* actors make, and a dispatcher for requests from the host.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use config::configuration::Configuration;
use config::registry::Registry;
use config::uri::Uri;
use config::workspace::{Workspace, WorkspaceFolder};
use serde_json::{Value, json};

use crate::console::format_console_entry;
use crate::main_thread::{self, MainThread, PathOf, SendQueued, Waiting};
use crate::main_thread_configuration::MainThreadConfiguration;
use crate::main_thread_files::MainThreadFiles;
use crate::main_thread_workspace::{MainThreadWorkspace, Outgoing};
use crate::main_thread_secret_state::MainThreadSecretState;
use crate::main_thread_storage::MainThreadStorage;
use crate::rpc::{self, Arg, Message, Reply};
use crate::scan::{ScannedExtension, extension_identifier, file_uri};
use crate::utc::logs_folder_name;
use crate::{ExtensionHost, Incoming, proxy_id, proxy_name};

pub struct SessionPaths<'a> {
    pub app_root: &'a Path,
    pub user_data: &'a Path,
    pub workspace: Option<&'a Workspace>,
}

/// environmentService.windowLogsPath: <userData>/logs/<session start>/window1, one session start per process.
pub fn window_logs_path(user_data: &Path) -> PathBuf {
    static SESSION_START: OnceLock<String> = OnceLock::new();
    user_data.join("logs").join(SESSION_START.get_or_init(|| logs_folder_name(SystemTime::now()))).join("window1")
}

/// localProcessExtensionHost.ts `_performHandshake` serializes the descriptions only when the host is ready.
/// Keep the window's overrides separate from the borrowed manifests so `json!` never copies their trees.
pub struct InitData<'a> {
    pub fields: Value,
    extensions: InitExtensions<'a>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct InitExtensions<'a> {
    version_id: u32,
    all_extensions: Vec<&'a Value>,
    activation_events: serde_json::Map<String, Value>,
    my_extensions: Vec<Value>,
}

impl serde::Serialize for InitData<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;

        let fields = self.fields.as_object().expect("init data is an object");
        let mut map = serializer.serialize_map(Some(fields.len()))?;
        for (key, value) in fields {
            if key == "extensions" {
                map.serialize_entry(key, &self.extensions)?;
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

/// `IExtensionHostInitData` for a desktop window. Telemetry identifiers are placeholders the app replaces with
/// `MainThreadStorage::telemetry_info`; exthost-probe keeps them.
pub fn init_data<'a>(paths: &SessionPaths, extensions: &'a [ScannedExtension], version: &str) -> InitData<'a> {
    let descriptions: Vec<&Value> = extensions.iter().map(|e| &*e.description).collect();
    let ids: Vec<Value> = extensions.iter().map(|e| extension_identifier(&e.id)).collect();
    // ImplicitActivationEvents.createActivationEventsMap: lowercase ids, extensions without events left out.
    let mut activation_events = serde_json::Map::new();
    for extension in extensions {
        let events = crate::activation_events::read_activation_events(&extension.id, &extension.description);
        if !events.is_empty() {
            activation_events.insert(extension.id.to_lowercase(), json!(events));
        }
    }
    let workspace = paths.workspace.map(workspace_identity);
    let fields = json!({
        "version": version,
        "quality": null,
        "parentPid": std::process::id(),
        "environment": {
            "isExtensionDevelopmentDebug": false,
            "appName": crate::product_name(),
            "appHost": "desktop",
            "appRoot": file_uri(paths.app_root),
            "appLanguage": crate::language_packs::nls().language,
            "isExtensionTelemetryLoggingOnly": false,
            "appUriScheme": URL_PROTOCOL,
            "globalStorageHome": file_uri(&paths.user_data.join("User/globalStorage")),
            "workspaceStorageHome": file_uri(&paths.user_data.join("User/workspaceStorage")),
            "extensionLogLevel": [],
        },
        "workspace": workspace,
        "extensions": null, // Filled in place by Serialize to preserve wire order.
        "telemetryInfo": {
            "sessionId": "someValue.sessionId",
            "machineId": "someValue.machineId",
            "sqmId": "",
            "devDeviceId": "",
            "firstSessionDate": "",
        },
        "logLevel": 3,
        "loggers": [],
        "logsLocation": file_uri(&window_logs_path(paths.user_data).join("exthost")),
        // The local host starts EagerManualStart: the main side sends $startExtensionHost.
        "autoStart": false,
        "remote": { "isRemote": false, "authority": null, "connectionData": null },
        // A dev build (no quality) forwards console stacks; the app turns them off on a packaged stable build, extension
        // tests turn both off.
        "consoleForward": { "includeStack": true, "logNative": false },
        "uiKind": 1,
    });
    InitData { fields, extensions: InitExtensions { version_id: 1, all_extensions: descriptions, activation_events, my_extensions: ids } }
}

/// `MainThreadWorkspace.getWorkspaceData` for `$initializeWorkspace`, with the fields `init_data` gave the workspace.
/// `IStaticWorkspaceData` without folders.
fn workspace_identity(workspace: &Workspace) -> Value {
    let configuration = workspace.file.as_deref().map(file_uri);
    let untitled = workspace.file.as_deref().is_some_and(config::workspace::is_untitled_workspace);
    json!({ "id": workspace_id(workspace), "name": workspace.label(), "transient": workspace.transient, "configuration": configuration, "isUntitled": untitled })
}

/// workspace.ts `WorkbenchMode.Editor`: the port has no Agents mode, so `$initializeWorkspace` and
/// `$acceptWorkspaceData` always send this one.
pub const WORKBENCH_MODE_EDITOR: u8 = 1;

/// mainThreadWorkspace.ts `$initializeWorkspace(data, mode, trusted)`.
fn initialize_workspace_args(workspace: Option<Value>, trusted: bool) -> Vec<Value> {
    vec![workspace.unwrap_or(Value::Null), json!(WORKBENCH_MODE_EDITOR), json!(trusted)]
}

/// `IWorkspaceData` of mainThreadWorkspace.ts `getWorkspaceData` after a folder change.
pub fn workspace_data_of(workspace: &Workspace) -> Value {
    let mut data = workspace_identity(workspace);
    data["folders"] = folders_data(workspace);
    data
}

pub fn workspace_data(init: &InitData<'_>, workspace: &Workspace) -> Value {
    let mut data = init.fields["workspace"].clone();
    data["folders"] = folders_data(workspace);
    data
}

/// `IWorkspaceData.folders`: each folder's `uri`, `name` and `index` (mainThreadWorkspace.ts `getWorkspaceData`).
fn folders_data(workspace: &Workspace) -> Value {
    let folders: Vec<Value> = workspace.folders.iter().enumerate().map(|(index, folder)| json!({ "uri": folder_uri(folder), "name": folder.name, "index": index })).collect();
    json!(folders)
}

/// The `UriComponents` of the folder's `uri`. A `file` folder's path is its fs path as opened (`scan::file_uri`),
/// what the host got before folders carried a URI; another scheme's components are the URI's. On Windows the
/// `URI.file` components: `URI.revive` adds no leading `/` to `C:\a`, so its `fsPath` would keep the drive's case,
/// where `URI.file`'s and an extension's own (git's repository root) is `c:\a`.
pub fn folder_uri(folder: &WorkspaceFolder) -> Value {
    match folder.uri().scheme.as_str() {
        "file" if !cfg!(windows) => file_uri(folder.fs_path()),
        _ => folder.uri().to_json(),
    }
}

/// The folder of a `folders_data` entry read back: a `file` folder at exactly the path it was sent with.
pub fn folder_of_data(data: &Value) -> Option<WorkspaceFolder> {
    let uri = &data["uri"];
    let name = data["name"].as_str().unwrap_or_default().to_owned();
    match uri["scheme"].as_str()? {
        "file" if cfg!(windows) => Some(WorkspaceFolder::file(PathBuf::from(windows_path(uri)?), name)),
        "file" => Some(WorkspaceFolder::file(PathBuf::from(uri["path"].as_str()?), name)),
        _ => Some(WorkspaceFolder::new(Uri::from_json(uri).ok()?, name)),
    }
}

/// `uriToFsPath(uri, true)` on Windows: the drive letter keeps its case, so a folder comes back at the path it was sent with.
fn windows_path(uri: &Value) -> Option<String> {
    let path = uri["path"].as_str()?;
    let authority = uri["authority"].as_str().unwrap_or_default();
    let path = match path.strip_prefix('/') {
        _ if !authority.is_empty() => format!("//{authority}{path}"),
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') && rest.as_bytes()[0].is_ascii_alphabetic() => rest.to_owned(),
        _ => path.to_owned(),
    };
    Some(path.replace('/', "\\"))
}

/// `getWorkspaceIdentifier` for a workspace file: MD5 of the lowercased path (macOS is not Linux).
/// `getSingleFolderWorkspaceIdentifier` for a folder: MD5 of the path and the folder's birth time in
/// milliseconds, so a folder created again gets new workspace storage; a folder of another scheme: MD5 of its URI.
pub fn workspace_id(workspace: &Workspace) -> String {
    use md5::Digest;
    if let Some(file) = &workspace.file {
        let digest = md5::Md5::new().chain_update(file.to_string_lossy().to_lowercase().as_bytes()).finalize();
        return digest.iter().map(|byte| format!("{byte:02x}")).collect();
    }
    let Some(folder) = workspace.folders[0].local_path() else {
        let digest = md5::Md5::new().chain_update(workspace.folders[0].uri().to_string(false).as_bytes()).finalize();
        return digest.iter().map(|byte| format!("{byte:02x}")).collect();
    };
    let birth_time = std::fs::metadata(folder).and_then(|metadata| metadata.created()).ok();
    let millis = birth_time.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok()).map(|age| age.as_millis().to_string());
    let digest = md5::Md5::new().chain_update(folder.to_string_lossy().as_bytes()).chain_update(millis.unwrap_or_default()).finalize();
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `IConfigurationInitData` of a session without settings files: the registered defaults and their scopes.
pub fn configuration_init_data(extensions: &[ScannedExtension]) -> Value {
    let described: Vec<(&str, &Value)> = extensions.iter().map(|extension| (extension.id.as_str(), &*extension.description)).collect();
    let registry = Registry::with_extensions(&described);
    let mut configuration = Configuration::default();
    configuration.defaults = registry.default_model();
    let mut data = configuration.to_data();
    data["configurationScopes"] = registry.scopes();
    data
}

#[derive(Debug)]
pub enum CallResult {
    Ok(Reply),
    Err(Option<Value>),
}

/// What the main thread saw from the host during a session.
#[derive(Default)]
pub struct SessionLog {
    /// "Proxy.$method" -> number of requests from the host.
    pub host_calls: BTreeMap<String, u32>,
    /// Extension id -> activation error message.
    pub activation_errors: BTreeMap<String, String>,
    pub activated: Vec<String>,
    /// Lowercase ids of extensions whose activation started (`$onWillActivateExtension`).
    pub activation_started: HashSet<String>,
    pub console: Vec<String>,
}

pub struct Session {
    pub host: ExtensionHost,
    next_req: u32,
    results: HashMap<u32, CallResult>,
    /// Requests whose reply nobody takes: it is dropped when it arrives, where `results` kept one per edit (issue 116).
    unawaited: HashSet<u32>,
    pub log: SessionLog,
    /// `IExtensionDescription`s by lowercase id, for `$getExtension`.
    extensions: HashMap<String, Arc<Value>>,
    /// `ExtensionDescriptionRegistry` version the host has, raised by each `$deltaExtensions`.
    extensions_version: u64,
    /// `_allRequestedActivateEvents`.
    requested_activation_events: HashSet<String>,
    extension_tests_req: Option<u32>,
    /// The window's settings; without it the host gets the registered defaults and writes are ignored.
    pub configuration: Option<MainThreadConfiguration>,
    /// Extension state on disk; without it `globalState` and `workspaceState` start empty and are not kept.
    pub storage: Option<MainThreadStorage>,
    /// Extension secrets; without it every MainThreadSecretState call answers `undefined`.
    pub secrets: Option<MainThreadSecretState>,
    /// The disk and its watchers; without it file calls answer `undefined` and no file events reach the host.
    pub files: Option<MainThreadFiles>,
    /// Workspace search; without it `findFiles` and `findTextInFiles` answer `undefined`.
    pub workspace: Option<MainThreadWorkspace>,
    /// `isWorkspaceTrusted` for `$initializeWorkspace`; trust granted later reaches the host as `$onDidGrantWorkspaceTrust`.
    pub workspace_trusted: bool,
    forward: Option<Forward>,
    /// The workbench's handler for the MainThread* requests it answers while the session thread waits.
    pub main_thread: Option<Box<dyn MainThread>>,
    pub send_queued: Option<SendQueued>,
    waiting: Waiting,
}

/// The `req` of a `Path::Observed` call's copy, which the workbench answers nothing; the host numbers its requests from 1.
pub const OBSERVED_REQ: u32 = 0;

/// A host request the app answers later with `Session::reply` (MainThread* shapes the workbench implements).
#[derive(Debug)]
pub struct ForwardedRequest {
    pub req: u32,
    pub proxy: &'static str,
    pub method: String,
    pub args: Vec<Value>,
}

struct Forward {
    path_of: PathOf,
    send: Box<dyn FnMut(ForwardedRequest) + Send>,
    replies: std::sync::mpsc::Receiver<(u32, Result<Value, Value>)>,
    /// The ids of `ask_workbench` requests, counted down from `u32::MAX`, below which the host's ids never reach.
    asks: Vec<u32>,
    /// Answers that came while the workbench's queue was being sent: they wait for the rest of it.
    held: Vec<(u32, Result<Value, Value>)>,
}

impl Session {
    pub fn new(host: ExtensionHost) -> Self {
        Session {
            host,
            next_req: 0,
            results: HashMap::new(),
            unawaited: HashSet::new(),
            log: SessionLog::default(),
            extensions: HashMap::new(),
            extensions_version: 1,
            requested_activation_events: HashSet::new(),
            extension_tests_req: None,
            configuration: None,
            storage: None,
            secrets: None,
            files: None,
            workspace: None,
            workspace_trusted: true,
            forward: None,
            main_thread: None,
            send_queued: None,
            waiting: Waiting::default(),
        }
    }

    /// The calls the workbench makes once the handshake is done (MainThreadConfiguration,
    /// MainThreadWorkspace, MainThreadTelemetry constructors, then the extension service).
    pub fn start(&mut self, extensions: &[ScannedExtension], workspace: Option<Value>) -> anyhow::Result<()> {
        self.extensions = extensions.iter().map(|e| (e.id.to_lowercase(), e.description.clone())).collect();
        let configuration = self.configuration.as_ref().map_or_else(|| configuration_init_data(extensions), MainThreadConfiguration::configuration_data);
        self.notify("ExtHostConfiguration", "$initializeConfiguration", vec![configuration]);
        self.notify("ExtHostWorkspace", "$initializeWorkspace", initialize_workspace_args(workspace, self.workspace_trusted));
        // TelemetryLevel.NONE and supportsTelemetry = false: the port has no telemetry.
        self.notify("ExtHostTelemetry", "$initializeTelemetryLevel", vec![json!(0), json!(false), json!({ "usage": false, "error": false })]);
        // MainThreadEditorTabs sends the model on construction; an empty window has one active group with no tabs.
        self.notify("ExtHostEditorTabs", "$acceptEditorTabModel", vec![json!([{ "isActive": true, "viewColumn": 0, "groupId": 0, "tabs": [] }])]);
        if self.files.is_some() {
            for (scheme, capabilities) in [("file", files::disk::CAPABILITIES), (files::user_data::SCHEME, files::disk::CAPABILITIES), (config::service::layout::LAYOUT_SETTINGS_SCHEME, crate::main_thread_files::LAYOUT_CAPABILITIES)] {
                self.notify("ExtHostFileSystemInfo", "$acceptProviderInfos", vec![json!({ "$mid": 1, "scheme": scheme, "path": "/dummy" }), json!(capabilities)]);
            }
        }
        let delta = json!({
            "versionId": 1, "toRemove": [], "toAdd": [], "addActivationEvents": {}, "myToRemove": [], "myToAdd": [],
        });
        // No timeout, as upstream: a host paused at a breakpoint of an eager extension (`--inspect-brk-extensions`) answers once it runs on.
        match self.request("ExtHostExtensionService", "$startExtensionHost", vec![Arg::Json(delta)], None)? {
            CallResult::Ok(_) => Ok(()),
            CallResult::Err(error) => anyhow::bail!("ExtHostExtensionService.$startExtensionHost failed: {}", error.unwrap_or(Value::Null)),
        }
    }

    /// The part of a delta `_deltaExtensions` applies: `canRemoveExtension` drops ids that are unknown or whose
    /// activation started, `canAddExtension` drops extensions the host already runs and keeps no removal for.
    pub fn applicable_delta<'a>(&self, to_add: &'a [ScannedExtension], to_remove: &[String]) -> (Vec<&'a ScannedExtension>, Vec<String>) {
        let to_remove: Vec<String> = to_remove
            .iter()
            .map(|id| id.to_lowercase())
            .filter(|id| self.extensions.contains_key(id) && !self.log.activation_started.contains(id))
            .collect();
        let to_add = to_add
            .iter()
            .filter(|extension| {
                let id = extension.id.to_lowercase();
                !self.extensions.contains_key(&id) || to_remove.contains(&id)
            })
            .collect();
        (to_add, to_remove)
    }

    /// `_updateExtensionsOnExtHosts` with a delta from `applicable_delta`, then `_activateAddedExtensionIfNeeded`.
    pub fn delta_extensions(&mut self, to_add: &[&ScannedExtension], to_remove: &[String]) -> anyhow::Result<()> {
        if to_add.is_empty() && to_remove.is_empty() {
            return Ok(());
        }
        let removed: Vec<Value> = to_remove.iter().map(|id| self.extensions.remove(id).expect("applicable_delta keeps known ids")["identifier"].clone()).collect();
        let mut activation_events = serde_json::Map::new();
        for extension in to_add {
            self.extensions.insert(extension.id.to_lowercase(), extension.description.clone());
            let events = crate::activation_events::read_activation_events(&extension.id, &extension.description);
            if !events.is_empty() {
                activation_events.insert(extension.id.to_lowercase(), json!(events));
            }
        }
        self.extensions_version += 1;
        let added: Vec<Value> = to_add.iter().map(|extension| extension_identifier(&extension.id)).collect();
        let descriptions: Vec<&Value> = to_add.iter().map(|extension| &*extension.description).collect();
        let delta = json!({
            "versionId": self.extensions_version, "toRemove": removed, "toAdd": descriptions, "addActivationEvents": activation_events,
            "myToRemove": removed, "myToAdd": added,
        });
        self.call("ExtHostExtensionService", "$deltaExtensions", vec![Arg::Json(delta)], Duration::from_secs(60))?;
        for extension in to_add {
            if let Some(event) = self.activation_event_of_added(extension) {
                let reason = json!({ "startup": false, "extensionId": extension_identifier(&extension.id), "activationEvent": event });
                self.notify("ExtHostExtensionService", "$activate", vec![extension_identifier(&extension.id), reason]);
            }
        }
        Ok(())
    }

    /// `_activateAddedExtensionIfNeeded` with workspaceContains.ts `checkActivateWorkspaceContainsExtension`.
    fn activation_event_of_added(&self, extension: &ScannedExtension) -> Option<String> {
        let events = crate::activation_events::read_activation_events(&extension.id, &extension.description);
        if let Some(event) = events.iter().find(|event| self.requested_activation_events.contains(*event) || *event == "*" || *event == "onStartupFinished") {
            return Some(event.clone());
        }
        let workspace = self.workspace.as_ref()?;
        let mut globs = Vec::new();
        for event in &events {
            let Some(file_name_or_glob) = event.strip_prefix("workspaceContains:") else { continue };
            if file_name_or_glob.contains(['*', '?']) {
                globs.push(file_name_or_glob.to_owned());
            } else if workspace.file_folders().iter().any(|folder| folder.join(file_name_or_glob).exists()) {
                return Some(event.clone());
            }
        }
        (!globs.is_empty() && workspace.glob_file_exists(&globs)).then(|| format!("workspaceContains:{}", globs.join(",")))
    }

    /// Starts the test runner named in init data (`extensionTestsLocationURI`); `pump` returns false once it is done.
    pub fn execute_extension_tests(&mut self) {
        self.extension_tests_req = Some(self.send_request("ExtHostExtensionService", "$extensionTestsExecute", vec![]));
    }

    /// `IEnvironmentService.extensionTestsLocationURI` is set: the run is an extension test run.
    pub fn runs_extension_tests(&self) -> bool {
        self.extension_tests_req.is_some()
    }

    /// The exit code the app ends with after `execute_extension_tests`, as upstream's `_onExtensionHostExit`:
    /// the runner's result, 1 if it threw, or the host's own exit code if it died first.
    pub fn extension_tests_exit_code(&mut self) -> Option<i32> {
        let req = self.extension_tests_req?;
        Some(match self.results.remove(&req) {
            Some(CallResult::Ok(Reply::Json(code))) => code.as_i64().map_or(1, |code| code as i32),
            Some(CallResult::Ok(reply)) => {
                eprintln!("extension tests: unexpected result {reply:?}");
                1
            }
            Some(CallResult::Err(error)) => {
                eprintln!("extension tests failed: {}", error.map(|error| error_text(&error)).unwrap_or_default());
                1
            }
            None => {
                let status = self.host.wait().ok();
                eprintln!("extension host exited before the tests finished: {status:?}");
                status.and_then(|status| status.code()).filter(|code| *code != 0).unwrap_or(1)
            }
        })
    }

    /// Hands the requests `path_of` gives `Path::Forwarded` to `send` instead of answering them here, and a copy of the
    /// `Path::Observed` ones; `pump` sends the answers that arrive on `replies`.
    pub fn forward(&mut self, path_of: PathOf, send: impl FnMut(ForwardedRequest) + Send + 'static, replies: std::sync::mpsc::Receiver<(u32, Result<Value, Value>)>) {
        self.forward = Some(Forward { path_of, send: Box::new(send), replies, asks: Vec::new(), held: Vec::new() });
    }

    /// Asks the workbench from this side (`send` with a request no host sent) and waits for the answer while
    /// serving the host; `None` without a workbench or once the host is gone.
    pub fn ask_workbench(&mut self, proxy: &'static str, method: &str, args: Vec<Value>) -> Option<Result<Value, Value>> {
        let forward = self.forward.as_mut()?;
        let req = u32::MAX - forward.asks.len() as u32;
        forward.asks.push(req);
        (forward.send)(ForwardedRequest { req, proxy, method: method.into(), args });
        let result = loop {
            if let Some(result) = self.take_result(req) {
                break Some(result);
            }
            // The answer can wait on the workbench's own host calls (a debug memory read sends `readMemory` to the adapter).
            self.flush_main_thread();
            if !matches!(self.pump(Duration::from_millis(20)), Ok(true)) {
                break None;
            }
        };
        self.forward.as_mut().expect("set above").asks.retain(|ask| *ask != req);
        result
    }

    /// Answers a forwarded request; an error is a `SerializedError`.
    pub fn reply(&mut self, req: u32, result: Result<Value, Value>) {
        let message = match result {
            Ok(Value::Null) => Message::ReplyOk { req, value: Reply::Empty },
            // A command answering a `VSBuffer` (`_provideDocumentSemanticTokens`) replies with the buffer itself, one
            // answering a `SerializableObjectWithBuffers` (`_executeDataToNotebook`) with its JSON and buffers.
            Ok(value) => match Arg::from_value(value) {
                Arg::Buffer(bytes) => Message::ReplyOk { req, value: Reply::Buffer(bytes) },
                Arg::JsonWithBuffers { json, buffers } => Message::ReplyOk { req, value: Reply::JsonWithBuffers { json, buffers } },
                Arg::Json(value) => Message::ReplyOk { req, value: Reply::Json(value) },
                Arg::Undefined => Message::ReplyOk { req, value: Reply::Empty },
            },
            Err(error) => Message::ReplyErr { req, error: Some(error) },
        };
        self.host.send(rpc::encode(&message));
    }

    /// The host's answer to a request, once it arrived.
    pub fn take_result(&mut self, req: u32) -> Option<Result<Value, Value>> {
        Some(match self.results.remove(&req)? {
            CallResult::Ok(Reply::Json(value)) => Ok(value),
            CallResult::Ok(Reply::JsonWithBuffers { mut json, buffers }) => {
                restore_buffer_refs(&mut json, &buffers);
                Ok(json)
            }
            CallResult::Ok(Reply::Buffer(bytes)) => Ok(json!(bytes)),
            CallResult::Ok(_) => Ok(Value::Null),
            CallResult::Err(error) => Err(error.unwrap_or(Value::Null)),
        })
    }

    /// Sends a request and drops its reply.
    pub fn notify(&mut self, proxy: &str, method: &str, args: Vec<Value>) {
        let req = self.send_request(proxy, method, args.into_iter().map(Arg::from_value).collect());
        self.forget_result(req);
    }

    /// Nobody takes the reply to `req`.
    pub fn forget_result(&mut self, req: u32) {
        if self.results.remove(&req).is_none() {
            self.unawaited.insert(req);
        }
    }

    /// `notify` of a host method that takes a `CancellationToken`; `cancel` cancels it.
    pub fn notify_cancellable(&mut self, proxy: &str, method: &str, args: Vec<Value>) -> u32 {
        self.send(proxy, method, args.into_iter().map(Arg::from_value).collect(), true)
    }

    /// Cancels a request sent with `notify_cancellable`; the host still answers it, with a cancellation error.
    pub fn cancel(&mut self, req: u32) {
        self.host.send(rpc::encode(&Message::Cancel { req }));
    }

    pub fn send_request(&mut self, proxy: &str, method: &str, args: Vec<Arg>) -> u32 {
        self.send(proxy, method, args, false)
    }

    /// A request whose host method's last parameter is a `CancellationToken`: the host appends the token.
    pub fn send_cancellable_request(&mut self, proxy: &str, method: &str, args: Vec<Arg>) -> u32 {
        self.send(proxy, method, args, true)
    }

    fn send(&mut self, proxy: &str, method: &str, args: Vec<Arg>, cancellable: bool) -> u32 {
        if std::env::var_os("EXTHOST_TRACE").is_some() {
            eprintln!("main> {proxy}.{method} {args:?}");
        }
        self.next_req += 1;
        let req = self.next_req;
        if let ("$activateByEvent", Some(Arg::Json(Value::String(event)))) = (method, args.first()) {
            self.requested_activation_events.insert(event.clone());
        }
        let message = Message::Request { req, rpc_id: proxy_id(proxy), method: method.into(), args, cancellable };
        self.host.send(rpc::encode(&message));
        req
    }

    /// Sends a request and serves host requests until its reply arrives.
    pub fn call(&mut self, proxy: &str, method: &str, args: Vec<Arg>, timeout: Duration) -> anyhow::Result<Reply> {
        match self.request(proxy, method, args, Some(timeout))? {
            CallResult::Ok(reply) => Ok(reply),
            CallResult::Err(error) => anyhow::bail!("{proxy}.{method} failed: {}", error.unwrap_or(Value::Null)),
        }
    }

    /// `call` that hands back the host's error object instead of failing with it; `None` waits as long as the host
    /// is alive, as an upstream proxy call does.
    pub fn request(&mut self, proxy: &str, method: &str, args: Vec<Arg>, timeout: Option<Duration>) -> anyhow::Result<CallResult> {
        let req = self.send_request(proxy, method, args);
        let deadline = timeout.map(|timeout| Instant::now() + timeout);
        loop {
            if let Some(result) = self.results.remove(&req) {
                return Ok(result);
            }
            let left = match deadline {
                Some(deadline) => deadline.checked_duration_since(Instant::now()).ok_or_else(|| anyhow::anyhow!("{proxy}.{method} timed out"))?,
                None => Duration::from_secs(60),
            };
            if !self.pump(left)? {
                anyhow::bail!("extension host exited during {proxy}.{method}");
            }
        }
    }

    /// A request whose host method takes a `CancellationToken`, cancelled after `timeout` (`raceCancellation`):
    /// `None` once cancelled or when the host is gone.
    pub fn request_cancellable(&mut self, proxy: &str, method: &str, args: Vec<Value>, timeout: Duration) -> Option<CallResult> {
        let req = self.send(proxy, method, args.into_iter().map(Arg::from_value).collect(), true);
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(result) = self.results.remove(&req) {
                return Some(result);
            }
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                self.host.send(rpc::encode(&Message::Cancel { req }));
                return None;
            };
            match self.pump(left) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(error) => {
                    eprintln!("[exthost] {proxy}.{method}: {error:#}");
                    return None;
                }
            }
        }
    }

    /// Handles one incoming message, waiting up to `timeout`. Returns false once the host is gone or the extension tests are done.
    pub fn pump(&mut self, mut timeout: Duration) -> anyhow::Result<bool> {
        for event in self.files.as_mut().map(MainThreadFiles::take_events).unwrap_or_default() {
            self.notify("ExtHostFileSystemEventService", "$onFileEvent", vec![event]);
        }
        for outgoing in self.workspace.as_mut().map(MainThreadWorkspace::take_outgoing).unwrap_or_default() {
            match outgoing {
                Outgoing::TextSearchResult(args) => self.notify("ExtHostWorkspace", "$handleTextSearchResult", args),
                Outgoing::Reply(reply) => self.host.send(rpc::encode(&reply)),
            }
        }
        if let Some(forward) = &mut self.forward {
            let mut answered = std::mem::take(&mut forward.held);
            answered.extend(forward.replies.try_iter());
            let asks = forward.asks.clone();
            // What the workbench queued before answering reaches the host first (a notebook editor before its id). Inside
            // a flush (a file system call of a queued message pumps) the rest of the queue is not sent yet: the answers wait.
            if self.waiting.busy {
                let (asked, held) = answered.into_iter().partition(|(req, _)| asks.contains(req));
                answered = asked;
                self.forward.as_mut().expect("matched above").held = held;
            } else if !answered.is_empty() {
                self.flush_main_thread();
            }
            let has_answers = !answered.is_empty();
            for (req, result) in answered {
                if !asks.contains(&req) {
                    self.reply(req, result);
                    continue;
                }
                let result = match result {
                    Ok(value) => CallResult::Ok(Reply::Json(value)),
                    Err(error) => CallResult::Err(Some(error)),
                };
                self.results.insert(req, result);
            }
            // The caller looks before it waits: this was its answer, or its answer came while the flush called the host.
            if has_answers {
                return Ok(self.extension_tests_running());
            }
            // Held answers go out on a later pump, which no message wakes.
            if self.forward.as_ref().is_some_and(|forward| !forward.held.is_empty()) {
                timeout = timeout.min(Duration::from_millis(20));
            }
        }
        let Some(incoming) = self.host.recv_timeout(timeout) else { return Ok(true) };
        let bytes = match incoming {
            Incoming::Message(bytes) => bytes,
            Incoming::Closed => return Ok(false),
            Incoming::Wake => return Ok(true),
        };
        match rpc::decode(&bytes)? {
            Message::Request { req, rpc_id, method, args, .. } if proxy_name(rpc_id) == "MainThreadConfiguration" && self.configuration.is_some() => {
                self.host.send(rpc::encode(&Message::Acknowledged { req }));
                *self.log.host_calls.entry(format!("MainThreadConfiguration.{method}")).or_default() += 1;
                let configuration = self.configuration.as_mut().expect("checked by the match guard");
                let request = configuration.write_request(&method, &args);
                // The workbench writes it, so its own onDidChangeConfiguration listeners run and it tells the host.
                let reply = match self.ask_workbench("workbench", "updateConfiguration", vec![request]) {
                    Some(Ok(_)) => Message::ReplyOk { req, value: Reply::Empty },
                    Some(Err(error)) => crate::main_thread_configuration::error_reply(req, error["message"].as_str().unwrap_or_default()),
                    None => {
                        let (change, reply) = self.configuration.as_mut().expect("checked by the match guard").serve(req, &method, &args);
                        if let Some(args) = change {
                            self.notify("ExtHostConfiguration", "$acceptConfigurationChanged", args);
                        }
                        reply
                    }
                };
                // The change reaches the host before the reply, as upstream's change event fires before the update resolves.
                self.flush_main_thread();
                self.host.send(rpc::encode(&reply));
            }
            Message::Request { req, rpc_id, method, args, .. } if proxy_name(rpc_id) == "MainThreadSecretState" && self.secrets.is_some() => {
                self.host.send(rpc::encode(&Message::Acknowledged { req }));
                *self.log.host_calls.entry(format!("MainThreadSecretState.{method}")).or_default() += 1;
                let (change, reply) = self.secrets.as_mut().expect("checked by the match guard").serve(req, &method, &args);
                // secretStorageService fires onDidChangeSecret while the write is still pending.
                if let Some(key) = change {
                    self.notify("ExtHostSecretState", "$onDidChangePassword", vec![key]);
                }
                self.host.send(rpc::encode(&reply));
            }
            Message::Request { req, rpc_id, method, args, .. }
                if matches!(proxy_name(rpc_id), "MainThreadFileSystem" | "MainThreadFileSystemEventService") && self.files.is_some() =>
            {
                self.host.send(rpc::encode(&Message::Acknowledged { req }));
                *self.log.host_calls.entry(format!("{}.{method}", proxy_name(rpc_id))).or_default() += 1;
                let reply = crate::main_thread_files::serve(self, req, &method, &args);
                self.host.send(rpc::encode(&reply));
            }
            Message::Request { req, rpc_id, method, args, .. } if proxy_name(rpc_id) == "MainThreadBulkEdits" && self.files.is_some() => {
                self.host.send(rpc::encode(&Message::Acknowledged { req }));
                *self.log.host_calls.entry(format!("MainThreadBulkEdits.{method}")).or_default() += 1;
                let reply = crate::main_thread_bulk_edits::serve(self, req, &method, &args);
                self.host.send(rpc::encode(&reply));
            }
            Message::Request { req, rpc_id, method, args, .. }
                if proxy_name(rpc_id) == "MainThreadWorkspace" && MainThreadWorkspace::serves(&method) && self.workspace.is_some() =>
            {
                self.host.send(rpc::encode(&Message::Acknowledged { req }));
                *self.log.host_calls.entry(format!("MainThreadWorkspace.{method}")).or_default() += 1;
                self.workspace.as_mut().expect("checked by the match guard").start(req, &method, &args);
            }
            Message::Request { req, rpc_id, method, args, .. } => {
                self.host.send(rpc::encode(&Message::Acknowledged { req }));
                let proxy = proxy_name(rpc_id);
                let Some(forward) = self.forward.as_mut() else {
                    self.serve(req, rpc_id, method, args);
                    return Ok(self.extension_tests_running());
                };
                match (forward.path_of)(proxy, &method) {
                    Some(main_thread::Path::Forwarded) => {
                        *self.log.host_calls.entry(format!("{proxy}.{method}")).or_default() += 1;
                        if std::env::var_os("EXTHOST_TRACE").is_some() {
                            eprintln!("forward> {proxy}.{method} {args:?}");
                        }
                        let args = args.into_iter().map(forwarded_arg).collect();
                        (forward.send)(ForwardedRequest { req, proxy, method, args });
                        return Ok(true);
                    }
                    Some(main_thread::Path::Observed) => {
                        let args = args.iter().cloned().map(forwarded_arg).collect();
                        (forward.send)(ForwardedRequest { req: OBSERVED_REQ, proxy, method: method.clone(), args });
                    }
                    Some(main_thread::Path::Blocking) | None => {}
                }
                self.serve(req, rpc_id, method, args);
            }
            Message::ReplyOk { req, value } => {
                if !self.unawaited.remove(&req) {
                    self.results.insert(req, CallResult::Ok(value));
                }
            }
            Message::ReplyErr { req, error } => {
                if !self.unawaited.remove(&req) {
                    self.results.insert(req, CallResult::Err(error));
                }
            }
            // A cancelled search or forwarded request; each side ignores a req it does not own.
            Message::Cancel { req } => {
                if let Some(workspace) = &self.workspace {
                    workspace.cancel(req);
                }
                if let Some(forward) = self.forward.as_mut() {
                    (forward.send)(ForwardedRequest { req, proxy: "", method: "$cancel".into(), args: Vec::new() });
                }
            }
            Message::Acknowledged { .. } => {}
        }
        Ok(self.extension_tests_running())
    }

    fn extension_tests_running(&self) -> bool {
        self.extension_tests_req.is_none_or(|req| !self.results.contains_key(&req))
    }

    /// Lets the workbench handler answer first; requests arriving while it calls the host wait for it.
    fn serve(&mut self, req: u32, rpc_id: u8, method: String, args: Vec<Arg>) {
        if self.waiting.busy {
            self.waiting.requests.push_back((req, rpc_id, method, args));
            return;
        }
        let proxy = proxy_name(rpc_id);
        let handled = match self.main_thread.take() {
            Some(mut main_thread) => {
                self.waiting.busy = true;
                let handled = main_thread.handle(self, proxy, &method, &args);
                main_thread.flush(self);
                self.waiting.busy = false;
                self.main_thread = Some(main_thread);
                handled
            }
            None => None,
        };
        let message = match handled {
            Some(Ok(value)) => Message::ReplyOk { req, value },
            Some(Err(error)) => Message::ReplyErr { req, error: Some(error) },
            None if proxy == "MainThreadLocalization" => {
                let values: Vec<Value> = args.iter().map(|arg| if let Arg::Json(value) = arg { value.clone() } else { Value::Null }).collect();
                match crate::language_packs::serve_localization(&method, &values) {
                    Ok(Value::Null) => Message::ReplyOk { req, value: Reply::Empty },
                    Ok(value) => Message::ReplyOk { req, value: Reply::Json(value) },
                    Err(error) => Message::ReplyErr { req, error: Some(error) },
                }
            }
            None => Message::ReplyOk { req, value: self.handle_host_request(proxy, &method, &args) },
        };
        self.host.send(rpc::encode(&message));
        if let Some((req, rpc_id, method, args)) = self.waiting.requests.pop_front() {
            self.serve(req, rpc_id, method, args);
        }
    }

    /// How long the session's own loop waits for its host: until a message or a `Waker` comes, or 20 ms while host
    /// requests wait for their turn or the workbench may cancel one.
    pub fn idle_timeout(&self) -> Duration {
        let polls = !self.waiting.requests.is_empty() || self.main_thread.as_ref().is_some_and(|main_thread| main_thread.polls());
        if polls { Duration::from_millis(20) } else { Duration::MAX }
    }

    /// Sends what the workbench queued for the host; host requests arriving meanwhile wait, as in `serve`.
    pub fn flush_main_thread(&mut self) {
        if self.waiting.busy {
            // The running flush may wait for this request: a save, for the edit of a listener. Its changes reach the
            // host before its reply all the same.
            if let Some(mut send) = self.send_queued.take() {
                send(self);
                self.send_queued = Some(send);
            }
            return;
        }
        if let Some(mut main_thread) = self.main_thread.take() {
            self.waiting.busy = true;
            main_thread.flush(self);
            self.waiting.busy = false;
            self.main_thread = Some(main_thread);
        }
        if let Some((req, rpc_id, method, args)) = self.waiting.requests.pop_front() {
            self.serve(req, rpc_id, method, args);
        }
    }

    /// Host console, errors and logger lines go to stderr, the port's log.
    fn handle_host_request(&mut self, proxy: &str, method: &str, args: &[Arg]) -> Reply {
        *self.log.host_calls.entry(format!("{proxy}.{method}")).or_default() += 1;
        if std::env::var_os("EXTHOST_TRACE").is_some() {
            eprintln!("host> {proxy}.{method} {args:?}");
        }
        let arg = |index: usize| match args.get(index) {
            Some(Arg::Json(value)) => value.clone(),
            _ => Value::Null,
        };
        match (proxy, method) {
            ("MainThreadConsole", "$logExtensionHostMessage") => {
                let message = arg(0);
                let text = format_console_entry(&message);
                eprintln!("{text}");
                self.log.console.push(format!("[{}] {text}", message["severity"].as_str().unwrap_or("log")));
            }
            ("MainThreadErrors", "$onUnexpectedError") => {
                let text = error_text(&arg(0));
                eprintln!("[exthost] unexpected error: {text}");
                self.log.console.push(format!("[unexpected] {text}"));
            }
            ("MainThreadLogger", "$log") => {
                let file = arg(0)["path"].as_str().unwrap_or_default().to_owned();
                for entry in arg(1).as_array().into_iter().flatten() {
                    eprintln!("[{file}] [{}] {}", log_level_name(&entry[0]), entry[1].as_str().unwrap_or_default());
                }
            }
            ("MainThreadExtensionService", "$getExtension") => {
                let id = arg(0).as_str().unwrap_or_default().to_lowercase();
                return self.extensions.get(&id).map_or(Reply::Empty, |description| Reply::Json(Value::clone(description)));
            }
            // The port has no browser: a URI is already what the host can load.
            ("MainThreadExtensionService", "$asBrowserUri") => return Reply::Json(arg(0)),
            ("MainThreadExtensionService", "$onWillActivateExtension") => {
                self.log.activation_started.insert(arg(0)["value"].as_str().unwrap_or_default().to_lowercase());
            }
            ("MainThreadExtensionService", "$onDidActivateExtension") => {
                self.log.activated.push(arg(0)["value"].as_str().unwrap_or_default().to_owned());
            }
            ("MainThreadExtensionService", "$onExtensionRuntimeError") => {
                eprintln!("[exthost] [{}] {}", arg(0)["value"].as_str().unwrap_or_default(), error_text(&arg(1)));
            }
            ("MainThreadExtensionService", "$onExtensionActivationError") => {
                let id = arg(0)["value"].as_str().unwrap_or_default().to_owned();
                let message = arg(1)["message"].as_str().map(str::to_owned).unwrap_or_else(|| arg(1).to_string());
                eprintln!("[exthost] activating {id} failed: {message}");
                self.log.activation_errors.insert(id, message);
            }
            ("MainThreadStorage", _) if self.storage.is_some() => return self.storage.as_mut().expect("checked by the match guard").serve(method, args),
            // A session without a window; the workbench answers with its window's focus.
            ("MainThreadWindow", "$getInitialState") => return Reply::Json(json!({ "isFocused": true, "isActive": true })),
            ("MainThreadUrls", "$createAppUri") => return Reply::Json(app_uri(&arg(0))),
            // product.json has no `enableTelemetry`: upstream's NullTelemetryService drops extension events, and so does the port.
            ("MainThreadTelemetry", "$publicLog" | "$publicLog2") => {}
            // A session without a window has no models and no tools; there the workbench answers. No sign-in and no chat: these APIs stay
            // callable and report nothing.
            ("MainThreadLanguageModelTools", "$getTools")
            | ("MainThreadAuthentication", "$getAccounts")
            | ("MainThreadLanguageModels", "$selectChatModels")
            | (
                "MainThreadChatAgents2",
                "$provideCustomAgents" | "$provideInstructions" | "$provideSkills" | "$provideSlashCommands" | "$provideHooks" | "$providePlugins",
            ) => return Reply::Json(json!([])),
            _ => {}
        }
        // Every other MainThread* method answers `undefined`: port/notes.md says why per method, port/ledger/units/mainthread.md lists the ones still to port as gaps of their MainThread* rows.
        Reply::Empty
    }
}

/// product.json `urlProtocol`.
pub const URL_PROTOCOL: &str = "knoxcoder";

/// urlService.ts `NativeURLService.create`: the uri with the product's scheme.
pub fn app_uri(uri: &Value) -> Value {
    let text = |key: &str| uri[key].as_str().unwrap_or_default().to_owned();
    let (authority, mut path) = (text("authority"), text("path"));
    // URI validation requires a path if there is an authority
    if !authority.is_empty() && !path.is_empty() && !path.starts_with('/') {
        path.insert(0, '/');
    }
    json!({ "$mid": 1, "scheme": URL_PROTOCOL, "authority": authority, "path": path, "query": text("query"), "fragment": text("fragment") })
}

/// A forwarded argument as JSON: a `VSBuffer` becomes the array of its bytes, also where a `{"$$ref$$": i}` stands for one.
fn arg_value(arg: Arg) -> Value {
    match arg {
        Arg::Json(value) => value,
        Arg::JsonWithBuffers { mut json, buffers } => {
            restore_buffer_refs(&mut json, &buffers);
            json
        }
        Arg::Buffer(buffer) => json!(buffer),
        Arg::Undefined => Value::Null,
    }
}

pub fn restore_buffer_refs(value: &mut Value, buffers: &[Vec<u8>]) {
    if let Some(buffer) = value.get("$$ref$$").and_then(Value::as_u64).and_then(|index| buffers.get(index as usize)) {
        *value = json!(buffer);
        return;
    }
    match value {
        Value::Object(map) => map.values_mut().for_each(|value| restore_buffer_refs(value, buffers)),
        Value::Array(items) => items.iter_mut().for_each(|value| restore_buffer_refs(value, buffers)),
        _ => {}
    }
}

/// A forwarded request's argument; a `VSBuffer` (mainThreadWebviews.ts `$postMessage` buffers) travels as
/// `{"$vsbuffer": <base64>}` in the JSON the app reads.
fn forwarded_arg(arg: Arg) -> Value {
    match arg {
        Arg::Buffer(bytes) => json!({ VSBUFFER_KEY: STANDARD.encode(bytes) }),
        arg => arg_value(arg),
    }
}

pub use crate::rpc::VSBUFFER_KEY;

/// A `SerializedError` (or any thrown value) as one string: its stack, else its message.
fn error_text(error: &Value) -> String {
    error["stack"].as_str().or(error["message"].as_str()).map_or_else(|| error.to_string(), str::to_owned)
}

/// `LogLevel` of platform/log/common/log.ts.
pub fn log_level_name(level: &Value) -> &'static str {
    match level.as_u64() {
        Some(0) => "off",
        Some(1) => "trace",
        Some(2) => "debug",
        Some(3) => "info",
        Some(4) => "warning",
        _ => "error",
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// workspaces.test.ts 'workspace identifiers are stable' (the local workspace file).
    #[test]
    fn workspace_file_identifiers_are_stable() {
        let workspace = Workspace { file: Some(PathBuf::from("/hello/test")), folders: Vec::new(), transient: false };
        assert_eq!(workspace_id(&workspace), "e36736311be12ff6d695feefe415b3e8");
        let upper = Workspace { file: Some(PathBuf::from("/Hello/Test")), ..workspace };
        assert_eq!(workspace_id(&upper), "e36736311be12ff6d695feefe415b3e8", "macOS paths are compared ignoring case");
    }

    /// workspaces.ts `getSingleFolderWorkspaceIdentifier`: a folder of another scheme is the MD5 of its URI string,
    /// without a stat of the disk (workspaces.test.ts 'workspace identifiers are stable', single folder of another scheme).
    #[test]
    fn a_folder_of_another_scheme_is_identified_by_its_uri() {
        let uri = config::uri::Uri::parse("vscode-vfs://github/hello/test").unwrap();
        let workspace = Workspace { file: None, folders: vec![config::workspace::WorkspaceFolder::new(uri, "test".into())], transient: false };
        assert_eq!(workspace_id(&workspace), "1673cd134fab499ee7be62c30c928905");
    }

    #[test]
    fn forwarded_buffers_become_byte_arrays() {
        let arg = Arg::JsonWithBuffers { json: json!([{ "type": "output", "output": {"$$ref$$": 0} }]), buffers: vec![vec![104, 105]] };
        assert_eq!(arg_value(arg), json!([{ "type": "output", "output": [104, 105] }]));
        assert_eq!(arg_value(Arg::Buffer(vec![1])), json!([1]));
    }

    #[test]
    fn app_uris_take_the_product_scheme() {
        let uri = json!({ "scheme": "vscode", "authority": "pub.ext", "path": "callback", "query": "a=1" });
        assert_eq!(app_uri(&uri), json!({ "$mid": 1, "scheme": "knoxcoder", "authority": "pub.ext", "path": "/callback", "query": "a=1", "fragment": "" }));
    }

    /// 1.150.0 mainThreadWorkspace.ts: `$initializeWorkspace(data, mode, trusted)`, the mode always `WorkbenchMode.Editor`.
    #[test]
    fn initialize_workspace_data_sends_the_editor_mode_before_trust() {
        assert_eq!(initialize_workspace_args(None, true), [Value::Null, json!(1), json!(true)]);
    }

    #[test]
    fn init_data_borrows_only_this_windows_manifests_in_scan_order() {
        let paths = SessionPaths { app_root: Path::new("/app"), user_data: Path::new("/user"), workspace: None };
        let extensions = [
            ScannedExtension { id: "Pub.Z".into(), location: PathBuf::new(), description: json!({ "main": "./index.js", "activationEvents": ["onUri"], "displayName": "Z \"quoted\"\n🦀" }).into() },
            ScannedExtension { id: "pub.a".into(), location: PathBuf::new(), description: json!({ "name": "a" }).into() },
        ];
        let mut init = init_data(&paths, &extensions, "1.151.0");
        init.fields["environment"]["isExtensionDevelopmentDebug"] = json!(true);
        init.fields["consoleForward"]["includeStack"] = json!(false);
        for (index, extension) in extensions.iter().enumerate() {
            assert!(std::ptr::eq(init.extensions.all_extensions[index], extension.description.as_ref()));
        }
        let mut expected = init.fields.clone();
        expected["extensions"] = json!({
            "versionId": 1,
            "allExtensions": [&*extensions[0].description, &*extensions[1].description],
            "activationEvents": { "pub.z": ["onUri:pub.z"] },
            "myExtensions": [extension_identifier("Pub.Z"), extension_identifier("pub.a")],
        });
        assert_eq!(serde_json::to_vec(&init).unwrap(), serde_json::to_vec(&expected).unwrap());

        let other = serde_json::to_value(init_data(&paths, &extensions[1..], "1.151.0")).unwrap();
        assert_eq!(other["extensions"]["allExtensions"], json!([&*extensions[1].description]));
        assert_eq!(other["extensions"]["myExtensions"], json!([extension_identifier("pub.a")]));
        assert_eq!(other["extensions"]["activationEvents"], json!({}));
    }

    #[test]
    fn workspace_data_lists_every_folder() {
        let file = std::env::temp_dir().join(format!("session-test-{}.code-workspace", std::process::id()));
        std::fs::write(&file, r#"{ "folders": [{ "path": "a" }, { "path": "b", "name": "Second" }] }"#).unwrap();
        let workspace = Workspace::from_file(file.clone());
        let paths = SessionPaths { app_root: Path::new("/app"), user_data: Path::new("/user"), workspace: Some(&workspace) };
        let init = init_data(&paths, &[], "1.147.0");
        assert_eq!(init.fields["environment"]["appName"], "KnoxCoder");
        let name = format!("session-test-{} (Workspace)", std::process::id());
        assert_eq!(init.fields["workspace"]["name"], name);
        assert_eq!(init.fields["workspace"]["configuration"], file_uri(&file));
        let data = workspace_data(&init, &workspace);
        assert_eq!(data["folders"][1]["name"], "Second");
        assert_eq!(data["folders"][1]["index"], 1);
        assert_eq!(data["folders"][0]["uri"], folder_uri(&WorkspaceFolder::file(file.parent().unwrap().join("a"), String::new())));
        let folders: Vec<WorkspaceFolder> = data["folders"].as_array().unwrap().iter().filter_map(folder_of_data).collect();
        assert_eq!(folders, workspace.folders, "the folders read back from their data are the workspace's");
        let vfs = WorkspaceFolder::new(Uri::parse("vscode-vfs://github/home/p").unwrap(), "p".into());
        let vfs_workspace = Workspace { file: None, folders: vec![vfs.clone()], transient: false };
        for data in [workspace_data(&init, &vfs_workspace), workspace_data_of(&vfs_workspace)] {
            assert_eq!(data["folders"][0]["uri"], vfs.uri().to_json(), "a folder of another scheme goes with its components");
            assert_eq!(folder_of_data(&data["folders"][0]), Some(vfs.clone()));
        }
        // `//host/share` is a UNC path to `URI.file` (authority `host`); off Windows the host gets the fs path as opened.
        let unc = WorkspaceFolder::file(PathBuf::from("//host/share/p"), "p".into());
        let data = workspace_data_of(&Workspace { file: None, folders: vec![unc.clone()], transient: false });
        let sent = if cfg!(windows) { json!({ "$mid": 1, "scheme": "file", "authority": "host", "path": "/share/p", "query": "", "fragment": "" }) } else { file_uri(Path::new("//host/share/p")) };
        assert_eq!(data["folders"][0]["uri"], sent, "a file folder goes with its fs path, on Windows as URI.file");
        assert_eq!(folder_of_data(&data["folders"][0]), Some(unc), "and reads back as the same file folder");
        std::fs::remove_file(file).unwrap();
    }

    /// workspaceContains.ts: an added extension activates on a file of a `file` folder, not on one at the same path
    /// of a folder of another scheme.
    #[test]
    fn workspace_contains_looks_in_file_folders_only() {
        let dir = std::env::temp_dir().join(format!("session-contains-{}", std::process::id()));
        let (vfs_root, local_root) = (dir.join("vfs"), dir.join("local"));
        std::fs::create_dir_all(&vfs_root).unwrap();
        std::fs::create_dir_all(&local_root).unwrap();
        std::fs::write(vfs_root.join("marker.json"), "{}").unwrap();
        let vfs = Uri::new("vscode-vfs", "github", &Uri::file(&vfs_root.to_string_lossy()).path, "", "").unwrap();
        let folders = vec![WorkspaceFolder::new(vfs, "vfs".into()), WorkspaceFolder::file(local_root.clone(), "local".into())];
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
        let (host, _peer) = ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        session.workspace = Some(crate::main_thread_workspace::MainThreadWorkspace::new(folders, settings, Path::new("/app"), crate::Inbox::default().waker()));
        let extension = ScannedExtension { id: "pub.marker".into(), location: dir.clone(), description: json!({ "main": "./out/extension.js", "activationEvents": ["workspaceContains:marker.json"] }).into() };
        assert_eq!(session.activation_event_of_added(&extension), None, "the vscode-vfs folder's path is not searched on this disk");
        std::fs::write(local_root.join("marker.json"), "{}").unwrap();
        assert_eq!(session.activation_event_of_added(&extension).as_deref(), Some("workspaceContains:marker.json"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The workbench answers only once its queued host call went out (a debug memory read's `readMemory`), so the
    /// asking side must flush the workbench's queue while it waits.
    #[test]
    fn ask_workbench_sends_the_workbench_host_calls_while_it_waits() {
        struct AnswersOnFlush {
            asked: std::sync::Arc<std::sync::Mutex<Option<u32>>>,
            replies: std::sync::mpsc::Sender<(u32, Result<Value, Value>)>,
        }
        impl MainThread for AnswersOnFlush {
            fn handle(&mut self, _: &mut Session, _: &str, _: &str, _: &[Arg]) -> Option<Result<Reply, Value>> {
                None
            }
            fn flush(&mut self, _: &mut Session) {
                if let Some(req) = self.asked.lock().unwrap().take() {
                    self.replies.send((req, Ok(json!("answered")))).unwrap();
                }
            }
        }

        let (host, _peer) = ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        let asked = std::sync::Arc::new(std::sync::Mutex::new(None));
        let (replies, workbench_replies) = std::sync::mpsc::channel();
        session.forward(|_, _| None, { let asked = asked.clone(); move |request| *asked.lock().unwrap() = Some(request.req) }, workbench_replies);
        session.main_thread = Some(Box::new(AnswersOnFlush { asked, replies }));
        let (done, answer) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(session.ask_workbench("workbench", "debugMemory", Vec::new())).unwrap());
        assert_eq!(answer.recv_timeout(std::time::Duration::from_secs(5)).expect("ask_workbench hung"), Some(Ok(json!("answered"))));
    }

    /// The answer of a request can come while the request's own pump sends the workbench's queue, whose work calls the
    /// host, too. The request then ends at once, not with the next message.
    #[test]
    fn a_request_sees_the_answer_that_came_during_a_flush() {
        struct CallsOnFlush;
        impl MainThread for CallsOnFlush {
            fn handle(&mut self, _: &mut Session, _: &str, _: &str, _: &[Arg]) -> Option<Result<Reply, Value>> {
                None
            }
            fn flush(&mut self, session: &mut Session) {
                session.request("ExtHostFileSystem", "$stat", Vec::new(), Some(Duration::from_secs(5))).unwrap();
            }
        }

        let (host, mut peer) = ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        let (replies, workbench_replies) = std::sync::mpsc::channel();
        session.forward(|_, _| None, |_| {}, workbench_replies);
        session.main_thread = Some(Box::new(CallsOnFlush));
        replies.send((7, Ok(Value::Null))).unwrap();
        for (id, req) in [(1, session.next_req + 1), (2, session.next_req + 2)] {
            let mut bytes = Vec::new();
            crate::frame::encode_frame(&crate::frame::Frame { kind: crate::frame::FrameType::Regular, id, ack: 0, data: rpc::encode(&Message::ReplyOk { req, value: Reply::Empty }) }, &mut bytes);
            std::io::Write::write_all(&mut peer, &bytes).unwrap();
        }
        let started = Instant::now();
        session.request("ExtHostFileSystem", "$readFile", Vec::new(), Some(Duration::from_secs(10))).unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    // Issue 116: the reply to every model change the workbench sent stayed in `results`.
    #[test]
    fn replies_nobody_takes_are_dropped() {
        let (host, mut peer) = ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        session.notify("ExtHostDocuments", "$acceptModelChanged", Vec::new());
        let forgotten = session.send_request("ExtHostDocuments", "$acceptModelSaved", Vec::new());
        session.forget_result(forgotten);
        let taken = session.send_request("ExtHostCommands", "$executeContributedCommand", Vec::new());
        for (id, req) in [1, 2, 3].into_iter().zip([forgotten - 1, forgotten, taken]) {
            let mut bytes = Vec::new();
            crate::frame::encode_frame(&crate::frame::Frame { kind: crate::frame::FrameType::Regular, id, ack: 0, data: rpc::encode(&Message::ReplyOk { req, value: Reply::Empty }) }, &mut bytes);
            std::io::Write::write_all(&mut peer, &bytes).unwrap();
        }
        while !session.results.contains_key(&taken) {
            assert!(session.pump(Duration::from_secs(5)).unwrap());
        }
        assert_eq!(session.results.len(), 1);
        assert!(session.unawaited.is_empty());
    }
}
