use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui::{TestAppContext, size};

use super::*;

fn open<'a>(cx: &'a mut TestAppContext, name: &str) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext, std::path::PathBuf) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-standalone-picker-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "text\n").unwrap();
    let settings = Arc::new(Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.open_file(file.clone(), true, window, cx);
        workbench
    });
    cx.simulate_resize(size(gpui::px(1600.), gpui::px(900.)));
    (workbench, cx, dir)
}

fn show_or_focus(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("editor.action.showOrFocusStandaloneColorPicker", Vec::new(), window, cx));
    cx.run_until_parked();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
}

/// `standaloneColorPickerVisible`, `standaloneColorPickerFocused` and `editorTextFocus`.
fn keys(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> [bool; 3] {
    workbench.update_in(cx, |workbench, window, _| {
        let context = workbench.key_context(window);
        ["standaloneColorPickerVisible", "standaloneColorPickerFocused", "editorTextFocus"].map(|key| context[key] == true)
    })
}

/// standaloneColorPickerWidget.ts: a second Show or Focus focuses the widget's body, so typing does not reach the
/// text; Hide the Color Picker (Escape) hides it and `hide` focuses the editor.
#[gpui::test]
fn showing_the_picker_again_focuses_it(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, "again");
    show_or_focus(&workbench, cx);
    assert_eq!(keys(&workbench, cx), [true, false, true], "the first run leaves the focus in the text");
    show_or_focus(&workbench, cx);
    assert_eq!(keys(&workbench, cx), [true, true, false]);
    cx.simulate_input("x");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines[0].clone()), "text");
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("editor.action.hideColorPicker", Vec::new(), window, cx));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(keys(&workbench, cx), [false, false, true]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// `focusTracker.onDidBlur`: the focus going back to the text hides the widget.
#[gpui::test]
fn the_focus_leaving_the_picker_hides_it(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, "blur");
    show_or_focus(&workbench, cx);
    show_or_focus(&workbench, cx);
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert_eq!(keys(&workbench, cx), [false, false, true]);
    std::fs::remove_dir_all(dir).unwrap();
}
