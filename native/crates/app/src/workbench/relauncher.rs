//! workbench/contrib/relauncher: `SettingsChangeRelauncher` asks to restart when a setting that applies only at
//! startup changes, and `hostService.restart` relaunches the app with its arguments.

use std::time::{Duration, Instant};

use gpui::{App, Context, PromptLevel, Window};
use serde_json::Value;

use super::Workbench;
use super::explorer_actions::confirm;
use super::lifecycle::quit_all_windows;

/// The settings `SettingsChangeRelauncher.update` observes on macOS; the chat and agent host ones are left out with
/// AI (port/notes.md). `window.titleBarStyle` counts only for `native` and `custom`.
const RELAUNCH_SETTINGS: [&str; 7] = [
    "window.titleBarStyle",
    "window.nativeTabs",
    "window.nativeFullScreen",
    "window.clickThroughInactive",
    "security.workspace.trust.enabled",
    "security.restrictUNCAccess",
    "accessibility.verbosity.debug",
];
/// Observed while the product's quality is not `stable`.
const PPE_SETTING: &str = "_extensionsGallery.enablePPE";

/// `ChangeObserver` per setting: the last value seen, `None` before the first.
#[derive(Default)]
pub struct Relauncher {
    seen: Vec<Option<Value>>,
}

impl Relauncher {
    /// `ChangeObserver.handleChange` over every observed value: true when one changed after the first look.
    pub fn handle_change(&mut self, values: Vec<Value>) -> bool {
        if self.seen.is_empty() {
            self.seen = vec![None; values.len()];
        }
        let mut changed = false;
        for (seen, value) in self.seen.iter_mut().zip(values) {
            changed |= seen.as_ref().is_some_and(|seen| *seen != value);
            *seen = Some(value);
        }
        changed
    }
}

impl Workbench {
    /// `update(false)` after a change of the defaults (`ConfigurationTarget.DEFAULT`): the observers take the new
    /// values without asking.
    pub(super) fn observe_relaunch_settings(&mut self) {
        let values = observed_values(|key| self.setting(key));
        self.relauncher.handle_change(values);
    }

    /// Runs on every render, so every settings write path reaches it, as `onDidChangeConfiguration` does upstream.
    pub(super) fn check_relaunch_settings(&mut self, window: &Window, cx: &mut Context<Self>) {
        let values = observed_values(|key| self.setting(key));
        if !self.relauncher.handle_change(values) || !window.is_window_active() {
            return;
        }
        let name = crate::product::name_long();
        let message = crate::nls::localize_key(Some("vs/workbench/contrib/relauncher/browser/relauncher.contribution#relaunchSettingMessage"), "A setting has changed that requires a restart to take effect.").into_owned();
        let detail = crate::nls::localize_args("vs/workbench/contrib/relauncher/browser/relauncher.contribution#relaunchSettingDetail", "Press the restart button to restart {0} and enable the setting.", &[name]);
        cx.spawn_in(window, async move |workbench, cx| {
            if confirm(&workbench, cx, PromptLevel::Info, message, Some(detail), &crate::nls::localize_key(Some("vs/workbench/contrib/relauncher/browser/relauncher.contribution#restart"), "&&Restart")).await {
                let _ = workbench.update_in(cx, |_, window, cx| relaunch(window, cx));
            }
        })
        .detach();
    }
}

/// The values `check_relaunch_settings` compares, in RELAUNCH_SETTINGS order, then `window.controlsStyle` off macOS
/// (relauncher.contribution.ts `!isMacintosh`), then the PPE gallery setting.
fn observed_values(setting: impl Fn(&str) -> Value) -> Vec<Value> {
    let mut values: Vec<Value> = RELAUNCH_SETTINGS
        .iter()
        .map(|key| match (*key, setting(key)) {
            ("window.titleBarStyle", style) if style != "native" && style != "custom" => Value::Null,
            (_, value) => value,
        })
        .collect();
    if !cfg!(target_os = "macos") {
        values.push(setting("window.controlsStyle"));
    }
    if !crate::product::is_stable() {
        values.push(setting(PPE_SETTING));
    }
    values
}

/// The environment variable that names the process a new start waits for: while that one runs, it would take the arguments of
/// the new one and open them itself (launch.rs).
pub const AFTER_EXIT_OF: &str = "KNOXCODER_AFTER_EXIT_OF";

/// lifecycleMainService.ts `relaunch`: the app quits as with Quit, so every window can save or keep its files, and starts again
/// with the same arguments in the same working folder. It stays when a window vetoes.
// Not gpui's `App::restart`: it relaunches with `open`, which loses the working folder of an unbundled binary.
pub(super) fn relaunch(window: &Window, cx: &mut Context<Workbench>) {
    // On macOS any quit installs a downloaded update. Its helper then starts the app, once the new one is in its place.
    if cfg!(target_os = "macos") && super::update::quit_and_install(window, cx) {
        return;
    }
    let at_quit = App::on_app_quit(cx, |_| {
        start_again();
        async {}
    });
    cx.spawn_in(window, async move |_, cx| {
        if quit_all_windows(cx).await {
            at_quit.detach();
        }
    })
    .detach();
}

#[cfg(not(test))]
fn start_again() {
    let started = std::env::current_exe().and_then(|executable| {
        let mut command = std::process::Command::new(executable);
        command.args(std::env::args_os().skip(1)).env(AFTER_EXIT_OF, std::process::id().to_string());
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        command.spawn()
    });
    if let Err(error) = started {
        eprintln!("[relauncher] starting again: {error}");
    }
}

/// A test must not start itself again.
#[cfg(test)]
fn start_again() {
    tests::STARTS.set(tests::STARTS.get() + 1);
}

/// The start of the new process: returns once `pid` has exited, or after a minute, when that one hangs.
pub fn wait_for_exit(pid: &str) {
    let Ok(pid) = pid.parse() else { return };
    let end = Instant::now() + Duration::from_secs(60);
    while knox_util::lock::process_alive(pid) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::Relauncher;
    use serde_json::json;

    thread_local! {
        /// How often the app of this test would have started again.
        pub static STARTS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    #[cfg(unix)]
    #[test]
    fn the_new_process_waits_until_the_old_one_is_gone() {
        let mut old = std::process::Command::new("sleep").arg("0.3").spawn().unwrap();
        let pid = old.id();
        let reaped = std::thread::spawn(move || old.wait().unwrap());
        super::wait_for_exit(&pid.to_string());
        assert!(!knox_util::lock::process_alive(pid));
        reaped.join().unwrap();
        super::wait_for_exit("not a process");
    }

    #[test]
    fn only_a_change_after_the_first_look_asks() {
        let mut relauncher = Relauncher::default();
        assert!(!relauncher.handle_change(vec![json!(false), json!("custom")]));
        assert!(!relauncher.handle_change(vec![json!(false), json!("custom")]));
        assert!(relauncher.handle_change(vec![json!(true), json!("custom")]));
        assert!(!relauncher.handle_change(vec![json!(true), json!("custom")]));
    }

    #[test]
    fn window_controls_style_is_observed_off_macos() {
        let values = super::observed_values(|key| json!(key == "window.controlsStyle"));
        assert_eq!(values.contains(&json!(true)), !cfg!(target_os = "macos"));
    }

    #[test]
    fn a_stable_build_does_not_observe_the_ppe_gallery() {
        for (quality, observed) in [(Some("stable"), false), (Some("insider"), true), (None, true)] {
            let _quality = crate::product::test_quality::set(quality);
            let values = super::observed_values(|key| json!(key == super::PPE_SETTING));
            assert_eq!(values.contains(&json!(true)), observed, "{quality:?}");
        }
    }
}
