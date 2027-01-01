use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use exthost::scan::scan_extension;
use files::watcher::{Change, ChangeType};
use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;

use crate::editor::Position;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;

/// A workbench over a temp folder whose user settings are `user_settings`.
fn workbench_in<'a>(name: &str, user_settings: &str, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-text-files-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), user_settings).unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    let settings = Arc::new(Mutex::new(settings));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.skip_dialogs = true;
        workbench
    });
    (dir, workbench, cx)
}

/// Removes `dir`, which holds the workspace's folders, and tells the workbench what its file watcher would: each folder
/// inside `dir` deleted (`coalesce` drops the deletes below a deleted folder). A test that cleans up while the window
/// still draws leaves no explorer showing files the disk no longer has.
pub(in crate::workbench) fn remove_workspace_from_disk(workbench: &gpui::Entity<Workbench>, dir: &Path, cx: &mut VisualTestContext) {
    std::fs::remove_dir_all(dir).unwrap();
    workbench.update(cx, |workbench, cx| {
        let folders = workbench.workspace().map(|workspace| workspace.folders.iter().map(|folder| folder.fs_path().to_path_buf()).collect::<Vec<_>>()).unwrap_or_default();
        let changes = folders.into_iter().filter(|folder| folder.starts_with(dir)).map(|path| Change { path, kind: ChangeType::Deleted }).collect();
        workbench.files_changed(changes, cx);
    });
}

fn run(workbench: &gpui::Entity<Workbench>, id: &str, args: Vec<serde_json::Value>, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(id, args, window, cx)));
    cx.run_until_parked();
}

fn open(workbench: &gpui::Entity<Workbench>, path: &Path, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(path.to_path_buf(), true, window, cx));
}

fn type_text(workbench: &gpui::Entity<Workbench>, text: &str, cx: &mut VisualTestContext) {
    run(workbench, "type", vec![json!({ "text": text })], cx);
}

fn active_text(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> (String, bool) {
    workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        (editor.document().lines.join("\n"), editor.is_dirty())
    })
}

#[gpui::test]
fn new_untitled_files_are_named_by_their_first_line(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("untitled", "{}", cx);
    run(&workbench, "workbench.action.files.newUntitledFile", Vec::new(), cx);
    run(&workbench, "workbench.action.files.newUntitledFile", Vec::new(), cx);
    let names = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|editor| workbench.editor_name(editor)).collect::<Vec<_>>());
    assert_eq!(names(cx), ["Untitled-1", "Untitled-2"]);
    type_text(&workbench, "  hello   world", cx);
    assert_eq!(names(cx), ["Untitled-1", "hello world"]);
    std::fs::write(dir.join("User/settings.json"), r#"{ "workbench.editor.untitled.labelFormat": "name" }"#).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    assert_eq!(names(cx), ["Untitled-1", "Untitled-2"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn an_untitled_file_with_a_path_saves_as_that_file_in_its_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("save-as", "{}", cx);
    let target = dir.join("new.txt");
    let uri = json!({ "scheme": "untitled", "path": target.to_string_lossy() });
    workbench.update_in(cx, |workbench, window, cx| workbench.api_open_editor(&[uri], window, cx)).unwrap();
    type_text(&workbench, "abc", cx);
    run(&workbench, "workbench.action.files.save", Vec::new(), cx);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "abc");
    let (schemes, cursor, dirty) = workbench.read_with(cx, |workbench, _| {
        let schemes: Vec<String> = workbench.editors.editors.iter().chain(&workbench.editors.models).map(|editor| editor.document().scheme.clone()).collect();
        let editor = workbench.editors.active().unwrap();
        (schemes, editor.selection().head, editor.is_dirty())
    });
    assert_eq!(schemes, ["file"], "the untitled model is gone, the file's shows in its place");
    assert_eq!(cursor, Position::new(0, 3), "the cursor stays where it was");
    assert!(!dirty);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn revert_reads_the_file_again_without_writing_it(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("revert", "{}", cx);
    let file = dir.join("a.txt");
    std::fs::write(&file, "one\ntwo").unwrap();
    open(&workbench, &file, cx);
    type_text(&workbench, "x", cx);
    let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
    run(&workbench, "workbench.action.files.revert", Vec::new(), cx);
    assert_eq!(active_text(&workbench, cx), ("one\ntwo".to_string(), false));
    assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), modified, "a revert does not write the file");
    run(&workbench, "undo", Vec::new(), cx);
    assert_eq!(active_text(&workbench, cx), ("xone\ntwo".to_string(), true), "updateModel is one undoable edit");
    std::fs::remove_dir_all(dir).unwrap();
}

fn write_initial_version(path: &Path) {
    std::fs::write(path, "one").unwrap();
    // Make the external write strictly newer even on a file system with coarse timestamps.
    let file = std::fs::File::options().write(true).open(path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_600_000_000)).unwrap();
}

fn assert_save_conflict(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) {
    let actions = workbench.read_with(cx, |workbench, _| {
        workbench.notifications.model.items.iter().flat_map(|item| &item.primary).map(|action| action.label.clone()).collect::<Vec<_>>()
    });
    assert_eq!(actions, ["Compare", "Overwrite"]);
}

#[gpui::test]
fn saving_a_file_first_opened_in_a_diff_detects_an_external_change(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("diff-save-conflict", "{}", cx);
    let original = dir.join("original.txt");
    let file = dir.join("working.txt");
    std::fs::write(&original, "base").unwrap();
    write_initial_version(&file);
    let uri = crate::editor::uri_value("file", &file);
    run(&workbench, "_workbench.diff", vec![crate::editor::uri_value("file", &original), uri.clone()], cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active_diff().is_some()));
    type_text(&workbench, "local-", cx);
    assert_eq!(active_text(&workbench, cx), ("local-one".into(), true));

    std::fs::write(&file, "changed elsewhere").unwrap();
    run(&workbench, "workbench.action.files.save", Vec::new(), cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed elsewhere");
    assert_save_conflict(&workbench, cx);
    assert_eq!(active_text(&workbench, cx), ("local-one".into(), true));
    run(&workbench, "workbench.files.action.saveIgnoreModifiedSince", vec![uri], cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "local-one");
    assert_eq!(std::fs::read_to_string(&original).unwrap(), "base");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The host sends the bytes of a `vscode-userdata` file along; its stat must still be kept (`try_open_document`: not on Windows).
#[cfg(not(windows))]
#[gpui::test]
fn saving_a_user_data_file_opened_by_the_host_detects_an_external_change(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("user-data-save-conflict", "{}", cx);
    let file = dir.join("User/snippets.json");
    write_initial_version(&file);
    let uri = crate::editor::uri_value("vscode-userdata", &file);
    workbench.update(cx, |workbench, cx| {
        workbench.try_open_document(&uri, &json!({}), &json!(b"one"), false, cx).unwrap();
        let edits = json!([{ "resource": uri, "textEdit": { "text": "local-one" } }]);
        workbench.apply_workspace_text_edits(&edits, &json!([]), files::operations::new_undo_group(), None, cx).unwrap();
    });
    std::fs::write(&file, "changed elsewhere").unwrap();
    run(&workbench, "workbench.files.action.saveModel", vec![uri], cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed elsewhere");
    assert_save_conflict(&workbench, cx);
    std::fs::remove_dir_all(dir).unwrap();
}

#[cfg(not(windows))]
#[gpui::test]
fn saving_after_a_provider_save_compares_with_the_version_it_wrote(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("user-data-provider-save", "{}", cx);
    let file = dir.join("User/snippets.json");
    write_initial_version(&file);
    let uri = crate::editor::uri_value("vscode-userdata", &file);
    let edit = |text: &str, workbench: &mut Workbench, cx: &mut gpui::Context<Workbench>| {
        let edits = json!([{ "resource": uri, "textEdit": { "text": text } }]);
        workbench.apply_workspace_text_edits(&edits, &json!([]), files::operations::new_undo_group(), None, cx).unwrap();
    };
    workbench.update(cx, |workbench, cx| {
        workbench.try_open_document(&uri, &json!({}), &json!(b"one"), false, cx).unwrap();
        edit("saved by the provider", workbench, cx);
        std::fs::write(&file, "saved by the provider").unwrap();
        workbench.provider_saved(&uri, cx).unwrap();
        edit("local", workbench, cx);
    });
    run(&workbench, "workbench.files.action.saveModel", vec![uri.clone()], cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "local");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The provider ignores a `vscode-userdata` query, which the model's path keeps.
#[gpui::test]
fn a_user_data_file_with_a_query_opens_with_the_providers_bytes(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("user-data-query", "{}", cx);
    let mut uri = crate::editor::uri_value("vscode-userdata", &dir.join("User/snippets.json"));
    uri["query"] = json!("v=1");
    let lines = workbench.update(cx, |workbench, cx| {
        workbench.try_open_document(&uri, &json!({}), &json!(b"one"), false, cx).unwrap();
        let (scheme, path) = crate::workbench::host_requests::uri_parts(&uri).unwrap();
        workbench.editors.model(scheme, &path).unwrap().document().lines.join("\n")
    });
    assert_eq!(lines, "one");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn saving_after_reopening_with_an_encoding_compares_with_the_file_read_then(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("encoding-save-stat", "{}", cx);
    let file = dir.join("a.txt");
    write_initial_version(&file);
    let uri = crate::editor::uri_value("file", &file);
    workbench.update(cx, |workbench, cx| workbench.try_open_document(&uri, &json!({}), &json!(null), false, cx).unwrap());
    std::fs::write(&file, "changed elsewhere").unwrap();
    workbench.update(cx, |workbench, cx| {
        workbench.try_open_document(&uri, &json!({ "encoding": "iso88591" }), &json!(null), false, cx).unwrap();
        let edits = json!([{ "resource": uri, "textEdit": { "text": "local" } }]);
        workbench.apply_workspace_text_edits(&edits, &json!([]), files::operations::new_undo_group(), None, cx).unwrap();
    });
    run(&workbench, "workbench.files.action.saveModel", vec![uri], cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "local");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn saving_a_workspace_edit_to_a_closed_file_detects_an_external_change(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("workspace-edit-save-conflict", "{}", cx);
    let file = dir.join("closed.txt");
    write_initial_version(&file);
    let uri = crate::editor::uri_value("file", &file);
    let edits = json!([{ "resource": uri, "textEdit": { "text": "local-one" } }]);
    workbench.update(cx, |workbench, cx| {
        workbench.apply_workspace_text_edits(&edits, &json!([]), files::operations::new_undo_group(), None, cx).unwrap();
    });
    std::fs::write(&file, "changed elsewhere").unwrap();
    run(&workbench, "workbench.files.action.saveModel", vec![uri.clone()], cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed elsewhere");
    assert_save_conflict(&workbench, cx);
    run(&workbench, "workbench.files.action.saveIgnoreModifiedSince", vec![uri], cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "local-one");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_file_changed_on_disk_fails_the_save_until_overwrite(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("conflict", "{}", cx);
    let file = dir.join("a.txt");
    std::fs::write(&file, "one").unwrap();
    open(&workbench, &file, cx);
    type_text(&workbench, "x", cx);
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&file, "changed elsewhere").unwrap();
    run(&workbench, "workbench.action.files.save", Vec::new(), cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed elsewhere");
    let message = workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.first().map(|item| (item.message.text(), item.primary.iter().map(|action| action.label.clone()).collect::<Vec<_>>())));
    let expected = "Failed to save 'a.txt': The content of the file is newer. Please compare your version with the file contents or overwrite the content of the file with your changes.";
    assert_eq!(message, Some((expected.to_string(), vec!["Compare".to_string(), "Overwrite".to_string()])));
    let uri = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().uri());
    run(&workbench, "workbench.files.action.saveIgnoreModifiedSince", vec![uri], cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "xone");
    assert!(workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.is_empty()), "the message closes once the model saves");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Compare opens the file on disk against the model with the help message; Save again from there shows the help,
/// the title's accept action overwrites the file, reopens the file's editor and closes the conflict editor.
#[gpui::test]
fn compare_opens_the_save_conflict_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("conflict-compare", "{}", cx);
    let file = dir.join("a.txt");
    std::fs::write(&file, "one").unwrap();
    open(&workbench, &file, cx);
    type_text(&workbench, "x", cx);
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&file, "changed elsewhere").unwrap();
    run(&workbench, "workbench.action.files.save", Vec::new(), cx);
    let uri = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().uri());
    run(&workbench, "workbench.files.action.resolveConflict", vec![uri.clone()], cx);
    let messages = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().map(|item| item.message.text()).collect::<Vec<_>>());
    let help = super::super::save_conflict::CONFLICT_EDITOR_HELP.to_string();
    assert_eq!(messages(cx), [help.clone()], "the help replaces the save error of the same model");
    workbench.update_in(cx, |workbench, window, cx| {
        let diff = workbench.editors.active_diff().expect("the conflict editor");
        assert_eq!(diff.label.as_deref(), Some("a.txt (in file) \u{2194} a.txt (in KnoxCoder) - Resolve save conflict"));
        assert_eq!((diff.original.scheme.as_str(), diff.modified.scheme.as_str()), ("conflictResolution", "file"));
        let original = workbench.editors.model("conflictResolution", &file).unwrap();
        assert_eq!(original.document().lines.join("\n"), "changed elsewhere");
        assert_eq!(workbench.key_context(window).get("saveConflictResolutionContext"), Some(&json!(true)));
        let _ = cx;
    });
    run(&workbench, "workbench.action.files.save", Vec::new(), cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "changed elsewhere");
    assert!(messages(cx).iter().all(|message| *message == help), "a save from the conflict editor shows the help again");
    run(&workbench, "workbench.files.action.acceptLocalChanges", vec![uri], cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "xone");
    assert!(messages(cx).is_empty());
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.editors.active_diff().is_none(), "the conflict editor closed");
        assert_eq!(workbench.editors.active().unwrap().document().scheme, "file");
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn reverting_a_user_data_conflict_reopens_the_user_data_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("conflict-user-data", "{}", cx);
    let file = dir.join("User/settings.json");
    workbench.update_in(cx, |workbench, window, cx| workbench.open_disk_resource("vscode-userdata", file.clone(), true, window, cx));
    type_text(&workbench, "x", cx);
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&file, "{ \"a\": 1 }").unwrap();
    run(&workbench, "workbench.action.files.save", Vec::new(), cx);
    let uri = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().uri());
    run(&workbench, "workbench.files.action.resolveConflict", vec![uri.clone()], cx);
    run(&workbench, "workbench.files.action.revertLocalChanges", vec![uri], cx);
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.editors.active_diff().is_none(), "the conflict editor closed");
        let document = workbench.editors.active().unwrap().document();
        assert_eq!((document.scheme.as_str(), document.lines.join("\n")), ("vscode-userdata", "{ \"a\": 1 }".to_string()));
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn save_without_formatting_skips_the_save_participants(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("without-formatting", r#"{ "files.trimTrailingWhitespace": true }"#, cx);
    let file = dir.join("a.txt");
    std::fs::write(&file, "one").unwrap();
    open(&workbench, &file, cx);
    run(&workbench, "cursorEnd", Vec::new(), cx);
    type_text(&workbench, "  ", cx);
    run(&workbench, "workbench.action.files.saveWithoutFormatting", Vec::new(), cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one  ");
    type_text(&workbench, " ", cx);
    run(&workbench, "workbench.action.files.save", Vec::new(), cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn clean_models_follow_their_file_and_deleted_files_orphan_them(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("on-disk", "{}", cx);
    let file = dir.join("a.txt");
    std::fs::write(&file, "one").unwrap();
    open(&workbench, &file, cx);
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&file, "two\nlines").unwrap();
    let changed = |kind| vec![Change { path: file.clone(), kind }];
    workbench.update(cx, |workbench, cx| {
        workbench.editors.editors[0].preview = true;
        workbench.files_changed(changed(ChangeType::Updated), cx);
        assert!(workbench.editors.editors[0].preview, "only a dirty editor is pinned");
    });
    assert_eq!(active_text(&workbench, cx), ("two\nlines".to_string(), false));

    // textFileEditorModelManager.ts: never reload dirty models.
    run(&workbench, "cursorTop", Vec::new(), cx);
    type_text(&workbench, "x", cx);
    std::fs::write(&file, "three").unwrap();
    workbench.update(cx, |workbench, cx| workbench.files_changed(changed(ChangeType::Updated), cx));
    assert_eq!(active_text(&workbench, cx), ("xtwo\nlines".to_string(), true));

    std::fs::remove_file(&file).unwrap();
    workbench.update(cx, |workbench, cx| workbench.files_changed(changed(ChangeType::Deleted), cx));
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.text_files.orphaned.contains(&file)));
    std::fs::write(&file, "back").unwrap();
    workbench.update(cx, |workbench, cx| workbench.files_changed(changed(ChangeType::Added), cx));
    assert!(workbench.read_with(cx, |workbench, _| !workbench.text_files.orphaned.contains(&file)));
    std::fs::remove_dir_all(dir).unwrap();
}

/// editorGroupView.ts `onDidChangeEditorDirty`: each group pins its editor of the file.
#[gpui::test]
fn an_edit_pins_the_preview_editors_of_every_group(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("preview-groups", "{}", cx);
    let file = dir.join("a.txt");
    std::fs::write(&file, "one").unwrap();
    open(&workbench, &file, cx);
    run(&workbench, "workbench.action.splitEditor", Vec::new(), cx);
    workbench.update(cx, |workbench, _| workbench.editors.all_tabs_mut().for_each(|editor| editor.preview = true));
    type_text(&workbench, "x", cx);
    let previews = workbench.update(cx, |workbench, _| workbench.editors.all_tabs_mut().map(|editor| editor.preview).collect::<Vec<_>>());
    assert_eq!(previews, [false, false]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn files_associations_change_the_language_of_models_without_a_picked_one(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("associations", "{}", cx);
    let (a, b) = (dir.join("a.foo"), dir.join("b.foo"));
    std::fs::write(&a, "a").unwrap();
    std::fs::write(&b, "b").unwrap();
    open(&workbench, &a, cx);
    open(&workbench, &b, cx);
    workbench.update(cx, |workbench, cx| workbench.set_active_language("plaintext", cx));
    std::fs::write(dir.join("User/settings.json"), r#"{ "files.associations": { "*.foo": "markdown" } }"#).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    let languages = workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|editor| editor.document().language_id.clone()).collect::<Vec<_>>());
    assert_eq!(languages, ["markdown", "plaintext"], "b's language was picked");
    std::fs::remove_dir_all(dir).unwrap();
}

/// textFileEditorModel.ts `onDidChangeFilesAssociation` fires for every model of the manager, whichever group shows it.
#[gpui::test]
fn files_associations_change_the_language_of_a_model_in_another_group(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("associations-other-group", "{}", cx);
    let a = dir.join("a.foo");
    std::fs::write(&a, "a").unwrap();
    open(&workbench, &a, cx);
    crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
    std::fs::write(dir.join("User/settings.json"), r#"{ "files.associations": { "*.foo": "markdown" } }"#).unwrap();
    workbench.update(cx, |workbench, cx| workbench.reload_changed_settings_files(cx));
    let language = workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &a).unwrap().document().language_id.clone());
    assert_eq!(language, "markdown");
    std::fs::remove_dir_all(dir).unwrap();
}

/// textFileEditorModelManager.ts keeps a model while an editor of any group holds it: its picked language and orphan
/// mark stay when its only editor is in another group.
#[gpui::test]
fn a_model_in_another_group_keeps_its_picked_language_and_orphan_mark(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("model-state-other-group", "{}", cx);
    let a = dir.join("a.txt");
    std::fs::write(&a, "a").unwrap();
    open(&workbench, &a, cx);
    workbench.update(cx, |workbench, _| {
        workbench.text_files.preferred_languages.insert(("file".into(), a.clone()));
        workbench.text_files.orphaned.insert(a.clone());
    });
    crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
    let kept = workbench.read_with(cx, |workbench, _| (workbench.text_files.preferred_languages.contains(&("file".into(), a.clone())), workbench.text_files.orphaned.contains(&a)));
    assert_eq!(kept, (true, true));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_write_locked_file_saves_after_overwrite(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("locked", "{}", cx);
    let file = dir.join("a.txt");
    std::fs::write(&file, "one").unwrap();
    let mut permissions = std::fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&file, permissions).unwrap();
    open(&workbench, &file, cx);
    type_text(&workbench, "x", cx);
    run(&workbench, "workbench.action.files.save", Vec::new(), cx);
    let message = workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.first().map(|item| (item.message.text(), item.primary.iter().map(|action| action.label.clone()).collect::<Vec<_>>())));
    let expected = "Failed to save 'a.txt': File is read-only. Select 'Overwrite' to attempt to make it writeable.";
    assert_eq!(message, Some((expected.to_string(), vec!["Overwrite".to_string(), "Save As...".to_string(), "Revert".to_string()])));
    let uri = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().uri());
    run(&workbench, "workbench.files.action.unlock", vec![uri], cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "xone");
    assert!(!files::disk::write_locked(&std::fs::metadata(&file).unwrap()));
    std::fs::remove_dir_all(dir).unwrap();
}

/// A `vscode-userdata` model reads, saves and follows its file on disk through FileUserDataProvider, as `file` ones do.
#[gpui::test]
fn user_data_models_save_and_follow_their_file(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("user-data", "{}", cx);
    let file = dir.join("User/settings.json");
    workbench.update_in(cx, |workbench, window, cx| workbench.open_disk_resource(files::user_data::SCHEME, file.clone(), true, window, cx));
    let scheme = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().scheme.clone());
    assert_eq!(scheme, files::user_data::SCHEME);
    assert_eq!(active_text(&workbench, cx), ("{}".to_string(), false));
    type_text(&workbench, "x", cx);
    run(&workbench, "workbench.action.files.save", Vec::new(), cx);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "x{}");
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&file, "{ \"a\": 1 }").unwrap();
    workbench.update(cx, |workbench, cx| workbench.files_changed(vec![Change { path: file.clone(), kind: ChangeType::Updated }], cx));
    assert_eq!(active_text(&workbench, cx), ("{ \"a\": 1 }".to_string(), false));
    std::fs::remove_dir_all(dir).unwrap();
}

/// explorerService.ts `onDidChangeFiles`: the watcher reports a workspace folder deleted from outside as the folder
/// alone (`coalesce` drops the deletes below it), and the explorer, which read the folder's children as it drew,
/// draws again without them.
#[gpui::test]
fn a_workspace_folder_deleted_from_outside_draws_the_explorer_again(cx: &mut TestAppContext) {
    let (workbench, cx, _receiver, dir) = crate::workbench::goto_symbol::tests::open(cx, "deleted-root", "text\n");
    let notified = std::rc::Rc::new(std::cell::Cell::new(0));
    let _observer = {
        let notified = notified.clone();
        cx.update(|_, cx| cx.observe(&workbench, move |_, _| notified.set(notified.get() + 1)))
    };
    std::fs::remove_dir_all(&dir).unwrap();
    workbench.update(cx, |workbench, cx| workbench.files_changed(vec![Change { path: dir.clone(), kind: ChangeType::Deleted }], cx));
    assert!(notified.get() > 0, "the explorer still shows the folder's children");
}

/// A gate for a release build: a branch switch that changes 30,000 files, the most upstream's watcher buffers
/// (parcelWatcher.ts `maxBufferedWork`), with 50 tabs open stays inside one 60 Hz frame.
#[gpui::test]
#[ignore]
fn a_branch_switch_with_many_tabs_takes_less_than_a_frame(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("branch-switch", "{}", cx);
    for tab in 0..50 {
        let file = dir.join(format!("tab-{tab}.txt"));
        std::fs::write(&file, "one").unwrap();
        open(&workbench, &file, cx);
    }
    let edited = dir.join("tab-7.txt");
    std::thread::sleep(Duration::from_millis(20));
    std::fs::write(&edited, "two").unwrap();
    let mut changes: Vec<Change> = (0..30_000).map(|file| Change { path: dir.join(format!("src/folder-{}/file-{file}.ts", file % 300)), kind: ChangeType::Updated }).collect();
    changes.push(Change { path: edited.clone(), kind: ChangeType::Updated });
    let mut times: Vec<f64> = (0..20)
        .map(|_| {
            let changes = changes.clone();
            let start = std::time::Instant::now();
            workbench.update(cx, |workbench, cx| workbench.files_changed(changes, cx));
            start.elapsed().as_secs_f64() * 1000.
        })
        .collect();
    times.sort_by(f64::total_cmp);
    eprintln!("branch switch: median {:.2} ms, max {:.2} ms", times[10], times[19]);
    let text = workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &edited).unwrap().document().lines.join("\n"));
    assert_eq!(text, "two", "the open file still follows the disk");
    assert!(times[10] < 16., "median {:.2} ms, the gate is 16 ms", times[10]);
    std::fs::remove_dir_all(dir).unwrap();
}
