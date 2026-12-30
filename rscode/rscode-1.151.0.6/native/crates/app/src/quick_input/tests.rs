//! Ported from platform/quickinput/test/browser/quickinput.test.ts (the cases about the model, not the DOM),
//! plus the event sequences of extensions/vscode-api-tests quickInput.test.ts.

use super::*;

fn items(labels: &[&str]) -> Vec<Entry> {
    labels
        .iter()
        .enumerate()
        .map(|(handle, label)| match label.strip_prefix("---") {
            Some(separator) => Entry::Separator((!separator.is_empty()).then(|| separator.to_owned())),
            None => Entry::Item(Item { handle: handle as i64, label: label.to_string(), ..Item::default() }),
        })
        .collect()
}

fn pick(labels: &[&str]) -> QuickInput {
    let mut input = QuickInput::new(1, Kind::QuickPick);
    input.set_items(items(labels));
    input
}

fn labels(input: &QuickInput, handles: &[i64]) -> Vec<String> {
    handles
        .iter()
        .map(|handle| {
            input.items().iter().find_map(|entry| match entry {
                Entry::Item(item) if item.handle == *handle => Some(item.label.clone()),
                _ => None,
            })
            .unwrap()
        })
        .collect()
}

/// The events as the api-tests record them: `active`, `selection`, `accept`, `hide`, with their labels.
fn drain(input: &mut QuickInput) -> Vec<String> {
    let events = std::mem::take(&mut input.events);
    events
        .into_iter()
        .map(|event| match event {
            Event::ChangeActive(handles) => format!("active {:?}", labels(input, &handles)),
            Event::ChangeSelection(handles) => format!("selection {:?}", labels(input, &handles)),
            Event::Accept(_) => "accept".into(),
            Event::ChangeValue(value) => format!("value {value}"),
            Event::Hide => "hide".into(),
            Event::TriggerButton(handle, checked) => format!("button {handle} {checked:?}"),
            Event::TriggerItemButton(item, button, checked) => format!("item button {item} {button} {checked:?}"),
            Event::Custom => "custom".into(),
        })
        .collect()
}

fn active(input: &QuickInput) -> Vec<String> {
    labels(input, &input.active_handles())
}

#[test]
fn title_bar_is_hidden_when_empty() {
    let mut input = pick(&[]);
    let mut states = vec![input.shows_title_bar()];
    input.title = Some("Title".into());
    states.push(input.shows_title_bar());
    input.title = None;
    input.buttons = vec![Button { handle: -1, codicon: Some("quick-input-back".into()), ..Button::default() }];
    states.push(input.shows_title_bar());
    input.buttons.clear();
    states.push(input.shows_title_bar());
    assert_eq!(states, [false, true, true, false]);
}

#[test]
fn pick_active_item_is_honored() {
    let mut input = pick(&["bar", "foo"]);
    input.show();
    input.set_active_items(&[1]);
    input.accept_from_ui();
    assert_eq!(labels(&input, &input.selected_handles()), ["foo"]);
}

#[test]
fn selected_items_do_not_hang_over_to_the_next_set_of_items() {
    let mut input = pick(&["step 1"]);
    input.show();
    input.accept_from_ui();
    input.can_select_many = true;
    input.set_items(items(&["a", "b", "c"]));
    input.accept_from_ui();
    assert!(input.selected_handles().is_empty());
}

#[test]
fn on_did_change_active_is_triggered_after_setting_items() {
    let mut input = QuickInput::new(1, Kind::QuickPick);
    input.show();
    input.set_items(items(&["step 1"]));
    assert_eq!(drain(&mut input), [r#"active ["step 1"]"#]);
    assert_eq!(active(&input), ["step 1"]);
}

/// #207832
#[test]
fn item_activation_none_still_triggers_on_did_change_active_after_selection() {
    let mut input = pick(&["step 1"]);
    input.show();
    assert_eq!(active(&input), ["step 1"]);
    input.events.clear();
    input.item_activation = ItemActivation::None;
    input.set_items(items(&["step 1"]));
    assert_eq!(drain(&mut input), ["active []"]);
    assert!(input.active_handles().is_empty());
}

#[test]
fn previous_section_targets_visible_matches_instead_of_hidden_first_children() {
    let mut input = pick(&["apple", "---", "berry", "apricot"]);
    input.sort_by_label = false;
    input.set_value("a".into());
    input.show();
    input.focus(Focus::PreviousSeparator, 0);
    input.accept_from_ui();
    assert_eq!(active(&input), ["apricot"]);
    assert_eq!(labels(&input, &input.selected_handles()), ["apricot"]);
}

#[test]
fn previous_section_moves_to_the_current_section_start_before_the_preceding_section() {
    let mut input = pick(&["A1", "A2", "---", "B1", "B2"]);
    input.show();
    input.focus(Focus::Last, 0);
    let mut seen = Vec::new();
    for _ in 0..3 {
        input.focus(Focus::PreviousSeparator, 0);
        seen.push(active(&input));
    }
    assert_eq!(seen, [["B1"], ["A1"], ["B1"]]);
}

#[test]
fn next_section_wraps_to_the_first_visible_item_when_filtering_hides_the_original_first_item() {
    let mut input = pick(&["hidden", "hit one", "---", "hit two"]);
    input.sort_by_label = false;
    input.set_value("hit".into());
    input.show();
    input.set_active_items(&[3]);
    let mut seen = Vec::new();
    for _ in 0..3 {
        input.focus(Focus::NextSeparator, 0);
        seen.push(active(&input));
    }
    assert_eq!(seen, [["hit one"], ["hit two"], ["hit one"]]);
}

#[test]
fn previous_section_distinguishes_a_section_interior_and_its_first_item() {
    let mut input = pick(&["---A", "A1", "A2", "---B", "B1", "B2"]);
    input.show();
    input.set_active_items(&[5]);
    input.focus(Focus::PreviousSeparator, 0);
    let from_interior = active(&input);
    input.focus(Focus::PreviousSeparator, 0);
    assert_eq!((from_interior, active(&input)), (vec!["B1".to_owned()], vec!["A1".to_owned()]));
}

#[test]
fn section_navigation_starts_at_the_correct_boundary_with_no_active_item() {
    for separator in ["---A", "---"] {
        let mut input = QuickInput::new(1, Kind::QuickPick);
        input.item_activation = ItemActivation::None;
        input.set_items(items(&[separator, "A1", separator, "B1", separator, "C1"]));
        input.show();
        assert!(input.active_handles().is_empty());
        input.focus(Focus::PreviousSeparator, 0);
        let backward = active(&input);
        input.set_active_items(&[]);
        input.focus(Focus::NextSeparator, 0);
        assert_eq!((backward, active(&input)), (vec!["C1".to_owned()], vec!["A1".to_owned()]));
    }
}

#[test]
fn filtering_does_not_carry_a_section_label_across_an_unlabelled_boundary() {
    let mut input = pick(&["---A", "apple", "---", "berry"]);
    input.sort_by_label = false;
    input.show();
    let mut states = Vec::new();
    for query in ["berry", "apple", ""] {
        input.set_value(query.into());
        let sections: Vec<String> = input.order.iter().filter_map(|row| input.rows[*row].separator.clone().filter(|label| !label.is_empty())).collect();
        states.push((query, active(&input), sections));
    }
    let owned = |labels: &[&str]| labels.iter().map(|label| label.to_string()).collect::<Vec<_>>();
    assert_eq!(states, [("berry", owned(&["berry"]), owned(&[])), ("apple", owned(&["apple"]), owned(&["A"])), ("", owned(&["apple"]), owned(&["A"]))]);
}

#[test]
fn a_header_shows_above_its_first_visible_item_and_not_beside_it() {
    let mut entries = items(&["---A", "apple", "avocado"]);
    entries.insert(2, Entry::Header(Header { handle: -1, label: "B".into(), ..Header::default() }));
    let mut input = QuickInput::new(1, Kind::QuickPick);
    input.set_items(entries);
    input.sort_by_label = false;
    input.show();
    let headers = |input: &QuickInput| input.order.iter().map(|row| (input.rows[*row].item.label.clone(), input.rows[*row].header.as_ref().map(|header| header.label.clone()), input.rows[*row].separator.clone())).collect::<Vec<_>>();
    assert_eq!(headers(&input), [("apple".into(), None, Some("A".into())), ("avocado".into(), Some("B".into()), None)]);
    input.set_value("apple".into());
    assert_eq!(headers(&input), [("apple".to_owned(), None, Some("A".to_owned()))]);
}

#[test]
fn api_create_quick_pick_select_second() {
    let mut input = pick(&["eins", "zwei", "drei"]);
    input.show();
    input.focus(Focus::Next, 0);
    input.accept_from_ui();
    input.did_hide();
    assert_eq!(drain(&mut input), [r#"active ["eins"]"#, r#"active ["zwei"]"#, r#"selection ["zwei"]"#, "accept", "hide"]);
}

#[test]
fn api_create_quick_pick_focus_second() {
    let mut input = pick(&["eins", "zwei", "drei"]);
    input.set_active_items(&[1]);
    input.show();
    input.accept_from_ui();
    assert_eq!(drain(&mut input), [r#"active ["zwei"]"#, r#"selection ["zwei"]"#, "accept"]);
}

#[test]
fn api_create_quick_pick_select_first_and_second() {
    let mut input = QuickInput::new(1, Kind::QuickPick);
    input.can_select_many = true;
    input.set_items(items(&["eins", "zwei", "drei"]));
    input.show();
    input.focus(Focus::Next, 0);
    input.toggle();
    input.focus(Focus::Next, 0);
    input.toggle();
    input.accept_from_ui();
    assert_eq!(
        drain(&mut input),
        [r#"active ["eins"]"#, r#"selection ["eins"]"#, r#"active ["zwei"]"#, r#"selection ["eins", "zwei"]"#, "accept"]
    );
    assert_eq!(active(&input), ["zwei"]);
}

#[test]
fn api_create_quick_pick_selection_events() {
    let mut input = pick(&["eins", "zwei", "drei"]);
    input.show();
    input.set_selected_items(&[1]);
    input.set_selected_items(&[2]);
    assert_eq!(drain(&mut input), [r#"active ["eins"]"#, r#"selection ["zwei"]"#, "accept", r#"selection ["drei"]"#, "accept"]);
    assert_eq!(active(&input), ["eins"]);
}

#[test]
fn api_create_quick_pick_continue_after_first_accept() {
    let mut input = pick(&["eins", "zwei"]);
    input.show();
    input.accept_from_ui();
    let first = drain(&mut input);
    input.set_items(items(&["drei", "vier"]));
    input.accept_from_ui();
    assert_eq!(first, [r#"active ["eins"]"#, r#"selection ["eins"]"#, "accept"]);
    assert_eq!(drain(&mut input), [r#"active ["drei"]"#, r#"selection ["drei"]"#, "accept"]);
}

#[test]
fn api_create_quick_pick_hide_show_hide_fires_two_hides() {
    let mut input = QuickInput::new(1, Kind::QuickPick);
    input.show();
    input.did_hide();
    input.did_hide();
    input.show();
    input.did_hide();
    assert_eq!(drain(&mut input), ["hide", "hide"]);
}

#[test]
fn api_match_item_by_label_derived_from_resource_uri() {
    let workspace = Workspace::folder(PathBuf::from("/work"));
    let transfer = [
        json_item(0, Some("a1"), "/work/test1.txt"),
        json_item(1, None, "/work/test2.txt"),
        json_item(2, Some("a3"), "/work/test3.txt"),
    ];
    let mut input = QuickInput::new(1, Kind::QuickPick);
    input.set_items(transfer.iter().map(|item| entry_from_transfer(item, Some(&workspace))).collect());
    input.set_value("test2.txt".into());
    input.show();
    input.accept_from_ui();
    assert_eq!(input.selected_handles(), [1]);
    assert_eq!(labels(&input, &[1]), ["test2.txt"]);
}

#[test]
fn api_match_item_by_description_derived_from_resource_uri() {
    let workspace = Workspace::folder(PathBuf::from("/work"));
    let transfer = [
        json_item(0, Some("a1"), "/work/test1.txt"),
        json_item(1, Some("a2"), "/work/test2.txt"),
        json_item(2, Some("a3"), "/work/test3.txt"),
    ];
    let mut input = QuickInput::new(1, Kind::QuickPick);
    input.set_items(transfer.iter().map(|item| entry_from_transfer(item, Some(&workspace))).collect());
    input.match_on_description = true;
    input.set_value("test2.txt".into());
    input.show();
    input.accept_from_ui();
    assert_eq!(labels(&input, &input.selected_handles()), ["a2"]);
}

#[test]
fn sort_by_label_puts_label_matches_first() {
    let mut input = pick(&["xbar", "foo", "bar"]);
    input.set_value("bar".into());
    input.show();
    let shown: Vec<&str> = input.order.iter().map(|row| input.rows[*row].item.label.as_str()).collect();
    assert_eq!(shown, ["bar", "xbar"]);
}

#[test]
fn input_box_accepts_its_value() {
    let mut input = QuickInput::new(1, Kind::InputBox);
    input.set_value("foo".into());
    input.show();
    input.accept_from_ui();
    assert_eq!(drain(&mut input), ["value foo", "accept"]);
    assert_eq!(input.input_box.value, "foo");
}

fn json_item(handle: i64, label: Option<&str>, path: &str) -> Value {
    serde_json::json!({ "handle": handle, "label": label, "resourceUri": { "scheme": "file", "path": path } })
}

#[test]
fn drag_layout_snaps_clamps_and_clears_window_controls() {
    let window = (1000., 800.);
    let widget = (600., 300.);
    // Near the title bar top and the horizontal center: both snap.
    assert_eq!(drag_layout(15., 190., window, widget, 35., 6.), (6. / 800., 0.5));
    // Near the 25% line.
    assert_eq!(drag_layout(210., 190., window, widget, 35., 6.), (200. / 800., 0.5));
    // Off every snap line: kept as dragged.
    assert_eq!(drag_layout(400., 300., window, widget, 35., 6.), (400. / 800., 600. / 1000.));
    // Past the bottom right corner: clamped inside the window.
    assert_eq!(drag_layout(900., 900., window, widget, 35., 6.), (500. / 800., 700. / 1000.));
    // Over the title bar at the left edge: moved right of the traffic lights.
    assert_eq!(drag_layout(30., 0., window, widget, 35., 6.), (30. / 800., 380. / 1000.));
}

/// label.test.ts 'labels of files in multiroot workspaces are the foldername followed by offset from the folder'.
#[test]
fn path_labels_in_a_multi_root_workspace_start_with_the_folder_name() {
    use config::workspace::WorkspaceFolder;
    let folder = |path: &str, name: &str| WorkspaceFolder::file(PathBuf::from(path), name.into());
    let folders = vec![folder("/folder1/src", "Sources"), folder("/folder1/test", "Tests"), folder("/folder2", "folder2")];
    let workspace = Workspace { file: Some(PathBuf::from("/test.code-workspace")), folders, transient: false };
    let label = |path: &str| path_label(Path::new(path), Some(&workspace));
    assert_eq!(label("/folder1/src/file"), "Sources \u{2022} file");
    assert_eq!(label("/folder1/src/folder/file"), format!("Sources \u{2022} folder{}file", std::path::MAIN_SEPARATOR));
    assert_eq!(label("/folder1/src"), "Sources");
    assert_eq!(label("/folder1/other"), "/folder1/other");
    assert_eq!(label("/folder2/other"), "folder2 \u{2022} other");
}

/// label.test.ts 'file scheme' and 'relative label with explicit path separator', with the `noPrefix` that
/// fileCommands.ts `resourcesToClipboard` passes: no folder name in a multi-root workspace and no `~`.
#[test]
fn copied_path_labels_have_no_prefix() {
    let workspace = Workspace::folder(PathBuf::from("/testWorkspace"));
    let label = |path: &str, relative: bool, separator: &str| path_label_without_prefix(Path::new(path), Some(&workspace), relative, separator);
    assert_eq!(label("/testWorkspace/a/b/c/d", true, "/"), "a/b/c/d");
    assert_eq!(label("/testWorkspace/a/b/c/d", false, "/"), "/testWorkspace/a/b/c/d");
    assert_eq!(label("/testWorkspace/some/folder/test.txt", true, "\\"), "some\\folder\\test.txt");
    assert_eq!(label("/testWorkspace", true, "/"), "");
    assert_eq!(label("/other/file", true, "/"), "/other/file", "outside the workspace: absolute");
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap();
    assert_eq!(label(&format!("{home}/file"), false, "/"), format!("{home}/file").replace('\\', "/"), "never tildified");

    use config::workspace::WorkspaceFolder;
    let folder = |path: &str, name: &str| WorkspaceFolder::file(PathBuf::from(path), name.into());
    let folders = vec![folder("/folder1/src", "Sources"), folder("/folder2", "folder2")];
    let workspace = Workspace { file: Some(PathBuf::from("/test.code-workspace")), folders, transient: false };
    assert_eq!(path_label_without_prefix(Path::new("/folder1/src/folder/file"), Some(&workspace), true, "/"), "folder/file");
    assert_eq!(path_label_without_prefix(Path::new("/folder2/other"), Some(&workspace), true, "/"), "other");
}

/// labels.test.ts 'shorten - not windows' (an empty path in place of its `null`).
#[test]
fn shorten_cuts_each_path_to_its_unique_segments() {
    let paths = |paths: &[&str]| paths.iter().map(|path| path.to_string()).collect::<Vec<_>>();
    let shorten = |paths: &[String]| shorten_with(paths, "/");
    // nothing to shorten
    assert_eq!(shorten(&paths(&["a"])), ["a"]);
    assert_eq!(shorten(&paths(&["a", "b"])), ["a", "b"]);
    assert_eq!(shorten(&paths(&["/a", "/b"])), ["/a", "/b"]);
    assert_eq!(shorten(&paths(&["~/a/b/c", "~/a/b/c"])), ["~/a/b/c", "~/a/b/c"]);
    assert_eq!(shorten(&paths(&["a", "b", "c"])), ["a", "b", "c"]);
    // completely different paths
    assert_eq!(shorten(&paths(&["a/b", "c/d", "e/f"])), ["…/b", "…/d", "…/f"]);
    // same beginning
    assert_eq!(shorten(&paths(&["a", "a/b"])), ["a", "…/b"]);
    assert_eq!(shorten(&paths(&["a/b", "a/b/c"])), ["…/b", "…/c"]);
    assert_eq!(shorten(&paths(&["a", "a/b", "a/b/c"])), ["a", "…/b", "…/c"]);
    assert_eq!(shorten(&paths(&["/a/b", "/a/c"])), ["/a/b", "/a/c"]);
    // same ending
    assert_eq!(shorten(&paths(&["a", "b/a"])), ["a", "b/…"]);
    assert_eq!(shorten(&paths(&["a/b/c", "d/b/c"])), ["a/…", "d/…"]);
    assert_eq!(shorten(&paths(&["a/b/c/d", "f/b/c/d"])), ["a/…", "f/…"]);
    assert_eq!(shorten(&paths(&["d/e/a/b/c", "d/b/c"])), ["…/a/…", "d/b/…"]);
    assert_eq!(shorten(&paths(&["a/b/c/d", "a/f/b/c/d"])), ["a/b/…", "…/f/…"]);
    assert_eq!(shorten(&paths(&["a/b/a", "b/b/a"])), ["a/b/…", "b/b/…"]);
    assert_eq!(shorten(&paths(&["d/f/a/b/c", "h/d/b/c"])), ["…/a/…", "h/…"]);
    assert_eq!(shorten(&paths(&["/x/b", "/y/b"])), ["/x/…", "/y/…"]);
    // same name ending
    assert_eq!(shorten(&paths(&["a/b", "a/c", "a/e-b"])), ["…/b", "…/c", "…/e-b"]);
    // same in the middle
    assert_eq!(shorten(&paths(&["a/b/c", "d/b/e"])), ["…/c", "…/e"]);
    // case-sensitive
    assert_eq!(shorten(&paths(&["a/b/c", "d/b/C"])), ["…/c", "…/C"]);
    // empty or null
    assert_eq!(shorten(&paths(&[""])), ["./"]);
    assert_eq!(shorten(&paths(&["a", "a/b", "a/b/c", "d/b/c", "d/b"])), ["a", "a/b", "a/b/c", "d/b/c", "d/b"]);
    assert_eq!(shorten(&paths(&["a", "a/b", "b"])), ["a", "a/b", "b"]);
    assert_eq!(shorten(&paths(&["", "a", "b", "b/c", "a/c"])), ["./", "a", "b", "b/c", "a/c"]);
    // url paths
    assert_eq!(shorten(&paths(&["https://a.com/b"])), ["https://a.com/b"]);
    assert_eq!(shorten(&paths(&["https://a.com/", "https://b.com/"])), ["https://a.com/", "https://b.com/"]);
    assert_eq!(shorten(&paths(&["https://a.com/b", "https://a.com/c"])), ["https://a.com/b", "https://a.com/c"]);
    assert_eq!(shorten(&paths(&["https://a.com/x/y", "https://b.com/x/y"])), ["https://a.com/…", "https://b.com/…"]);
    assert_eq!(shorten(&paths(&["https://a.com/b", "https://a.com/b/c"])), ["https://a.com/b", "https://a.com/…/c"]);
    assert_eq!(shorten(&paths(&["https://a.com/b", "http://a.com/b"])), ["https://a.com/b", "http://a.com/b"]);
    assert_eq!(shorten(&paths(&["https://a.com/x/y/z", "https://a.com/x/w/z"])), ["https://a.com/…/y/…", "https://a.com/…/w/…"]);
    assert_eq!(shorten(&paths(&["https://a.com/b", "/c/d"])), ["https://a.com/b", "/c/d"]);
    assert_eq!(shorten(&paths(&["https://a.com/x", "/c/x"])), ["https://a.com/…", "/c/x"]);
    assert_eq!(shorten(&paths(&["https://a.com/x/y", "/c/x/y"])), ["https://a.com/…", "/c/x/…"]);
}

/// labels.test.ts 'shorten - windows': the same cuts at `\`, a drive or unc root kept in front.
#[test]
fn shorten_cuts_windows_paths_at_backslashes() {
    let shorten = |paths: &[&str]| shorten_with(&paths.iter().map(|path| path.to_string()).collect::<Vec<_>>(), "\\");
    assert_eq!(shorten(&["\\\\x\\a", "\\\\x\\a"]), ["\\\\x\\a", "\\\\x\\a"]);
    assert_eq!(shorten(&["C:\\a", "C:\\b"]), ["C:\\a", "C:\\b"]);
    assert_eq!(shorten(&["a\\b", "c\\d", "e\\f"]), ["…\\b", "…\\d", "…\\f"]);
    assert_eq!(shorten(&["a", "a\\b", "a\\b\\c"]), ["a", "…\\b", "…\\c"]);
    assert_eq!(shorten(&["x:\\a\\b", "x:\\a\\c"]), ["x:\\…\\b", "x:\\…\\c"]);
    assert_eq!(shorten(&["\\\\a\\b", "\\\\a\\c"]), ["\\\\a\\b", "\\\\a\\c"]);
    assert_eq!(shorten(&["d\\e\\a\\b\\c", "d\\b\\c"]), ["…\\a\\…", "d\\b\\…"]);
    assert_eq!(shorten(&["a\\b\\c", "x:\\0\\a\\b\\c"]), ["a\\b\\c", "x:\\0\\…"]);
    assert_eq!(shorten(&["x:\\a\\b\\c", "x:\\0\\a\\b\\c"]), ["x:\\a\\…", "x:\\0\\…"]);
    assert_eq!(shorten(&["x:\\a\\b", "y:\\x\\a\\b"]), ["x:\\…", "y:\\…"]);
    assert_eq!(shorten(&["\\\\x\\b", "\\\\y\\b"]), ["\\\\x\\…", "\\\\y\\…"]);
    assert_eq!(shorten(&["", "a", "b", "b\\c", "a\\c"]), [".\\", "a", "b", "b\\c", "a\\c"]);
}
