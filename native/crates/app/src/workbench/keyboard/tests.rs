//! Ported from platform/keybinding/test/common/abstractKeybindingService.test.ts: `_doDispatch` through the workbench's
//! window-level key listener. Keys are user settings strings; `shouldPreventDefault` is not observable from a GPUI
//! keystroke interceptor, so the cases check the commands run and the status messages.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::Value;

use crate::commands::Outcome;
use crate::contextkey::Expr;
use crate::host_sync::HostSync;
use crate::keybindings::{Item, parse_keybinding};
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;

type Calls = Rc<RefCell<Vec<(String, Vec<Value>)>>>;

fn kb_item(keybinding: &str, command: &str, when: Option<&str>) -> Item {
    Item::new(parse_keybinding(keybinding), command, None, when.map(|when| Expr::deserialize(when).unwrap()), true)
}

#[test]
fn ordinary_terminal_keys_skip_context_but_conditional_bindings_get_one_fresh_snapshot() {
    use std::cell::{Cell, LazyCell};
    use std::collections::HashMap;

    use crate::keybindings::{Resolution, Resolver};

    let resolver = Resolver::new(vec![kb_item("b", "always", None), kb_item("m", "inTerminal", Some("terminalFocus && !terminalFindFocused"))], Vec::new());
    let snapshots = Cell::new(0);
    let resolve = |key: &str, focused: bool| {
        let context = super::DispatchContext(LazyCell::new(|| {
            snapshots.set(snapshots.get() + 1);
            HashMap::from([("terminalFocus".to_owned(), Value::Bool(focused)), ("terminalFindFocused".to_owned(), Value::Bool(false))]).into()
        }));
        resolver.resolve(&context, &[], parse_keybinding(key)[0])
    };
    assert_eq!(resolve("a", true), Resolution::NoMatchingKb);
    assert!(matches!(resolve("b", true), Resolution::KbFound { command, .. } if command == "always"));
    assert_eq!(snapshots.get(), 0);
    assert!(matches!(resolve("m", true), Resolution::KbFound { command, .. } if command == "inTerminal"));
    assert_eq!(snapshots.get(), 1);
    assert_eq!(resolve("m", false), Resolution::NoMatchingKb);
    assert_eq!(snapshots.get(), 2);
}

/// A workbench whose only keybindings are `items`, with every command they name recording its calls.
fn workbench_with(items: Vec<Item>, cx: &mut TestAppContext) -> (Entity<Workbench>, &mut VisualTestContext, Calls) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let calls: Calls = Rc::default();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        for id in items.iter().map(|item| item.command.clone()).filter(|id| !id.is_empty()) {
            let calls = calls.clone();
            workbench.commands.register(id.clone(), move |_, args, _, _| {
                calls.borrow_mut().push((id.clone(), args));
                Outcome::done()
            });
        }
        workbench.set_default_keybindings(items);
        workbench.set_user_keybindings(Vec::new());
        workbench
    });
    (workbench, cx, calls)
}

/// Presses `key` and returns the commands it ran, the chord status and the status bar message after it.
fn press(workbench: &Entity<Workbench>, key: &str, cx: &mut VisualTestContext, calls: &Calls) -> (Vec<String>, Option<String>, Option<String>) {
    workbench.update_in(cx, |workbench, window, cx| workbench.dispatch_key(&crate::parse_keystroke(key).unwrap(), true, window, cx));
    cx.run_until_parked();
    let ran = calls.borrow_mut().drain(..).map(|(id, _)| id).collect();
    workbench.read_with(cx, |workbench, _| (ran, workbench.chord_status(), workbench.status_message.as_ref().map(|(message, _)| message.clone())))
}

fn set_context(workbench: &Entity<Workbench>, key: &str, value: Option<bool>, cx: &mut VisualTestContext) {
    workbench.update(cx, |workbench, _| match value {
        Some(value) => drop(workbench.context_keys.insert(key.to_string(), Value::Bool(value))),
        None => drop(workbench.context_keys.remove(key)),
    });
}

/// `cmd` is the Windows key outside macOS, so the labels follow the OS.
fn key_label(keybinding: &str) -> String {
    crate::keybindings::label(&parse_keybinding(keybinding))
}

fn waiting() -> String {
    format!("({}) was pressed. Waiting for second key of chord...", key_label("cmd+k"))
}

#[gpui::test]
fn a_single_chord_keybinding_is_dispatched(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k", "myCommand", None)], cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec!["myCommand".into()], None, None));
}

#[gpui::test]
fn a_multi_chord_keybinding_is_dispatched(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k cmd+i", "myCommand", None)], cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec![], Some(waiting()), None));
    assert_eq!(press(&workbench, "cmd-i", cx, &calls), (vec!["myCommand".into()], None, None));
}

#[gpui::test]
fn a_single_chord_keybinding_with_an_empty_command_unbinds_it(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k", "myCommand", None), kb_item("cmd+k", "", None)], cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec![], None, None));
}

#[gpui::test]
fn a_multi_chord_keybinding_with_an_empty_command_is_not_a_command(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k cmd+i", "myCommand", None), kb_item("cmd+k cmd+i", "", None)], cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec![], Some(waiting()), None));
    assert_eq!(press(&workbench, "cmd-i", cx, &calls), (vec![], None, Some(format!("The key combination ({}, {}) is not a command.", key_label("cmd+k"), key_label("cmd+i")))));
}

#[gpui::test]
fn issue_16498_chord_mode_is_quit_for_invalid_chords(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k cmd+x", "chordCommand", None), kb_item("backspace", "simpleCommand", None)], cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec![], Some(waiting()), None));
    assert_eq!(press(&workbench, "backspace", cx, &calls), (vec![], None, Some(format!("The key combination ({}, Backspace) is not a command.", key_label("cmd+k")))));
    assert_eq!(press(&workbench, "backspace", cx, &calls).0, ["simpleCommand"]);
}

#[gpui::test]
fn keybindings_are_not_dispatched_while_an_ime_composition_is_in_progress(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k", "myCommand", None)], cx);
    workbench.update(cx, |workbench, _| workbench.marked_text = Some(0..1));
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec![], None, None));
    workbench.update(cx, |workbench, _| workbench.marked_text = None);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls).0, ["myCommand"]);
}

#[cfg(target_os = "macos")]
#[gpui::test]
fn keybindings_wait_while_the_terminal_composes(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k", "myCommand", None)], cx);
    cx.update(|window, _| window.activate_window());
    let id = workbench.update_in(cx, |workbench, window, cx| {
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        let id = workbench.add_terminal(launch, None, window, cx);
        workbench.show_terminal_tab(window, cx);
        id
    });
    cx.run_until_parked();
    workbench.update(cx, |workbench, _| workbench.terminal_view.instance_mut(id).unwrap().preedit = Some("한".into()));
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec![], None, None));
    workbench.update(cx, |workbench, _| workbench.terminal_view.instance_mut(id).unwrap().preedit = None);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls).0, ["myCommand"]);
    // A preedit left on a terminal the focus moved away from holds nothing. Dispatch before a repaint could drop it.
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.terminal_view.instance_mut(id).unwrap().preedit = Some("한".into());
        window.focus(&workbench.editor_focus, cx);
        workbench.dispatch_key(&crate::parse_keystroke("cmd-k").unwrap(), true, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(calls.borrow_mut().drain(..).map(|(id, _)| id).collect::<Vec<_>>(), ["myCommand"]);
}

#[cfg(target_os = "linux")]
#[gpui::test]
fn linux_terminal_dispatches_russian_layout_text_once(cx: &mut TestAppContext) {
    use gpui::{KeyDownEvent, Keystroke, Modifiers, PlatformInput};

    let (workbench, cx, _) = workbench_with(Vec::new(), cx);
    let received = Rc::new(RefCell::new(String::new()));
    let sink = received.clone();
    cx.update(|window, _| window.activate_window());
    workbench.update_in(cx, |workbench, window, cx| {
        let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
        let id = workbench.add_terminal(launch, None, window, cx);
        workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |text| sink.borrow_mut().push_str(text)));
        workbench.show_terminal_tab(window, cx);
    });
    cx.run_until_parked();

    let key_down = |cx: &mut VisualTestContext, key: &str, text: &str, modifiers: Modifiers| {
        let keystroke = Keystroke { key: key.into(), key_char: Some(text.into()), modifiers };
        let event = KeyDownEvent { keystroke, is_held: false, prefer_character_input: false };
        cx.update(|window, cx| window.dispatch_event(PlatformInput::KeyDown(event), cx).propagate)
    };
    // Both XKB paths: a guessed US physical key and an untranslated keysym name.
    for (key, text, modifiers) in [
        ("g", "П", Modifiers::shift()),
        ("h", "р", Modifiers::none()),
        ("cyrillic_i", "и", Modifiers::none()),
        ("d", "в", Modifiers::none()),
        ("t", "е", Modifiers::none()),
        ("n", "т", Modifiers::none()),
        ("cyrillic_io", "Ё", Modifiers::shift()),
        ("numerosign", "№", Modifiers::none()),
        ("c", "с", Modifiers::control()),
    ] {
        assert!(!key_down(cx, key, text, modifiers), "do not insert {key} again via the platform input handler");
    }
    assert_eq!(received.borrow().as_str(), "ПриветЁ№\x03");
    received.borrow_mut().clear();
    for modifiers in [Modifiers::control(), Modifiers::alt(), Modifiers::super_key(), Modifiers::function()] {
        key_down(cx, "cyrillic_a", "а", modifiers);
        assert!(received.borrow().is_empty(), "unexpected terminal input for {modifiers:?}");
    }
    workbench.update(cx, |workbench, _| workbench.marked_text = Some(0..1));
    key_down(cx, "cyrillic_a", "а", Modifiers::none());
    workbench.update(cx, |workbench, _| {
        workbench.marked_text = None;
        workbench.keybindings.chords.push((parse_keybinding("ctrl+k")[0], "Ctrl+K".into()));
    });
    key_down(cx, "cyrillic_a", "а", Modifiers::none());
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.keybindings.chords.clear();
        window.focus(&workbench.editor_focus, cx);
    });
    key_down(cx, "cyrillic_a", "а", Modifiers::none());
    assert!(received.borrow().is_empty());
}

#[gpui::test]
fn can_trigger_command_that_is_sharing_keybinding_with_chord(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k cmd+x", "chordCommand", None), kb_item("cmd+k", "simpleCommand", Some("key1"))], cx);
    set_context(&workbench, "key1", Some(true), cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec!["simpleCommand".into()], None, None));
    set_context(&workbench, "key1", None, cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec![], Some(waiting()), None));
    assert_eq!(press(&workbench, "cmd-x", cx, &calls), (vec!["chordCommand".into()], None, None));
}

#[gpui::test]
fn cannot_trigger_chord_if_command_is_overwriting(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k cmd+x", "chordCommand", Some("key1")), kb_item("cmd+k", "simpleCommand", None)], cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec!["simpleCommand".into()], None, None));
    set_context(&workbench, "key1", Some(true), cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec!["simpleCommand".into()], None, None));
    assert_eq!(press(&workbench, "cmd-x", cx, &calls), (vec![], None, None));
}

#[gpui::test]
fn can_have_spying_command(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("cmd+k", "^simpleCommand", None)], cx);
    assert_eq!(press(&workbench, "cmd-k", cx, &calls), (vec!["simpleCommand".into()], None, None));
}

/// contextkeys.ts `InputFocusedContext`: a focused code editor's text is an input, so `!inputFocus` keybindings stay
/// off there.
#[gpui::test]
fn a_focused_text_editor_is_an_input(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("a", "outside", Some("!inputFocus"))], cx);
    assert_eq!(press(&workbench, "a", cx, &calls).0, ["outside"]);
    let input = workbench.update_in(cx, |workbench, window, cx| {
        window.focus(&workbench.editor_focus, cx);
        workbench.key_context(window).get("inputFocus").cloned()
    });
    assert_eq!(input, Some(Value::Bool(true)));
}

/// editor.contribution.ts: an untitled editor shows in `TextResourceEditor`, so `activeEditor` holds its id and
/// markdown-language-features' Open as Preview, which asks for the text file editor, stays hidden.
#[gpui::test]
fn an_untitled_editor_is_a_text_resource_editor(cx: &mut TestAppContext) {
    let (workbench, cx, _) = workbench_with(Vec::new(), cx);
    let active_editor = workbench.update_in(cx, |workbench, window, cx| {
        drop(workbench.execute_command("workbench.action.files.newUntitledFile", Vec::new(), window, cx));
        workbench.key_context(window)["activeEditor"].clone()
    });
    assert_eq!(active_editor, "workbench.editors.textResourceEditor");
}

/// keybindingService.ts `UserKeybindings`: an edit of keybindings.json made outside the app reaches the file watcher
/// and applies 50 ms later.
#[gpui::test]
fn an_outside_edit_of_keybindings_json_applies(cx: &mut TestAppContext) {
    let items = || vec![kb_item("cmd+k", "first", None), kb_item("cmd+j", "second", None)];
    let (workbench, cx, calls) = workbench_with(items(), cx);
    let dir = std::env::temp_dir().join(format!("rscode-keybindings-watch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let user_file = dir.join("keybindings.json");
    std::fs::write(&user_file, "[]").unwrap();
    workbench.update(cx, |workbench, _| workbench.load_keybindings(items(), user_file.clone()));
    assert_eq!(press(&workbench, "cmd-k", cx, &calls).0, vec!["first".to_string()]);
    cx.executor().allow_parking();
    workbench.update(cx, |workbench, cx| workbench.start_keybindings_watcher(cx));
    // fileService.ts `onDidWatchError`: the keybindings watcher reports to the window's.
    workbench.read_with(cx, |workbench, _| assert!(std::sync::Arc::ptr_eq(&workbench.keybindings.watcher.as_ref().unwrap().error_handler().unwrap(), &workbench.watch_errors)));
    std::thread::sleep(std::time::Duration::from_millis(200));
    std::fs::write(&user_file, r#"[{ "key": "cmd+k", "command": "second" }]"#).unwrap();
    let mut ran = Vec::new();
    // 15 steps of 60 ms stay under the 1 s of a polling reload.
    for _ in 0..15 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        cx.executor().advance_clock(std::time::Duration::from_millis(60));
        ran = press(&workbench, "cmd-k", cx, &calls).0;
        if ran == ["second"] {
            break;
        }
    }
    assert_eq!(ran, vec!["second".to_string()]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Presses and releases the modifier keys of `modifiers` with no other key, which GPUI reports as one keystroke on
/// the release, and returns the commands it ran. Upstream has no tests of `_singleModifierDispatch`; the cases below
/// follow its branches.
fn tap(modifiers: gpui::Modifiers, cx: &mut VisualTestContext, calls: &Calls) -> Vec<String> {
    cx.simulate_modifiers_change(modifiers);
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    cx.run_until_parked();
    calls.borrow_mut().drain(..).map(|(id, _)| id).collect()
}

fn meta() -> gpui::Modifiers {
    gpui::Modifiers { platform: true, ..Default::default() }
}

/// Focuses an element, through which the window's key up and modifier events reach the workbench's listeners.
fn focus_an_element(workbench: &Entity<Workbench>, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.action_bar_focus("activity", "workbench.view.explorer", cx), cx));
    cx.run_until_parked();
}

/// Lets `key` go up in the window.
fn key_up(workbench: &Entity<Workbench>, key: &str, cx: &mut VisualTestContext) {
    focus_an_element(workbench, cx);
    cx.simulate_event(gpui::KeyUpEvent { keystroke: crate::parse_keystroke(key).unwrap() });
}

#[gpui::test]
fn a_single_modifier_chord_is_dispatched_on_the_second_press(cx: &mut TestAppContext) {
    let items = vec![kb_item("shift shift", "shiftCommand", None), kb_item("ctrl ctrl", "ctrlCommand", None), kb_item("alt alt", "altCommand", None), kb_item("meta meta", "metaCommand", None)];
    let (_workbench, cx, calls) = workbench_with(items, cx);
    for (modifiers, command) in [(gpui::Modifiers::shift(), "shiftCommand"), (gpui::Modifiers::control(), "ctrlCommand"), (gpui::Modifiers::alt(), "altCommand"), (meta(), "metaCommand")] {
        assert_eq!(tap(modifiers, cx, &calls), Vec::<String>::new(), "{command} waits for the second press");
        assert_eq!(tap(modifiers, cx, &calls), [command]);
    }
}

#[gpui::test]
fn a_single_modifier_is_cleared_after_300ms(cx: &mut TestAppContext) {
    let (_workbench, cx, calls) = workbench_with(vec![kb_item("shift shift", "shiftCommand", None)], cx);
    assert_eq!(tap(gpui::Modifiers::shift(), cx, &calls), Vec::<String>::new());
    cx.executor().advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(tap(gpui::Modifiers::shift(), cx, &calls), Vec::<String>::new());
    cx.executor().advance_clock(std::time::Duration::from_millis(299));
    cx.run_until_parked();
    assert_eq!(tap(gpui::Modifiers::shift(), cx, &calls), ["shiftCommand"]);
}

#[gpui::test]
fn a_single_modifier_is_cleared_by_another_modifier_or_key_up(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("shift shift", "shiftCommand", None), kb_item("ctrl ctrl", "ctrlCommand", None)], cx);
    assert_eq!(tap(gpui::Modifiers::shift(), cx, &calls), Vec::<String>::new());
    assert_eq!(tap(gpui::Modifiers::control(), cx, &calls), Vec::<String>::new());
    assert_eq!(tap(gpui::Modifiers::control(), cx, &calls), Vec::<String>::new(), "the mismatch stored nothing");
    key_up(&workbench, "a", cx);
    assert_eq!(tap(gpui::Modifiers::control(), cx, &calls), Vec::<String>::new());
    assert_eq!(tap(gpui::Modifiers::control(), cx, &calls), ["ctrlCommand"]);
}

#[gpui::test]
fn a_modifier_pressed_together_with_another_key_is_not_a_press(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("shift shift", "shiftCommand", None)], cx);
    for _ in 0..2 {
        cx.simulate_modifiers_change(gpui::Modifiers::shift());
        cx.simulate_keystrokes("shift-a");
        key_up(&workbench, "shift-a", cx);
        cx.simulate_modifiers_change(gpui::Modifiers::none());
        cx.run_until_parked();
    }
    assert_eq!(calls.borrow_mut().drain(..).map(|(id, _)| id).collect::<Vec<_>>(), Vec::<String>::new(), "typing `A` twice is no `shift shift`");
    assert_eq!(tap(gpui::Modifiers::shift(), cx, &calls), Vec::<String>::new());
    assert_eq!(tap(gpui::Modifiers::shift(), cx, &calls), ["shiftCommand"], "the next two taps dispatch on the second");
}

/// The keystroke of a lone modifier is also its release, so a bound double tap still lets the elements see the
/// modifiers go up.
#[gpui::test]
fn a_single_modifier_chord_lets_the_modifier_release_through(cx: &mut TestAppContext) {
    // The terminal's link modifier: Cmd on macOS, Ctrl elsewhere.
    let key = if crate::keybindings::OS == crate::keybindings::Os::Macintosh { "meta meta" } else { "ctrl ctrl" };
    let held = crate::keybindings::ctrl_cmd_key();
    let (workbench, cx, calls) = workbench_with(vec![kb_item(key, "linkModifierCommand", None)], cx);
    focus_an_element(&workbench, cx);
    let link_modifier = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.terminal_view.link_modifier);
    assert_eq!(tap(held, cx, &calls), Vec::<String>::new());
    assert!(!link_modifier(cx));
    cx.simulate_modifiers_change(held);
    assert!(link_modifier(cx), "the terminal's link modifier is down");
    cx.simulate_modifiers_change(gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(calls.borrow_mut().drain(..).map(|(id, _)| id).collect::<Vec<_>>(), ["linkModifierCommand"]);
    assert!(!link_modifier(cx), "the terminal saw the modifier go up");
}

#[gpui::test]
fn a_single_modifier_chord_is_not_dispatched_while_an_ime_composition_is_in_progress(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("shift shift", "shiftCommand", None)], cx);
    workbench.update(cx, |workbench, _| workbench.marked_text = Some(0..1));
    assert_eq!(tap(gpui::Modifiers::shift(), cx, &calls), Vec::<String>::new());
    assert_eq!(tap(gpui::Modifiers::shift(), cx, &calls), Vec::<String>::new());
}

/// A key a Linux webview's page takes (webview::page_takes_keystroke) reaches the keybindings once, as the page's
/// `did-keydown`; run on its way in too, Ctrl+V pasted twice into the Claude Code chat and Ctrl+Z undid twice. A lone
/// modifier, which the page does not take, still reaches them directly.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_key_a_webview_takes_runs_its_keybinding_once_through_the_page(cx: &mut TestAppContext) {
    let items = vec![kb_item("ctrl+z", "undoCommand", None), kb_item("ctrl+v", "pasteCommand", None), kb_item("shift shift", "shiftCommand", None)];
    let (_workbench, cx, calls) = workbench_with(items, cx);
    let window = cx.update(|window, _| window.window_handle());
    crate::webview::set_test_keyboard_window(Some(window));
    cx.simulate_keystrokes("ctrl-z ctrl-v");
    cx.run_until_parked();
    let on_the_way_in: Vec<String> = calls.borrow_mut().drain(..).map(|(id, _)| id).collect();
    cx.update(|window, cx| crate::webview::dispatch_page_keystroke(window, crate::parse_keystroke("ctrl-z").unwrap(), cx));
    cx.run_until_parked();
    let from_the_page: Vec<String> = calls.borrow_mut().drain(..).map(|(id, _)| id).collect();
    let shift_shift = [tap(gpui::Modifiers::shift(), cx, &calls), tap(gpui::Modifiers::shift(), cx, &calls)];
    crate::webview::set_test_keyboard_window(None);
    assert_eq!(on_the_way_in, Vec::<String>::new(), "the page takes Ctrl+Z and Ctrl+V");
    assert_eq!(from_the_page, ["undoCommand"]);
    assert_eq!(shift_shift, [vec![], vec!["shiftCommand".to_string()]]);
}

/// webview.ts `handleKeyEvent`: the key every webview's host page hands back (`did-keydown`) runs its keybinding, the
/// extension editor's README, an editor inset, a notebook's outputs and the welcome page's media as well as a panel. On
/// Linux their view takes its keys from GPUI, so a host that dropped `did-keydown` lost Ctrl+P typed into it.
#[gpui::test]
fn a_key_any_webview_hands_back_runs_its_keybinding(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(vec![kb_item("ctrl+p", "quickOpen", None)], cx);
    let event = |id: &str| crate::webview::WebviewEvent {
        id: id.to_string(),
        channel: "did-keydown".into(),
        data: serde_json::json!({ "key": "p", "code": "KeyP", "keyCode": 80, "ctrlKey": true }),
        read: None,
    };
    let ids = ["extension-editor-vscode.markdown-language-features".to_string(), format!("{}1", super::super::editor_insets::INSET_ID_PREFIX), format!("{}1", super::super::notebook_editor::WEBVIEW_ID_PREFIX)];
    let mut ran = Vec::new();
    for id in &ids {
        workbench.update_in(cx, |workbench, window, cx| workbench.handle_webview_event(event(id), window, cx));
        cx.run_until_parked();
        ran.push((id.clone(), calls.borrow_mut().drain(..).map(|(command, _)| command).collect::<Vec<_>>()));
    }
    workbench.update_in(cx, |workbench, window, cx| workbench.handle_welcome_webview_event(event("welcome"), window, cx));
    cx.run_until_parked();
    ran.push(("welcome".into(), calls.borrow_mut().drain(..).map(|(command, _)| command).collect()));
    let once = |id: &str| (id.to_string(), vec!["quickOpen".to_string()]);
    assert_eq!(ran, [once(&ids[0]), once(&ids[1]), once(&ids[2]), once("welcome")]);
}

/// keybindingRepeat.test.ts registers the editorActions.ts defaults and records the commands instead of moving groups.
fn group_keybindings() -> Vec<Item> {
    let mut items: Vec<_> = crate::keybindings::default_keybindings(&[]).into_iter().filter(|item| {
        item.command.starts_with("workbench.action.moveActiveEditorGroup") ||
            matches!(item.command.as_str(), "workbench.action.focusLeftGroup" | "workbench.action.focusRightGroup" | "workbench.action.focusAboveGroup" | "workbench.action.focusBelowGroup")
    }).collect();
    items.extend([kb_item("left", "cursorLeft", None), kb_item("right", "cursorRight", None)]);
    items
}

fn run_keys(keys: &str, cx: &mut VisualTestContext, calls: &Calls) -> Vec<String> {
    cx.simulate_keystrokes(&crate::keybindings::primary_keys(keys));
    cx.run_until_parked();
    calls.borrow_mut().drain(..).map(|(id, _)| id).collect()
}

/// abstractKeybindingService.test.ts: each repeat restarts the second. At exactly 1000 ms the repeat expires.
#[gpui::test]
fn keybinding_repeat_restarts_the_second_and_requires_the_same_modifiers(cx: &mut TestAppContext) {
    use std::time::Duration;
    let (workbench, cx, calls) = workbench_with(group_keybindings(), cx);
    focus_an_element(&workbench, cx);
    assert_eq!(run_keys("secondary-k right left", cx, &calls), ["workbench.action.moveActiveEditorGroupRight", "workbench.action.moveActiveEditorGroupLeft"]);
    cx.executor().advance_clock(Duration::from_millis(999));
    assert_eq!(run_keys("right", cx, &calls), ["workbench.action.moveActiveEditorGroupRight"]);
    cx.executor().advance_clock(Duration::from_millis(999));
    assert_eq!(run_keys("left", cx, &calls), ["workbench.action.moveActiveEditorGroupLeft"]);
    cx.executor().advance_clock(Duration::from_secs(1));
    assert_eq!(run_keys("right", cx, &calls), ["cursorRight"]);
    assert_eq!(run_keys("secondary-k secondary-right secondary-up secondary-left right", cx, &calls), ["workbench.action.focusRightGroup", "workbench.action.focusAboveGroup", "workbench.action.focusLeftGroup", "cursorRight"]);
    assert_eq!(run_keys("secondary-k down up x left", cx, &calls), ["workbench.action.moveActiveEditorGroupDown", "workbench.action.moveActiveEditorGroupUp", "cursorLeft"]);
}

/// abstractKeybindingService.test.ts: a user's binding wins even if it is only the first key of a chord.
#[gpui::test]
fn keybinding_repeat_respects_user_and_extension_bindings_and_removals(cx: &mut TestAppContext) {
    let mut items = group_keybindings();
    let primary = if crate::keybindings::OS == crate::keybindings::Os::Macintosh { "cmd" } else { "ctrl" };
    let mut extension = kb_item(&format!("{primary}+left"), "extensionCommand", None);
    extension.extension = Some(crate::keybindings::ExtensionSource { id: "test.repeat".into(), is_builtin: true, display_name: None });
    items.push(extension);
    let user = |key: &str, command: &str| Item::new(parse_keybinding(key), command, None, None, false);
    items.extend([user("left x", "userChord"), user("right", "userRight")]);
    let (workbench, cx, calls) = workbench_with(items, cx);
    let ran = run_keys("secondary-k right left x secondary-k right right secondary-k secondary-right secondary-left", cx, &calls);
    assert_eq!(ran, ["workbench.action.moveActiveEditorGroupRight", "userChord", "workbench.action.moveActiveEditorGroupRight", "userRight", "workbench.action.focusRightGroup", "extensionCommand"]);

    workbench.update(cx, |workbench, _| {
        workbench.set_default_keybindings(group_keybindings());
        workbench.set_user_keybindings(vec![
            user(&format!("{primary}+k left"), "-workbench.action.moveActiveEditorGroupLeft"),
            user(&format!("{primary}+k down"), "workbench.action.moveActiveEditorGroupDown"),
        ]);
    });
    let ran = run_keys("secondary-k right left secondary-k down right", cx, &calls);
    assert_eq!(ran, ["workbench.action.moveActiveEditorGroupRight", "cursorLeft", "workbench.action.moveActiveEditorGroupDown", "cursorRight"]);
}

/// keybindingRepeat.test.ts: stopped input ends a repeat, even if the command has yet to complete.
#[gpui::test]
fn keybinding_repeat_ends_on_mouse_down_window_blur_or_handled_input(cx: &mut TestAppContext) {
    let (workbench, cx, calls) = workbench_with(group_keybindings(), cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.watch_window_focus(window, cx);
        window.activate_window();
    });
    focus_an_element(&workbench, cx);
    let start = |cx: &mut VisualTestContext| assert_eq!(run_keys("secondary-k right", cx, &calls), ["workbench.action.moveActiveEditorGroupRight"]);
    let ended = |cx: &mut VisualTestContext| assert_eq!(run_keys("left", cx, &calls), ["cursorLeft"]);
    start(cx);
    cx.simulate_mouse_down(gpui::point(gpui::px(50.), gpui::px(50.)), gpui::MouseButton::Left, gpui::Modifiers::none());
    ended(cx);
    start(cx);
    cx.deactivate_window();
    ended(cx);
    start(cx);
    workbench.update(cx, |workbench, _| workbench.marked_text = Some(0..1));
    assert!(run_keys("left", cx, &calls).is_empty());
    workbench.update(cx, |workbench, _| workbench.marked_text = None);
    ended(cx);
    start(cx);
    set_context(&workbench, "inputFocus", Some(true), cx);
    ended(cx);
    set_context(&workbench, "inputFocus", None, cx);
    run_keys("secondary-k", cx, &calls);
    cx.update(|window, cx| crate::webview::dispatch_page_keystroke(window, crate::parse_keystroke("right").unwrap(), cx));
    assert_eq!(run_keys("left", cx, &calls), ["workbench.action.moveActiveEditorGroupRight", "cursorLeft"]);
}

/// abstractKeybindingService.test.ts: soft dispatch must not consume the repeat. A matching modifier can be
/// pressed again, but a different one and a dispatched single-modifier chord both end it.
#[gpui::test]
fn keybinding_repeat_soft_dispatch_and_modifiers(cx: &mut TestAppContext) {
    let mut items = group_keybindings();
    items.push(kb_item("shift shift", "shiftCommand", None));
    let (workbench, cx, calls) = workbench_with(items, cx);
    focus_an_element(&workbench, cx);
    run_keys("secondary-k right", cx, &calls);
    let soft = workbench.update_in(cx, |workbench, window, cx| workbench.resolve_key(parse_keybinding("left")[0], window, cx, &mut Vec::new()).0);
    assert!(matches!(soft, crate::keybindings::Resolution::KbFound { command, .. } if command == "workbench.action.moveActiveEditorGroupLeft"));
    assert_eq!(run_keys("left", cx, &calls), ["workbench.action.moveActiveEditorGroupLeft"]);
    tap(gpui::Modifiers::shift(), cx, &calls);
    assert_eq!(run_keys("left", cx, &calls), ["cursorLeft"]);
    run_keys("secondary-k secondary-right", cx, &calls);
    tap(if crate::keybindings::OS == crate::keybindings::Os::Macintosh { meta() } else { gpui::Modifiers::control() }, cx, &calls);
    assert_eq!(run_keys("secondary-left", cx, &calls), ["workbench.action.focusLeftGroup"]);
    run_keys("secondary-k right", cx, &calls);
    workbench.update_in(cx, |workbench, window, cx| {
        for _ in 0..2 {
            workbench.single_modifier_dispatch(parse_keybinding("shift")[0], window, cx);
        }
    });
    assert_eq!(run_keys("right", cx, &calls), ["shiftCommand", "cursorRight"]);
}

/// abstractKeybindingService.test.ts: a menu's key neither repeats a command nor starts a repeat.
#[gpui::test]
fn keybinding_repeat_ends_on_a_native_menu_command(cx: &mut TestAppContext) {
    use crate::workbench::menubar::{RunMenuCommand, install};
    let (_workbench, cx, calls) = workbench_with(group_keybindings(), cx);
    cx.update(|_, cx| install(cx));
    run_keys("secondary-k right", cx, &calls);
    cx.dispatch_action(RunMenuCommand { id: "workbench.action.moveActiveEditorGroupLeft".into() });
    cx.run_until_parked();
    assert_eq!(run_keys("right", cx, &calls), ["workbench.action.moveActiveEditorGroupLeft", "cursorRight"]);
}
