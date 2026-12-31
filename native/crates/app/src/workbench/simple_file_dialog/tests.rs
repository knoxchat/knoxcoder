use std::path::Path;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::{Settings, Target};

use serde_json::json;

use super::*;
use crate::quick_input::Entry;

fn workbench<'a>(dir: &Path, cx: &'a mut gpui::TestAppContext) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (sender, _messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx)
    });
    workbench.update(cx, |workbench, _| {
        drop(workbench.settings.lock().unwrap().update_value("files.simpleDialog.enable", Some(&json!(true)), Target::User, None, &[]).unwrap());
    });
    (workbench, cx)
}

fn shown(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> (String, Option<String>, Vec<String>) {
    workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().expect("the simple file dialog");
        let labels = input.items().iter().filter_map(|entry| match entry {
            Entry::Item(item) => Some(item.label.clone()),
            _ => None,
        });
        (input.input_box.value.clone(), input.title.clone(), labels.collect())
    })
}

fn type_text(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext, text: &str) {
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.with_current_quick_input(window, cx, |input| input.edit_input(|input_box| input_box.insert(None, text)));
    });
    cx.run_until_parked();
}

fn accept(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("workbench.action.acceptSelectedQuickOpenItem", vec![], window, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn the_simple_dialog_lists_a_folder_and_picks_a_typed_file(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("code-gpui-simple-dialog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "").unwrap();
    std::fs::write(dir.join(".hidden"), "").unwrap();
    std::fs::write(dir.join("sub/f.txt"), "").unwrap();
    // simpleFileDialog.ts `pathFromUri` shows the drive letter uppercase.
    let folder = crate::quick_input::normalize_drive_letter(&dir.to_string_lossy());
    let separator = std::path::MAIN_SEPARATOR;
    let settings = std::env::temp_dir().join(format!("code-gpui-simple-dialog-settings-{}", std::process::id()));
    let (workbench, cx) = workbench(&settings, cx);

    let dialog = FileDialog { files: true, default_path: Some(dir.clone()), ..FileDialog::default() };
    let picked = workbench.update(cx, |workbench, cx| workbench.show_open_dialog(dialog, cx));
    cx.run_until_parked();
    assert_eq!(shown(&workbench, cx), (format!("{folder}{separator}"), None, vec!["..".into(), "sub".into(), ".hidden".into(), "a.txt".into()]));
    type_text(&workbench, cx, "sub/");
    assert_eq!(shown(&workbench, cx).2, ["..", "f.txt"], "typing a folder with a slash lists it");
    type_text(&workbench, cx, "f.t");
    accept(&workbench, cx);
    assert_eq!(futures::executor::block_on(picked), Ok(vec![dir.join("sub/f.txt")]));
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()));

    let dialog = FileDialog { title: Some("Save As".into()), default_path: Some(dir.join("a.txt")), ..FileDialog::default() };
    let saved = workbench.update(cx, |workbench, cx| workbench.show_save_dialog(dialog, cx));
    cx.run_until_parked();
    assert_eq!(shown(&workbench, cx).0, format!("{folder}{separator}a.txt"));
    accept(&workbench, cx);
    assert_eq!(shown(&workbench, cx).1.as_deref(), Some("a.txt already exists. Are you sure you want to overwrite it?"));
    accept(&workbench, cx);
    assert_eq!(futures::executor::block_on(saved), Ok(Some(dir.join("a.txt"))));
    std::fs::remove_dir_all(dir).unwrap();
    let _ = std::fs::remove_dir_all(settings);
}

/// Save As did nothing at all without an xdg-desktop-portal backend, where VS Code shows a GTK dialog.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_portal_that_cannot_save_leaves_it_to_the_simple_dialog(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("code-gpui-simple-dialog-portal-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (workbench, cx) = workbench(&dir.join("settings"), cx);
    let ask = |answer: anyhow::Result<Vec<PathBuf>>, cx: &mut gpui::VisualTestContext| {
        let (portal, asked) = oneshot::channel();
        portal.send(answer).unwrap();
        let dialog = FileDialog { default_path: Some(dir.join("new.txt")), ..FileDialog::default() };
        let picked = workbench.update(cx, |_, cx| Workbench::portal_or_simple(asked, |workbench, cx| workbench.simple_file_dialog(dialog, true, cx), cx));
        cx.run_until_parked();
        picked
    };
    let saved = ask(Err(anyhow::anyhow!("no portal")), cx);
    assert!(shown(&workbench, cx).0.ends_with("new.txt"));
    accept(&workbench, cx);
    assert_eq!(futures::executor::block_on(saved), Ok(vec![dir.join("new.txt")]));
    // A cancel stays one.
    let cancelled = ask(Ok(Vec::new()), cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()));
    assert_eq!(futures::executor::block_on(cancelled), Ok(Vec::new()));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Knox suggests only a name for a bundle of checkpoints. It was put into the root of the disk.
#[gpui::test]
fn a_name_alone_is_saved_in_the_default_folder(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("code-gpui-simple-dialog-name-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (workbench, cx) = workbench(&dir.join("settings"), cx);
    workbench.update(cx, |workbench, _| {
        drop(workbench.settings.lock().unwrap().update_value("files.dialog.defaultPath", Some(&json!(dir)), Target::User, None, &[]).unwrap());
    });
    let ask = |default_path: Option<PathBuf>, cx: &mut gpui::VisualTestContext| {
        let _saved = workbench.update(cx, |workbench, cx| workbench.show_save_dialog(FileDialog { default_path, ..FileDialog::default() }, cx));
        cx.run_until_parked();
        shown(&workbench, cx).0
    };
    let folder = crate::quick_input::normalize_drive_letter(&dir.to_string_lossy());
    let separator = std::path::MAIN_SEPARATOR;
    assert_eq!(ask(Some("bundle.json".into()), cx), format!("{folder}{separator}bundle.json"));
    assert_eq!(ask(Some(dir.join("other.json")), cx), format!("{folder}{separator}other.json"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// simpleFileDialog.test.ts: typing in the create-folder prompt continues in the file picker, at the same caret.
#[gpui::test]
fn simple_file_dialog_keeps_edits_typed_at_the_create_folder_prompt(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("code-gpui-simple-dialog-create-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (workbench, cx) = workbench(&dir.join("settings"), cx);
    let dialog = FileDialog { folders: true, default_path: Some(dir.clone()), ..FileDialog::default() };
    let picked = workbench.update(cx, |workbench, cx| workbench.show_open_dialog(dialog, cx));
    cx.run_until_parked();
    type_text(&workbench, cx, "missing");
    accept(&workbench, cx);
    let (value, title, selection) = workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().expect("the create folder prompt");
        (input.input_box.value.clone(), input.title.clone(), input.input_box.selected_range())
    });
    assert_eq!(title.as_deref(), Some("The folder missing does not exist. Would you like to create it?"));
    assert!(value.ends_with("missing"), "{value}");
    assert_eq!(selection, value.chars().count()..value.chars().count());
    let at = value.chars().count() - "missing".chars().count();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.with_current_quick_input(window, cx, |input| {
            input.input_box.select(at, at);
            input.edit_input(|input_box| input_box.insert(None, "X"));
        });
    });
    cx.run_until_parked();
    let (value, selection, title) = workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().expect("the file picker");
        (input.input_box.value.clone(), input.input_box.selected_range(), input.title.clone())
    });
    assert_eq!(title, None, "the prompt is gone");
    assert!(value.ends_with("Xmissing"), "{value}");
    assert_eq!(selection, at + 1..at + 1);
    drop(picked);
    std::fs::remove_dir_all(dir).unwrap();
}

/// simpleFileDialog.test.ts "folder pickers stay single-select so folder rows navigate".
#[gpui::test]
#[cfg_attr(windows, ignore = "the simple dialog has no drive paths or `\\` separator yet (port/ledger.md M24)")]
fn the_simple_dialog_folder_picker_stays_single_select_so_folder_rows_navigate(cx: &mut gpui::TestAppContext) {
    let dir = std::env::temp_dir().join(format!("code-gpui-simple-dialog-folders-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("child")).unwrap();
    std::fs::create_dir_all(dir.join("another")).unwrap();
    let (workbench, cx) = workbench(&dir.join("settings"), cx);

    let dialog = FileDialog { folders: true, multiple: true, default_path: Some(dir.clone()), ..FileDialog::default() };
    let picked = workbench.update(cx, |workbench, cx| workbench.show_open_dialog(dialog, cx));
    cx.run_until_parked();
    let child = workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().unwrap();
        assert!(!input.can_select_many);
        input.items().iter().find_map(|entry| match entry {
            Entry::Item(item) if item.label == "child" => Some(item.handle),
            _ => None,
        })
        .unwrap()
    });
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.with_current_quick_input(window, cx, |input| input.set_active_items(&[child])));
    accept(&workbench, cx);
    assert_eq!(shown(&workbench, cx).0, format!("{}/child/", dir.to_string_lossy()));
    drop(picked);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn paths_split_and_join_as_posix_uris() {
    assert_eq!(dirname("/a/b/"), "/a");
    assert_eq!(basename("/a/b/"), "b");
    assert_eq!(extname("/a/.hidden"), "");
    assert_eq!(join_path("/a/b/", "../c"), "/a/c");
    assert_eq!(relative_path("/a/b", "/a/c/d"), "../c/d");
    assert_eq!(basename_with_trailing_slash("/a/b/"), format!("b{}", std::path::MAIN_SEPARATOR));
    assert!(is_equal_or_parent_ignore_case("/A/b", "/a"));
    assert_eq!(root("/a/b"), "/");
}

/// On Windows a drive's root is its own parent, and the input shows `pathFromUri`: the drive letter upper case, `\`.
#[cfg(windows)]
#[test]
fn windows_paths_stop_at_the_drive_and_show_backslashes() {
    assert_eq!((dirname("/c:/a"), dirname("/c:/"), root("/c:/a/b")), ("/c:/".to_owned(), "/c:/".to_owned(), "/c:/".to_owned()));
    assert_eq!(join_path("/c:/a/", ".."), "/c:/");
    assert_eq!(remote_uri_from(r"C:\Users\a"), "/C:/Users/a");
    assert_eq!((path_from("/c:/Users/a", true), path_from("/C:/", false)), (r"C:\Users\a\".to_owned(), r"C:\".to_owned()));
    assert_eq!(fs_path("/c:/Users/a/"), std::path::PathBuf::from(r"C:\Users\a\"));
}

/// simpleFileDialog.ts `tryUpdateItems` and `tildaReplace` (rscode#1238): `~` typed into a cleared path lists the
/// home folder.
#[gpui::test]
fn a_tilde_typed_into_the_cleared_path_lists_the_home_folder(cx: &mut gpui::TestAppContext) {
    // Re-run just this test without `HOME`; never change the test runner's shared environment.
    if std::env::var_os("HOME").is_some() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "workbench::simple_file_dialog::tests::a_tilde_typed_into_the_cleared_path_lists_the_home_folder"])
            .env_remove("HOME")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        return;
    }
    let dir = std::env::temp_dir().join(format!("code-gpui-simple-dialog-tilde-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let settings = std::env::temp_dir().join(format!("code-gpui-simple-dialog-tilde-settings-{}", std::process::id()));
    let (workbench, cx) = workbench(&settings, cx);
    let dialog = FileDialog { folders: true, default_path: Some(dir.clone()), ..FileDialog::default() };
    drop(workbench.update(cx, |workbench, cx| workbench.show_open_dialog(dialog, cx)));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.with_current_quick_input(window, cx, |input| input.edit_input(|input_box| {
            input_box.select_all();
            input_box.insert(None, "");
        }));
    });
    cx.run_until_parked();
    type_text(&workbench, cx, "~");
    let home = std::env::home_dir().unwrap();
    let home = crate::quick_input::normalize_drive_letter(&home.to_string_lossy());
    assert_eq!(shown(&workbench, cx).0, format!("{}{}", home.trim_end_matches(std::path::MAIN_SEPARATOR), std::path::MAIN_SEPARATOR));
    std::fs::remove_dir_all(dir).unwrap();
}
