//! workbench/contrib/update (update.ts `UpdateContribution` and `ProductContribution`, update.contribution.ts) over
//! the app's update service (`crate::update`): the update commands, the Manage menu's update items (menus.rs, group
//! `7_update`) and badge, &crate::nls::localize_key(Some("vs/workbench/contrib/update/browser/update#noUpdatesAvailable"), "There are currently no updates available.") after an explicit check, and the release
//! notes after an update. The title bar's entry is update_title_bar.rs, the window in the middle update_modal.rs.

use gpui::{Context, PromptLevel, Window};

use super::Workbench;
use super::activity::Badge;
use super::lifecycle::quit_all_windows;
use crate::commands::Outcome;
use crate::notifications::Severity;
use crate::update::State;

impl Workbench {
    pub fn register_update_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let service = crate::update::service(cx);
        self.update_state = service.read(cx).state().clone();
        self.update_title_bar_state_changed(window, cx);
        cx.subscribe_in(&service, window, |workbench, _, state, window, cx| workbench.update_state_changed(state, window, cx)).detach();
        self.start_unattended_restart(window, cx);
        self.register_update_modal_commands();
        // An update that already waits: the new window shows it when it is the one in front.
        cx.spawn_in(window, async move |workbench, cx| {
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                if window.is_window_active() {
                    workbench.update_modal_state_changed(window, cx);
                }
            });
        })
        .detach();
        for id in ["update.check", "update.checkForUpdate"] {
            self.commands.register(id, |_, _, _, cx| {
                crate::update::service(cx).update(cx, |service, cx| service.check_for_updates(true, cx));
                Outcome::done()
            });
        }
        self.commands.register("update.downloadNow", |_, _, _, cx| {
            crate::update::service(cx).update(cx, |service, cx| service.download_update(true, cx));
            Outcome::done()
        });
        // The disabled menu items' commands, and applyUpdate, which does nothing on macOS.
        for id in ["update.checking", "update.downloading", "update.install", "update.installUpdate"] {
            self.commands.register(id, |_, _, _, _| Outcome::done());
        }
        // update.ts: a stable build only; the menu item is menus.rs'.
        if crate::product::is_stable() {
            self.commands.register("update.showUpdateReleaseNotes", |workbench, _, window, cx| {
                let State::Ready { update, .. } = &workbench.update_state else { return Outcome::done() };
                let version = update.product_version.clone();
                if version.is_empty() {
                    return Outcome::done();
                }
                // `showReleaseNotes`: the notes editor, else the release notes in the browser, as ShowCurrentReleaseNotesAction.
                workbench.execute_command("update.showCurrentReleaseNotes", vec![version.into()], window, cx)
            });
        }
        for id in ["update.restart", "update.restartToUpdate"] {
            self.commands.register(id, |_, _, window, cx| {
                quit_and_install(window, cx);
                Outcome::done()
            });
        }
    }

    /// Hands `update.mode` and `update.releaseChannel` to the service on every render, as `onDidChangeConfiguration`
    /// reconfigures upstream's; the service ignores an unchanged mode.
    pub(super) fn sync_update_settings(&mut self, cx: &mut Context<Self>) {
        let mode = self.setting("update.mode");
        let channel = self.setting("update.releaseChannel");
        let service = crate::update::service(cx);
        service.update(cx, |service, cx| service.reconfigure(mode.as_str().unwrap_or("default"), channel.as_str().unwrap_or("latest"), cx));
    }

    /// `onUpdateStateChange`, then the title bar entry's `onStateChange`.
    pub(super) fn update_state_changed(&mut self, state: &State, window: &mut Window, cx: &mut Context<Self>) {
        self.update_state = state.clone();
        // Shown by the window that had the focus last, when the update window does not say it (update_modal.rs).
        if let State::Idle { error: None, not_available: true } = state
            && !self.update_modal_handles_idle_result()
            && window.is_window_active()
        {
            drop(crate::dialog::show_message_box(
                window,
                crate::dialog::InTests::Refuse,
                PromptLevel::Info,
                &crate::nls::localize_key(Some("vs/workbench/contrib/update/browser/update#noUpdatesAvailable"), "There are currently no updates available."),
                None,
                &[&crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#okButton"), "&&OK")],
                None,
                cx,
            ));
        }
        self.update_title_bar_state_changed(window, cx);
        self.update_modal_state_changed(window, cx);
        cx.notify();
    }

    /// `updateBadge` on the Manage item: 1 while an update waits, a progress badge while checking or downloading;
    /// its description joins the item's hover title. `UpdateGlobalActivityBadgeVisibleContext`: none while the title
    /// bar entry shows beside the activity bar on top (macOS menus are native, so the menu bar counts as visible).
    pub(super) fn update_badge(&self) -> Option<(Badge, String)> {
        if self.update_title_bar_entry_visible() && self.setting("workbench.activityBar.location") == "top" {
            return None;
        }
        let name = crate::product::get("nameShort").as_str().unwrap_or("KnoxCoder");
        match &self.update_state {
            State::AvailableForDownload { .. } | State::Downloaded { .. } | State::Ready { .. } => {
                Some((Badge::Number(1), crate::nls::localize_args("vs/workbench/contrib/update/browser/update#updateIsReady", "New {0} update available.", &[name])))
            }
            State::CheckingForUpdates { .. } => {
                Some((Badge::Progress, crate::nls::localize_args("vs/workbench/contrib/update/browser/update#checkingForUpdates", "Checking for {0} updates...", &[name])))
            }
            State::Downloading { .. } => Some((Badge::Progress, crate::nls::localize_args("vs/workbench/contrib/update/browser/update#downloading", "Downloading {0} update...", &[name]))),
            _ => None,
        }
    }

    /// `ProductContribution`: after an update to a new major or minor version, with `update.showReleaseNotes` on,
    /// `update.showPostInstallInfo` off and no `--skip-release-notes`, the release notes editor; notes that cannot be
    /// shown become a prompt that opens product.json `releaseNotesUrl`.
    pub(crate) fn show_release_notes_after_update(&mut self, skip: bool, window: &mut Window, cx: &mut Context<Self>) {
        let current = crate::product::display_version();
        let url = crate::product::get("releaseNotesUrl").as_str().filter(|_| !skip);
        self.offer_release_notes(&current, url, window, cx);
    }

    fn offer_release_notes(&mut self, current: &str, url: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        const KEY: &str = "releaseNotes/lastVersion";
        let last = self.application_storage.lock().unwrap().get(KEY).map(str::to_owned);
        self.application_storage.lock().unwrap().set(KEY, current.to_owned());
        let (Some(last), Some(url)) = (last, url) else { return };
        let wanted = self.setting("update.showReleaseNotes") == true && self.setting("update.showPostInstallInfo") != true;
        if !wanted || !is_major_minor_update(&last, &current) {
            return;
        }
        let shown = self.show_release_notes(url, current.to_owned(), window, cx);
        let (current, url) = (current.to_owned(), url.to_owned());
        cx.spawn(async move |workbench, cx| {
            if shown.await.is_ok() {
                return;
            }
            let Ok(reply) = workbench.update(cx, |workbench, cx| {
                let message = crate::nls::localize_args(
                    "vs/workbench/contrib/update/browser/update#read the release notes",
                    "Welcome to {0} v{1}! Would you like to read the Release Notes?",
                    &[crate::product::name_long(), &current],
                );
                let reply = workbench.prompt_notification(Severity::Info, message, &[&crate::nls::localize_key(Some("vs/workbench/contrib/update/browser/update#releaseNotes"), "Release Notes")]);
                cx.notify();
                reply
            }) else {
                return;
            };
            if let Ok(Ok(choice)) = reply.await
                && choice == 0
            {
                let _ = cx.update(|cx| cx.open_url(&url));
            }
        })
        .detach();
    }
}

/// `quitAndInstall`: Restarting, then every window's shutdown; a veto puts Ready back. The helper starts when the
/// app quits (`UpdateService::install_on_quit`). False when no update is ready.
pub(super) fn quit_and_install(window: &Window, cx: &mut Context<Workbench>) -> bool {
    let service = crate::update::service(cx);
    if !service.update(cx, |service, cx| service.begin_restart(cx)) {
        return false;
    }
    cx.spawn_in(window, async move |_, cx| {
        if !quit_all_windows(cx).await {
            let _ = service.update(cx, |service, cx| service.cancel_restart(cx));
        }
    })
    .detach();
    true
}

/// update.ts `isMajorMinorUpdate` over updateUtils.ts `tryParseVersion` (`major.minor.patch` at the start).
pub(super) fn is_major_minor_update(before: &str, after: &str) -> bool {
    let parse = |version: &str| -> Option<(u64, u64)> {
        let mut parts = version.split(['.', '-']);
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        parts.next()?.parse::<u64>().ok()?;
        Some((major, minor))
    };
    let (Some(before), Some(after)) = (parse(before), parse(after)) else { return false };
    before.0 < after.0 || before.1 < after.1
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    pub(crate) fn workbench(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut VisualTestContext) {
        let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-update-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(dir.join("User")).unwrap();
        let settings = Arc::new(Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
        let host = crate::host_sync::HostSync::new(std::sync::mpsc::channel().0);
        let shared_storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
        cx.update(|cx| cx.set_global(crate::AppState { args: vec!["rscode".into()], runtime: exthost::Runtime::Bun, user_data: dir.clone(), app_root: app_root.clone(), builtins: Vec::new(), user_extensions_folder: dir.join("extensions"), shared_storage }));
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, host, cx));
        cx.run_until_parked();
        (workbench, cx)
    }

    #[gpui::test]
    fn release_notes_are_offered_once_after_a_minor_update(cx: &mut TestAppContext) {
        let (workbench, cx) = workbench(cx);
        // Nothing listens on port 9: the notes cannot be fetched, so the prompt stands in for the editor.
        let url = Some("http://127.0.0.1:9/releases");
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.offer_release_notes("1.147.0", url, window, cx);
            assert!(workbench.notifications.model.items.is_empty(), "the first start only stores its version");
            workbench.offer_release_notes("1.148.0", url, window, cx);
            workbench.offer_release_notes("1.148.0", url, window, cx);
        });
        cx.run_until_parked();
        workbench.update_in(cx, |workbench, window, cx| {
            let messages: Vec<&str> = workbench.notifications.model.items.iter().map(|item| item.message.raw.as_str()).collect();
            assert_eq!(messages, [format!("Welcome to {} v1.148.0! Would you like to read the Release Notes?", crate::product::name_long())]);
            workbench.offer_release_notes("1.148.1", url, window, cx);
        });
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| assert_eq!(workbench.notifications.model.items.len(), 1, "a patch update shows nothing"));
    }

    #[test]
    fn release_notes_follow_a_major_or_minor_update_only() {
        assert!(is_major_minor_update("1.147.0", "1.148.0"));
        assert!(is_major_minor_update("1.147.3", "2.0.0"));
        assert!(!is_major_minor_update("1.147.0", "1.147.1"));
        assert!(!is_major_minor_update("1.148.0.1", "1.148.0.2-insider"));
        assert!(is_major_minor_update("1.148.0.9", "1.149.0.1"));
        assert!(!is_major_minor_update("1.147.0", "1.147.0"));
        assert!(!is_major_minor_update("", "1.148.0"));
        // isMajorMinorUpdate compares each part on its own, as upstream does.
        assert!(is_major_minor_update("2.5.0", "1.6.0"));
    }
}
