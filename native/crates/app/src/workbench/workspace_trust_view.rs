//! workspace.contribution.ts `WorkspaceTrustUXHandler`: the Restricted Mode status entry and banner of an untrusted
//! window, and the Workspaces trust commands.

use std::path::PathBuf;

use exthost::extension_management::Job;
use exthost::main_thread::serialized_error;
use exthost::scan::ScannedExtension;
use futures::channel::oneshot;
use gpui::{Context, Div, ParentElement, Rgba, Stateful, Window};
use serde_json::{Value, json};

use super::Workbench;
use super::banner::BannerItem;
use super::dialog_view::{CustomDialog, DialogButton, DialogResult};
use super::host_requests::uri_parts;
use super::hover::{HoverContent, HoverOptions};
use crate::commands::Outcome;
use crate::main_thread_status_bar::StatusEntry;
use crate::quick_input::path_label;
use crate::uri::Uri;
use crate::workspace_trust::{BANNER_DISMISSED_KEY, STARTUP_PROMPT_SHOWN_KEY, TrustUri};

#[cfg(test)]
mod tests;

pub(super) const MANAGE_TRUST_COMMAND_ID: &str = "workbench.trust.manage";
const CONFIGURE_TRUST_COMMAND_ID: &str = "workbench.trust.configure";
const LIST_UNSUPPORTED_EXTENSIONS_COMMAND_ID: &str = "workbench.extensions.action.listWorkspaceUnsupportedExtensions";
const LEARN_MORE_URL: &str = "https://aka.ms/vscode-workspace-trust";

impl Workbench {
    pub(super) fn register_workspace_trust_commands(&mut self) {
        self.commands.register(CONFIGURE_TRUST_COMMAND_ID, |workbench, _, window, cx| {
            workbench.execute_command("workbench.action.openSettings", vec![json!({ "query": "@tag:workspaceTrust" })], window, cx)
        });
    }

    /// `showModalOnStart`: the startup prompt of an untrusted folder or workspace, per
    /// `security.workspace.trust.startupPrompt`.
    pub(crate) fn show_trust_modal_on_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace() else { return };
        if !self.workspace_trust.enabled || self.workspace_trust.is_trusted() {
            return;
        }
        // "Don't show modal prompt for virtual workspaces by default": virtualWorkspace.ts `isVirtualWorkspace` (every
        // folder virtual; the workspace file is a `file` path here, so a window without folders is not), unless a folder
        // is `http` or `https` (`matchesSomeScheme`, ignoring case).
        let network = workspace.folders.iter().any(|folder| crate::trusted_domains::is_http(folder.uri()));
        if workspace.is_virtual() && !network {
            return;
        }
        let prompt = self.setting("security.workspace.trust.startupPrompt");
        let shown = self.workspace_storage.lock().unwrap().get(STARTUP_PROMPT_SHOWN_KEY) == Some("true");
        if prompt == "never" || (prompt == "once" && shown) {
            return;
        }
        let folder = workspace.file.is_none();
        let label = match &workspace.file {
            None => path_label(workspace.folders[0].fs_path(), None),
            Some(file) => crate::nls::localize_args("vs/workbench/services/label/common/labelService#workspaceNameVerbose", "{0} (Workspace)", &[&path_label(&file.with_extension(""), None)]),
        };
        // No productService.nameShort " Dev" suffix: the port names itself as a release build (port/notes.md Branding).
        let details = vec![
            if folder { crate::nls::localize_args("vs/workbench/contrib/workspace/browser/workspace.contribution#folderStartupTrustDetails", "{0} provides features that may automatically execute files in this folder.", &[crate::product::name_short()]) } else { crate::nls::localize_args("vs/workbench/contrib/workspace/browser/workspace.contribution#workspaceStartupTrustDetails", "{0} provides features that may automatically execute files in this workspace.", &[crate::product::name_short()]) },
            crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#startupTrustRequestLearnMore"), "If you don't trust the authors of these files, we recommend to continue in restricted mode as the files may be malicious. See [our docs](https://aka.ms/vscode-workspace-trust) to learn more.").into(),
            format!("`{label}`"),
        ];
        let checkbox = self.workspace_trust.parent_folder().and_then(|parent| parent.file_name()).map(|name| {
            crate::nls::localize_args(
                "vs/workbench/contrib/workspace/browser/workspace.contribution#checkboxString",
                "Trust the authors of all files in the parent folder '{0}'",
                &[&name.to_string_lossy()],
            )
        });
        let dialog = CustomDialog {
            icon: "shield",
            message: if folder {
                crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#folderTrust"), "Do you trust the authors of the files in this folder?")
            } else {
                crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#workspaceTrust"), "Do you trust the authors of the files in this workspace?")
            }
            .into_owned(),
            detail: None,
            details,
            inputs: Vec::new(),
            checkbox,
            checkbox_checked: false,
            buttons: vec![
                DialogButton {
                    label: crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#trustOption"), "&&Yes, I trust the authors").into(),
                    detail: Some(
                        if folder {
                            crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#trustFolderOptionDescription"), "Trust folder and enable all features")
                        } else {
                            crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#trustWorkspaceOptionDescription"), "Trust workspace and enable all features")
                        }
                        .into_owned(),
                    ),
                },
                DialogButton {
                    label: crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#dontTrustOption"), "&&No, I don't trust the authors").into(),
                    detail: Some(
                        if folder {
                            crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#dontTrustFolderOptionDescription"), "Open folder in restricted mode")
                        } else {
                            crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#dontTrustWorkspaceOptionDescription"), "Open workspace in restricted mode")
                        }
                        .into_owned(),
                    ),
                },
            ],
            cancel: None,
        };
        self.workspace_trust.startup_prompt_open = true;
        let answer = self.show_custom_dialog(dialog, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Ok(DialogResult { button, checkbox_checked, .. }) = answer.await else { return };
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                workbench.workspace_trust.startup_prompt_open = false;
                workbench.workspace_storage.lock().unwrap().set(STARTUP_PROMPT_SHOWN_KEY, "true".into());
                match (button, checkbox_checked) {
                    (0, true) => workbench.set_parent_folder_trust(window, cx),
                    (0, false) => workbench.complete_workspace_trust_request(window, cx),
                    _ => workbench.resolve_workspace_trust_requests(Value::Null),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// mainThreadWorkspace.ts `$requestWorkspaceTrust`: WorkspaceTrustRequestHandler's modal dialog. Callers
    /// arriving while a request is open share its answer.
    pub(crate) fn request_workspace_trust(&mut self, options: &Value, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        if self.workspace_trust.is_trusted() {
            return Outcome::Ready(Ok(json!(true)));
        }
        let (sender, receiver) = oneshot::channel();
        self.workspace_trust.requests.push(sender);
        if self.workspace_trust.requests.len() > 1 || self.workspace_trust.startup_prompt_open {
            return Outcome::Pending(receiver);
        }
        let workspace_language = self.workspace().is_none_or(|workspace| workspace.file.is_some());
        let (message, trust_label) = match workspace_language {
            true => (
                crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#workspaceTrust"), "Do you trust the authors of the files in this workspace?"),
                crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#grantWorkspaceTrustButton"), "&&Trust Workspace & Continue"),
            ),
            false => (
                crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#folderTrust"), "Do you trust the authors of the files in this folder?"),
                crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#grantFolderTrustButton"), "&&Trust Folder & Continue"),
            ),
        };
        let details = options["message"].as_str().map_or_else(
            || {
                crate::nls::localize_key(
                    Some("vs/workbench/contrib/workspace/browser/workspace.contribution#immediateTrustRequestMessage"),
                    "A feature you are trying to use may be a security risk if you do not trust the source of the files or folders you currently have open.",
                )
                .into_owned()
            },
            str::to_owned,
        );
        let dialog = CustomDialog {
            icon: "shield",
            message: message.into(),
            detail: None,
            details: vec![
                details,
                crate::nls::localize_key(
                    Some("vs/workbench/contrib/workspace/browser/workspace.contribution#immediateTrustRequestLearnMore"),
                    "If you don't trust the authors of these files, we do not recommend continuing as the files may be malicious. See [our docs](https://aka.ms/vscode-workspace-trust) to learn more.",
                )
                .into(),
            ],
            inputs: Vec::new(),
            checkbox: None,
            checkbox_checked: false,
            buttons: vec![
                DialogButton { label: trust_label.into(), detail: None },
                DialogButton { label: crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#manageWorkspaceTrustButton"), "&&Manage").into(), detail: None },
                DialogButton { label: crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#cancelWorkspaceTrustButton"), "Cancel").into(), detail: None },
            ],
            cancel: Some(2),
        };
        let answer = self.show_custom_dialog(dialog, cx);
        cx.spawn_in(window, async move |workbench, cx| {
            let Ok(DialogResult { button, .. }) = answer.await else { return };
            let _ = workbench.update_in(cx, |workbench, window, cx| match button {
                0 => workbench.complete_workspace_trust_request(window, cx),
                1 => {
                    workbench.resolve_workspace_trust_requests(Value::Null);
                    workbench.execute_command(MANAGE_TRUST_COMMAND_ID, Vec::new(), window, cx);
                }
                _ => workbench.resolve_workspace_trust_requests(Value::Null),
            });
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// mainThreadWorkspace.ts `$isResourceTrusted`: `getUriTrustInfo` of the revived URI, any scheme.
    pub(crate) fn is_resource_trusted(&self, uri: &Value) -> Outcome {
        if !self.workspace_trust.enabled {
            return Outcome::Ready(Ok(json!(true)));
        }
        // `URI.revive`: a `file` URI's authority is part of its `fsPath` (`//host/..`).
        let revived = uri_parts(uri).and_then(|_| Uri::from_json(uri).map_err(|error| serialized_error(&error)));
        Outcome::Ready(revived.map(|uri| json!(self.workspace_trust.is_uri_trusted(&TrustUri::of(&uri)))))
    }

    /// `completeWorkspaceTrustRequest(true)`; a refused trust cancels the request (`undefined`) and shows the error.
    fn complete_workspace_trust_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let empty_window_trusted = self.setting("security.workspace.trust.emptyWindow") == true;
        let changed = self.workspace_trust.set_workspace_trust(true, &mut self.workspace_storage.lock().unwrap(), empty_window_trusted);
        match changed {
            Ok(changed) => {
                self.resolve_workspace_trust_requests(json!(true));
                if changed {
                    self.workspace_trust_changed(window, cx);
                }
            }
            Err(error) => {
                self.resolve_workspace_trust_requests(Value::Null);
                self.notify_error(crate::nls::localize_key(Some("vs/workbench/services/workspaces/common/workspaceTrust#unresolvedWorkspaceTrustSource"), error));
            }
        }
    }

    fn set_parent_folder_trust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let empty_window_trusted = self.setting("security.workspace.trust.emptyWindow") == true;
        let changed = self.workspace_trust.set_parent_folder_trust(true, &mut self.workspace_storage.lock().unwrap(), empty_window_trusted);
        self.resolve_workspace_trust_requests(json!(self.workspace_trust.is_trusted()));
        if changed {
            self.workspace_trust_changed(window, cx);
        }
    }

    /// `setWorkspaceTrust` from the Workspace Trust editor's Trust and Don't Trust buttons.
    pub(super) fn set_workspace_trust(&mut self, trusted: bool, window: &mut Window, cx: &mut Context<Self>) {
        let empty_window_trusted = self.setting("security.workspace.trust.emptyWindow") == true;
        let changed = self.workspace_trust.set_workspace_trust(trusted, &mut self.workspace_storage.lock().unwrap(), empty_window_trusted);
        match changed {
            Ok(true) => self.workspace_trust_changed(window, cx),
            Ok(false) => {}
            Err(error) => self.notify_error(crate::nls::localize_key(Some("vs/workbench/services/workspaces/common/workspaceTrust#unresolvedWorkspaceTrustSource"), error)),
        }
    }

    /// `setUrisTrust` from the Workspace Trust editor's trusted folders table.
    pub(super) fn set_trusted_folders(&mut self, paths: &[PathBuf], trusted: bool, window: &mut Window, cx: &mut Context<Self>) {
        let empty_window_trusted = self.setting("security.workspace.trust.emptyWindow") == true;
        let uris: Vec<TrustUri> = paths.iter().cloned().map(TrustUri::File).collect();
        if self.workspace_trust.set_uris_trust(&uris, trusted, &mut self.workspace_storage.lock().unwrap(), empty_window_trusted) == Ok(true) {
            self.workspace_trust_changed(window, cx);
        }
        cx.notify();
    }

    fn resolve_workspace_trust_requests(&mut self, answer: Value) {
        for request in self.workspace_trust.requests.drain(..) {
            let _ = request.send(Ok(answer.clone()));
        }
    }

    /// extensionEnablementWorkspaceTrustTransitionParticipant.ts, then `onDidChangeTrust`: granting trust notifies the
    /// host (`$onDidGrantWorkspaceTrust`) before starting the extensions it enables (`$deltaExtensions`) so
    /// `workspace.isTrusted` is already `true` when their `activate()` runs; losing it restarts the host without them.
    fn workspace_trust_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let trusted = self.workspace_trust.is_trusted();
        let before = self.model_creation_options();
        let change = self.settings.lock().unwrap().update_workspace_trust(trusted);
        if trusted {
            // Before the extensions trust enables: this configuration lacks their defaults, so sent after the delta it
            // would replace the one the host sends with them, and `git` would read `git.enabled` as unset.
            self.configuration_changed(&change, before, cx);
            // Before `$deltaExtensions` activates newly-enabled extensions (e.g. `vscode.git`), so `workspace.isTrusted`
            // is already `true` when their `activate()` runs.
            self.host.send("ExtHostWorkspace", "$onDidGrantWorkspaceTrust", Vec::new());
            let running: Vec<String> = self.extensions.iter().map(|extension| extension.id.to_lowercase()).collect();
            let to_add: Vec<ScannedExtension> = self.extensions_to_run().into_iter().filter(|extension| !running.contains(&extension.id.to_lowercase())).collect();
            if !to_add.is_empty() {
                let added = self.run_extension_jobs(vec![Job::Delta(to_add, Vec::new())], None, cx, |error| error);
                cx.spawn_in(window, async move |workbench, cx| {
                    if let Outcome::Pending(added) = added {
                        let _ = added.await;
                    }
                    let _ = workbench.update_in(cx, |workbench, window, cx| workbench.open_trusted_knox(window, cx));
                })
                .detach();
            }
        } else if self.knox_is_on() && self.knox_has_started() {
            // Nothing of Knox may go on in the folder, and it ends with the window. Extensions lose it now.
            self.take_knox_from_extensions(cx);
            drop(self.execute_command("workbench.action.reloadWindow", Vec::new(), window, cx));
        } else {
            self.stop_rscode_components();
            self.restart_extension_host(
                &crate::nls::localize_key(
                    Some("vs/workbench/contrib/extensions/browser/extensionEnablementWorkspaceTrustTransitionParticipant#restartExtensionHost.reason"),
                    "Changing workspace trust",
                ),
                window,
                cx,
            );
            self.configuration_changed(&change, before, cx);
        }
        self.schedule_unsupported_settings_markers(cx);
        cx.notify();
    }

    /// `WorkbenchState`'s word in the Restricted Mode texts: window, folder or workspace.
    pub(super) fn trust_target(&self) -> &'static str {
        match self.workspace() {
            None => "window",
            Some(workspace) if workspace.file.is_some() => "workspace",
            Some(_) => "folder",
        }
    }

    /// `getRestrictedModeStatusbarEntry`, added at `status.host` with priority Infinity: the first left item, as the
    /// remote indicator is removed.
    pub(super) fn restricted_mode_status_item(&self, foreground: Rgba, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        if self.workspace_trust.is_trusted() {
            return None;
        }
        let target = self.trust_target();
        let entry = StatusEntry {
            entry_id: "status.workspaceTrust".into(),
            extension_id: None,
            id: "status.workspaceTrust".into(),
            name: crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#status.WorkspaceTrust"), "Workspace Trust").into(),
            text: format!("$(shield) {}", crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#untrusted"), "Restricted Mode")),
            tooltip: None,
            command: Some(json!(MANAGE_TRUST_COMMAND_ID)),
            color: None,
            background_color: None,
            kind: Some("prominent"),
            align_left: true,
            priority: f64::INFINITY,
            secondary: 0,
            show_progress: false,
        };
        let links: [&str; 2] = [&format!("command:{LIST_UNSUPPORTED_EXTENSIONS_COMMAND_ID}"), &format!("command:{MANAGE_TRUST_COMMAND_ID}")];
        let tooltip = match target {
            "window" => crate::nls::localize_args(
                "vs/workbench/contrib/workspace/browser/workspace.contribution#status.tooltipUntrustedWindow2",
                "Running in Restricted Mode\n\nSome [features are disabled]({0}) because this [window is not trusted]({1}).",
                &links,
            ),
            "folder" => crate::nls::localize_args(
                "vs/workbench/contrib/workspace/browser/workspace.contribution#status.tooltipUntrustedFolder2",
                "Running in Restricted Mode\n\nSome [features are disabled]({0}) because this [folder is not trusted]({1}).",
                &links,
            ),
            _ => crate::nls::localize_args(
                "vs/workbench/contrib/workspace/browser/workspace.contribution#status.tooltipUntrustedWorkspace2",
                "Running in Restricted Mode\n\nSome [features are disabled]({0}) because this [workspace is not trusted]({1}).",
                &links,
            ),
        };
        // Drawn first on the left: `first-visible-item`.
        let item = self.extension_status_item(&entry, true, foreground, cx);
        Some(item.child(self.hover_target("status.workspaceTrust", HoverContent::Markdown(json!({ "value": tooltip, "isTrusted": true, "supportThemeIcons": true })), HoverOptions::status_bar())))
    }

    /// `getBannerItem`: while the window is untrusted, unless `security.workspace.trust.banner` hides it or it was
    /// closed with `untilDismissed`.
    pub(super) fn restricted_mode_banner(&self) -> Option<BannerItem> {
        if self.workspace_trust.is_trusted() || self.workspace_trust.startup_prompt_open {
            return None;
        }
        let setting = self.setting("security.workspace.trust.banner");
        let dismissed = self.workspace_storage.lock().unwrap().get(BANNER_DISMISSED_KEY) == Some("true");
        if setting == "never" || (setting == "untilDismissed" && dismissed) {
            return None;
        }
        Some(BannerItem {
            id: "workbench.banner.restrictedMode",
            icon: "shield",
            message: match self.trust_target() {
                "window" => crate::nls::localize_key(
                    Some("vs/workbench/contrib/workspace/browser/workspace.contribution#restrictedModeBannerMessageWindow"),
                    "Restricted Mode is intended for safe code browsing. Trust this window to enable all features.",
                ),
                "folder" => crate::nls::localize_key(
                    Some("vs/workbench/contrib/workspace/browser/workspace.contribution#restrictedModeBannerMessageFolder"),
                    "Restricted Mode is intended for safe code browsing. Trust this folder to enable all features.",
                ),
                _ => crate::nls::localize_key(
                    Some("vs/workbench/contrib/workspace/browser/workspace.contribution#restrictedModeBannerMessageWorkspace"),
                    "Restricted Mode is intended for safe code browsing. Trust this workspace to enable all features.",
                ),
            }
            .into_owned(),
            actions: vec![
                (crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#restrictedModeBannerManage"), "Manage"), "command:workbench.trust.manage"),
                (crate::nls::localize_key(Some("vs/workbench/contrib/workspace/browser/workspace.contribution#restrictedModeBannerLearnMore"), "Learn More"), LEARN_MORE_URL),
            ],
            on_close: Some(Workbench::close_restricted_mode_banner),
            priority: 0,
        })
    }

    /// The banner's `onClose`: dismissed for this workspace in Restricted Mode.
    fn close_restricted_mode_banner(&mut self, cx: &mut Context<Self>) {
        self.workspace_storage.lock().unwrap().set(BANNER_DISMISSED_KEY, "true".into());
        cx.notify();
    }
}
