//! `workbench.action.restartExtensionHost` and the restart a profile switch needs (`stopExtensionHosts`, then
//! `startExtensionHosts`): the host is told to terminate, what it registered in the workbench is disposed as each
//! MainThread* `dispose` does, and a new host starts with the window's current extensions, settings and storage. A host
//! that crashes is started again the same way, up to the limit of `CrashTracker`.

use std::time::{Duration, Instant};

use crate::nls::localize_key;
use config::configuration::Overrides;
use exthost::WakingSender;
use exthost::extension_development::ExtensionDevelopment;
use exthost::extension_management::add_user_extensions;
use exthost::scan::ScannedExtension;
use exthost::session::ForwardedRequest;
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use gpui::{App, Context, PromptLevel, Task, Window};
use serde_json::Value;

use super::Workbench;
use super::host_requests::uri_parts;
use super::knox::State;
use crate::commands::Outcome;
use crate::extension_host_start::HostStart;
use crate::main_thread::{HostEvent, HostRequest};
use crate::markers::ReadOptions;
use crate::notifications::Severity;

/// abstractExtensionService.ts `ExtensionHostCrashTracker`: the recent crashes of the window's extension hosts.
#[derive(Default)]
pub(super) struct CrashTracker {
    recent: Vec<Instant>,
}

impl CrashTracker {
    const TIME_LIMIT: Duration = Duration::from_secs(5 * 60);
    const CRASH_LIMIT: usize = 3;

    /// `registerCrash`, then `shouldAutomaticallyRestart`.
    fn register_crash(&mut self, now: Instant) -> bool {
        self.recent.retain(|crash| now.duration_since(*crash) <= Self::TIME_LIMIT);
        self.recent.push(now);
        self.recent.len() < Self::CRASH_LIMIT
    }
}

impl Workbench {
    pub(super) fn register_extension_host_commands(&mut self) {
        self.commands.register("workbench.action.restartExtensionHost", |workbench, _, window, cx| {
            workbench.restart_extension_host(&localize_key(Some("vs/workbench/services/extensions/electron-browser/nativeExtensionService#restartExtensionHost.reason"), "An explicit request"), window, cx);
            Outcome::done()
        });
    }

    /// `stopExtensionHosts` then, unless vetoed, `startExtensionHosts`, with the user extensions of the current profile.
    pub(crate) fn restart_extension_host(&mut self, reason: &str, window: &mut Window, cx: &mut Context<Self>) {
        let stopped = self.stop_extension_hosts(reason, window, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            if stopped.await {
                let _ = workbench.update_in(cx, |workbench, window, cx| workbench.start_extension_hosts(window, cx));
            }
        })
        .detach();
    }

    /// abstractExtensionService.ts `_doStopExtensionHostsWithVeto`: the `onWillStop` listeners veto, a veto asks to
    /// restart anyway; true when the host stopped.
    pub(crate) fn stop_extension_hosts(&mut self, reason: &str, window: &mut Window, cx: &mut Context<Self>) -> Task<bool> {
        let mut vetoes = self.extension_host_vetoes();
        // notebookEditorInput.ts: a dirty notebook vetoes unless it saves.
        let dirty: Vec<String> = self.host.notebooks.models.iter().filter(|model| model.dirty).map(|model| model.uri_string()).collect();
        let mut saves = Vec::new();
        for key in dirty {
            let name = key.rsplit('/').next().unwrap_or_default();
            let veto = crate::nls::localize_args("vs/workbench/contrib/notebook/common/notebookEditorInput#vetoExtHostRestart", "An extension provided notebook for '{0}' could not be saved.", &[name]);
            saves.push((self.save_notebook_editor(&key, cx), veto));
        }
        let reason = reason.to_owned();
        cx.spawn_in(window, async move |workbench, cx| {
            for (saved, veto) in saves {
                if saved.await != Ok(true) {
                    vetoes.push(veto);
                }
            }
            let mut reasons: Vec<String> = Vec::new();
            for veto in vetoes {
                if !reasons.contains(&veto) {
                    reasons.push(veto);
                }
            }
            if !reasons.is_empty() {
                eprintln!("Extension host was not stopped because of veto (stop reason: {reason}, veto reason: {})", reasons.join(", "));
                let detail = reasons.join("\n -");
                let Ok(answer) = workbench.update_in(cx, |_, window, cx| crate::dialog::show_message_box(window, crate::dialog::InTests::Confirm, PromptLevel::Warning, &localize_key(Some("vs/workbench/services/extensions/common/abstractExtensionService#extensionStopVetoMessage"), "Please confirm restart of extensions."), Some(&detail), &[&localize_key(Some("vs/workbench/services/extensions/common/abstractExtensionService#proceedAnyways"), "Restart Anyway"), &localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], None, cx)) else { return false };
                if !matches!(answer.await, Ok((0, _))) {
                    return false;
                }
            }
            let Ok((start, drain)) = workbench.update(cx, |workbench, cx| (workbench.extension_host_starts, workbench.drain_extension_locks(cx))) else { return false };
            drain.await;
            workbench.update(cx, |workbench, cx| {
                if workbench.extension_host_starts != start {
                    return false;
                }
                workbench.stop_extension_host(cx);
                true
            }).unwrap_or(false)
        })
    }

    /// The vetoes that need no wait, as of an editor whose extension would end.
    fn extension_host_vetoes(&self) -> Vec<String> {
        let mut vetoes = Vec::new();
        // debugService.ts
        if !self.debug.sessions.is_empty() {
            vetoes.push(localize_key(Some("vs/workbench/contrib/debug/browser/debugService#active debug session"), "A debug session is still running that would terminate.").into_owned());
        }
        // mainThreadCustomEditors.ts `MainThreadCustomEditorModel` of an editable document.
        for document in self.webview_panels.custom_editors.documents.iter().filter(|document| document.editable) {
            let name = uri_parts(&document.resource).ok().and_then(|(_, path)| path.file_name().map(|name| name.to_string_lossy().into_owned())).unwrap_or_default();
            vetoes.push(crate::nls::localize_args("vs/workbench/api/browser/mainThreadCustomEditors#vetoExtHostRestart", "An extension provided editor for '{0}' is still open that would close otherwise.", &[&name]));
        }
        // customTextEditorModel.ts
        for panel in self.webview_panels.panels.iter().filter(|panel| panel.editor.is_some()) {
            vetoes.push(crate::nls::localize_args("vs/workbench/contrib/customEditor/common/customTextEditorModel#vetoExtHostRestart", "An extension provided text editor for '{0}' is still open that would close otherwise.", &[&panel.title]));
        }
        vetoes
    }

    /// The user would lose nothing with the extension host: no editor, view, notebook or terminal of an extension is open, no
    /// commit message or comment is begun, and no debug session, test, command or other work of an extension runs.
    fn can_renew_extension_host(&self) -> bool {
        self.extension_host_vetoes().is_empty()
            && self.webview_panels.panels.is_empty()
            && self.host.notebooks.models.is_empty()
            && !self.terminal_view.instances.iter().any(|terminal| terminal.launch.extension_pty)
            && self.scm.model.providers.iter().all(|provider| provider.input.value.is_empty())
            && self.comments.forms.is_empty()
            && !self.testing.is_running()
            && self.notifications.progress.is_empty()
            && !self.has_activity_progress()
            && std::rc::Rc::strong_count(&self.extension_command_runs) == 1
            && self.extension_locks.is_idle()
    }

    /// The display language changed. An extension host keeps the language it started with, and many texts of extensions, as those
    /// of the Source Control view, are made by their code. So a new host starts at once, or, if the user would lose something, when
    /// they say so.
    pub(super) fn renew_extensions_for_language(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.can_renew_extension_host() {
            self.stop_extension_host(cx);
            return self.start_extension_hosts(window, cx);
        }
        // The manifests, which have the names of commands, views and settings, are there without the host.
        let installed = &self.extensions_viewlet.installed;
        let in_language = |running: &ScannedExtension| installed.iter().find(|extension| extension.id == running.id && extension.location == running.location).unwrap_or(running).clone();
        let mut running: Vec<ScannedExtension> = self.extensions.iter().map(in_language).collect();
        self.proposed_api.update_enabled_api_proposals(&mut running);
        self.set_contributions(running, cx);
        let message = localize_key(Some("knox#extensionsKeepLanguage"), "Extensions show some texts in the new language only after they restart.");
        let restart = localize_key(Some("vs/workbench/services/extensions/electron-browser/nativeExtensionService#restart"), "Restart Extension Host");
        let reply = self.prompt_notification(Severity::Info, message, &[&restart]);
        cx.spawn_in(window, async move |workbench, cx| {
            if let Ok(Ok(choice)) = reply.await
                && choice == 0
            {
                let _ = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.restartExtensionHost", Vec::new(), window, cx));
            }
        })
        .detach();
    }

    /// `startExtensionHosts`: a new host with the window's extensions to run.
    pub(super) fn start_extension_hosts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let extensions = self.extensions_to_run();
        self.set_running_extensions_after_restart(extensions, cx);
        self.start_extension_host(window, cx);
    }

    /// The language feature providers of the workbench itself (the editor worker's words and links, the output's
    /// links), which no extension host owns: they outlive a host's stop.
    pub(super) fn register_builtin_providers(&mut self) {
        self.register_link_providers();
        self.register_word_based_provider();
    }

    pub(super) fn stop_extension_host(&mut self, cx: &mut Context<Self>) {
        self.extension_locks.dispose(cx);
        self.host.stop_extension_host();
        if let Some(host) = &self.lifecycle.host_shutdown {
            host.close();
        }
        self.host.started = false;
        self.host.folder_locations_requested = false;
        // `_doStopExtensionHosts` disposes the host's manager, so its exit is no longer heard (`extension_host_exited`).
        self.extension_host_stopped = Some(self.extension_host_starts);
        // MainThreadCommands: the commands the host registered.
        for (id, registration) in std::mem::take(&mut self.extension_commands) {
            self.commands.dispose(&id, registration);
        }
        // MainThreadLanguageFeatures, MainThreadSCM, MainThreadWebview*, MainThreadUrls, MainThreadUriOpeners.
        self.language_features.retain_native();
        self.register_builtin_providers();
        self.folding_providers = Default::default();
        self.scm_extension_host_stopping();
        self.scm.model = Default::default();
        self.sync_scm_repository_menus();
        self.refresh_scm_status_entries();
        self.update_scm_graph(cx);
        self.dispose_webview_views();
        self.urls.handlers.clear();
        self.urls.openers.clear();
        // MainThreadAuthentication, MainThreadLanguageModels, MainThreadLanguageModelTools.
        self.authentication.stop();
        self.language_models.stop();
        self.language_model_tools.stop();
        self.forget_knox_exports();
        // MainThreadDiagnostics: `changeAll(owner, [])` for each owner the host used.
        let host_markers = self.diagnostics.service.read(ReadOptions::default());
        let mut owners: Vec<String> = host_markers.iter().filter(|marker| marker.origin.as_deref() == Some(super::diagnostics::EXT_HOST_ID)).map(|marker| marker.owner.clone()).collect();
        owners.dedup();
        for owner in owners {
            self.clear_markers(&owner, cx);
        }
        self.trigger_folding_model_changed(cx);
    }

    /// The installed extensions less those disabled in the profile or workspace and those an untrusted workspace
    /// turns off, as main.rs picks them at startup.
    pub(super) fn extensions_to_run(&mut self) -> Vec<ScannedExtension> {
        let viewlet = &self.extensions_viewlet;
        let mut installed = viewlet.builtins.clone();
        match viewlet.user.as_ref().map(|user| user.scan()).transpose() {
            Ok(user) => add_user_extensions(&mut installed, user.unwrap_or_default()),
            Err(error) => eprintln!("[extensions] scanning the user extensions: {error:#}"),
        }
        let development = self.development_without_tests();
        if let Some(development) = &development
            && let Err(error) = development.add_extension(&mut installed)
        {
            eprintln!("[extensions] {error:#}");
        }
        self.proposed_api.update_enabled_api_proposals(&mut installed);
        let developed = viewlet.development.clone();
        let virtual_workspace = self.virtual_workspace_configuration();
        let disabled = {
            let mut profile = self.profile_storage.lock().unwrap();
            let mut workspace = self.workspace_storage.lock().unwrap();
            super::extensions_view::disabled_at_startup(
                &installed,
                &mut profile,
                self.folder.is_some().then_some(&mut *workspace),
                &self.extensions_viewlet.disabled_in_env,
                self.extensions_viewlet.disable_all_in_env,
                &developed,
                self.extensions_viewlet.bisect.as_ref(),
                virtual_workspace.as_ref(),
            )
        };
        // Knox starts and ends with the window.
        let is_disabled = |id: &String| match self.knox.state {
            State::On if super::knox::is_extension(id) => false,
            State::Disabled if super::knox::is_extension(id) => true,
            _ => disabled.contains(id),
        };
        installed.retain(|extension| !is_disabled(&extension.id));
        if !self.workspace_trust.is_trusted() {
            let configured = self.settings.lock().unwrap().get_value(Some("extensions.supportUntrustedWorkspaces"), &Overrides::default()).unwrap_or_default();
            let workspace = self.workspace().cloned();
            installed.retain(|extension| !crate::workspace_trust::disabled_when_untrusted(extension, workspace.as_ref(), &configured));
        }
        installed
    }

    fn set_running_extensions_after_restart(&mut self, extensions: Vec<ScannedExtension>, cx: &mut Context<Self>) {
        self.status_entries = crate::main_thread_status_bar::static_entries(&extensions);
        self.add_judgments_entry();
        self.set_contributions(extensions, cx);
    }

    /// The settings that the extensions add, then their other contributions.
    fn set_contributions(&mut self, extensions: Vec<ScannedExtension>, cx: &mut Context<Self>) {
        let described: Vec<(&str, &Value)> = extensions.iter().map(|extension| (extension.id.as_str(), &*extension.description)).collect();
        let before = self.model_creation_options();
        let change = self.settings.lock().unwrap().set_registry(config::registry::Registry::with_extensions(&described));
        self.observe_relaunch_settings();
        self.set_running_extensions(extensions, cx);
        self.configuration_changed(&change, before, cx);
    }

    /// A new host for the window's running extensions; the old one's documents, editors and tabs are sent again.
    fn start_extension_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(launch) = self.host_launch.clone() else {
            self.extension_host_started(cx);
            return;
        };
        let (start, mut host) = HostStart::new(self.theme.kind, &self.languages);
        host.configuration_scopes = self.host.configuration_scopes;
        host.untitled_names_from_content = self.host.untitled_names_from_content;
        host.native_texts = self.host.native_texts.clone();
        host.search_tabs = std::mem::take(&mut self.host.search_tabs);
        host.terminal_tabs = std::mem::take(&mut self.host.terminal_tabs);
        host.walkthrough_tabs = std::mem::take(&mut self.host.walkthrough_tabs);
        self.host = host;
        self.send_host_changes();
        let development = self.development_without_tests();
        drop(self.spawn_extension_host(start, launch, development, window, cx));
    }
}

impl Workbench {
    /// Counts a host this window starts, whose exit is reported with the returned number, and has a debug session
    /// attach to its inspector port.
    pub fn extension_host_started(&mut self, cx: &mut App) -> u32 {
        self.extension_host_starts += 1;
        super::host::attach_extension_host_session(&self.extension_host_debug, cx);
        self.extension_host_starts
    }

    /// Whether the host of `start` is the window's running one: neither replaced by a restart nor stopped, whose
    /// manager upstream disposed with its listeners.
    pub(crate) fn is_current_host(&self, start: u32) -> bool {
        start == self.extension_host_starts && self.extension_host_stopped != Some(start)
    }

    /// abstractExtensionService.ts `_onExtensionHostCrashOrExit` of the current host: `_onExtensionHostCrashed` of a
    /// local process host and nativeExtensionService.ts `_onExtensionHostExit` both run `_doStopExtensionHosts` first,
    /// which disposes what the host registered; then an extension development window closes, and any other window
    /// starts a host again or asks (`extension_host_crashed`). A host a restart
    /// replaced or `stop_extension_host` stopped does not count: upstream disposed its manager, which then fires no exit.
    /// The CLI extension-test branch of `_onExtensionHostExit` (`exit(code)`) is the session thread's own exit.
    pub fn extension_host_exited(&mut self, start: u32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_current_host(start) {
            return;
        }
        self.stop_extension_host(cx);
        if !self.extension_development {
            return self.extension_host_crashed(window, cx);
        }
        _ = self.execute_command("workbench.action.closeWindow", vec![], window, cx);
    }

    /// nativeExtensionService.ts `_onExtensionHostCrashed` once the crashed host is stopped: a new host starts, until the
    /// third crash within 5 minutes asks first, with the choices of a built product.
    fn extension_host_crashed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.extension_host_crashes.register_crash(cx.background_executor().now()) {
            eprintln!("Automatically restarting the extension host.");
            let status = localize_key(Some("vs/workbench/services/extensions/electron-browser/nativeExtensionService#extensionService.autoRestart"), "The extension host terminated unexpectedly. Restarting...");
            self.show_status(status.into_owned(), Duration::from_secs(5), window, cx);
            return self.start_extension_hosts(window, cx);
        }
        let message = localize_key(Some("vs/workbench/services/extensions/electron-browser/nativeExtensionService#extensionService.crash"), "Extension host terminated unexpectedly 3 times within the last 5 minutes.");
        let choices = [
            localize_key(Some("vs/workbench/services/extensions/electron-browser/nativeExtensionService#startBisect"), "Start Extension Bisect"),
            localize_key(Some("vs/workbench/services/extensions/electron-browser/nativeExtensionService#restart"), "Restart Extension Host"),
            localize_key(Some("vs/workbench/services/extensions/electron-browser/nativeExtensionService#learnMore"), "Learn More"),
        ];
        let reply = self.prompt_notification(Severity::Error, message, &choices.each_ref().map(|choice| choice.as_ref()));
        cx.spawn_in(window, async move |workbench, cx| {
            let Ok(Ok(choice)) = reply.await else { return };
            let _ = workbench.update_in(cx, |workbench, window, cx| match choice.as_u64() {
                Some(0) => drop(workbench.execute_command("extension.bisect.start", Vec::new(), window, cx)),
                Some(1) => {
                    // `startExtensionHosts` stops a host that was started since, without the vetoes of the command.
                    workbench.stop_extension_host(cx);
                    workbench.start_extension_hosts(window, cx);
                }
                Some(2) => cx.open_url("https://aka.ms/vscode-extension-bisect"),
                _ => {}
            });
        })
        .detach();
    }

    /// The extension under development without its tests: a restarted host does not run them again.
    fn development_without_tests(&self) -> Option<ExtensionDevelopment> {
        let development = self.development.clone()?;
        Some(ExtensionDevelopment { tests_path: None, ..development })
    }
}

/// Answers the host requests the session forwards to the workbench, each on the window's thread.
pub fn serve_host_requests(start: u32, mut requests: UnboundedReceiver<HostEvent>, reply_sender: WakingSender<(u32, Result<Value, Value>)>, window: &mut Window, cx: &mut Context<Workbench>) {
    cx.spawn_in(window, async move |workbench, cx| {
        while let Some(event) = requests.next().await {
            let request = match event {
                HostEvent::Request(request) => request,
                HostEvent::CommandActivated(reply, result) => {
                    let _ = reply.send(result);
                    continue;
                }
            };
            let req = request.req;
            // A cancellation answers nothing itself; the request it cancels gets its answer. An observed call
            // was answered by the session.
            let cancel = request.method == "$cancel" || req == exthost::session::OBSERVED_REQ;
            // A stopped host can still have messages in this channel. Its calls must never enter
            // the replacement host's lock queue or outlive the registrations just disposed.
            let Ok(Some(outcome)) = workbench.update_in(cx, |workbench, window, cx| {
                workbench.is_current_host(start).then(|| workbench.handle_host_request(request, window, cx))
            }) else { break };
            let result = match outcome {
                _ if cancel => continue,
                Outcome::Ready(result) => result,
                // Requests from the host may overlap, so a pending answer is awaited off this loop.
                Outcome::Pending(pending) => {
                    let reply_sender = reply_sender.clone();
                    cx.background_executor()
                        .spawn(async move {
                            let _ = reply_sender.send((req, pending.await.unwrap_or(Ok(Value::Null))));
                        })
                        .detach();
                    continue;
                }
            };
            let _ = reply_sender.send((req, result));
        }
    })
    .detach();
}

/// Runs the MainThread* calls the workbench implements (`WorkbenchMainThread`) on the window's thread.
pub fn serve_main_thread_requests(mut requests: UnboundedReceiver<HostRequest>, window: &mut Window, cx: &mut Context<Workbench>) {
    cx.spawn_in(window, async move |workbench, cx| {
        while let Some(request) = requests.next().await {
            let HostRequest { proxy, method, args, reply } = request;
            // A blocking call's answer goes back through `reply`, never by its `req`.
            let request = ForwardedRequest { req: 0, proxy, method, args };
            let result = match workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(request, window, cx)) {
                Ok(Outcome::Ready(result)) => result,
                // A save waits on its dialogs; the session pumps meanwhile (main_thread.rs `ask_while_pumping`).
                Ok(Outcome::Pending(pending)) => pending.await.unwrap_or_else(|_| Err(exthost::main_thread::serialized_error("Canceled"))),
                Err(_) => Err(exthost::main_thread::serialized_error("Canceled")),
            };
            let _ = reply.send(result);
        }
    })
    .detach();
}

#[cfg(test)]
mod tests;


