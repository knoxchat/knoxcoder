use std::path::{Path, PathBuf};

use config::workspace::{Workspace, WorkspaceFolder};
use exthost::scan::scan_extension;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
use serde_json::json;

use crate::host_sync::{HostMessage, HostSync};
use crate::languages::Languages;
use crate::menus::MenuAction;
use crate::theme::load_theme;
use crate::uri::Uri;
use crate::workbench::Workbench;
use crate::workbench::view_panes::{FILE_VIEW, OUTLINE_VIEW, PaneContainer, TIMELINE_VIEW};

fn explorer<'a>(name: &str, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    // A dropped receiver: the file work runs on Disk, without participants.
    let host = HostSync::new(std::sync::mpsc::channel().0);
    let folder = dir.clone();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder.clone())), Languages::new(&[]), crate::default_settings(), host, cx);
        workbench.skip_dialogs = true;
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), folder.join("keybindings.json"));
        window.focus(&workbench.explorer.focus.clone(), cx);
        workbench
    });
    cx.run_until_parked();
    (dir, workbench, cx)
}

fn select(workbench: &gpui::Entity<Workbench>, path: &Path, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.folder.as_mut().unwrap().set_selection(path);
        window.focus(&workbench.explorer.focus.clone(), cx);
    });
    cx.run_until_parked();
}

fn run(workbench: &gpui::Entity<Workbench>, command: &str, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.execute_command(command, Vec::new(), window, cx);
    });
    cx.run_until_parked();
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names.retain(|name| name != "keybindings.json");
    names
}

#[gpui::test]
fn new_file_takes_a_validated_name_and_opens(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-new", cx);
    select(&workbench, &dir.join("a.txt"), cx);

    run(&workbench, "explorer.newFile", cx);
    cx.simulate_input("a.txt");
    let message = workbench.read_with(cx, |workbench, _| workbench.explorer_edit_message());
    assert_eq!(message.unwrap().0, "A file or folder **a.txt** already exists at this location. Please choose a different name.");
    cx.simulate_keystrokes("enter");
    assert!(workbench.read_with(cx, |workbench, _| workbench.explorer.edit.is_some()), "an invalid name keeps the editor");

    cx.simulate_keystrokes("backspace backspace backspace backspace backspace");
    cx.simulate_input("b.txt");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(names(&dir), ["a.txt", "b.txt", "sub"]);
    let opened = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().path.clone()));
    assert_eq!(opened, Some(dir.join("b.txt")));

    run(&workbench, "explorer.newFolder", cx);
    cx.simulate_keystrokes("escape");
    assert_eq!(names(&dir), ["a.txt", "b.txt", "sub"], "escape creates nothing");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerService.test.ts (1.150.0 #352019): a rename started while a new item is named cancels it, so no nameless
/// placeholder, whose path is its parent folder's, stays behind; a second New File while naming one goes next to it.
#[gpui::test]
fn explorer_new_file_placeholder_never_outlives_its_edit(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-placeholder", cx);
    let placeholders = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().rows().into_iter().filter(|row| row.is_new).map(|row| row.path).collect::<Vec<_>>());
    select(&workbench, &dir.join("sub"), cx);
    run(&workbench, "explorer.newFile", cx);
    run(&workbench, "explorer.newFile", cx);
    assert_eq!(placeholders(cx), [dir.join("sub")], "one placeholder, in the folder of the first");

    // The selection moves without the focus, which would end the edit on its own.
    workbench.update(cx, |workbench, _| workbench.folder.as_mut().unwrap().set_selection(&dir.join("a.txt")));
    run(&workbench, "renameFile", cx);
    let renamed = workbench.read_with(cx, |workbench, _| workbench.explorer.edit.as_ref().map(|edit| edit.renamed.clone()));
    assert_eq!((placeholders(cx), renamed), (Vec::new(), Some(Some(dir.join("a.txt")))));
    cx.simulate_keystrokes("escape");
    assert_eq!(names(&dir), ["a.txt", "sub"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn dragging_a_file_onto_a_folder_moves_it_and_alt_copies(cx: &mut TestAppContext) {
    let (dir, _workbench, cx) = explorer("explorer-dnd", cx);
    // Rows are 22px from y 96 under the section header: sub, then a.txt.
    let (sub_row, file_row) = (point(px(120.), px(107.)), point(px(120.), px(129.)));
    let drag = |from, to, modifiers: Modifiers, cx: &mut VisualTestContext| {
        cx.simulate_mouse_down(from, MouseButton::Left, modifiers);
        cx.simulate_mouse_move(point(px(120.), px(118.)), MouseButton::Left, modifiers);
        cx.simulate_mouse_move(to, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(to, MouseButton::Left, modifiers);
        cx.run_until_parked();
    };

    drag(file_row, sub_row, Modifiers::alt(), cx);
    assert_eq!(names(&dir), ["a.txt", "sub"]);
    assert_eq!(names(&dir.join("sub")), ["a.txt"], "alt copies");

    // The copy opened sub/a.txt and revealing it expanded sub, so a.txt is the third row now.
    drag(point(px(120.), px(151.)), sub_row, Modifiers::none(), cx);
    assert_eq!(names(&dir), ["sub"]);
    assert_eq!(names(&dir.join("sub")), ["a.txt"], "the moved file replaces the copy");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerViewer.ts `doHandleExplorerDrop` in a folder of a file system provider: the move goes to the provider's
/// resources, never to the disk at the same path. With no provider (the file work runs on Disk here), it fails with
/// the provider's error.
#[gpui::test]
fn dragging_in_a_provider_folder_moves_the_provider_resources(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let workspace = Workspace::folder_uri(crate::uri::Uri::parse("memfs:/sample").unwrap());
    let host = HostSync::new(std::sync::mpsc::channel().0);
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), crate::default_settings(), host, cx);
        workbench.skip_dialogs = true;
        workbench.folder.as_ref().unwrap().set_provider_children(PathBuf::from("/sample"), Ok(vec![("sub".into(), files::DIRECTORY), ("a.txt".into(), files::FILE)]));
        window.focus(&workbench.explorer.focus.clone(), cx);
        workbench
    });
    cx.run_until_parked();
    // Rows are 22px from y 96 under the section header: sub, then a.txt.
    let (sub_row, file_row) = (point(px(120.), px(107.)), point(px(120.), px(129.)));
    cx.simulate_mouse_down(file_row, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(point(px(120.), px(118.)), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(sub_row, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(sub_row, MouseButton::Left, Modifiers::none());
    cx.run_until_parked();
    let errors = workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().map(|item| item.message.raw.clone()).collect::<Vec<_>>());
    assert_eq!(errors, ["ENOPRO: No file system provider found for resource 'memfs:/sample/a.txt'"]);
}

#[gpui::test]
fn files_dropped_from_finder_copy_into_the_folder_under_the_pointer(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-import", cx);
    let finder = dir.with_extension("finder");
    std::fs::create_dir_all(finder.join("folder")).unwrap();
    std::fs::write(finder.join("dropped.txt"), "dropped").unwrap();
    std::fs::write(finder.join("a.txt"), "from finder").unwrap();
    let drop = |paths: &[&str], at, cx: &mut VisualTestContext| {
        let paths = gpui::ExternalPaths(paths.iter().map(|name| finder.join(name)).collect());
        cx.simulate_event(gpui::FileDropEvent::Entered { position: at, paths });
        cx.simulate_event(gpui::FileDropEvent::Pending { position: at });
        cx.simulate_event(gpui::FileDropEvent::Submit { position: at });
        cx.run_until_parked();
    };
    // Rows are 22px from y 96 under the section header: sub, then a.txt; the empty area follows.
    let (sub_row, third_row) = (point(px(120.), px(107.)), point(px(120.), px(151.)));

    drop(&["dropped.txt"], sub_row, cx);
    assert_eq!(names(&dir.join("sub")), ["dropped.txt"]);
    assert_eq!(names(&finder), ["a.txt", "dropped.txt", "folder"], "a drop copies");
    let opened = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().path.clone()));
    assert_eq!(opened, Some(dir.join("sub/dropped.txt")), "explorer.autoOpenDroppedFile");

    // A name the folder has asks to replace it; the skipped dialog confirms. Revealing sub/dropped.txt expanded sub,
    // so a.txt is the third row.
    drop(&["a.txt"], third_row, cx);
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "from finder");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&finder).unwrap();
}

/// fileImportExport.ts `getMergeFileEdits` on a move: files replace, folders merge recursively, a symbolic link moves
/// as is, and the emptied source folders are deleted.
#[test]
fn merge_folders_moves_into_the_existing_folder_and_deletes_the_emptied_sources() {
    let dir = std::env::temp_dir().join(format!("rscode-merge-folders-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["src/f/deep", "dst/f/deep", "elsewhere"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    for (file, text) in [("src/f/x.txt", "new"), ("src/f/deep/y.txt", "y"), ("dst/f/x.txt", "old"), ("dst/f/deep/z.txt", "z")] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.join("elsewhere"), dir.join("src/f/link")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(dir.join("elsewhere"), dir.join("src/f/link")).unwrap();
    assert!(super::can_merge_folders(&dir.join("src/f"), &dir.join("dst/f")));
    assert!(!super::can_merge_folders(&dir.join("src/f/x.txt"), &dir.join("dst/f/x.txt")));

    let edits = super::merge_file_edits(&[dir.join("src/f")], &dir.join("dst"), false);
    files::operations::apply(&mut files::disk::Disk, edits, None).unwrap();
    assert!(!dir.join("src/f").exists(), "the emptied source folders are deleted");
    assert_eq!(std::fs::read_to_string(dir.join("dst/f/x.txt")).unwrap(), "new");
    assert_eq!(names(&dir.join("dst/f/deep")), ["y.txt", "z.txt"]);
    assert!(std::fs::symlink_metadata(dir.join("dst/f/link")).unwrap().is_symlink());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerViewer.ts `doHandleExplorerDrop` via `ExternalFileImport`: a dropped folder whose name the target has
/// merges into it (the skipped dialog picks Merge, its first button).
#[gpui::test]
fn a_dropped_folder_merges_into_the_existing_one(cx: &mut TestAppContext) {
    let (dir, _workbench, cx) = explorer("explorer-import-merge", cx);
    std::fs::create_dir_all(dir.join("sub/inner")).unwrap();
    std::fs::write(dir.join("sub/inner/kept.txt"), "kept").unwrap();
    let finder = dir.with_extension("finder");
    std::fs::create_dir_all(finder.join("inner")).unwrap();
    std::fs::write(finder.join("inner/added.txt"), "added").unwrap();
    // sub's row; a drop on a root would ask to add the folder to the workspace first.
    let at = point(px(120.), px(107.));
    let paths = gpui::ExternalPaths(vec![finder.join("inner")].into());
    cx.simulate_event(gpui::FileDropEvent::Entered { position: at, paths });
    cx.simulate_event(gpui::FileDropEvent::Pending { position: at });
    cx.simulate_event(gpui::FileDropEvent::Submit { position: at });
    cx.run_until_parked();
    assert_eq!(names(&dir.join("sub/inner")), ["added.txt", "kept.txt"]);
    assert_eq!(names(&finder.join("inner")), ["added.txt"], "an import copies");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&finder).unwrap();
}

#[gpui::test]
fn rename_copy_paste_cut_delete_and_undo(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-ops", cx);
    select(&workbench, &dir.join("a.txt"), cx);

    // Enter renames with the name before the extension selected; Cmd+A in the name editor selects all of it.
    // The window losing focus (Cmd+Tab away and back) keeps the name editor.
    // fileActions.contribution.ts `renameFile`: Enter on macOS, F2 elsewhere.
    cx.update(|window, _| window.activate_window());
    cx.simulate_keystrokes(if crate::keybindings::OS == crate::keybindings::Os::Macintosh { "enter" } else { "f2" });
    cx.deactivate_window();
    cx.run_until_parked();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-a"));
    cx.simulate_input("c.txt");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(names(&dir), ["c.txt", "sub"]);
    // The renamed row keeps its selection (explorerService.ts renames the model element in place).
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().selected.clone()), [dir.join("c.txt")]);

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-c secondary-v"));
    cx.run_until_parked();
    assert_eq!(names(&dir), ["c copy.txt", "c.txt", "sub"]);
    select(&workbench, &dir.join("c.txt"), cx);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-v"));
    cx.run_until_parked();
    assert_eq!(names(&dir), ["c copy 2.txt", "c copy.txt", "c.txt", "sub"]);

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-z"));
    cx.run_until_parked();
    assert_eq!(names(&dir), ["c copy.txt", "c.txt", "sub"]);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("shift-secondary-z"));
    cx.run_until_parked();
    assert_eq!(names(&dir), ["c copy 2.txt", "c copy.txt", "c.txt", "sub"]);

    select(&workbench, &dir.join("c copy 2.txt"), cx);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-x"));
    assert!(workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().is_cut(&dir.join("c copy 2.txt"))));
    select(&workbench, &dir.join("sub"), cx);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-v"));
    cx.run_until_parked();
    assert_eq!(names(&dir.join("sub")), ["c copy 2.txt"]);

    select(&workbench, &dir.join("c copy.txt"), cx);
    cx.simulate_keystrokes(if matches!(crate::keybindings::OS, crate::keybindings::Os::Macintosh) { "alt-cmd-backspace" } else { "shift-delete" });
    cx.run_until_parked();
    assert_eq!(names(&dir), ["c.txt", "sub"]);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-z"));
    cx.run_until_parked();
    assert_eq!(names(&dir), ["c copy.txt", "c.txt", "sub"], "undo restores the deleted file");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerView.ts's paste listener: Cmd+V pastes files Finder copied (`clipboardData.files`) into the focused folder.
#[gpui::test]
fn cmd_v_pastes_the_files_finder_copied(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-paste-native", cx);
    let finder = dir.with_extension("finder");
    std::fs::create_dir_all(&finder).unwrap();
    std::fs::write(finder.join("from-finder.txt"), "finder").unwrap();
    select(&workbench, &dir.join("sub"), cx);
    cx.write_to_clipboard(gpui::ClipboardItem { entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(vec![finder.join("from-finder.txt")].into()))] });
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-v"));
    cx.run_until_parked();
    assert_eq!(names(&dir.join("sub")), ["from-finder.txt"]);
    assert_eq!(std::fs::read_to_string(dir.join("sub/from-finder.txt")).unwrap(), "finder");
    assert!(finder.join("from-finder.txt").exists(), "a copy, not a move");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&finder).unwrap();
}

fn menu_titles(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("a context menu shows");
        menu.levels[0].actions
            .iter()
            .map(|action| match action {
                MenuAction::Command { title, enabled: true, .. } => title.clone(),
                MenuAction::Command { title, .. } => format!("({title})"),
                _ => "---".into(),
            })
            .collect()
    })
}

#[gpui::test]
fn the_context_menu_selects_the_row_and_runs_its_items_with_keys_and_clicks(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-context-menu", cx);
    let file_row = point(px(120.), px(129.));
    cx.simulate_mouse_down(file_row, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(file_row, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(menu_titles(&workbench, cx), ["Open to the Side", "Open With...", "Reveal in Finder", "Open in Integrated Terminal", "---", "Select for Compare", "---", "Open Timeline", "---", "Cut", "Copy", "---", "Copy Path", "Copy Relative Path", "---", "Rename...", "Delete"]);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().selected.clone()), [dir.join("a.txt")]);

    // The pointer focuses the item under it; Down goes on from there and skips the separator; Enter runs it.
    let focused = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.context_menu.as_ref().unwrap().levels[0].focused);
    cx.simulate_mouse_move(point(px(150.), px(148.)), None, Modifiers::none());
    assert_eq!(focused(cx), Some(0));
    cx.simulate_mouse_move(point(px(150.), px(700.)), None, Modifiers::none());
    assert_eq!(focused(cx), None);
    cx.simulate_mouse_move(point(px(150.), px(148.)), None, Modifiers::none());
    cx.simulate_keystrokes("pagedown");
    assert_eq!(focused(cx), Some(16));
    cx.simulate_keystrokes("pageup down down down down down down down down down down");
    assert_eq!(focused(cx), Some(15));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_none() && workbench.explorer.edit.as_ref().is_some_and(|edit| edit.renamed.is_some())));
    cx.simulate_keystrokes("escape");

    // Below the rows: the folder's items; Escape hides the menu and gives the tree its focus back.
    let empty = point(px(120.), px(300.));
    cx.simulate_mouse_move(empty, None, Modifiers::none());
    cx.simulate_mouse_down(empty, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    // As the reference's (port/fixtures/ui-pair/m12/workspace-folders.json), less the commands the port lacks; imageCarousel.contribution.ts adds Open in Images Preview (navigation, order 25).
    let below = ["New File...", "New Folder...", "Reveal in Finder", "Open in Images Preview", "Open in Integrated Terminal", "---", "Add Folder to Workspace...", "Open Folder Settings", "Remove Folder from Workspace", "---", "Find in Folder...", "---", "Open Timeline", "---", "(Paste)", "---", "Copy Path", "Copy Relative Path"];
    assert_eq!(menu_titles(&workbench, cx), below);
    // The menu takes the focus and `.context-view-block` the pane's hover: the title actions hide.
    assert!(workbench.update_in(cx, |workbench, window, _| !workbench.explorer_title_actions_shown(window)));
    assert!(workbench.read_with(cx, |workbench, _| !workbench.pane_hovered(PaneContainer::Explorer, FILE_VIEW)));
    cx.simulate_keystrokes("escape");
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.context_menu.is_none() && workbench.explorer.focus.is_focused(window)));
    // A key leaves `:hover` as it is: the header actions stay under the pointer (the reference with a quick pick open).
    assert!(workbench.read_with(cx, |workbench, _| workbench.pane_hovered(PaneContainer::Explorer, FILE_VIEW)));

    // A click runs the item only 100ms after the menu showed; with Alt, Delete is Delete Permanently.
    // Items are 24px from the border and the 4px padding, the separators 11px.
    cx.simulate_mouse_down(file_row, MouseButton::Right, Modifiers::none());
    let top = workbench.read_with(cx, |workbench, _| f32::from(workbench.context_menu.as_ref().unwrap().levels[0].origin.y));
    let delete = point(px(150.), px(top + 5. + 24. * 11. + 11. * 5. + 12.));
    cx.simulate_mouse_down(delete, MouseButton::Left, Modifiers::alt());
    cx.simulate_mouse_up(delete, MouseButton::Left, Modifiers::alt());
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_some()), "too early");
    cx.executor().advance_clock(std::time::Duration::from_millis(100));
    cx.simulate_mouse_down(delete, MouseButton::Left, Modifiers::alt());
    cx.simulate_mouse_up(delete, MouseButton::Left, Modifiers::alt());
    cx.run_until_parked();
    assert_eq!(names(&dir), ["sub"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// menuEntryActionViewItem.test.ts 'Alt at open: false, Alt at activation: true': Alt+Enter runs the focused item's
/// alt command, Delete Permanently for Delete.
#[gpui::test]
fn alt_enter_runs_the_alt_command_of_the_focused_item(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-context-menu-alt-enter", cx);
    let file_row = point(px(120.), px(129.));
    cx.simulate_mouse_down(file_row, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(file_row, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    cx.simulate_keystrokes("end shift-enter");
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_some()), "Shift is no alt key on macOS");
    cx.simulate_keystrokes("alt-enter");
    cx.run_until_parked();
    assert_eq!(names(&dir), ["sub"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// fileCommands.ts `copyPathCommandHandler` and `copyRelativePathCommandHandler` by their default keybindings,
/// one line per selected item, then with `explorer.copyRelativePathSeparator`.
#[gpui::test]
fn copy_path_copies_the_selected_items_paths(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-copy-path", cx);
    let clipboard = |cx: &mut VisualTestContext| cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
    select(&workbench, &dir.join("sub"), cx);
    // fileCommands.ts: Shift+Alt+C and Ctrl+K Ctrl+Shift+C on Windows, the CtrlCmd keys elsewhere.
    let (copy_path, copy_relative_path) = match crate::keybindings::OS {
        crate::keybindings::Os::Macintosh => ("alt-cmd-c", "shift-alt-cmd-c"),
        crate::keybindings::Os::Windows => ("shift-alt-c", "ctrl-k ctrl-shift-c"),
        crate::keybindings::Os::Linux => ("ctrl-alt-c", "ctrl-shift-alt-c"),
    };
    cx.simulate_keystrokes(copy_path);
    assert_eq!(clipboard(cx), dir.join("sub").to_string_lossy());
    cx.simulate_keystrokes(copy_relative_path);
    assert_eq!(clipboard(cx), "sub");

    workbench.update(cx, |workbench, _| workbench.folder.as_mut().unwrap().click_select(&dir.join("a.txt"), true, false));
    cx.simulate_keystrokes(copy_relative_path);
    assert_eq!(clipboard(cx), if cfg!(windows) { "sub\r\na.txt" } else { "sub\na.txt" });
    let user = std::env::temp_dir().join(format!("code-gpui-copy-path-user-{}", std::process::id()));
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user.clone(), None);
    workbench.update(cx, |workbench, _| {
        *workbench.settings.lock().unwrap() = settings;
        workbench.settings.lock().unwrap().update_value_derived("explorer.copyRelativePathSeparator", Some(&serde_json::json!("\\"))).unwrap();
    });
    std::fs::create_dir_all(dir.join("sub/deep")).unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.select_explorer_item(&dir.join("sub/deep"), window, cx));
    cx.simulate_keystrokes(copy_relative_path);
    assert_eq!(clipboard(cx), "sub\\deep");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&user).unwrap();
}

/// fileCommands.ts `explorer.openWith`: the editor picker for the resource, and the pick opens it.
#[gpui::test]
fn open_with_opens_the_resource_with_the_picked_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-open-with", cx);
    let file = dir.join("a.txt");
    select(&workbench, &file, cx);
    let ids = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window)["explorerResourceAvailableEditorIds"].clone());
    assert_eq!(ids, serde_json::json!("default"));
    run(&workbench, "explorer.openWith", cx);
    let placeholder = workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().and_then(|input| input.placeholder.clone()));
    assert_eq!(placeholder.as_deref(), Some("Select editor for 'a.txt'"));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let opened = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().path.clone()));
    assert_eq!(opened, Some(file));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerView.ts `setContextKeys`: the focused item's and its parent's `isReadonly`.
#[gpui::test]
fn readonly_keys_follow_the_focused_item_and_its_parent(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-readonly", cx);
    workbench.update(cx, |workbench, _| workbench.readonly_overrides.insert(("file".into(), dir.join("sub")), true));
    let mut keys = Vec::new();
    for path in [dir.join("sub"), dir.join("a.txt")] {
        select(&workbench, &path, cx);
        let context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
        keys.push((context["explorerResourceReadonly"].clone(), context["explorerResourceParentReadOnly"].clone()));
    }
    workbench.update(cx, |workbench, _| workbench.readonly_overrides.insert(("file".into(), dir.clone()), true));
    let context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    keys.push((context["explorerResourceReadonly"].clone(), context["explorerResourceParentReadOnly"].clone()));
    assert_eq!(keys, [(json!(true), json!(false)), (json!(false), json!(false)), (json!(false), json!(true))]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// fileActions.ts `onErrorWithRetry`: a failed create is an error notification with Retry, not a dialog.
#[gpui::test]
fn a_failed_create_offers_retry_in_a_notification(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-create-error", cx);
    select(&workbench, &dir.join("sub"), cx);
    lock_creation(&dir.join("sub"), true);
    run(&workbench, "explorer.newFile", cx);
    cx.simulate_input("c.txt");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let shown = workbench.read_with(cx, |workbench, _| {
        let item = workbench.notifications.model.items.first()?;
        Some((item.severity, item.primary.iter().map(|action| action.label.clone()).collect::<Vec<_>>(), item.key, workbench.dialogs.len()))
    });
    let (severity, actions, key, dialogs) = shown.expect("an error notification");
    assert_eq!((severity, actions, dialogs), (crate::notifications::Severity::Error, vec!["Retry".to_owned()], 0));

    lock_creation(&dir.join("sub"), false);
    workbench.update_in(cx, |workbench, window, cx| workbench.run_notification_action(key, 0, window, cx));
    cx.run_until_parked();
    assert_eq!(names(&dir.join("sub")), ["c.txt"], "Retry creates the file");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Takes the right to create entries in `folder` away or gives it back: the mode bits on Unix, a deny entry of the
/// user on Windows (CreateFile honors it also in an elevated process).
fn lock_creation(folder: &Path, locked: bool) {
    #[cfg(unix)]
    std::fs::set_permissions(folder, std::os::unix::fs::PermissionsExt::from_mode(if locked { 0o555 } else { 0o755 })).unwrap();
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME").unwrap();
        let args = if locked { ["/deny".to_owned(), format!("{user}:(WD,AD)")] } else { ["/remove:d".to_owned(), user] };
        assert!(std::process::Command::new("icacls").arg(folder).args(args).stdout(std::process::Stdio::null()).status().unwrap().success());
    }
}

/// fileActions.ts `deleteFiles` confirms through `dialogService.confirm`, which `window.dialogStyle: custom` shows
/// as the workbench's custom dialog with the warning codicon.
#[gpui::test]
fn a_delete_confirmation_follows_the_dialog_style(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("delete-dialog-style", cx);
    let user = std::env::temp_dir().join(format!("code-gpui-delete-dialog-style-user-{}", std::process::id()));
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("settings.json"), r#"{ "window.dialogStyle": "custom" }"#).unwrap();
    workbench.update(cx, |workbench, _| {
        workbench.skip_dialogs = false;
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user.clone(), None)));
    });
    select(&workbench, &dir.join("a.txt"), cx);
    run(&workbench, "deleteFile", cx);
    let shown = workbench.read_with(cx, |workbench, _| workbench.dialogs.first().map(|shown| (shown.dialog.icon, shown.dialog.message.clone())));
    assert_eq!(shown, Some(("warning", "Are you sure you want to permanently delete 'a.txt'?".to_owned())));
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
    cx.run_until_parked();
    assert!(!dir.join("a.txt").exists(), "Delete deletes the file");
    std::fs::remove_dir_all(user).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// fileActions.ts `deleteFiles` asks `workingCopyFileService.getDirty(resource)`, which no group limits: a file dirty
/// only in another group gets the unsaved changes warning.
#[gpui::test]
fn deleting_a_file_dirty_in_another_group_warns_of_unsaved_changes(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("delete-dirty-other-group", cx);
    let user = std::env::temp_dir().join(format!("code-gpui-delete-dirty-other-group-user-{}", std::process::id()));
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("settings.json"), r#"{ "window.dialogStyle": "custom" }"#).unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.skip_dialogs = false;
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user.clone(), None)));
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        drop(workbench.execute_command("type", vec![json!({ "text": "x" })], window, cx));
    });
    cx.run_until_parked();
    crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
    select(&workbench, &dir.join("a.txt"), cx);
    run(&workbench, "deleteFile", cx);
    let shown = workbench.read_with(cx, |workbench, _| workbench.dialogs.first().map(|shown| shown.dialog.message.clone()));
    assert_eq!(shown.as_deref(), Some("You are deleting a.txt with unsaved changes. Do you want to continue?"));
    std::fs::remove_dir_all(user).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerViewer.ts `handleExternalDrop`: a folder dropped on a workspace folder can be added to the workspace.
#[gpui::test]
fn a_folder_dropped_on_the_root_is_added_to_the_workspace(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-explorer-add-folder-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["User", "a", "dropped"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let file = dir.join("w.code-workspace");
    std::fs::write(&file, r#"{ "folders": [{ "path": "a" }] }"#).unwrap();
    let workspace = Workspace::open(file.clone());
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.skip_dialogs = true;
        workbench
    });
    cx.run_until_parked();
    let below_rows = point(px(120.), px(400.));
    let paths = gpui::ExternalPaths(vec![dir.join("dropped")].into());
    cx.simulate_event(gpui::FileDropEvent::Entered { position: below_rows, paths });
    cx.simulate_event(gpui::FileDropEvent::Pending { position: below_rows });
    cx.simulate_event(gpui::FileDropEvent::Submit { position: below_rows });
    // The folder change restarts the file watcher, whose thread reports to the test scheduler.
    cx.executor().allow_parking();
    cx.run_until_parked();
    let folders = workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders.iter().map(|folder| folder.name.clone()).collect::<Vec<_>>());
    assert_eq!(folders, ["a", "dropped"]);
    assert!(workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.is_empty()), "no error");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerViewer.ts `doHandleRootDrop`: a root dragged to a root's upper half goes before it, to its lower half after
/// it, below the rows to the end.
#[gpui::test]
fn dragging_a_root_reorders_the_workspace_folders(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-explorer-root-order-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for folder in ["User", "one", "two", "three"] {
        std::fs::create_dir_all(dir.join(folder)).unwrap();
    }
    let file = dir.join("w.code-workspace");
    std::fs::write(&file, r#"{ "folders": [{ "path": "one" }, { "path": "two" }, { "path": "three", "name": "Third" }] }"#).unwrap();
    let workspace = Workspace::open(file.clone());
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.skip_dialogs = true;
        workbench
    });
    cx.run_until_parked();
    let folders = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.workspace().unwrap().folders.iter().map(|folder| folder.name.clone()).collect::<Vec<_>>());
    // Root rows are 22px from y 96: one, two, three.
    let drag = |from, to, cx: &mut VisualTestContext| {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(point(px(120.), px(140.)), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        let root_drop = workbench.read_with(cx, |workbench, _| workbench.explorer.root_drop.clone().map(|drop| (drop.target.map(|target| super::file_name(&target)), drop.after)));
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        cx.run_until_parked();
        root_drop
    };
    // A folder change restarts the file watcher, whose thread reports to the test scheduler.
    cx.executor().allow_parking();
    // The first folder stays: changing it restarts the extension host.
    assert_eq!(drag(point(px(120.), px(151.)), point(px(120.), px(121.)), cx), Some((Some("two".into()), false)));
    assert_eq!(folders(cx), ["one", "Third", "two"]);
    assert_eq!(drag(point(px(120.), px(129.)), point(px(120.), px(400.)), cx), Some((None, true)));
    assert_eq!(folders(cx), ["one", "two", "Third"]);
    assert_eq!(drag(point(px(120.), px(129.)), point(px(120.), px(158.)), cx), Some((Some("three".into()), true)));
    assert_eq!(folders(cx), ["one", "Third", "two"]);
    // `confirmDragAndDrop` names the dragged root by its workspace folder.
    workbench.update(cx, |workbench, _| {
        workbench.skip_dialogs = false;
        workbench.settings.lock().unwrap().update_value("window.dialogStyle", Some(&serde_json::json!("custom")), config::service::Target::User, None, &[]).unwrap();
    });
    drag(point(px(120.), px(129.)), point(px(120.), px(400.)), cx);
    let message = workbench.read_with(cx, |workbench, _| workbench.dialogs.first().map(|shown| shown.dialog.message.clone()));
    assert_eq!(message.as_deref(), Some("Are you sure you want to change the order of root folder 'Third' in your workspace?"));
    // Cancel.
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(1, cx));
    cx.run_until_parked();
    assert_eq!(folders(cx), ["one", "Third", "two"], "Cancel keeps the order");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerView.ts `onContextMenu`: below the rows of a single folder the menu acts on that folder, as on its row.
#[gpui::test]
fn the_empty_space_menu_of_a_single_folder_takes_the_folder(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-empty-space-menu", cx);
    let args = |stat: Option<&Path>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.show_explorer_context_menu(stat, gpui::Point::default(), window, cx));
        workbench.read_with(cx, |workbench, _| workbench.context_menu.as_ref().expect("a context menu shows").args[0].clone())
    };
    let root = args(Some(&dir), cx);
    assert_eq!(args(None, cx), root);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `contributes.menus` `explorer/context` items show by the right-clicked row's resource keys.
#[gpui::test]
fn extension_items_follow_the_right_clicked_rows_resource(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-extension-menu", cx);
    let extension = exthost::scan::ScannedExtension {
        id: "test.text".into(),
        location: dir.clone(),
        description: serde_json::json!({ "contributes": {
            "commands": [{ "command": "text.preview", "title": "Open Text Preview" }],
            "menus": { "explorer/context": [{ "command": "text.preview", "group": "navigation", "when": "resourceExtname == .txt && resourceFilename == a.txt" }] }
        } }).into(),
    };
    workbench.update(cx, |workbench, _| workbench.menus.extend(crate::menus::extension_menus(&[extension])));
    let file_row = point(px(120.), px(129.));
    cx.simulate_mouse_down(file_row, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(menu_titles(&workbench, cx), ["Open Text Preview", "Open to the Side", "Open With...", "Reveal in Finder", "Open in Integrated Terminal", "---", "Select for Compare", "---", "Open Timeline", "---", "Cut", "Copy", "---", "Copy Path", "Copy Relative Path", "---", "Rename...", "Delete"]);
    // markdown.showPreview opens only a `vscode.Uri`, which the host revives from `$mid` 1.
    let resource = workbench.read_with(cx, |workbench, _| workbench.context_menu.as_ref().unwrap().args[0].clone());
    assert_eq!(resource["$mid"], 1);
    cx.simulate_keystrokes("escape");
    let folder_row = point(px(120.), px(107.));
    cx.simulate_mouse_down(folder_row, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert!(!menu_titles(&workbench, cx).contains(&"Open Text Preview".to_string()));
    std::fs::remove_dir_all(&dir).unwrap();
}
#[gpui::test]
fn closing_the_window_stores_the_tree_view_state_for_the_next_open(cx: &mut TestAppContext) {
    let (dir, workbench, window_cx) = explorer("explorer-view-state", cx);
    std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
    let storage = workbench.update(window_cx, |workbench, _| {
        workbench.folder.as_mut().unwrap().reveal(&dir.join("sub/b.txt"));
        workbench.workspace_storage.clone()
    });
    drop(workbench);
    window_cx.update(|window, _| window.remove_window());
    window_cx.run_until_parked();
    assert!(storage.lock().unwrap().get("workbench.explorer.treeViewState").is_some(), "stored when the workbench is released");

    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let folder = dir.clone();
    let (reopened, window_cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder)), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.restore_workspace_state(storage);
        workbench
    });
    let restored = reopened.read_with(window_cx, |workbench, _| {
        let tree = workbench.folder.as_ref().unwrap();
        (tree.is_expanded(&dir.join("sub")), tree.focused.clone())
    });
    assert_eq!(restored, (true, Some(dir.join("sub/b.txt"))));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerView.ts: the Explorer shown at startup runs `selectActiveFile(true)`, so a restored editor's file is
/// selected and its folders expand.
#[gpui::test]
fn the_restored_editor_file_is_selected_after_a_restart(cx: &mut TestAppContext) {
    let (dir, workbench, window_cx) = explorer("explorer-restored-editor", cx);
    std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
    workbench.update_in(window_cx, |workbench, window, cx| workbench.open_file(dir.join("sub/b.txt"), true, window, cx));
    window_cx.run_until_parked();
    let saved = workbench.read_with(window_cx, |workbench, _| workbench.workspace_storage.lock().unwrap().get("memento/workbench.parts.editor").map(str::to_owned).unwrap());
    let storage = std::sync::Arc::new(std::sync::Mutex::new(storage::Storage::in_memory()));
    storage.lock().unwrap().set("memento/workbench.parts.editor", saved);

    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let folder = dir.clone();
    let (reopened, window_cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder)), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.restore_workspace_state(storage);
        workbench
    });
    let restored = reopened.read_with(window_cx, |workbench, _| {
        let tree = workbench.folder.as_ref().unwrap();
        (tree.is_expanded(&dir.join("sub")), tree.focused.clone(), tree.selected.clone())
    });
    assert_eq!(restored, (true, Some(dir.join("sub/b.txt")), vec![dir.join("sub/b.txt")]));
    std::fs::remove_dir_all(&dir).unwrap();
}
#[gpui::test]
fn opening_a_file_reveals_it_unless_auto_reveal_is_off_or_excludes_it(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-auto-reveal", cx);
    std::fs::create_dir_all(dir.join("node_modules/lib")).unwrap();
    std::fs::write(dir.join("node_modules/lib/x.js"), "").unwrap();
    // More rows than the 1080px test window shows.
    for index in 0..150 {
        std::fs::write(dir.join(format!("sub/f{index:03}.txt")), "").unwrap();
    }
    let user = std::env::temp_dir().join(format!("code-gpui-auto-reveal-user-{}", std::process::id()));
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user.clone(), None);
    workbench.update(cx, |workbench, _| *workbench.settings.lock().unwrap() = settings);
    let open = |path: PathBuf, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.open_file(path, true, window, cx));
        cx.run_until_parked();
    };

    open(dir.join("sub/f149.txt"), cx);
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub/f149.txt")));
    let scroll_top = workbench.read_with(cx, |workbench, _| -workbench.explorer.scroll.offset().y);
    assert!(scroll_top > px(0.), "the row below the view scrolls in");

    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("explorer.autoReveal", Some(&serde_json::json!(false))).unwrap());
    open(dir.join("a.txt"), cx);
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub/f149.txt")), "explorer.autoReveal false keeps the selection");

    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("explorer.autoReveal", Some(&serde_json::json!(true))).unwrap());
    open(dir.join("node_modules/lib/x.js"), cx);
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub/f149.txt")), "the default explorer.autoRevealExclude has **/node_modules");
    assert!(!rows(&workbench, cx).contains(&"x.js".to_string()));
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&user).unwrap();
}

/// explorerView.ts `selectResource` reveals a row the sticky rows hide (abstractTree.ts `getRelativeTop`), and
/// abstractTree.ts `reveal` centers it below its ancestors' sticky rows (`nodePositionTopBelowWidget` as `paddingTop`).
#[gpui::test]
fn auto_reveal_centers_a_deep_file_below_the_sticky_rows(cx: &mut TestAppContext) {
    use crate::workbench::list_scroll::ListId;
    let (dir, workbench, cx) = explorer("explorer-reveal-sticky", cx);
    // A file beside each folder keeps `explorer.compactFolders` from joining them into one row.
    let deep = dir.join("sub/d1/d2/d3/d4/d5");
    std::fs::create_dir_all(&deep).unwrap();
    for folder in deep.ancestors().skip(1).take(5) {
        std::fs::write(folder.join("x.txt"), "").unwrap();
    }
    for index in 0..150 {
        std::fs::write(deep.join(format!("f{index:03}.txt")), "").unwrap();
    }
    cx.simulate_resize(gpui::size(px(1024.), px(400.)));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(deep.join("f000.txt"), true, window, cx));
    cx.run_until_parked();
    workbench.update(cx, |workbench, _| {
        let index = workbench.folder.as_ref().unwrap().rows().iter().position(|row| row.path == deep.join("f100.txt")).unwrap();
        workbench.explorer.scroll.set_offset(gpui::point(px(0.), px(22. - index as f32 * 22.)));
    });
    cx.run_until_parked();
    let covered = workbench.read_with(cx, |workbench, _| workbench.tree_sticky_rows(ListId::Explorer, &workbench.tree_depths(ListId::Explorer)).len());
    assert!(covered > 1, "the sticky rows cover f100.txt, the second row in view");
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(deep.join("f100.txt"), true, window, cx));
    cx.run_until_parked();

    let (row_top, sticky_bottom, viewport) = workbench.read_with(cx, |workbench, _| {
        let tree = workbench.folder.as_ref().unwrap();
        let index = tree.rows().iter().position(|row| tree.focused.as_ref() == Some(&row.path)).unwrap();
        let sticky = workbench.tree_sticky_rows(ListId::Explorer, &workbench.tree_depths(ListId::Explorer));
        let scroll_top = -f32::from(workbench.explorer.scroll.offset().y);
        (index as f32 * 22. - scroll_top, sticky.last().unwrap().position + 22., f32::from(workbench.explorer.scroll.bounds().size.height))
    });
    assert!(row_top >= sticky_bottom && row_top + 22. <= viewport, "row at {row_top}, sticky rows to {sticky_bottom}, view {viewport}");
    assert_eq!(row_top, 132. + (viewport - 132. - 22.) / 2., "centered below the six sticky rows of sub/ and d1/ to d5/");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerView.ts `selectActiveFile` runs on a tree `layoutBody` gave its height: a file opened before the
/// Explorer's first layout is centered below the sticky `sub` row once the tree has its height.
#[gpui::test]
fn a_file_opened_before_the_first_layout_reveals_once_the_tree_has_its_height(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-explorer-reveal-layout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    for index in 0..150 {
        std::fs::write(dir.join(format!("sub/f{index:03}.txt")), "").unwrap();
    }
    let folder = dir.clone();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder.clone())), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.open_file(folder.join("sub/f100.txt"), true, window, cx);
        workbench
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let viewport = f32::from(workbench.explorer.scroll.bounds().size.height);
        let row_top = 101. * 22. + f32::from(workbench.explorer.scroll.offset().y);
        assert_eq!(row_top, 22. + (viewport - 22. - 22.) / 2., "view {viewport}");
    });
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerView.ts `selectActiveFile` reveals `getCanonicalUri(activeEditor, PRIMARY)`: the modified side of a diff,
/// whichever side has the focus, and nothing for a multi diff editor.
#[gpui::test]
fn a_diff_reveals_its_modified_side_and_a_multi_diff_nothing(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-reveal-diffs", cx);
    std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
    let uri = |path: &str| serde_json::json!({ "scheme": "file", "path": dir.join(path) });
    let options = serde_json::json!({ "title": "Changes", "resources": [{ "originalUri": uri("sub/b.txt"), "modifiedUri": uri("a.txt") }] });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.openMultiDiffEditor", vec![options], window, cx)));
    cx.run_until_parked();
    assert_eq!(focused(&workbench, cx), None, "a multi diff editor has no resource");

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", vec![uri("a.txt"), uri("sub/b.txt"), serde_json::json!("a.txt ↔ b.txt")], window, cx)));
    cx.run_until_parked();
    workbench.update(cx, |workbench, _| workbench.editors.focus_diff_side(true));
    run(&workbench, "workbench.files.action.showActiveFileInExplorer", cx);
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub/b.txt")), "a diff reveals its modified side");
    std::fs::remove_dir_all(&dir).unwrap();
}

fn draws_title_actions(cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.debug_bounds("title-action-refresh").is_some()
}

/// The folder view moved beside another one keeps its pane header, whatever the Explorer still holds: its actions hide
/// until the pointer is over the pane there.
#[gpui::test]
fn a_moved_folder_views_actions_follow_the_container_it_is_in(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-moved-title-actions", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        let profile = std::sync::Arc::new(std::sync::Mutex::new(storage::Storage::in_memory()));
        workbench.restore_profile_state(profile.clone(), profile);
        for view in [FILE_VIEW, TIMELINE_VIEW] {
            workbench.move_view_to_container(view, crate::workbench::view_locations::SCM_CONTAINER, cx);
        }
        workbench.open_moved_view(FILE_VIEW, cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
    });
    assert!(!draws_title_actions(cx), "the lone Outline in the Explorer does not merge the folder view");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.panes(PaneContainer::Explorer).view.as_ref().unwrap().ids().to_vec()), [OUTLINE_VIEW]);
    let header = cx.debug_bounds("pane-header-workbench.explorer.fileView").expect("the folder view has a header");
    cx.simulate_mouse_move(header.center(), None, gpui::Modifiers::none());
    assert!(draws_title_actions(cx), "over its pane");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn view_title_and_file_actions_collapse_reveal_and_copy_the_active_file(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-title-actions", cx);
    std::fs::create_dir_all(dir.join("sub/inner")).unwrap();
    std::fs::write(dir.join("sub/inner/x.txt"), "").unwrap();
    std::fs::write(dir.join("sub/y.txt"), "").unwrap();
    let shows_title_actions = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.explorer_title_actions_shown(window));
    assert!(shows_title_actions(cx), "the focused pane shows its title actions");

    workbench.update_in(cx, |workbench, window, cx| workbench.select_explorer_item(&dir.join("sub/inner/x.txt"), window, cx));
    assert_eq!(rows(&workbench, cx), ["sub", "inner", "x.txt", "y.txt", "a.txt"]);
    run(&workbench, "workbench.files.action.collapseExplorerFolders", cx);
    assert_eq!(rows(&workbench, cx), ["sub", "a.txt"]);

    let user = std::env::temp_dir().join(format!("code-gpui-title-actions-user-{}", std::process::id()));
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user.clone(), None);
    workbench.update(cx, |workbench, _| {
        *workbench.settings.lock().unwrap() = settings;
        workbench.settings.lock().unwrap().update_value_derived("explorer.autoReveal", Some(&serde_json::json!(false))).unwrap();
    });
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("sub/inner/x.txt"), true, window, cx));
    cx.run_until_parked();
    assert!(!shows_title_actions(cx), "with the focus in the editor and no hover the actions hide");
    let toggle_other_views = |cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, cx| [OUTLINE_VIEW, TIMELINE_VIEW].map(|id| workbench.toggle_view_visibility("explorer", id, cx)));
        cx.run_until_parked();
    };
    assert!(!draws_title_actions(cx));
    toggle_other_views(cx);
    assert!(draws_title_actions(cx), "the only view's actions are the container title's, which always show");
    toggle_other_views(cx);
    assert!(!draws_title_actions(cx));
    assert_eq!(rows(&workbench, cx), ["sub", "a.txt"], "explorer.autoReveal false leaves the tree");
    run(&workbench, "workbench.files.action.showActiveFileInExplorer", cx);
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub/inner/x.txt")));
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.explorer.focus.is_focused(window)), "revealInExplorer focuses the tree");

    workbench.update_in(cx, |workbench, window, cx| {
        workbench.execute_command("revealInExplorer", vec![serde_json::json!({ "scheme": "file", "path": "/outside/file.txt" })], window, cx);
    });
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub/inner/x.txt")), "a resource outside the workspace is not revealed");

    select(&workbench, &dir.join("sub"), cx);
    run(&workbench, "workbench.action.files.copyPathOfActiveFile", cx);
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).unwrap(), dir.join("sub").join("inner").join("x.txt").to_string_lossy(), "the active editor's path, not the selection's");
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&user).unwrap();
}

#[gpui::test]
fn keys_move_the_focus_expand_collapse_select_and_open(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-keys", cx);
    std::fs::write(dir.join("sub/b.txt"), "b").unwrap();
    let selected = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().selected.clone());

    cx.simulate_keystrokes("down");
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub")), "the first down focuses the first row");
    cx.simulate_keystrokes("right");
    assert_eq!(rows(&workbench, cx), ["sub", "b.txt", "a.txt"]);
    cx.simulate_keystrokes("right");
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub/b.txt")), "right on an expanded folder goes to its first child");
    cx.simulate_keystrokes("left");
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub")), "left on a file goes to its parent");
    cx.simulate_keystrokes("left");
    assert_eq!(rows(&workbench, cx), ["sub", "a.txt"]);
    cx.simulate_keystrokes("space");
    assert_eq!(rows(&workbench, cx), ["sub", "b.txt", "a.txt"], "space toggles a folder");

    cx.simulate_keystrokes("end shift-up");
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub/b.txt")));
    // listCommands.ts `expandMultiSelection`: End moved focus outside the selection.
    assert_eq!(selected(cx), [dir.join("a.txt"), dir.join("sub/b.txt")], "shift-up starts a selection at the previously focused row");
    cx.simulate_keystrokes("shift-down");
    assert_eq!(selected(cx), [dir.join("a.txt")], "returning to the starting row shrinks the selection");
    cx.simulate_keystrokes("home");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-a"));
    assert_eq!(selected(cx), [dir.join("sub"), dir.join("sub/b.txt"), dir.join("a.txt")]);
    cx.simulate_keystrokes("escape");
    assert_eq!(selected(cx), Vec::<PathBuf>::new(), "escape clears a multi-selection and keeps the focus");
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub")));

    cx.simulate_keystrokes("end space");
    let active = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().path.clone()));
    assert_eq!(active(cx), Some(dir.join("a.txt")), "space opens a file");
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.explorer.focus.is_focused(window)), "space keeps the focus");
    cx.simulate_keystrokes(if matches!(crate::keybindings::OS, crate::keybindings::Os::Macintosh) { "up cmd-down" } else { "up enter" });
    assert_eq!(active(cx), Some(dir.join("sub/b.txt")), "cmd-down opens a file and passes the focus");
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.editor_focus.is_focused(window)));

    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.explorer.focus.clone(), cx));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-left"));
    assert_eq!(rows(&workbench, cx), ["sub", "a.txt"], "cmd-left collapses every folder");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn page_keys_move_the_focus_by_the_rows_in_view(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-page-keys", cx);
    for index in 0..150 {
        std::fs::write(dir.join(format!("f{index:03}.txt")), "").unwrap();
    }
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let page = workbench.read_with(cx, |workbench, _| (f32::from(workbench.explorer.scroll.bounds().size.height) / 22.).floor() as usize);
    let focused_index = |cx: &mut VisualTestContext| {
        let path = focused(&workbench, cx).unwrap();
        workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().rows().iter().position(|row| row.path == path).unwrap())
    };

    cx.simulate_keystrokes("pagedown");
    assert_eq!(focused_index(cx), page - 1, "the first page down focuses the page's last row");
    cx.simulate_keystrokes("pagedown");
    assert!(focused_index(cx) > page, "the next one scrolls a page");
    let scroll_top = workbench.read_with(cx, |workbench, _| -workbench.explorer.scroll.offset().y);
    assert!(scroll_top > px(0.));
    cx.simulate_keystrokes("end");
    assert_eq!(focused_index(cx), 151);
    cx.simulate_keystrokes("home");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.explorer.scroll.offset().y), px(0.), "home scrolls the first row in");
    std::fs::remove_dir_all(&dir).unwrap();
}
fn rows(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().rows().into_iter().map(|row| row.name).collect())
}

fn focused(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Option<PathBuf> {
    workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().focused.clone())
}

/// Past `AsyncFindController`'s 250ms throttle, with the file search done.
fn settle_find(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
}

#[gpui::test]
fn find_filters_the_tree_by_a_file_search_and_restores_it_on_close(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-find", cx);
    std::fs::write(dir.join("sub/needle.rs"), "").unwrap();
    std::fs::write(dir.join("other.md"), "").unwrap();
    select(&workbench, &dir.join("a.txt"), cx);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("alt-secondary-f"));
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.explorer.find.is_open() && workbench.explorer.find.focus.is_focused(window)));

    // Highlight mode keeps every row; no row's name matches, so the focus stays.
    cx.simulate_input("needle");
    settle_find(cx);
    assert_eq!(rows(&workbench, cx), ["sub", "a.txt", "other.md"]);
    assert_eq!(focused(&workbench, cx), Some(dir.join("a.txt")));

    run(&workbench, "list.toggleFindMode", cx);
    settle_find(cx);
    assert_eq!(rows(&workbench, cx), ["sub", "needle.rs"], "the filter shows the matches and their folders, expanded");
    assert_eq!(focused(&workbench, cx), Some(dir.join("sub/needle.rs")));

    cx.simulate_keystrokes("escape");
    settle_find(cx);
    assert!(workbench.update_in(cx, |workbench, window, _| !workbench.explorer.find.is_open() && workbench.explorer.focus.is_focused(window)));
    assert_eq!(rows(&workbench, cx), ["sub", "a.txt", "other.md"], "the session's view state comes back");
    assert_eq!(focused(&workbench, cx), Some(dir.join("a.txt")));

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("alt-secondary-f"));
    settle_find(cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.explorer.find.input.value.clone()), "needle", "the widget reopens with the last pattern");
    assert_eq!(rows(&workbench, cx), ["sub", "needle.rs"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn new_file_creates_the_picked_file_next_to_the_last_active_file(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-new-file", cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("a.txt"), true, window, cx));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.execute_command("workbench.action.files.newFile", vec![serde_json::json!({ "fileName": "b.md" })], window, cx);
    });
    cx.run_until_parked();
    let created = dir.join("sub/new.md");
    cx.simulate_new_path_selection(|directory| {
        assert_eq!(directory, dir.as_path(), "the dialog opens in the folder of the last active file");
        Some(created.clone())
    });
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&created).unwrap(), "");
    let active = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| (editor.document().path.clone(), editor.preview)));
    assert_eq!(active, Some((created, false)), "the new file opens pinned");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// editorPlaceholder.ts: binary, too large and missing files open as placeholders whose actions resolve them.
#[gpui::test]
fn files_that_do_not_resolve_open_editor_placeholders_with_their_actions(cx: &mut TestAppContext) {
    use crate::editor::OpenError;
    let (dir, workbench, cx) = explorer("explorer-placeholders", cx);
    let active = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| (editor.document().open_error.clone(), editor.document().language_id.clone(), editor.document().lines.len())).unwrap());

    std::fs::write(dir.join("a.bin"), [0x89, 0, 1, 2, 0, 0, b'\n', b'x']).unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("a.bin"), true, window, cx));
    assert_eq!(active(cx), (Some(OpenError::Binary(8)), "plaintext".into(), 1));
    // Open Anyway, then the Open With picker's Text Editor: the file opens as text in the Binary language.
    workbench.update_in(cx, |workbench, window, cx| {
        let uri = workbench.editors.active().unwrap().document().uri();
        drop(workbench.reopen_with(&uri, "default", "default", false, window, cx));
    });
    assert_eq!(active(cx), (None, "code-text-binary".into(), 2));

    workbench.update(cx, |workbench, _| {
        let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), Some(Workspace::folder(dir.clone())));
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
        workbench.update_setting("workbench.editorLargeFileConfirmation", serde_json::json!(1));
    });
    std::fs::write(dir.join("large.txt"), vec![b'a'; 1024 * 1024 + 1]).unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("large.txt"), true, window, cx));
    assert_eq!(active(cx).0, Some(OpenError::TooLarge(1024 * 1024 + 1)));
    workbench.update_in(cx, |workbench, window, cx| workbench.run_placeholder_action("Open Anyway", window, cx));
    assert_eq!(active(cx), (None, "plaintext".into(), 1));

    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("missing.txt"), true, window, cx));
    assert_eq!(active(cx).0, Some(OpenError::NotFound));
    workbench.update_in(cx, |workbench, window, cx| workbench.run_placeholder_action("Create File", window, cx));
    assert!(dir.join("missing.txt").exists());
    assert_eq!(active(cx).0, None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn tree_indent_is_clamped_and_defaults_to_8() {
    use serde_json::json;
    let indents: Vec<f32> = [json!(null), json!("12"), json!(12), json!(100), json!(-3)].iter().map(super::tree_indent).collect();
    assert_eq!(indents, [8., 8., 12., 40., 0.]);
}

/// listService.ts: `workbench.list.openMode` and `workbench.tree.expandMode` `doubleClick` need a double click to
/// open a file or expand a folder; `workbench.list.multiSelectModifier` `alt` adds rows with Alt instead of Cmd.
#[gpui::test]
fn list_click_settings_change_what_clicks_do(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("list-click-settings", cx);
    let user = std::env::temp_dir().join(format!("code-gpui-list-click-settings-user-{}", std::process::id()));
    std::fs::create_dir_all(&user).unwrap();
    std::fs::write(user.join("settings.json"), r#"{ "workbench.list.openMode": "doubleClick", "workbench.tree.expandMode": "doubleClick", "workbench.list.multiSelectModifier": "alt" }"#).unwrap();
    workbench.update(cx, |workbench, _| {
        workbench.settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), user.clone(), None)));
    });
    let (sub_row, file_row) = (point(px(120.), px(107.)), point(px(120.), px(129.)));
    let state = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let tree = workbench.folder.as_ref().unwrap();
            (workbench.editors.active().is_some(), tree.is_expanded(&dir.join("sub")), tree.selected.len())
        })
    };

    cx.simulate_click(file_row, Modifiers::none());
    assert_eq!(state(cx), (false, false, 1), "a single click only selects the file");
    cx.simulate_click(sub_row, Modifiers::none());
    assert_eq!(state(cx), (false, false, 1), "a single click only selects the folder");
    cx.simulate_click(file_row, Modifiers::alt());
    assert_eq!(state(cx).2, 2, "Alt adds the file to the selection");
    cx.simulate_click(sub_row, Modifiers::none());
    cx.simulate_event(gpui::MouseDownEvent { position: sub_row, modifiers: Modifiers::none(), button: MouseButton::Left, click_count: 2, first_mouse: false });
    cx.simulate_event(gpui::MouseUpEvent { position: sub_row, modifiers: Modifiers::none(), button: MouseButton::Left, click_count: 2 });
    assert!(state(cx).1, "a double click expands the folder");
    std::fs::remove_dir_all(user).unwrap();
    std::fs::remove_dir_all(dir).unwrap();
}

/// listWidget.ts `isSelectionSingleChangeEvent`: by default a click adds the row to the selection with Cmd on macOS and
/// with Ctrl elsewhere; Super off macOS, and Ctrl on macOS, make it a plain click.
#[gpui::test]
fn the_multi_select_modifier_follows_the_os(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("list-multi-select", cx);
    let (sub_row, file_row) = (point(px(120.), px(107.)), point(px(120.), px(129.)));
    let selected = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().selected.len());
    cx.simulate_click(sub_row, Modifiers::none());
    cx.simulate_click(file_row, super::list_multi_select_key());
    assert_eq!(selected(cx), 2, "the modifier adds the file");
    cx.simulate_click(file_row, super::list_multi_select_key());
    assert_eq!(selected(cx), 1, "and takes it out again");
    if cfg!(not(target_os = "macos")) {
        cx.simulate_click(sub_row, Modifiers::none());
        cx.simulate_click(file_row, Modifiers::command());
        assert_eq!(selected(cx), 1, "Super adds nothing");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Type navigation in the Explorer: a letter focuses the next row starting with it, without selecting it.
#[gpui::test]
fn typing_a_letter_focuses_the_matching_row(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("type-navigation", cx);
    select(&workbench, &dir.join("a.txt"), cx);
    let focused = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().focused.clone());
    cx.simulate_keystrokes("s");
    assert_eq!(focused(cx), Some(dir.join("sub")));
    cx.simulate_keystrokes("x");
    assert_eq!(focused(cx), Some(dir.join("sub")), "\"sx\" matches no row, the focus stays");
    cx.executor().advance_clock(std::time::Duration::from_millis(800));
    cx.run_until_parked();
    cx.simulate_keystrokes("a");
    assert_eq!(focused(cx), Some(dir.join("a.txt")), "after 800ms a new word starts");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().selected.clone()), [dir.join("a.txt")], "the selection stays");
    std::fs::remove_dir_all(dir).unwrap();
}

/// searchActionsFind.ts `FindInFolderAction` by its Shift+Alt+F key: the Search view opens with the folder in
/// "files to include".
#[gpui::test]
fn find_in_folder_searches_the_selected_folder(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-find-in-folder", cx);
    select(&workbench, &dir.join("sub"), cx);
    cx.simulate_keystrokes("shift-alt-f");
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.side_bar_view, crate::workbench::search_view::SideBarView::Search);
        assert!(workbench.search.details_visible);
        assert_eq!(workbench.search.value(crate::workbench::search_view::SearchField::Include), "./sub");
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// An Explorer on `workspace` whose host channel the test reads, with the extension command `root.cmd` registered
/// through the host's own `$registerCommand` and offered in `explorer/context`.
fn command_explorer(workspace: Workspace, cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, std::sync::mpsc::Receiver<HostMessage>, &mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (sender, host) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx);
        window.focus(&workbench.explorer.focus.clone(), cx);
        let extension = exthost::scan::ScannedExtension {
            id: "test.root".into(),
            location: PathBuf::new(),
            description: json!({ "contributes": {
                "commands": [{ "command": "root.cmd", "title": "Root Command" }],
                "menus": { "explorer/context": [{ "command": "root.cmd", "group": "navigation@0" }] }
            } }).into(),
        };
        workbench.menus.extend(crate::menus::extension_menus(&[extension]));
        workbench
    });
    workbench.update_in(cx, |workbench, window, cx| {
        let register = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadCommands", method: "$registerCommand".into(), args: vec![json!("root.cmd")] };
        drop(workbench.handle_host_request(register, window, cx));
    });
    cx.run_until_parked();
    (workbench, host, cx)
}

/// Right-clicks at `position`, runs `Root Command` (the first item) with the keyboard and returns the arguments the
/// extension host is called with.
fn root_command_args(workbench: &gpui::Entity<Workbench>, host: &std::sync::mpsc::Receiver<HostMessage>, position: gpui::Point<gpui::Pixels>, cx: &mut VisualTestContext) -> Vec<serde_json::Value> {
    cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    assert_eq!(menu_titles(workbench, cx)[0], "Root Command");
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_none()), "running the item closes the menu");
    let calls: Vec<_> = host.try_iter().filter(|message| message.method == "$executeContributedCommand").collect();
    assert_eq!(calls.len(), 1, "the command reached the host once");
    calls[0].args.clone()
}

/// explorerView.ts `onContextMenu`: the command gets the root's `uri`, for the space below the rows, for the root
/// row itself (a vfs folder's ENOPRO row) and for each root in the selection, as the host's
/// `workspace.workspaceFolders` shows it; a `file` root is what it was.
#[gpui::test]
fn the_context_menu_hands_a_root_its_uri(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("explorer-root-uri-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("local")).unwrap();
    let vfs_path = Uri::file(&dir.to_string_lossy()).path;
    let vfs_folder = WorkspaceFolder::new(Uri::new("vscode-vfs", "github", &vfs_path, "", "").unwrap(), "vfs".into());
    let revived = json!({ "$mid": 1, "scheme": "vscode-vfs", "authority": "github", "path": vfs_path, "query": "", "fragment": "" });
    let local = |path: &Path| exthost::scan::file_uri(path);
    // Rows are 22px from y 96: a single folder that does not resolve shows its root as the one row.
    let (below, first_row) = (point(px(120.), px(500.)), point(px(120.), px(107.)));

    let (workbench, host, window_cx) = command_explorer(Workspace { file: None, folders: vec![vfs_folder.clone()], transient: false }, cx);
    let enopro = format!("ENOPRO: No file system provider found for resource '{}'", vfs_folder.uri().to_string(false));
    workbench.update(window_cx, |workbench, _| workbench.folder.as_ref().unwrap().set_provider_children(dir.clone(), Err(files::provider_error("Unavailable", enopro))));
    window_cx.run_until_parked();
    assert_eq!(root_command_args(&workbench, &host, below, window_cx), [json!("root.cmd"), revived.clone(), json!([])], "empty space");
    assert_eq!(root_command_args(&workbench, &host, first_row, window_cx), [json!("root.cmd"), revived.clone(), json!([revived])], "the root row, selected");

    // A workspace shows its folders as rows: the vfs root first, then a `file` root, both selected with a click and a
    // Cmd-click. The `file` root's entry is the same bytes either way; it pins the order of the selection.
    let roots = vec![vfs_folder, WorkspaceFolder::file(dir.join("local"), "local".into())];
    let (workbench, host, window_cx) = command_explorer(Workspace { file: Some(dir.join("w.code-workspace")), folders: roots, transient: false }, cx);
    let second_row = point(px(120.), px(129.));
    for (row, modifiers) in [(first_row, Modifiers::none()), (second_row, super::list_multi_select_key())] {
        window_cx.simulate_mouse_down(row, MouseButton::Left, modifiers);
        window_cx.simulate_mouse_up(row, MouseButton::Left, modifiers);
    }
    window_cx.run_until_parked();
    assert_eq!(root_command_args(&workbench, &host, first_row, window_cx), [json!("root.cmd"), revived.clone(), json!([revived, local(&dir.join("local"))])], "a selection of roots");

    let (workbench, host, window_cx) = command_explorer(Workspace::folder(dir.clone()), cx);
    assert_eq!(root_command_args(&workbench, &host, below, window_cx), [json!("root.cmd"), local(&dir), json!([])], "a file root is as before");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// contextkeys.ts `ResourceContextKey` and explorerView.ts `setContextKeys` of a focused `vscode-vfs` root: its URI's
/// keys (`uriToPath` is the URI's path, `isFileSystemResource` = `fileService.hasProvider`), the read-only state and
/// the trash of its resource, not of the local folder at its path. imageCarousel's `collectImageFilesFromFolder` reads
/// the root through its provider, never the local images at its path.
#[gpui::test]
fn a_vfs_root_has_the_resource_keys_of_its_uri(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-vfs-root-keys-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("vfs")).unwrap();
    std::fs::write(dir.join("vfs/p.png"), "").unwrap();
    let (vfs, uri) = (dir.join("vfs"), crate::vfs(&dir.join("vfs")));
    let workspace = Workspace { file: None, folders: vec![WorkspaceFolder::new(uri.clone(), "vfs".into())], transient: false };
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.skip_dialogs = true;
        window.focus(&workbench.explorer.focus, cx);
        workbench
    });
    cx.run_until_parked();
    workbench.update(cx, |workbench, _| workbench.readonly_overrides.insert(("file".into(), vfs.clone()), true));
    select(&workbench, &vfs, cx);
    let keys = |cx: &mut VisualTestContext| {
        let context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
        ["resource", "resourceScheme", "resourceFilename", "resourceDirname", "resourcePath", "resourceExtname", "isFileSystemResource", "explorerResourceReadonly", "explorerResourceMoveableToTrash"].map(|key| context[key].clone())
    };
    let parent = Uri::file(&dir.to_string_lossy()).path;
    assert_eq!(keys(cx), [json!(uri.to_string(false)), json!("vscode-vfs"), json!("vfs"), json!(parent), json!(uri.path), json!(""), json!(false), json!(false), json!(false)]);
    workbench.update(cx, |workbench, _| workbench.file_system_providers.insert("vscode-vfs".into(), false));
    assert_eq!(keys(cx)[6], json!(true), "with its provider registered");
    workbench.update_in(cx, |workbench, window, cx| workbench.show_explorer_context_menu(Some(&vfs), point(px(0.), px(0.)), window, cx));
    let expected = ["New File...", "New Folder...", "Open in Images Preview", "---", "Add Folder to Workspace...", "Open Folder Settings", "Remove Folder from Workspace", "---", "Find in Folder...", "---", "Open Timeline", "---", "(Paste)", "---", "Copy Path", "Copy Relative Path"];
    assert_eq!(menu_titles(&workbench, cx), expected, "a vfs root's menu has no Reveal in Finder or Open in Integrated Terminal (`resourceScheme == 'file'`)");
    cx.simulate_keystrokes("escape");
    select(&workbench, &vfs, cx);
    let revealed = workbench.update_in(cx, |workbench, window, _| workbench.paths_to_reveal(workbench.selected_resources(&[], true, window)));
    assert_eq!(revealed, Vec::<PathBuf>::new(), "Reveal in Finder of the selected vfs root reveals no local path");
    run(&workbench, "copyFilePath", cx);
    assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()), Some(vfs.to_string_lossy().into_owned()), "Copy Path copies a provider item's label too");
    // An active vfs editor with the Explorer blurred: Reveal in Finder takes no local path (`toLocalFileUri`).
    workbench.update_in(cx, |workbench, window, cx| {
        let mut document = crate::editor::TextDocument::untitled(&vfs.join("p.png"), "", None, &workbench.languages, &workbench.settings.lock().unwrap());
        document.scheme = "vscode-vfs".into();
        workbench.editors.open(document, false);
        window.blur(cx);
        cx.notify();
    });
    let revealed = workbench.update_in(cx, |workbench, window, _| workbench.selected_resources(&[], true, window));
    assert_eq!(revealed, Some(Vec::new()), "the active vfs editor reveals no local path");
    // A folder the provider listed, with nothing at its path on the disk.
    workbench.update(cx, |workbench, _| workbench.folder.as_ref().unwrap().set_provider_children(vfs.clone(), Ok(vec![("d".into(), files::DIRECTORY)])));
    select(&workbench, &vfs.join("d"), cx);
    let context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!((&context["explorerResourceIsFolder"], &context["resource"]), (&json!(true), &json!(format!("{}/d", uri.to_string(false)))));
    // Not moveable to the trash: Delete Permanently, not Delete.
    workbench.update_in(cx, |workbench, window, cx| workbench.show_explorer_context_menu(Some(&vfs.join("d")), point(px(0.), px(0.)), window, cx));
    let folder_menu = ["New File...", "New Folder...", "Open in Images Preview", "---", "Find in Folder...", "---", "Open Timeline", "---", "Cut", "Copy", "(Paste)", "---", "Copy Path", "Copy Relative Path", "---", "Rename...", "Delete Permanently"];
    assert_eq!(menu_titles(&workbench, cx), folder_menu);
    cx.simulate_keystrokes("escape");
    select(&workbench, &vfs, cx);

    let notified = |cx: &mut VisualTestContext| workbench.update(cx, |workbench, _| workbench.notifications.model.items.drain(..).map(|item| item.message.raw).collect::<Vec<_>>());
    run(&workbench, "workbench.action.openImagesInCarousel", cx);
    assert_eq!(notified(cx), ["Could not read folder contents."], "the selected root");
    workbench.update_in(cx, |workbench, window, cx| {
        let tree = workbench.folder.as_mut().unwrap();
        tree.selected.clear();
        tree.focused = None;
        drop(workbench.execute_command("workbench.action.openImagesInCarousel", vec![uri.to_json()], window, cx));
    });
    assert_eq!(notified(cx), ["Could not read folder contents."], "the root's URI as the argument");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.openImagesInCarousel", Vec::new(), window, cx)));
    assert_eq!(notified(cx), ["Could not read folder contents."], "no selection: the first root");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// imageCarousel.contribution.ts `OpenImagesInCarouselFromExplorerAction`: with nothing selected it opens the media of
/// the first root, a `file` folder read from the disk.
#[gpui::test]
fn the_carousel_of_no_selection_opens_the_media_of_the_first_file_root(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("carousel-first-root", cx);
    std::fs::write(dir.join("p.png"), "").unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        let tree = workbench.folder.as_mut().unwrap();
        tree.selected.clear();
        tree.focused = None;
        drop(workbench.execute_command("workbench.action.openImagesInCarousel", Vec::new(), window, cx));
    });
    cx.run_until_parked();
    let notified = workbench.update(cx, |workbench, _| workbench.notifications.model.items.drain(..).map(|item| item.message.raw).collect::<Vec<_>>());
    assert_eq!(notified, Vec::<String>::new(), "the folder's one image opens, with no error and no `No images found`");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Regression for #359: repeated `key_context` calls while an Explorer row stays focused must reuse the cached
/// rows snapshot without walking the filesystem (`read_dir` or `metadata`), and still update on tree or disk changes.
#[gpui::test]
fn key_context_reuses_cached_explorer_rows_without_disk_reads(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-key-context-cache", cx);
    std::fs::create_dir_all(dir.join("a/b/c")).unwrap();
    std::fs::write(dir.join("a/b/c/deep.txt"), "hello").unwrap();

    workbench.update(cx, |workbench, _| {
        let tree = workbench.folder.as_mut().unwrap();
        tree.toggle(&dir.join("a"));
        tree.set_selection(&dir.join("a/b/c"));
    });
    cx.run_until_parked();

    let keys = |context: &crate::contextkey::KeyContext| {
        [
            "treeElementCanCollapse",
            "treeElementCanExpand",
            "treeElementHasChild",
            "treeElementHasParent",
            "explorerResourceIsFolder",
            "explorerViewletCompressedFocus",
            "explorerViewletCompressedFirstFocus",
            "explorerViewletCompressedLastFocus",
        ]
        .map(|key| context.get(key).cloned())
    };

    let first = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(
        keys(&first),
        [
            Some(json!(true)),
            Some(json!(false)),
            Some(json!(true)),
            Some(json!(false)),
            Some(json!(true)),
            Some(json!(true)),
            Some(json!(false)),
            Some(json!(true)),
        ]
    );

    let disk_reads_before = crate::explorer::DISK_READS.with(std::cell::Cell::get);
    let second = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    let disk_reads_after = crate::explorer::DISK_READS.with(std::cell::Cell::get);
    assert_eq!(keys(&second), keys(&first));
    assert_eq!(disk_reads_after, disk_reads_before, "a second key_context call must do zero disk reads");

    // Focusing a file inside the expanded tree updates the cached focused row once, then reuses it with zero disk reads.
    workbench.update(cx, |workbench, _| workbench.folder.as_mut().unwrap().set_selection(&dir.join("a/b/c/deep.txt")));
    let file_context = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(file_context.get("explorerResourceIsFolder"), Some(&json!(false)));
    assert_eq!(file_context.get("treeElementHasParent"), Some(&json!(true)));
    assert_eq!(file_context.get("explorerViewletCompressedFocus"), Some(&json!(false)));
    let reads_after_file_first = crate::explorer::DISK_READS.with(std::cell::Cell::get);
    let file_context_second = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    let reads_after_file_second = crate::explorer::DISK_READS.with(std::cell::Cell::get);
    assert_eq!(keys(&file_context_second), keys(&file_context));
    assert_eq!(reads_after_file_second, reads_after_file_first, "repeated key_context calls on a focused file must do zero disk reads");

    // Collapsing the compact folder invalidates the cache so key_context reflects the new expand state immediately.
    workbench.update(cx, |workbench, _| {
        let tree = workbench.folder.as_mut().unwrap();
        tree.set_selection(&dir.join("a/b/c"));
        tree.toggle(&dir.join("a/b/c"));
    });
    let collapsed = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(collapsed.get("treeElementCanCollapse"), Some(&json!(false)));
    assert_eq!(collapsed.get("treeElementCanExpand"), Some(&json!(true)));
    assert_eq!(collapsed.get("treeElementHasChild"), Some(&json!(false)));

    // A watcher notification invalidates the cache so disk changes are picked up on the next key_context call.
    std::fs::write(dir.join("a/b/side.txt"), "x").unwrap();
    workbench.update(cx, |workbench, cx| {
        workbench.files_changed(vec![files::watcher::Change { path: dir.join("a/b/side.txt"), kind: files::watcher::ChangeType::Added }], cx);
    });
    workbench.update(cx, |workbench, _| workbench.folder.as_mut().unwrap().set_selection(&dir.join("a/b")));
    let after_watch = workbench.update_in(cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(after_watch.get("explorerViewletCompressedFocus"), Some(&json!(true)));

    std::fs::remove_dir_all(&dir).unwrap();
}

/// The focused item's available editors (`explorerResourceAvailableEditorIds`), resolved and read several times.
fn editor_ids(workbench: &gpui::Entity<Workbench>, reads: usize, cx: &mut VisualTestContext) -> (Vec<serde_json::Value>, usize) {
    workbench.update_in(cx, |workbench, window, _| {
        let before = workbench.explorer.editor_ids_lookups.get();
        let ids = (0..reads).map(|_| workbench.key_context(window)["explorerResourceAvailableEditorIds"].clone()).collect();
        (ids, workbench.explorer.editor_ids_lookups.get() - before)
    })
}

/// explorerView.ts `setContextKeys` asks the editor resolver for the focused item's editors when the focus moves
/// (`onFocusChanged`), not on every read of the keys: a frame takes the key context about ten times.
#[gpui::test]
fn the_focused_item_s_editors_are_resolved_once_per_focus(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-editor-ids-once", cx);
    for item in ["a.txt", "sub", "a.txt"] {
        select(&workbench, &dir.join(item), cx);
        let (ids, lookups) = editor_ids(&workbench, 5, cx);
        assert_eq!(ids, vec![json!("default"); 5], "{item}");
        assert!(lookups <= 1, "{item}: {lookups} lookups for 5 reads of one focus");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// explorerView.ts `onContextMenu` sets the keys again before the menu shows: an editor registered while the item kept
/// the focus is in the menu's `explorerResourceAvailableEditorIds`.
#[gpui::test]
fn the_context_menu_resolves_the_focused_item_s_editors_again(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-editor-ids-menu", cx);
    let file = dir.join("a.txt");
    select(&workbench, &file, cx);
    assert_eq!(editor_ids(&workbench, 1, cx).0, [json!("default")]);
    let editor = json!({ "id": "test.textEditor", "displayName": "Test Text Editor", "providerDisplayName": "Test", "selector": [{ "filenamePattern": "*.txt" }], "priority": { "editor": "option", "diff": "option" } });
    workbench.update(cx, |workbench, _| {
        workbench.profile_storage.lock().unwrap().set("memento/customEditors", json!({ "editors": [editor] }).to_string());
        workbench.restore_custom_editors_memento();
    });
    workbench.update_in(cx, |workbench, window, cx| workbench.show_explorer_context_menu(Some(&file), gpui::Point::default(), window, cx));
    assert_eq!(editor_ids(&workbench, 1, cx).0, [json!("default,test.textEditor")]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// listService.ts `ResourceNavigator.onPointer` (rscode#1208): a middle click on a file opens it pinned and keeps the
/// focus in the Explorer.
#[gpui::test]
fn a_middle_click_opens_the_file_pinned_and_keeps_the_focus(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = explorer("explorer-middle-click", cx);
    let file_row = point(px(120.), px(129.));
    cx.simulate_mouse_down(file_row, MouseButton::Middle, Modifiers::none());
    cx.simulate_mouse_up(file_row, MouseButton::Middle, Modifiers::none());
    cx.run_until_parked();
    let active = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| (editor.document().path.clone(), editor.preview)));
    assert_eq!(active, Some((dir.join("a.txt"), false)), "open and pinned");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().unwrap().selected.clone()), [dir.join("a.txt")]);
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.explorer.focus.is_focused(window)), "the Explorer keeps the focus");
}
