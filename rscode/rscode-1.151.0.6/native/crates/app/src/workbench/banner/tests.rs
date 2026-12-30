use std::path::Path;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::TestAppContext;

use super::*;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;

fn workbench_on<'a>(workspace: config::workspace::Workspace, dir: &Path, cx: &'a mut TestAppContext) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    cx.add_window_view(|_, cx| Workbench::new(theme, app_root, Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx))
}

fn item(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> Option<(&'static str, String)> {
    workbench.read_with(cx, |workbench, _| workbench.banner_item().map(|item| (item.id, item.message)))
}

/// window.ts: a folder inside the packaged app's installation folder shows the warning; the close button hides it.
#[gpui::test]
fn a_folder_in_the_installation_folder_shows_the_warning_until_closed(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("rscode-banner-{}", std::process::id()));
    let folder = dir.join("RSCode.app/folder");
    std::fs::create_dir_all(&folder).unwrap();
    let (workbench, cx) = workbench_on(config::workspace::Workspace::folder(folder), &dir, cx);
    assert_eq!(item(&workbench, cx), None, "run from the checkout the app is not installed");
    workbench.update(cx, |workbench, _| workbench.app_root = dir.join("RSCode.app").join(crate::product::BUNDLED_APP));
    let install = crate::quick_input::path_label(&dir.join("RSCode.app"), None);
    let message = format!("Files you store within the installation folder ('{install}') may be OVERWRITTEN or DELETED IRREVERSIBLY without warning at update time.");
    assert_eq!(item(&workbench, cx), Some(("appRootWarning.banner", message)));
    workbench.update(cx, |workbench, _| workbench.extension_development = true);
    assert_eq!(item(&workbench, cx), None, "not while developing an extension");
    workbench.update(cx, |workbench, _| workbench.extension_development = false);
    workbench.update_in(cx, |workbench, window, cx| {
        _ = workbench.execute_command("workbench.action.focusBanner", vec![], window, cx);
        _ = workbench.execute_command("workbench.banner.focusPreviousAction", vec![], window, cx);
        assert_eq!(workbench.banner.focused_action, Some(0), "no links: the close button");
        assert!(workbench.banner.focus.is_focused(window));
    });
    cx.run_until_parked();
    // hoverService.ts `_showAndFocusHoverForActiveElement`: the close button's managed hover, focused; Escape returns.
    let hover = |cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, _| (workbench.hovers.shown_text().map(str::to_owned), workbench.workbench_hover_focus.is_focused(window), workbench.banner.focus.is_focused(window)))
    };
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.showHover", vec![], window, cx)));
    assert_eq!(hover(cx), (Some("Close Banner".to_owned()), true, false));
    cx.simulate_keystrokes("escape");
    assert_eq!(hover(cx), (None, false, true));
    workbench.update(cx, |workbench, cx| workbench.close_banner("appRootWarning.banner", None, cx));
    assert_eq!(item(&workbench, cx), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// window.ts compares `folder.uri` with the installation folder's `file` URI (`extUri.isEqualOrParent`): a folder of
/// another scheme at a path inside it shows no warning.
#[gpui::test]
fn a_folder_of_another_scheme_in_the_installation_folder_shows_no_warning(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("rscode-banner-vfs-{}", std::process::id()));
    let folder = dir.join("RSCode.app/folder");
    std::fs::create_dir_all(&folder).unwrap();
    let folders = vec![config::workspace::WorkspaceFolder::new(crate::vfs(&folder), "folder".into())];
    let (workbench, cx) = workbench_on(config::workspace::Workspace { file: None, folders, transient: false }, &dir, cx);
    workbench.update(cx, |workbench, _| workbench.app_root = dir.join("RSCode.app").join(crate::product::BUNDLED_APP));
    assert_eq!(item(&workbench, cx), None);
    std::fs::remove_dir_all(&dir).unwrap();
}
