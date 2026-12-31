use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;

use super::{OPEN_COMMAND, column_resize_validation, context_menu_actions, copied_entry, record_chord};
use crate::host_sync::HostSync;
use crate::keybindings::parse_keybinding;
use crate::keybindings_editor::{Entry, EntryMatches, Row, Source};
use crate::languages::Languages;
use crate::menus::MenuAction;
use crate::theme::load_theme;
use crate::workbench::Workbench;

fn entry(keybinding: &str, when: &str, is_default: bool, command_label: &str) -> Entry {
    let row = Row {
        keybinding: parse_keybinding(keybinding),
        command: "workbench.action.files.save".into(),
        command_label: command_label.into(),
        args: None,
        when: when.into(),
        is_default,
        source: if is_default { Source::System } else { Source::User },
        system_wide: false,
    };
    Entry { row, matches: EntryMatches::default() }
}

fn enabled_titles(actions: &[MenuAction]) -> Vec<String> {
    let title = |action: &MenuAction| match action {
        MenuAction::Command { title, enabled: true, .. } => title.clone(),
        MenuAction::Command { title, .. } => format!("({title})"),
        _ => "---".into(),
    };
    actions.iter().map(title).collect()
}

#[test]
fn a_recorded_third_chord_starts_over() {
    let [cmd_k, cmd_s, cmd_j] = ["cmd+k", "cmd+s", "cmd+j"].map(|key| parse_keybinding(key)[0]);
    let mut chords = Vec::new();
    for chord in [cmd_k, cmd_s, cmd_j] {
        record_chord(&mut chords, chord);
    }
    assert_eq!(chords, [cmd_j]);
}

#[test]
fn the_row_menu_enables_what_the_keybinding_allows() {
    let bound_default = context_menu_actions(&entry("cmd+s", "", true, "Save"));
    assert_eq!(
        enabled_titles(&bound_default),
        ["Copy", "Copy Command ID", "Copy Command Title", "---", "Change Keybinding...", "Add Keybinding...", "---", "Remove Keybinding", "(Reset Keybinding)", "---", "Change When Expression", "---", "Show Same Keybindings"]
    );
    let unbound_user = context_menu_actions(&entry("", "", false, ""));
    assert_eq!(
        enabled_titles(&unbound_user),
        ["Copy", "Copy Command ID", "(Copy Command Title)", "---", "Add Keybinding...", "---", "(Remove Keybinding)", "Reset Keybinding", "---", "(Change When Expression)", "---", "(Show Same Keybindings)"]
    );
}

#[test]
fn copy_writes_the_user_settings_form_with_the_when_only_when_set() {
    // usLayoutResolvedKeybinding.ts `_getUserSettingsLabel`: the Meta key is `cmd`, `win` or `meta` by OS.
    let meta = match crate::keybindings::OS {
        crate::keybindings::Os::Macintosh => "cmd",
        crate::keybindings::Os::Windows => "win",
        crate::keybindings::Os::Linux => "meta",
    };
    assert_eq!(copied_entry(&entry("cmd+k cmd+s", "", true, "Save")), format!("{{\n  \"key\": \"{meta}+k {meta}+s\",\n  \"command\": \"workbench.action.files.save\"\n}}"));
    assert!(copied_entry(&entry("cmd+s", "editorFocus", true, "Save")).ends_with("\"when\": \"editorFocus\"\n}"));
}

#[test]
fn a_column_width_must_be_an_integer_percentage() {
    let invalid_type = Some("Please enter an integer.".to_string());
    let invalid_range = Some("Please enter a number greater than 0 and less than or equal to 100.".to_string());
    for (value, message) in [("", None), ("50", None), (" 50%", None), ("0", None), ("100", None), ("0x10", None), ("abc", invalid_type.clone()), (" ", invalid_type), ("101", invalid_range.clone()), ("-1", invalid_range.clone()), ("0x65", invalid_range.clone()), ("99999999999999999999", invalid_range)] {
        assert_eq!(column_resize_validation(value), message, "{value:?}");
    }
}

#[gpui::test]
fn resize_column_sets_the_picked_column_to_a_percentage_of_the_table(cx: &mut TestAppContext) {
    let (workbench, cx, _) = keybindings_editor_window(cx, "resize-column", "");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-s"));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("keybindings.editor.focusKeybindings", Vec::new(), window, cx)));
    cx.run_until_parked();
    let width = workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.columns.size());

    // The When column, then 50.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("list.resizeColumn", Vec::new(), window, cx)));
    cx.run_until_parked();
    cx.simulate_input("when");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    let prompt = workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().and_then(|input| input.prompt.clone()));
    assert_eq!(prompt.as_deref(), Some("Please enter a width in percentage for the 'When' column."));
    cx.simulate_input("150");
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_some_and(|input| input.validation_message.is_some())), "an invalid value keeps the input open");
    cx.simulate_keystrokes("backspace backspace backspace");
    cx.simulate_input("50");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let sizes = workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.columns.sizes());
    assert_eq!(sizes[3], (width / 2.).round(), "{sizes:?}");
    assert_eq!(sizes.iter().sum::<f32>(), width);
    assert!(workbench.update_in(cx, |workbench, window, _| workbench.keybindings_editor.table_focus.is_focused(window)), "focus goes back to the table");
}

#[gpui::test]
fn reduced_motion_shows_the_column_borders_without_hover(cx: &mut TestAppContext) {
    let (workbench, cx, _) = keybindings_editor_window(cx, "reduce-motion", "");
    let border_alpha = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, _| workbench.table_columns_border(window).a);
    workbench.update(cx, |workbench, _| workbench.update_setting("workbench.reduceMotion", json!("off")));
    assert_eq!(border_alpha(cx), 0.);
    workbench.update(cx, |workbench, _| workbench.update_setting("workbench.reduceMotion", json!("on")));
    assert!(border_alpha(cx) > 0.);
}

fn keybindings_editor_window<'a>(cx: &'a mut TestAppContext, name: &str, content: &str) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext, std::path::PathBuf) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-keybindings-editor-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let file = dir.join("User/keybindings.json");
    std::fs::write(&file, content).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings.clone(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.quick_access.menu = crate::command_palette::menu(&[]);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), file.clone());
        workbench.skip_dialogs = true;
        workbench
    });
    (workbench, cx, file)
}

fn filter(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
}

/// keybindingsEditor.ts `SourceColumnRenderer`: the contributing extension's name opens it
/// (`extensionsWorkbenchService.open`).
#[gpui::test]
fn an_extension_source_opens_the_extension(cx: &mut TestAppContext) {
    let (workbench, cx, file) = keybindings_editor_window(cx, "extension-source", "");
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let markdown = scan_extension(&app_root.join("extensions/markdown-language-features"), true).unwrap();
    workbench.update(cx, |workbench, _| {
        workbench.load_keybindings(crate::keybindings::default_keybindings(std::slice::from_ref(&markdown)), file);
        workbench.extensions_viewlet.installed = vec![markdown.clone()];
        workbench.extensions = vec![markdown];
    });
    search(&workbench, "@command:markdown.showPreviewToSide", cx);
    assert_eq!(shown_commands(&workbench, cx), ["markdown.showPreviewToSide"]);
    let label = cx.debug_bounds("keybinding-extension-0").expect("the source column links the extension").center();
    cx.simulate_click(label, gpui::Modifiers::none());
    let opened: Vec<String> = workbench.read_with(cx, |workbench, _| workbench.extension_editors.iter().map(|editor| editor.id.to_lowercase()).collect());
    assert_eq!(opened, ["vscode.markdown-language-features"]);
}

fn shown_commands(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.entries.iter().map(|entry| entry.row.command.clone()).collect())
}

fn search(workbench: &gpui::Entity<Workbench>, query: &str, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(OPEN_COMMAND, vec![json!(query)], window, cx)));
    filter(cx);
}

#[gpui::test]
fn keys_define_a_keybinding_that_lands_in_keybindings_json(cx: &mut TestAppContext) {
    let (workbench, cx, file) = keybindings_editor_window(cx, "define", "");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-s"));
    assert!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.open));
    assert!(shown_commands(&workbench, cx).len() > 100, "every command is listed");

    // Cmd+Down goes from the search to the table, Enter there defines the focused row's keys. Escape in the
    // define widget closes the modal, as in 1.147.0: its capture listener runs closeModalEditor first.
    cx.simulate_input("copy");
    filter(cx);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-down"));
    assert!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.open), "Cmd+Down keeps the modal");
    cx.simulate_keystrokes("enter");
    assert!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.define.is_some()), "Enter in the table opens the define widget");
    cx.simulate_keystrokes("escape");
    assert!(workbench.read_with(cx, |workbench, _| !workbench.keybindings_editor.open));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-s"));
    filter(cx);
    assert!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.search.value.is_empty()), "the modal opens with an empty search");

    // Typed text filters 300ms later. Escape closes the modal even with a search value: closeModalEditor's
    // weight (WorkbenchContrib + 10) outranks clearSearchResults' (WorkbenchContrib).
    cx.simulate_input("clear command history");
    filter(cx);
    assert_eq!(shown_commands(&workbench, cx), ["workbench.action.clearCommandHistory"]);
    cx.simulate_keystrokes("escape");
    assert!(workbench.read_with(cx, |workbench, _| !workbench.keybindings_editor.open));

    // Configure Keybinding's query focuses the one row; Enter defines its keys, Enter writes them.
    search(&workbench, "@command:workbench.action.clearCommandHistory", cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.selected), Some(0));
    cx.simulate_keystrokes("enter");
    assert!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.define.is_some()), "Enter opens the define widget");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-j"));
    let k_j = crate::keybindings::primary_keys("secondary-k secondary-j").replace('-', "+");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.define.as_ref().unwrap().chords.clone()), parse_keybinding(&k_j));
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains(&format!("\"key\": \"{k_j}\"")) && written.contains("\"command\": \"workbench.action.clearCommandHistory\""), "{written}");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.entries[0].row.keybinding.clone()), parse_keybinding(&k_j));

    // Cmd+Backspace (Delete outside macOS) removes it; the list keys move through the rows, Escape in the table closes the modal.
    cx.simulate_keystrokes(if matches!(crate::keybindings::OS, crate::keybindings::Os::Macintosh) { "cmd-backspace" } else { "delete" });
    cx.run_until_parked();
    assert!(!std::fs::read_to_string(&file).unwrap().contains(&k_j));
    search(&workbench, "workbench.action", cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("keybindings.editor.focusKeybindings", Vec::new(), window, cx)));
    cx.simulate_keystrokes("home down down up");
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.selected), Some(1));
    cx.simulate_keystrokes("escape");
    assert!(workbench.read_with(cx, |workbench, _| !workbench.keybindings_editor.open));
}

#[gpui::test]
fn writes_wait_until_an_open_keybindings_json_is_saved(cx: &mut TestAppContext) {
    let content = "// Place your key bindings in this file to override the defaults\n[\n  { \"key\": \"cmd+k cmd+j\", \"command\": \"workbench.action.clearCommandHistory\" }\n]";
    let (workbench, cx, file) = keybindings_editor_window(cx, "dirty", content);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_disk_resource(files::user_data::SCHEME, file.clone(), true, window, cx));
    cx.simulate_input("x");
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().is_dirty()));

    // The bound row's Remove Keybinding refuses, the file keeps the keybinding.
    search(&workbench, "@command:workbench.action.clearCommandHistory", cx);
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.entries[0].row.keybinding.clone()), parse_keybinding("cmd+k cmd+j"));
    cx.simulate_keystrokes(if matches!(crate::keybindings::OS, crate::keybindings::Os::Macintosh) { "cmd-backspace" } else { "delete" });
    cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), content);
    // keybindingsEditor.ts `onKeybindingEditingError`: an error notification, not a dialog.
    let errors = workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().map(|item| (item.severity, item.message.raw.clone())).collect::<Vec<_>>());
    assert_eq!(errors, [(crate::notifications::Severity::Error, super::DIRTY_FILE_ERROR.to_owned())]);
    assert!(workbench.read_with(cx, |workbench, _| workbench.dialogs.is_empty()));
}

#[gpui::test]
fn the_modal_blocks_the_command_palette_key_but_not_the_command(cx: &mut TestAppContext) {
    let (workbench, cx, _) = keybindings_editor_window(cx, "palette", "");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-s"));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-shift-p"));
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_none()), "modalEditorPart.ts stops workbench.action.showCommands");

    // The menu bar's View > Command Palette... runs the command itself; the quick input draws above the modal.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.showCommands", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_some() && workbench.keybindings_editor.open));
}

/// `workbench.editor.useModal` `off`: no modal part, so modalEditorPart.ts stops no key.
#[gpui::test]
fn with_use_modal_off_the_command_palette_key_runs(cx: &mut TestAppContext) {
    let (workbench, cx, _) = keybindings_editor_window(cx, "palette-modal-off", "");
    workbench.update(cx, |workbench, _| workbench.update_user_setting("workbench.editor.useModal", serde_json::json!("off")));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-s"));
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-shift-p"));
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_some()));
}

/// Type navigation in the table (keybindingsEditor.ts `keyboardNavigationLabelProvider`: the command label, else the
/// id), and `list.toggleSelection` taking the focused row out of the selection until the focus moves.
#[gpui::test]
fn typing_in_the_table_focuses_the_next_matching_command(cx: &mut TestAppContext) {
    let (workbench, cx, _) = keybindings_editor_window(cx, "type-navigation", "");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-s"));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("keybindings.editor.focusKeybindings", Vec::new(), window, cx)));
    cx.run_until_parked();
    let focused_label = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let (labels, focus) = workbench.keybindings_table_navigation_labels();
            focus.map(|index| labels[index].clone())
        })
    };
    cx.simulate_keystrokes("t");
    let first = focused_label(cx).expect("a row starts with t");
    assert!(first.to_lowercase().starts_with('t'), "{first}");
    cx.simulate_keystrokes("o");
    let second = focused_label(cx).unwrap();
    assert!(second.to_lowercase().starts_with("to"), "{second}");
    cx.executor().advance_clock(Duration::from_millis(800));
    cx.run_until_parked();

    let selected = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.keybindings_editor.selected, workbench.keybindings_editor.unselected));
    let focus = selected(cx).0;
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("list.toggleSelection", Vec::new(), window, cx)));
    assert_eq!(selected(cx), (focus, true));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("list.focusAnyDown", Vec::new(), window, cx)));
    assert_eq!(selected(cx), (focus.map(|index| index + 1), false));
}

/// keybindingsEditorModel.ts `wordMatchesMetaModifier`: the open editor searches with the build's modifier words,
/// `super` on Linux, `cmd` on macOS, `win` on Windows.
#[gpui::test]
fn the_search_matches_the_builds_meta_word(cx: &mut TestAppContext) {
    // F19: no default table binds it (macOS binds Cmd+F9 to chat.nextFileTree).
    let keybindings = r#"[{ "key": "meta+f19", "command": "test.meta" }, { "key": "ctrl+f19", "command": "test.ctrl" }]"#;
    let (workbench, cx, _) = keybindings_editor_window(cx, "meta-word", keybindings);
    let meta = match crate::keybindings::OS {
        crate::keybindings::Os::Linux => "super",
        crate::keybindings::Os::Macintosh => "cmd",
        crate::keybindings::Os::Windows => "win",
    };
    search(&workbench, &format!("{meta} f19"), cx);
    assert_eq!(shown_commands(&workbench, cx), ["test.meta"]);
}

#[test]
fn translated_shortcut_conflicts_keep_the_recorded_chord_and_command() {
    let binding = entry("ctrl+k ctrl+s", "editorFocus", false, "Save");
    let original = copied_entry(&binding);
    {
        let _pack = crate::nls::test_pack::set(json!({
            "vs/workbench/contrib/preferences/browser/keybindingWidgets": {
                "defineKeybinding.oneExists": "Skrót ma jedno polecenie",
                "defineKeybinding.existing": "Liczba poleceń ze skrótem: {0}"
            },
            "vs/workbench/contrib/preferences/browser/keybindingsEditor": { "showSameKeybindings": "Pokaż te same skróty" }
        }));
        assert_eq!(super::conflict_message(0), None);
        assert_eq!(
            super::conflict_message(1).as_deref(),
            Some("Skrót ma jedno polecenie")
        );
        assert_eq!(
            super::conflict_message(3).as_deref(),
            Some("Liczba poleceń ze skrótem: 3")
        );
        assert_eq!(
            enabled_titles(&context_menu_actions(&binding))
                .last()
                .unwrap(),
            "Pokaż te same skróty"
        );
        assert_eq!(copied_entry(&binding), original);
    }
    assert_eq!(
        super::conflict_message(2).as_deref(),
        Some("2 existing commands have this keybinding")
    );
}

/// keybindingWidgets.ts: the define widget's input is a native input with `text-align: center`, so its caret sits in
/// the middle of the empty box and follows the recorded keys.
#[gpui::test]
fn the_define_widget_caret_follows_the_recorded_keys(cx: &mut TestAppContext) {
    let (workbench, cx, _file) = keybindings_editor_window(cx, "define-caret", "");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-s"));
    cx.simulate_input("copy");
    filter(cx);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-down"));
    cx.simulate_keystrokes("enter");
    assert!(workbench.read_with(cx, |workbench, _| workbench.keybindings_editor.define.is_some()), "Enter opens the define widget");
    let input = cx.debug_bounds("define-keybinding-input").expect("the define widget has its input");
    let empty = cx.debug_bounds("define-keybinding-caret").expect("the define widget's input has a caret");
    assert_eq!(empty.size.width, gpui::px(1.));
    assert!((empty.center().x - input.center().x).abs() < gpui::px(1.), "the empty input centers its caret");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k"));
    let recorded = cx.debug_bounds("define-keybinding-caret").unwrap();
    assert!(recorded.origin.x > empty.origin.x + gpui::px(10.), "the caret follows the recorded keys");
}

/// keybindingWidgets.ts `printKeybinding`: a chord with no dispatch chord (a lone modifier) is incomplete, and the next
/// key replaces it instead of starting a second chord.
#[test]
fn a_recorded_lone_modifier_is_replaced_by_the_next_key() {
    let lone_ctrl = crate::keybindings::Chord::from_keystroke(&gpui::Keystroke { modifiers: gpui::Modifiers::control(), key: "control".into(), key_char: None });
    let [cmd_k, ctrl_j] = ["cmd+k", "ctrl+j"].map(|key| parse_keybinding(key)[0]);
    let mut chords = Vec::new();
    record_chord(&mut chords, lone_ctrl);
    record_chord(&mut chords, cmd_k);
    assert_eq!(chords, [cmd_k]);
    record_chord(&mut chords, lone_ctrl);
    record_chord(&mut chords, ctrl_j);
    assert_eq!(chords, [cmd_k, ctrl_j], "the second chord replaces the incomplete one");
}

/// A modifier going down comes as a modifiers change: the define widget shows it as an incomplete chord, the key
/// pressed with it replaces it, and a modifier going up records nothing.
#[gpui::test]
fn the_define_widget_records_a_held_modifier_until_the_next_key(cx: &mut TestAppContext) {
    let (workbench, cx, _file) = keybindings_editor_window(cx, "define-modifier", "");
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-s"));
    cx.simulate_input("copy");
    filter(cx);
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-down"));
    cx.simulate_keystrokes("enter");
    let recorded = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| crate::keybindings::user_settings_label(&workbench.keybindings_editor.define.as_ref().unwrap().chords))
    };
    cx.simulate_modifiers_change(gpui::Modifiers::control());
    assert_eq!(recorded(&workbench, cx), "ctrl");
    cx.simulate_modifiers_change(gpui::Modifiers { control: true, shift: true, ..Default::default() });
    assert_eq!(recorded(&workbench, cx), "ctrl+shift");
    cx.simulate_keystrokes("ctrl-shift-k");
    assert_eq!(recorded(&workbench, cx), "ctrl+shift+k");
    cx.simulate_modifiers_change(gpui::Modifiers::default());
    assert_eq!(recorded(&workbench, cx), "ctrl+shift+k", "a modifier going up records nothing");
}
