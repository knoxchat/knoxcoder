//! MainThreadFileSystem and MainThreadFileSystemEventService (workbench/api/browser/mainThreadFileSystem.ts,
//! mainThreadFileSystemEventService.ts): `vscode.workspace.fs` over the disk and the providers extensions register,
//! and the changes of the workspace folder, of extension watchers and of extension providers (`$onFileEvent`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::configuration::Overrides;
use config::service::Settings;
use files::disk::Disk;
use files::operations::{FileOperation, SourceTarget, UndoInfo, WorkingCopyFiles};
use files::user_data::FileUserDataProvider;
use files::watcher::{Change, ChangeType, FileChanges, FileChangesSubscription, OnError, Watcher};
use files::{FileError, FileSystem, Mode, Resource, Stat};
use serde_json::{Value, json};

use crate::rpc::{Arg, Message, Reply};
use crate::{Waker, WakingSender};
use crate::scan::{ScannedExtension, file_uri};
use crate::session::{CallResult, Session};
use crate::settings_file_system;
use config::service::layout::{LAYOUT_SETTINGS_SCHEME, layout_id};

/// layoutSettingsFileSystemProvider.ts FileReadWrite | PathCaseSensitive.
pub const LAYOUT_CAPABILITIES: u32 = files::PATH_CASE_SENSITIVE | 2;

/// debug.ts `DEBUG_MEMORY_SCHEME`: the workbench's DebugMemoryFileSystemProvider.
pub const DEBUG_MEMORY_SCHEME: &str = "vscode-debug-memory";

/// The correlated session, if any, the scheme the changes are reported under, and the disk changes.
type Events = (Option<u64>, &'static str, Vec<Change>);

#[derive(Clone, Copy)]
struct ExtensionProvider {
    handle: u64,
    capabilities: u32,
}

struct WorkspaceFileWatch {
    path: PathBuf,
    has_fallback: bool,
}

pub struct MainThreadFiles {
    /// Extensions' uncorrelated watches outside the workspace folders; `None` when the system refused a watcher
    /// (inotify `max_user_instances`), and the session goes on unwatched.
    watcher: Option<Watcher>,
    /// The window's workspace changes (`FileChanges`), forwarded as uncorrelated `file` events.
    workspace_changes: FileChangesSubscription,
    /// Flat requests, which reuse the workspace stream while it covers them, retained until `$unwatch`.
    reused: HashMap<u64, WorkspaceFileWatch>,
    /// Correlated extension watchers and `vscode-userdata` watchers each get their own, so their events carry the
    /// session and the scheme.
    correlated: HashMap<u64, Watcher>,
    sender: WakingSender<Events>,
    receiver: Receiver<Events>,
    /// `RemoteFileSystemProvider`s by scheme.
    providers: HashMap<String, ExtensionProvider>,
    /// Watch session -> handle of the extension provider that watches it.
    provider_watches: HashMap<u64, u64>,
    /// Schemes some extension activates on (`onFileSystem:<scheme>`), and those already requested
    /// (`ExtensionHostManager._cachedActivationEvents`).
    activation_schemes: HashSet<String>,
    activated_schemes: HashSet<String>,
    settings: Arc<Mutex<Settings>>,
    /// The workbench's fileService.ts `onDidWatchError`, which every watcher here reports to.
    on_error: OnError,
}

impl MainThreadFiles {
    /// mainThreadFileSystemEventService.ts: the workspace's changes are the window's (`workspace_changes`, which the
    /// workbench's workspace watcher publishes), forwarded as `$onFileEvent`; the session watches only
    /// what extensions ask for besides.
    pub fn new(workspace_changes: &FileChanges, extensions: &[ScannedExtension], settings: Arc<Mutex<Settings>>, waker: Waker, on_error: OnError) -> Self {
        let (sender, receiver) = channel();
        let sender = WakingSender::new(sender, waker);
        let workspace_sender = sender.clone();
        let subscription = workspace_changes.subscribe(move |changes| {
            let _ = workspace_sender.send((None, "file", changes.to_vec()));
        });
        let uncorrelated_sender = sender.clone();
        let watcher = Watcher::new(move |changes| {
            let _ = uncorrelated_sender.send((None, "file", changes));
        });
        // A refused watcher does not end the session (issue 105).
        let watcher = match watcher {
            Ok(watcher) => {
                watcher.on_error(on_error.clone());
                Some(watcher)
            }
            Err(error) => {
                eprintln!("[File Watcher] {error}");
                None
            }
        };
        let mut activation_schemes = HashSet::new();
        for extension in extensions {
            for event in extension.description["activationEvents"].as_array().into_iter().flatten() {
                if let Some(scheme) = event.as_str().and_then(|event| event.strip_prefix("onFileSystem:")) {
                    activation_schemes.insert(scheme.to_owned());
                }
            }
        }
        MainThreadFiles {
            watcher,
            workspace_changes: subscription,
            reused: HashMap::new(),
            correlated: HashMap::new(),
            sender,
            receiver,
            providers: HashMap::new(),
            provider_watches: HashMap::new(),
            activation_schemes,
            activated_schemes: HashSet::new(),
            settings,
            on_error,
        }
    }

    /// The `$onFileEvent` arguments of the disk changes seen since the last call.
    pub fn take_events(&mut self) -> Vec<Value> {
        let mut events = Vec::new();
        let mut coverage_changed = false;
        while let Ok((session, scheme, changes)) = self.receiver.try_recv() {
            if changes.is_empty() {
                coverage_changed = true;
                continue;
            }
            let to_uri = |change: &Change| match scheme {
                files::user_data::SCHEME => uri(&files::user_data::to_user_data_resource(&Resource::from_fs_path(&change.path))),
                _ => file_uri(&change.path),
            };
            let uris = |kind| changes.iter().filter(|change| change.kind == kind).map(to_uri).collect::<Vec<_>>();
            let mut event = json!({ "created": uris(ChangeType::Added), "changed": uris(ChangeType::Updated), "deleted": uris(ChangeType::Deleted) });
            if let Some(session) = session {
                event["session"] = json!(session);
            }
            events.push(event);
        }
        // A replacement may stop and start several roots before the session wakes.
        if coverage_changed && let Some(watcher) = &mut self.watcher {
            for (&id, request) in &mut self.reused {
                let covered = self.workspace_changes.covers_flat(&request.path);
                if covered && request.has_fallback {
                    watcher.queue_unwatch(id);
                    request.has_fallback = false;
                } else if !covered && !request.has_fallback {
                    watcher.queue_watch(id, request.path.clone(), false, Vec::new());
                    request.has_fallback = true;
                }
            }
        }
        events
    }
}

/// Answers a MainThreadFileSystem or MainThreadFileSystemEventService request; calls into extension providers
/// serve other host requests while they wait.
pub fn serve(session: &mut Session, req: u32, method: &str, args: &[Arg]) -> Message {
    match call(session, method, args) {
        Ok(value) => Message::ReplyOk { req, value },
        Err(err) => {
            let err = files::handle_error(err);
            let error = json!({ "$isError": true, "name": err.name, "message": err.message, "stack": format!("{}: {}", err.name, err.message) });
            Message::ReplyErr { req, error: Some(error) }
        }
    }
}

fn files(session: &mut Session) -> &mut MainThreadFiles {
    session.files.as_mut().expect("main_thread_files::serve runs only with files")
}

fn call(session: &mut Session, method: &str, args: &[Arg]) -> Result<Reply, FileError> {
    let json = |index: usize| match args.get(index) {
        Some(Arg::Json(value)) => value.clone(),
        _ => Value::Null,
    };
    let fs = &mut Providers { session };
    match method {
        "$stat" => {
            let stat = files::stat(fs, &resource(&json(0)))?;
            Ok(Reply::Json(json!({ "type": stat.file_type, "ctime": stat.ctime, "mtime": stat.mtime, "size": stat.size, "permissions": stat.permissions })))
        }
        "$readdir" => Ok(Reply::Json(json!(files::read_dir(fs, &resource(&json(0)))?))),
        "$readFile" => Ok(Reply::Buffer(files::read_file(fs, &resource(&json(0)))?)),
        "$writeFile" => {
            let content: &[u8] = match args.get(1) {
                Some(Arg::Buffer(bytes)) => bytes,
                _ => &[],
            };
            files::write_file(fs, &resource(&json(0)), content)?;
            Ok(Reply::Empty)
        }
        "$rename" | "$copy" => {
            let mode = if method == "$rename" { Mode::Move } else { Mode::Copy };
            files::move_or_copy(fs, &resource(&json(0)), &resource(&json(1)), mode, json(2)["overwrite"] == true)?;
            Ok(Reply::Empty)
        }
        "$mkdir" => {
            files::create_folder(fs, &resource(&json(0)))?;
            Ok(Reply::Empty)
        }
        "$delete" => {
            let options = json(1);
            files::delete(fs, &resource(&json(0)), options["recursive"] == true, options["useTrash"] == true)?;
            Ok(Reply::Empty)
        }
        "$ensureActivation" => {
            fs.capabilities(json(0).as_str().unwrap_or_default());
            Ok(Reply::Empty)
        }
        "$registerFileSystemProvider" => {
            let (handle, scheme, capabilities) = (json(0).as_u64().unwrap_or_default(), json(1).as_str().unwrap_or_default().to_owned(), json(2).as_u64().unwrap_or_default() as u32);
            files(fs.session).providers.insert(scheme.clone(), ExtensionProvider { handle, capabilities });
            fs.session.notify("ExtHostFileSystemInfo", "$acceptProviderInfos", vec![json!({ "$mid": 1, "scheme": scheme, "path": "/dummy" }), json!(capabilities)]);
            _ = fs.session.ask_workbench("workbench", "fileSystemProviderChanged", vec![json!(scheme), json!(true), json!(capabilities & files::PROVIDER_READONLY != 0)]);
            Ok(Reply::Empty)
        }
        "$unregisterProvider" => {
            let handle = json(0).as_u64();
            let providers = &mut files(fs.session).providers;
            let schemes: Vec<String> = providers.iter().filter(|(_, provider)| Some(provider.handle) == handle).map(|(scheme, _)| scheme.clone()).collect();
            for scheme in schemes {
                files(fs.session).providers.remove(&scheme);
                fs.session.notify("ExtHostFileSystemInfo", "$acceptProviderInfos", vec![json!({ "$mid": 1, "scheme": scheme, "path": "/dummy" }), Value::Null]);
                _ = fs.session.ask_workbench("workbench", "fileSystemProviderChanged", vec![json!(scheme), json!(false)]);
            }
            Ok(Reply::Empty)
        }
        // `FileService.onDidFilesChange` of a provider's changes; `FileChangeType` UPDATED 0, ADDED 1, DELETED 2.
        "$onFileSystemChange" => {
            let changes = json(1);
            let of_type = |kind: u64| changes.as_array().into_iter().flatten().filter(|change| change["type"] == kind).map(|change| change["resource"].clone()).collect::<Vec<_>>();
            let event = json!({ "created": of_type(1), "changed": of_type(0), "deleted": of_type(2) });
            fs.session.notify("ExtHostFileSystemEventService", "$onFileEvent", vec![event]);
            _ = fs.session.ask_workbench("workbench", "providerFilesChanged", vec![changes]);
            Ok(Reply::Empty)
        }
        "$watch" => {
            watch(fs, json(1).as_u64().unwrap_or_default(), &json(2), &json(3), json(4) == true);
            Ok(Reply::Empty)
        }
        "$unwatch" => {
            let watch_session = json(0).as_u64().unwrap_or_default();
            let main_thread = files(fs.session);
            if let Some(watcher) = &mut main_thread.watcher {
                watcher.queue_unwatch(watch_session);
            }
            main_thread.reused.remove(&watch_session);
            main_thread.correlated.remove(&watch_session);
            if let Some(handle) = main_thread.provider_watches.remove(&watch_session) {
                fs.session.notify("ExtHostFileSystem", "$unwatch", vec![json!(handle), json!(watch_session)]);
            }
            Ok(Reply::Empty)
        }
        _ => Ok(Reply::Empty),
    }
}

/// `$watch`: a recursive request on a file becomes flat; a correlated flat one gets its own watcher; a resource of an
/// extension provider is watched by the provider (`RemoteFileSystemProvider.watch`).
fn watch(fs: &mut Providers, watch_session: u64, uri: &Value, options: &Value, correlate: bool) {
    let resource = resource(uri);
    if fs.capabilities(&resource.scheme).is_none() {
        eprintln!("MainThreadFileSystemEventService#$watch(): cannot watch resource as its scheme is not handled by the file service (path: {})", resource.for_error());
        return;
    }
    // The workbench sends the debug memory changes itself, as it sees the sessions change.
    if resource.scheme == DEBUG_MEMORY_SCHEME {
        return;
    }
    if resource.scheme == LAYOUT_SETTINGS_SCHEME {
        files(fs.session).settings.lock().unwrap().watch_layout_file(&resource.path);
        return;
    }
    // A failed stat keeps the request recursive, as upstream ignores the error.
    let recursive = options["recursive"] == true && !files::stat(fs, &resource).is_ok_and(|stat| stat.file_type & files::DIRECTORY == 0);
    // settingsFilesystemProvider.ts `watch` is `Disposable.None`.
    if resource.scheme == "vscode" {
        return;
    }
    if resource.scheme != "file" && resource.scheme != files::user_data::SCHEME {
        let handle = files(fs.session).providers[&resource.scheme].handle;
        files(fs.session).provider_watches.insert(watch_session, handle);
        let mut options = options.clone();
        options["recursive"] = json!(recursive);
        fs.session.notify("ExtHostFileSystem", "$watch", vec![json!(handle), json!(watch_session), uri.clone(), options]);
        return;
    }
    let path = files::disk::fs_path(&resource);
    // mainThreadFileSystemEventService.ts $watch checks the current workspace for every request.
    if recursive && resource.scheme == "file" && fs.session.workspace.as_ref().is_some_and(|workspace| workspace.contains_file(&path)) {
        return;
    }
    let excludes: Vec<String> = options["excludes"].as_array().into_iter().flatten().filter_map(|pattern| pattern.as_str().map(str::to_owned)).collect();
    let main_thread = files(fs.session);
    // FileUserDataProvider.watch: the disk changes reach the watcher as `vscode-userdata` changes.
    let scheme = if resource.scheme == files::user_data::SCHEME { files::user_data::SCHEME } else { "file" };
    if (correlate && !recursive) || scheme == files::user_data::SCHEME {
        let sender = main_thread.sender.clone();
        let session = correlate.then_some(watch_session);
        let watched = Watcher::new(move |changes| {
            let _ = sender.send((session, scheme, changes));
        })
        .and_then(|mut watcher| {
            watcher.on_error(main_thread.on_error.clone());
            watcher.watch(watch_session, &path, recursive, &excludes)?;
            main_thread.correlated.insert(watch_session, watcher);
            Ok(())
        });
        if let Err(err) = watched {
            eprintln!("[File Watcher] {}: {err}", path.display());
        }
    } else if !recursive && excludes.is_empty() {
        // nodejsWatcherLib.ts `doWatchWithExistingWatcher` and baseWatcher.ts `doMonitorWithExistingWatcher`:
        // uncorrelated changes already arrive via `$onFileEvent`. `take_events` follows the coverage from here on.
        let has_fallback = !main_thread.workspace_changes.covers_flat(&path);
        if has_fallback && let Some(watcher) = &mut main_thread.watcher {
            watcher.queue_watch(watch_session, path.clone(), false, excludes);
        }
        main_thread.reused.insert(watch_session, WorkspaceFileWatch { path, has_fallback });
    } else if let Some(watcher) = &mut main_thread.watcher {
        // The session answers every other call of the extension host: a large tree takes seconds (rscode#1643).
        watcher.queue_watch(watch_session, path, recursive, excludes);
    }
}

pub fn resource(uri: &Value) -> Resource {
    let part = |key: &str| uri[key].as_str().unwrap_or_default().to_owned();
    Resource { scheme: part("scheme"), authority: part("authority"), path: part("path"), query: part("query") }
}

fn uri(resource: &Resource) -> Value {
    json!({ "$mid": 1, "scheme": resource.scheme, "authority": resource.authority, "path": resource.path, "query": resource.query })
}

/// The file service's providers: the disk for `file`, FileUserDataProvider for `vscode-userdata`, the settings for
/// `vscode`, `ExtHostFileSystem` for the schemes extensions registered.
pub struct Providers<'a> {
    pub session: &'a mut Session,
}

impl Providers<'_> {
    /// `RemoteFileSystemProvider`: forwards the call with the provider's handle; the host's `FileSystemError` keeps its
    /// name (`EntryNotFound (FileSystemError)`).
    fn remote(&mut self, method: &str, resource: &Resource, mut args: Vec<Arg>) -> files::Result<Reply> {
        let handle = files(self.session).providers[&resource.scheme].handle;
        args.insert(0, Arg::Json(json!(handle)));
        args.insert(1, Arg::Json(uri(resource)));
        match self.session.request("ExtHostFileSystem", method, args, None) {
            Ok(CallResult::Ok(reply)) => Ok(reply),
            Ok(CallResult::Err(error)) => {
                let error = error.unwrap_or_default();
                let text = |key: &str| error[key].as_str().unwrap_or_default().to_owned();
                Err(FileError { name: text("name"), message: text("message"), operation: None })
            }
            Err(err) => Err(FileError { name: "Error".into(), message: err.to_string(), operation: None }),
        }
    }

    fn setting(&mut self, key: &str, resource: Option<&Path>) -> Value {
        let settings = files(self.session).settings.lock().unwrap();
        settings.get_value(Some(key), &Overrides { resource, ..Overrides::default() }).unwrap_or(Value::Null)
    }

    fn remote_done(&mut self, method: &str, resource: &Resource, args: Vec<Arg>) -> files::Result<()> {
        self.remote(method, resource, args).map(|_| ())
    }

    /// `PreferencesService.getDefaultSettingsContent`, which the workbench answers.
    fn default_settings_content(&mut self, resource: &Resource) -> Option<String> {
        if resource.authority != "defaultsettings" {
            return None;
        }
        match self.session.ask_workbench("workbench", "defaultSettingsContent", vec![uri(resource)]) {
            Some(Ok(Value::String(content))) => Some(content),
            _ => None,
        }
    }

    fn user_data(&mut self) -> FileUserDataProvider {
        FileUserDataProvider::new(files(self.session).settings.lock().unwrap().user_home())
    }

    /// debugMemory.ts `DebugMemoryFileSystemProvider`, which the workbench answers with its debug sessions.
    fn debug_memory(&mut self, operation: &str, resource: &Resource, data: Option<&[u8]>) -> files::Result<Value> {
        let mut args = vec![json!(operation), uri(resource)];
        args.extend(data.map(|data| json!(data)));
        match self.session.ask_workbench("workbench", "debugMemory", args) {
            Some(Ok(value)) => Ok(value),
            Some(Err(error)) => Err(FileError { name: error["name"].as_str().unwrap_or("Error").to_owned(), message: error["message"].as_str().unwrap_or_default().to_owned(), operation: None }),
            None => Err(files::provider_error(files::UNAVAILABLE, "Debug session not found")),
        }
    }
}

/// debugMemory.ts's `mkdir`, `readdir`, `delete` and `rename`.
fn debug_memory_not_allowed() -> files::Result<()> {
    Err(files::provider_error(files::NO_PERMISSIONS, "Not allowed"))
}

impl FileSystem for Providers<'_> {
    /// `FileService.activateProvider`: asks the host to activate `onFileSystem:<scheme>` extensions once, and waits
    /// for them only while the scheme has no provider yet.
    fn capabilities(&mut self, scheme: &str) -> Option<u32> {
        let registered = |main_thread: &MainThreadFiles| match scheme {
            "file" | files::user_data::SCHEME => Some(files::disk::CAPABILITIES),
            "vscode" => Some(settings_file_system::CAPABILITIES),
            LAYOUT_SETTINGS_SCHEME => Some(LAYOUT_CAPABILITIES),
            DEBUG_MEMORY_SCHEME => Some(files::PATH_CASE_SENSITIVE | files::FILE_OPEN_READ_WRITE_CLOSE),
            _ => main_thread.providers.get(scheme).map(|provider| provider.capabilities),
        };
        let main_thread = files(self.session);
        if main_thread.activation_schemes.contains(scheme) && main_thread.activated_schemes.insert(scheme.to_owned()) {
            let event = json!(format!("onFileSystem:{scheme}"));
            if registered(main_thread).is_some() {
                self.session.notify("ExtHostExtensionService", "$activateByEvent", vec![event, json!(0)]);
            } else if let Err(err) = self.session.request("ExtHostExtensionService", "$activateByEvent", vec![Arg::Json(event), Arg::Json(json!(0))], None) {
                eprintln!("[exthost] activating onFileSystem:{scheme} failed: {err}");
            }
        }
        registered(files(self.session))
    }

    fn stat(&mut self, resource: &Resource) -> files::Result<Stat> {
        if resource.scheme == "file" {
            return Disk.stat(resource);
        }
        if resource.scheme == files::user_data::SCHEME {
            return self.user_data().stat(resource);
        }
        if resource.scheme == "vscode" {
            let default_settings = self.default_settings_content(resource);
            return settings_file_system::stat(&files(self.session).settings.lock().unwrap(), resource, default_settings);
        }
        if resource.scheme == LAYOUT_SETTINGS_SCHEME {
            if layout_id(&resource.path).is_none() {
                return Ok(Stat { file_type: files::DIRECTORY, ctime: 0, mtime: 0, size: 0, permissions: None });
            }
            let mut settings = files(self.session).settings.lock().unwrap();
            let file = settings.layout_file(&resource.path).ok_or_else(|| files::provider_error(files::FILE_NOT_FOUND, "The layout does not exist."))?;
            return Ok(Stat { file_type: files::FILE, ctime: file.ctime, mtime: file.mtime, size: file.content.len() as u64, permissions: None });
        }
        if resource.scheme == DEBUG_MEMORY_SCHEME {
            let readonly = self.debug_memory("stat", resource, None)?["readonly"] == true;
            return Ok(Stat { file_type: files::FILE, ctime: 0, mtime: 0, size: 0, permissions: readonly.then_some(files::READONLY) });
        }
        let Reply::Json(stat) = self.remote("$stat", resource, vec![])? else { return Err(files::provider_error(files::UNKNOWN, "$stat answered no stat")) };
        let number = |key: &str| stat[key].as_u64().unwrap_or_default();
        Ok(Stat { file_type: number("type") as u32, ctime: number("ctime"), mtime: number("mtime"), size: number("size"), permissions: stat["permissions"].as_u64().map(|bits| bits as u32) })
    }

    fn read_dir(&mut self, resource: &Resource) -> files::Result<Vec<(String, u32)>> {
        if resource.scheme == "file" {
            return Disk.read_dir(resource);
        }
        if resource.scheme == files::user_data::SCHEME {
            return self.user_data().read_dir(resource);
        }
        if matches!(resource.scheme.as_str(), "vscode" | LAYOUT_SETTINGS_SCHEME) {
            return Ok(Vec::new());
        }
        if resource.scheme == DEBUG_MEMORY_SCHEME {
            return debug_memory_not_allowed().map(|()| Vec::new());
        }
        let Reply::Json(entries) = self.remote("$readdir", resource, vec![])? else { return Ok(Vec::new()) };
        let mut children = Vec::new();
        for entry in entries.as_array().into_iter().flatten() {
            children.push((entry[0].as_str().unwrap_or_default().to_owned(), entry[1].as_u64().unwrap_or_default() as u32));
        }
        Ok(children)
    }

    fn read_file(&mut self, resource: &Resource, cancelled: &dyn Fn() -> bool) -> files::Result<Vec<u8>> {
        if resource.scheme == "file" {
            return Disk.read_file(resource, cancelled);
        }
        if resource.scheme == LAYOUT_SETTINGS_SCHEME {
            if layout_id(&resource.path).is_none() {
                return Err(files::provider_error(files::FILE_IS_A_DIRECTORY, "The resource is a folder."));
            }
            return files(self.session).settings.lock().unwrap().layout_file(&resource.path).map(|file| file.content.as_bytes().to_vec()).ok_or_else(|| files::provider_error(files::FILE_NOT_FOUND, "The layout does not exist."));
        }
        if resource.scheme == files::user_data::SCHEME {
            return self.user_data().read_file(resource, cancelled);
        }
        if resource.scheme == "vscode" {
            let default_settings = self.default_settings_content(resource);
            return settings_file_system::read_file(&files(self.session).settings.lock().unwrap(), resource, default_settings);
        }
        if resource.scheme == DEBUG_MEMORY_SCHEME {
            let bytes = self.debug_memory("readFile", resource, None)?;
            return serde_json::from_value(bytes).map_err(|error| files::provider_error(files::UNKNOWN, error.to_string()));
        }
        match self.remote("$readFile", resource, vec![])? {
            Reply::Buffer(bytes) => Ok(bytes),
            Reply::JsonWithBuffers { mut buffers, .. } if !buffers.is_empty() => Ok(buffers.swap_remove(0)),
            _ => Ok(Vec::new()),
        }
    }

    fn write_file(&mut self, resource: &Resource, content: &[u8], create: bool, overwrite: bool) -> files::Result<()> {
        if resource.scheme == "file" {
            return Disk.write_file(resource, content, create, overwrite);
        }
        if resource.scheme == LAYOUT_SETTINGS_SCHEME {
            if layout_id(&resource.path).is_none() {
                return Err(files::provider_error(files::FILE_IS_A_DIRECTORY, "The resource is a folder."));
            }
            return files(self.session).settings.lock().unwrap().write_layout_file(&resource.path, &String::from_utf8_lossy(content)).map_err(|error| files::provider_error(files::FILE_NOT_FOUND, error));
        }
        if resource.scheme == files::user_data::SCHEME {
            return self.user_data().write_file(resource, content, create, overwrite);
        }
        if resource.scheme == DEBUG_MEMORY_SCHEME {
            return self.debug_memory("writeFile", resource, Some(content)).map(drop);
        }
        let options = json!({ "create": create, "overwrite": overwrite, "unlock": false, "atomic": false });
        self.remote_done("$writeFile", resource, vec![Arg::Buffer(content.to_vec()), Arg::Json(options)])
    }

    fn mkdir(&mut self, resource: &Resource) -> files::Result<()> {
        if resource.scheme == "file" {
            return Disk.mkdir(resource);
        }
        if resource.scheme == LAYOUT_SETTINGS_SCHEME {
            return Ok(());
        }
        if resource.scheme == files::user_data::SCHEME {
            return self.user_data().mkdir(resource);
        }
        if resource.scheme == DEBUG_MEMORY_SCHEME {
            return debug_memory_not_allowed();
        }
        self.remote_done("$mkdir", resource, vec![])
    }

    fn delete(&mut self, resource: &Resource, recursive: bool, use_trash: bool) -> files::Result<()> {
        if resource.scheme == "file" {
            return Disk.delete(resource, recursive, use_trash);
        }
        if resource.scheme == LAYOUT_SETTINGS_SCHEME {
            return Err(files::provider_error(files::NO_PERMISSIONS, "The settings of a layout are deleted with the layout."));
        }
        if resource.scheme == files::user_data::SCHEME {
            return self.user_data().delete(resource, recursive, use_trash);
        }
        if resource.scheme == DEBUG_MEMORY_SCHEME {
            return debug_memory_not_allowed();
        }
        self.remote_done("$delete", resource, vec![Arg::Json(json!({ "recursive": recursive, "useTrash": use_trash, "atomic": false }))])
    }

    fn rename(&mut self, from: &Resource, to: &Resource, overwrite: bool) -> files::Result<()> {
        if from.scheme == "file" {
            return Disk.rename(from, to, overwrite);
        }
        if from.scheme == LAYOUT_SETTINGS_SCHEME {
            return Err(files::provider_error(files::NO_PERMISSIONS, "The settings of a layout cannot be moved."));
        }
        if from.scheme == files::user_data::SCHEME {
            return self.user_data().rename(from, to, overwrite);
        }
        if from.scheme == DEBUG_MEMORY_SCHEME {
            return debug_memory_not_allowed();
        }
        self.remote_done("$rename", from, vec![Arg::Json(uri(to)), Arg::Json(json!({ "overwrite": overwrite }))])
    }

    fn copy(&mut self, from: &Resource, to: &Resource, overwrite: bool) -> files::Result<()> {
        if from.scheme == "file" {
            return Disk.copy(from, to, overwrite);
        }
        if from.scheme == files::user_data::SCHEME {
            return self.user_data().copy(from, to, overwrite);
        }
        self.remote_done("$copy", from, vec![Arg::Json(uri(to)), Arg::Json(json!({ "overwrite": overwrite }))])
    }
}

/// The extension host's file operation participant (mainThreadFileSystemEventService.ts) and the working copy
/// file service's settings.
impl WorkingCopyFiles for Providers<'_> {
    /// `WorkingCopyFileOperationParticipant.participate` with `files.participants.timeout`, then the participant of
    /// mainThreadFileSystemEventService.ts: the host's `onWill*` edits, cancelled after the timeout.
    fn participate(&mut self, operation: FileOperation, files: &[SourceTarget], undo: UndoInfo) {
        let timeout = self.setting("files.participants.timeout", None).as_f64().unwrap_or_default();
        if timeout <= 0.0 {
            return;
        }
        let args = vec![json!(operation as u8), source_targets(files), json!(timeout)];
        let reply = self.session.request_cancellable("ExtHostFileSystemEventService", "$onWillRunFileOperation", args, Duration::from_millis(timeout as u64));
        let data = match reply {
            Some(CallResult::Ok(Reply::Json(data))) => data,
            Some(CallResult::Err(error)) => {
                eprintln!("[file participants] {}", error.unwrap_or_default());
                return;
            }
            _ => return,
        };
        let Some(edits) = data["edit"]["edits"].as_array().filter(|edits| !edits.is_empty()) else { return };
        let needs_confirmation = edits.iter().any(|edit| edit["metadata"]["needsConfirmation"] == true);
        // Extension tests show no dialog and no preview.
        let mut edit = data["edit"].clone();
        if !self.session.runs_extension_tests() {
            let args = vec![json!(operation as u8), data["extensionNames"].clone(), json!(needs_confirmation)];
            // The workbench's answer: `showPreview`, or null when the changes are skipped.
            let show_preview = match self.session.ask_workbench("MainThreadFileSystemEventService", "$confirmParticipantEdits", args) {
                Some(Ok(Value::Bool(show_preview))) => show_preview,
                _ => return,
            };
            // bulkEditService.ts: a preview, or an edit that needs confirmation, goes through the Refactor Preview.
            if show_preview || needs_confirmation {
                edit = crate::main_thread_bulk_edits::preview(self.session, &edit);
            }
        }
        eprintln!("[onWill-handler] applying additional workspace edit from extensions {}", data["extensionNames"]);
        if let Err(error) = crate::main_thread_bulk_edits::apply(self, &edit, undo.undo_redo_group_id, crate::main_thread_bulk_edits::UndoStops::BOTH) {
            eprintln!("[file participants] {error}");
        }
    }

    fn did_run(&mut self, operation: FileOperation, files: &[SourceTarget]) {
        // TextFileEditorModelManager listens first: a moved model continues at its target, a created or copied file's model
        // reverts to its new contents, which the session reads since the GPUI thread cannot call a provider.
        let mut pairs = source_targets(files);
        if matches!(operation, FileOperation::Create | FileOperation::Copy) {
            for (pair, file) in pairs.as_array_mut().expect("source_targets is an array").iter_mut().zip(files) {
                if let Ok(bytes) = files::read_file(self, &file.target) {
                    pair["bytes"] = json!(bytes);
                }
            }
        }
        _ = self.session.ask_workbench("workbench", "didRunFileOperation", vec![json!(operation as u8), pairs]);
        self.session.notify("ExtHostFileSystemEventService", "$onDidRunFileOperation", vec![json!(operation as u8), source_targets(files)]);
    }

    fn enable_trash(&mut self) -> bool {
        self.setting("files.enableTrash", None) != false
    }

    /// `TextFileService.getEncodedReadable` of empty text: the BOM `getWriteEncoding` enforces for the encoding.
    fn empty_file(&mut self, resource: &Resource) -> Vec<u8> {
        let path = (resource.scheme == "file").then(|| Path::new(&resource.path));
        match self.setting("files.encoding", path).as_str() {
            Some("utf8bom") => vec![0xEF, 0xBB, 0xBF],
            Some("utf16be") => vec![0xFE, 0xFF],
            Some("utf16le") => vec![0xFF, 0xFE],
            _ => Vec::new(),
        }
    }
}

/// `SourceTargetPair[]` as the host revives them; a create or delete has no `source`.
fn source_targets(files: &[SourceTarget]) -> Value {
    let mut pairs = Vec::new();
    for pair in files {
        let mut value = json!({ "target": uri(&pair.target) });
        if let Some(source) = &pair.source {
            value["source"] = uri(source);
        }
        pairs.push(value);
    }
    Value::Array(pairs)
}

#[cfg(test)]
mod tests {
    use config::registry::Registry;

    use super::*;

    /// fileUserDataProvider.test.ts 'file added change event': a disk change under a watched user data resource
    /// reaches the extensions as a `vscode-userdata` change.
    #[test]
    fn user_data_watch_events_keep_their_scheme() {
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None)));
        let mut main_thread = MainThreadFiles::new(&FileChanges::default(), &[], settings, crate::Inbox::default().waker(), Arc::new(|_: &_| {}));
        let path = PathBuf::from("/nonexistent/User/settings.json");
        main_thread.sender.send((Some(7), files::user_data::SCHEME, vec![Change { path: path.clone(), kind: ChangeType::Added }])).unwrap();
        main_thread.sender.send((None, "file", vec![Change { path: path.clone(), kind: ChangeType::Updated }])).unwrap();
        let events = main_thread.take_events();
        assert_eq!(events[0]["created"][0]["scheme"], "vscode-userdata");
        assert_eq!(events[0]["created"][0]["path"], "/nonexistent/User/settings.json");
        assert_eq!(events[0]["session"], 7);
        assert_eq!(events[1]["changed"][0], file_uri(&path));
    }

    /// mainThreadFileSystemEventService.ts: the workspace's changes reach the extensions from the window's workspace
    /// watcher (`FileChanges`); the session does not watch the folders a second time.
    #[test]
    fn the_workspace_changes_come_from_the_window() {
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None)));
        let folder = std::env::temp_dir().join(format!("workspace-changes-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let workspace_changes = FileChanges::default();
        let mut main_thread = MainThreadFiles::new(&workspace_changes, &[], settings, crate::Inbox::default().waker(), Arc::new(|_: &_| {}));
        // A write on the disk: only the window's watcher would see it.
        std::fs::write(folder.join("disk.txt"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(400));
        let own = main_thread.take_events();
        workspace_changes.publish(&[Change { path: folder.join("published.txt"), kind: ChangeType::Added }]);
        let forwarded = main_thread.take_events();
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(own.is_empty(), "the session watched the folder itself: {own:?}");
        assert_eq!(forwarded.len(), 1);
        assert_eq!(forwarded[0]["created"][0], file_uri(&folder.join("published.txt")));
    }

    /// nodejsWatcherLib.ts `doWatchWithExistingWatcher`: tsserver asks for one flat watch per file.
    /// The recursive registration belongs to the window, not the session (rscode#839).
    #[test]
    fn flat_file_watches_reuse_the_windows_recursive_watch() {
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None)));
        let folder = std::env::temp_dir().join(format!("workspace-flat-files-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = folder.join("Card.tsx");
        std::fs::write(&file, "export const card = 1;").unwrap();
        let changes = FileChanges::default();
        let publisher = changes.clone();
        let mut window = Watcher::new(move |batch| publisher.publish(&batch)).unwrap();
        window.watch(1, &folder, true, &[]).unwrap();
        changes.set_workspace_watcher(&window);
        let local = config::workspace::WorkspaceFolder::file(folder.clone(), "local".into());
        let (host, _peer) = crate::ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        session.workspace = Some(crate::main_thread_workspace::MainThreadWorkspace::new(vec![local], settings.clone(), Path::new("/app"), crate::Inbox::default().waker()));
        session.files = Some(MainThreadFiles::new(&changes, &[], settings, crate::Inbox::default().waker(), Arc::new(|_| {})));
        let args = [json!("vscode.typescript-language-features"), json!(7), file_uri(&file), json!({ "recursive": false, "excludes": [], "includes": ["**/.git/objects/**"] }), json!(false)].map(Arg::Json);
        assert!(matches!(serve(&mut session, 1, "$watch", &args), Message::ReplyOk { .. }));
        let main = files(&mut session);
        let roots = main.watcher.as_ref().unwrap().roots();
        std::fs::write(&file, "export const card = 2;").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let (id, scheme, batch) = main.receiver.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).unwrap();
            if batch.iter().any(|change| change.path == file) {
                assert_eq!((id, scheme), (None, "file"));
                break;
            }
        }
        assert!(roots.is_empty(), "redundant extension host registration: {roots:?}");
        // A second subscriber that unwatches before the folder leaves must not be registered at fallback.
        let mut second = args;
        second[1] = Arg::Json(json!(8));
        assert!(matches!(serve(&mut session, 2, "$watch", &second), Message::ReplyOk { .. }));
        assert!(matches!(serve(&mut session, 3, "$unwatch", &[Arg::Json(json!(8))]), Message::ReplyOk { .. }));
        drop(window);
        let main = files(&mut session);
        main.take_events();
        assert_eq!(main.watcher.as_ref().unwrap().roots(), std::slice::from_ref(&file));
        std::fs::write(&file, "export const card = 3;").unwrap();
        let (id, scheme, batch) = main.receiver.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!((id, scheme), (None, "file"));
        assert!(batch.iter().any(|change| change.path == file));

        let publisher = changes.clone();
        let mut replacement = Watcher::new(move |batch| publisher.publish(&batch)).unwrap();
        replacement.watch(2, &folder, true, &[]).unwrap();
        changes.set_workspace_watcher(&replacement);
        main.take_events();
        assert!(main.watcher.as_ref().unwrap().roots().is_empty(), "fallback survived restored workspace coverage");

        // FSEvents can report an update of a new file as its creation, for half a minute. Probe until the restored
        // watch reports the file at all, then require a quiet interval before the measured write.
        let quiet = Duration::from_millis(400);
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let mut interval = quiet;
        let mut ready = false;
        loop {
            assert!(deadline.saturating_duration_since(std::time::Instant::now()) >= interval, "restored watch did not settle (reported: {ready})");
            match main.receiver.recv_timeout(interval) {
                Ok((_, _, batch)) => {
                    if batch.iter().any(|change| change.path == file) {
                        ready = true;
                        interval = quiet;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) if ready => break,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    std::fs::write(&file, "export const card = 3; // probe").unwrap();
                    interval = (interval * 2).min(Duration::from_secs(4));
                }
                Err(error) => panic!("{error}"),
            }
        }

        // Count the URIs in outgoing `$onFileEvent` arguments across batches from both possible sources.
        std::fs::write(&file, "export const card = 4;").unwrap();
        let wanted = file_uri(&file);
        let mut changed = 0;
        let mut deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            for event in main.take_events() {
                let hits = ["created", "changed"].iter().flat_map(|kind| event[*kind].as_array().unwrap()).filter(|uri| **uri == wanted).count();
                if hits > 0 && changed == 0 {
                    deadline = std::time::Instant::now() + quiet;
                }
                changed += hits;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(changed, 1, "changed URIs for one write after workspace coverage returned");

        assert!(matches!(serve(&mut session, 4, "$unwatch", &[Arg::Json(json!(7))]), Message::ReplyOk { .. }));
        drop(replacement);
        let main = files(&mut session);
        main.take_events();
        assert!(main.watcher.as_ref().unwrap().roots().is_empty());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// The window reaches a folder that joins the workspace after its walk of the others (rscode#1643): an extension's
    /// own flat watch in it, made before, would report every change a second time.
    #[test]
    fn a_flat_watch_ends_once_the_window_watches_its_folder() {
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None)));
        let folder = std::env::temp_dir().join(format!("workspace-late-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let changes = FileChanges::default();
        let mut window = Watcher::new(|_| {}).unwrap();
        changes.set_workspace_watcher(&window);
        let (host, _peer) = crate::ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        session.files = Some(MainThreadFiles::new(&changes, &[], settings, crate::Inbox::default().waker(), Arc::new(|_| {})));
        let args = [json!("vscode.git"), json!(1), file_uri(&folder), json!({ "recursive": false }), json!(false)].map(Arg::Json);
        assert!(matches!(serve(&mut session, 1, "$watch", &args), Message::ReplyOk { .. }));
        let main = files(&mut session);
        assert_eq!(main.watcher.as_ref().unwrap().roots(), std::slice::from_ref(&folder));
        window.watch(1, &folder, true, &[]).unwrap();
        main.take_events();
        assert!(main.watcher.as_ref().unwrap().roots().is_empty(), "the window and the extension host both watch the folder");
        window.unwatch(1);
        main.take_events();
        assert_eq!(main.watcher.as_ref().unwrap().roots(), std::slice::from_ref(&folder));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// DotGitWatcher (`upstream/extensions/git/src/repository.ts`): uncorrelated flat watches on `<repo>/.git`
    /// and missing `<repo>/.git/worktrees` reuse the window's recursive workspace watcher when not excluded,
    /// deliver direct-child changes (`.git/HEAD`) and missing-dir creation, and fall back to `main_thread.watcher`
    /// when `**/.git/**` is excluded (rscode#571).
    #[test]
    fn flat_dir_and_missing_worktree_watches_reuse_the_windows_recursive_watch() {
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None)));
        let folder = std::env::temp_dir().join(format!("workspace-flat-git-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let dot_git = folder.join("repo/.git");
        let worktrees = dot_git.join("worktrees");
        let head = dot_git.join("HEAD");
        let second_dot_git = folder.join("repo2/.git");
        std::fs::create_dir_all(&dot_git).unwrap();
        std::fs::create_dir_all(&second_dot_git).unwrap();
        std::fs::write(&head, "ref: refs/heads/main\n").unwrap();

        let changes = FileChanges::default();
        let publisher = changes.clone();
        let mut window = Watcher::new(move |batch| publisher.publish(&batch)).unwrap();
        window.watch(1, &folder, true, &["**/.git/objects/**".into(), "**/.git/subtree-cache/**".into()]).unwrap();
        changes.set_workspace_watcher(&window);

        let local = config::workspace::WorkspaceFolder::file(folder.clone(), "local".into());
        let (host, _peer) = crate::ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        session.workspace = Some(crate::main_thread_workspace::MainThreadWorkspace::new(vec![local], settings.clone(), Path::new("/app"), crate::Inbox::default().waker()));
        session.files = Some(MainThreadFiles::new(&changes, &[], settings, crate::Inbox::default().waker(), Arc::new(|_| {})));

        let watch_args = |watch_session: u64, path: &Path| {
            [json!("vscode.git"), json!(watch_session), file_uri(path), json!({ "recursive": false, "excludes": [], "includes": ["**/.git/objects/**"] }), json!(false)].map(Arg::Json)
        };
        assert!(matches!(serve(&mut session, 1, "$watch", &watch_args(10, &dot_git)), Message::ReplyOk { .. }));
        assert!(matches!(serve(&mut session, 2, "$watch", &watch_args(11, &worktrees)), Message::ReplyOk { .. }));
        let main = files(&mut session);
        assert!(main.watcher.as_ref().unwrap().roots().is_empty(), "git flat watches registered redundantly: {:?}", main.watcher.as_ref().unwrap().roots());

        // Direct-child change (`.git/HEAD`) arrives via the reused workspace watcher.
        std::fs::write(&head, "ref: refs/heads/feature\n").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let (id, scheme, batch) = main.receiver.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).unwrap();
            if batch.iter().any(|change| change.path == head) {
                assert_eq!((id, scheme), (None, "file"));
                break;
            }
        }

        // Creation of the previously missing `.git/worktrees` arrives via the reused workspace watcher.
        std::fs::create_dir(&worktrees).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let (id, scheme, batch) = main.receiver.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).unwrap();
            if batch.iter().any(|change| change.path == worktrees && change.kind == ChangeType::Added) {
                assert_eq!((id, scheme), (None, "file"));
                break;
            }
        }

        // When `**/.git/**` is excluded by workspace settings, existing reused watches fall back to
        // `main_thread.watcher`, and new flat watches on `.git` register directly on `main_thread.watcher`.
        let publisher = changes.clone();
        let mut excluding_window = Watcher::new(move |batch| publisher.publish(&batch)).unwrap();
        excluding_window.watch(2, &folder, true, &["**/.git/**".into()]).unwrap();
        changes.set_workspace_watcher(&excluding_window);
        drop(window);
        let main = files(&mut session);
        main.take_events();
        let roots = main.watcher.as_ref().unwrap().roots();
        assert!(roots.contains(&dot_git) && roots.contains(&worktrees), "expected fallback watches, got: {roots:?}");

        assert!(matches!(serve(&mut session, 3, "$watch", &watch_args(12, &second_dot_git)), Message::ReplyOk { .. }));
        let roots = files(&mut session).watcher.as_ref().unwrap().roots();
        assert!(roots.contains(&second_dot_git), "excluded .git should fall back to session watcher: {roots:?}");

        for (req, id) in [(4, 10), (5, 11), (6, 12)] {
            assert!(matches!(serve(&mut session, req, "$unwatch", &[Arg::Json(json!(id))]), Message::ReplyOk { .. }));
        }
        drop(excluding_window);
        files(&mut session).take_events();
        assert!(files(&mut session).watcher.as_ref().unwrap().roots().is_empty());
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// mainThreadFileSystemEventService.ts `$watch`: an uncorrelated recursive request inside a workspace folder is
    /// refused (the workspace watcher reports it); a flat one is watched.
    #[test]
    fn an_uncorrelated_recursive_watch_inside_the_workspace_is_refused() {
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None)));
        let folder = std::env::temp_dir().join(format!("workspace-refused-{}", std::process::id()));
        let inside = folder.join("src");
        std::fs::create_dir_all(&inside).unwrap();
        let local = config::workspace::WorkspaceFolder::file(folder.clone(), "local".into());
        let workspace = crate::main_thread_workspace::MainThreadWorkspace::new(vec![local], settings.clone(), std::path::Path::new("/app"), crate::Inbox::default().waker());
        let main_thread = MainThreadFiles::new(&FileChanges::default(), &[], settings, crate::Inbox::default().waker(), Arc::new(|_: &_| {}));
        let (host, _peer) = crate::ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        session.files = Some(main_thread);
        session.workspace = Some(workspace);
        for (watch_session, path, recursive) in [(1, &folder, true), (2, &inside, true), (3, &inside, false)] {
            let args = [json!("ext.id"), json!(watch_session), file_uri(path), json!({ "recursive": recursive }), json!(false)].map(Arg::Json);
            assert!(matches!(serve(&mut session, 1, "$watch", &args), Message::ReplyOk { .. }));
        }
        let roots = files(&mut session).watcher.as_ref().unwrap().roots();
        assert_eq!(roots, [inside]);
        session.workspace.as_mut().unwrap().set_folders(Vec::new());
        let args = [json!("ext.id"), json!(4), file_uri(&folder), json!({ "recursive": true }), json!(false)].map(Arg::Json);
        assert!(matches!(serve(&mut session, 1, "$watch", &args), Message::ReplyOk { .. }));
        assert!(files(&mut session).watcher.as_ref().unwrap().roots().contains(&folder));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// A correlated watch of a path the watcher refuses (a NUL byte; a missing one is suspended) reaches the
    /// workbench's `onDidWatchError` too.
    #[test]
    fn a_correlated_watch_that_fails_reaches_on_error() {
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None)));
        let (errors, reported) = channel();
        let on_error: OnError = Arc::new(move |error: &_| errors.send(error.to_string()).unwrap());
        let main_thread = MainThreadFiles::new(&FileChanges::default(), &[], settings, crate::Inbox::default().waker(), on_error);
        let (host, _peer) = crate::ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        session.files = Some(main_thread);
        let args = [json!("ext.id"), json!(3), file_uri(Path::new("/nonexistent/fol\0der")), json!({ "recursive": false }), json!(true)].map(Arg::Json);
        assert!(matches!(serve(&mut session, 1, "$watch", &args), Message::ReplyOk { .. }));
        assert_eq!(reported.try_iter().count(), 1);
    }

    /// mainThreadFileSystemEventService.ts `$watch` does not wait for the watcher: here it is still busy with the first
    /// request, whose error handler holds it.
    #[test]
    fn a_watch_and_its_end_reply_while_the_watcher_is_busy() {
        let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None)));
        let folder = std::env::temp_dir().join(format!("watch-replies-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        let (release, released) = channel::<()>();
        let (freed, free) = channel();
        let (released, freed) = (Mutex::new(released), Mutex::new(freed));
        let on_error: OnError = Arc::new(move |_: &_| {
            let _ = released.lock().unwrap().recv_timeout(Duration::from_secs(3));
            let _ = freed.lock().unwrap().send(());
        });
        let (host, _peer) = crate::ExtensionHost::silent(crate::Inbox::default());
        let mut session = Session::new(host);
        session.files = Some(MainThreadFiles::new(&FileChanges::default(), &[], settings, crate::Inbox::default().waker(), on_error));
        let failing = Path::new("/nonexistent/fol\0der");
        for (watch_session, path, recursive) in [(1, failing, false), (2, folder.as_path(), true)] {
            let args = [json!("ext.id"), json!(watch_session), file_uri(path), json!({ "recursive": recursive }), json!(false)].map(Arg::Json);
            assert!(matches!(serve(&mut session, 1, "$watch", &args), Message::ReplyOk { .. }));
        }
        assert!(matches!(serve(&mut session, 2, "$unwatch", &[Arg::Json(json!(2))]), Message::ReplyOk { .. }));
        assert!(free.try_recv().is_err(), "a reply waited for the watcher");
        drop(release);
        assert_eq!(files(&mut session).watcher.as_ref().unwrap().roots(), [failing], "the ended watch is gone");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
