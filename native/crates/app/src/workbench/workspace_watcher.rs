//! workspaceWatcher.ts `onDidWatchError`: a watcher of the window (every one but the extensions and policy ones)
//! hitting the OS watch limit (inotify's ENOSPC, notify's `MaxFilesWatch`) prompts with the instructions to raise it;
//! another error of a watcher's backend (EUNKNOWN) offers a reload.

use std::sync::Arc;

use files::watcher::{OnError, WatchError, is_recursive_watch_limit, is_unexpected, is_watch_limit};
use futures::StreamExt;
use futures::channel::mpsc;
use gpui::Context;
use serde_json::json;

use super::Workbench;
use super::notifications_view::NEVER_SHOW_AGAIN_COMMAND;
use super::opener::{OpenOptions, Target};
use crate::commands::Outcome;
use crate::nls::localize_key;
use crate::notifications::{Action, Notification, Priority, Run, Severity};

/// The `neverShowAgain` id, in workspace storage (`NeverShowAgainScope.WORKSPACE`).
const IGNORE_ENOSPC_KEY: &str = "ignoreEnospcError";
const INSTRUCTIONS_URL: &str = "https://go.microsoft.com/fwlink/?linkid=867693";
const INSTRUCTIONS_COMMAND: &str = "_workbench.files.watcher.enospcInstructions";
/// `hostService.reload()`.
const RELOAD_WINDOW: &str = "workbench.action.reloadWindow";

/// The `reason` of workspaceWatcher.ts `onDidWatchError` that prompts.
enum Reason {
    Enospc { recursive: bool },
    Eunknown,
}

/// fileService.ts `onDidWatchError` of the window: every watcher reports here from any thread; the workbench hears it
/// on a later main-thread turn, after main.rs `restore_workspace_state`.
pub(super) fn watch_errors(cx: &mut Context<Workbench>) -> OnError {
    let (sender, mut receiver) = mpsc::unbounded::<Reason>();
    cx.spawn(async move |workbench, cx| {
        // parcelWatcher.ts `enospcErrorLogged`: a recursive watch's limit once per window, a flat one's each time.
        let mut limit_reported = false;
        while let Some(reason) = receiver.next().await {
            if matches!(reason, Reason::Enospc { recursive: true }) && std::mem::replace(&mut limit_reported, true) {
                continue;
            }
            let Ok(()) = workbench.update(cx, |workbench, cx| match reason {
                Reason::Enospc { .. } => workbench.on_watch_limit(cx),
                Reason::Eunknown => workbench.on_unexpected_watch_error(cx),
            }) else {
                return;
            };
        }
    })
    .detach();
    Arc::new(move |error: &WatchError| {
        if is_watch_limit(error) {
            drop(sender.unbounded_send(Reason::Enospc { recursive: is_recursive_watch_limit(error) }));
        } else if is_unexpected(error) {
            drop(sender.unbounded_send(Reason::Eunknown));
        }
        // Any other error is only logged: by the watcher for those it meets later, by the caller for those `watch`
        // returns.
    })
}

impl Workbench {
    pub(super) fn register_workspace_watcher_commands(&mut self) {
        // `openerService.open(URI.parse(...))`: the trusted domains prompt applies; without `allowContributedOpeners`
        // no contributed opener does.
        self.commands.register(INSTRUCTIONS_COMMAND, |workbench, _, window, cx| {
            drop(workbench.open_link(Target::Text(INSTRUCTIONS_URL.into()), OpenOptions::default(), window, cx));
            Outcome::done()
        });
    }

    /// `onDidWatchError` with ENOSPC: the watch limit prompts unless Don't Show Again was picked in this workspace.
    fn on_watch_limit(&mut self, cx: &mut Context<Self>) {
        if self.workspace_storage.lock().unwrap().get(IGNORE_ENOSPC_KEY) == Some("true") {
            return;
        }
        let message = localize_key(Some("vs/workbench/contrib/files/browser/workspaceWatcher#enospcError"), "Unable to watch for file changes. Please follow the instructions link to resolve this issue.");
        let mut notification = Notification::new(Severity::Warning, message);
        notification.sticky = true;
        let instructions = localize_key(Some("vs/workbench/contrib/files/browser/workspaceWatcher#learnMore"), "Instructions").into_owned();
        notification.primary = vec![Action { id: INSTRUCTIONS_COMMAND.into(), label: instructions, run: Run::Command(INSTRUCTIONS_COMMAND.into(), Vec::new()) }];
        // `neverShowAgain: { isSecondary: true }`: a secondary action, not a button.
        let never_show_again = localize_key(Some("vs/workbench/services/notification/common/notificationService#neverShowAgain"), "Don't Show Again").into_owned();
        notification.secondary = vec![Action { id: NEVER_SHOW_AGAIN_COMMAND.into(), label: never_show_again, run: Run::Command(NEVER_SHOW_AGAIN_COMMAND.into(), vec![json!(IGNORE_ENOSPC_KEY), json!("workspace")]) }];
        self.notify(notification);
        cx.notify();
    }

    /// `onDidWatchError` with EUNKNOWN: a sticky, silent warning that offers a reload.
    fn on_unexpected_watch_error(&mut self, cx: &mut Context<Self>) {
        let message = localize_key(Some("vs/workbench/contrib/files/browser/workspaceWatcher#eshutdownError"), "File changes watcher stopped unexpectedly. A reload of the window may enable the watcher again unless the workspace cannot be watched for file changes.");
        let mut notification = Notification::new(Severity::Warning, message);
        notification.sticky = true;
        // `NotificationPriority.SILENT`: it is unknown how often this fires.
        notification.priority = Priority::Silent;
        let reload = localize_key(Some("vs/workbench/contrib/files/browser/workspaceWatcher#reload"), "Reload").into_owned();
        notification.primary = vec![Action { id: RELOAD_WINDOW.into(), label: reload, run: Run::Command(RELOAD_WINDOW.into(), Vec::new()) }];
        self.notify(notification);
        cx.notify();
    }
}

#[cfg(test)]
mod tests;
