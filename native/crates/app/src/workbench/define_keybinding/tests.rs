use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::TestAppContext;
use serde_json::{Value, json};

use super::{DEFINE_KEYBINDING_COMMAND, KeybindingMark, key_mark, keybinding_marks};
use crate::host_sync::HostSync;
use crate::keybindings::user_settings_fuzzy_equals;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;

/// The US layout as native-keymap reads it (the keyboard mapper tests' mac_en_us and win_en_us fixtures).
fn us_mapping() -> Value {
    match crate::keybindings::OS {
        crate::keybindings::Os::Windows => crate::keyboard_mapper::tests::raw_mapping("win_en_us"),
        _ => crate::keyboard_mapper::tests::raw_mapping("mac_en_us"),
    }
}

#[test]
fn user_settings_fuzzy_equals_as_upstream() {
    // keybindingsEditorContribution.test.ts, issue #23335.
    assert!(user_settings_fuzzy_equals("ctrl+a", "CTRL+A"));
    assert!(user_settings_fuzzy_equals("ctrl+shift+a", "shift+ctrl+a"));
    assert!(!user_settings_fuzzy_equals("ctrl+[KeyA]", "ctrl+a"));
    assert!(user_settings_fuzzy_equals("cmd+shift+p", "shift-cmd-p"));
}

#[test]
fn keys_the_layout_cannot_type_are_errors_and_odd_spellings_info() {
    let us = us_mapping();
    // `ctrl`: Windows spells the Meta key `win` in user settings, so `cmd+k` is info there.
    assert_eq!(key_mark("ctrl+k ctrl+;", &us), None);
    assert_eq!(key_mark("shift+ctrl+p", &us), None, "the modifier order does not matter");
    let unproducible = Some((true, "You won't be able to produce this key combination under your current keyboard layout.".to_owned()));
    assert_eq!(key_mark("ctrl+abnt_c1", &us), unproducible, "the US layout has no ABNT_C1 key");
    // windowsKeyboardMapper.ts marks the Unknown key code as existing (ScanCode.None's immutable key code), so an
    // unknown key name resolves there, to the `win+unknown` that `_userSettingsFuzzyEquals` takes as the same key.
    let unknown = match crate::keybindings::OS {
        crate::keybindings::Os::Windows => None,
        _ => unproducible,
    };
    assert_eq!(key_mark("cmd+nokey", &us), unknown);
    // German: no key types `;` on its own, the semicolon is Shift+Comma.
    let german = json!({ "Comma": { "vkey": "VK_OEM_COMMA", "value": ",", "withShift": ";", "withAltGr": "", "withShiftAltGr": "" } });
    // `;` is Shift+Comma there, so the key string is not what the layout shows (`isWYSIWYG` false); Windows
    // dispatches on key codes, and the layout has no `;` key code.
    let semicolon = match crate::keybindings::OS {
        crate::keybindings::Os::Linux => Some((false, "**Shift+Super+,** for your current keyboard layout.".to_owned())),
        crate::keybindings::Os::Windows => Some((true, "You won't be able to produce this key combination under your current keyboard layout.".to_owned())),
        crate::keybindings::Os::Macintosh => Some((false, "**⇧⌘,** for your current keyboard layout.".to_owned())),
    };
    assert_eq!(key_mark("cmd+;", &german), semicolon);
    assert_eq!(key_mark("cmd+[", &german).map(|(error, _)| error), Some(true));
    assert_eq!(key_mark("cmd+oem_1", &us).map(|(error, _)| error), Some(false), "abnt_ and oem_ names are always info");
}

#[test]
fn each_key_string_of_the_array_is_marked_where_it_stands() {
    let lines: Vec<String> = [
        "[",
        "\t{ \"key\": \"ctrl+abnt_c1\", \"command\": \"a\" },",
        "\t{ \"key\": \"ctrl+k\", \"command\": \"b\" },",
        "\t{ \"command\": \"c\", \"key\": \"cmd+oem_1\" }",
        "]",
    ]
    .map(String::from)
    .to_vec();
    let marks = keybinding_marks(&lines, "\n", &us_mapping());
    let found: Vec<_> = marks.iter().map(|KeybindingMark { line, columns, error, .. }| (*line, columns.clone(), *error)).collect();
    assert_eq!(found, vec![(1, 10..24, true), (3, 26..37, false)]);
}

/// A workbench over `User/keybindings.json` holding `text` in a temp dir named after `name`.
fn keybindings_workbench<'a>(cx: &'a mut TestAppContext, name: &str, text: &str) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext, PathBuf, PathBuf) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let file = dir.join("User/keybindings.json");
    std::fs::write(&file, text).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(
            theme,
            app_root.clone(),
            None,
            Languages::new(&[]),
            settings.clone(),
            HostSync::new(std::sync::mpsc::channel().0),
            cx,
        );
        workbench.set_command_palette_menu(crate::command_palette::menu(&[]));
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), file.clone());
        workbench
    });
    (workbench, cx, dir, file)
}

/// keybindingsEditorContribution.ts `_createDecoration`: the mark's `hoverMessage` shows in the editor hover.
#[gpui::test]
fn the_editor_hover_shows_the_message_of_a_marked_key(cx: &mut TestAppContext) {
    // An unknown key resolves on Windows (see above), where ABNT_C1 is an error or info by the layout.
    let key = if crate::keybindings::OS == crate::keybindings::Os::Windows { "ctrl+abnt_c1" } else { "cmd+nokey" };
    let (_, message) = key_mark(key, &crate::keyboard_layout::current_raw_mapping()).expect("the key is marked");
    let (workbench, cx, dir, file) = keybindings_workbench(cx, "keybinding-mark-hover", &format!("[{{ \"key\": \"{key}\" }}]"));
    workbench.update_in(cx, |workbench, window, cx| workbench.open_disk_resource(files::user_data::SCHEME, file.clone(), true, window, cx));
    cx.executor().advance_clock(super::MARKS_DELAY);
    cx.run_until_parked();
    workbench.update(cx, |workbench, cx| {
        workbench.editors.active_mut().unwrap().set_selections(vec![crate::editor::Selection::caret(crate::editor::Position::new(0, 12))]);
        workbench.show_content_hover_at_cursor(false, cx);
    });
    cx.run_until_parked();
    let values = workbench.read_with(cx, |workbench, _| {
        let shown = workbench.content_hover.shown.as_ref().expect("the hover shows");
        let contents = shown.parts.iter().map(|part| match &part.content {
            crate::workbench::content_hover::PartContent::Markdown(contents) => contents[0]["value"].clone(),
            _ => Value::Null,
        });
        contents.collect::<Vec<_>>()
    });
    assert_eq!(values, vec![json!(message)]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn define_keybinding_inserts_a_rule_into_the_user_keybindings_json(cx: &mut TestAppContext) {
    let (workbench, cx, dir, file) = keybindings_workbench(cx, "define-keybinding", "[\n]");
    std::fs::write(dir.join("other.json"), "[\n]").unwrap();
    let resource = crate::editor::uri_string(files::user_data::SCHEME, &file);
    workbench.read_with(cx, |workbench, _| {
        let default = workbench.keybindings.defaults.iter().find(|item| item.command == DEFINE_KEYBINDING_COMMAND).unwrap();
        assert_eq!(
            default.when.as_ref().unwrap().serialize(),
            format!("resource == '{resource}'"),
            "the reference's temp profile is not in the condition"
        );
        let palette = workbench.quick_access.menu.iter().find(|item| item.id == DEFINE_KEYBINDING_COMMAND).unwrap();
        assert_eq!(palette.precondition.as_ref().unwrap().serialize(), format!("resource == '{resource}'"));
    });

    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("other.json"), true, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-k"));
    assert!(!workbench.read_with(cx, |workbench, _| workbench.define_widget_shown(true)), "another file has no Define Keybinding");

    workbench.update_in(cx, |workbench, window, cx| workbench.open_disk_resource(files::user_data::SCHEME, file.clone(), true, window, cx));
    cx.run_until_parked();
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k secondary-k"));
    cx.run_until_parked();
    assert!(
        workbench.read_with(cx, |workbench, _| workbench.define_widget_shown(true)),
        "Cmd+K Cmd+K shows the define widget over keybindings.json"
    );
    cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-u enter"));
    let text = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.join("\n"));
    // SmartSnippetInserter puts it right after `[`; the snippet's tabs become the file's 4 spaces.
    let primary = if crate::keybindings::OS == crate::keybindings::Os::Macintosh { "cmd" } else { "ctrl" };
    assert_eq!(text, format!("[{{\n    \"key\": \"{primary}+u\",\n    \"command\": \"commandId\",\n    \"when\": \"editorTextFocus\"\n}}\n]"));
    assert!(!workbench.read_with(cx, |workbench, _| workbench.define_widget_shown(true)));
    let _ = std::fs::remove_dir_all(&dir);
}
