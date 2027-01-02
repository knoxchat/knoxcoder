use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::uri::Uri;

#[test]
fn confirm_before_close_asks_always_or_for_keyboard_only() {
    assert!(asks_before_close(&json!("always"), false));
    assert!(asks_before_close(&json!("keyboardOnly"), true));
    assert!(!asks_before_close(&json!("keyboardOnly"), false));
    assert!(!asks_before_close(&json!("never"), true));
}

/// A folder with `a.txt` (holding "a") open and `settings_json` as its folder and user settings (`files.hotExit`
/// is an application setting).
fn open<'a>(cx: &'a mut TestAppContext, settings_json: &str) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext, PathBuf) {
    open_on(cx, settings_json, config::workspace::Workspace::folder)
}

/// `open` with the window's workspace made from the folder's path.
fn open_on<'a>(cx: &'a mut TestAppContext, settings_json: &str, workspace: fn(PathBuf) -> config::workspace::Workspace) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext, PathBuf) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    static OPENED: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("code-gpui-lifecycle-{}-{}", std::process::id(), OPENED.fetch_add(1, Ordering::Relaxed)));
    // The `fsPath` of the stored URI: Windows reads the drive letter back in lower case (windows_state.rs `scratch`).
    // Elsewhere the path stays as it is: `fsPath` would also drop the leading `/` of a `TMPDIR` such as `/C:/tmp`.
    #[cfg(windows)]
    let dir = PathBuf::from(Uri::file(&dir.to_string_lossy()).fs_path());
    std::fs::create_dir_all(dir.join(".vscode")).unwrap();
    std::fs::write(dir.join(".vscode/settings.json"), settings_json).unwrap();
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), settings_json).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    let workspace = workspace(dir.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        workbench
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("type", vec![json!({ "text": "x" })], window, cx));
    cx.run_until_parked();
    (workbench, cx, dir)
}

/// Runs a quit shutdown; true when nothing vetoed.
fn quit(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> bool {
    let shut_down = Rc::new(Cell::new(false));
    let done = shut_down.clone();
    workbench.update_in(cx, |workbench, window, cx| workbench.shutdown(ShutdownReason::Quit, window, cx, move |_, _, _| done.set(true)));
    cx.run_until_parked();
    shut_down.get()
}

fn a_is_dirty(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, dir: &Path) -> bool {
    workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &dir.join("a.txt")).unwrap().is_dirty())
}

/// workingCopyBackupTracker.test.ts 'onWillShutdown - auto save is ON'.
#[gpui::test]
fn auto_save_saves_before_the_shutdown(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, r#"{ "files.autoSave": "onFocusChange", "files.hotExit": "off" }"#);
    assert!(a_is_dirty(&workbench, cx, &dir));
    assert!(quit(&workbench, cx));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "xa");
    assert!(!a_is_dirty(&workbench, cx, &dir));
}

/// workingCopyBackupTracker.test.ts 'onWillShutdown - no veto if user does not want to save': without dialogs
/// (extension tests) `showSaveConfirm` answers Don't Save, which reverts.
#[gpui::test]
fn dont_save_reverts_and_shuts_down(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, r#"{ "files.hotExit": "off" }"#);
    workbench.update(cx, |workbench, _| workbench.skip_dialogs = true);
    assert!(quit(&workbench, cx));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a");
    assert!(!a_is_dirty(&workbench, cx, &dir));
}

/// rscode#131: the quit runs in the window that asked for it, whose state is still saved as the last active one.
#[gpui::test]
fn quitting_the_only_window_saves_it_as_the_last_active_window(cx: &mut TestAppContext) {
    let dir = quit_the_only_window(open(cx, r#"{ "files.hotExit": "off" }"#));
    let (last_active, _) = windows_state::load(&dir);
    assert_eq!(last_active.unwrap().folder, Some(Uri::file(&dir.to_string_lossy())));
}

#[gpui::test]
fn closing_the_last_window_saves_it_before_quitting_from_the_dock(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, r#"{ "files.hotExit": "off", "window.restoreWindows": "one" }"#);
    use_app_state(&dir, cx);
    let old = WindowState { folder: Some(Uri::file(&dir.join(".vscode").to_string_lossy())), ..Default::default() };
    windows_state::save(&dir, Some(&old), &[], None);

    workbench.update_in(cx, |workbench, window, cx| {
        workbench.skip_dialogs = true;
        workbench.close_window(window, cx);
    });
    cx.run_until_parked();

    assert!(cx.windows().is_empty());
    let restored = crate::last_session_windows(&dir, false, false);
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].folder, Some(Uri::file(&dir.to_string_lossy())));
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn native_quit_saves_the_last_open_window(cx: &mut TestAppContext) {
    let (_, window, dir) = open(cx, r#"{ "window.restoreWindows": "one" }"#);
    use_app_state(&dir, window);
    window.update(|_, cx| watch_macos_quit(cx));

    cx.quit();

    let restored = crate::last_session_windows(&dir, false, false);
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].folder, Some(Uri::file(&dir.to_string_lossy())));
    let _ = std::fs::remove_dir_all(&dir);
}

/// windowsStateHandler.ts `toWindowState`: a window on a folder of another scheme is saved with its `folderUri`.
#[gpui::test]
fn quitting_a_window_of_another_scheme_saves_its_uri(cx: &mut TestAppContext) {
    let dir = quit_the_only_window(open_on(cx, r#"{ "files.hotExit": "off" }"#, |path| config::workspace::Workspace::open_uri(crate::vfs(&path))));
    let (last_active, _) = windows_state::load(&dir);
    assert_eq!(last_active.unwrap().folder, Some(crate::vfs(&dir)));
}

/// windowImpl.ts `reload` opens `config.workspace` once the vetoes are done: a workspace file that auto save writes
/// on the way out reloads with the folders it was saved with.
#[gpui::test]
fn reloading_reads_the_workspace_file_its_shutdown_saved(cx: &mut TestAppContext) {
    fn workspace_file(dir: PathBuf) -> config::workspace::Workspace {
        for folder in ["p", "q"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        std::fs::write(dir.join("a.txt"), r#"{ "folders": [{ "path": "p" }] }"#).unwrap();
        config::workspace::Workspace::from_file(dir.join("a.txt"))
    }
    let (workbench, cx, dir) = open_on(cx, r#"{ "files.autoSave": "onFocusChange", "files.hotExit": "off" }"#, workspace_file);
    workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("editor.action.selectAll", vec![], window, cx));
        drop(workbench.execute_command("type", vec![json!({ "text": r#"{ "folders": [{ "path": "q" }] }"# })], window, cx));
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.reloadWindow", vec![], window, cx)));
    cx.run_until_parked();
    // The window loaded a new workbench in place of this one: read it from the app's windows.
    let handles: Vec<_> = cx.cx.update(|cx| cx.windows().into_iter().filter_map(|handle| handle.downcast::<Workbench>()).collect());
    let folders: Vec<Vec<PathBuf>> = cx.cx.update(|cx| handles.iter().map(|handle| handle.read(cx).unwrap().workspace().unwrap().folders.iter().map(|folder| folder.fs_path().to_path_buf()).collect()).collect());
    assert_eq!(folders, [vec![dir.join("q")]]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Quits the app from the window `open` made, its user data the window's folder; that folder.
fn quit_the_only_window((workbench, cx, dir): (gpui::Entity<Workbench>, &mut VisualTestContext, PathBuf)) -> PathBuf {
    workbench.update(cx, |workbench, _| workbench.skip_dialogs = true);
    use_app_state(&dir, cx);
    workbench.update_in(cx, |_, window, cx| cx.spawn_in(window, async move |_, cx| _ = quit_all_windows(cx).await).detach());
    cx.run_until_parked();
    dir
}

/// lifecycleMainService.ts `relaunch`: a restart asks for unsaved files as Quit does, and starts nothing when it is called off.
#[gpui::test]
fn a_restart_starts_the_app_again_unless_a_window_vetoes(cx: &mut TestAppContext) {
    use crate::workbench::relauncher::{relaunch, tests::STARTS};
    let (workbench, cx, dir) = open(cx, r#"{ "files.hotExit": "off", "window.dialogStyle": "custom" }"#);
    use_app_state(&dir, cx);
    let restart = |answer: usize, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |_, window, cx| relaunch(window, cx));
        cx.run_until_parked();
        workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(answer, cx));
        cx.run_until_parked();
    };
    restart(2, cx); // Cancel
    assert!(!cx.did_quit() && a_is_dirty(&workbench, cx, &dir));
    restart(0, cx); // Save
    assert!(cx.did_quit());
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "xa");
    assert!(windows_state::load(&dir).0.is_some(), "the next start opens the window again");
    assert_eq!(STARTS.get(), 0, "not before this process is done");
    cx.quit();
    assert_eq!(STARTS.get(), 1, "the restart that was called off does not count");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The app state the windows state saving reads, with `dir` as the user data folder.
fn use_app_state(dir: &Path, cx: &mut VisualTestContext) {
    std::fs::create_dir_all(dir.join("User/globalStorage")).unwrap();
    let shared_storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    let app_state = crate::AppState { args: Vec::new(), runtime: exthost::Runtime::Bun, user_data: dir.to_path_buf(), app_root: dir.to_path_buf(), builtins: Vec::new(), user_extensions_folder: dir.join("extensions"), shared_storage };
    cx.update(|_, cx| cx.set_global(app_state));
}

/// rscode#453: on Windows and Linux closing the last window quits the app, so the window's state is saved on that
/// path too (lifecycle.rs `close_window`) and the next start reopens its folder, as windowsMainService.ts
/// `getWindowsToOpen` does with `window.restoreWindows` `all`.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn closing_the_last_window_saves_it_as_the_last_active_window(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, r#"{ "files.hotExit": "off" }"#);
    workbench.update(cx, |workbench, _| workbench.skip_dialogs = true);
    use_app_state(&dir, cx);
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("workbench.action.closeWindow", vec![], window, cx));
    cx.run_until_parked();
    let (last_active, opened) = windows_state::load(&dir);
    assert_eq!(last_active.unwrap().folder, Some(Uri::file(&dir.to_string_lossy())), "the closed window is the last active one");
    assert!(opened.is_empty(), "one window is stored as the last active one only");
    // What `restore-windows` then makes of that state is windows_state.rs's own test (`to_restore`).
}

/// Leaves dirty `a.txt` in its group and opens `b.txt` in a new active group.
fn open_b_in_another_group(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, dir: &Path) {
    std::fs::write(dir.join("b.txt"), "b").unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(dir.join("b.txt"), true, window, cx);
        _ = workbench.execute_command("workbench.action.moveEditorToNextGroup", vec![], window, cx);
    });
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.has_several_groups()));
    assert!(a_is_dirty(workbench, cx, dir));
}

/// The shutdown auto saves a dirty file whose only editor is in a group other than the active one.
#[gpui::test]
fn auto_save_saves_a_file_in_another_group_before_the_shutdown(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, r#"{ "files.autoSave": "onWindowChange", "files.hotExit": "off" }"#);
    open_b_in_another_group(&workbench, cx, &dir);
    assert!(quit(&workbench, cx));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "xa");
    assert!(!a_is_dirty(&workbench, cx, &dir));
}

/// Don't Save reverts a dirty file whose only editor is in a group other than the active one.
#[gpui::test]
fn dont_save_reverts_a_file_in_another_group(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, r#"{ "files.hotExit": "off" }"#);
    workbench.update(cx, |workbench, _| workbench.skip_dialogs = true);
    open_b_in_another_group(&workbench, cx, &dir);
    assert!(quit(&workbench, cx));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a");
    assert!(!a_is_dirty(&workbench, cx, &dir));
}

/// fileCommands.ts `saveAll`: `editorService.saveAll` saves the dirty editors of every group.
#[gpui::test]
fn save_all_saves_a_file_in_another_group(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, "{}");
    open_b_in_another_group(&workbench, cx, &dir);
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("workbench.action.files.saveAll", vec![], window, cx));
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "xa");
    assert!(!a_is_dirty(&workbench, cx, &dir));
}

/// mainThreadEditors.ts `_workbench.revertAllDirty` reverts `workingCopyService.dirtyWorkingCopies`, whatever their group.
#[gpui::test]
fn revert_all_dirty_reverts_a_file_in_another_group(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, "{}");
    open_b_in_another_group(&workbench, cx, &dir);
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("_workbench.revertAllDirty", vec![], window, cx));
    cx.run_until_parked();
    assert!(!a_is_dirty(&workbench, cx, &dir));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a");
}

/// window.ts `updateDocumentEdited` follows `workingCopyService.hasDirty`, whatever the dirty file's group.
#[gpui::test]
fn the_window_is_edited_while_a_file_in_another_group_is_dirty(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = open(cx, "{}");
    open_b_in_another_group(&workbench, cx, &dir);
    let edited = workbench.update_in(cx, |workbench, window, _| {
        workbench.sync_window_title(window);
        workbench.lifecycle.document_edited
    });
    assert!(edited);
}

fn pending_close(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut VisualTestContext, PathBuf) {
    let (workbench, cx, dir) = open(cx, r#"{ "window.dialogStyle": "custom" }"#);
    std::fs::write(dir.join("b.txt"), "b").unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.skip_dialogs = false;
        drop(workbench.close_editors(vec![0], window, cx));
    });
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.dialogs.len()), 1);
    (workbench, cx, dir)
}

#[gpui::test]
fn answering_a_close_prompt_after_the_tab_is_gone_leaves_its_replacement_open(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = pending_close(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.editors.close(0);
        workbench.open_file(dir.join("b.txt"), true, window, cx);
        workbench.close_custom_dialog(1, cx); // Don't Save for a.txt
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.editors.len(), 1);
        assert_eq!(workbench.editors.editors[0].document().name(), "b.txt");
    });
}

#[gpui::test]
fn save_on_close_follows_a_tab_moved_while_the_prompt_is_open(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = pending_close(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.open_file(dir.join("b.txt"), true, window, cx);
        workbench.editors.move_editor(0, 1);
        workbench.close_custom_dialog(0, cx); // Save a.txt at its new index
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "xa");
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.editors.len(), 1);
        assert_eq!(workbench.editors.editors[0].document().name(), "b.txt");
    });
}

#[gpui::test]
fn localized_dialogs_keep_button_indices_and_user_text(cx: &mut TestAppContext) {
    use crate::workbench::opener::{OpenOptions, Target};

    let (workbench, cx, dir) = open(cx, r#"{ "window.dialogStyle": "custom" }"#);
    workbench.update(cx, |workbench, _| workbench.skip_dialogs = false);
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/url/browser/trustedDomainsValidator": {
            "openExternalLinkAt": "Czy {0} ma otworzyć stronę?", "open": "&&Otwórz", "copy": "&&Kopiuj", "configureTrustedDomains": "Zaufane domeny"
        },
        "vs/platform/dialogs/common/dialogs": {"cancelButton": "Anuluj"},
        "vs/workbench/services/dialogs/browser/abstractFileDialogService": {
            "saveChangesMessage": "Zapisać zmiany w {0}?", "save": "&&Zapisz", "dontSave": "Nie zapisuj"
        }
    }));
    let url = "https://example.com/a%20b?q={0}&n={1}#test";
    let mut opened = workbench.update_in(cx, |workbench, window, cx| workbench.open_link(Target::Text(url.into()), OpenOptions::default(), window, cx));
    cx.run_until_parked();
    workbench.update(cx, |workbench, cx| {
        let dialog = &workbench.dialogs[0].dialog;
        assert_eq!(dialog.message, format!("Czy {} ma otworzyć stronę?", crate::product::name_long()));
        assert_eq!(dialog.detail.as_deref(), Some(url));
        assert_eq!(dialog.buttons.iter().map(|b| b.shown_label()).collect::<Vec<_>>(), ["Otwórz", "Kopiuj", "Zaufane domeny", "Anuluj"]);
        assert_eq!(dialog.cancel, Some(3));
        workbench.close_custom_dialog(3, cx);
    });
    cx.run_until_parked();
    assert_eq!(opened.try_recv().unwrap(), Some(Ok(json!(false))));
    for (button, expected) in [ConfirmResult::Save, ConfirmResult::DontSave, ConfirmResult::Cancel].into_iter().enumerate() {
        let mut answer = workbench.update_in(cx, |workbench, window, cx| workbench.show_save_confirm(&["{0}.txt".into()], window, cx));
        cx.run_until_parked();
        workbench.update(cx, |workbench, cx| {
            let dialog = &workbench.dialogs[0].dialog;
            assert_eq!(dialog.message, "Zapisać zmiany w {0}.txt?");
            assert_eq!(dialog.detail.as_deref(), Some("Your changes will be lost if you don't save them."));
            assert_eq!(dialog.buttons.iter().map(|b| b.shown_label()).collect::<Vec<_>>(), ["Zapisz", "Nie zapisuj", "Anuluj"]);
            assert_eq!(dialog.cancel, Some(2));
            workbench.close_custom_dialog(button, cx);
        });
        cx.run_until_parked();
        assert_eq!(answer.try_recv().unwrap(), Some(expected));
    }
    std::fs::remove_dir_all(dir).unwrap();
}
