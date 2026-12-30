use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};

use super::LOCAL_HISTORY_SCHEME;
use crate::editor::uri_string;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::local_history;
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::readonly::Readonly;

/// A folder holding `notes.txt`, opened in a workbench, and the file's path.
fn open<'a>(cx: &'a mut TestAppContext, name: &str) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext, PathBuf) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-local-history-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The user data beside the folder, as in the app: history written into it would show in the explorer undrawn.
    std::fs::create_dir_all(dir.join("folder")).unwrap();
    let file = dir.join("folder/notes.txt");
    std::fs::write(&file, "saved").unwrap();
    let workspace = config::workspace::Workspace::folder(dir.join("folder"));
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.watch_editor_focus(window, cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), dir.join("User/keybindings.json"));
        workbench.open_file(file.clone(), true, window, cx);
        workbench
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (workbench, cx, file)
}

fn run(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, command: &str) {
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command(command, vec![], window, cx));
    cx.run_until_parked();
}

fn history_home(file: &Path) -> PathBuf {
    test_dir(file).join("User/History")
}

fn test_dir(file: &Path) -> &Path {
    file.parent().unwrap().parent().unwrap()
}

/// Creates one entry named `source` through Create Entry and returns the file's entries.
fn create_entry(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, file: &Path, source: &str) -> Vec<local_history::Entry> {
    run(workbench, cx, "workbench.action.localHistory.create");
    cx.simulate_input(source);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let folder = local_history::entries_folder(&history_home(file), &uri_string("file", file));
    local_history::read_entries(&folder).unwrap()
}

#[gpui::test]
fn find_entry_to_restore_compares_the_entry_with_the_file(cx: &mut TestAppContext) {
    let (workbench, cx, file) = open(cx, "find");
    let entries = create_entry(&workbench, cx, &file, "Before refactor");
    assert_eq!(entries.iter().map(|entry| entry.source.as_deref()).collect::<Vec<_>>(), [Some("Before refactor")]);

    std::fs::write(&file, "changed").unwrap();
    run(&workbench, cx, "workbench.action.localHistory.restoreViaPicker");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let date = local_history::date_label(entries[0].timestamp);
    workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().expect("a diff editor");
        assert_eq!(diff.label.as_deref(), Some(&*format!("notes.txt (Before refactor \u{2022} {date}) \u{2194} notes.txt")));
        assert_eq!(diff.original.scheme, LOCAL_HISTORY_SCHEME);
        assert_eq!(diff.modified.scheme, "file");
        let original = workbench.editors.model(LOCAL_HISTORY_SCHEME, &diff.original.path).unwrap();
        assert_eq!(original.document().lines, ["saved"]);
        assert_eq!(original.document().name(), "notes.txt");
        assert_eq!(workbench.readonly(LOCAL_HISTORY_SCHEME, &diff.original.path), Some(Readonly::Provider));
    });
    std::fs::remove_dir_all(test_dir(&file)).unwrap();
}

#[gpui::test]
fn the_timeline_lists_the_entries_and_their_commands_run(cx: &mut TestAppContext) {
    let (workbench, cx, file) = open(cx, "timeline");
    create_entry(&workbench, cx, &file, "First");
    std::fs::write(&file, "second").unwrap();
    let entries = create_entry(&workbench, cx, &file, "Second");
    let uri = crate::editor::uri_value("file", &file);
    let timeline = workbench.read_with(cx, |workbench, _| workbench.local_history_timeline(&uri));
    let labels: Vec<_> = timeline.items.iter().map(|item| (item.label.as_str(), item.context_value.as_deref(), item.handle.as_str())).collect();
    // timelineService.ts sorts newest first.
    assert_eq!(labels, [("Second", Some("localHistory:item"), &*entries[1].id), ("First", Some("localHistory:item"), &*entries[0].id)]);
    assert_eq!(timeline.items[0].command.as_ref().unwrap()["id"], "_workbench.diff");
    assert_eq!(timeline.items[0].theme_icon, Some(("circle-outline".into(), None)));

    let date = local_history::format_date(entries[1].timestamp);
    assert_eq!(timeline.items[0].tooltip.as_deref(), Some(&*format!("$(history) {date}\n\nSecond")));

    let item = |handle: &str| serde_json::json!({ "handle": handle, "source": "timeline.localHistory", "uri": uri });
    let second = item(&entries[1].id);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.localHistory.compareWithPrevious", vec![second.clone()], window, cx)));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().expect("a diff editor");
        let text = |path| workbench.editors.model(LOCAL_HISTORY_SCHEME, path).unwrap().document().lines.clone();
        assert_eq!((text(&diff.original.path), text(&diff.modified.path)), (vec!["saved".to_string()], vec!["second".to_string()]));
    });

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.localHistory.rename", vec![second.clone()], window, cx)));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-a"));
    cx.simulate_input("Renamed");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let folder = local_history::entries_folder(&history_home(&file), &uri_string("file", &file));
    let sources = || local_history::read_entries(&folder).unwrap().into_iter().map(|entry| entry.source.unwrap_or_default()).collect::<Vec<_>>();
    assert_eq!(sources(), ["First", "Renamed"]);
    std::fs::remove_dir_all(test_dir(&file)).unwrap();
}

/// localHistoryTimeline.ts `provideTimeline`: a resource of an extension's file system provider shows the entries of
/// the `file` resource of its path; a scheme with no provider shows none.
#[gpui::test]
fn a_file_system_provider_resource_shows_the_entries_of_its_file(cx: &mut TestAppContext) {
    let (workbench, cx, file) = open(cx, "provider");
    create_entry(&workbench, cx, &file, "First");
    let uri = serde_json::json!({ "scheme": "memfs", "authority": "", "path": file.to_string_lossy() });
    let labels = |workbench: &Workbench| workbench.local_history_timeline(&uri).items.into_iter().map(|item| item.label).collect::<Vec<_>>();
    assert!(workbench.read_with(cx, |workbench, _| labels(workbench)).is_empty());

    let request = exthost::session::ForwardedRequest { req: 1, proxy: "workbench", method: "fileSystemProviderChanged".into(), args: vec![serde_json::json!("memfs"), serde_json::json!(true)] };
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_host_request(request, window, cx)));
    assert_eq!(workbench.read_with(cx, |workbench, _| labels(workbench)), ["First"]);
    std::fs::remove_dir_all(test_dir(&file)).unwrap();
}

/// workingCopyHistoryTracker.ts `resolveSourceFromUndoRedo`: a save after typing is "File Saved" (two merge into one
/// entry), a save with an undone edit still to redo is "Undo / Redo".
#[gpui::test]
fn a_save_after_an_undo_is_an_undo_redo_entry(cx: &mut TestAppContext) {
    let (workbench, cx, file) = open(cx, "undo-redo-source");
    for (input, undo) in [("a", false), ("b", false), ("", true), ("c", false)] {
        cx.simulate_input(input);
        if undo {
            run(&workbench, cx, "undo");
        }
        run(&workbench, cx, "workbench.action.files.save");
    }
    let folder = local_history::entries_folder(&history_home(&file), &uri_string("file", &file));
    let sources = local_history::read_entries(&folder).unwrap().into_iter().map(|entry| entry.source).collect::<Vec<_>>();
    assert_eq!(sources, [None, Some("undoRedo.source".to_owned()), None]);
    std::fs::remove_dir_all(test_dir(&file)).unwrap();
}

/// workingCopyHistoryTracker.ts `resolveSourceFromUndoRedo`: a save after a labelled bulk edit (rename.ts
/// `undoredo.rename`, codeAction.ts `undoredo.codeAction`) or a plain one ("Workspace Edit") is named by its label.
#[gpui::test]
fn a_save_after_a_workspace_edit_is_named_by_its_label(cx: &mut TestAppContext) {
    let (workbench, cx, file) = open(cx, "workspace-edit-source");
    let uri = serde_json::json!({ "scheme": "file", "path": file.to_string_lossy() });
    for label in [Some("Renaming saved to kept"), None] {
        let edit = serde_json::json!([{ "resource": uri, "textEdit": { "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 1 }, "text": "x" } }]);
        workbench.update(cx, |workbench, cx| workbench.apply_workspace_text_edits(&edit, &serde_json::json!([]), files::operations::new_undo_group(), label, cx)).unwrap();
        run(&workbench, cx, "workbench.action.files.save");
    }
    let folder = local_history::entries_folder(&history_home(&file), &uri_string("file", &file));
    let sources = local_history::read_entries(&folder).unwrap().into_iter().map(|entry| entry.source).collect::<Vec<_>>();
    assert_eq!(sources, [Some("Renaming saved to kept".to_owned()), Some("Workspace Edit".to_owned())]);
    std::fs::remove_dir_all(test_dir(&file)).unwrap();
}

#[gpui::test]
fn local_history_diff_reorders_arguments_and_preserves_a_named_entry(cx: &mut TestAppContext) {
    let (workbench, cx, file) = open(cx, "localized-diff");
    let entries = create_entry(&workbench, cx, &file, "Version {2}");
    let _pack = crate::nls::test_pack::set(serde_json::json!({
        "vs/workbench/contrib/localHistory/browser/localHistoryCommands": {
            "localHistoryCompareToFileEditorLabel": "{3} ↔ {1} ({0})"
        }
    }));
    workbench.read_with(cx, |workbench, _| {
        let args = workbench.diff_with_file_arguments(&("file".into(), file.clone()), &entries[0], serde_json::Value::Null);
        assert_eq!(args[2], "notes.txt ↔ Version {2} (notes.txt)");
    });
    std::fs::remove_dir_all(test_dir(&file)).unwrap();
}
