//! workspaceActions.ts, windowActions.ts and editorActions.ts: Open, Open File, Open Folder, Open Workspace from
//! File, Close Folder, Open Recent and Clear Recently Opened, with windowsMainService.ts `open` for what they pick;
//! workspaceCommands.ts `vscode.openFolder` and `vscode.newWindow` for extensions.

use std::path::{Path, PathBuf};
use std::time::Duration;

use config::workspace::UNTITLED_WORKSPACE_NAME;
use gpui::{Context, PromptLevel, Task, Window};
use serde_json::Value;

use super::Workbench;
use super::command_line::{FileToOpen, FilesToOpen, sanitized};
use super::file_dialogs::Pick;
use super::lifecycle::ShutdownReason;
use crate::CliProfile;
use crate::commands::Outcome;
use crate::dialog;
use crate::file_dialog::FileDialog;
use crate::main_thread_quick_open::Owner;
use crate::quick_input::{Button, Entry, Event, Item, Kind, QuickInput, path_label};
use crate::recently_opened::{self, Kind as RecentKind};

/// `ThrottledDelayer<void>(800)` of `macOSRecentDocumentsUpdater`.
const DOCK_DOCUMENTS_DELAY: Duration = Duration::from_millis(800);

/// The app's one pending update of the Dock's recent documents, and the documents it last gave AppKit (`None` until
/// the first update, which always clears what an earlier run left).
#[derive(Default)]
struct DockDocuments {
    update: Option<Task<()>>,
    sent: Option<Vec<(PathBuf, bool)>>,
}

impl gpui::Global for DockDocuments {}

/// `IWindowOpenable`: a folder or `.code-workspace` file opens as the window's workspace, anything else as a file.
#[derive(Clone, Debug, PartialEq)]
pub enum Openable {
    Workspace(PathBuf),
    File(PathBuf),
}

impl Openable {
    /// `doResolveFilePath`: the sanitized path, a folder or workspace file as on disk.
    pub(super) fn of(path: PathBuf) -> Openable {
        let path = sanitized(&path);
        let folder = files::unc::is_unc_access_allowed(&path) && path.is_dir();
        match folder || path.extension().is_some_and(|extension| extension == "code-workspace") {
            true => Openable::Workspace(path),
            false => Openable::File(path),
        }
    }

    pub(super) fn path(&self) -> &Path {
        match self {
            Openable::Workspace(path) | Openable::File(path) => path,
        }
    }
}

/// windowsMainService.ts `IOpenConfiguration`: `forceNewWindow`, `forceReuseWindow`, `noRecentEntry`, `forceProfile`
/// and `forceTempProfile` (as `profile`), and whether an extension asked (`OpenContext.API`) rather than a menu or
/// dialog.
#[derive(Clone, Default)]
pub(super) struct OpenConfig {
    pub force_new_window: bool,
    pub force_reuse_window: bool,
    pub no_recent_entry: bool,
    pub profile: CliProfile,
    pub api: bool,
}

impl OpenConfig {
    /// `shouldOpenNewWindow` for folders: `forceNewWindow` unless `forceReuseWindow`, else
    /// `window.openFoldersInNewWindow` `on`.
    fn folders_in_new_window(&self, setting: &Value) -> bool {
        match self.force_new_window || self.force_reuse_window {
            true => self.force_new_window && !self.force_reuse_window,
            false => setting == "on",
        }
    }

    /// `shouldOpenNewWindow` for files: forced as folders are, else `window.openFilesInNewWindow` `on` or `off` outside
    /// an extension development window; with `default` (or in one) an extension's files open in a new window except on
    /// macOS, a menu's or dialog's in this one.
    fn files_in_new_window(&self, setting: &Value, extension_development: bool) -> bool {
        match self.force_new_window || self.force_reuse_window {
            true => self.force_new_window && !self.force_reuse_window,
            false if !extension_development && (setting == "on" || setting == "off") => setting == "on",
            false => self.api && !cfg!(target_os = "macos"),
        }
    }

    /// A window for `files` with the config's profile and recent entry.
    fn window_request(&self, files: FilesToOpen) -> crate::WindowRequest {
        crate::WindowRequest { files, profile: self.profile.clone(), no_recent_entry: self.no_recent_entry, ..crate::WindowRequest::default() }
    }
}

impl Workbench {
    pub(super) fn register_workspace_commands(&mut self) {
        self.commands.register("workbench.action.files.openFileFolder", |workbench, _, window, cx| workbench.pick_and_open(Pick::FileFolder, false, window, cx));
        self.commands.register("workbench.action.files.openFile", |workbench, _, window, cx| workbench.pick_and_open(Pick::File, false, window, cx));
        self.commands.register("workbench.action.files.openFolder", |workbench, _, window, cx| workbench.pick_and_open(Pick::Folder, false, window, cx));
        self.commands.register("workbench.action.openWorkspace", |workbench, _, window, cx| workbench.pick_and_open(Pick::Workspace, false, window, cx));
        // workspaceCommands.ts `vscode.openFolder`: `_files.windowOpen` of the uri and `filesToOpen`, without a uri
        // `_files.pickFolderAndOpen`; a boolean argument is `forceNewWindow`.
        self.commands.register("vscode.openFolder", |workbench, args, window, cx| {
            let options = match args.get(1) {
                Some(Value::Bool(force_new_window)) => serde_json::json!({ "forceNewWindow": force_new_window }),
                Some(options) => options.clone(),
                None => Value::Null,
            };
            let profile = CliProfile { name: options["forceProfile"].as_str().map(String::from), temp: options["forceTempProfile"] == true, ..CliProfile::default() };
            let config = OpenConfig { force_new_window: options["forceNewWindow"] == true, force_reuse_window: options["forceReuseWindow"] == true, no_recent_entry: options["noRecentEntry"] == true, profile, api: true };
            let Some(uri) = args.first().filter(|uri| uri.is_object()) else {
                return workbench.pick_and_open(Pick::Folder, config.force_new_window, window, cx);
            };
            let user_data = cx.try_global::<crate::AppState>().map(|app| app.user_data.clone());
            let mut openables = Vec::new();
            let files = options["filesToOpen"].as_array().into_iter().flatten();
            for (index, uri) in std::iter::once(uri).chain(files).enumerate() {
                let uri = match crate::uri::Uri::from_json(uri) {
                    Ok(uri) => uri,
                    Err(error) => return Outcome::error(error),
                };
                openables.push(match uri.scheme.as_str() {
                    // windowsMainService.ts `resolveOpenable`: the uri opens as what is on disk, a `fileUri` as a file.
                    "file" if index == 0 => Openable::of(uri.fs_path().into()),
                    // `forceOpenWorkspaceAsFile`: a workspace file among the files is a file, a folder still a folder.
                    "file" => match Openable::of(uri.fs_path().into()) {
                        Openable::Workspace(path) if !path.is_dir() => Openable::File(path),
                        openable => openable,
                    },
                    // fileCommands.ts `openWindowCommand`: an untitled workspace is its file in `untitledWorkspacesHome`.
                    "untitled" if index == 0 => match &user_data {
                        Some(user_data) => Openable::Workspace(user_data.join("Workspaces").join(uri.path.trim_start_matches('/')).join(UNTITLED_WORKSPACE_NAME)),
                        None => return Outcome::error("Unable to open an untitled workspace without a user data folder"),
                    },
                    // A folder of another scheme opens as a virtual workspace, in this window unless `forceNewWindow`.
                    _ if index == 0 => {
                        let mut request = config.window_request(FilesToOpen::default());
                        request.workspace = Some(config::workspace::Workspace::folder_uri(uri));
                        if config.force_new_window {
                            super::host::open_window_request(None, request, cx);
                            return Outcome::done();
                        }
                        return workbench.relaunch_with(ShutdownReason::Load, request.workspace, FilesToOpen::default(), &config, window, cx);
                    }
                    // shortcut: a `filesToOpen` entry of another scheme is refused; open it through its provider when one is needed.
                    _ => return Outcome::error(format!("Unable to open '{}': only files on the disk open with a folder", uri.to_string(false))),
                });
            }
            workbench.open_window_with(openables, None, config, window, cx);
            Outcome::done()
        });
        // workspaceCommands.ts `vscode.newWindow` -> windowsMainService.ts `openEmptyWindow`: an empty window, this one
        // with `reuseWindow` (Close Folder's replacement, empty or not), else a new one.
        self.commands.register("vscode.newWindow", |workbench, args, window, cx| {
            if args.first().is_some_and(|options| options["reuseWindow"] == true) {
                return workbench.relaunch(ShutdownReason::Load, None, FilesToOpen::default(), window, cx);
            }
            super::host::open_new_window(None, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.closeFolder", |workbench, _, window, cx| match workbench.workspace() {
            Some(_) => workbench.relaunch(ShutdownReason::Load, None, Default::default(), window, cx),
            None => Outcome::done(),
        });
        self.commands.register("workbench.action.openRecent", |workbench, _, window, cx| {
            workbench.show_open_recent(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.clearRecentFiles", |workbench, _, window, cx| {
            workbench.clear_recently_opened(window, cx);
            Outcome::done()
        });
        // fileCommands.ts NEW_FILE_COMMAND_ID: a save dialog for the new file, created empty and opened pinned.
        self.commands.register("workbench.action.files.newFile", |workbench, args, window, cx| {
            let name = args.first().and_then(|args| args["fileName"].as_str()).unwrap_or("Untitled.txt");
            let default_path = Some(workbench.default_file_path().join(name));
            let picked = workbench.show_save_dialog(FileDialog { title: Some(crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileCommands#newFileCommand.saveLabel"), "Create File").into_owned()), button_label: Some(crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileCommands#newFileCommand.saveLabel"), "Create File").into_owned()), default_path, ..FileDialog::default() }, cx);
            cx.spawn_in(window, async move |workbench, cx| {
                let Ok(Some(file)) = picked.await else { return };
                let _ = workbench.update_in(cx, |workbench, window, cx| match std::fs::write(&file, "") {
                    Ok(()) => workbench.open_file(file, true, window, cx),
                    Err(error) => workbench.notify_error(&format!("Unable to create '{}': {error}", file.display())),
                });
            })
            .detach();
            Outcome::done()
        });
        // fileActions.ts `OpenActiveFileInEmptyWorkspace`; the port's file service has the `file` scheme only.
        self.commands.register("workbench.action.files.showOpenedFileInNewWindow", |workbench, _, window, cx| {
            let file = workbench.editors.active().filter(|editor| editor.document().scheme == "file").map(|editor| editor.document().path.clone());
            let Some(file) = file else {
                let _ = dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Critical, &crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#openFileToShowInNewWindow.unsupportedschema"), "The active editor must contain an openable resource."), None, &[&crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#okButton"), "&&OK")], None, cx);
                return Outcome::done();
            };
            super::host::open_new_window(Some(file), cx);
            Outcome::done()
        });
    }

    /// The local path a window is found by: its workspace file or its `file` folder. None for a folder of another
    /// scheme, which no local path equals (windowsFinder.ts `findWindowOnWorkspaceOrFolder` compares URIs).
    pub(super) fn workspace_location(&self) -> Option<PathBuf> {
        let workspace = self.workspace()?;
        workspace.file.clone().or_else(|| workspace.folders.first().and_then(|folder| folder.local_path()).map(Path::to_path_buf))
    }

    /// `pickFileFolderAndOpen`, `pickFileAndOpen` and `pickFolderAndOpen` of the native dialogs: what is picked
    /// opens with the options' `forceNewWindow`, `false` from the menus.
    fn pick_and_open(&mut self, pick: Pick, force_new_window: bool, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let picked = self.pick_to_open(pick, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Ok(paths) = picked.await else { return };
            if paths.is_empty() {
                return;
            }
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                workbench.open_window(paths.into_iter().map(Openable::of).collect(), None, force_new_window, window, cx);
            });
        })
        .detach();
        Outcome::done()
    }

    /// windowsMainService.ts `open` from this window (`shouldOpenNewWindow`, `doOpen`): without workspaces the files
    /// open here, or in a new window with `forceNewWindow` or `window.openFilesInNewWindow` `on`. With workspaces the
    /// files open in the first one's window, which replaces this window unless `forceNewWindow` or
    /// `window.openFoldersInNewWindow` `on`; the others get windows of their own. `at` is the files' line and column.
    /// Paths that do not exist show the "Path does not exist" box; returns whether anything opened.
    pub(super) fn open_window(&mut self, openables: Vec<Openable>, at: Option<(u32, u32)>, force_new_window: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.open_window_with(openables, at, OpenConfig { force_new_window, ..OpenConfig::default() }, window, cx)
    }

    /// `open_window` with the whole `OpenConfig`, as `vscode.openFolder` asks.
    pub(super) fn open_window_with(&mut self, openables: Vec<Openable>, at: Option<(u32, u32)>, config: OpenConfig, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // `doExtractPathsFromAPI` resolves every path before anything opens: a path on a host that is not allowed
        // holds the whole request until its prompt is answered.
        if let Some(refused) = openables.iter().position(|openable| !files::unc::is_unc_access_allowed(openable.path())) {
            self.confirm_unc_host(openables, refused, at, config, window, cx);
            return false;
        }
        let mut opened = false;
        let mut files = FilesToOpen::default();
        let mut workspaces = Vec::new();
        for openable in openables {
            if !openable.path().exists() {
                let detail = crate::nls::localize_args("vs/platform/windows/electron-main/windowsMainService#pathNotExistDetail", "The path '{0}' does not exist on this computer.", &[&path_label(openable.path(), None)]);
                let _ = dialog::show_message_box(window, crate::dialog::InTests::Show, PromptLevel::Info, &crate::nls::localize_key(Some("vs/platform/windows/electron-main/windowsMainService#pathNotExistTitle"), "Path does not exist"), Some(&detail), &[&crate::nls::localize_key(Some("vs/platform/windows/electron-main/windowsMainService#ok"), "&&OK")], None, cx);
                continue;
            }
            opened = true;
            match openable {
                Openable::File(path) => files.open.push(FileToOpen { path, line: at.map(|at| at.0), column: at.map(|at| at.1) }),
                Openable::Workspace(path) => workspaces.push(path),
            }
        }
        if !files.is_empty() && !config.no_recent_entry {
            let entries = files.open.iter().map(|file| recently_opened::entry(RecentKind::File, &file.path, None)).collect();
            recently_opened::add(&mut self.shared_storage.lock().unwrap(), entries);
            self.recently_opened_changed(window, cx);
        }
        let mut files = Some(files).filter(|files| !files.is_empty());
        let mut folder_in_new_window = config.folders_in_new_window(&self.setting("window.openFoldersInNewWindow"));
        let files_in_new_window = config.files_in_new_window(&self.setting("window.openFilesInNewWindow"), self.development.is_some());
        if workspaces.is_empty()
            && let Some(files) = files.take()
        {
            match files_in_new_window {
                true => super::host::open_window_request(None, config.window_request(files), cx),
                false => self.open_command_line_files(files, None, window, cx),
            }
        }
        let current = self.workspace_location();
        for path in workspaces {
            // A workspace already open in this window is focused, not opened again.
            if current.as_deref().is_some_and(|current| super::host::same_location(current, &path)) {
                if let Some(files) = files.take() {
                    self.open_command_line_files(files, None, window, cx);
                }
            } else if folder_in_new_window || super::host::window_on(&path, Some(window.window_handle()), cx).is_some() {
                // `doOpen`: a window already on the workspace takes the files and comes to the front, even when this
                // one would be reused.
                super::host::open_window_request(Some(Openable::Workspace(path)), config.window_request(files.take().unwrap_or_default()), cx);
            } else {
                self.relaunch_with(ShutdownReason::Load, Some(config::workspace::Workspace::unread(path)), files.take().unwrap_or_default(), &config, window, cx);
            }
            folder_in_new_window = true;
        }
        cx.notify();
        opened
    }

    /// windowsMainService.ts `onUNCHostNotAllowed` for `openables[refused]`: Allow opens the whole request with the
    /// host allowed for this session, and with the checkbox in `security.allowedUNCHosts` too; Cancel opens the rest
    /// without it; Learn More shows the dialog again.
    fn confirm_unc_host(&self, mut openables: Vec<Openable>, refused: usize, at: Option<(u32, u32)>, config: OpenConfig, window: &mut Window, cx: &mut Context<Self>) {
        let path = openables[refused].path().to_path_buf();
        let host = files::unc::unc_host(&path.to_string_lossy().replace('/', "\\")).unwrap_or_default().to_owned();
        let message = crate::nls::localize_args("vs/platform/windows/electron-main/windowsMainService#confirmOpenMessage", "The host '{0}' was not found in the list of allowed hosts. Do you want to allow it anyway?", &[&host]);
        let detail = crate::nls::localize_args("vs/platform/windows/electron-main/windowsMainService#confirmOpenDetail", "The path '{0}' uses a host that is not allowed. Unless you trust the host, you should press 'Cancel'", &[&path_label(&path, None)]);
        let checkbox = crate::nls::localize_args("vs/platform/windows/electron-main/windowsMainService#doNotAskAgain", "Permanently allow host '{0}'", &[&host]);
        cx.spawn_in(window, async move |workbench, cx| {
            loop {
                let Ok(answer) = workbench.update_in(cx, |_, window, cx| dialog::show_message_box(window, crate::dialog::InTests::Show, PromptLevel::Warning, &message, Some(&detail), &[&crate::nls::localize_key(Some("vs/platform/windows/electron-main/windowsMainService#allow"), "&&Allow"), &crate::nls::localize_key(Some("vs/platform/windows/electron-main/windowsMainService#learnMore"), "&&Learn More"), &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], Some(&checkbox), cx)) else { return };
                let Ok((button, permanently)) = answer.await else { return };
                match button {
                    0 => {
                        // `doResolveFilePath` again with the host allowed: a folder on it is a folder, the refused
                        // path or any other on the host. Only that check needed the host, so the request's other roles
                        // (a workspace file among the files) stay.
                        for openable in &mut openables {
                            if let Openable::File(path) = openable
                                && path.is_dir()
                            {
                                *openable = Openable::Workspace(path.clone());
                            }
                        }
                        break drop(workbench.update_in(cx, |workbench, window, cx| workbench.allow_unc_host(&host, permanently, openables, at, config, window, cx)));
                    }
                    1 => drop(cx.update(|_, cx| cx.open_url("https://aka.ms/vscode-windows-unc"))),
                    _ => {
                        openables.remove(refused);
                        break drop(workbench.update_in(cx, |workbench, window, cx| workbench.open_window_with(openables, at, config, window, cx)));
                    }
                }
            }
        })
        .detach();
    }

    /// window.ts `vscode:configureAllowedUNCHost` for the permanent allow, Windows only.
    fn allow_unc_host(&mut self, host: &str, permanently: bool, openables: Vec<Openable>, at: Option<(u32, u32)>, config: OpenConfig, window: &mut Window, cx: &mut Context<Self>) {
        files::unc::add_unc_host_to_allowlist(host);
        if permanently && cfg!(windows) {
            let mut hosts: Vec<Value> = self.setting("security.allowedUNCHosts").as_array().cloned().unwrap_or_default();
            if !hosts.iter().any(|allowed| allowed == host) {
                hosts.push(host.into());
                self.update_user_setting("security.allowedUNCHosts", Value::Array(hosts));
            }
        }
        self.open_window_with(openables, at, config, window, cx);
    }

    /// windowActions.ts `OpenRecentAction`: the recent folders and workspaces, then the recent files.
    fn show_open_recent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let recent = recently_opened::load(&mut self.shared_storage.lock().unwrap());
        let current = self.workspace_location();
        let has_workspaces = recent.workspaces.iter().any(|entry| recently_opened::kind(entry) == Some(RecentKind::Workspace));
        let folders_label = if has_workspaces { crate::nls::localize_key(Some("vs/workbench/browser/actions/windowActions#workspacesAndFolders"), "folders & workspaces").into_owned() } else { crate::nls::localize_key(Some("vs/workbench/browser/actions/windowActions#folders"), "folders").into_owned() };
        let mut entries = vec![Entry::Separator(Some(folders_label))];
        let mut picks = Vec::new();
        // Entries of other schemes (remote) are left out: the port opens `file` paths only.
        for entry in recent.workspaces.into_iter().filter(|entry| recently_opened::path(entry).is_some()) {
            entries.push(Entry::Item(recent_pick(&entry, picks.len() as i64, current.as_deref())));
            picks.push(entry);
        }
        let workspace_picks = picks.len();
        entries.push(Entry::Separator(Some(crate::nls::localize_key(Some("vs/workbench/browser/actions/windowActions#files"), "files").into_owned())));
        for entry in recent.files.into_iter().filter(|entry| recently_opened::path(entry).is_some()) {
            entries.push(Entry::Item(recent_pick(&entry, picks.len() as i64, current.as_deref())));
            picks.push(entry);
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/browser/actions/windowActions#openRecentPlaceholderMac"), "Select to open (hold Cmd-key to force new window or Option-key for same window)").into_owned());
        input.match_on_description = true;
        // windowActions.ts `BaseOpenRecentAction`: `contextKey: inRecentFilesPicker`, whose Ctrl+R moves on.
        input.context_key = Some("inRecentFilesPicker");
        input.set_items(entries);
        let first_is_current = workspace_picks > 0 && recently_opened::path(&picks[0]) == current;
        if picks.len() > usize::from(first_is_current) {
            input.set_active_items(&[i64::from(first_is_current)]);
        }
        let id = self.quick_inputs.add(input, Owner::RecentlyOpened(picks));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    pub fn recently_opened_event(&mut self, id: i64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Owner::RecentlyOpened(picks)) = self.quick_inputs.owner(id) else { return };
        match event {
            Event::Accept(_) => {
                let Some(input) = self.quick_inputs.get(id) else { return };
                let Some(&handle) = input.selected_handles().first() else { return };
                let openable = recent_openable(&picks[handle as usize]);
                let force_new_window = window.modifiers().platform;
                self.hide_quick_input_by_id(id, window, cx);
                self.open_window(vec![openable], None, force_new_window, window, cx);
            }
            // The button of the window's own workspace only tells it is open here; the others remove their entry.
            Event::TriggerItemButton(handle, _, _) => {
                let entry = &picks[handle as usize];
                if recently_opened::path(entry) == self.workspace_location() && recently_opened::kind(entry) != Some(RecentKind::File) {
                    return;
                }
                let uri = recently_opened::location(entry).to_string();
                recently_opened::remove(&mut self.shared_storage.lock().unwrap(), &[&uri]);
                if let Some(input) = self.quick_inputs.get_mut(id) {
                    input.remove_item(handle);
                }
                self.recently_opened_changed(window, cx);
            }
            Event::Hide => self.quick_inputs.remove(id),
            _ => {}
        }
    }

    /// `ClearRecentFilesAction`: after the confirmation, the global list and the editor history are cleared.
    fn clear_recently_opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let answer = dialog::show_message_box(window, crate::dialog::InTests::Confirm, PromptLevel::Warning, &crate::nls::localize_key(Some("vs/platform/workspaces/electron-main/workspacesHistoryMainService#confirmClearRecentsMessage"), "Do you want to clear all recently opened files and workspaces?"), Some(&crate::nls::localize_key(Some("vs/platform/workspaces/electron-main/workspacesHistoryMainService#confirmClearDetail"), "This action is irreversible!")), &[&crate::nls::localize_key(Some("vs/platform/workspaces/electron-main/workspacesHistoryMainService#clearButtonLabel"), "&&Clear"), &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], None, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Ok((0, _)) = answer.await else { return };
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                recently_opened::clear(&mut workbench.shared_storage.lock().unwrap());
                workbench.clear_editor_history();
                workbench.recently_opened_changed(window, cx);
            });
        })
        .detach();
    }

    /// `onDidChangeRecentlyOpened`: the menu bar's Open Recent entries follow the list.
    pub(super) fn recently_opened_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recently_opened = recently_opened::load(&mut self.shared_storage.lock().unwrap());
        self.update_menubar(window, cx);
        self.update_dock_documents(cx);
    }

    /// `macOSRecentDocumentsUpdater`: the Dock's recent documents follow the list 800 ms after its last change, from
    /// whichever window changed it. The disk is read off the main thread, and AppKit hears only of a changed list.
    fn update_dock_documents(&mut self, cx: &mut Context<Self>) {
        if !cfg!(target_os = "macos") {
            return;
        }
        let storage = self.shared_storage.clone();
        let update = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(DOCK_DOCUMENTS_DELAY).await;
            let documents = cx.background_executor().spawn(async move {
                let recent = recently_opened::load(&mut storage.lock().unwrap());
                recently_opened::dock_documents(&recent, |path| std::fs::metadata(path).ok().map(|metadata| metadata.is_dir()))
            }).await;
            cx.update(|cx| {
                let dock = cx.default_global::<DockDocuments>();
                if dock.sent.as_ref() != Some(&documents) {
                    recently_opened::set_dock_documents(&documents);
                    dock.sent = Some(documents);
                }
            });
        });
        // A new change cancels the waiting update, as `ThrottledDelayer.trigger` does.
        cx.default_global::<DockDocuments>().update = Some(update);
    }

    /// menubarControl.ts `onDidChangeWindowFocus`: other windows (processes) change the list, so it is read again
    /// whenever this window gains focus.
    pub fn watch_recently_opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.recently_opened_changed(window, cx);
        cx.observe_window_activation(window, |workbench, window, cx| {
            if window.is_window_active() {
                workbench.recently_opened_changed(window, cx);
            }
        })
        .detach();
    }
}

pub fn recent_openable(entry: &Value) -> Openable {
    let path = sanitized(&recently_opened::path(entry).expect("picks are `file` entries"));
    match recently_opened::kind(entry) {
        Some(RecentKind::File) => Openable::File(path),
        _ => Openable::Workspace(path),
    }
}

/// `toQuickPick`: the label split into name and parent path, and the entry's button.
fn recent_pick(entry: &Value, handle: i64, current: Option<&Path>) -> Item {
    let path = recently_opened::path(entry).expect("picks are `file` entries");
    let kind = recently_opened::kind(entry);
    let full_label = recently_opened::label(entry);
    let (name, parent) = split_recent_label(&full_label);
    let button = match kind {
        Some(RecentKind::File) | None => None,
        Some(kind) if Some(path.as_path()) == current => Some(Button {
            handle: 0,
            codicon: Some("window-active".into()),
            tooltip: Some(if kind == RecentKind::Workspace { crate::nls::localize_key(Some("vs/workbench/browser/actions/windowActions#activeOpenedRecentlyOpenedWorkspace"), "Workspace Opened in Active Window").into_owned() } else { crate::nls::localize_key(Some("vs/workbench/browser/actions/windowActions#activeOpenedRecentlyOpenedFolder"), "Folder Opened in Active Window").into_owned() }),
            always_visible: true,
            ..Button::default()
        }),
        Some(_) => None,
    };
    let button = button.unwrap_or_else(|| Button { handle: 0, codicon: Some("close".into()), tooltip: Some(crate::nls::localize_key(Some("vs/workbench/browser/actions/windowActions#remove"), "Remove from Recently Opened").into_owned()), ..Button::default() });
    Item {
        handle,
        label: name,
        description: Some(parent),
        folder_icon: kind == Some(RecentKind::Folder),
        root_folder_icon: kind == Some(RecentKind::Workspace),
        file_icon: Some(path),
        buttons: vec![button],
        ..Item::default()
    }
}

/// labels.ts `splitRecentLabel`: the name and the parent path of a recent label. A remote suffix
/// (` [SSH: host]`) stays on the name.
pub fn split_recent_label(label: &str) -> (String, String) {
    if let Some(rest) = label.strip_suffix(']')
        && let Some(index) = rest.rfind(" [")
    {
        let (name, parent) = split_name(&label[..index]);
        return (format!("{name}{}", &label[index..]), parent);
    }
    split_name(label)
}

/// labels.ts `splitName`: posix `basename` and `dirname` when the path has a `/`, else the win32 ones,
/// so `C:\a\b` is `b` in `C:\a`. A root alone is the name, with no parent.
fn split_name(full_path: &str) -> (String, String) {
    let (name, parent) = if full_path.contains('/') {
        let trimmed = full_path.trim_end_matches('/');
        match trimmed.rsplit_once('/') {
            Some(("", name)) => (name, "/"),
            Some((parent, name)) => (name, parent),
            None if trimmed.is_empty() => ("", "/"),
            None => (trimmed, "."),
        }
    } else {
        (win32_basename(full_path), win32_dirname(full_path))
    };
    if name.is_empty() { (parent.to_string(), String::new()) } else { (name.to_string(), parent.to_string()) }
}

fn is_win32_separator(byte: u8) -> bool {
    byte == b'\\' || byte == b'/'
}

fn has_drive_letter(path: &[u8]) -> bool {
    path.len() >= 2 && path[0].is_ascii_alphabetic() && path[1] == b':'
}

/// Node's `path.win32.basename`.
fn win32_basename(path: &str) -> &str {
    let bytes = path.as_bytes();
    let mut start = if has_drive_letter(bytes) { 2 } else { 0 };
    let mut end = None;
    for index in (start..bytes.len()).rev() {
        if is_win32_separator(bytes[index]) {
            if end.is_some() {
                start = index + 1;
                break;
            }
        } else if end.is_none() {
            end = Some(index + 1);
        }
    }
    end.map_or("", |end| &path[start..end])
}

/// Node's `path.win32.dirname`.
fn win32_dirname(path: &str) -> &str {
    let bytes = path.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return ".";
    }
    if len == 1 {
        return if is_win32_separator(bytes[0]) { path } else { "." };
    }
    let mut root_end = None;
    let mut offset = 0;
    if is_win32_separator(bytes[0]) {
        root_end = Some(1);
        offset = 1;
        if is_win32_separator(bytes[1]) {
            // A UNC root: `\\server\share`.
            let mut j = 2;
            let mut last = j;
            while j < len && !is_win32_separator(bytes[j]) {
                j += 1;
            }
            if j < len && j != last {
                last = j;
                while j < len && is_win32_separator(bytes[j]) {
                    j += 1;
                }
                if j < len && j != last {
                    last = j;
                    while j < len && !is_win32_separator(bytes[j]) {
                        j += 1;
                    }
                    if j == len {
                        return path;
                    }
                    if j != last {
                        root_end = Some(j + 1);
                        offset = j + 1;
                    }
                }
            }
        }
    } else if has_drive_letter(bytes) {
        let end = if len > 2 && is_win32_separator(bytes[2]) { 3 } else { 2 };
        root_end = Some(end);
        offset = end;
    }
    let mut end = None;
    let mut matched_separator = true;
    for index in (offset..len).rev() {
        if is_win32_separator(bytes[index]) {
            if !matched_separator {
                end = Some(index);
                break;
            }
        } else {
            matched_separator = false;
        }
    }
    match end.or(root_end) {
        Some(end) => &path[..end],
        None => ".",
    }
}

#[cfg(test)]
mod tests;
