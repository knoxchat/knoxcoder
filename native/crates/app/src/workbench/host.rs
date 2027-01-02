//! workbench/services/host (hostService.ts, nativeHostService.ts, windowsMainService.ts): new windows, the window of
//! a folder or file, `reload`, a workspace replacing this window's, switching windows, and the window's extension host
//! ending with it.

use std::path::{Path, PathBuf};

use config::workspace::Workspace;
use exthost::HostShutdown;
use exthost::extension_development::{ExtensionDevelopment, ExtensionHostDebug};
use futures::channel::oneshot;
use gpui::{AnyWindowHandle, App, Context, IntoElement, Render, Styled, Window, WindowHandle, div};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSFloatingWindowLevel, NSNormalWindowLevel};
#[cfg(target_os = "macos")]
use objc2_foundation::NSString;
use serde_json::Value;

use super::Workbench;
use super::command_line::{CommandLine, FileToOpen, FilesToOpen};
use super::lifecycle::ShutdownReason;
use super::workspace_actions::{OpenConfig, Openable};
use crate::commands::Outcome;
use crate::main_thread_quick_open::Owner;
use crate::quick_input::{Button, Entry, Event, Item, Kind, QuickInput};
#[cfg(not(test))]
use crate::open_window_or_log;
use crate::{CliProfile, WindowRequest};

/// partsSplash.ts: what a window shows between unloading its workbench and loading the next one (`relaunch`), the
/// theme's editor background over the whole window. The window's root while its old extension host session ends.
struct RelaunchSplash {
    background: gpui::Rgba,
}

impl Render for RelaunchSplash {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(self.background)
    }
}

/// windowImpl.ts `load`: the window `handle` takes the workbench `build` makes as its root, with no focus left from
/// the old one and, on macOS, no edited dot or represented file, which the new workbench sets again. Upstream clears
/// them on a load only and keeps them on a reload (the dot only with hot exit); clearing both always keeps them equal
/// to the new workbench's cache, which `sync_window_title` compares against. `activate` brings it to the front.
pub(crate) fn replace_workbench(handle: AnyWindowHandle, activate: bool, cx: &mut App, build: impl FnOnce(&mut Window, &mut Context<Workbench>) -> Workbench) -> anyhow::Result<()> {
    handle.update(cx, |_, window, cx| {
        window.blur(cx);
        #[cfg(target_os = "macos")]
        if let Some(ns_window) = crate::dialog::app_kit_window(window) {
            ns_window.setDocumentEdited(false);
            ns_window.setRepresentedFilename(&NSString::from_str(""));
        }
        window.replace_root(cx, build);
        if activate {
            window.activate_window();
        }
    })
}

impl Workbench {
    pub(super) fn register_host_commands(&mut self) {
        self.commands.register("workbench.action.reloadWindow", |workbench, _, window, cx| {
            let workspace = workbench.workspace().cloned();
            workbench.relaunch(ShutdownReason::Reload, workspace, FilesToOpen::default(), window, cx)
        });
        // windowActions.ts `NewWindowAction` (Shift+Cmd+N): an empty window.
        self.commands.register("workbench.action.newWindow", |_, _, _, cx| {
            open_new_window(None, cx);
            Outcome::done()
        });
        // windowActions.ts `ToggleFullScreenAction` (Ctrl+Cmd+F, View > Appearance > Full Screen).
        self.commands.register("workbench.action.toggleFullScreen", |workbench, _, window, _| {
            crate::full_screen::toggle_full_screen(window, workbench.uses_simple_full_screen());
            Outcome::done()
        });
        // electron-browser windowActions.ts `ToggleWindowAlwaysOnTopAction`: Electron's floating window level.
        self.commands.register("workbench.action.toggleWindowAlwaysOnTop", |_, _, window, _| {
            set_always_on_top(window, !is_always_on_top(window));
            Outcome::done()
        });
        // `EnableWindowAlwaysOnTopAction` and `DisableWindowAlwaysOnTopAction`, an editor window's title actions.
        for (id, on_top) in [("workbench.action.enableWindowAlwaysOnTop", true), ("workbench.action.disableWindowAlwaysOnTop", false)] {
            self.commands.register(id, move |_, _, window, _| {
                set_always_on_top(window, on_top);
                Outcome::done()
            });
        }
        self.commands.register("workbench.action.switchWindow", |workbench, _, window, cx| {
            workbench.show_switch_window(window, cx);
            Outcome::done()
        });
        self.commands.register("workbench.action.quickSwitchWindow", |workbench, _, window, cx| {
            workbench.show_switch_window(window, cx);
            Outcome::done()
        });
    }

    /// windowImpl.ts `setFullScreen`: simple full screen with `window.nativeFullScreen` off on macOS, read at each toggle
    /// as upstream reads it.
    pub(super) fn uses_simple_full_screen(&self) -> bool {
        crate::full_screen::uses_simple_full_screen(&self.setting("window.nativeFullScreen"), &self.setting("window.nativeTabs"))
    }

    /// contextkeys.ts `IsMainWindowFullscreenContext`.
    pub(super) fn host_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        context.insert("isFullscreen".into(), Value::Bool(crate::full_screen::is_full_screen(window)));
        context.insert("isWindowAlwaysOnTop".into(), Value::Bool(is_always_on_top(window)));
    }

    /// window.ts `vscode:showResolveShellEnvError`: the error of resolving the login shell's environment at startup.
    pub fn show_resolve_shell_env_error(&mut self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        let reply = self.prompt_notification(
            crate::notifications::Severity::Error,
            message,
            &[
                &crate::nls::localize_key(Some("vs/workbench/electron-browser/window#restart"), "Restart"),
                &crate::nls::localize_key(Some("vs/workbench/electron-browser/window#configure"), "Configure"),
                &crate::nls::localize_key(Some("vs/workbench/electron-browser/window#learnMore"), "Learn More"),
            ],
        );
        cx.spawn_in(window, async move |workbench, cx| {
            let Ok(Ok(choice)) = reply.await else { return };
            let _ = workbench.update_in(cx, |workbench, window, cx| match choice.as_u64() {
                Some(0) => super::relauncher::relaunch(window, cx),
                Some(1) => drop(workbench.execute_command("workbench.action.openSettings", vec![serde_json::json!({ "query": "application.shellEnvironmentResolutionTimeout" })], window, cx)),
                Some(2) => cx.open_url("https://go.microsoft.com/fwlink/?linkid=2149667"),
                _ => {}
            });
        })
        .detach();
    }

    /// The window's extension host session ends once the workbench is released (its window closed); `ended` answers
    /// when the session thread is done with the window's storage.
    pub fn watch_session_end(&mut self, shutdown: HostShutdown, ended: oneshot::Receiver<()>, cx: &mut Context<Self>) {
        if let Some(previous) = self.lifecycle.host_shutdown.replace(shutdown) {
            previous.close();
        } else {
            cx.on_release(|workbench, _| {
                if let Some(host) = &workbench.lifecycle.host_shutdown {
                    host.close();
                }
            }).detach();
        }
        self.lifecycle.session_ended = Some(ended);
    }

    /// `reload` and opening a workspace in this window (windowImpl.ts `reload` and `load`): after the shutdown vetoes
    /// the window shows the splash in place of this workbench, and once its session let go of the workspace storage a
    /// workbench on `workspace` loads in the same window, as the reference renderer loads again in its BrowserWindow,
    /// with the command line's `files`. The window keeps its size, place and title bar style; an opened workspace
    /// brings it to the front. A reloaded empty window keeps its backups.
    pub(super) fn relaunch(&mut self, reason: ShutdownReason, workspace: Option<config::workspace::Workspace>, files: FilesToOpen, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        self.relaunch_with(reason, workspace, files, &OpenConfig::default(), window, cx)
    }

    /// `relaunch` with `config`'s forced profile (`forceProfile`, `forceTempProfile`) and `noRecentEntry`.
    pub(super) fn relaunch_with(&mut self, reason: ShutdownReason, workspace: Option<config::workspace::Workspace>, files: FilesToOpen, config: &OpenConfig, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let (forced_profile, no_recent_entry) = (config.profile.clone(), config.no_recent_entry);
        self.shutdown(reason, window, cx, move |workbench, window, cx| {
            let ended = workbench.lifecycle.session_ended.take();
            let backup_folder = workbench.lifecycle.backups.home.clone().filter(|_| reason == ShutdownReason::Reload && workspace.is_none());
            // A reload keeps the window's command line profile, or its transient one; another folder in this window
            // resolves its own.
            let transient = workbench.user_data_profiles.state.as_ref().map(|state| &state.current).filter(|current| current.is_transient);
            let profile = match (reason == ShutdownReason::Reload, transient) {
                _ if forced_profile.is_forced() => forced_profile,
                (true, Some(current)) => CliProfile { name: Some(current.name.clone()), temp: false, ..workbench.cli_profile.clone() },
                (true, None) => workbench.cli_profile.clone(),
                (false, _) => CliProfile { disable_extensions: forced_profile.disable_extensions, disabled_extensions: forced_profile.disabled_extensions, disable_workspace_trust: forced_profile.disable_workspace_trust, ..Default::default() },
            };
            workbench.user_data_profiles.reloading = reason == ShutdownReason::Reload;
            // windowImpl.ts `reload`: an extension development window stays one, with its debug flags.
            let (development, host_debug) = match reason == ShutdownReason::Reload {
                true => (workbench.development.clone(), workbench.extension_host_debug.clone()),
                false => Default::default(),
            };
            // windowImpl.ts `reload` resolves `config.workspace` after the vetoes: a workspace file saved by one counts.
            let workspace = workspace.as_ref().map(|workspace| workspace.file.clone().map_or_else(|| workspace.clone(), config::workspace::Workspace::from_file));
            // The window keeps its size, place and frame: the new workbench takes this one's title bar style.
            let request = WindowRequest { workspace, backup_folder, profile, files, development, host_debug, no_recent_entry, native_title_bar: Some(workbench.native_title_bar), ..WindowRequest::default() };
            let activate = reason == ShutdownReason::Load;
            workbench.lifecycle.window_closed = true;
            workbench.delete_wait_markers();
            workbench.remove_auxiliary_windows(cx);
            // partsSplash.ts `background`: `editorBackground`, which every theme kind has a default for.
            let background = workbench.theme.on_workbench("editor.background").unwrap_or(gpui::rgb(0x000000));
            let handle = window.window_handle();
            window.replace_root(cx, |_, _| RelaunchSplash { background });
            cx.spawn(async move |_, cx| {
                // This workbench's last frame holds it (its render closures, the platform input handler), and its
                // session ends only once it is released (`watch_session_end`): a frame of the splash lets it go, drawn
                // here since a minimized or covered window may get no frame callback, then shown by the next one.
                let _ = handle.update(cx, |_, window, cx| {
                    window.draw(cx).clear(cx);
                    window.refresh();
                });
                if let Some(ended) = ended {
                    let _ = ended.await;
                }
                let _ = cx.update(|cx| {
                    // Closed meanwhile: nothing loads.
                    if !cx.windows().contains(&handle) {
                        return;
                    }
                    #[cfg(not(test))]
                    let loaded = crate::load_in_window(handle, request, activate, cx);
                    // main.rs `load_in_window` needs the app's extensions and an extension host; tests load a bare workbench.
                    #[cfg(test)]
                    let loaded = tests::load_request_in_window(handle, request, activate, cx);
                    if let Err(error) = loaded {
                        // As `open_window_or_log`; the window closes, so the last one quits the app on Linux and Windows.
                        eprintln!("[windows] loading a window: {error:#}");
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                });
            })
            .detach();
        });
        Outcome::done()
    }

    /// The window's title on its NSWindow, as Electron sets the document title on the BrowserWindow: the Window menu
    /// and the window switcher show it.
    /// window.ts `updateDocumentEdited` and `updateRepresentedFilename` on macOS too: the close button's dot while
    /// a working copy is dirty, and the active editor's file as the window's represented file.
    pub(super) fn sync_window_title(&mut self, window: &mut Window) {
        let title = self.window_title();
        if self.lifecycle.title != title {
            window.set_window_title(&title);
            self.lifecycle.title = title;
        }
        let edited = self.editors.all_editors().any(|editor| editor.is_dirty());
        let represented = self.editors.active().and_then(|editor| {
            let document = editor.document();
            match document.scheme.as_str() {
                "file" => Some(document.path.clone()),
                crate::notebook::NOTEBOOK_EDITOR_SCHEME | crate::notebook::CELL_SCHEME => {
                    self.active_notebook_resource().filter(|(scheme, _)| scheme == "file").map(|(_, path)| path)
                }
                _ => None,
            }
        });
        if self.lifecycle.document_edited == edited && self.lifecycle.represented_filename == represented {
            return;
        }
        #[cfg(target_os = "macos")]
        if let Some(ns_window) = crate::dialog::app_kit_window(window) {
            ns_window.setDocumentEdited(edited);
            ns_window.setRepresentedFilename(&NSString::from_str(&represented.as_deref().map(|path| path.to_string_lossy()).unwrap_or_default()));
        }
        self.lifecycle.document_edited = edited;
        self.lifecycle.represented_filename = represented;
    }

    /// windowActions.ts `BaseSwitchWindow`: the open windows by title with their file's icon, this one described as the
    /// current window, the next one active; the picked one comes to the front and each row's button closes its window.
    fn show_switch_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = window.window_handle().window_id();
        let mut windows: Vec<WindowHandle<Workbench>> = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).collect();
        windows.sort_by_key(|handle| handle.window_id().as_u64());
        let mut entries = Vec::new();
        let mut active = 0;
        for (index, handle) in windows.iter().enumerate() {
            let is_current = handle.window_id() == current;
            let (title, filename, dirty) = match is_current {
                true => (self.window_title(), self.lifecycle.represented_filename.clone(), self.lifecycle.document_edited),
                false => handle.read(cx).map(|workbench| (workbench.window_title(), workbench.lifecycle.represented_filename.clone(), workbench.lifecycle.document_edited)).unwrap_or_default(),
            };
            if is_current && index + 1 < windows.len() {
                active = index as i64 + 1;
            }
            let button = match (dirty, is_current) {
                (true, _) => Button {
                    codicon: Some("close-dirty".into()),
                    tooltip: Some(crate::nls::localize_key(Some("vs/workbench/electron-browser/actions/windowActions#close"), "Close Window").into()),
                    always_visible: true,
                    ..Button::default()
                },
                (false, true) => Button {
                    codicon: Some("window-active".into()),
                    tooltip: Some(crate::nls::localize_key(Some("vs/workbench/electron-browser/actions/windowActions#closeActive"), "Close Active Window").into()),
                    always_visible: true,
                    ..Button::default()
                },
                (false, false) => Button {
                    codicon: Some("remove-close".into()),
                    tooltip: Some(crate::nls::localize_key(Some("vs/workbench/electron-browser/actions/windowActions#close"), "Close Window").into()),
                    ..Button::default()
                },
            };
            entries.push(Entry::Item(Item {
                handle: index as i64,
                label: title,
                description: is_current.then(|| crate::nls::localize_key(Some("vs/workbench/electron-browser/actions/windowActions#current"), "Current Window").into_owned()),
                file_icon: filename,
                buttons: vec![button],
                ..Item::default()
            }));
        }
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/electron-browser/actions/windowActions#switchWindowPlaceHolder"), "Select a window to switch to").into());
        input.set_items(entries);
        input.set_active_items(&[active]);
        let id = self.quick_inputs.add(input, Owner::SwitchWindow(windows));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
    }

    pub fn switch_window_event(&mut self, id: i64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Owner::SwitchWindow(windows)) = self.quick_inputs.owner(id) else { return };
        let windows = windows.clone();
        match event {
            Event::Accept(_) => {
                let Some(handle) = self.quick_inputs.get(id).and_then(|input| input.selected_handles().first().copied()) else { return };
                self.hide_quick_input_by_id(id, window, cx);
                let target = windows[handle as usize];
                cx.defer(move |cx| _ = target.update(cx, |_, window, _| window.activate_window()));
            }
            Event::TriggerItemButton(handle, _, _) => {
                if let Some(input) = self.quick_inputs.get_mut(id) {
                    input.remove_item(handle);
                }
                let target = windows[handle as usize];
                if target.window_id() == window.window_handle().window_id() {
                    self.hide_quick_input_by_id(id, window, cx);
                    _ = self.execute_command("workbench.action.closeWindow", vec![], window, cx);
                    return;
                }
                cx.defer(move |cx| _ = target.update(cx, |workbench, window, cx| _ = workbench.execute_command("workbench.action.closeWindow", vec![], window, cx)));
                cx.notify();
            }
            Event::Hide => self.quick_inputs.remove(id),
            _ => {}
        }
    }
}

/// launchMainService.ts `startOpenWindow` for a second instance's command line: without paths the last active window
/// comes to the front (the macOS default of `window.openWithoutArgumentsInNewWindow`), or an empty window opens with
/// `on` or `--new-window`. With paths, windowsMainService.ts `open`: `--add` folders join the last active window, `--remove` folders leave it,
/// files open in the window whose folder holds them (`findWindowOnFile`), else there, folders and workspaces in new windows unless `--reuse-window`,
/// `--wait` or `window.openFoldersInNewWindow` keep the first one in the last active window. `from_dock` is the
/// `DOCK` context of Finder and the Dock, where files open in a new window too.
pub(crate) fn start_open_window(args: Vec<String>, cwd: PathBuf, from_dock: bool, launched_from_cli: bool, cx: &mut App) {
    let parsed = match crate::argv::parse_and_validate(&args[1..]) {
        Ok((parsed, _)) => parsed,
        Err(error) => return eprintln!("[windows] {error}"),
    };
    let profile = CliProfile::from_args(&args, launched_from_cli);
    let mut command_line = CommandLine::from_args(&parsed, &cwd);
    let last_active = cx.window_stack().unwrap_or_else(|| cx.windows()).into_iter().find_map(|window| window.downcast::<Workbench>());
    // Without a window to add to or remove from, `--add` and `--remove` folders open (windowsMainService.ts `open`).
    if last_active.is_none() {
        command_line.without_window();
    }
    let CommandLine { workspaces, folder_uris, folders_to_add, folders_to_remove, folder_uris_to_remove, mut files, new_window, reuse_window } = command_line;
    let setting = |key: &str, cx: &App| last_active.and_then(|handle| handle.read(cx).ok()).map(|workbench| workbench.setting(key));
    // `--remove` folders leave the last active window, before any folder opens.
    let mut removed_in_window = false;
    if let Some(handle) = last_active.filter(|_| !folders_to_remove.is_empty() || !folder_uris_to_remove.is_empty()) {
        removed_in_window = true;
        drop(handle.update(cx, |workbench, window, cx| {
            let existing = workbench.workspace().map(|workspace| workspace.folders.clone()).unwrap_or_default();
            let to_remove = super::workspace_editing::workspace_folders_to_remove(&existing, folders_to_remove, folder_uris_to_remove);
            workbench.remove_workspace_folders(&to_remove, false, window, cx);
            window.activate_window();
        }));
    }
    // shortcut: a `--folder-uri` opens in a new window, without `window.openFoldersInNewWindow`; reuse a window when a provider-backed folder is common.
    for uri in folder_uris.iter().cloned() {
        let files = std::mem::take(&mut files);
        open_window_request(None, WindowRequest { workspace: Some(Workspace::folder_uri(uri)), files, profile: profile.clone(), ..WindowRequest::default() }, cx);
    }
    if parsed.positional.is_empty() && (!folder_uris.is_empty() || (removed_in_window && files.wait_marker.is_none())) {
        return;
    }
    if parsed.positional.is_empty() {
        let in_new_window = new_window || profile.is_forced() || (!reuse_window && setting("window.openWithoutArgumentsInNewWindow", cx).is_none_or(|value| value == "on"));
        // `--remove --folder-uri .. --wait`: the marker goes to the window the folders left, not to a new empty one.
        match last_active.filter(|_| removed_in_window || !in_new_window) {
            Some(handle) => drop(handle.update(cx, |workbench, window, cx| {
                workbench.open_command_line_files(files, None, window, cx);
                window.activate_window();
            })),
            None => open_command_line_window(None, files, profile, cx),
        }
        return;
    }
    if !folders_to_add.is_empty()
        && let Some(handle) = last_active
    {
        drop(handle.update(cx, |workbench, window, cx| {
            if let Err(error) = workbench.add_workspace_folders(folders_to_add.into_iter().map(|folder| super::workspace_editing::file_folder_to_add(folder, None)).collect(), None, window, cx) {
                workbench.notify_error(error);
            }
            window.activate_window();
        }));
    }
    // `shouldOpenNewWindow`: forced by the flags, else `window.openFoldersInNewWindow`, else new unless `--wait`.
    let folder_in_new_window = match (new_window, reuse_window, setting("window.openFoldersInNewWindow", cx)) {
        (_, true, _) => false,
        (true, _, _) => true,
        (_, _, Some(value)) if value == "on" || value == "off" => value == "on",
        _ => !parsed.flag("wait"),
    };
    let files_in_new_window = match (new_window, reuse_window, setting("window.openFilesInNewWindow", cx)) {
        (_, true, _) => false,
        (true, _, _) => true,
        (_, _, Some(value)) if value == "on" || value == "off" => value == "on",
        _ => from_dock,
    };
    // `--wait` waits on the window the folders left, not on a new empty one: a marker alone goes there.
    let files_in_new_window = files_in_new_window && !(removed_in_window && files.is_empty());
    let mut files = Some(files).filter(|files| !files.is_empty() || files.wait_marker.is_some());
    for (index, path) in workspaces.into_iter().enumerate() {
        let reuse = index == 0 && !folder_in_new_window;
        match last_active.filter(|_| reuse) {
            Some(handle) => {
                let files = files.take().unwrap_or_default();
                let config = OpenConfig { profile: profile.clone(), ..OpenConfig::default() };
                drop(handle.update(cx, |workbench, window, cx| workbench.relaunch_with(ShutdownReason::Load, Some(config::workspace::Workspace::unread(path)), files, &config, window, cx)));
            }
            None => open_command_line_window(Some(path), files.take().unwrap_or_default(), profile.clone(), cx),
        }
    }
    let Some(files) = files else { return };
    let file_to_check = files.open.first().map(|file| file.path.as_path()).or(files.diff.first().map(PathBuf::as_path)).or(files.merge.first().map(PathBuf::as_path));
    let window_on_file = file_to_check.and_then(|file| find_window_on_file(file, cx));
    match window_on_file.or(last_active).filter(|_| !files_in_new_window) {
        Some(handle) => drop(handle.update(cx, |workbench, window, cx| {
            workbench.open_command_line_files(files, None, window, cx);
            window.activate_window();
        })),
        None => open_command_line_window(None, files, profile, cx),
    }
}

/// windowsFinder.ts `findWindowOnFile`: the first workspace window with a folder that holds the file, else the single
/// folder window nearest above it. Paths compare ignoring case (`extUriBiasedIgnorePathCase` on macOS). A local file is
/// never inside a folder of another scheme (`isEqualOrParent` compares URIs).
fn find_window_on_file(file: &Path, cx: &App) -> Option<WindowHandle<Workbench>> {
    let file = PathBuf::from(file.to_string_lossy().to_lowercase());
    let holds_file = |folder: &Path| file.starts_with(folder.to_string_lossy().to_lowercase());
    let mut folder_window: Option<(WindowHandle<Workbench>, usize)> = None;
    for handle in cx.windows().into_iter().filter_map(|window| window.downcast::<Workbench>()) {
        let Some(workspace) = handle.read(cx).ok().and_then(|workbench| workbench.workspace()) else { continue };
        let depth = workspace.folders.iter().filter_map(|folder| folder.local_path()).filter(|folder| holds_file(folder)).map(|folder| folder.as_os_str().len()).max();
        match (&workspace.file, depth) {
            (_, None) => {}
            (Some(_), Some(_)) => return Some(handle),
            (None, Some(depth)) => {
                if folder_window.is_none_or(|(_, deepest)| depth > deepest) {
                    folder_window = Some((handle, depth));
                }
            }
        }
    }
    folder_window.map(|(handle, _)| handle)
}

/// windowsMainService.ts `open` with `forceNewWindow`: a folder or `.code-workspace` file opens as a new window's
/// workspace unless a window has it open already (that one comes to the front), any other path as an empty window's
/// file, nothing as an empty window. Opened after the caller's update.
pub(super) fn open_new_window(path: Option<PathBuf>, cx: &mut App) {
    open_command_line_window(path, FilesToOpen::default(), CliProfile::default(), cx);
}

/// `open_new_window` for a command line, with its `--profile` or `--profile-temp` and the files to open in it.
pub(super) fn open_command_line_window(path: Option<PathBuf>, files: FilesToOpen, profile: CliProfile, cx: &mut App) {
    open_window_request(path.map(Openable::of), WindowRequest { files, profile, ..WindowRequest::default() }, cx);
}

/// `open_new_window` of an already classified `openable`, with `request`'s files, profile and recent entry.
pub(super) fn open_window_request(openable: Option<Openable>, mut request: WindowRequest, cx: &mut App) {
    match openable {
        Some(Openable::Workspace(path)) => request.workspace = Some(config::workspace::Workspace::open(path)),
        Some(Openable::File(path)) => request.files.open.insert(0, FileToOpen { path, line: None, column: None }),
        None => {}
    }
    cx.defer(move |cx| {
        let location = request.workspace.as_ref().and_then(|workspace| workspace.file.clone().or_else(|| workspace.folders[0].local_path().map(|path| path.to_path_buf())));
        let existing = location.and_then(|location| window_on(&location, None, cx));
        match existing {
            Some(handle) => drop(handle.update(cx, |workbench, window, cx| {
                workbench.open_command_line_files(request.files, None, window, cx);
                // A window left from a suspended session can have a surface the
                // compositor no longer maps: activating it alone shows nothing,
                // so force a redraw first.
                window.refresh();
                window.activate_window();
            })),
            #[cfg(not(test))]
            None => open_window_or_log(request, cx),
            // main.rs `open_window` needs the app's extensions and an extension host; tests open a bare workbench window.
            #[cfg(test)]
            None => tests::open_request_window(request, cx),
        }
    });
}

/// windowsMainService.ts `findWindowOnWorkspaceOrFolder`: the window, other than `skip`, whose folder or
/// workspace file is `location`.
pub(super) fn window_on(location: &Path, skip: Option<gpui::AnyWindowHandle>, cx: &App) -> Option<WindowHandle<Workbench>> {
    let mut windows = cx.windows().into_iter().filter(|handle| Some(*handle) != skip).filter_map(|handle| handle.downcast::<Workbench>());
    windows.find(|handle| handle.read(cx).is_ok_and(|workbench| workbench.workspace_location().is_some_and(|open| same_location(&open, location))))
}

/// `extUriBiasedIgnorePathCase.isEqual` of two workspace locations, as `file` folder URIs (a path `URI.file` rejects
/// keeps its own): path case counts only on Linux.
pub(super) fn same_location(a: &Path, b: &Path) -> bool {
    let uri = |path: &Path| crate::uri::Uri::file_or_given(&path.to_string_lossy());
    uri(a).is_equal_biased_ignore_path_case(&uri(b))
}

/// extensionHostDebugIpc.ts and windowsMainService.ts `openExtensionDevelopmentHostWindow`: the window on the same
/// extension path reloads with the new debug flags, else a new window opens on the arguments' folder and files.
pub(super) fn open_extension_development_host_window(args: &[String], cx: &mut App) -> anyhow::Result<()> {
    let Some(development) = ExtensionDevelopment::from_args(args)? else { anyhow::bail!("no --extensionDevelopmentPath") };
    let host_debug = ExtensionHostDebug::from_args(args);
    let (parsed, _) = crate::argv::parse_and_validate(args).map_err(anyhow::Error::msg)?;
    let CommandLine { workspaces, files, .. } = CommandLine::from_args(&parsed, &std::env::current_dir()?);
    cx.defer(move |cx| {
        let mut windows = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>());
        let existing = windows.find(|handle| handle.read(cx).is_ok_and(|workbench| workbench.development.as_ref().is_some_and(|open| open.extension_path == development.extension_path)));
        if let Some(handle) = existing {
            drop(handle.update(cx, |workbench, window, cx| {
                workbench.extension_host_debug = host_debug;
                let workspace = workbench.workspace().cloned();
                workbench.relaunch(ShutdownReason::Reload, workspace, FilesToOpen::default(), window, cx)
            }));
            return;
        }
        let request = WindowRequest { workspace: workspaces.into_iter().next().map(config::workspace::Workspace::open), files, development: Some(development), host_debug, ..WindowRequest::default() };
        #[cfg(not(test))]
        open_window_or_log(request, cx);
        #[cfg(test)]
        tests::open_request_window(request, cx);
    });
    Ok(())
}

/// extensionHostDebugService.ts `close` and `reload` as localProcessExtensionHost.ts hears them: the extension
/// development window whose `--debugId` is the session's runs `command`.
pub(super) fn run_in_extension_development_host(debug_id: &str, command: &'static str, cx: &mut App) {
    let debug_id = debug_id.to_owned();
    cx.defer(move |cx| {
        let mut windows = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>());
        let found = windows.find(|handle| handle.read(cx).is_ok_and(|workbench| workbench.extension_development && workbench.extension_host_debug.debug_id.as_deref() == Some(debug_id.as_str())));
        let Some(handle) = found else { return };
        drop(handle.update(cx, |workbench, window, cx| workbench.execute_command(command, vec![], window, cx)));
    });
}

/// localProcessExtensionHost.ts `attachSession`: a host started with an inspector port in a window a debug session
/// launched has that session, in whichever window runs it, attach to the port.
pub(super) fn attach_extension_host_session(host_debug: &ExtensionHostDebug, cx: &mut App) {
    let (Some(debug_id), Some(port)) = (host_debug.debug_id.clone(), host_debug.port) else { return };
    cx.defer(move |cx| {
        let mut windows = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>());
        let found = windows.find(|handle| handle.read(cx).is_ok_and(|workbench| workbench.debug.sessions_including_inactive().iter().any(|session| session.id == debug_id)));
        let Some(handle) = found else { return };
        drop(handle.update(cx, |workbench, window, cx| workbench.attach_session(&debug_id, port, window, cx)));
    });
}

/// Electron's `setAlwaysOnTop` on macOS: the floating window level.
#[cfg(target_os = "macos")]
pub(super) fn is_always_on_top(window: &Window) -> bool {
    crate::dialog::app_kit_window(window).is_some_and(|ns_window| ns_window.level() == NSFloatingWindowLevel)
}

#[cfg(target_os = "macos")]
fn set_always_on_top(window: &Window, on_top: bool) {
    crate::dialog::ns_window(window).setLevel(if on_top { NSFloatingWindowLevel } else { NSNormalWindowLevel });
}

#[cfg(target_os = "windows")]
pub(super) use crate::win32::is_always_on_top;
#[cfg(target_os = "windows")]
use crate::win32::set_always_on_top;

#[cfg(target_os = "linux")]
thread_local! {
    /// The windows set always on top: Chromium's X11 and Wayland windows keep the z-order level they were given and
    /// report that one, Wayland having no protocol to apply it.
    static ALWAYS_ON_TOP: std::cell::RefCell<std::collections::HashSet<gpui::WindowId>> = Default::default();
}

#[cfg(target_os = "linux")]
pub(super) fn is_always_on_top(window: &Window) -> bool {
    ALWAYS_ON_TOP.with_borrow(|windows| windows.contains(&window.window_handle().window_id()))
}

/// Chromium's X11Window `SetZOrderLevel`: the `_NET_WM_STATE_ABOVE` state through the window manager.
#[cfg(target_os = "linux")]
fn set_always_on_top(window: &Window, on_top: bool) {
    ALWAYS_ON_TOP.with_borrow_mut(|windows| match on_top {
        true => windows.insert(window.window_handle().window_id()),
        false => windows.remove(&window.window_handle().window_id()),
    });
    let Some(xid) = crate::x11::window_xid(window) else { return };
    if let Err(error) = crate::x11::set_wm_state(xid, "_NET_WM_STATE_ABOVE", on_top) {
        eprintln!("[window] always on top: {error}");
    }
}

#[cfg(test)]
mod tests;
