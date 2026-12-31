//! `UnattendedRestartService` (workbench/services/lifecycle/common/unattendedRestart.ts) with its participants
//! (contrib/update/browser/unattendedRestartParticipants.ts and the ones other areas register), called directly.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::{AppContext, Context, Entity, Global, Task, Window, WindowHandle};
use serde_json::Value;
use storage::state::FileStorage;

use super::Workbench;
use crate::editor::OpenEditor;
use crate::update::State;
use crate::update::unattended_restart::{Checks, Scheduler, Step};
use crate::windows_state;
use crate::terminal::TerminalInstance;
use crate::terminal::prompt_input::PromptInputState;

/// A participant's answer: the blocker id and, for the log only, what exactly blocks.
type Blocker = (&'static str, Option<String>);

/// `IUnattendedRestartReadiness`: sorted blocker ids, and what blocks by id.
#[derive(Debug, Default, PartialEq)]
pub struct Readiness {
    pub blockers: Vec<&'static str>,
    pub details: BTreeMap<&'static str, String>,
}

/// `LifecyclePhase.Eventually` comes 2.5 s after `Restored` (lifecycleService.ts).
pub(super) const EVENTUALLY: Duration = Duration::from_millis(2500);

impl Workbench {
    /// `canRestartUnattended`: logs the blockers when they change, since the main process asks every minute.
    pub fn can_restart_unattended(&mut self) -> Readiness {
        let blockers = [
            self.starting_blocker(),
            (!self.dialogs.is_empty()).then_some(("workbench.dialogOpen", None)),
            self.quick_inputs.current().is_some().then_some(("workbench.quickInputOpen", None)),
            self.workspace_restart_blocker(),
            self.editors_restart_blocker(),
            (!self.debug.sessions.is_empty()).then_some(("debug.sessionActive", None)),
            (!self.tasks.active.is_empty()).then_some(("tasks.running", None)),
            self.working_copy_restart_blocker().map(|id| (id, None)),
            (!self.wait_files.is_empty()).then_some(("cli.waitingForEditorClose", None)),
            self.terminal_restart_blocker().map(|id| (id, None)),
            self.testing.is_running().then_some(("testing.runInProgress", None)),
            self.testing.is_continuous().then_some(("testing.continuousRun", None)),
            self.webview_panels.panels.iter().any(|panel| panel.retain_context_when_hidden && !self.can_restore_on_restart(panel)).then_some(("webview.retainedContext", None)),
            self.notebook_kernel_selected().then_some(("notebook.kernelSelected", None)),
        ];
        let readiness = readiness(blockers.into_iter().flatten());
        if let Some(message) = changed_log(&mut self.unattended_restart_logged, &readiness) {
            self.output.log_window(3, &message);
        }
        readiness
    }

    /// `workbench.starting`: before `LifecyclePhase.Eventually`.
    fn starting_blocker(&self) -> Option<Blocker> {
        let started = self.restored_at.is_some_and(|restored| restored.elapsed() >= EVENTUALLY);
        (!started).then_some(("workbench.starting", None))
    }

    /// `getWorkspaceBlocker`: a transient workspace would not be reopened as it is. The port opens no `tmp:`
    /// (temporary) workspace.
    fn workspace_restart_blocker(&self) -> Option<Blocker> {
        self.folder.as_ref().is_some_and(|tree| tree.workspace.transient).then_some(("workspace.notRestorable", None))
    }

    /// `getEditorsBlocker`.
    fn editors_restart_blocker(&self) -> Option<Blocker> {
        if self.modal_group_open() {
            return Some(("workbench.modalEditorOpen", None));
        }
        let editors: Vec<_> = self.editors.all_editors().collect();
        if editors.is_empty() {
            return None;
        }
        if self.setting("workbench.editor.restoreEditors") == false {
            return Some(("workbench.editorsNotRestored", None));
        }
        let untitled = self.setting("files.hotExit") != "off";
        let not_restorable: Vec<_> = editors.into_iter().filter(|editor| self.serialized_editor(editor, untitled).is_none()).collect();
        if not_restorable.is_empty() {
            return None;
        }
        let detail = not_restorable.iter().map(|editor| format!("{} [{}]", self.editor_name(editor), self.editor_kind(editor))).collect::<Vec<_>>().join(", ");
        Some(("workbench.editorNotRestorable", Some(detail)))
    }

    /// `describeEditors`' kind: the upstream input's `typeId`, then its `editorId` when that differs.
    fn editor_kind(&self, editor: &OpenEditor) -> String {
        use super::modal_editor_group::{APPEARANCE_EDITOR_PATH, PREFERENCES_EDITOR_SCHEME, PROFILES_EDITOR_PATH, SETTINGS_EDITOR_PATH, WORKSPACE_TRUST_EDITOR_PATH};
        let document = editor.document();
        let custom = self.webview_panels.panels.iter().any(|panel| panel.custom.is_some() && panel.shows(editor));
        let type_id = match document.scheme.as_str() {
            _ if custom => "workbench.editors.webviewEditor",
            super::webview_panels::WEBVIEW_PANEL_SCHEME => "workbench.editors.webviewInput",
            "untitled" => "workbench.editors.untitledEditorInput",
            scheme if crate::editor::on_disk(scheme) => "workbench.editors.files.fileEditorInput",
            crate::diff_editor::DIFF_EDITOR_SCHEME => "workbench.editors.diffEditorInput",
            crate::merge_editor::MERGE_EDITOR_SCHEME => "mergeEditor.Input",
            crate::multi_diff_editor::MULTI_DIFF_EDITOR_SCHEME => "workbench.input.multiDiffEditor",
            crate::notebook::NOTEBOOK_EDITOR_SCHEME => "workbench.input.notebook",
            super::terminal_editor::TERMINAL_EDITOR_SCHEME => "workbench.editors.terminal",
            super::extension_editor::EXTENSION_EDITOR_SCHEME => "workbench.extensions.input2",
            super::search_editor_view::SEARCH_EDITOR_SCHEME => "workbench.editorinputs.searchEditorInput",
            super::perf_view::PERF_SCHEME => "PerfviewInput",
            super::disassembly_view::DISASSEMBLY_SCHEME => "debug.disassemblyView.input",
            super::knox::KNOX_SCHEME => super::knox::Page::of(editor).map_or("", super::knox::Page::input_id),
            super::welcome_page::WALKTHROUGH_SCHEME if self.is_playground(editor) => "workbench.editors.walkThroughInput",
            super::welcome_page::WALKTHROUGH_SCHEME => "workbench.editors.gettingStartedInput",
            PREFERENCES_EDITOR_SCHEME => match document.path.to_str() {
                Some(SETTINGS_EDITOR_PATH) => "workbench.input.settings2",
                Some(PROFILES_EDITOR_PATH) => "workbench.input.userDataProfiles",
                Some(WORKSPACE_TRUST_EDITOR_PATH) => "workbench.input.workspaceTrust",
                Some(APPEARANCE_EDITOR_PATH) => "workbench.input.appearanceEditor",
                _ => "workbench.input.keybindings",
            },
            _ => "workbench.editors.resourceEditorInput",
        };
        let editor_id = match type_id {
            "workbench.editors.webviewEditor" | "workbench.editors.webviewInput" | "workbench.input.notebook" => self.editor_type_id(editor),
            "workbench.editors.terminal" => "terminalEditor".into(),
            "mergeEditor.Input" | "workbench.input.multiDiffEditor" => "default".into(),
            _ => return type_id.into(),
        };
        format!("{type_id}, {editor_id}")
    }
}

/// `hasNonEditorWindow`: of the floating windows only editor windows come back after a restart. The process
/// explorer is the port's one window that is no editor part (upstream's is an editor in an auxiliary window).
fn floating_window_blocker(cx: &gpui::App) -> Option<Blocker> {
    let open = cx.windows().iter().any(|window| window.downcast::<super::process_explorer::ProcessExplorer>().is_some());
    open.then_some(("workbench.floatingWindowNotRestorable", None))
}

/// terminalUnattendedRestart.ts `INTERACTIVE_SHELLS`, of the shell types the port detects.
const INTERACTIVE_SHELLS: [&str; 8] = ["bash", "csh", "fish", "ksh", "sh", "zsh", "nu", "pwsh"];

impl Workbench {
    /// notebookUnattendedRestart.ts `hasSelectedKernel`.
    fn notebook_kernel_selected(&self) -> bool {
        let notebooks = &self.host.notebooks;
        notebooks.models.iter().any(|model| notebooks.kernels.matching(&model.view_type, &model.uri_string()).1.is_some())
    }

    /// terminalUnattendedRestart.ts `TerminalUnattendedRestartParticipant._check`.
    fn terminal_restart_blocker(&self) -> Option<&'static str> {
        let view = &self.terminal_view;
        if view.instances.is_empty() {
            return None;
        }
        if let Some(blocker) = view.instances.iter().find_map(terminal_instance_blocker) {
            return Some(blocker);
        }
        let foreground = !view.editor_instances.is_empty() || view.groups.iter().any(|group| !group.instances.is_empty());
        if self.setting("terminal.integrated.confirmOnExit") == "always" && foreground {
            return Some("terminal.confirmOnExit");
        }
        let not_restorable = self.setting("terminal.integrated.persistentSessionReviveProcess") == "never" || !view.instances.iter().all(|instance| self.terminal_persists(instance));
        not_restorable.then_some("terminal.notRestorable")
    }
}

/// terminalUnattendedRestart.ts `getTerminalInstanceBlocker`.
fn terminal_instance_blocker(instance: &TerminalInstance) -> Option<&'static str> {
    let command_detection = instance.shell_integration.has_command_detection.then(|| {
        let prompt = &instance.prompt_input;
        (instance.shell_integration.executing(), prompt.state(), format!("{}{}", prompt.prefix(), prompt.suffix()))
    });
    instance_blocker(instance.has_child_processes(), instance.shell_type, command_detection)
}

fn instance_blocker(has_child_processes: bool, shell_type: Option<&str>, command_detection: Option<(bool, PromptInputState, String)>) -> Option<&'static str> {
    if has_child_processes || !shell_type.is_some_and(|shell| INTERACTIVE_SHELLS.contains(&shell)) {
        return Some("terminal.runningProcess");
    }
    let Some((executing, state, input)) = command_detection else { return Some("terminal.idleUnknown") };
    if executing {
        return Some("terminal.runningProcess");
    }
    if state != PromptInputState::Input {
        return Some("terminal.idleUnknown");
    }
    // Typed but not run: the revived shell starts with an empty prompt.
    (!input.trim().is_empty()).then_some("terminal.pendingInput")
}

/// unattendedRestartScheduler.ts `PENDING_RESTART_STATE_KEY` and `FAILED_UPDATE_STATE_KEY`.
const PENDING_RESTART_KEY: &str = "update.unattendedRestart";
const FAILED_UPDATE_KEY: &str = "update.unattendedRestartFailedUpdate";

fn product_commit() -> &'static str {
    crate::product::get("commit").as_str().unwrap_or_default()
}

/// `reportCompletedRestart` without its telemetry, then `readFailedUpdateVersion`: an unattended restart that came
/// back on the same commit did not install its update, and the scheduler does not restart for it again.
fn failed_update_version(user_data: &Path, commit: &str) -> Option<String> {
    let mut storage = FileStorage::open(&windows_state::storage_file(user_data));
    if let Some(restart) = storage.get_item(PENDING_RESTART_KEY).cloned() {
        storage.remove_item(PENDING_RESTART_KEY);
        if restart["fromCommit"] == commit
            && let Some(version) = restart["toVersion"].as_str()
        {
            storage.set_item(FAILED_UPDATE_KEY, Some(serde_json::json!({ "commit": commit, "version": version })));
        }
    }
    let failed = storage.get_item(FAILED_UPDATE_KEY)?;
    match (failed["commit"] == commit, failed["version"].as_str()) {
        (true, Some(version)) => Some(version.to_owned()),
        _ => {
            // Another version runs now.
            storage.remove_item(FAILED_UPDATE_KEY);
            None
        }
    }
}

/// unattendedRestartScheduler.ts `SESSION_ARGUMENTS`: the relaunch drops them or discards the saved layout.
pub(crate) const SESSION_ARGUMENTS: [&str; 9] = ["disable-extensions", "disable-extension", "disable-layout-restore", "enable-proposed-api", "inspect-extensions", "inspect-brk-extensions", "profile", "profile-temp", "use-inmemory-secretstorage"];

/// updateRelaunchArguments.ts `RELAUNCH_STRING_ARGUMENTS` and `RELAUNCH_FLAG_ARGUMENTS`, which the macOS updater's
/// relaunch drops (it passes no arguments).
const RELAUNCH_ARGUMENTS: [&str; 38] = [
    "user-data-dir", "extensions-dir", "builtin-extensions-dir", "extensions-download-dir", "shared-data-dir", "agents-user-data-dir", "agents-extensions-dir", "agent-plugins-dir", "locale", "crash-reporter-directory", "password-store", "proxy-server", "proxy-bypass-list", "proxy-pac-url", "force-device-scale-factor", "ozone-platform", "js-flags", "enable-tracing", "trace-startup-format", "trace-startup-file", "trace-startup-duration",
    "disable-gpu", "disable-lcd-text", "disable-chromium-sandbox", "disable-gpu-sandbox", "disable-dev-shm-usage", "enable-coi", "force-renderer-accessibility", "enable-rdp-display-tracking", "ignore-certificate-errors", "allow-insecure-localhost", "disable-crash-reporter", "disable-telemetry", "disable-updates", "disable-workspace-trust", "disable-experiments", "disable-layout-restore", "use-inmemory-secretstorage",
];

/// `hasArgumentsLostOnRelaunch` on macOS (`getRelaunchArguments` not empty, or `hasSessionArguments`) and
/// `isLaunchedFromCli`: the relaunch resolves the login shell's environment instead.
fn launch_blockers(args: &crate::argv::ParsedArgs, raw: &[String], launched_from_cli: bool) -> Vec<&'static str> {
    let mut blockers = Vec::new();
    // Past `--` a `--no-sandbox` is a file name.
    let negated = raw.iter().take_while(|arg| *arg != "--").any(|arg| arg == "--no-sandbox" || arg == "--no-proxy-server");
    if negated || RELAUNCH_ARGUMENTS.iter().chain(&SESSION_ARGUMENTS).any(|id| args.flag(id)) {
        blockers.push("app.launchArguments");
    }
    if launched_from_cli {
        blockers.push("app.launchedFromCli");
    }
    blockers
}

/// `getWindowBlockers` of one window, without the fullscreen display its caller counts. Not reached: `window.notReady`
/// (a window is created ready), `window.remote`, and the floating windows' ones (the port's are all editor parts).
fn window_blockers(workbench: &Workbench) -> Vec<&'static str> {
    let mut blockers = Vec::new();
    if workbench.extension_development {
        blockers.push("window.extensionDevelopment");
    }
    if workbench.user_data_profiles.state.as_ref().is_some_and(|state| state.current.is_transient) {
        blockers.push("window.temporaryProfile");
    }
    if workbench.cli_profile.session_arguments {
        blockers.push("window.launchArguments");
    }
    if workbench.cli_profile.launched_from_cli {
        blockers.push("window.launchedFromCli");
    }
    blockers
}

/// The service's aggregation: ids deduplicated and sorted, details of one id joined with "; ".
fn readiness(blockers: impl IntoIterator<Item = Blocker>) -> Readiness {
    let mut ids = BTreeSet::new();
    let mut details: BTreeMap<&'static str, String> = BTreeMap::new();
    for (id, detail) in blockers {
        ids.insert(id);
        if let Some(detail) = detail {
            details.entry(id).and_modify(|joined| *joined = format!("{joined}; {detail}")).or_insert(detail);
        }
    }
    Readiness { blockers: ids.into_iter().collect(), details }
}

/// platform/lifecycle/common/unattendedRestart.ts `describeUnattendedRestartBlockers`.
pub fn describe_blockers(readiness: &Readiness) -> String {
    let described: Vec<String> = readiness
        .blockers
        .iter()
        .map(|blocker| match readiness.details.get(blocker) {
            Some(detail) => format!("{blocker} ({detail})"),
            None => blocker.to_string(),
        })
        .collect();
    described.join(", ")
}

/// The service logs only when the blockers change: the main process asks every minute while the screen is locked.
fn changed_log(last_logged: &mut String, readiness: &Readiness) -> Option<String> {
    let summary = describe_blockers(readiness);
    if summary == *last_logged {
        return None;
    }
    let message = if readiness.blockers.is_empty() { "[unattended restart] no longer blocked".to_owned() } else { format!("[unattended restart] blocked by: {summary}") };
    *last_logged = summary;
    Some(message)
}

/// unattendedRestartScheduler.ts's host, one for the app: the power events, the windows' blur and the update service's
/// state go to the scheduler; it runs the evaluations the scheduler asks for and keeps the machine awake meanwhile.
struct UnattendedRestart {
    scheduler: Scheduler,
    evaluation: Task<()>,
    /// The `prevent-app-suspension` blocker and the timer of `KEEP_AWAKE_LIMIT`.
    keep_awake: Option<(i64, Task<()>)>,
    /// `hasArgumentsLostOnRelaunch` and `isLaunchedFromCli` of this process, which do not change.
    launch_blockers: Vec<&'static str>,
    user_data: PathBuf,
}

struct GlobalUnattendedRestart(Entity<UnattendedRestart>);

impl Global for GlobalUnattendedRestart {}

impl Workbench {
    /// Starts the scheduler with the first window, on macOS only (`isUnattendedRestartSupported`).
    pub(super) fn start_unattended_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.observe_window_activation(window, |_, window, cx| {
            if !window.is_window_active()
                && let Some(global) = cx.try_global::<GlobalUnattendedRestart>()
            {
                global.0.clone().update(cx, |this, _| this.scheduler.window_blurred(Instant::now()));
            }
        })
        .detach();
        if !cfg!(target_os = "macos") || cx.has_global::<GlobalUnattendedRestart>() {
            return;
        }
        let service = crate::update::service(cx);
        let entity = cx.new(|cx: &mut Context<UnattendedRestart>| {
            let (sender, mut events) = unbounded();
            crate::power::watch(sender);
            cx.spawn(async move |this, cx| {
                while let Some((method, args)) = events.next().await {
                    if this.update(cx, |this, cx| this.power_event(method, &args, cx)).is_err() {
                        return;
                    }
                }
            })
            .detach();
            cx.subscribe(&service, |this, _, state, cx| {
                let step = this.scheduler.update_state_changed(Instant::now(), matches!(state, State::Ready { .. }), matches!(state, State::Restarting { .. }));
                this.follow(step, cx);
            })
            .detach();
            let app = cx.global::<crate::AppState>();
            let raw = app.args[1..].to_vec();
            let args = crate::argv::parse_and_validate(&raw).map(|(args, _)| args).unwrap_or_default();
            let launch_blockers = launch_blockers(&args, &raw, std::env::var("VSCODE_CLI").is_ok_and(|cli| cli == "1"));
            let user_data = app.user_data.clone();
            let scheduler = Scheduler::new(failed_update_version(&user_data, product_commit()));
            UnattendedRestart { scheduler, evaluation: Task::ready(()), keep_awake: None, launch_blockers, user_data }
        });
        cx.set_global(GlobalUnattendedRestart(entity));
    }
}

impl UnattendedRestart {
    fn power_event(&mut self, method: &str, args: &[Value], cx: &mut Context<Self>) {
        let now = Instant::now();
        let step = match method {
            "$onDidLockScreen" => self.scheduler.screen_locked(now, cx.active_window().is_some()),
            "$onDidUnlockScreen" => {
                self.evaluation = Task::ready(());
                self.scheduler.screen_unlocked();
                Step::Nothing
            }
            "$onDidSuspend" => {
                self.evaluation = Task::ready(());
                self.scheduler.suspended();
                Step::Nothing
            }
            "$onDidResume" => self.scheduler.resumed(now),
            "$onDidChangeOnBatteryPower" if args.first() == Some(&Value::Bool(true)) => {
                self.scheduler.power_changed(true, crate::power::thermal_state());
                Step::Nothing
            }
            "$onDidChangeThermalState" => {
                self.scheduler.power_changed(false, args.first().and_then(Value::as_str).unwrap_or_default());
                Step::Nothing
            }
            _ => return,
        };
        self.follow(step, cx);
    }

    fn follow(&mut self, step: Step, cx: &mut Context<Self>) {
        match step {
            Step::Nothing => {}
            Step::EvaluateAt(at) => {
                self.evaluation = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(at.saturating_duration_since(Instant::now())).await;
                    let _ = this.update(cx, |this, cx| this.evaluate(cx));
                });
            }
            Step::Restart { .. } => self.restart(cx),
        }
        // `cancelRestart`: no pending restart, no exact restore.
        if self.scheduler.pending.is_none() {
            windows_state::restore_exactly_on_next_startup(false, cx);
            FileStorage::open(&windows_state::storage_file(&self.user_data)).remove_item(PENDING_RESTART_KEY);
        }
        self.sync_keep_awake(cx);
    }

    /// `getBlockers`' window and app part: every window's readiness, `getWindowBlockers`, the launch's blockers, and
    /// `update.restartWhenIdle` on in all windows.
    fn evaluate(&mut self, cx: &mut Context<Self>) {
        let windows: Vec<WindowHandle<Workbench>> = cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).collect();
        let mut blockers: Vec<Blocker> = self.launch_blockers.iter().map(|id| (*id, None)).collect();
        if windows.is_empty() {
            blockers.push(("window.none", None));
        }
        if crate::dialog::has_open_dialogs() {
            blockers.push(("app.dialogOpen", None));
        }
        blockers.extend(floating_window_blocker(cx));
        let mut enabled = !windows.is_empty();
        let mut displays_with_full_screen_window = BTreeSet::new();
        for handle in windows {
            let _ = handle.update(cx, |workbench, window, cx| {
                let mut readiness = workbench.can_restart_unattended();
                blockers.extend(readiness.blockers.into_iter().map(|id| (id, readiness.details.remove(id))));
                blockers.extend(window_blockers(workbench).into_iter().map(|id| (id, None)));
                // macOS restores one native fullscreen window per display at once.
                if window.is_fullscreen() && !displays_with_full_screen_window.insert(window.display(cx).map(|display| u64::from(display.id()))) {
                    blockers.push(("window.fullScreenSameDisplay", None));
                }
                enabled &= workbench.setting("update.restartWhenIdle") == true;
            });
        }
        let update = match crate::update::service(cx).read(cx).state() {
            State::Ready { update, .. } => Some(update.version.clone()),
            _ => None,
        };
        let checks = Checks { readiness: readiness(blockers), idle_state: crate::power::system_idle_state(60), on_battery: crate::power::on_battery_power(), thermal_state: crate::power::thermal_state() };
        let step = self.scheduler.evaluate(Instant::now(), update.as_deref(), enabled, checks);
        self.follow(step, cx);
    }

    /// `restoreExactlyOnNextStartup(true)`, then `quitAndInstall` from a window; the shutdown is under way when the
    /// update service is Restarting. `unattended` and `token` only matter to the overwrite check, which the port does
    /// not reach (port/notes.md Update service); relaunchInBackground is not passed on, as updateService.darwin.ts does not.
    fn restart(&mut self, cx: &mut Context<Self>) {
        windows_state::restore_exactly_on_next_startup(true, cx);
        let first = cx.windows().into_iter().find_map(|handle| handle.downcast::<Workbench>());
        if let Some(handle) = first {
            let _ = handle.update(cx, |_, window, cx| super::update::quit_and_install(window, cx));
        }
        let restarting = match crate::update::service(cx).read(cx).state() {
            State::Restarting { update, .. } => Some(update.version.clone()),
            _ => None,
        };
        // Upstream writes it at `onWillShutdown`; written here, a veto's `cancelRestart` removes it again.
        if let Some(version) = &restarting {
            let pending = serde_json::json!({ "fromCommit": product_commit(), "toVersion": version });
            FileStorage::open(&windows_state::storage_file(&self.user_data)).set_item(PENDING_RESTART_KEY, Some(pending));
        }
        self.scheduler.restart_returned(restarting.is_some());
    }

    fn sync_keep_awake(&mut self, cx: &mut Context<Self>) {
        match (self.scheduler.keep_awake_until(), &self.keep_awake) {
            (Some(until), None) => {
                let id = crate::power::BLOCKERS.lock().unwrap().start("prevent-app-suspension");
                let limit = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(until.saturating_duration_since(Instant::now())).await;
                    let _ = this.update(cx, |this, cx| {
                        this.scheduler.keep_awake_limit_reached();
                        this.sync_keep_awake(cx);
                    });
                });
                self.keep_awake = Some((id, limit));
            }
            (None, Some(_)) => {
                let (id, _) = self.keep_awake.take().expect("matched above");
                crate::power::BLOCKERS.lock().unwrap().stop(id);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workbench(cx: &mut gpui::TestAppContext) -> (Entity<Workbench>, &mut gpui::VisualTestContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        // One folder per test: parallel tests writing one settings.json race on its atomic temp file.
        static WORKBENCHES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("rscode-unattended-restart-{}-{}", std::process::id(), WORKBENCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        std::fs::create_dir_all(dir.join("User")).unwrap();
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
        let host = crate::host_sync::HostSync::new(std::sync::mpsc::channel().0);
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, host, cx));
        cx.run_until_parked();
        (workbench, cx)
    }

    /// unattendedRestartParticipants.ts `describeEditors` and `hasNonEditorWindow`.
    #[gpui::test]
    fn blockers_name_the_editor_kind_and_the_window_that_does_not_come_back(cx: &mut gpui::TestAppContext) {
        let (workbench, cx) = workbench(cx);
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.update_setting("files.hotExit", serde_json::json!("off"));
            drop(workbench.execute_command("workbench.action.files.newUntitledFile", Vec::new(), window, cx));
        });
        cx.run_until_parked();
        let detail = workbench.read_with(cx, |workbench, _| workbench.editors_restart_blocker());
        assert_eq!(detail, Some(("workbench.editorNotRestorable", Some("Untitled-1 [workbench.editors.untitledEditorInput]".to_owned()))));

        assert_eq!(cx.update(|_, cx| floating_window_blocker(cx)), None);
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.openProcessExplorer", Vec::new(), window, cx)));
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| floating_window_blocker(cx)), Some(("workbench.floatingWindowNotRestorable", None)));
    }

    /// The host feeds the lock to the scheduler and runs its first evaluation, which keeps the machine awake while
    /// every window could be restored and no native dialog shows; the unlock lets it sleep again.
    #[gpui::test]
    #[cfg(target_os = "macos")]
    fn a_locked_screen_keeps_the_machine_awake_until_it_is_unlocked(cx: &mut gpui::TestAppContext) {
        let (workbench, cx) = workbench(cx);
        let update = crate::update::Update { version: "bbbb".into(), product_version: "1.148.0".into(), timestamp: 2, url: "https://example.com/a.zip".into(), sha256hash: "ab".repeat(32) };
        workbench.update_in(cx, |workbench, window, cx| {
            let dir = std::env::temp_dir().join(format!("rscode-unattended-restart-host-{}", std::process::id()));
            let shared_storage = std::sync::Arc::new(std::sync::Mutex::new(storage::Storage::in_memory()));
            cx.set_global(crate::AppState { args: vec!["rscode".into()], runtime: exthost::Runtime::Bun, user_data: dir.clone(), app_root: dir.clone(), builtins: Vec::new(), user_extensions_folder: dir.join("extensions"), shared_storage });
            workbench.restored_at = Some(Instant::now() - 2 * EVENTUALLY);
            workbench.settings.lock().unwrap().update_value("update.restartWhenIdle", Some(&serde_json::json!(true)), config::service::Target::User, None, &[]).unwrap();
            workbench.register_update_actions(window, cx);
            crate::update::service(cx).update(cx, |service, cx| service.set_state_for_tests(State::Ready { update, app: "/tmp/RSCode.app".into() }, cx));
        });
        let host = cx.update(|_, cx| cx.global::<GlobalUnattendedRestart>().0.clone());
        let keeps_awake = |cx: &mut gpui::VisualTestContext| host.read_with(cx, |host, _| host.keep_awake.is_some());
        host.update(cx, |host, cx| host.power_event("$onDidLockScreen", &[], cx));
        cx.run_until_parked();
        assert!(keeps_awake(cx));
        host.update(cx, |host, cx| host.power_event("$onDidUnlockScreen", &[], cx));
        assert!(!keeps_awake(cx));

        // unattendedRestartScheduler.ts `app.dialogOpen`: a file panel showing blocks until it is answered.
        let picked = cx.update(|_, cx| crate::file_dialog::show_save_dialog(crate::file_dialog::FileDialog::default(), cx));
        cx.run_until_parked();
        host.update(cx, |host, cx| host.power_event("$onDidLockScreen", &[], cx));
        cx.run_until_parked();
        assert!(!keeps_awake(cx));
        host.update(cx, |host, cx| host.power_event("$onDidUnlockScreen", &[], cx));
        cx.simulate_new_path_selection(|_| None);
        cx.run_until_parked();
        drop(picked);
        host.update(cx, |host, cx| host.power_event("$onDidLockScreen", &[], cx));
        cx.run_until_parked();
        assert!(keeps_awake(cx));
    }

    #[gpui::test]
    fn windows_that_do_not_come_back_as_they_are_block(cx: &mut gpui::TestAppContext) {
        let (workbench, cx) = workbench(cx);
        workbench.update(cx, |workbench, _| {
            assert_eq!(window_blockers(workbench), Vec::<&str>::new());
            // NewWindowWithProfileAction: a profile picked in the window is no argument of a command line.
            workbench.cli_profile = crate::CliProfile { name: Some("Work".into()), ..Default::default() };
            assert_eq!(window_blockers(workbench), Vec::<&str>::new());
            workbench.extension_development = true;
            let command_line = ["code", "--disable-extensions", "."].map(String::from);
            workbench.cli_profile = crate::CliProfile::from_args(&command_line, true);
            assert_eq!(window_blockers(workbench), ["window.extensionDevelopment", "window.launchArguments", "window.launchedFromCli"]);
        });
    }

    #[test]
    fn a_restart_that_came_back_on_the_same_commit_failed_to_install() {
        let user_data = std::env::temp_dir().join(format!("rscode-failed-update-{}", std::process::id()));
        std::fs::create_dir_all(user_data.join("User/globalStorage")).unwrap();
        let pending = |from: &str| FileStorage::open(&windows_state::storage_file(&user_data)).set_item(PENDING_RESTART_KEY, Some(serde_json::json!({ "fromCommit": from, "toVersion": "1.148.0" })));
        pending("aaaa");
        assert_eq!(failed_update_version(&user_data, "bbbb"), None);
        pending("aaaa");
        assert_eq!(failed_update_version(&user_data, "aaaa").as_deref(), Some("1.148.0"));
        assert_eq!(failed_update_version(&user_data, "aaaa").as_deref(), Some("1.148.0"));
        assert_eq!(failed_update_version(&user_data, "cccc"), None);
        assert_eq!(failed_update_version(&user_data, "aaaa"), None);
        std::fs::remove_dir_all(user_data).unwrap();
    }

    /// unattendedRestartScheduler.test.ts "hasArgumentsLostOnRelaunch" on macOS, and `isLaunchedFromCli`.
    #[test]
    fn launch_arguments_the_relaunch_drops_block() {
        let blockers = |raw: &[&str], cli: bool| {
            let raw: Vec<String> = raw.iter().map(|arg| arg.to_string()).collect();
            launch_blockers(&crate::argv::parse_and_validate(&raw).unwrap().0, &raw, cli)
        };
        assert_eq!(blockers(&["folder"], false), Vec::<&str>::new());
        assert_eq!(blockers(&["--user-data-dir", "/tmp/data"], false), ["app.launchArguments"]);
        assert_eq!(blockers(&["--disable-extensions"], false), ["app.launchArguments"]);
        assert_eq!(blockers(&["--no-sandbox"], false), ["app.launchArguments"]);
        assert_eq!(blockers(&["--", "--no-sandbox"], false), Vec::<&str>::new());
        assert_eq!(blockers(&[], true), ["app.launchedFromCli"]);
    }

    /// unattendedRestart.test.ts "aggregates blockers, treats failures as blockers and forgets disposed participants",
    /// without the failing participant: the port's checks are calls that cannot fail or time out.
    #[test]
    fn aggregates_blockers() {
        let blockers = [None, Some(("terminal.runningProcess", None)), Some(("debug.sessionActive", None)), Some(("terminal.runningProcess", None))];
        assert_eq!(readiness([]), Readiness::default());
        assert_eq!(readiness(blockers.into_iter().flatten()).blockers, ["debug.sessionActive", "terminal.runningProcess"]);
    }

    /// unattendedRestart.test.ts "logs and passes on what exactly blocks", with a second detail for the same id.
    #[test]
    fn logs_and_passes_on_what_exactly_blocks() {
        let release_notes = "Release Notes: 1.145.0 [workbench.editors.webviewInput, releaseNotes]";
        let readiness = readiness([("terminal.runningProcess", None), ("workbench.editorNotRestorable", Some(release_notes.to_owned()))]);
        let details = BTreeMap::from([("workbench.editorNotRestorable", release_notes.to_owned())]);
        assert_eq!(readiness, Readiness { blockers: vec!["terminal.runningProcess", "workbench.editorNotRestorable"], details });
        let mut logged = String::new();
        let message = format!("[unattended restart] blocked by: terminal.runningProcess, workbench.editorNotRestorable ({release_notes})");
        assert_eq!(changed_log(&mut logged, &readiness), Some(message));
        assert_eq!(changed_log(&mut logged, &readiness), None);
        assert_eq!(changed_log(&mut logged, &Readiness::default()), Some("[unattended restart] no longer blocked".to_owned()));

        let joined = super::readiness([("workbench.editorNotRestorable", Some("A [a]".to_owned())), ("workbench.editorNotRestorable", Some("B [b]".to_owned()))]);
        assert_eq!(describe_blockers(&joined), "workbench.editorNotRestorable (A [a]; B [b])");
    }

    /// testingUnattendedRestart.test.ts "blocks while tests run".
    #[test]
    fn testing_blocks_while_tests_run() {
        let mut testing = crate::workbench::testing_service::TestingService::default();
        assert!(!testing.is_running(), "noResults");
        let mut completed = crate::testing::TestResult::new("completed".into(), serde_json::Value::Null);
        completed.completed_at = Some(1);
        testing.results.push(completed);
        assert!(!testing.is_running(), "completed");
        testing.results.insert(0, crate::testing::TestResult::new("running".into(), serde_json::Value::Null));
        assert!(testing.is_running(), "running");
    }

    /// terminalUnattendedRestart.test.ts "only an interactive shell idle at an empty prompt can be restarted".
    #[test]
    fn only_an_idle_interactive_shell_can_be_restarted() {
        let idle = || Some((false, PromptInputState::Input, String::new()));
        let typed = |input: &str| Some((false, PromptInputState::Input, input.to_owned()));
        assert_eq!(instance_blocker(false, Some("bash"), idle()), None, "idleShell");
        assert_eq!(instance_blocker(true, Some("bash"), idle()), Some("terminal.runningProcess"), "childProcess");
        assert_eq!(instance_blocker(false, Some("python"), idle()), Some("terminal.runningProcess"), "replAsShell");
        assert_eq!(instance_blocker(false, None, idle()), Some("terminal.runningProcess"), "unknownShell");
        assert_eq!(instance_blocker(false, Some("bash"), None), Some("terminal.idleUnknown"), "noShellIntegration");
        assert_eq!(instance_blocker(false, Some("bash"), Some((true, PromptInputState::Execute, String::new()))), Some("terminal.runningProcess"), "builtinLoop");
        assert_eq!(instance_blocker(false, Some("bash"), Some((false, PromptInputState::Unknown, String::new()))), Some("terminal.idleUnknown"), "promptNotDetected");
        assert_eq!(instance_blocker(false, Some("bash"), typed("git push")), Some("terminal.pendingInput"), "typedCommand");
        assert_eq!(instance_blocker(false, Some("bash"), typed("  ")), None, "typedWhitespace");
    }
}
