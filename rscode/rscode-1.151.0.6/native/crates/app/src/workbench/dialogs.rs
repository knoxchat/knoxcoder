//! workbench/services/dialogs and the dialog handler contribution (dialog.contribution.ts): `window.dialogStyle`
//! picks the native message box or the custom dialog, and `workbench.action.showAboutDialog` with
//! `createNativeAboutDialogDetails`.

use futures::channel::oneshot;
use gpui::{Context, PromptLevel, Window};

use super::Workbench;
use super::dialog_view::{CustomDialog, DialogButton};
use crate::commands::Outcome;
use crate::dialog;

impl Workbench {
    pub(super) fn register_dialog_commands(&mut self) {
        self.commands.register("workbench.action.showAboutDialog", |workbench, _, window, cx| {
            workbench.show_about_dialog(window, cx);
            Outcome::done()
        });
    }

    /// `useCustomDialog`: `window.dialogStyle` is `custom`.
    pub(crate) fn uses_custom_dialogs(&self) -> bool {
        self.setting("window.dialogStyle") == "custom"
    }

    /// The browser dialog handler's `prompt` for a message box: the severity's codicon, the message, the detail, the
    /// buttons with the last as cancel when there is more than one.
    pub(crate) fn show_custom_message_box(&mut self, level: PromptLevel, message: String, detail: Option<String>, buttons: Vec<String>, checkbox: Option<(String, bool)>, cx: &mut Context<Self>) -> oneshot::Receiver<(usize, bool)> {
        let icon = match level {
            PromptLevel::Info => "info",
            PromptLevel::Warning => "warning",
            PromptLevel::Critical => "error",
        };
        let cancel = buttons.len().checked_sub(1);
        let buttons = buttons.into_iter().map(|label| DialogButton { label, detail: None }).collect();
        let answer = self.show_custom_dialog(CustomDialog { icon, message, detail, details: Vec::new(), inputs: Vec::new(), checkbox_checked: checkbox.as_ref().is_some_and(|(_, checked)| *checked), checkbox: checkbox.map(|(label, _)| label), buttons, cancel }, cx);
        let (sender, receiver) = oneshot::channel();
        cx.background_executor()
            .spawn(async move {
                if let Ok(result) = answer.await {
                    let _ = sender.send((result.button, result.checkbox_checked));
                }
            })
            .detach();
        receiver
    }

    /// `dialogService.about`: the product name and its details with Copy and OK; Copy puts the details on the clipboard.
    fn show_about_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let details = about_details(&os_properties());
        let answer = dialog::show_message_box(
            window,
            crate::dialog::InTests::Refuse,
            PromptLevel::Info,
            crate::product::name_long(),
            Some(&format!("\n{details}")),
            &[
                &crate::nls::localize_key(Some("vs/workbench/electron-browser/parts/dialogs/dialogHandler#copy"), "&&Copy"),
                &crate::nls::localize_key(Some("vs/workbench/electron-browser/parts/dialogs/dialogHandler#okButton"), "OK"),
            ],
            None,
            cx,
        );
        cx.spawn(async move |_, cx| {
            if let Ok((0, _)) = answer.await {
                let _ = cx.update(|cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(details)));
            }
        })
        .detach();
    }
}

/// `IOSProperties` as Node's `os` gives them: type, arch and release.
#[cfg(windows)]
fn os_properties() -> (String, String, String) {
    let machine = crate::diagnostics::machine();
    (machine.os_type, machine.arch, machine.release)
}

/// `IOSProperties` as Node's `os` gives them: type, arch and release (nativeHostMainService.ts `getOSProperties`).
#[cfg(unix)]
fn os_properties() -> (String, String, String) {
    // SAFETY: uname only writes into the struct it is given, here a zeroed one that outlives the call.
    let name = unsafe {
        let mut name: libc::utsname = std::mem::zeroed();
        libc::uname(&mut name);
        name
    };
    unix_os_properties(&name.sysname, &name.release)
}

/// Node's `os.type()` and `os.release()` are uname's `sysname` and `release` as they are (`Darwin`, `Linux`,
/// `FreeBSD`); `os.arch()` is the arch Node was built for.
#[cfg(unix)]
fn unix_os_properties(sysname: &[libc::c_char], release: &[libc::c_char]) -> (String, String, String) {
    let field = |chars: &[libc::c_char]| {
        let bytes: Vec<u8> = chars.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        other => other,
    };
    (field(sysname), arch.into(), field(release))
}

/// `createNativeAboutDialogDetails`: the version, commit, date and OS.
// Product decision: no Electron, ElectronBuildId, Chromium, Node.js or V8 lines (the port has no Electron) and no
// @github/copilot lines (AI removed).
fn about_details((os_type, arch, release): &(String, String, String)) -> String {
    let product = |key: &str| crate::product::get(key).as_str().filter(|value| !value.is_empty()).map(str::to_owned);
    let version = crate::product::display_version();
    let version = match product("darwinUniversalAssetId") {
        Some(_) => format!("{version} (Universal)"),
        None => version,
    };
    let commit = product("commit").unwrap_or_else(|| "Unknown".into());
    let date = product("date").unwrap_or_else(|| "Unknown".into());
    // createNativeAboutDialogDetails includes Electron and Copilot runtime rows. Omit those rows
    // after formatting, even when a pack reorders them. OS and product metadata cannot contain NUL.
    let os = format!("{os_type} {arch} {release}");
    let unused = "\0";
    let details = crate::nls::localize_args(
        "vs/platform/dialogs/electron-browser/dialog#aboutDetail",
        "Version: {0}\nCommit: {1}\nDate: {2}\nElectron: {3}\nElectronBuildId: {4}\nChromium: {5}\nNode.js: {6}\nV8: {7}\n@github/copilot: {8}\n@microsoft/copilot-sdk: {9}\nOS: {10}",
        &[&version, &commit, &date, unused, unused, unused, unused, unused, unused, unused, &os],
    );
    details.lines().filter(|line| !line.contains(unused)).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn about_details_name_version_commit_date_and_os() {
        crate::product::load(std::path::Path::new(env!("VSCODE_SRC")), false);
        let details = about_details(&("Test OS".into(), "test-arch".into(), "1.0".into()));
        let lines: Vec<&str> = details.lines().collect();
        let release = crate::product::get("release").as_u64().unwrap();
        let version = format!("1.151.0.{release}");
        assert_eq!(lines[0], format!("Version: {version}"));
        assert_eq!(&lines[1..], ["Commit: Unknown", "Date: Unknown", "OS: Test OS test-arch 1.0"]);
        let _pack = crate::nls::test_pack::set(serde_json::json!({
            "vs/platform/dialogs/electron-browser/dialog": { "aboutDetail": "System: {10}\nElectron: {3}\nWersja: {0}" }
        }));
        let localized = about_details(&("Test OS".into(), "test-arch".into(), "1.0".into()));
        assert_eq!(localized, format!("System: Test OS test-arch 1.0\nWersja: {version}"));
    }

    #[cfg(unix)]
    #[test]
    fn about_dialog_os_is_uname_sysname_and_release() {
        let chars = |text: &str| text.bytes().chain([0]).map(|b| b as libc::c_char).collect::<Vec<_>>();
        let (os_type, _, release) = unix_os_properties(&chars("Linux"), &chars("7.3.8-300.fc45.x86_64"));
        assert_eq!((os_type.as_str(), release.as_str()), ("Linux", "7.3.8-300.fc45.x86_64"));
        let expected = if cfg!(target_os = "macos") { "Darwin" } else if cfg!(target_os = "linux") { "Linux" } else { return };
        assert_eq!(os_properties().0, expected);
    }

    #[gpui::test]
    fn extension_tests_confirm_confirmations_and_refuse_prompts(cx: &mut gpui::TestAppContext) {
        let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
        let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
        let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
        let dir = std::env::temp_dir().join(format!("code-gpui-skip-dialogs-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("User")).unwrap();
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
        let host = crate::host_sync::HostSync::new(std::sync::mpsc::channel().0);
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, host, cx));
        let modal = workbench.update_in(cx, |workbench, window, cx| {
            workbench.skip_dialogs = true;
            workbench.quick_access.history.push("workbench.action.showCommands");
            drop(workbench.execute_command("workbench.action.clearCommandHistory", Vec::new(), window, cx));
            let args = [serde_json::json!(1), serde_json::json!("Sure?"), serde_json::json!({ "modal": true }), serde_json::json!([{ "title": "Yes", "handle": 0 }])];
            workbench.show_extension_message(&args, window, cx)
        });
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| assert_eq!(workbench.quick_access.history.peek("workbench.action.showCommands"), None, "a confirmation is confirmed"));
        let crate::commands::Outcome::Pending(mut reply) = modal else { panic!("a modal message waits for its dialog") };
        let error = reply.try_recv().unwrap().expect("answered").expect_err("a prompt is refused");
        assert_eq!(error["message"], "DialogService: refused to show dialog in tests. Contents: Sure?");
    }
}
