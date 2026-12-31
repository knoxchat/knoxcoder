//! workspaceEditingService.ts (browser and electron-browser), workspaceCommands.ts, workspaceActions.ts and the
//! `removeRootFolder` command of fileCommands.ts: adding and removing workspace folders, untitled workspaces in
//! `<user data>/Workspaces`, Save Workspace As, Duplicate Workspace and `$updateWorkspaceFolders`.

use std::path::{Path, PathBuf};
use std::time::Duration;

use config::configuration::Overrides;
use config::registry::Scope;
use config::workspace::{UNTITLED_WORKSPACE_NAME, Workspace, WorkspaceFolder, folder_key, is_untitled_workspace, rewrite_for_new_location, stored_folder, stored_uri_folder, updated_folders};
use gpui::{AsyncWindowContext, Context, PromptLevel, WeakEntity, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::backup_tracker::{BackupWorkspace, backup_home};
use super::file_dialogs::WORKSPACE_FILTER;
use super::lifecycle::ShutdownReason;
use crate::commands::Outcome;
use crate::dialog;
use crate::file_dialog::FileDialog;
use crate::quick_input::{Entry, Item, Kind, QuickInput, path_label};
use crate::{WindowRequest, open_window_or_log};

/// `IWorkspaceFolderCreationData`: a folder and the name it shows under.
pub type FolderToAdd = (WorkspaceFolder, Option<String>);

/// A `file` folder to add at `path`, its trailing separator removed.
pub fn file_folder_to_add(path: PathBuf, name: Option<String>) -> FolderToAdd {
    (WorkspaceFolder::file(without_trailing_separator(path), String::new()), name)
}

/// The workspace's own folders that `--remove` names by path or `--folder-uri`, matched by the URI's comparison key
/// as `remove_workspace_folders` matches them, so the confirmation names each as the workspace does
/// (`confirmRemoveFolders`, a custom name included). A folder the workspace lacks is left out: removing it changes nothing.
pub fn workspace_folders_to_remove(existing: &[WorkspaceFolder], paths: Vec<PathBuf>, uris: Vec<crate::uri::Uri>) -> Vec<WorkspaceFolder> {
    let files = paths.into_iter().map(|path| file_folder_to_add(path, None).0);
    let uris = uris.into_iter().map(|uri| WorkspaceFolder::new(uri, String::new()));
    let keys: Vec<String> = files.chain(uris).map(|folder| folder_key(&folder)).collect();
    existing.iter().filter(|have| keys.contains(&folder_key(have))).cloned().collect()
}

/// A folder of another scheme to add, without a trailing separator (`removeTrailingPathSeparator`, resources.ts
/// `hasTrailingPathSeparator`): one `/` off a path longer than `/` whose `fsPath` is not a drive root.
pub fn uri_folder_to_add(uri: crate::uri::Uri, name: Option<String>) -> FolderToAdd {
    let drive_root = matches!(uri.fs_path().as_bytes(), [letter, b':', b'/' | b'\\'] if letter.is_ascii_alphabetic());
    let uri = match uri.path.len() > 1 && uri.path.ends_with('/') && !drive_root {
        true => uri.with(|uri| {
            uri.path.pop();
        }).unwrap_or(uri),
        false => uri,
    };
    (WorkspaceFolder::new(uri, String::new()), name)
}

impl Workbench {
    pub(super) fn register_workspace_editing_commands(&mut self) {
        for id in ["addRootFolder", "workbench.action.addRootFolder"] {
            self.commands.register(id, |workbench, _, window, cx| {
                workbench.pick_and_add_folders(window, cx);
                Outcome::done()
            });
        }
        self.commands.register("workbench.action.removeRootFolder", |workbench, _, window, cx| {
            workbench.pick_and_remove_folder(window, cx);
            Outcome::done()
        });
        // fileCommands.ts REMOVE_ROOT_FOLDER_COMMAND_ID: the selected roots, else the picker.
        self.commands.register("removeRootFolder", |workbench, args, window, cx| {
            let roots = workbench.selected_roots(&args, window);
            match roots.is_empty() {
                true => workbench.pick_and_remove_folder(window, cx),
                false => workbench.remove_workspace_folders(&roots, false, window, cx),
            }
            Outcome::done()
        });
        self.commands.register("workbench.action.saveWorkspaceAs", |workbench, _, window, cx| {
            let picked = workbench.pick_new_workspace_path(cx);
            cx.spawn_in(window, async move |workbench, cx| {
                let Ok(Some(target)) = picked.await else { return };
                let _ = workbench.update_in(cx, |workbench, window, cx| workbench.save_workspace_as(target, window, cx));
            })
            .detach();
            Outcome::done()
        });
        self.commands.register("workbench.action.duplicateWorkspaceInNewWindow", |workbench, _, _, cx| {
            workbench.duplicate_workspace(cx);
            Outcome::done()
        });
    }

    /// `$updateWorkspaceFolders`: the status message, then `updateFolders` with errors going back to the extension and
    /// without the remove-folder confirmation (`force`).
    pub(crate) fn api_update_workspace_folders(&mut self, args: &[Value], window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let extension = args.first().and_then(Value::as_str).unwrap_or_default();
        let index = args.get(1).and_then(Value::as_u64).unwrap_or_default() as usize;
        let delete_count = args.get(2).and_then(Value::as_u64).unwrap_or_default() as usize;
        let mut to_add = Vec::new();
        for folder in args.get(3).and_then(Value::as_array).into_iter().flatten() {
            let name = folder["name"].as_str().map(str::to_owned);
            let uri = match crate::uri::Uri::from_json(&folder["uri"]) {
                Ok(uri) => uri,
                Err(error) => return Outcome::Ready(Err(crate::commands::error_value(&error))),
            };
            to_add.push(match uri.scheme.as_str() {
                "file" => file_folder_to_add(PathBuf::from(uri.fs_path()), name),
                _ => uri_folder_to_add(uri, name),
            });
        }
        self.show_status(folders_status_message(extension, to_add.len(), delete_count), Duration::from_secs(10), window, cx);
        Outcome::Ready(self.update_workspace_folders(index, delete_count, to_add, true, window, cx).map(|()| Value::Null).map_err(|error| crate::commands::error_value(&error)))
    }

    /// `updateFolders(index, deleteCount, foldersToAdd, { force })`: unless `force`, the folders that leave and are not
    /// added again ask for the remove-folder confirmation first (`getLeavingFolders`).
    pub(crate) fn update_workspace_folders(&mut self, index: usize, delete_count: usize, to_add: Vec<FolderToAdd>, force: bool, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        // The folders to delete are taken before the confirmation awaits: a change meanwhile does not move them.
        let to_delete: Vec<WorkspaceFolder> = self.workspace().map(|workspace| workspace.folders.iter().skip(index).take(delete_count).cloned().collect()).unwrap_or_default();
        let leaving: Vec<WorkspaceFolder> = to_delete.iter().filter(|folder| !to_add.iter().any(|(added, _)| same_folder(added, folder))).cloned().collect();
        if !force && let Some(confirmed) = self.confirm_remove_folders(&leaving, window, cx) {
            cx.spawn_in(window, async move |workbench, cx| {
                if confirmed.await {
                    let _ = workbench.update_in(cx, |workbench, window, cx| workbench.change_workspace_folders(index, to_add, &to_delete, window, cx).map_err(|error| workbench.notify_error(error)));
                }
            })
            .detach();
            return Ok(());
        }
        self.change_workspace_folders(index, to_add, &to_delete, window, cx)
    }

    /// `updateFolders` once confirmed: `to_delete` removed and `to_add` added at `index`.
    fn change_workspace_folders(&mut self, index: usize, to_add: Vec<FolderToAdd>, to_delete: &[WorkspaceFolder], window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        match (to_add.is_empty(), to_delete.is_empty()) {
            (true, true) => Ok(()),
            (false, true) => self.add_workspace_folders(to_add, Some(index), window, cx),
            (true, false) => {
                self.remove_workspace_folders(to_delete, true, window, cx);
                Ok(())
            }
            (false, false) if self.includes_single_folder_workspace(to_delete) => {
                self.create_and_enter_workspace(to_add, None, window, cx);
                Ok(())
            }
            (false, false) if !self.in_workspace() => self.add_workspace_folders(to_add, Some(index), window, cx),
            (false, false) => self.write_workspace_folders(&to_add, to_delete, Some(index), window, cx),
        }
    }

    /// `doAddFolders`: in a folder or empty window the folders and the window's enter a new untitled workspace.
    pub(super) fn add_workspace_folders(&mut self, to_add: Vec<FolderToAdd>, index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        if self.in_workspace() {
            return self.write_workspace_folders(&to_add, &[], index, window, cx);
        }
        let current: Vec<FolderToAdd> = self.workspace().map(|workspace| workspace.folders.iter().map(|folder| (folder.clone(), None)).collect()).unwrap_or_default();
        let had = current.len();
        let mut folders = current;
        let at = index.unwrap_or(folders.len()).min(folders.len());
        folders.splice(at..at, to_add);
        let mut distinct: Vec<FolderToAdd> = Vec::new();
        for folder in folders {
            if !distinct.iter().any(|(kept, _)| same_folder(kept, &folder.0)) {
                distinct.push(folder);
            }
        }
        if (had == 0 && distinct.is_empty()) || (had == 1 && distinct.len() == 1) {
            return Ok(());
        }
        self.create_and_enter_workspace(distinct, None, window, cx);
        Ok(())
    }

    /// `removeFolders(folders, { force })`: removing a folder window's folder enters an empty untitled workspace.
    pub(super) fn remove_workspace_folders(&mut self, to_remove: &[WorkspaceFolder], force: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !force && let Some(confirmed) = self.confirm_remove_folders(to_remove, window, cx) {
            let to_remove = to_remove.to_vec();
            cx.spawn_in(window, async move |workbench, cx| {
                if confirmed.await {
                    let _ = workbench.update_in(cx, |workbench, window, cx| workbench.remove_workspace_folders(&to_remove, true, window, cx));
                }
            })
            .detach();
            return;
        }
        if self.includes_single_folder_workspace(to_remove) {
            return self.create_and_enter_workspace(Vec::new(), None, window, cx);
        }
        if !self.in_workspace() {
            return;
        }
        if let Err(error) = self.write_workspace_folders(&[], to_remove, None, window, cx) {
            self.notify_error(error);
        }
    }

    /// `confirmRemoveFolders` with the `onWillRemoveFolders` vetoes of abstractTaskService.ts and debugService.ts:
    /// `None` when nothing runs against `folders`; else the "Stop and Remove" confirmation, true once what runs stopped.
    fn confirm_remove_folders(&self, folders: &[WorkspaceFolder], window: &mut Window, cx: &mut Context<Self>) -> Option<gpui::Task<bool>> {
        // Tasks and debug sessions run in local folders only.
        let paths: Vec<PathBuf> = folders.iter().filter_map(WorkspaceFolder::local_path).map(Path::to_path_buf).collect();
        let mut reasons: Vec<String> = Vec::new();
        for reason in self.task_remove_folders_vetoes(&paths).into_iter().chain(self.debug_remove_folders_veto(&paths)) {
            if !reasons.contains(&reason) {
                reasons.push(reason);
            }
        }
        if reasons.is_empty() {
            return None;
        }
        let names: Vec<String> = folders.iter().map(|folder| folder.name.clone()).collect();
        let message = match names.as_slice() {
            [name] => crate::nls::localize_args("vs/workbench/services/workspaces/browser/abstractWorkspaceEditingService#confirmRemoveFolder", "Remove the folder '{0}'?", &[name]),
            names => crate::nls::localize_args("vs/workbench/services/workspaces/browser/abstractWorkspaceEditingService#confirmRemoveFolders", "Remove the folders {0}?", &[&names.join(", ")]),
        };
        let detail = crate::nls::localize_args("vs/workbench/services/workspaces/browser/abstractWorkspaceEditingService#confirmRemoveFoldersDetail", "{0}\n\nRemoving stops them.", &[&reasons.join("\n")]);
        let answer = dialog::show_message_box(window, dialog::InTests::Confirm, PromptLevel::Warning, &message, Some(&detail), &[&crate::nls::localize_key(Some("vs/workbench/services/workspaces/browser/abstractWorkspaceEditingService#stopAndRemove"), "Stop and Remove"), &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], None, cx);
        Some(cx.spawn_in(window, async move |workbench, cx| {
            if !matches!(answer.await, Ok((0, _))) {
                return false;
            }
            let Ok(sessions_ended) = workbench.update_in(cx, |workbench, window, cx| {
                workbench.terminate_tasks_in_folders(&paths, window, cx);
                workbench.stop_debug_sessions_in_folders(&paths, window, cx)
            }) else {
                return false;
            };
            futures::future::join_all(sessions_ended).await;
            true
        }))
    }

    /// configurationService.ts `doUpdateFolders` and `setFolders`: the workspace file's `folders` written, then the
    /// window follows (`onWorkspaceConfigurationChanged`).
    fn write_workspace_folders(&mut self, to_add: &[FolderToAdd], to_remove: &[WorkspaceFolder], index: Option<usize>, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let file = self.workspace().and_then(|workspace| workspace.file.clone()).expect("called in a workspace");
        let content = std::fs::read_to_string(&file).map_err(|error| crate::nls::localize_args("vs/platform/files/common/fileService#err.read", "Unable to read file '{0}' ({1})", &[&file.to_string_lossy(), &error.to_string()]))?;
        let raw = config::json::parse(&content, &mut Vec::new(), config::json::ParseOptions { allow_trailing_comma: true, allow_empty_content: true, ..Default::default() }).unwrap_or_default();
        let configured = raw["folders"].as_array().cloned().unwrap_or_default();
        let Some(folders) = updated_folders(&configured, &file, to_add, to_remove, index) else { return Ok(()) };
        let before = self.model_creation_options();
        let change = self.settings.lock().unwrap().write_workspace_folders(&folders);
        let change = change.map_err(|_| crate::nls::localize_key(Some("vs/workbench/services/workspaces/browser/abstractWorkspaceEditingService#errorInvalidTaskConfiguration"), "Unable to write into workspace configuration file. Please open the file to correct errors/warnings in it and try again.").into_owned())?;
        self.workspace_folders_changed(&change, before, Some(window), cx);
        Ok(())
    }

    /// `onDidChangeWorkspaceFolders` listeners, with the folders already in the settings: the Explorer's roots, the
    /// extension host's workspace, the file watcher; `WorkspaceChangeExtHostRelauncher` restarts the extension host
    /// when the first folder changed, except while extension tests run.
    pub(super) fn workspace_folders_changed(&mut self, change: &config::model::Change, before: Vec<config::indentation::CreationOptions>, window: Option<&mut Window>, cx: &mut Context<Self>) {
        // The tabs' medium descriptions are relative to the folders.
        self.editor_groups.tab_descriptions.borrow_mut().clear();
        let Some(workspace) = self.settings.lock().unwrap().workspace.clone() else { return };
        let Some(tree) = self.folder.as_mut() else { return };
        // relauncher.contribution.ts compares the first folder's URI (`isEqual` of `extUri`: the path's case kept).
        let uri = |folder: &WorkspaceFolder| folder.uri().to_string(false);
        let first_changed = tree.workspace.folders.first().map(uri) != workspace.folders.first().map(uri);
        tree.workspace = workspace.clone();
        tree.invalidate_rows();
        self.host.send_workspace_data(&workspace);
        self.configuration_changed(change, before, cx);
        // configuration.ts `onDidChangeWorkspaceFolders`: the added folders' settings migrate too.
        self.migrate_configurations(cx);
        self.start_file_watcher(cx);
        self.sync_settings_watches();
        self.knox_folders_changed();
        // An added folder of another scheme waits for its provider's activation, then for its settings.
        if self.host.started {
            self.host.started = false;
            self.extension_host_activated(self.extension_host_starts, cx);
        }
        if let Some(window) = window.filter(|_| first_changed && !std::env::args().any(|arg| arg.starts_with("--extensionTestsPath"))) {
            self.restart_extension_host(&crate::nls::localize_key(Some("vs/workbench/contrib/relauncher/browser/relauncher.contribution#restartExtensionHost.reason"), "Changing workspace folders"), window, cx);
        }
        cx.notify();
    }

    /// `createAndEnterWorkspace`: a new untitled workspace with `folders`, saved to `path` when given.
    pub(super) fn create_and_enter_workspace(&mut self, folders: Vec<FolderToAdd>, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = &path
            && !self.is_valid_target_workspace_path(path, window, cx)
        {
            return;
        }
        let user_data = cx.global::<crate::AppState>().user_data.clone();
        let result = create_untitled_workspace(&user_data, &folders).and_then(|untitled| match path {
            Some(path) => {
                let saved = self.save_workspace_file_as(&untitled, &path, cx);
                delete_untitled_workspace(&user_data, &untitled);
                saved.map(|()| path)
            }
            None => {
                self.set_current_profile_for_workspace(&untitled, cx);
                Ok(untitled)
            }
        });
        match result {
            Ok(file) => self.enter_workspace(file, window, cx),
            Err(error) => self.notify_error(error.to_string()),
        }
    }

    /// `saveAndEnterWorkspace`, or `createAndEnterWorkspace` with this window's folders outside a workspace.
    fn save_workspace_as(&mut self, target: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.workspace().and_then(|workspace| workspace.file.clone());
        let Some(current) = current else {
            let folders = self.workspace().map(|workspace| workspace.folders.iter().map(|folder| (folder.clone(), None)).collect()).unwrap_or_default();
            return self.create_and_enter_workspace(folders, Some(target), window, cx);
        };
        if current == target {
            return self.save_workspace(&current, cx);
        }
        if !self.is_valid_target_workspace_path(&target, window, cx) {
            return;
        }
        match self.save_workspace_file_as(&current, &target, cx) {
            Ok(()) => self.enter_workspace(target, window, cx),
            Err(error) => self.notify_error(error.to_string()),
        }
    }

    /// `setProfileForWorkspace` of a new workspace file when this window runs a profile other than the default.
    fn set_current_profile_for_workspace(&mut self, file: &Path, cx: &mut Context<Self>) {
        let Some(current) = self.user_data_profiles.state.as_ref().map(|state| &state.current).filter(|current| !current.is_default) else { return };
        let (workspace, id) = (storage::profiles::WorkspaceId::Uri(crate::editor_history::file_uri_string(file)), current.id.clone());
        if let Err(error) = self.edit_profiles(cx, |profiles, storage| profiles.set_profile_for_workspace(&workspace, &id, storage)) {
            self.notify_error(error);
        }
    }

    /// `saveWorkspace`: the open workspace file saved even when clean, or written again when it was deleted.
    fn save_workspace(&mut self, file: &Path, cx: &mut Context<Self>) {
        if self.editors.model("file", file).is_some() {
            let _ = self.save_resource(&json!({ "scheme": "file", "path": file.to_string_lossy() }), cx);
            return;
        }
        if file.exists() {
            return;
        }
        let content = rewrite_for_new_location("{\n\t\"folders\": []\n}", file, file);
        if let Err(error) = std::fs::write(file, content) {
            self.notify_error(error.to_string());
        }
    }

    /// `saveWorkspaceAs`: a saved target takes this window's profile, then the workspace file's text with its folders
    /// rewritten for `target`, then the target trusted when this window is (`trustWorkspaceConfiguration`).
    fn save_workspace_file_as(&mut self, source: &Path, target: &Path, cx: &mut Context<Self>) -> std::io::Result<()> {
        if !is_own_untitled_workspace(&cx.global::<crate::AppState>().user_data, target) {
            self.set_current_profile_for_workspace(target, cx);
        }
        if same_path(source, target) {
            return Ok(());
        }
        let content = std::fs::read_to_string(source)?;
        std::fs::write(target, rewrite_for_new_location(&content, source, target))?;
        if self.workspace().is_some() && self.workspace_trust.is_trusted() {
            let empty_window_trusted = self.setting("security.workspace.trust.emptyWindow") == true;
            let target = crate::workspace_trust::TrustUri::File(target.to_path_buf());
            let _ = self.workspace_trust.set_uris_trust(&[target], true, &mut self.workspace_storage.lock().unwrap(), empty_window_trusted);
        }
        Ok(())
    }

    /// nativeWorkspaceEditingService.ts `enterWorkspace`: the extension host stops unless vetoed, the window's
    /// configuration, backups and storage move to the workspace in place (`doEnterWorkspace`,
    /// workspacesManagementMainService.ts `doEnterWorkspace`, `storageService.switch(workspace, true)`), then the host
    /// starts again on it.
    fn enter_workspace(&mut self, file: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let stopped = self.stop_extension_hosts(&crate::nls::localize_key(Some("vs/workbench/services/workspaces/electron-browser/workspaceEditingService#restartExtensionHost.reason"), "Opening a multi-root workspace"), window, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            if stopped.await {
                let Ok(operations) = workbench.update(cx, |workbench, cx| {
                    workbench.suspend_backups(true, cx);
                    workbench.lifecycle.backups.text_operations()
                }) else { return };
                futures::future::join_all(operations).await;
                let _ = workbench.update_in(cx, |workbench, window, cx| {
                    workbench.do_enter_workspace(file, window, cx);
                    workbench.suspend_backups(false, cx);
                });
            }
        })
        .detach();
    }

    fn do_enter_workspace(&mut self, file: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let old_workspace = self.workspace().cloned();
        let workspace = Workspace::open(file.clone());
        if old_workspace.as_ref().is_some_and(|workspace| workspace.file.is_none())
            && let Err(error) = self.copy_workspace_settings(&file, |scope| scope == Scope::Window)
        {
            self.notify_error(error);
        }
        let before = self.model_creation_options();
        let change = self.settings.lock().unwrap().set_workspace(workspace.clone());

        let user_data = cx.global::<crate::AppState>().user_data.clone();
        let id = exthost::session::workspace_id(&workspace);
        self.backup_before_shutdown();
        if let Some(old_backups) = self.lifecycle.backups.home.take() {
            let new_backups = backup_home(&user_data, BackupWorkspace::Workspace { id: &id, config: &file });
            if old_backups.exists()
                && let Err(error) = move_backups(&user_data, &old_backups, &new_backups)
            {
                eprintln!("[workspaces] moving the backups to {}: {error}", new_backups.display());
            }
            self.lifecycle.backups.home = Some(new_backups);
        }
        if let Some(old_file) = old_workspace.and_then(|workspace| workspace.file) {
            delete_untitled_workspace(&user_data, &old_file);
        }
        self.will_save_state();
        let target = user_data.join("User/workspaceStorage").join(&id);
        let switched = copy_storage(&self.workspace_storage.lock().unwrap(), &target);
        match switched {
            Ok(storage) => *self.workspace_storage.lock().unwrap() = storage,
            Err(error) => eprintln!("[workspaces] copying the workspace storage to {}: {error}", target.display()),
        }

        // explorerView.ts `setTreeInput`: a new input without view state, its first five roots expanded.
        self.folder = Some(crate::explorer::FileTree::new(workspace.clone(), self.settings.clone()));
        self.workspace_folders_changed(&change, before, None, cx);
        let empty_window_trusted = self.setting("security.workspace.trust.emptyWindow") == true;
        if self.workspace_trust.set_workspace(&workspace, &mut self.workspace_storage.lock().unwrap(), empty_window_trusted) {
            let before = self.model_creation_options();
            let change = self.settings.lock().unwrap().update_workspace_trust(self.workspace_trust.is_trusted());
            self.configuration_changed(&change, before, cx);
        }
        // workspacesHistoryMainService.ts: entering a workspace adds it to the recently opened.
        crate::add_recently_opened(&mut self.shared_storage.lock().unwrap(), Some(&workspace), std::iter::empty());
        self.start_extension_hosts(window, cx);
        self.show_trust_modal_on_start(window, cx);
    }

    /// DuplicateWorkspaceInNewWindowAction: an untitled workspace with this window's folders and its workspace
    /// settings (`copyWorkspaceSettings`) opens in a new window.
    fn duplicate_workspace(&mut self, cx: &mut Context<Self>) {
        let folders: Vec<FolderToAdd> = self.workspace().map(|workspace| workspace.folders.iter().map(|folder| (folder.clone(), Some(folder.name.clone()))).collect()).unwrap_or_default();
        let user_data = cx.global::<crate::AppState>().user_data.clone();
        let file = match create_untitled_workspace(&user_data, &folders) {
            Ok(file) => file,
            Err(error) => return self.notify_error(error.to_string()),
        };
        if let Err(error) = self.copy_workspace_settings(&file, |scope| !config::registry::APPLICATION_SCOPES.contains(&scope)) {
            self.notify_error(error);
        }
        let request = WindowRequest { workspace: Some(Workspace::open(file)), ..WindowRequest::default() };
        cx.defer(move |cx| open_window_or_log(request, cx));
    }

    /// `doCopyWorkspaceSettings`: the workspace values of the registered settings whose scope `keep` takes.
    fn copy_workspace_settings(&self, file: &Path, keep: impl Fn(Scope) -> bool) -> Result<(), String> {
        let settings = self.settings.lock().unwrap();
        let mut copied = serde_json::Map::new();
        for key in &settings.configuration.workspace.keys {
            let Some(property) = settings.registry.property(key) else { continue };
            if !keep(property.scope) {
                continue;
            }
            copied.insert(key.clone(), settings.configuration.workspace.get_value(Some(key)).unwrap_or(Value::Null));
        }
        drop(settings);
        let content = std::fs::read_to_string(file).map_err(|error| error.to_string())?;
        let options = config::json_edit::FormattingOptions { insert_spaces: false, tab_size: 4, eol: "\n".into() };
        let edits = config::json_edit::set_property(&content, &[config::json::Segment::Key("settings".into())], Some(&Value::Object(copied)), &options);
        std::fs::write(file, config::json_edit::apply_edits(&content, &edits)).map_err(|error| error.to_string())
    }

    /// NativeWorkspaceEditingService `isValidTargetWorkspacePath`: a workspace open in another window is not
    /// written over.
    fn is_valid_target_workspace_path(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let this = window.window_handle().window_id();
        let open_elsewhere = cx.windows().into_iter().filter(|handle| handle.window_id() != this).filter_map(|handle| handle.downcast::<Workbench>()).any(|handle| {
            handle.read(cx).is_ok_and(|workbench| workbench.workspace().and_then(|workspace| workspace.file.as_deref()).is_some_and(|file| same_path(file, path)))
        });
        if open_elsewhere {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let detail = &crate::nls::localize_key(Some("vs/workbench/services/workspaces/electron-browser/workspaceEditingService#workspaceOpenedDetail"), "The workspace is already opened in another window. Please close that window first and then try again.");
            let _ = dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Info, &crate::nls::localize_args("vs/workbench/services/workspaces/electron-browser/workspaceEditingService#workspaceOpenedMessage", "Unable to save workspace '{0}'", &[&name]), Some(detail), &[&crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#okButton"), "&&OK")], None, cx);
        }
        !open_elsewhere
    }

    /// `pickNewWorkspacePath`: the save dialog with the workspace filter, the extension added when missing.
    fn pick_new_workspace_path(&mut self, cx: &mut Context<Self>) -> futures::channel::oneshot::Receiver<Option<PathBuf>> {
        let default_path = Some(self.default_workspace_path().join(self.new_workspace_name()));
        let filters = vec![(WORKSPACE_FILTER.0.into(), vec![WORKSPACE_FILTER.1.into()])];
        let picked = self.show_save_dialog(FileDialog { title: Some(crate::nls::localize_key(Some("vs/workbench/services/workspaces/browser/abstractWorkspaceEditingService#saveWorkspace"), "Save Workspace").into_owned()), button_label: Some(crate::nls::localize_key(Some("vs/workbench/services/workspaces/browser/abstractWorkspaceEditingService#save"), "Save").into_owned()), filters, default_path, ..FileDialog::default() }, cx);
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn(async move |_, _| {
            let picked = picked.await.ok().flatten().map(|path| match path.extension().is_some_and(|extension| extension == WORKSPACE_FILTER.1) {
                true => path,
                false => PathBuf::from(format!("{}.{}", path.display(), WORKSPACE_FILTER.1)),
            });
            let _ = sender.send(picked);
        })
        .detach();
        receiver
    }

    /// `getNewWorkspaceName`.
    fn new_workspace_name(&self) -> String {
        let workspace = self.workspace();
        if let Some(file) = workspace.and_then(|workspace| workspace.file.as_deref()).filter(|file| !is_untitled_workspace(file)) {
            return file.file_name().unwrap_or_default().to_string_lossy().into_owned();
        }
        match workspace.and_then(|workspace| workspace.folders.first()) {
            Some(folder) => format!("{}.{}", folder.fs_path().file_name().unwrap_or_default().to_string_lossy(), WORKSPACE_FILTER.1),
            None => format!("workspace.{}", WORKSPACE_FILTER.1),
        }
    }

    /// ADD_ROOT_FOLDER_COMMAND_ID with `selectWorkspaceFolders`.
    fn pick_and_add_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = FileDialog { title: Some(crate::nls::localize_key(Some("vs/workbench/browser/actions/workspaceCommands#addFolderToWorkspaceTitle"), "Add Folder to Workspace").into_owned()), button_label: Some(crate::menus::mnemonic_menu_label(&crate::nls::localize_key(Some("vs/workbench/browser/actions/workspaceCommands#add"), "&&Add"))), folders: true, multiple: true, default_path: Some(self.default_folder_path()), ..FileDialog::default() };
        let picked = self.show_open_dialog(dialog, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Ok(folders) = picked.await else { return };
            if folders.is_empty() {
                return;
            }
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                let to_add = folders.into_iter().map(|folder| file_folder_to_add(folder, None)).collect();
                if let Err(error) = workbench.add_workspace_folders(to_add, None, window, cx) {
                    workbench.notify_error(error);
                }
            });
        })
        .detach();
    }

    /// RemoveRootFolderAction with PICK_WORKSPACE_FOLDER_COMMAND_ID's picker.
    fn pick_and_remove_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace().cloned().filter(|workspace| !workspace.folders.is_empty()) else { return };
        let mut entries = Vec::new();
        for (index, folder) in workspace.folders.iter().enumerate() {
            let parent = folder.fs_path().parent().map(|parent| path_label(parent, Some(&workspace))).unwrap_or_default();
            let description = (parent != folder.name).then_some(parent);
            entries.push(Entry::Item(Item { handle: index as i64, label: folder.name.clone(), description, file_icon: Some(folder.fs_path().to_path_buf()), root_folder_icon: true, ..Item::default() }));
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/browser/actions/workspaceCommands#workspaceFolderPickerPlaceholder"), "Select workspace folder").into_owned());
        input.set_items(entries);
        input.set_active_items(&[0]);
        let picked = self.choose(input, window, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Ok(Ok(Value::Number(index))) = picked.await else { return };
            let Some(folder) = index.as_u64().and_then(|index| workspace.folders.get(index as usize)) else { return };
            let folder = folder.clone();
            let _ = workbench.update_in(cx, |workbench, window, cx| workbench.remove_workspace_folders(&[folder], false, window, cx));
        })
        .detach();
    }

    fn in_workspace(&self) -> bool {
        self.workspace().is_some_and(|workspace| workspace.file.is_some())
    }

    /// `includesSingleFolderWorkspace`.
    fn includes_single_folder_workspace(&self, folders: &[WorkspaceFolder]) -> bool {
        match self.workspace().filter(|workspace| workspace.file.is_none()) {
            Some(workspace) => folders.iter().any(|folder| same_folder(folder, &workspace.folders[0])),
            None => false,
        }
    }
}

/// NativeWorkspaceEditingService `saveUntitledBeforeShutdown`: closing or leaving an untitled workspace asks to save
/// it (`window.confirmSaveUntitledWorkspace`); true vetoes.
pub(super) async fn save_untitled_before_shutdown(workbench: &WeakEntity<Workbench>, reason: ShutdownReason, cx: &mut AsyncWindowContext) -> bool {
    if reason != ShutdownReason::Load && reason != ShutdownReason::Close {
        return false;
    }
    let asked = workbench.update_in(cx, |workbench, window, cx| {
        let file = workbench.workspace().and_then(|workspace| workspace.file.clone())?;
        let user_data = cx.global::<crate::AppState>().user_data.clone();
        let untitled = Some(file).filter(|file| is_own_untitled_workspace(&user_data, file))?;
        if workbench.settings.lock().unwrap().get_value(Some("window.confirmSaveUntitledWorkspace"), &Overrides::default()) == Some(json!(false)) {
            delete_untitled_workspace(&user_data, &untitled);
            return None;
        }
        let message = &crate::nls::localize_key(Some("vs/workbench/services/workspaces/electron-browser/workspaceEditingService#saveWorkspaceMessage"), "Do you want to save your workspace configuration as a file?");
        let answer = dialog::show_message_box(window, crate::dialog::InTests::Refuse, PromptLevel::Warning, message, Some(&crate::nls::localize_key(Some("vs/workbench/services/workspaces/electron-browser/workspaceEditingService#saveWorkspaceDetail"), "Save your workspace if you plan to open it again.")), &[&crate::nls::localize_key(Some("vs/workbench/services/workspaces/electron-browser/workspaceEditingService#save"), "&&Save"), &crate::nls::localize_key(Some("vs/workbench/services/workspaces/electron-browser/workspaceEditingService#doNotSave"), "Do&&n't Save"), &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], Some(&crate::nls::localize_key(Some("vs/workbench/services/workspaces/electron-browser/workspaceEditingService#doNotAskAgain"), "Always discard untitled workspaces without asking")), cx);
        Some((untitled, user_data, answer))
    });
    let Ok(Some((untitled, user_data, answer))) = asked else { return false };
    let Ok((button, checked)) = answer.await else { return true };
    if button != 2 && checked {
        let _ = workbench.update(cx, |workbench, _| workbench.update_setting("window.confirmSaveUntitledWorkspace", json!(false)));
    }
    match button {
        0 => {
            let Ok(picked) = workbench.update(cx, |workbench, cx| workbench.pick_new_workspace_path(cx)) else { return true };
            let Ok(Some(target)) = picked.await else { return true };
            let saved = workbench.update(cx, |workbench, cx| workbench.save_workspace_file_as(&untitled, &target, cx).map(|()| target));
            if let Ok(Ok(target)) = saved {
                let _ = workbench.update(cx, |workbench, _| {
                    let entry = crate::recently_opened::entry(crate::recently_opened::Kind::Workspace, &target, None);
                    crate::recently_opened::add(&mut workbench.shared_storage.lock().unwrap(), vec![entry]);
                });
                delete_untitled_workspace(&user_data, &untitled);
            }
            false
        }
        1 => {
            delete_untitled_workspace(&user_data, &untitled);
            false
        }
        _ => true,
    }
}

/// workspacesManagementMainService.ts `createUntitledWorkspace`: `Workspaces/<Date.now() + random>/workspace.json`
/// with the folders stored absolute, tab indented.
fn create_untitled_workspace(user_data: &Path, folders: &[FolderToAdd]) -> std::io::Result<PathBuf> {
    let millis = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis());
    let random = std::hash::BuildHasher::hash_one(&std::collections::hash_map::RandomState::new(), millis) as u128 % 1000;
    let folder = user_data.join("Workspaces").join((millis + random).to_string());
    std::fs::create_dir_all(&folder)?;
    let stored: Vec<Value> = folders
        .iter()
        .map(|(added, name)| match added.local_path() {
            Some(path) => stored_folder(path, true, name.as_deref(), &folder),
            None => stored_uri_folder(added.uri(), name.as_deref()),
        })
        .collect();
    let mut content = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut content, serde_json::ser::PrettyFormatter::with_indent(b"\t"));
    serde::Serialize::serialize(&json!({ "folders": stored }), &mut serializer).map_err(std::io::Error::other)?;
    let file = folder.join(UNTITLED_WORKSPACE_NAME);
    std::fs::write(&file, content)?;
    Ok(file)
}

/// `deleteUntitledWorkspace`: removes `workspace.json` and its parent folder only when empty (never deleting a
/// `.code-workspace` saved inside that folder, rscode#1373), and marks its workspace storage obsolete.
fn delete_untitled_workspace(user_data: &Path, file: &Path) {
    if !is_own_untitled_workspace(user_data, file) {
        return;
    }
    if let Err(error) = std::fs::remove_file(file)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("[workspaces] Unable to delete untitled workspace {} ({error}).", file.display());
    } else if let Some(folder) = file.parent()
        && let Err(error) = std::fs::remove_dir(folder)
        && error.kind() != std::io::ErrorKind::DirectoryNotEmpty
    {
        eprintln!("[workspaces] Unable to delete untitled workspace folder {} ({error}).", folder.display());
    }
    let storage = user_data.join("User/workspaceStorage").join(exthost::session::workspace_id(&Workspace { file: Some(file.to_path_buf()), folders: Vec::new(), transient: false }));
    if storage.exists() {
        let _ = std::fs::write(storage.join("obsolete"), "");
    }
}

/// `isUntitledWorkspace` against this user data's `untitledWorkspacesHome`: a `Workspaces/<id>/workspace.json`
/// elsewhere on disk is the user's file, never deleted.
fn is_own_untitled_workspace(user_data: &Path, file: &Path) -> bool {
    is_untitled_workspace(file) && file.starts_with(user_data.join("Workspaces"))
}

/// `storageService.switch(workspace, preserveData)`: every item of this window's workspace storage in the new one.
fn copy_storage(from: &storage::Storage, folder: &Path) -> std::io::Result<storage::Storage> {
    std::fs::create_dir_all(folder)?;
    let mut target = storage::Storage::open(&folder.join("state.vscdb"));
    for (key, value) in from.items() {
        target.set(key, value.clone());
    }
    Ok(target)
}

/// backupMainService.ts `moveBackupFolder`: the backups of the window's old workspace move to the new one; backups
/// the new one already had become an empty window's (`convertToEmptyWindowBackup`), so none is lost.
fn move_backups(user_data: &Path, from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        let millis = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis());
        let folder = millis.to_string();
        std::fs::rename(to, user_data.join("Backups").join(&folder))?;
        crate::backups::register(user_data, "emptyWindows", json!({ "backupFolder": folder }));
    }
    std::fs::create_dir_all(to.parent().expect("in Backups"))?;
    std::fs::rename(from, to)
}

/// `extUri.isEqual` of two folders: their comparison keys.
fn same_folder(a: &WorkspaceFolder, b: &WorkspaceFolder) -> bool {
    folder_key(a) == folder_key(b)
}

fn same_path(a: &Path, b: &Path) -> bool {
    let separators = ['/', std::path::MAIN_SEPARATOR];
    a.to_string_lossy().to_lowercase().trim_end_matches(separators) == b.to_string_lossy().to_lowercase().trim_end_matches(separators)
}

/// `removeTrailingPathSeparator`.
fn without_trailing_separator(path: PathBuf) -> PathBuf {
    match path.to_string_lossy().trim_end_matches(['/', std::path::MAIN_SEPARATOR]) {
        // A root (`/`, `c:\`) keeps its separator, as `isRootOrDriveLetter`.
        trimmed if trimmed.is_empty() || trimmed.ends_with(':') => path,
        trimmed => PathBuf::from(trimmed),
    }
}

/// mainThreadWorkspace.ts `getStatusMessage`.
fn folders_status_message(extension: &str, add: usize, remove: usize) -> String {
    match (add, remove) {
        (1, 0) => crate::nls::localize_args("vs/workbench/api/browser/mainThreadWorkspace#folderStatusMessageAddSingleFolder", "Extension '{0}' added 1 folder to the workspace", &[extension]),
        (add, 0) => crate::nls::localize_args("vs/workbench/api/browser/mainThreadWorkspace#folderStatusMessageAddMultipleFolders", "Extension '{0}' added {1} folders to the workspace", &[extension, &add.to_string()]),
        (0, 1) => crate::nls::localize_args("vs/workbench/api/browser/mainThreadWorkspace#folderStatusMessageRemoveSingleFolder", "Extension '{0}' removed 1 folder from the workspace", &[extension]),
        (0, remove) => crate::nls::localize_args("vs/workbench/api/browser/mainThreadWorkspace#folderStatusMessageRemoveMultipleFolders", "Extension '{0}' removed {1} folders from the workspace", &[extension, &remove.to_string()]),
        _ => crate::nls::localize_args("vs/workbench/api/browser/mainThreadWorkspace#folderStatusChangeFolder", "Extension '{0}' changed folders of the workspace", &[extension]),
    }
}

#[cfg(test)]
mod tests;
