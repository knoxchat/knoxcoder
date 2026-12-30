use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::registry::Registry;
use config::service::Settings;
use config::workspace::Workspace;
use exthost::scan::scan_extension;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
use serde_json::{Value, json};

use super::FILE_CHANGE_DELAY;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::menus::MenuAction;
use crate::theme::load_theme;
use crate::workbench::Workbench;
#[cfg(not(target_os = "macos"))]
use crate::workbench::input_box_view::InputId;
use crate::workbench::layout::Part;
use crate::workbench::search_view::{MessagePart, RowKey, SearchField, SideBarView, keep_before_ellipsis};

fn search<'a>(name: &str, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("a.txt"), "alpha beta\nAlpha\n").unwrap();
    std::fs::write(dir.join("sub/b.txt"), "alphabet alpha\n").unwrap();
    let host = HostSync::new(std::sync::mpsc::channel().0);
    let folder = dir.clone();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder.clone())), Languages::new(&[]), settings.clone(), host, cx);
        workbench.skip_dialogs = true;
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), folder.join("keybindings.json"));
        workbench
    });
    cx.run_until_parked();
    (dir, workbench, cx)
}

fn run(workbench: &gpui::Entity<Workbench>, command: &str, args: Vec<Value>, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.execute_command(command, args, window, cx);
    });
    cx.run_until_parked();
}

fn message(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> String {
    workbench.read_with(cx, |workbench, _| {
        let parts = workbench.search.message.clone().unwrap_or_default();
        parts
            .into_iter()
            .map(|part| match part {
                MessagePart::Text(text) => text,
                MessagePart::Link(link) => format!("[{}]", link.label()),
            })
            .collect()
    })
}

fn result_files(workbench: &gpui::Entity<Workbench>, dir: &Path, cx: &mut VisualTestContext) -> Vec<(String, usize)> {
    workbench.read_with(cx, |workbench, _| {
        workbench.search.result.files.iter().map(|file| (file.path.strip_prefix(dir).unwrap().to_string_lossy().replace('\\', "/"), file.matches.len())).collect()
    })
}

#[gpui::test]
fn find_in_files_searches_the_folder_with_the_options(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-find", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "triggerSearch": true })], cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.side_bar_view), SideBarView::Search);
    assert_eq!(result_files(&workbench, &dir, cx), [("a.txt".to_string(), 2), ("sub/b.txt".to_string(), 2)]);
    assert_eq!(message(&workbench, cx), "4 results in 2 files - [Open in editor]");

    run(&workbench, "toggleSearchCaseSensitive", Vec::new(), cx);
    assert_eq!(result_files(&workbench, &dir, cx), [("a.txt".to_string(), 1), ("sub/b.txt".to_string(), 2)]);
    run(&workbench, "toggleSearchWholeWord", Vec::new(), cx);
    assert_eq!(result_files(&workbench, &dir, cx), [("a.txt".to_string(), 1), ("sub/b.txt".to_string(), 1)]);

    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "nothing here", "triggerSearch": true, "filesToInclude": "sub" })], cx);
    assert_eq!(message(&workbench, cx), "No results found in 'sub' - [Search again in all files]");
    std::fs::remove_dir_all(dir).unwrap();
}

/// searchView.ts `validateQuery` reports the first missing folder in the query after restricting it to open editors.
#[gpui::test]
fn missing_open_editor_folder_is_the_search_error(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-missing-open-folder", cx);
    let outside = dir.with_extension("outside");
    std::fs::create_dir(&outside).unwrap();
    let file = outside.join("only.txt");
    std::fs::write(&file, "alpha").unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file, true, window, cx));
    cx.run_until_parked();
    std::fs::remove_dir_all(&outside).unwrap();

    let config = crate::search_editor::SearchConfiguration { query: "alpha".into(), only_open_editors: true, ..Default::default() };
    let expected = format!("Search path not found: {}", outside.display());
    workbench.update(cx, |workbench, _| {
        assert_eq!(workbench.text_query(&config).unwrap_err(), expected);
        // A window with no workspace used to index an empty folder list on this error path.
        workbench.folder = None;
        assert_eq!(workbench.text_query(&config).unwrap_err(), expected);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// queryBuilder.ts `commonQuery` with `onlyOpenEditors` takes the resources of `editorGroupsService.groups`, every
/// group's: a file open only in another group is searched.
#[gpui::test]
fn only_open_editors_searches_a_file_open_in_another_group(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-other-group", cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("a.txt"), true, window, cx));
    cx.run_until_parked();
    crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "triggerSearch": true, "onlyOpenEditors": true })], cx);
    assert_eq!(result_files(&workbench, &dir, cx), [("a.txt".to_string(), 2)]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn the_message_words_take_their_exact_width(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-message-width", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "triggerSearch": true })], cx);
    let left = |selector: &'static str, cx: &mut VisualTestContext| f32::from(cx.debug_bounds(selector).unwrap().origin.x);
    // NoopTextSystem: "4 results in 2 files - " is 23 chars of 7.8px, 179.4, on the 0.5px device grid at 2x.
    assert_eq!(left("search-message-link-0", cx) - left("search-message", cx) - 22., 179.5);
    std::fs::remove_dir_all(dir).unwrap();
}

/// searchWidget.ts `setWidth`: `replaceInput.width = width - 28`, so the replace input follows the side bar's width.
#[gpui::test]
fn the_replace_input_follows_the_width_of_the_side_bar(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-replace-width", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "replace": "omega" })], cx);
    let mut widths_at = |side_bar: f32| {
        workbench.update_in(cx, |workbench, window, _| {
            workbench.part_grid.grid.as_mut().expect("laid out by the first render").resize(Part::SideBar, side_bar);
            window.refresh();
        });
        cx.update(|window, cx| drop(window.draw(cx)));
        ["search-query-box", "search-replace-box"].map(|selector| f32::from(cx.debug_bounds(selector).expect(selector).size.width))
    };
    let [query, replace] = widths_at(260.);
    let [wide_query, wide_replace] = widths_at(400.);
    assert_eq!(wide_query - query, 140., "the side bar took the width");
    assert_eq!((query - replace, wide_query - wide_replace), (28., 28.));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn typing_searches_after_the_debounce_and_an_invalid_regex_does_not(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-type", cx);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-shift-f"));
    cx.simulate_input("beta");
    assert!(workbench.read_with(cx, |workbench, _| workbench.search.result.is_empty()), "the search waits for the debounce");
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(result_files(&workbench, &dir, cx), [("a.txt".to_string(), 1)]);

    cx.simulate_keystrokes(if matches!(crate::keybindings::OS, crate::keybindings::Os::Macintosh) { "alt-cmd-r" } else { "alt-r" });
    cx.simulate_input("(");
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    let validation = workbench.read_with(cx, |workbench, _| workbench.search.validation.clone());
    assert!(validation.is_some_and(|message| message.starts_with("Invalid regular expression: /beta(/")));
    std::fs::remove_dir_all(dir).unwrap();
}

fn folder_watch(workbench: &gpui::Entity<Workbench>, dir: &Path, cx: &mut VisualTestContext) -> Option<files::watcher::FolderWatch> {
    workbench.read_with(cx, |workbench, _| workbench.text_files.watcher.as_ref().unwrap().folder_watch(dir))
}

/// Waits until the folder's watch is on and hears nothing more.
fn wait_for_quiet(workbench: &gpui::Entity<Workbench>, dir: &Path, cx: &mut VisualTestContext) {
    for _ in 0..50 {
        let before = folder_watch(workbench, dir, cx);
        std::thread::sleep(Duration::from_millis(300));
        if before.is_some() && folder_watch(workbench, dir, cx) == before {
            return cx.run_until_parked();
        }
    }
    panic!("the folder never got quiet");
}

/// Writes sub/b.txt and waits until the watcher hears of it.
fn change_file(workbench: &gpui::Entity<Workbench>, dir: &Path, cx: &mut VisualTestContext) {
    let before = folder_watch(workbench, dir, cx);
    std::fs::write(dir.join("sub/b.txt"), "alpha\nx alpha\n").unwrap();
    for _ in 0..1000 {
        if folder_watch(workbench, dir, cx) != before {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the change was never heard of");
}

/// Searches the folder for "alph", then leaves only a.txt in the list of its files: a search for "alpha" that uses the
/// list finds nothing in sub/b.txt.
fn search_with_a_short_list(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) {
    run(workbench, "workbench.action.findInFiles", vec![json!({ "query": "alph", "triggerSearch": true })], cx);
    shorten_list(workbench, cx);
}

fn shorten_list(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) {
    workbench.update(cx, |workbench, _| {
        let last = workbench.search.last.as_mut().unwrap();
        last.files.as_mut().expect("the search ended")[0].sort();
        assert_eq!(last.files.replace(vec![vec!["a.txt".into()]]), Some(vec![vec!["a.txt".into(), "sub/b.txt".into()]]));
    });
}

fn type_alpha(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| workbench.edit_search_input(SearchField::Query, |input| input.set_value("alpha".into()), window, cx));
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
}

/// rscode#1668: a typed search reads the files the last one found, and Enter and Refresh read the folder.
#[gpui::test]
fn only_a_typed_search_is_narrowed_to_the_files_of_the_last_one(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-narrow", cx);
    // The watcher's thread wakes the window from outside the test scheduler.
    cx.executor().allow_parking();
    workbench.update(cx, |workbench, cx| workbench.start_file_watcher(cx));
    wait_for_quiet(&workbench, &dir, cx);
    let (narrowed, full) = ([("a.txt".to_string(), 2)], [("a.txt".to_string(), 2), ("sub/b.txt".to_string(), 2)]);
    search_with_a_short_list(&workbench, cx);
    type_alpha(&workbench, cx);
    assert_eq!(result_files(&workbench, &dir, cx), narrowed);

    let set_alpha = |cx: &mut VisualTestContext| workbench.update(cx, |workbench, _| workbench.search.input_mut(SearchField::Query).value.set_value("alpha".into()));
    search_with_a_short_list(&workbench, cx);
    set_alpha(cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(result_files(&workbench, &dir, cx), full, "Enter");

    search_with_a_short_list(&workbench, cx);
    set_alpha(cx);
    run(&workbench, "search.action.refreshSearchResults", Vec::new(), cx);
    assert_eq!(result_files(&workbench, &dir, cx), full, "Refresh");

    search_with_a_short_list(&workbench, cx);
    workbench.update(cx, |workbench, _| workbench.text_files.watcher = None);
    type_alpha(&workbench, cx);
    assert_eq!(result_files(&workbench, &dir, cx), full, "no watcher");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A changed file can match where the last search did not find it: the full search runs when one changed after the last
/// search, while it ran, and just before the narrowed search.
#[gpui::test]
fn a_file_change_drops_the_files_of_the_last_search(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-narrow-change", cx);
    cx.executor().allow_parking();
    workbench.update(cx, |workbench, cx| workbench.start_file_watcher(cx));
    wait_for_quiet(&workbench, &dir, cx);
    let (narrowed, full) = ([("a.txt".to_string(), 2)], [("a.txt".to_string(), 2), ("sub/b.txt".to_string(), 2)]);
    search_with_a_short_list(&workbench, cx);
    change_file(&workbench, &dir, cx);
    type_alpha(&workbench, cx);
    assert_eq!(result_files(&workbench, &dir, cx), full, "after the last search");

    wait_for_quiet(&workbench, &dir, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.search.input_mut(SearchField::Query).value.set_value("alph".into());
        workbench.trigger_search(true, None, window, cx);
    });
    change_file(&workbench, &dir, cx);
    cx.run_until_parked();
    shorten_list(&workbench, cx);
    type_alpha(&workbench, cx);
    assert_eq!(result_files(&workbench, &dir, cx), full, "while the last search ran");

    wait_for_quiet(&workbench, &dir, cx);
    search_with_a_short_list(&workbench, cx);
    type_alpha(&workbench, cx);
    assert_eq!(result_files(&workbench, &dir, cx), narrowed);
    change_file(&workbench, &dir, cx);
    cx.executor().advance_clock(FILE_CHANGE_DELAY);
    cx.run_until_parked();
    assert_eq!(result_files(&workbench, &dir, cx), full, "just before the narrowed search");

    wait_for_quiet(&workbench, &dir, cx);
    search_with_a_short_list(&workbench, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.search.input_mut(SearchField::Query).value.set_value("alpha".into());
        workbench.run_search(true, true, window, cx);
        drop(workbench.execute_command("search.action.cancel", Vec::new(), window, cx));
    });
    change_file(&workbench, &dir, cx);
    cx.run_until_parked();
    let canceled = result_files(&workbench, &dir, cx);
    assert_ne!(canceled, full);
    cx.executor().advance_clock(FILE_CHANGE_DELAY);
    cx.run_until_parked();
    assert_eq!(result_files(&workbench, &dir, cx), canceled, "a canceled search does not start again");

    for action in ["cancel", "draft", "setting", "replace all"] {
        wait_for_quiet(&workbench, &dir, cx);
        search_with_a_short_list(&workbench, cx);
        type_alpha(&workbench, cx);
        match action {
            "cancel" => run(&workbench, "search.action.cancel", Vec::new(), cx),
            "draft" => run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "beta" })], cx),
            "setting" => workbench.update(cx, |workbench, _| drop(workbench.settings.lock().unwrap().update_value_derived("search.exclude", Some(&json!({ "**/none": true }))).unwrap())),
            _ => {
                run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "replace": "omega" })], cx);
                run(&workbench, "search.action.replaceAll", Vec::new(), cx);
            }
        }
        change_file(&workbench, &dir, cx);
        cx.executor().advance_clock(FILE_CHANGE_DELAY);
        cx.run_until_parked();
        let shown = if action == "replace all" { &[][..] } else { &narrowed };
        assert_eq!(result_files(&workbench, &dir, cx), shown, "{action} after the search ended");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn replace_all_writes_every_file_and_clears_the_results(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-replace-all", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "replace": "omega", "isCaseSensitive": true, "matchWholeWord": true, "triggerSearch": true })], cx);
    run(&workbench, "search.action.replaceAll", Vec::new(), cx);
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "omega beta\nAlpha\n");
    assert_eq!(std::fs::read_to_string(dir.join("sub/b.txt")).unwrap(), "alphabet omega\n");
    assert!(workbench.read_with(cx, |workbench, _| workbench.search.result.is_empty()));
    assert_eq!(message(&workbench, cx), "Replaced 2 occurrences across 2 files with 'omega'.");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Replace All replaces the matches its question counts: a running search and one about to start stop for it, and the
/// search starts over when the answer is no, but not for a query that Find in Files only filled in.
#[gpui::test]
fn replace_all_during_a_search_replaces_only_the_matches_on_screen(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-replace-running", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.skip_dialogs = false;
        workbench.settings.lock().unwrap().update_value("window.dialogStyle", Some(&json!("custom")), config::service::Target::User, None, &[]).unwrap();
        workbench.open_file(dir.join("a.txt"), true, window, cx);
    });
    cx.run_until_parked();
    let (shown, full) = ([("a.txt".to_string(), 2)], [("a.txt".to_string(), 2), ("sub/b.txt".to_string(), 2)]);
    for (about_to_start, filled_in, answer) in [(false, false, 1), (true, false, 1), (false, true, 1), (false, false, 0)] {
        workbench.update_in(cx, |workbench, window, cx| {
            drop(workbench.execute_command("workbench.action.findInFiles", vec![json!({ "query": "alpha", "replace": "omega" })], window, cx));
            // Only the open editor's matches are there yet.
            workbench.run_search(true, false, window, cx);
            if about_to_start {
                workbench.search.cancellation.take().unwrap().cancel();
                workbench.search.run = None;
                workbench.trigger_search(true, Some(Duration::from_millis(300)), window, cx);
            }
            if filled_in {
                drop(workbench.execute_command("workbench.action.findInFiles", vec![json!({ "query": "beta", "replace": "omega" })], window, cx));
            }
            drop(workbench.execute_command("search.action.replaceAll", Vec::new(), window, cx));
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
        assert_eq!(result_files(&workbench, &dir, cx), shown, "while it asks");
        workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(answer, cx));
        cx.run_until_parked();
        if answer == 1 {
            assert_eq!(result_files(&workbench, &dir, cx), if filled_in { &shown[..] } else { &full }, "after a no");
        }
    }
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "omega beta\nomega\n");
    assert_eq!(std::fs::read_to_string(dir.join("sub/b.txt")).unwrap(), "alphabet alpha\n");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn replacing_one_match_keeps_the_others_and_dismiss_drops_a_file(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-replace-one", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "replace": "Omega", "preserveCase": true, "triggerSearch": true })], cx);
    let second = RowKey::Match(dir.join("a.txt"), [1, 0, 1, 5]);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.search.focused = Some(second.clone());
        window.focus(&workbench.search.focus.clone(), cx);
    });
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("shift-secondary-1"));
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "alpha beta\nOmega\n");
    assert_eq!(result_files(&workbench, &dir, cx), [("a.txt".to_string(), 1), ("sub/b.txt".to_string(), 2)]);

    workbench.update_in(cx, |workbench, _, _| workbench.search.focused = Some(RowKey::File(dir.join("sub/b.txt"))));
    cx.simulate_keystrokes(if matches!(crate::keybindings::OS, crate::keybindings::Os::Macintosh) { "cmd-backspace" } else { "delete" });
    assert_eq!(result_files(&workbench, &dir, cx), [("a.txt".to_string(), 1)]);
    assert_eq!(message(&workbench, cx), "1 result in 1 file - [Open in editor]");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn opening_a_result_selects_the_match_in_the_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-open", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "beta", "triggerSearch": true })], cx);
    run(&workbench, "search.action.focusSearchList", Vec::new(), cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    let selection = workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        (editor.document().path.clone(), editor.selection().start(), editor.selection().end())
    });
    assert_eq!(selection.0, dir.join("a.txt"));
    assert_eq!((selection.1.line, selection.1.column, selection.2.line, selection.2.column), (0, 6, 0, 10));
    std::fs::remove_dir_all(dir).unwrap();
}

/// searchActionsNav.ts `OpenMatchToSide` (Ctrl+Enter on every platform): the focused match opens in a new group to
/// the side, selected, and that group's editor has the focus.
#[gpui::test]
fn ctrl_enter_opens_a_result_to_the_side(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-open-side", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "beta", "triggerSearch": true })], cx);
    run(&workbench, "search.action.focusSearchList", Vec::new(), cx);
    cx.simulate_keystrokes("down ctrl-enter");
    cx.run_until_parked();
    let (groups, active, path, selection) = workbench.update_in(cx, |workbench, window, _| {
        let order = workbench.groups_in_grid_order();
        let editor = workbench.editors.active().unwrap();
        let selection = editor.selection();
        assert!(workbench.editor_focus.is_focused(window), "the opened editor has the focus");
        (order.len(), order.iter().position(|group| *group == workbench.editors.id).unwrap(), editor.document().path.clone(), (selection.start().line, selection.start().column, selection.end().column))
    });
    assert_eq!((groups, active), (2, 1), "a new group to the side, active");
    assert_eq!(path, dir.join("a.txt"));
    assert_eq!(selection, (0, 6, 10));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn opening_a_result_with_a_replace_string_shows_the_replace_preview(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-replace-preview", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "replace": "omega", "triggerSearch": true })], cx);
    run(&workbench, "search.action.focusSearchList", Vec::new(), cx);
    cx.simulate_keystrokes("down enter");
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().expect("the replace preview");
        assert_eq!(diff.label.as_deref(), Some("a.txt \u{2194} a.txt (Replace Preview)"));
        assert_eq!((diff.original.scheme.as_str(), diff.modified.scheme.as_str()), ("file", "private"));
        let preview = workbench.editors.model("private", &diff.modified.path).unwrap();
        assert_eq!(preview.document().lines, ["omega beta", "omega", ""]);
    });
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "alpha beta\nAlpha\n");

    workbench.update_in(cx, |workbench, window, cx| {
        workbench.edit_search_input(SearchField::Replace, |input| input.set_value("zeta".to_string()), window, cx);
    });
    workbench.read_with(cx, |workbench, _| {
        let diff = workbench.editors.active_diff().unwrap();
        assert_eq!(workbench.editors.model("private", &diff.modified.path).unwrap().document().lines, ["zeta beta", "zeta", ""]);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn search_finds_the_text_of_an_unsaved_editor_instead_of_the_file(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-unsaved", cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("sub/b.txt"), true, window, cx));
    cx.simulate_input("gamma ");
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "gamma", "triggerSearch": true })], cx);
    assert_eq!(result_files(&workbench, &dir, cx), [("sub/b.txt".to_string(), 1)]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// listCommands.ts on the results (`multipleSelectionSupport: true`): Shift+Down and Up grow and shrink the selection,
/// `focusParent`, `selectAll` of the top level, `toggleSelection`, and a Shift click selecting from the anchor.
#[gpui::test]
fn the_results_select_several_rows(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-multi-select", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "triggerSearch": true })], cx);
    run(&workbench, "search.action.focusSearchList", Vec::new(), cx);
    let state = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let rows = workbench.search.rows(&workbench.search_folders(), Some(&workbench.collapse_results()));
            let index = |key: &RowKey| rows.iter().position(|row| row.key == *key).unwrap();
            (workbench.search.focused.as_ref().map(index), workbench.search.selected.iter().map(index).collect::<Vec<_>>())
        })
    };
    run(&workbench, "list.focusFirst", Vec::new(), cx);
    assert_eq!(state(cx), (Some(0), vec![0]));
    run(&workbench, "list.expandSelectionDown", Vec::new(), cx);
    assert_eq!(state(cx), (Some(1), vec![0, 1]));
    run(&workbench, "list.expandSelectionUp", Vec::new(), cx);
    assert_eq!(state(cx), (Some(0), vec![0]));
    run(&workbench, "list.focusAnyDown", Vec::new(), cx);
    run(&workbench, "list.focusAnyDown", Vec::new(), cx);
    run(&workbench, "search.action.focusSearchList", Vec::new(), cx);
    run(&workbench, "list.focusParent", Vec::new(), cx);
    assert_eq!(state(cx), (Some(0), vec![0]));
    run(&workbench, "list.selectAll", Vec::new(), cx);
    assert_eq!(state(cx).1, [0, 1, 2, 3, 4, 5]);
    run(&workbench, "list.toggleSelection", Vec::new(), cx);
    assert_eq!(state(cx).1, [1, 2, 3, 4, 5]);
    workbench.update(cx, |workbench, cx| {
        let rows = workbench.search.rows(&workbench.search_folders(), Some(&workbench.collapse_results()));
        assert!(workbench.search_selection_click(&rows[4].key, Modifiers::shift(), cx));
    });
    assert_eq!(state(cx), (Some(4), vec![0, 1, 2, 3, 4]));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Off macOS an input moves and deletes by words with Ctrl, as Chromium's `<input>` does, with the default keybindings
/// loaded: none of them takes the key first.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn ctrl_moves_and_deletes_by_words_in_an_input(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-ctrl-words", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "one two three" })], cx);
    workbench.update_in(cx, |workbench, window, cx| {
        window.focus(&workbench.input_focus(InputId::Search(SearchField::Query)).clone(), cx);
        workbench.edit_input_box(InputId::Search(SearchField::Query), window, cx, |input| input.selection = (13, 13));
    });
    let mut press = |keys: &str| {
        cx.simulate_keystrokes(keys);
        workbench.read_with(cx, |workbench, _| {
            let input = &workbench.search.input(SearchField::Query).value;
            (input.value.clone(), input.selection)
        })
    };
    let at = |value: &str, anchor, caret| (value.to_string(), (anchor, caret));
    assert_eq!(press("ctrl-left"), at("one two three", 8, 8));
    assert_eq!(press("ctrl-shift-left"), at("one two three", 8, 4), "Shift extends the selection");
    assert_eq!(press("ctrl-home"), at("one two three", 0, 0));
    assert_eq!(press("ctrl-right"), at("one two three", 3, 3));
    assert_eq!(press("ctrl-delete"), at("one three", 3, 3));
    assert_eq!(press("ctrl-end"), at("one three", 9, 9));
    assert_eq!(press("ctrl-backspace"), at("one ", 4, 4));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn find_in_files_seeds_the_query_from_the_editor_word(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-seed", cx);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("a.txt"), true, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-shift-f"));
    let query = workbench.read_with(cx, |workbench, _| workbench.search.value(SearchField::Query).to_string());
    assert_eq!(query, "", "search.seedWithNearestWord is off by default");
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("search.seedWithNearestWord", Some(&json!(true))).unwrap());
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-shift-f"));
    let query = workbench.read_with(cx, |workbench, _| workbench.search.value(SearchField::Query).to_string());
    assert_eq!(query, "", "nothing is seeded while the focus is in the Search view");
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("a.txt"), true, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-shift-f"));
    let query = workbench.read_with(cx, |workbench, _| workbench.search.value(SearchField::Query).to_string());
    assert_eq!(query, "alpha");
    std::fs::remove_dir_all(dir).unwrap();
}

fn menu_titles(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("a context menu shows");
        menu.levels[0].actions
            .iter()
            .map(|action| match action {
                MenuAction::Command { title, .. } => title.clone(),
                _ => "---".into(),
            })
            .collect()
    })
}

#[gpui::test]
fn copy_path_preserves_home_components(cx: &mut TestAppContext) {
    let root = Path::new(if cfg!(windows) { r"C:\fixture" } else { "/fixture" });
    let home = root.join("home");
    // Re-run just this test with its own HOME; never change the test runner's shared environment.
    if std::env::var_os("HOME").as_deref() != Some(home.as_os_str()) {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "workbench::search_actions::tests::copy_path_preserves_home_components"])
            .env("HOME", &home).output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        return;
    }

    let (dir, workbench, cx) = search("search-copy-path", cx);
    let sibling = root.join("home-other").join("a.txt");
    let child = home.join("a.txt");
    let child_label = if cfg!(windows) { child.to_string_lossy() } else { "~/a.txt".into() };
    for (path, label) in [(&sibling, sibling.to_string_lossy()), (&child, child_label)] {
        workbench.update_in(cx, |workbench, _, _| workbench.search.focused = Some(RowKey::File(path.clone())));
        run(&workbench, "search.action.copyPath", Vec::new(), cx);
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some(label.as_ref()));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn the_context_menu_focuses_the_row_and_its_items_change_the_inputs(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-context-menu", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "triggerSearch": true })], cx);
    let file = RowKey::File(dir.join("sub/b.txt"));
    workbench.update_in(cx, |workbench, window, cx| workbench.show_search_context_menu(&file, point(px(100.), px(200.)), window, cx));
    cx.run_until_parked();
    let titles = ["Dismiss", "Exclude File Type from Search", "Include File Type from Search", "---", "Copy", "Copy Path", "Copy All", "---", "Reveal in Explorer View"];
    assert_eq!(menu_titles(&workbench, cx), titles);
    assert_eq!(workbench.read_with(cx, |workbench, _| (workbench.search.focused.clone(), workbench.search.selected.clone())), (Some(file), Vec::new()));

    run(&workbench, "search.action.copyAll", Vec::new(), cx);
    let copied = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
    assert_eq!(copied.lines().filter(|line| line.contains(": ")).count(), 4);
    run(&workbench, "search.action.excludeFileTypeFromSearch", Vec::new(), cx);
    run(&workbench, "search.action.excludeFileTypeFromSearch", Vec::new(), cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.search.value(SearchField::Exclude).to_string()), "*.txt");
    assert!(workbench.read_with(cx, |workbench, _| workbench.search.result.is_empty() && workbench.search.details_visible));

    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "filesToExclude": "", "triggerSearch": true })], cx);
    workbench.update_in(cx, |workbench, _, _| workbench.search.focused = Some(RowKey::File(dir.join("sub/b.txt"))));
    run(&workbench, "search.action.restrictSearchToFolder", Vec::new(), cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.search.value(SearchField::Include).to_string()), "./sub");
    workbench.update_in(cx, |workbench, _, _| workbench.search.focused = Some(RowKey::File(dir.join("sub/b.txt"))));
    run(&workbench, "search.action.revealInSideBar", Vec::new(), cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| (workbench.side_bar_view, workbench.folder.as_ref().unwrap().selected.clone())), (SideBarView::Explorer, vec![dir.join("sub/b.txt")]));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn up_and_down_walk_the_search_history_saved_for_the_workspace(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-history", cx);
    for query in ["alpha", "beta"] {
        run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": query, "triggerSearch": true })], cx);
        cx.executor().advance_clock(std::time::Duration::from_secs(3));
        cx.run_until_parked();
    }
    let stored = workbench.read_with(cx, |workbench, _| workbench.workspace_storage.lock().unwrap().get("workbench.search.history").map(str::to_owned));
    assert_eq!(stored.as_deref(), Some(r#"{"search":["alpha","beta"]}"#));
    let query = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.search.value(SearchField::Query).to_string());
    cx.simulate_keystrokes("up");
    assert_eq!(query(cx), "alpha");
    cx.simulate_keystrokes("up");
    assert_eq!(query(cx), "alpha", "the first element stays");
    cx.simulate_keystrokes("down");
    assert_eq!(query(cx), "beta");
    cx.simulate_keystrokes("down");
    assert_eq!(query(cx), "");
    run(&workbench, "search.action.clearHistory", Vec::new(), cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.workspace_storage.lock().unwrap().get("workbench.search.history").is_none()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn a_right_click_on_a_hovered_row_opens_the_menu_without_selecting_it(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-right-click", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alpha", "triggerSearch": true })], cx);
    // The row under the mouse shows its actions in place of its badge; this redraw used to panic in paint.
    let row = point(px(150.), px(175.));
    cx.simulate_mouse_move(row, None, Modifiers::none());
    cx.simulate_mouse_down(row, MouseButton::Right, Modifiers::none());
    cx.simulate_mouse_up(row, MouseButton::Right, Modifiers::none());
    cx.run_until_parked();
    let (menu, focused, selected) = workbench.read_with(cx, |workbench, _| (workbench.context_menu.is_some(), workbench.search.focused.clone(), workbench.search.selected.clone()));
    assert!(menu && focused.is_some() && selected.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

fn active_editor(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> (String, String, String) {
    workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        (editor.document().scheme.clone(), workbench.editor_name(editor), editor.document().lines.join("\n"))
    })
}

#[gpui::test]
fn open_in_editor_serializes_the_results_into_a_search_editor(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = search("search-open-in-editor", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alphabet", "triggerSearch": true })], cx);
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("search.searchEditor.defaultNumberOfContextLines", Some(&json!(0))).unwrap());
    run(&workbench, "search.action.openInEditor", Vec::new(), cx);
    let (scheme, name, text) = active_editor(&workbench, cx);
    assert_eq!((scheme.as_str(), name.as_str()), ("search-editor", "Search: alphabet"));
    // searchEditorSerialization.ts labels files relative with the OS separator.
    assert_eq!(text, format!("1 result - 1 file\n\n{}:\n  1: alphabet alpha\n", Path::new("sub").join("b.txt").display()));
    let ranges = workbench.read_with(cx, |workbench, _| workbench.search_editors.values().next().unwrap().match_ranges.clone());
    assert_eq!(ranges.len(), 1);
    assert!(workbench.read_with(cx, |workbench, _| !workbench.editors.active().unwrap().is_dirty()));
}

/// searchEditorModel.test.ts "match foreground preserves normal syntax colors and follows high contrast themes"
/// (1.151.0, #352678): the matches' text keeps its syntax color, but takes `editor.findMatchHighlightForeground` in
/// the high contrast themes.
#[gpui::test]
fn search_editor_match_foreground_follows_only_the_high_contrast_themes(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = search("search-editor-match-foreground", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "alphabet", "triggerSearch": true })], cx);
    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("search.searchEditor.defaultNumberOfContextLines", Some(&json!(0))).unwrap());
    run(&workbench, "search.action.openInEditor", Vec::new(), cx);
    let themes = scan_extension(&Path::new(env!("VSCODE_SRC")).join("extensions/theme-defaults"), true).unwrap();
    let mut colors = Vec::new();
    for theme in ["Dark Modern", "Default High Contrast", "Default High Contrast Light", "Light Modern"] {
        let theme = load_theme(std::slice::from_ref(&themes), theme).unwrap();
        colors.push(workbench.update(cx, |workbench, _| {
            workbench.theme = theme;
            let editor = workbench.editors.active().unwrap();
            workbench.search_editor_text_styles(editor, 3, 4).into_iter().map(|(range, style)| (range, style.color.map(gpui::Rgba::from).map(crate::webview::css_color))).collect::<Vec<_>>()
        }));
    }
    // "  1: alphabet alpha": the match is "alphabet", after the 5 columns of the line number.
    assert_eq!(colors, [vec![], vec![(5..13, Some("#ffffff".to_owned()))], vec![(5..13, Some("#000000".to_owned()))], vec![]]);
}

#[gpui::test]
fn new_search_editor_runs_its_query_with_context_lines(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = search("search-new-editor", cx);
    run(&workbench, "search.action.openNewEditor", vec![json!({ "query": "Alpha", "isCaseSensitive": true, "contextLines": 1, "triggerSearch": true })], cx);
    let (_, name, text) = active_editor(&workbench, cx);
    assert_eq!(name, "Search: Alpha");
    assert_eq!(text, "1 result - 1 file\n\na.txt:\n  1  alpha beta\n  2: Alpha\n");

    run(&workbench, "workbench.action.closeActiveEditor", Vec::new(), cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.search_editors.is_empty()));
}

#[gpui::test]
fn the_command_palette_opens_a_new_search_editor(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = search("search-palette-editor", cx);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-shift-p"));
    cx.simulate_input("New Search Editor");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let (scheme, name, _) = active_editor(&workbench, cx);
    assert_eq!((scheme.as_str(), name.as_str()), ("search-editor", "Search"));
    let context_lines = workbench.read_with(cx, |workbench, _| workbench.search_editors.values().next().unwrap().config.context_lines);
    assert_eq!(context_lines, 1, "search.searchEditor.defaultNumberOfContextLines");

    workbench.update(cx, |workbench, _| workbench.settings.lock().unwrap().update_value_derived("search.searchEditor.reusePriorSearchConfiguration", Some(&json!(true))).unwrap());
    run(&workbench, "search.action.openNewEditor", vec![json!({ "query": "alpha", "isRegexp": true, "contextLines": 0, "triggerSearch": true })], cx);
    run(&workbench, "search.action.openNewEditor", Vec::new(), cx);
    let config = workbench.read_with(cx, |workbench, _| workbench.search_editors[&PathBuf::from("/3")].config.clone());
    assert_eq!((config.query.as_str(), config.is_regexp, config.context_lines), ("", true, 1));
}

#[gpui::test]
fn search_editor_keys_select_matches_delete_file_results_and_focus_the_query(cx: &mut TestAppContext) {
    let (_dir, workbench, cx) = search("search-editor-keys", cx);
    run(&workbench, "search.action.openNewEditor", vec![json!({ "query": "alpha", "contextLines": 0, "triggerSearch": true })], cx);
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-shift-l"));
    let selections = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selections.len());
    assert_eq!(selections, 4);

    let (_, _, text) = active_editor(&workbench, cx);
    let header = format!("{}:", Path::new("sub").join("b.txt").display());
    let line = text.lines().position(|line| line == header).unwrap();
    workbench.update(cx, |workbench, _| workbench.editors.active_mut().unwrap().set_selections(vec![crate::editor::Selection::caret(crate::editor::Position::new(line + 1, 3))]));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-shift-backspace"));
    let (_, _, text) = active_editor(&workbench, cx);
    assert_eq!(text, "4 results - 2 files\n\na.txt:\n  1: alpha beta\n  2: Alpha\n\n");

    cx.simulate_keystrokes("escape");
    let focused = workbench.update_in(cx, |workbench, window, _| workbench.focused_input(window));
    assert!(matches!(focused, Some(crate::workbench::input_box_view::InputId::SearchEditor(SearchField::Query))));
}

/// editorPanes.ts `doShowError`: a `.code-search` file that cannot be read opens as ErrorPlaceholderEditor, whose
/// Try Again and the file's addition read it again.
#[gpui::test]
fn an_unreadable_code_search_file_opens_as_an_error_placeholder(cx: &mut TestAppContext) {
    use crate::editor::OpenError;
    let (dir, workbench, cx) = search("search-editor-open-error", cx);
    let file = dir.join("saved.code-search");
    let state = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let editor = workbench.editors.active().unwrap();
            (editor.document().scheme.clone(), editor.document().open_error.clone(), editor.document().lines.join("\n"))
        })
    };
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(file.clone(), true, window, cx));
    assert_eq!(state(cx), ("search-editor".into(), Some(OpenError::NotFound), String::new()));
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.editor_focus.is_focused(window)), "the placeholder has the focus");

    std::fs::write(&file, "# Query: a\\b\n\n").unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.run_placeholder_action("Try Again", window, cx));
    assert_eq!(state(cx).1, Some(OpenError::Failed), "a lone backslash in the query does not parse");

    std::fs::remove_file(&file).unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.run_placeholder_action("Try Again", window, cx));
    assert_eq!(state(cx).1, Some(OpenError::NotFound));
    std::fs::write(&file, "# Query: alpha\n\n1 result - 1 file").unwrap();
    let added = vec![files::watcher::Change { path: file.clone(), kind: files::watcher::ChangeType::Added }];
    workbench.update(cx, |workbench, cx| workbench.files_changed(added, cx));
    assert_eq!(state(cx), ("search-editor".into(), None, "1 result - 1 file".into()));
    let query = workbench.read_with(cx, |workbench, _| workbench.search_editors.values().next().unwrap().config.query.clone());
    assert_eq!(query, "alpha");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.search_editors.len()), 1, "the same editor reads the file again");
}

#[test]
fn a_preview_keeps_its_space_and_punctuation_before_the_ellipsis() {
    assert_eq!(keep_before_ellipsis(" pixel check."), " \u{200B}pixel \u{200B}check.\u{200B}");
}

/// historyWidgetKeybindingHint.ts: the "(⇅ for history)" suffix only while Up and Down navigate the history.
#[gpui::test]
fn the_history_hint_follows_the_history_keybindings(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("history-hint", cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.show_history_keybinding_hint()));
    std::fs::write(dir.join("keybindings.json"), r#"[{ "key": "alt+up", "command": "history.showPrevious" }]"#).unwrap();
    workbench.update(cx, |workbench, _| workbench.set_user_keybindings(crate::keybindings::user_keybindings(&dir.join("keybindings.json"))));
    assert!(!workbench.read_with(cx, |workbench, _| workbench.show_history_keybinding_hint()));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// listService.ts `ResourceNavigator.onPointer` (rscode#1208): a middle click on a match opens it pinned with the focus
/// kept in the Search view; on a file row it toggles the row.
#[gpui::test]
fn a_middle_click_opens_the_match_pinned_and_keeps_the_focus(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = search("search-middle-click", cx);
    run(&workbench, "workbench.action.findInFiles", vec![json!({ "query": "beta", "triggerSearch": true })], cx);
    let file = RowKey::File(dir.join("a.txt"));
    workbench.update_in(cx, |workbench, window, cx| workbench.search_row_middle_clicked(&file, window, cx));
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.search.collapsed.get(&file).copied()), Some(true), "the file row collapses");
    workbench.update_in(cx, |workbench, window, cx| workbench.search_row_middle_clicked(&file, window, cx));
    let found = RowKey::Match(dir.join("a.txt"), [0, 6, 0, 10]);
    workbench.update_in(cx, |workbench, window, cx| workbench.search_row_middle_clicked(&found, window, cx));
    cx.run_until_parked();
    let active = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| (editor.document().path.clone(), editor.preview)));
    assert_eq!(active, Some((dir.join("a.txt"), false)), "open and pinned");
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.search.focus.is_focused(window)), "the Search view keeps the focus");
    std::fs::remove_dir_all(dir).unwrap();
}
