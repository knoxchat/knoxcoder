use std::path::Path;
use std::sync::{Arc, Mutex};

use exthost::scan::scan_extension;
use config::workspace::Workspace;
use gpui::TestAppContext;

use crate::editor::{Position, Selection};
use crate::editor_history::{HISTORY_STORAGE_KEY, Recent};
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::quick_input::Event;
use crate::theme::load_theme;
use crate::workbench::Workbench;
use storage::Storage;

fn labels(workbench: &Workbench, _: &gpui::App) -> Vec<String> {
    let input = workbench.quick_inputs.current().expect("a visible quick input");
    input.order.iter().map(|row| &input.rows[*row]).map(|row| format!("{}{}", row.separator.as_ref().map(|label| format!("--{label}--")).unwrap_or_default(), row.item.label)).collect()
}

/// A row as the reference capture prints it: `--separator--label [description] {label highlights} {d:description highlights}`.
fn reference_rows(workbench: &Workbench, _: &gpui::App) -> Vec<String> {
    let input = workbench.quick_inputs.current().expect("a visible quick input");
    let highlighted = |text: &str, ranges: &[std::ops::Range<usize>]| {
        let chars: Vec<char> = text.chars().collect();
        let parts: Vec<String> = ranges.iter().map(|range| chars[range.start.min(chars.len())..range.end.min(chars.len())].iter().collect()).collect();
        parts.join("|")
    };
    let mut rows = Vec::new();
    for row in input.order.iter().map(|row| &input.rows[*row]) {
        let mut text = row.separator.as_ref().map(|label| format!("--{label}--")).unwrap_or_default() + &row.item.label;
        let description = row.item.description.clone().unwrap_or_default();
        if !description.is_empty() {
            text += &format!(" [{description}]");
        }
        if !row.label_highlights.is_empty() {
            text += &format!(" {{{}}}", highlighted(&row.item.label, &row.label_highlights));
        }
        if !row.description_highlights.is_empty() {
            text += &format!(" {{d:{}}}", highlighted(&description, &row.description_highlights));
        }
        rows.push(text);
    }
    rows
}

/// The reference (1.147.0 on the Studio) over port/fixtures/workspace, opened with docs/guide.md, driven through CDP:
/// Cmd+P, the query typed, the rows read from the DOM.
#[gpui::test]
fn quick_open_shows_the_rows_of_the_reference(cx: &mut TestAppContext) {
    let reference: &[(&str, &[&str])] = &[
        ("", &["--recently opened--guide.md [docs]"]),
        ("util", &["--file results--util.ts [src] {util}"]),
        ("ts", &["--file results--main.ts [src] {ts}", "util.ts [src] {ts}", "notes.txt {t|s}"]),
        ("main", &["--file results--main.ts [src] {main}"]),
        ("md", &["--recently opened--guide.md [docs] {md}", "--file results--README.md {md}"]),
        ("src/", &["--file results--main.ts [src] {d:src}", "util.ts [src] {d:src}"]),
        ("s/m", &["--file results--main.ts [src] {m} {d:s|}", "guide.md [docs] {m} {d:s}"]),
        ("src/util", &["--file results--util.ts [src] {util} {d:src}"]),
        ("zzz", &["No matching results"]),
        ("main.ts:2:3", &["--file results--main.ts [src] {main.ts}"]),
        ("guide", &["--recently opened--guide.md [docs] {guide}"]),
        ("notes txt", &["--file results--notes.txt {notes|txt}"]),
        ("READ", &["--file results--README.md {READ}"]),
        ("pkg", &["--file results--package.json {p|k|g}"]),
        ("json", &["--file results--package.json {json}"]),
        ("\"main\"", &["--file results--main.ts [src] {main}"]),
        ("docs guide", &["--file results--guide.md [docs] {guide} {d:docs}"]),
        ("ut ts", &["--file results--util.ts [src] {ut|ts}"]),
        ("./src/main.ts", &["No matching results"]),
        ("src\\main", &["--file results--main.ts [src] {main} {d:src}"]),
        ("mn", &["--file results--main.ts [src] {m|n}"]),
    ];
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/workspace");
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder.clone())), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), app_root.join("keybindings-unused.json"));
        workbench.open_file(folder.join("docs/guide.md"), true, window, cx);
        workbench
    });
    cx.run_until_parked();
    let mut mismatches = Vec::new();
    for (query, expected) in reference {
        cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-p"));
        cx.simulate_input(query);
        cx.run_until_parked();
        let rows = workbench.read_with(cx, reference_rows);
        if rows != *expected {
            mismatches.push(format!("{query:?}: port {rows:?}, reference {expected:?}"));
        }
        cx.simulate_keystrokes("escape");
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

#[gpui::test]
fn quick_open_lists_history_and_files_and_opens_at_the_line(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/workspace");
    let storage = Arc::new(Mutex::new(Storage::in_memory()));
    let guide_uri = crate::uri::Uri::file(&folder.join("docs").join("guide.md").to_string_lossy()).to_string(false);
    let guide = serde_json::json!([{ "editor": { "resource": guide_uri } }]).to_string();
    storage.lock().unwrap().set("history.entries", guide);
    let workspace = storage.clone();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder.clone())), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), app_root.join("keybindings-unused.json"));
        workbench.restore_workspace_state(workspace);
        workbench
    });
    cx.run_until_parked();

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-p"));
    cx.run_until_parked();
    let placeholder = workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().unwrap().placeholder.clone());
    assert_eq!(placeholder.as_deref(), Some("Search files by name (append : to go to line or @ to go to symbol), or paste a link"));
    assert_eq!(workbench.read_with(cx, labels), ["--recently opened--guide.md"]);

    cx.simulate_input("util");
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, labels), ["--file results--util.ts"]);

    cx.simulate_input("zzz");
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, labels), ["No matching results"]);
    // rawSearchService.integrationTest.ts (1.150.0 #351881): a recent filter's ranking is reused, not scored again.
    let reused = workbench.update_in(cx, |workbench, window, cx| {
        let id = workbench.quick_access.files.as_ref().unwrap().input;
        workbench.file_picks(id, "util", window, cx).map(|(entries, _, _)| entries.len())
    });
    assert_eq!(reused, Some(2), "the separator and util.ts, without a background scoring");
    cx.simulate_keystrokes("enter");
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_some()), "no matching results keeps the picker");
    cx.simulate_keystrokes("escape");

    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.quickOpen", vec!["ts".into()], window, cx));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, labels), ["--file results--main.ts", "util.ts", "notes.txt"], "a value given before the files load");
    cx.simulate_keystrokes("escape");

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-p"));
    cx.simulate_input("main.ts:2:3");
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, labels), ["--file results--main.ts"]);
    cx.simulate_keystrokes("enter");
    let (path, selection, preview) = workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().expect("an opened editor");
        (editor.document().path.clone(), editor.selection(), editor.preview)
    });
    assert_eq!(path, folder.join("src/main.ts"));
    assert_eq!(selection, Selection::caret(Position::new(1, 2)));
    assert!(!preview, "Quick Open opens pinned without workbench.editor.enablePreviewFromQuickOpen");
    let stored = storage.lock().unwrap().get("history.entries").map(str::to_owned).unwrap();
    let main_uri = crate::uri::Uri::file(&folder.join("src").join("main.ts").to_string_lossy()).to_string(false);
    assert!(stored.starts_with(&format!(r#"[{{"editor":{{"resource":"{main_uri}""#)), "{stored}");

    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-p"));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, labels), ["--recently opened--main.ts", "guide.md"]);
    cx.simulate_input("gui");
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, labels), ["--recently opened--guide.md"], "history entries are not repeated as file results");

    // The row's first button, Open to the Side: guide.md opens in a new group beside the active one.
    workbench.update_in(cx, |workbench, window, cx| {
        let handle = *workbench.quick_inputs.current().unwrap().active_handles().first().unwrap();
        workbench.with_current_quick_input(window, cx, |input| input.events.push(Event::TriggerItemButton(handle, 0, None)));
    });
    cx.run_until_parked();
    let (groups, path) = workbench.read_with(cx, |workbench, _| (workbench.groups_in_grid_order().len(), workbench.editors.active().unwrap().document().path.clone()));
    assert_eq!((groups, path), (2, folder.join("docs/guide.md")));
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()), "the button closes the picker");
}

/// A window with docs/guide.md, then src/main.ts opened, showing the picker of Quick Open Previous Editor.
fn previous_editor_picker<'a>(cx: &'a mut TestAppContext) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext, std::path::PathBuf) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/workspace");
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder.clone())), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), app_root.join("keybindings-unused.json"));
        workbench.open_file(folder.join("docs/guide.md"), true, window, cx);
        workbench.open_file(folder.join("src/main.ts"), true, window, cx);
        workbench
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.quickOpenPreviousEditor", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, labels), ["--recently opened--main.ts", "guide.md"]);
    (workbench, cx, folder)
}

/// The picker's value and the label of its focused pick.
fn focused_pick(workbench: &Workbench, _: &gpui::App) -> (String, String) {
    let input = workbench.quick_inputs.current().expect("the picker");
    let row = input.focused.expect("a focused pick");
    (input.input_box.value.clone(), input.rows[row].item.label.clone())
}

/// quickAccessActions.ts: `workbench.action.quickOpenPreviousEditor` opens Quick Open with the second pick active, so
/// Enter switches to the previous editor.
#[gpui::test]
fn quick_open_previous_editor_activates_the_second_pick(cx: &mut TestAppContext) {
    let (workbench, cx, folder) = previous_editor_picker(cx);
    let focused = workbench.read_with(cx, focused_pick);
    assert_eq!(focused, (String::new(), "guide.md".to_string()), "the previous editor, not the active one");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()), "Enter closes the picker");
    let active = workbench.read_with(cx, |workbench, _| workbench.editors.active().expect("an editor").document().path.clone());
    assert_eq!(active, folder.join("docs/guide.md"), "Enter opens the previous editor");
}

/// pickerQuickAccess.ts `applyPicks`: the picks of another filter are new items, so the first one is active.
#[gpui::test]
fn typing_after_quick_open_previous_editor_activates_the_first_pick(cx: &mut TestAppContext) {
    let (workbench, cx, _) = previous_editor_picker(cx);
    cx.simulate_input("ts");
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, labels), ["--recently opened--main.ts", "--file results--util.ts", "notes.txt"]);
    assert_eq!(workbench.read_with(cx, focused_pick), ("ts".to_string(), "main.ts".to_string()));
}

/// pickerQuickAccess.ts cancels a provider's picks once the value goes to another provider.
#[gpui::test]
fn a_late_file_result_leaves_the_command_picks_alone(cx: &mut TestAppContext) {
    let (workbench, cx, _) = previous_editor_picker(cx);
    cx.simulate_input(">");
    cx.run_until_parked();
    cx.simulate_keystrokes("down");
    workbench.update_in(cx, |workbench, window, cx| {
        let id = workbench.quick_inputs.current().unwrap().id;
        let input = workbench.quick_inputs.get_mut(id).unwrap();
        let focused = input.focused.expect("a focused command");
        input.rows[focused].item.label = "marked".into();
        workbench.file_query_cache_progress(id, None, window, cx);
    });
    assert_eq!(workbench.read_with(cx, focused_pick), (">".to_string(), "marked".to_string()));
}

/// pickerQuickAccess.ts `fallbackActivePick` is the pick itself, not its place in the list.
#[gpui::test]
fn the_active_pick_stays_active_when_the_same_filter_lists_it_elsewhere(cx: &mut TestAppContext) {
    let (workbench, cx, folder) = previous_editor_picker(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.quick_access.editor_history.add(Recent::File(folder.join("README.md")));
        let id = workbench.quick_inputs.current().unwrap().id;
        workbench.file_query_cache_progress(id, None, window, cx);
    });
    assert_eq!(workbench.read_with(cx, labels), ["--recently opened--README.md", "main.ts", "guide.md"]);
    assert_eq!(workbench.read_with(cx, focused_pick), (String::new(), "guide.md".to_string()));
}

/// historyService.ts: an editor that is no file is in the history by its name while it is open, and neither Save As
/// nor the next start takes it for a file on the disk.
#[gpui::test]
fn an_editor_that_is_no_file_is_recent_only_while_it_is_open(cx: &mut TestAppContext) {
    let (workbench, cx, folder) = previous_editor_picker(cx);
    let run = |id: &str, cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(id, Vec::new(), window, cx)));
        cx.run_until_parked();
    };
    cx.simulate_keystrokes("escape");
    run("workbench.action.files.newUntitledFile", cx);
    cx.simulate_input("a note");
    run("search.action.openNewEditor", cx);
    run("workbench.action.quickOpen", cx);
    assert_eq!(workbench.read_with(cx, labels), ["--recently opened--Search", "a note", "main.ts", "guide.md"]);
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.default_file_path(), folder.join("src"), "Save As starts next to the last file");
        let stored = workbench.workspace_storage.lock().unwrap().get(HISTORY_STORAGE_KEY).unwrap().to_owned();
        assert_eq!(stored.matches("resource").count(), 2, "only files are kept: {stored}");
    });

    cx.simulate_input("note");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.editor_name(workbench.editors.active().unwrap()), "a note"));
    run("workbench.action.revertAndCloseActiveEditor", cx);
    run("workbench.action.quickOpen", cx);
    assert_eq!(workbench.read_with(cx, labels), ["--recently opened--Search", "main.ts", "guide.md"]);
}

/// iconlabel.css: the description sits 0.5em of its 11.7px after the highlighted name's exact width.
#[gpui::test]
fn the_description_follows_the_highlighted_name_s_exact_width(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/workspace");
    let (_, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(Workspace::folder(folder.clone())), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), app_root.join("keybindings-unused.json"));
        workbench
    });
    cx.run_until_parked();
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-p"));
    cx.simulate_input("util");
    cx.run_until_parked();
    let left = |selector: &'static str, cx: &mut gpui::VisualTestContext| f32::from(cx.debug_bounds(selector).unwrap().origin.x);
    // NoopTextSystem shapes "util.ts" 54.6px wide at 13px; a text box rounded up to 55px put the description at 61.
    assert_eq!(left("quick-input-description", cx) - left("quick-input-label", cx), 60.5);
}

/// historyService.ts keeps the editor input of a custom editor, whose resource is the file it shows
/// (customEditorInput.ts), so Quick Open labels the entry with the file's name and not the webview panel's placeholder.
#[gpui::test]
fn a_media_preview_s_history_entry_is_the_file_it_shows(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/webviews/video.mp4");
    let video = std::path::PathBuf::from(crate::uri::Uri::file(&video.to_string_lossy()).fs_path());
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(video.clone(), true, window, cx));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.webview_panels.panels.iter().any(|panel| panel.media.is_some()), "the video opens in its preview");
        assert_eq!(workbench.quick_access.editor_history.files().next(), Some(&video));
    });
    // Picking the entry in Quick Open opens the preview again, not the file in a text editor.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.closeActiveEditor", Vec::new(), window, cx)));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert!(!workbench.webview_panels.panels.iter().any(|panel| panel.media.is_some()), "the preview closed"));
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file_pick(video.clone(), false, window, cx));
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        let active = workbench.editors.active().expect("an active editor");
        assert!(workbench.webview_panels.panels.iter().any(|panel| panel.media.is_some() && panel.shows(active)), "the entry reopens the media preview");
    });
}
