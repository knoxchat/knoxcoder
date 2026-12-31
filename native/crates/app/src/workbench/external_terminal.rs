#[cfg(windows)]
mod windows;

use std::path::{Path, PathBuf};
use std::process::Command;

use files::unc::check_unc_access;
use gpui::{Context, Task, Window};
use serde_json::Value;

use crate::commands::Outcome;
use crate::keybindings::{OS, Os};
use crate::quick_input::{Entry, Item, Kind, QuickInput, path_label};

use super::Workbench;

impl Workbench {
    pub(super) fn register_external_terminal_actions(&mut self) {
        self.commands.register("workbench.action.terminal.openNativeConsole", |workbench, _, window, cx| {
            let cwd = workbench.native_console_cwd(window, cx);
            cx.spawn(async move |workbench, cx| {
                let Some(cwd) = cwd.await else { return };
                workbench.update(cx, |workbench, cx| workbench.spawn_external_terminal(cwd, cx)).ok();
            })
            .detach();
            Outcome::done()
        });
        self.commands.register("openInTerminal", |workbench, args, window, cx| workbench.open_resources_in_terminal(&args, false, window, cx));
        self.commands.register("openInIntegratedTerminal", |workbench, args, window, cx| workbench.open_resources_in_terminal(&args, true, window, cx));
    }

    /// externalTerminal.contribution.ts `openNativeConsole`: with several workspace folders the picked one (None when
    /// the pick is dismissed), else the last active workspace root, else the active file's folder, else no cwd.
    /// A folder of another scheme is not a cwd (`root?.scheme === Schemas.file`): the active file's folder or no cwd.
    pub(super) fn native_console_cwd(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<Option<Option<PathBuf>>> {
        let active = self.editors.active().filter(|editor| editor.document().scheme == "file").map(|editor| editor.document().path.clone());
        let active_folder = active.as_ref().and_then(|file| file.parent().map(Path::to_path_buf));
        if let Some(workspace) = self.workspace().filter(|workspace| workspace.folders.len() > 1).cloned() {
            let items = workspace.folders.iter().enumerate().map(|(index, folder)| {
                Entry::Item(Item { handle: index as i64, label: folder.name.clone(), description: Some(path_label(folder.fs_path(), Some(&workspace))), ..Item::default() })
            });
            let mut input = QuickInput::new(0, Kind::QuickPick);
            input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/contrib/externalTerminal/electron-browser/externalTerminal.contribution#selectWorkspace"), "Select workspace folder").into_owned());
            input.set_items(items.collect());
            let picked = self.choose(input, window, cx);
            return cx.background_executor().spawn(async move {
                let Ok(Ok(Value::Number(index))) = picked.await else { return None };
                Some(workspace.folders[index.as_u64()? as usize].local_path().map(Path::to_path_buf).or(active_folder))
            });
        }
        let root = self.workspace().and_then(|workspace| {
            let containing = active.as_ref().and_then(|file| workspace.folders.iter().find(|folder| file.starts_with(folder.fs_path())));
            containing.or(workspace.folders.first()).and_then(|folder| folder.local_path()).map(Path::to_path_buf)
        });
        Task::ready(Some(root.or(active_folder)))
    }

    /// externalTerminal.contribution.ts `openInTerminal` and `openInIntegratedTerminal`: a terminal in each distinct
    /// folder of the resources, a file's parent for a file.
    fn open_resources_in_terminal(&mut self, args: &[Value], integrated: bool, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let resources = self.multi_selected_resources(args, window);
        let folders = cx.background_executor().spawn(async move { terminal_folders(resources) });
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let folders = folders.await;
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                for cwd in folders {
                    match integrated {
                        true => workbench.create_terminal_in(cwd, window, cx),
                        false => workbench.spawn_external_terminal(Some(cwd), cx),
                    }
                }
            });
            let _ = sender.send(Ok(Value::Null));
        })
        .detach();
        Outcome::Pending(receiver)
    }

    fn spawn_external_terminal(&self, cwd: Option<PathBuf>, cx: &mut Context<Self>) {
        let launch = self.launch_external_terminal(cwd, cx);
        cx.spawn(async move |workbench, cx| {
            if let Err(error) = launch.await {
                let _ = workbench.update(cx, |workbench, cx| {
                    workbench.notify_error(error.to_string());
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn launch_external_terminal(&self, cwd: Option<PathBuf>, cx: &Context<Self>) -> Task<std::io::Result<()>> {
        let configured = configured_terminal(OS, &self.settings.lock().unwrap().configuration);
        cx.background_executor().spawn(async move { launch(configured, cwd.as_deref()) })
    }
}

/// externalTerminal.contribution.ts `resolveAll` only keeps successful stats.
fn terminal_folders(resources: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for resource in resources {
        let Ok(stat) = check_unc_access(&resource).and_then(|()| resource.metadata()) else { continue };
        let cwd = if stat.is_dir() { resource } else { resource.parent().map(Path::to_path_buf).unwrap_or(resource) };
        if !folders.contains(&cwd) {
            folders.push(cwd);
        }
    }
    folders
}

fn launch(configured: Option<String>, cwd: Option<&Path>) -> std::io::Result<()> {
    if let Some(cwd) = cwd {
        check_unc_access(cwd)?;
    }
    let exec = configured.unwrap_or_else(|| default_terminal(OS));
    let program = match OS {
        Os::Macintosh => {
            check_unc_access(Path::new(&exec))?;
            PathBuf::from(exec)
        }
        _ => terminal_binary(Path::new(&exec), &std::env::var_os("PATH").unwrap_or_default(), cwd)?,
    };
    let mut command = open_terminal_command(OS, &program, cwd);
    #[cfg(windows)]
    if windows_launcher(&program) == WindowsLauncher::Console {
        return windows::spawn(&program, command.get_current_dir());
    }
    for (key, _) in std::env::vars_os() {
        if key.to_str().is_some_and(crate::terminal::sanitized_away) {
            command.env_remove(key);
        }
    }
    let mut child = command.spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// externalTerminal.contribution.ts registers these as APPLICATION. Only policy and user settings
/// may select a program. Ignore workspace settings and extension-contributed default overrides.
fn configured_terminal(os: Os, configuration: &config::configuration::Configuration) -> Option<String> {
    let key = Some(match os {
        Os::Macintosh => "terminal.external.osxExec",
        Os::Windows => "terminal.external.windowsExec",
        Os::Linux => "terminal.external.linuxExec",
    });
    let value = configuration.policy.get_value(key).or_else(|| configuration.local_user.get_value(key)).or_else(|| configuration.application.get_value(key));
    match value {
        Some(Value::String(exec)) if !exec.is_empty() => Some(exec),
        _ => None,
    }
}

/// externalTerminalService.ts `getDefaultTerminalForPlatforms`.
fn default_terminal(os: Os) -> String {
    match os {
        Os::Macintosh => config::external_terminal::DEFAULT_TERMINAL_OSX.to_owned(),
        Os::Windows => config::external_terminal::default_windows_terminal(),
        Os::Linux => config::external_terminal::default_linux_terminal(),
    }
}

/// CreateProcessW requires the extension in lpApplicationName, including for absolute paths.
fn terminal_executable(os: Os, mut program: PathBuf) -> PathBuf {
    if os == Os::Windows && program.extension().is_none() {
        program.set_extension("exe");
    }
    program
}

/// Resolve before changing directories. A relative PATH entry (including an empty one) would
/// let the selected folder supply the terminal executable.
fn terminal_binary(exec: &Path, path: &std::ffi::OsStr, cwd: Option<&Path>) -> std::io::Result<PathBuf> {
    check_unc_access(exec)?;
    if exec.is_absolute() {
        return Ok(terminal_executable(OS, exec.to_owned()));
    }
    if exec.file_name() == Some(exec.as_os_str()) {
        let canonical_cwd = cwd.map(|path| check_unc_access(path).and_then(|()| path.canonicalize())).transpose()?;
        for dir in std::env::split_paths(path).filter(|dir| dir.is_absolute() && Some(dir.as_path()) != cwd && check_unc_access(dir).is_ok()) {
            let candidate = terminal_executable(OS, dir.join(exec));
            #[cfg(unix)]
            let found = {
                use std::os::unix::fs::PermissionsExt;
                candidate.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            };
            // App execution aliases such as wt.exe can be reparse points.
            #[cfg(windows)]
            let found = candidate.symlink_metadata().is_ok_and(|m| !m.is_dir());
            if !found {
                continue;
            }
            // Compare the directories, leaving execution aliases themselves intact.
            if let Some(cwd) = &canonical_cwd {
                let Ok(resolved) = dir.canonicalize() else { continue };
                if &resolved == cwd || cfg!(windows) && resolved.as_os_str().eq_ignore_ascii_case(cwd.as_os_str()) {
                    continue;
                }
            }
            return Ok(candidate);
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("Terminal executable not found: {}", exec.display())))
}

#[derive(PartialEq, Eq)]
enum WindowsLauncher {
    Console,
    WindowsTerminal,
    Cmder,
}

fn windows_launcher(exec: &Path) -> WindowsLauncher {
    let name = exec.to_string_lossy().rsplit(['/', '\\']).next().unwrap_or_default().to_ascii_lowercase();
    match name.strip_suffix(".exe").unwrap_or(&name) {
        "cmder" => WindowsLauncher::Cmder,
        "wt" => WindowsLauncher::WindowsTerminal,
        _ => WindowsLauncher::Console,
    }
}

/// externalTerminalService.ts `spawnTerminal` and the cases of externalTerminalService.test.ts. Each argument stays separate even when a path contains shell syntax.
fn open_terminal_command(os: Os, exec: &Path, cwd: Option<&Path>) -> Command {
    match os {
        Os::Macintosh => {
            let mut command = Command::new("/usr/bin/open");
            command.arg("-a").arg(exec);
            if let Some(cwd) = cwd {
                command.arg(cwd).current_dir(cwd);
            }
            command
        }
        Os::Linux => {
            let mut command = Command::new(exec);
            if let Some(cwd) = cwd {
                command.current_dir(cwd);
                if exec.file_name().is_some_and(|name| name.eq_ignore_ascii_case("ghostty")) {
                    let mut arg = std::ffi::OsString::from("--working-directory=");
                    arg.push(cwd);
                    command.arg(arg);
                }
            }
            command
        }
        Os::Windows => {
            let mut command = Command::new(exec);
            let launcher = windows_launcher(exec);
            let cwd = cwd.map(|path| crate::quick_input::normalize_drive_letter(&path.to_string_lossy()));
            if launcher == WindowsLauncher::Cmder {
                command.args(cwd);
                exthost::hide_console(&mut command);
                return command;
            }
            if let Some(cwd) = cwd {
                command.current_dir(cwd);
            }
            if launcher == WindowsLauncher::WindowsTerminal {
                command.args(["-d", "."]);
                exthost::hide_console(&mut command);
            }
            command
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_application_settings_override_platform_defaults() {
        let mut config = config::configuration::Configuration::default();
        let linux = "terminal.external.linuxExec";
        config.defaults.set_value(linux, "xterm".into());
        config.workspace.set_value(linux, "./project-terminal".into());
        config.has_workspace = true;
        assert_eq!(configured_terminal(Os::Linux, &config), None);
        config.local_user.set_value(linux, "xterm".into());
        config.application.set_value("terminal.external.windowsExec", "wt.exe".into());
        config.local_user.set_value("terminal.external.osxExec", "Ghostty.app".into());
        assert_eq!(configured_terminal(Os::Linux, &config).as_deref(), Some("xterm"));
        assert_eq!(configured_terminal(Os::Windows, &config).as_deref(), Some("wt.exe"));
        assert_eq!(configured_terminal(Os::Macintosh, &config).as_deref(), Some("Ghostty.app"));
        config.local_user.set_value(linux, "".into());
        assert_eq!(configured_terminal(Os::Linux, &config), None);
    }

    #[test]
    fn windows_supplies_the_exe_extension_for_names_and_full_paths() {
        for program in ["cmd", r"C:\Windows\System32\cmd", r"C:\My Tools\terminal"] {
            assert_eq!(terminal_executable(Os::Windows, program.into()), PathBuf::from(format!("{program}.exe")));
            assert_eq!(terminal_executable(Os::Linux, program.into()), Path::new(program));
        }
        assert_eq!(terminal_executable(Os::Windows, "wt.EXE".into()), Path::new("wt.EXE"));
    }

    #[test]
    fn terminal_lookup_skips_relative_entries_and_aliases_of_the_selected_folder() {
        let executable = std::env::current_exe().unwrap();
        let dir = executable.parent().unwrap();
        let name = Path::new(executable.file_name().unwrap());
        let path = std::env::join_paths([Path::new(""), Path::new("."), dir]).unwrap();
        assert!(terminal_binary(name, &path, Some(dir)).is_err());
        assert!(terminal_binary(&Path::new(".").join(name), &path, None).is_err());
        assert_eq!(terminal_binary(name, &path, None).unwrap(), executable);
        let alias = dir.join("..").join(dir.file_name().unwrap());
        assert!(terminal_binary(name, alias.as_os_str(), Some(dir)).is_err());
    }

    fn restrict_unc() -> impl Drop {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                files::unc::restrict_unc_access_on_this_thread(None);
            }
        }
        files::unc::restrict_unc_access_on_this_thread(Some(&[]));
        Reset
    }

    #[test]
    fn restricted_unc_programs_and_working_directories_are_refused_before_launch() {
        let _reset = restrict_unc();
        let blocked = Path::new("//blocked/share/terminal.exe");
        let result = terminal_binary(blocked, std::ffi::OsStr::new(""), None);
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
        let result = launch(Some("invalid\0".into()), Some(blocked));
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[cfg(unix)]
    #[test]
    fn restricted_paths_are_skipped_in_explorer_and_path_lookup() {
        // A second leading slash makes a real local path look like UNC to the allowlist.
        let executable = std::env::current_exe().unwrap();
        let dir = executable.parent().unwrap();
        let restricted = PathBuf::from(format!("/{}", dir.display()));
        let path = std::env::join_paths([restricted.as_path(), dir]).unwrap();
        let _reset = restrict_unc();
        assert_eq!(terminal_binary(Path::new(executable.file_name().unwrap()), &path, None).unwrap().as_os_str(), executable.as_os_str());
        let folders = terminal_folders(vec![restricted.clone(), executable.clone(), dir.to_path_buf()]);
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].as_os_str(), dir.as_os_str());
        assert!(terminal_folders(vec![restricted]).is_empty());
    }

    #[gpui::test]
    fn scm_open_in_terminal_returns_the_launch_error_asynchronously(cx: &mut gpui::TestAppContext) {
        use serde_json::json;
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let (sender, _messages) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| {
            Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx)
        });
        let _reset = restrict_unc();
        let outcome = workbench.update_in(cx, |workbench, window, cx| {
            let root = json!({"scheme": "file", "authority": "blocked", "path": "/share/repo"});
            workbench.scm.model.apply("$registerSourceControl", &[json!(7), Value::Null, json!("git"), json!("Git"), root]);
            workbench.execute_command("scm.openInTerminal", vec![json!({"handle": 7})], window, cx)
        });
        let Outcome::Pending(mut result) = outcome else { panic!("expected a background launch") };
        assert!(result.try_recv().unwrap().is_none());
        cx.run_until_parked();
        let error = result.try_recv().unwrap().unwrap().unwrap_err();
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("repo") && message.contains("UNC host 'blocked' access is not allowed"), "{message}");
    }

    #[test]
    fn open_terminal_command_defaults_to_terminal_app() {
        let command = open_terminal_command(Os::Macintosh, Path::new(&default_terminal(Os::Macintosh)), Some(Path::new("/work")));
        assert_eq!(command.get_program(), "/usr/bin/open");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["-a", "Terminal.app", "/work"]);
        assert_eq!(command.get_current_dir(), Some(Path::new("/work")));
    }

    #[test]
    fn open_terminal_command_uses_osx_exec() {
        let command = open_terminal_command(Os::Macintosh, Path::new("iTerm.app"), None);
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["-a", "iTerm.app"]);
    }

    #[test]
    fn linux_uses_the_configured_executable_in_the_workspace() {
        let cwd = Path::new("/work/a & b; $(echo nope)");
        let exec = "/opt/My Terminal & Tools/bin/terminal";
        let command = open_terminal_command(Os::Linux, Path::new(exec), Some(cwd));
        assert_eq!(command.get_program(), exec);
        assert_eq!(command.get_args().len(), 0);
        assert_eq!(command.get_current_dir(), Some(cwd));
    }

    #[test]
    fn linux_ghostty_takes_one_working_directory_argument() {
        let exec = Path::new("/opt/My Terminal/Ghostty");
        let cwd = Path::new("/work/a & b");
        let command = open_terminal_command(Os::Linux, exec, Some(cwd));
        assert_eq!(command.get_program(), exec);
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["--working-directory=/work/a & b"]);
        assert_eq!(command.get_current_dir(), Some(cwd));
        assert_eq!(open_terminal_command(Os::Linux, exec, None).get_args().len(), 0);
    }

    #[test]
    fn windows_opens_the_executable_directly_and_uppercases_the_drive() {
        let cwd = Path::new(r"c:\a & b\%TEMP%!");
        for exec in [default_terminal(Os::Windows), r"C:\My Tools & More\%custom%\terminal.exe".to_owned()] {
            let command = open_terminal_command(Os::Windows, Path::new(&exec), Some(cwd));
            assert_eq!(command.get_program(), exec.as_str());
            assert_eq!(command.get_args().len(), 0);
            assert_eq!(command.get_current_dir(), Some(Path::new(r"C:\a & b\%TEMP%!")));
        }
    }

    #[test]
    fn windows_terminal_and_cmder_use_the_workspace_directory() {
        let cwd = Path::new(r"d:\Work & Play");
        let wt = open_terminal_command(Os::Windows, Path::new(r"C:\Program Files\WT.EXE"), Some(cwd));
        assert_eq!(wt.get_args().collect::<Vec<_>>(), ["-d", "."]);
        assert_eq!(wt.get_current_dir(), Some(Path::new(r"D:\Work & Play")));
        let cmder = open_terminal_command(Os::Windows, Path::new("cmder"), Some(cwd));
        assert_eq!(cmder.get_args().collect::<Vec<_>>(), [r"D:\Work & Play"]);
        assert_eq!(cmder.get_current_dir(), None);
    }

    /// externalTerminal.contribution.ts `openNativeConsole`: several workspace folders ask with a folder pick.
    #[gpui::test]
    fn open_native_console_picks_a_folder_in_a_multi_root_workspace(cx: &mut gpui::TestAppContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-native-console-{}", std::process::id()));
        let (one, two) = (dir.join("one"), dir.join("two"));
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        let mut workspace = config::workspace::Workspace::folder(one);
        workspace.folders.push(config::workspace::WorkspaceFolder::file(two.clone(), "two".into()));
        let (sender, _messages) = std::sync::mpsc::channel();
        let (workbench, cx) = cx.add_window_view(|_, cx| {
            Workbench::new(theme, app_root.clone(), Some(workspace), crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx)
        });

        let cwd = workbench.update_in(cx, |workbench, window, cx| workbench.native_console_cwd(window, cx));
        cx.run_until_parked();
        let (placeholder, labels) = workbench.read_with(cx, |workbench, _| {
            let input = workbench.quick_inputs.current().expect("the folder pick");
            let labels = input.items().iter().filter_map(|entry| match entry {
                Entry::Item(item) => Some((item.label.clone(), item.description.clone())),
                _ => None,
            });
            (input.placeholder.clone(), labels.collect::<Vec<_>>())
        });
        assert_eq!(placeholder.as_deref(), Some("Select workspace folder"));
        assert_eq!(labels, [("one".to_string(), Some("one".to_string())), ("two".to_string(), Some("two".to_string()))]);
        workbench.update_in(cx, |workbench, window, cx| {
            _ = workbench.execute_command("quickInput.next", vec![], window, cx);
        });
        cx.run_until_parked();
        workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("workbench.action.acceptSelectedQuickOpenItem", vec![], window, cx));
        cx.run_until_parked();
        assert_eq!(futures::executor::block_on(cwd), Some(Some(two)));

        let dismissed = workbench.update_in(cx, |workbench, window, cx| workbench.native_console_cwd(window, cx));
        cx.run_until_parked();
        workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("workbench.action.closeQuickOpen", vec![], window, cx));
        cx.run_until_parked();
        assert_eq!(futures::executor::block_on(dismissed), None, "a dismissed pick opens no terminal");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
