use std::path::Path;

use exthost::scan::scan_extension;
use gpui::TestAppContext;

use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::main_thread_quick_open::Owner;
use crate::quick_input::{Entry, Event};
use crate::menus::{MenuAction, MenuId};
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::icon_select_box::IconTarget;
use crate::workbench::terminal_view::TerminalInput;

use super::{TERMINAL_EDITOR_SCHEME, terminal_editor_id};

fn menu_titles(workbench: &Workbench) -> Vec<String> {
    let actions = &workbench.context_menu.as_ref().expect("a context menu is open").levels[0].actions;
    actions.iter().filter_map(|action| if let MenuAction::Command { title, .. } = action { Some(title.clone()) } else { None }).collect()
}

#[gpui::test]
fn terminals_move_between_the_editor_area_and_the_panel(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-terminal-editor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));

    // terminalMenus.ts: an empty group's context menu creates a terminal editor in it.
    let id = workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.show_empty_group_context_menu(workbench.editors.id, gpui::point(gpui::px(10.), gpui::px(10.)), window, cx);
        assert!(menu_titles(workbench).contains(&"New Terminal".to_string()));
        workbench.hide_context_menu(window, cx);
        workbench.execute_command("workbench.action.createTerminalEditorSameGroup", Vec::new(), window, cx);
        let id = workbench.active_terminal_editor().expect("the new terminal is the active editor");
        assert_eq!(workbench.editors.active().unwrap().document().scheme, TERMINAL_EDITOR_SCHEME);
        // terminalUri.ts `getTerminalUri`: a window without backups is an extension development window.
        assert_eq!(workbench.editors.active().unwrap().document().uri_string(), format!("vscode-terminal:/ext-dev/{id}"));
        assert!(workbench.terminal_view.groups.is_empty(), "an editor's terminal joins no panel group");
        assert_eq!(workbench.terminal_view.active_instance_id(), Some(id));
        id
    });

    workbench.update_in(cx, |workbench, window, cx| {
        let context = workbench.key_context(window);
        let actions = crate::menus::menu_actions(&workbench.menus, MenuId::EditorTitleContext, &context);
        assert!(actions.iter().any(|action| matches!(action, MenuAction::Command { title, .. } if title == "Move Terminal into Panel")));
        // The terminal editor is registered `exclusive`, so it cannot be reopened with another editor.
        assert!(!actions.iter().any(|action| matches!(action, MenuAction::Command { title, .. } if title == "Reopen Editor With...")));
        workbench.execute_command("workbench.action.terminal.moveToTerminalPanel", Vec::new(), window, cx);
        assert!(workbench.editors.all_editors().all(|editor| terminal_editor_id(editor).is_none()));
        assert_eq!(workbench.terminal_view.group_instances(), vec![vec![id]]);
        assert!(workbench.terminal_view.instance(id).is_some(), "moving keeps the process");

        workbench.execute_command("workbench.action.terminal.moveToEditor", Vec::new(), window, cx);
        assert_eq!(workbench.active_terminal_editor(), Some(id));
        assert!(workbench.terminal_view.groups.is_empty());
        assert_eq!(workbench.host.terminal_tabs.len(), 1);

        workbench.execute_command("workbench.action.closeActiveEditor", Vec::new(), window, cx);
    });
    cx.run_until_parked();
    // TerminalEditorInput.dispose: closing the editor kills its terminal.
    workbench.update(cx, |workbench, _| {
        assert!(workbench.terminal_view.instance(id).is_none());
        assert!(workbench.terminal_view.editor_instances.is_empty());
        assert_eq!(workbench.terminal_view.active_editor, None);
    });
}

#[gpui::test]
fn a_panel_terminal_moves_into_a_new_editor_window(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-terminal-new-window-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));

    let id = workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.lifecycle.backups.home = Some(dir.join("Backups/1712000000123"));
        workbench.execute_command("workbench.action.createTerminalEditorSameGroup", Vec::new(), window, cx);
        let id = workbench.active_terminal_editor().unwrap();
        // terminalUri.ts `getTerminalUri`: the workspace id is the window's backup folder.
        assert_eq!(workbench.editors.active().unwrap().document().uri_string(), format!("vscode-terminal:/1712000000123/{id}"));
        workbench.execute_command("workbench.action.terminal.moveToTerminalPanel", Vec::new(), window, cx);
        workbench.execute_command("workbench.action.terminal.moveIntoNewWindow", Vec::new(), window, cx);
        id
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    workbench.update(cx, |workbench, _| {
        assert!(workbench.terminal_view.groups.is_empty());
        let part = workbench.auxiliary_windows.part_ids().next().expect("an editor window opened");
        let groups = workbench.part_groups(part);
        let tabs: Vec<Option<u32>> = workbench.editors.group_tabs(groups[0]).0.iter().map(|editor| terminal_editor_id(editor)).collect();
        assert_eq!(tabs, [Some(id)]);
        assert!(workbench.terminal_view.instance(id).is_some(), "moving keeps the process");
    });
}

/// terminalActions.ts `TerminalCommandId.NewInNewWindow`: `createTerminal` with `AUX_WINDOW_GROUP` and
/// `auxiliary: { compact: true }`, so the new window opens compact with the terminal as its only editor.
#[gpui::test]
fn new_in_new_window_opens_a_compact_window_with_a_terminal(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-terminal-new-in-window-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));

    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.execute_command("workbench.action.terminal.newInNewWindow", Vec::new(), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 2);
    workbench.update(cx, |workbench, _| {
        let part = workbench.auxiliary_windows.part_ids().next().expect("an editor window opened");
        assert!(workbench.is_compact_part(part), "the new window is compact");
        let groups = workbench.part_groups(part);
        assert_eq!(groups.len(), 1);
        let id = terminal_editor_id(&workbench.editors.group_tabs(groups[0]).0[0]).expect("the terminal is the window's editor");
        assert!(workbench.terminal_view.instance(id).is_some(), "the terminal runs");
    });
}

/// The icon-picker ui-pair: the reference's search input is 25px from border to border, the icons start below it.
#[gpui::test]
fn the_icon_picker_search_is_a_bare_input_box(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.execute_command("workbench.action.createTerminalEditorSameGroup", Vec::new(), window, cx);
        workbench.execute_command("workbench.action.terminal.changeIcon", Vec::new(), window, cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("icon-select-search").expect("the picker shows its search").size.height, gpui::px(25.));
    assert!(workbench.read_with(cx, |workbench, _| workbench.scrollable_drawn("icon-select-icons")), "icon-select-icons sits in a ScrollableElement");
    // 2 + 3 + 18.2 (line-height 1.4 at 13px) + 3 = 26.2, which Chrome snaps to 26 at 2x; a line height ceiled to
    // the device pixel made it 26.5 and moved the whole picker down.
    assert_eq!(cx.debug_bounds("quick-input-title").expect("the picker has a title").size.height, gpui::px(26.));
    // The icon name line is the workbench's 1.4em (18.2, edges snapped here to 18.5), not GPUI's 1.618 default (21)
    // that put it 1.5px low.
    workbench.update(cx, |workbench, cx| {
        workbench.icon_select.picker.as_mut().unwrap().focus_next();
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("icon-select-id-label").expect("the picker names the focused icon").size.height, gpui::px(18.5));
}

/// quickinput.test.ts "custom content is exclusive to QuickWidget and cleared when switching controls": a quick pick
/// shown over the icon picker's quick widget drops the widget's content.
#[gpui::test]
fn a_quick_pick_shown_over_the_icon_picker_drops_its_content(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.execute_command("workbench.action.createTerminalEditorSameGroup", Vec::new(), window, cx);
        workbench.execute_command("workbench.action.terminal.changeIcon", Vec::new(), window, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("icon-select-search").is_some(), "the quick widget shows the icon picker");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.showCommands", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().is_some()), "the command palette shows");
    assert!(cx.debug_bounds("icon-select-search").is_none(), "the quick pick drops the widget's content");
    assert!(workbench.read_with(cx, |workbench, _| workbench.icon_select.picker.is_none()), "the widget's content is gone, not only hidden");
}
/// The tab-menu ui-pair: terminal.initialHint.contribution.ts keeps the hint once a prompt starts, also while the
/// context menu has the focus.
#[gpui::test]
fn the_initial_hint_stays_when_the_terminal_loses_focus(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    // The measures below are the 12px terminal font of macOS; elsewhere the default is 14px.
    workbench.update(cx, |workbench, _| {
        workbench.pin_editor_font();
        workbench.update_setting("terminal.integrated.fontSize", serde_json::json!(12));
    });
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.execute_command("workbench.action.createTerminalEditorSameGroup", Vec::new(), window, cx);
        // The hint names the Trigger Suggest keybinding.
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), app_root.join("keybindings-unused.json"));
        let id = workbench.active_terminal_editor().unwrap();
        let colors = crate::terminal::colors::TerminalColors::new(&workbench.theme);
        workbench.terminal_view.instance_mut(id).unwrap().process(b"\x1b]633;A\x07$ \x1b]633;B\x07", &colors);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-initial-hint").is_some(), "the started prompt shows the hint");
    let elsewhere = workbench.update(cx, |_, cx| cx.focus_handle());
    workbench.update_in(cx, |_, window, cx| window.focus(&elsewhere, cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-initial-hint").is_some(), "the hint stays without the focus");
    // keybindingLabel.css: the first key has no left margin, so "^" ("Ctrl" off macOS) follows "Show suggestions "
    // directly; the last selector match is "Space", past the 24px "^" (38.5px "Ctrl") and the 2 + 2px between keys.
    let link = cx.debug_bounds("terminal-initial-hint-suggest").expect("the hint offers suggestions");
    let key = cx.debug_bounds("terminal-initial-hint-key").expect("the hint names the keybinding");
    let first_key = if crate::keybindings::OS == crate::keybindings::Os::Macintosh { 24. } else { 38.5 };
    assert_eq!(key.origin.x, link.origin.x + link.size.width + gpui::px(first_key + 4.));
    assert_eq!(key.size.height, gpui::px(18.));
    // One space between ". " and "Start typing to dismiss or ", as HTML collapses upstream's two.
    let char_width = link.size.width / "Show suggestions ".len() as f32;
    let after = cx.debug_bounds("terminal-initial-hint-suggest-after").expect("the hint is not compact");
    let dont_show = cx.debug_bounds("terminal-initial-hint-disable").expect("the hint offers to stop");
    let prose = dont_show.origin.x - (after.origin.x + after.size.width);
    assert!((prose - char_width * "Start typing to dismiss or ".len() as f32).abs() < char_width / 2., "{prose:?} is one space too wide");
    assert_eq!(dont_show.origin.y, link.origin.y, "the prose sits on the suggestion's line, not at the top of the keys");
    // At about 530px the 563px line breaks inside the prose, as inline text does, not before "Start typing".
    let hint = cx.debug_bounds("terminal-initial-hint").unwrap();
    let viewport = cx.update(|window, _| window.viewport_size());
    cx.simulate_resize(gpui::size(viewport.width - hint.size.width + gpui::px(534.), viewport.height));
    cx.run_until_parked();
    // The grid takes its new column count in that paint; the hint follows on the next frame.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let width = cx.debug_bounds("terminal-initial-hint").unwrap().size.width;
    assert!(width > gpui::px(504.) && width < gpui::px(567.), "{width:?} is between the compact and the one-line hint");
    let link = cx.debug_bounds("terminal-initial-hint-suggest").unwrap();
    assert_eq!(cx.debug_bounds("terminal-initial-hint-disable").unwrap().origin.y, link.origin.y, "\"don't\" still fits the first line");
    assert!(cx.debug_bounds("terminal-initial-hint-again").unwrap().origin.y > link.origin.y, "\"again.\" wraps");
}

/// terminal.clipboard.contribution.ts `pasteSelection`: Shift+Insert pastes the selection clipboard on Linux, through
/// terminalClipboard.ts `shouldPasteTerminalText`: a trailing newline is dropped, more lines ask first.
#[cfg(target_os = "linux")]
#[gpui::test]
fn shift_insert_pastes_the_selection_clipboard(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-selection", "");
    workbench.update(cx, |workbench, _| {
        let app_root = workbench.app_root.clone();
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), app_root.join("keybindings-unused.json"));
    });
    cx.update(|_, cx| cx.write_to_primary(gpui::ClipboardItem::new_string("selected".into())));
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("copied".into()));
    cx.simulate_keystrokes("shift-insert");
    cx.run_until_parked();
    assert_eq!(pasted(), "selected", "the selection clipboard, not the clipboard");

    cx.update(|_, cx| cx.write_to_primary(gpui::ClipboardItem::new_string("rm -rf ~\n".into())));
    cx.simulate_keystrokes("shift-insert");
    cx.run_until_parked();
    assert_eq!(pasted(), "rm -rf ~", "the trailing newline is not pasted");
    cx.update(|_, cx| cx.write_to_primary(gpui::ClipboardItem::new_string("a\nb".into())));
    cx.simulate_keystrokes("shift-insert");
    cx.run_until_parked();
    assert_eq!(dialog_messages(&workbench, cx), ["Are you sure you want to paste 2 lines of text into the terminal?"]);
    assert_eq!(pasted(), "", "nothing is pasted before the answer");
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(1, cx));
    cx.run_until_parked();
    assert_eq!(pasted(), "ab", "Paste as one line");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminal.clipboard.contribution.ts `_paste`: `this._ctx.instance.focus()`, so Paste Selection run from elsewhere
/// leaves the focus in the terminal it pastes into.
#[cfg(target_os = "linux")]
#[gpui::test]
fn paste_selection_focuses_the_terminal(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-selection-focus", "");
    cx.update(|_, cx| cx.write_to_primary(gpui::ClipboardItem::new_string("selected".into())));
    focus_elsewhere(&workbench, cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.terminal.pasteSelection", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert!(terminal_focused(&workbench, cx), "the terminal has the focus");
    assert_eq!(pasted(), "selected");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `pasteSelection` passes the clipboard string, empty when nothing is selected, to `_paste`, which focuses the terminal.
#[cfg(target_os = "linux")]
#[gpui::test]
fn paste_selection_with_an_empty_selection_clipboard_still_focuses_the_terminal(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-selection-empty", "");
    assert!(cx.update(|_, cx| cx.read_from_primary().and_then(|item| item.text()).is_none()), "the selection clipboard starts empty");
    focus_elsewhere(&workbench, cx);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.terminal.pasteSelection", Vec::new(), window, cx)));
    cx.run_until_parked();
    assert!(terminal_focused(&workbench, cx), "the terminal has the focus");
    assert_eq!(pasted(), "");
    std::fs::remove_dir_all(&dir).unwrap();
}

thread_local! {
    /// What the paste workbench's terminal process got, and what the workbench sent the extension host.
    static PASTE_PROCESS: std::rc::Rc<std::cell::RefCell<String>> = std::rc::Rc::default();
    static PASTE_HOST: std::cell::RefCell<Option<std::sync::mpsc::Receiver<crate::host_sync::HostMessage>>> = const { std::cell::RefCell::new(None) };
}

/// A workbench with `settings` (JSON members) in its user settings and the custom dialog (so a test can answer the
/// multi-line prompt), and a terminal editor open on an extension pty, so `pasted` sees the bytes its process gets.
fn paste_workbench<'a>(cx: &'a mut TestAppContext, name: &str, settings: &str) -> (gpui::Entity<Workbench>, &'a mut gpui::VisualTestContext, std::path::PathBuf) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let comma = if settings.is_empty() { "" } else { ", " };
    std::fs::write(dir.join("User/settings.json"), format!(r#"{{ "window.dialogStyle": "custom"{comma}{settings} }}"#)).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (sender, host) = std::sync::mpsc::channel();
    PASTE_HOST.with(|receiver| *receiver.borrow_mut() = Some(host));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(sender), cx));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        let id = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Editor, PASTE_PROCESS.with(|process| process.clone()), window, cx);
        workbench.open_terminal_editor(id, super::EditorTarget::SameGroup, window, cx);
    });
    cx.run_until_parked();
    (workbench, cx, dir)
}

/// A terminal on an extension pty whose process input goes to `received`.
fn extension_terminal(workbench: &mut Workbench, location: crate::workbench::terminal_view::TerminalLocation, received: std::rc::Rc<std::cell::RefCell<String>>, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>) -> u32 {
    let launch = crate::terminal::ShellLaunchConfig { extension_pty: true, cwd: std::env::temp_dir(), ..Default::default() };
    let id = workbench.add_terminal_at(launch, location, window, cx);
    workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |data: &str| received.borrow_mut().push_str(data)));
    id
}

/// The bytes the paste workbench's terminal process got since the last call.
fn pasted() -> String {
    PASTE_PROCESS.with(|process| std::mem::take(&mut *process.borrow_mut()))
}

/// The arguments of the `$acceptActiveTerminalChanged` messages the host got since the last call.
fn active_terminal_changes() -> Vec<serde_json::Value> {
    PASTE_HOST.with(|host| host.borrow().as_ref().unwrap().try_iter().filter(|message| message.method == "$acceptActiveTerminalChanged").map(|message| message.args[0].clone()).collect())
}

fn run_paste(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.paste", Vec::new(), window, cx));
    cx.run_until_parked();
}

fn dialog_messages(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| workbench.dialogs.iter().map(|shown| shown.dialog.message.clone()).collect())
}

/// Moves the focus out of the terminals.
fn focus_elsewhere(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) {
    let elsewhere = workbench.update(cx, |_, cx| cx.focus_handle());
    workbench.update_in(cx, |workbench, window, cx| {
        window.focus(&elsewhere, cx);
        assert!(!workbench.terminal_view.focus.is_focused(window));
    });
}

fn terminal_focused(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext) -> bool {
    workbench.update_in(cx, |workbench, window, _| workbench.terminal_view.focus.is_focused(window))
}

/// terminal.clipboard.contribution.ts `paste` and `handleMouseEvent` (`rightClickBehavior: paste`) go through
/// terminalClipboard.ts `shouldPasteTerminalText`: a trailing newline is dropped, more lines ask first.
#[gpui::test]
fn paste_and_right_click_paste_check_the_text(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-check", r#""terminal.integrated.rightClickBehavior": "paste""#);
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("echo hi\n".into()));
    run_paste(&workbench, cx);
    assert_eq!(pasted(), "echo hi", "the trailing newline is not pasted");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("a\nb".into()));
    run_paste(&workbench, cx);
    assert_eq!(dialog_messages(&workbench, cx), ["Are you sure you want to paste 2 lines of text into the terminal?"]);
    assert_eq!(pasted(), "", "nothing is pasted before the answer");
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
    cx.run_until_parked();
    assert_eq!(pasted(), "a\rb", "Paste");

    cx.write_to_clipboard(gpui::ClipboardItem::new_string("echo hi\n".into()));
    let center = cx.update(|window, _| window.bounds().center() - window.bounds().origin);
    cx.simulate_mouse_down(center, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.simulate_mouse_up(center, gpui::MouseButton::Right, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(pasted(), "echo hi", "a right-click paste drops the trailing newline too");

    // terminal.clipboard.contribution.ts `handleMouseEvent`: Shift forces the context menu.
    cx.simulate_mouse_down(center, gpui::MouseButton::Right, gpui::Modifiers::shift());
    cx.simulate_mouse_up(center, gpui::MouseButton::Right, gpui::Modifiers::shift());
    cx.run_until_parked();
    assert_eq!(pasted(), "", "Shift+right-click does not paste");
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_some()), "Shift+right-click opens the context menu");
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.hide_context_menu(window, cx);
        workbench.update_setting("terminal.integrated.rightClickBehavior", serde_json::json!("nothing"));
    });
    for (modifiers, menu) in [(gpui::Modifiers::none(), false), (gpui::Modifiers::shift(), true)] {
        cx.simulate_mouse_down(center, gpui::MouseButton::Right, modifiers);
        cx.simulate_mouse_up(center, gpui::MouseButton::Right, modifiers);
        cx.run_until_parked();
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_some()), menu, "`nothing` opens the menu only with Shift");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminalClipboard.ts `shouldPasteTerminalText`'s prompt: Cancel pastes nothing; "Do not ask me again" turns the
/// warning to `never` only with Paste or Paste as one line; after the answer the terminal has the focus.
#[gpui::test]
fn the_multi_line_prompt_answers(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-prompt", "");
    let warning = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.setting("terminal.integrated.enableMultiLinePasteWarning"));
    let answer = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext, button: usize, checked: bool| {
        workbench.update(cx, |workbench, cx| {
            workbench.dialogs[0].checked = checked;
            workbench.close_custom_dialog(button, cx);
        });
        cx.run_until_parked();
    };
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("a\nb".into()));
    run_paste(&workbench, cx);
    let detail = workbench.read_with(cx, |workbench, _| workbench.dialogs[0].dialog.detail.clone());
    assert_eq!(detail.as_deref(), Some("Preview:\na\nb"));
    // terminalClipboard.ts's mnemonics reach the dialog; dialog.ts `mnemonicButtonLabel(label, true)` shows none.
    let buttons = workbench.read_with(cx, |workbench, _| workbench.dialogs[0].dialog.buttons.iter().map(|button| button.label.clone()).collect::<Vec<_>>());
    assert_eq!(buttons, ["&&Paste", "Paste as &&one line", "Cancel"]);
    for label in ["Paste", "Paste as one line", "Cancel"] {
        assert!(cx.debug_bounds(format!("dialog-button-{label}").leak()).is_some(), "the dialog shows {label:?}");
    }
    answer(&workbench, cx, 2, true);
    assert_eq!(pasted(), "", "Cancel pastes nothing");
    assert_eq!(warning(&workbench, cx), "auto", "Cancel keeps the warning, checkbox or not");

    run_paste(&workbench, cx);
    focus_elsewhere(&workbench, cx);
    answer(&workbench, cx, 0, true);
    assert_eq!(pasted(), "a\rb");
    assert!(terminal_focused(&workbench, cx), "the answered paste focuses the terminal");
    assert_eq!(warning(&workbench, cx), "never", "Do not ask me again");

    cx.write_to_clipboard(gpui::ClipboardItem::new_string("c\nd".into()));
    run_paste(&workbench, cx);
    assert_eq!(dialog_messages(&workbench, cx), Vec::<String>::new(), "`never` does not ask");
    assert_eq!(pasted(), "c\rd");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminalClipboard.ts `shouldPasteTerminalText`: `auto` does not ask when the shell is in bracketed paste mode.
#[gpui::test]
fn a_bracketed_paste_does_not_ask(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-bracketed", "");
    workbench.update(cx, |workbench, _| {
        let id = workbench.active_terminal_editor().unwrap();
        let colors = crate::terminal::colors::TerminalColors::new(&workbench.theme);
        workbench.terminal_view.instance_mut(id).unwrap().process(b"\x1b[?2004h", &colors);
    });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("a\nb".into()));
    run_paste(&workbench, cx);
    assert_eq!(dialog_messages(&workbench, cx), Vec::<String>::new());
    assert_eq!(pasted(), "\x1b[200~a\rb\x1b[201~");
    // Clipboard.ts `paste`: `ignoreBracketedPasteMode` drops the markers; the check still sees the mode, so no prompt.
    workbench.update(cx, |workbench, _| workbench.update_setting("terminal.integrated.ignoreBracketedPasteMode", serde_json::json!(true)));
    run_paste(&workbench, cx);
    assert_eq!(dialog_messages(&workbench, cx), Vec::<String>::new());
    assert_eq!(pasted(), "a\rb");
    workbench.update(cx, |workbench, _| workbench.update_setting("terminal.integrated.enableMultiLinePasteWarning", serde_json::json!("always")));
    run_paste(&workbench, cx);
    assert_eq!(dialog_messages(&workbench, cx), ["Are you sure you want to paste 2 lines of text into the terminal?"], "`always` asks in bracketed paste mode too");
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
    cx.run_until_parked();
    assert_eq!(pasted(), "a\rb", "the answered paste ignores the mode too");
    workbench.update(cx, |workbench, _| workbench.update_setting("terminal.integrated.ignoreBracketedPasteMode", serde_json::json!(false)));
    // The legacy `false` is `never`, also outside bracketed paste mode.
    workbench.update(cx, |workbench, _| {
        workbench.update_setting("terminal.integrated.enableMultiLinePasteWarning", serde_json::json!(false));
        let id = workbench.active_terminal_editor().unwrap();
        let colors = crate::terminal::colors::TerminalColors::new(&workbench.theme);
        workbench.terminal_view.instance_mut(id).unwrap().process(b"\x1b[?2004l", &colors);
    });
    run_paste(&workbench, cx);
    assert_eq!(dialog_messages(&workbench, cx), Vec::<String>::new());
    assert_eq!(pasted(), "a\rb");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminal.clipboard.contribution.ts `paste`: an empty clipboard still focuses the terminal; with no text the path
/// of a file copied to the clipboard is pasted (terminalClipboard.test.ts "Clipboard resource fallback when text is
/// empty").
#[gpui::test]
fn paste_takes_a_copied_file_without_text_and_focuses_on_an_empty_clipboard(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-empty", "");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new()));
    focus_elsewhere(&workbench, cx);
    run_paste(&workbench, cx);
    assert!(terminal_focused(&workbench, cx), "an empty paste focuses the terminal");
    workbench.update(cx, |_, cx| crate::clipboard::write_resources(&[dir.join("a b.png")], cx));
    run_paste(&workbench, cx);
    // `fsPath`, whose drive letter is lower case on Windows.
    let copied = crate::editor_history::file_path(&crate::editor_history::file_uri_string(&dir.join("a b.png"))).unwrap();
    assert_eq!(pasted(), copied.to_string_lossy());
    // Only the first resource counts: a file after an untitled one is not pasted.
    let file = crate::editor_history::file_uri_string(&dir.join("c.png"));
    workbench.update(cx, |_, cx| crate::clipboard::write_resource_uris(&["untitled:Untitled-1", &file], cx));
    run_paste(&workbench, cx);
    assert_eq!(pasted(), "");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminal.clipboard.contribution.ts: Paste returns `_paste`'s promise, which waits for the prompt, so `runCommands`
/// runs the next command only once the prompt is answered, Cancel included.
#[gpui::test]
fn the_next_command_waits_for_the_paste_prompt(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-pending", "");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("a\nb".into()));
    let run = |workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext| {
        let commands = serde_json::json!({ "commands": ["workbench.action.terminal.paste", { "command": "workbench.action.terminal.sendSequence", "args": { "text": "x" } }] });
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("runCommands", vec![commands], window, cx)));
        cx.run_until_parked();
    };
    // The process gets the paste, then the sequence.
    for (button, expected) in [(0, "a\rbx"), (2, "x")] {
        run(&workbench, cx);
        assert_eq!(dialog_messages(&workbench, cx).len(), 1);
        assert_eq!(pasted(), "", "the sequence waits for the answer");
        workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(button, cx));
        cx.run_until_parked();
        assert_eq!(pasted(), expected);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminal.clipboard.contribution.ts `_paste`: `this._ctx.instance.focus()` after the prompt, so when another terminal
/// became active meanwhile, the paste and the next keys both go to the terminal the paste was for, and the extension
/// host hears that it is the active terminal again (mainThreadTerminalService.ts `$acceptActiveTerminalChanged`).
#[gpui::test]
fn the_answered_paste_focuses_its_own_terminal(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-target", "");
    // A printable key goes through the painted panel's input handler on macOS.
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    let (to_target, to_other) = (std::rc::Rc::default(), std::rc::Rc::<std::cell::RefCell<String>>::default());
    let (target, other) = workbench.update_in(cx, |workbench, window, cx| {
        let target = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Panel { split_from: None }, std::rc::Rc::clone(&to_target), window, cx);
        let other = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Panel { split_from: None }, to_other.clone(), window, cx);
        workbench.terminal_view.set_active(target);
        workbench.show_terminal_tab(window, cx);
        (target, other)
    });
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("a\nb".into()));
    run_paste(&workbench, cx);
    assert_eq!(dialog_messages(&workbench, cx).len(), 1);
    assert_ne!(target, other);
    // terminalService.ts `showTerminal` of an extension (`show_extension_terminal`) makes another terminal active.
    workbench.update(cx, |workbench, _| {
        workbench.terminal_view.set_active(other);
        workbench.sync_terminals_to_host();
    });
    assert_eq!(active_terminal_changes().last(), Some(&serde_json::json!(other)));
    // `_paste`'s `focus()` comes before `paste()`: the host already knows the terminal is active when it gets the input.
    let heard_at_input = std::rc::Rc::<std::cell::RefCell<Option<Vec<serde_json::Value>>>>::default();
    workbench.update(cx, |workbench, _| {
        let (to_target, heard_at_input) = (std::rc::Rc::clone(&to_target), std::rc::Rc::clone(&heard_at_input));
        workbench.terminal_view.instance_mut(target).unwrap().process_input = Some(Box::new(move |data: &str| {
            heard_at_input.borrow_mut().get_or_insert_with(active_terminal_changes);
            to_target.borrow_mut().push_str(data);
        }));
    });
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
    cx.run_until_parked();
    assert_eq!(heard_at_input.borrow().as_deref(), Some([serde_json::json!(target)].as_slice()), "the host hears the paste's terminal is active before the paste's input");
    cx.simulate_keystrokes("x");
    cx.run_until_parked();
    assert_eq!(to_target.borrow().as_str(), "a\rbx", "the paste and the next key reach the paste's terminal");
    assert_eq!(to_other.borrow().as_str(), "", "the terminal that became active meanwhile gets nothing");
    assert_eq!(pasted(), "", "nor does the terminal editor");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminal.clipboard.contribution.ts `_paste`: a terminal disposed while its prompt is open takes no focus when the
/// prompt is answered.
#[gpui::test]
fn an_answered_paste_into_a_closed_terminal_keeps_the_focus(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-closed", "");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("a\nb".into()));
    run_paste(&workbench, cx);
    assert_eq!(dialog_messages(&workbench, cx).len(), 1);
    focus_elsewhere(&workbench, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        let id = workbench.terminal_view.active_instance_id().unwrap();
        workbench.kill_terminal(id, window, cx);
    });
    workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
    cx.run_until_parked();
    assert!(!terminal_focused(&workbench, cx), "the focus stays where it was");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The arguments of the `$acceptTerminalSelection` messages the host got since the last call.
fn terminal_selections() -> Vec<serde_json::Value> {
    PASTE_HOST.with(|host| host.borrow().as_ref().unwrap().try_iter().filter(|message| message.method == "$acceptTerminalSelection").map(|message| serde_json::Value::Array(message.args)).collect())
}

/// The paste's input clears the selection (xterm `SelectionService.clearSelection` -> `onSelectionChange`, and
/// mainThreadTerminalService.ts `$acceptTerminalSelection`): the host hears the cleared value after the paste bytes,
/// for a confirmed multi-line paste and for a direct one alike.
#[gpui::test]
fn a_paste_tells_the_host_the_selection_is_cleared(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-selection-cleared", r#""terminal.integrated.rightClickBehavior": "paste""#);
    let id = workbench.read_with(cx, |workbench, _| workbench.active_terminal_editor().unwrap());
    let center = cx.update(|window, _| window.bounds().center() - window.bounds().origin);
    // `Some` once the paste's bytes reached the process: what the host had heard of the selection by then.
    let heard_at_input = std::rc::Rc::<std::cell::RefCell<Option<Vec<serde_json::Value>>>>::default();
    workbench.update(cx, |workbench, _| {
        let heard_at_input = std::rc::Rc::clone(&heard_at_input);
        workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |data: &str| {
            heard_at_input.borrow_mut().get_or_insert_with(terminal_selections);
            PASTE_PROCESS.with(|process| process.borrow_mut().push_str(data));
        }));
    });
    for (clipboard, answers) in [("a\nb", true), ("echo hi", false)] {
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.terminal_data(id, b"some output", window, cx);
            workbench.terminal_view.instance_mut(id).unwrap().select_all();
            workbench.sync_terminals_to_host();
        });
        cx.run_until_parked();
        assert_eq!(terminal_selections().len(), 1, "the host hears the selection");
        *heard_at_input.borrow_mut() = None;
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(clipboard.into()));
        cx.simulate_mouse_down(center, gpui::MouseButton::Right, gpui::Modifiers::none());
        cx.simulate_mouse_up(center, gpui::MouseButton::Right, gpui::Modifiers::none());
        cx.run_until_parked();
        if answers {
            assert_eq!(dialog_messages(&workbench, cx).len(), 1);
            workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(0, cx));
            cx.run_until_parked();
        }
        assert_ne!(pasted(), "", "{clipboard:?} was pasted");
        assert_eq!(heard_at_input.borrow().as_deref(), Some([].as_slice()), "{clipboard:?}: the host still has the selection when the input arrives");
        assert_eq!(terminal_selections(), [serde_json::json!([id, exthost::rpc::undefined()])], "{clipboard:?}: the host hears the cleared selection after the paste");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminal.clipboard.contribution.ts `copyAndClearSelection`: the selection is copied and gone, so the next Ctrl+C
/// interrupts. A selection of blank cells has no text and is cleared too.
#[gpui::test]
fn copy_and_clear_selection_copies_the_text_and_clears(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "copy-and-clear", "");
    let id = workbench.read_with(cx, |workbench, _| workbench.active_terminal_editor().unwrap());
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("before".into()));
    for (output, copied) in [("", "before"), ("some output", "some output")] {
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.terminal_data(id, output.as_bytes(), window, cx);
            let instance = workbench.terminal_view.instance_mut(id).unwrap();
            instance.start_selection(ghostty_vt::SelectionType::Simple, 0, 0, ghostty_vt::Side::Left);
            instance.extend_selection(0, 20, ghostty_vt::Side::Right);
            assert!(instance.term.has_selection(), "{output:?} is not selected");
            workbench.execute_command("workbench.action.terminal.copyAndClearSelection", Vec::new(), window, cx);
            assert!(!workbench.terminal_view.instance(id).unwrap().term.has_selection(), "{output:?} is still selected");
        });
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref().map(str::trim_end), Some(copied));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminal.clipboard.contribution.ts `handleMouseEvent`: `middleClickBehavior: paste` pastes the clipboard through
/// the paste checks; `default` does not.
#[gpui::test]
fn middle_click_pastes_with_middle_click_behavior_paste(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-middle", "");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("echo hi\n".into()));
    let center = cx.update(|window, _| window.bounds().center() - window.bounds().origin);
    let middle_click = |cx: &mut gpui::VisualTestContext| {
        cx.simulate_mouse_down(center, gpui::MouseButton::Middle, gpui::Modifiers::none());
        cx.simulate_mouse_up(center, gpui::MouseButton::Middle, gpui::Modifiers::none());
        cx.run_until_parked();
    };
    middle_click(cx);
    assert_eq!(pasted(), "", "`default` does not paste the clipboard");
    workbench.update(cx, |workbench, _| workbench.update_setting("terminal.integrated.middleClickBehavior", serde_json::json!("paste")));
    middle_click(cx);
    assert_eq!(pasted(), "echo hi");
    // The click made the editor's terminal active; `_paste`'s `focus()` tells the host.
    let editor = workbench.read_with(cx, |workbench, _| workbench.active_terminal_editor().unwrap());
    workbench.update_in(cx, |workbench, window, cx| {
        let panel = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Panel { split_from: None }, std::rc::Rc::default(), window, cx);
        workbench.terminal_view.set_active(panel);
        workbench.sync_terminals_to_host();
    });
    cx.run_until_parked();
    active_terminal_changes();
    middle_click(cx);
    assert_eq!(pasted(), "echo hi");
    assert_eq!(active_terminal_changes(), [serde_json::json!(editor)]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// terminalInstance.ts `focus()`: a middle click with `middleClickBehavior: default` focuses the terminal, and the
/// host hears it is the active one.
#[gpui::test]
fn a_default_middle_click_tells_the_host_the_terminal_is_active(cx: &mut TestAppContext) {
    let (workbench, cx, dir) = paste_workbench(cx, "paste-middle-default", "");
    let center = cx.update(|window, _| window.bounds().center() - window.bounds().origin);
    let editor = workbench.read_with(cx, |workbench, _| workbench.active_terminal_editor().unwrap());
    workbench.update_in(cx, |workbench, window, cx| {
        let panel = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Panel { split_from: None }, std::rc::Rc::default(), window, cx);
        workbench.terminal_view.set_active(panel);
        workbench.sync_terminals_to_host();
    });
    cx.run_until_parked();
    active_terminal_changes();
    cx.simulate_mouse_down(center, gpui::MouseButton::Middle, gpui::Modifiers::none());
    cx.simulate_mouse_up(center, gpui::MouseButton::Middle, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(active_terminal_changes(), [serde_json::json!(editor)]);
    assert_eq!(pasted(), "", "`default` does not paste");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// On Linux a `default` middle click pastes the selection clipboard as Chromium does into xterm.js's textarea:
/// without terminalClipboard.ts `shouldPasteTerminalText`, so its trailing newline and its lines go in as they are.
#[cfg(target_os = "linux")]
#[gpui::test]
fn a_default_linux_middle_click_pastes_the_selection_clipboard(cx: &mut TestAppContext) {
    let (_, cx, dir) = paste_workbench(cx, "paste-middle-selection", "");
    cx.write_to_clipboard(gpui::ClipboardItem::new_string("copied".into()));
    cx.update(|_, cx| cx.write_to_primary(gpui::ClipboardItem::new_string("a\nb\n".into())));
    let center = cx.update(|window, _| window.bounds().center() - window.bounds().origin);
    cx.simulate_mouse_down(center, gpui::MouseButton::Middle, gpui::Modifiers::none());
    cx.simulate_mouse_up(center, gpui::MouseButton::Middle, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(pasted(), "a\rb\r");
    std::fs::remove_dir_all(&dir).unwrap();
}


#[gpui::test]
fn a_terminal_tab_changes_its_color_and_icon(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-terminal-editor-pickers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    let is_color_picker = |owner: &Owner| matches!(owner, Owner::Terminal(TerminalInput::Color { .. }));

    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.execute_command("workbench.action.createTerminalEditorSameGroup", Vec::new(), window, cx);
        let id = workbench.active_terminal_editor().unwrap();
        let context = workbench.key_context(window);
        let titles: Vec<String> = crate::menus::menu_actions(&workbench.menus, MenuId::EditorTitleContext, &context)
            .into_iter()
            .filter_map(|action| if let MenuAction::Command { title, .. } = action { Some(title) } else { None })
            .collect();
        let start = titles.iter().position(|title| title == "Change Color...").expect("terminalMenus.ts EditorTitleContext");
        assert_eq!(titles[start..start + 5], ["Change Color...", "Change Icon...", "Move Terminal into Panel", "Rename...", "Toggle Size to Content Width"]);
        let tab_titles: Vec<String> = crate::menus::menu_actions(&workbench.menus, MenuId::TerminalTabContext, &context)
            .into_iter()
            .map(|action| if let MenuAction::Command { title, .. } = action { title } else { "-".into() })
            .collect();
        assert_eq!(tab_titles, ["Split Terminal", "Move Terminal into Editor Area", "Move Terminal into New Window", "-", "Change Color...", "Change Icon...", "Rename...", "Toggle Size to Content Width", "-", "Kill Terminal"]);
        workbench.execute_command("workbench.action.terminal.changeColorActiveTab", Vec::new(), window, cx);
        let picker = workbench.quick_inputs.find_id(is_color_picker).expect("the tab menu's Change Color opens the color picker");
        workbench.terminal_input_event(picker, Event::Hide, window, cx);
        workbench.flush_quick_input_events(window, cx);
        assert!(workbench.quick_inputs.find_id(is_color_picker).is_none());

        // terminalIcon.ts `getStandardColors`: the eight non-bright ANSI colors, then Reset to default.
        workbench.execute_command("workbench.action.terminal.changeColor", Vec::new(), window, cx);
        let picker = workbench.quick_inputs.find_id(is_color_picker).expect("the color picker shows");
        let labels: Vec<String> = workbench.quick_inputs.get(picker).unwrap().items().iter().map(|entry| match entry {
            Entry::Item(item) => item.label.clone(),
            _ => "---".into(),
        }).collect();
        assert_eq!(labels, ["$(circle-filled) Black", "$(circle-filled) Red", "$(circle-filled) Green", "$(circle-filled) Yellow", "$(circle-filled) Blue", "$(circle-filled) Magenta", "$(circle-filled) Cyan", "$(circle-filled) White", "---", "Reset to default"]);
        workbench.quick_inputs.get_mut(picker).unwrap().set_selected_items(&[1]);
        workbench.terminal_input_event(picker, Event::Accept(false), window, cx);
        assert_eq!(workbench.terminal_view.instance(id).unwrap().launch.color.as_deref(), Some("terminal.ansiRed"));
        workbench.flush_quick_input_events(window, cx);
        assert!(workbench.quick_inputs.find_id(is_color_picker).is_none());

        // iconPicker.ts: the quick widget picks an icon, Reset to default drops it for the launch config's.
        workbench.execute_command("workbench.action.terminal.changeIcon", Vec::new(), window, cx);
        assert!(matches!(workbench.icon_select.picker.as_ref().map(|picker| &picker.target), Some(IconTarget::Terminal(target)) if *target == id));
        workbench.select_icon(Some("rocket"), window, cx);
        assert_eq!(workbench.terminal_view.instance(id).unwrap().icon(), "rocket");
        assert!(workbench.icon_select.picker.is_none());
        assert!(workbench.quick_inputs.find_id(|owner| matches!(owner, Owner::Terminal(TerminalInput::Icon))).is_none());
        workbench.execute_command("workbench.action.terminal.changeIcon", Vec::new(), window, cx);
        workbench.select_icon(None, window, cx);
        let instance = workbench.terminal_view.instance(id).unwrap();
        assert_eq!(instance.icon(), instance.launch.icon.as_deref().unwrap_or("terminal"));

        // terminalInstance.ts `toggleSizeToContentWidth`: a 120 character line wrapped at 80 columns fixes 120.
        let colors = crate::terminal::colors::TerminalColors::new(&workbench.theme);
        workbench.terminal_view.instance_mut(id).unwrap().process("x".repeat(120).as_bytes(), &colors);
        workbench.execute_command("workbench.action.terminal.sizeToContentWidth", Vec::new(), window, cx);
        assert_eq!(workbench.terminal_view.instance(id).unwrap().fixed_cols, Some(120));
        workbench.execute_command("workbench.action.terminal.sizeToContentWidth", Vec::new(), window, cx);
        assert_eq!(workbench.terminal_view.instance(id).unwrap().fixed_cols, None);
    });
}

#[gpui::test]
fn a_terminal_editor_revives_with_its_history_after_a_restart(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let dir = std::env::temp_dir().join(format!("code-gpui-terminal-editor-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let new_workbench = || {
        let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (app_root, settings) = (app_root.clone(), settings.clone());
        move |_: &mut gpui::Window, cx: &mut gpui::Context<Workbench>| Workbench::new(theme, app_root, None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx)
    };
    let screen = |workbench: &Workbench, id: u32| {
        use ghostty_vt::{Column, Line, Point};
        let term = &workbench.terminal_view.instance(id).unwrap().term;
        (0..term.screen_lines() as i32).map(|line| (0..term.columns()).map(|column| term.cell(Point::new(Line(line), Column(column))).c).collect::<String>().trim_end().to_owned()).collect::<Vec<_>>()
    };

    // terminalService.ts `_onWillShutdown`: the editor's terminal and its buffer are stored on quit.
    let (first, first_cx) = cx.add_window_view(new_workbench());
    let storage = first.update_in(first_cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.execute_command("workbench.action.createTerminalEditorSameGroup", Vec::new(), window, cx);
        let id = workbench.active_terminal_editor().unwrap();
        let colors = crate::terminal::colors::TerminalColors::new(&workbench.theme);
        let instance = workbench.terminal_view.instance_mut(id).unwrap();
        instance.process(b"$ echo restored-text\r\nrestored-text\r\n$ ", &colors);
        instance.launch.color = Some("terminal.ansiRed".into());
        workbench.save_editor_part_state();
        workbench.persist_terminal_state();
        workbench.workspace_storage.clone()
    });

    // terminalEditorSerializer.ts `deserialize` and ptyService.ts `_reviveTerminalProcess` on the next start.
    let (second, second_cx) = cx.add_window_view(new_workbench());
    second.update_in(second_cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.workspace_storage = storage;
        workbench.restore_editor_part_state();
        workbench.revive_terminals(window, cx);
        let id = workbench.active_terminal_editor().expect("the terminal editor is restored");
        assert_eq!(workbench.terminal_view.instance(id).unwrap().launch.color.as_deref(), Some("terminal.ansiRed"));
        assert_eq!(screen(workbench, id)[..5], ["$ echo restored-text", "restored-text", "$", " *  History restored", ""]);
        assert!(workbench.workspace_storage.lock().unwrap().get("terminal.integrated.bufferState").is_none(), "the buffers are revived once");
    });
}

/// terminalService.ts `_saveState` and `_recreateTerminalGroups`: the panel's groups and split panes come back after a
/// restart with their history, the active group and each group's active pane as they were.
#[gpui::test]
fn panel_terminals_revive_in_their_groups_after_a_restart(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let dir = std::env::temp_dir().join(format!("code-gpui-terminal-panel-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let new_workbench = || {
        let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (app_root, settings) = (app_root.clone(), settings.clone());
        move |_: &mut gpui::Window, cx: &mut gpui::Context<Workbench>| Workbench::new(theme, app_root, None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx)
    };
    let first_line = |workbench: &Workbench, id: u32| {
        use ghostty_vt::{Column, Line, Point};
        let term = &workbench.terminal_view.instance(id).unwrap().term;
        (0..8).map(|column| term.cell(Point::new(Line(0), Column(column))).c).collect::<String>()
    };

    let (first, first_cx) = cx.add_window_view(new_workbench());
    let storage = first.update_in(first_cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx);
        workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx);
        workbench.execute_command("workbench.action.terminal.split", Vec::new(), window, cx);
        let groups = workbench.terminal_view.group_instances();
        let [single, split] = [groups[0].clone(), groups[1].clone()];
        assert_eq!(split.len(), 2);
        let colors = crate::terminal::colors::TerminalColors::new(&workbench.theme);
        for (id, text) in [(single[0], "single-1"), (split[0], "split-l1"), (split[1], "split-r1")] {
            workbench.terminal_view.instance_mut(id).unwrap().process(format!("\x1b[H\x1b[2J{text}\r\n").as_bytes(), &colors);
        }
        // The left pane of the split group is active, then the single terminal's group.
        workbench.terminal_view.set_active(split[0]);
        workbench.terminal_view.set_active(single[0]);
        workbench.persist_terminal_state();
        workbench.workspace_storage.clone()
    });

    let (second, second_cx) = cx.add_window_view(new_workbench());
    second.update_in(second_cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.workspace_storage = storage;
        workbench.revive_terminals(window, cx);
        let groups = workbench.terminal_view.group_instances();
        let lines: Vec<Vec<String>> = groups.iter().map(|group| group.iter().map(|id| first_line(workbench, *id)).collect()).collect();
        assert_eq!(lines, [vec!["single-1"], vec!["split-l1", "split-r1"]]);
        assert_eq!(workbench.terminal_view.group_active_instance_id(), Some(groups[0][0]), "the active group is the single terminal's");
        workbench.terminal_view.active_group = 1;
        assert_eq!(workbench.terminal_view.group_active_instance_id(), Some(groups[1][0]), "the split group's active pane is its left one");
        let storage = workbench.workspace_storage.lock().unwrap();
        assert!(storage.get("terminal.integrated.bufferState").is_none() && storage.get("terminal.integrated.layoutInfo").is_none(), "the terminals are revived once");
    });
}

/// terminalService.ts `_shouldReviveProcesses`, case by case.
#[test]
fn processes_revive_as_the_revive_setting_and_the_shutdown_reason_ask() {
    use super::should_revive_processes;
    use crate::workbench::lifecycle::ShutdownReason::{Close, Load, Quit, Reload};
    let on_exit = serde_json::json!("onExit");
    let on_window_close = serde_json::json!("onExitAndWindowClose");
    let never = serde_json::json!("never");
    // `onExit`: quit and load; the close of the last window off macOS, which quits the app there.
    assert!(should_revive_processes(true, &on_exit, Quit, 2, false));
    assert!(should_revive_processes(true, &on_exit, Load, 2, true));
    assert!(should_revive_processes(true, &on_exit, Close, 1, false));
    assert!(!should_revive_processes(true, &on_exit, Close, 1, true), "macOS keeps the app running");
    assert!(!should_revive_processes(true, &on_exit, Close, 2, false), "another window is still open");
    assert!(!should_revive_processes(true, &on_exit, Reload, 1, false));
    // `onExitAndWindowClose`: every shutdown but a reload.
    assert!(should_revive_processes(true, &on_window_close, Close, 2, true));
    assert!(!should_revive_processes(true, &on_window_close, Reload, 1, false));
    // `never`, and persistent sessions off.
    assert!(!should_revive_processes(true, &never, Quit, 1, false));
    assert!(!should_revive_processes(false, &on_exit, Quit, 1, false));
}

/// terminalService.ts `_onBeforeShutdownAsync` on Linux and Windows: closing the only window with its close button
/// quits the app, and its panel terminals are stored to revive on the next start as quitting stores them.
#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn closing_the_only_window_stores_its_terminals_to_revive(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let dir = std::env::temp_dir().join(format!("code-gpui-terminal-close-restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (workbench, vcx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    workbench.update_in(vcx, |workbench, window, cx| {
        workbench.skip_dialogs = true;
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx);
        let id = workbench.terminal_view.group_instances()[0][0];
        let colors = crate::terminal::colors::TerminalColors::new(&workbench.theme);
        workbench.terminal_view.instance_mut(id).unwrap().process(b"closed-with-the-window\r\n", &colors);
        workbench.shutdown(crate::workbench::lifecycle::ShutdownReason::Close, window, cx, |_, _, _| {});
    });
    vcx.run_until_parked();
    let storage = workbench.update(vcx, |workbench, _| workbench.workspace_storage.clone());
    let storage = storage.lock().unwrap();
    let buffers = storage.get("terminal.integrated.bufferState").expect("the close stored the buffers");
    assert!(buffers.contains("closed-with-the-window"));
    assert!(storage.get("terminal.integrated.layoutInfo").is_some(), "the close stored the panel's groups");
    drop(storage);
    let _ = std::fs::remove_dir_all(&dir);
}

/// terminalService.ts `_onWillShutdown`: a reload keeps the terminals under `enablePersistentSessions`, whatever
/// `persistentSessionReviveProcess` says (rscode#897).
#[gpui::test]
fn a_reload_stores_the_terminals_to_revive(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let dir = std::env::temp_dir().join(format!("code-gpui-terminal-reload-{}", std::process::id()));
    let cases = [
        (serde_json::json!({}), true),
        (serde_json::json!({ "terminal.integrated.persistentSessionReviveProcess": "never" }), true),
        (serde_json::json!({ "terminal.integrated.enablePersistentSessions": false }), false),
    ];
    for (user_settings, kept) in cases {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("User")).unwrap();
        std::fs::write(dir.join("User/settings.json"), user_settings.to_string()).unwrap();
        let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
        let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let (workbench, vcx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
        workbench.update_in(vcx, |workbench, window, cx| {
            workbench.skip_dialogs = true;
            workbench.auxiliary_windows.main_window = Some(window.window_handle());
            workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx);
            let id = workbench.terminal_view.group_instances()[0][0];
            let colors = crate::terminal::colors::TerminalColors::new(&workbench.theme);
            workbench.terminal_view.instance_mut(id).unwrap().process(b"before-the-reload\r\n", &colors);
            workbench.shutdown(crate::workbench::lifecycle::ShutdownReason::Reload, window, cx, |_, _, _| {});
        });
        vcx.run_until_parked();
        let storage = workbench.update(vcx, |workbench, _| workbench.workspace_storage.clone());
        let storage = storage.lock().unwrap();
        assert_eq!(storage.get("terminal.integrated.bufferState").is_some_and(|buffers| buffers.contains("before-the-reload")), kept, "{user_settings}");
        assert_eq!(storage.get("terminal.integrated.layoutInfo").is_some(), kept, "{user_settings}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// terminalProfileQuickpick.ts's contributed section and terminalService.ts `createContributedTerminalProfile`: the
/// pick activates the extension, asks its registered provider, and the terminal it creates opens where it was asked.
#[gpui::test]
fn a_contributed_profile_is_picked_and_created_by_its_provider(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (sender, messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx));
    let is_profile_picker = |owner: &Owner| matches!(owner, Owner::Terminal(TerminalInput::Profiles { .. }));
    let profiles = serde_json::json!([
        { "id": "ext.shell", "title": "Ext Shell", "icon": "rocket" },
        { "id": "ext.themed", "title": "Themed", "icon": { "light": "l.svg", "dark": "d.svg" } },
    ]);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        let description = serde_json::json!({ "contributes": { "terminal": { "profiles": profiles } } });
        workbench.extensions.push(exthost::scan::ScannedExtension { id: "Pub.ext".into(), location: app_root.clone(), description: description.into() });
        let register = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadTerminalService", method: "$registerProfileProvider".into(), args: vec![serde_json::json!("ext.shell"), serde_json::json!("Pub.ext")] };
        drop(workbench.handle_terminal_request(register, window, cx));
        workbench.execute_command("workbench.action.terminal.newWithProfile", Vec::new(), window, cx);
        let picker = workbench.quick_inputs.find_id(is_profile_picker).expect("the profile picker shows");
        let items = workbench.quick_inputs.get(picker).unwrap().items().to_vec();
        let contributed = items.iter().position(|entry| matches!(entry, Entry::Separator(Some(label)) if label == "contributed")).expect("a contributed section");
        // An icon of `{ light, dark }` strings is no URI, so `hasValidTerminalIcon` drops that profile.
        let Entry::Item(item) = &items[contributed + 1] else { panic!("the contributed profile follows its separator") };
        assert_eq!(item.label, "$(rocket) Ext Shell");
        assert!(!items.iter().any(|entry| matches!(entry, Entry::Item(item) if item.label.contains("Themed"))));
        workbench.quick_inputs.get_mut(picker).unwrap().set_selected_items(&[item.handle]);
        workbench.terminal_input_event(picker, Event::Accept(false), window, cx);
    });
    cx.run_until_parked();
    let activation = messages.try_iter().find(|message| message.method == "$activateByEvent" && message.args[0] == "onTerminalProfile:ext.shell").expect("the extension activates");
    let _ = activation.reply.expect("a call").send(Ok(serde_json::Value::Null));
    cx.run_until_parked();
    let create = messages.try_iter().find(|message| message.method == "$createContributedProfileTerminal").expect("the provider is asked");
    assert_eq!(create.args, [serde_json::json!("ext.shell"), serde_json::json!({ "icon": "rocket", "location": 1 })]);

    // extHostTerminalService.ts `createTerminalFromOptions` answers with `$createTerminal`, here in the editor area.
    workbench.update_in(cx, |workbench, window, cx| {
        let config = serde_json::json!({ "name": "Ext Shell", "isExtensionCustomPtyTerminal": true, "location": 2 });
        let request = exthost::session::ForwardedRequest { req: 2, proxy: "MainThreadTerminalService", method: "$createTerminal".into(), args: vec![serde_json::json!("ext-1"), config] };
        drop(workbench.handle_terminal_request(request, window, cx));
        let id = workbench.active_terminal_editor().expect("TerminalLocation.Editor opens a terminal editor");
        assert!(workbench.terminal_view.groups.is_empty());
        assert_eq!(workbench.terminal_view.instance(id).unwrap().launch.ext_host_terminal_id.as_deref(), Some("ext-1"));
    });
}

/// terminalService.ts `createContributedTerminalProfile` ends with terminalGroupService.ts `setActiveInstanceByIndex`,
/// which selects the last panel pane only: a terminal the provider opened in the editor area keeps the keyboard.
#[gpui::test]
fn a_contributed_editor_keeps_the_keys(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-contributed-terminal-editor-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let user_settings = serde_json::json!({ "terminal.integrated.defaultLocation": "editor", (crate::terminal::profiles::setting("defaultProfile")): "Ext Shell" });
    std::fs::write(dir.join("User/settings.json"), user_settings.to_string()).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (sender, messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(sender), cx));
    let create_terminal = |workbench: &mut Workbench, ext_host_id: &str, location: u32, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>| {
        let config = serde_json::json!({ "name": "Ext Shell", "isExtensionCustomPtyTerminal": true, "location": location });
        let request = exthost::session::ForwardedRequest { req: 2, proxy: "MainThreadTerminalService", method: "$createTerminal".into(), args: vec![serde_json::json!(ext_host_id), config] };
        drop(workbench.handle_terminal_request(request, window, cx));
    };
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        let description = serde_json::json!({ "contributes": { "terminal": { "profiles": [{ "id": "ext.shell", "title": "Ext Shell" }] } } });
        workbench.extensions.push(exthost::scan::ScannedExtension { id: "Pub.ext".into(), location: app_root.clone(), description: description.into() });
        let register = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadTerminalService", method: "$registerProfileProvider".into(), args: vec![serde_json::json!("ext.shell"), serde_json::json!("Pub.ext")] };
        drop(workbench.handle_terminal_request(register, window, cx));
        create_terminal(workbench, "ext-panel", 1, window, cx);
        assert_eq!(workbench.terminal_view.group_instances().concat().len(), 1, "a terminal in the panel");
        workbench.execute_command("workbench.action.terminal.new", Vec::new(), window, cx);
    });
    cx.run_until_parked();
    let activation = messages.try_iter().find(|message| message.method == "$activateByEvent" && message.args[0] == "onTerminalProfile:ext.shell").expect("the extension activates");
    let _ = activation.reply.expect("a call").send(Ok(serde_json::Value::Null));
    cx.run_until_parked();
    let create = messages.try_iter().find(|message| message.method == "$createContributedProfileTerminal").expect("the provider is asked");
    assert_eq!(create.args[1]["location"], 2);

    // The provider's terminal opens before its call answers.
    let editor = workbench.update_in(cx, |workbench, window, cx| {
        create_terminal(workbench, "ext-editor", 2, window, cx);
        workbench.active_terminal_editor().expect("the terminal opens in the editor area")
    });
    let _ = create.reply.expect("a call").send(Ok(serde_json::Value::Null));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, _| {
        assert_eq!(workbench.terminal_view.active_instance_id(), Some(editor), "keys go to the new terminal");
        assert!(workbench.terminal_view.focus.is_focused(window), "the new terminal holds the focus");
    });
    let _ = std::fs::remove_dir_all(dir);
}

/// A workbench with no terminal, for the requests an extension's `Terminal.show` and commands send.
fn extension_host_workbench(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut gpui::VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    // AppKit's input handler only accepts typing in an active, painted window.
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, _| workbench.auxiliary_windows.main_window = Some(window.window_handle()));
    (workbench, cx)
}

/// `window.createTerminal({ location: { viewColumn } })` of the extension host: the id of the terminal editor it opens.
fn create_extension_terminal_editor(workbench: &mut Workbench, ext_host_id: &str, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>) -> u32 {
    let config = serde_json::json!({ "name": "Ext", "isExtensionCustomPtyTerminal": true, "location": { "viewColumn": -1 } });
    let request = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadTerminalService", method: "$createTerminal".into(), args: vec![serde_json::json!(ext_host_id), config] };
    drop(workbench.handle_terminal_request(request, window, cx));
    workbench.active_terminal_editor().expect("a view column opens a terminal editor")
}

/// `Terminal.show(preserveFocus)` of the extension host.
fn show_extension_terminal(workbench: &mut Workbench, ext_host_id: &str, preserve_focus: bool, window: &mut gpui::Window, cx: &mut gpui::Context<Workbench>) {
    let request = exthost::session::ForwardedRequest { req: 2, proxy: "MainThreadTerminalService", method: "$show".into(), args: vec![serde_json::json!(ext_host_id), serde_json::json!(preserve_focus)] };
    drop(workbench.handle_terminal_request(request, window, cx));
}

/// mainThreadTerminalService.ts `$show`: a terminal of the editor area shows in its editor (terminalEditorService.ts
/// `revealActiveEditor`), in the group that holds it (editorGroupFinder.ts: the input has `ForceReveal`), and the
/// panel stays closed.
#[gpui::test]
fn showing_an_editor_terminal_reveals_its_editor_and_not_the_panel(cx: &mut TestAppContext) {
    let (workbench, cx) = extension_host_workbench(cx);
    let (first, group) = workbench.update_in(cx, |workbench, window, cx| {
        let first = create_extension_terminal_editor(workbench, "ext-1", window, cx);
        show_extension_terminal(workbench, "ext-1", false, window, cx);
        assert!(!workbench.terminal_view_visible(), "the panel stays closed");
        assert!(workbench.terminal_view.groups.is_empty(), "an editor's terminal joins no panel group");
        assert_eq!(workbench.active_terminal_editor(), Some(first));
        (first, workbench.editors.id)
    });

    // Another terminal editor covers it in its group, and a side group becomes the active one.
    let side = workbench.update_in(cx, |workbench, window, cx| {
        workbench.execute_command("workbench.action.createTerminalEditorSameGroup", Vec::new(), window, cx);
        workbench.execute_command("workbench.action.createTerminalEditorSide", Vec::new(), window, cx);
        assert_ne!(workbench.editors.id, group);
        workbench.editors.id
    });
    let shown_in_group = |workbench: &Workbench| {
        let (tabs, active) = workbench.editors.group_tabs(group);
        active.and_then(|index| terminal_editor_id(&tabs[index]))
    };
    assert_ne!(workbench.read_with(cx, |workbench, _| shown_in_group(workbench)), Some(first));

    // `preserveFocus` (`EditorActivation.PRESERVE`): its group shows it, and the active group and the focus stay.
    focus_elsewhere(&workbench, cx);
    workbench.update_in(cx, |workbench, window, cx| {
        show_extension_terminal(workbench, "ext-1", true, window, cx);
        assert_eq!(shown_in_group(workbench), Some(first));
        assert_eq!(workbench.editors.id, side, "the active group stays");
        assert!(!workbench.terminal_view.focus.is_focused(window), "the focus stays where it was");
        assert_eq!(workbench.terminal_view.active_instance_id(), Some(first), "`setActiveInstance`: it is the active terminal");
    });

    workbench.update_in(cx, |workbench, window, cx| {
        show_extension_terminal(workbench, "ext-1", false, window, cx);
        assert_eq!(workbench.editors.id, group, "its group becomes the active one");
        assert_eq!(workbench.active_terminal_editor(), Some(first));
        assert_eq!(workbench.terminal_view.active_instance_id(), Some(first));
        assert!(workbench.terminal_view.focus.is_focused(window), "the terminal has the focus");
        assert!(!workbench.terminal_view_visible(), "the panel stays closed");
        assert!(workbench.terminal_view.groups.is_empty());
    });
}

/// editorPanes.ts preserves the text editor's focus even after the other group paints the revealed terminal.
#[gpui::test]
fn revealing_a_terminal_in_an_inactive_group_keeps_typing_in_the_text_editor(cx: &mut TestAppContext) {
    let (workbench, cx) = extension_host_workbench(cx);
    let received = std::rc::Rc::<std::cell::RefCell<String>>::default();
    let (group, id) = workbench.update_in(cx, |workbench, window, cx| {
        let id = create_extension_terminal_editor(workbench, "ext-1", window, cx);
        let input = received.clone();
        workbench.terminal_view.instance_mut(id).unwrap().process_input = Some(Box::new(move |data| input.borrow_mut().push_str(data)));
        let group = workbench.editors.id;
        workbench.open_untitled(None, window, cx);
        workbench.activate_column(&serde_json::json!(-2), None);
        workbench.open_untitled(None, window, cx);
        assert_ne!(workbench.editors.id, group);
        (group, id)
    });
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| {
        assert!(workbench.editor_focus.is_focused(window));
        show_extension_terminal(workbench, "ext-1", true, window, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("x");
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.group_active_tab(group).and_then(terminal_editor_id), Some(id));
        assert_eq!(workbench.editors.active().unwrap().document().lines[0], "x");
    });
    assert!(received.borrow().is_empty());
}

/// The host serves requests in the main window even when a terminal in another window owns the keyboard.
#[gpui::test]
fn revealing_a_terminal_in_the_main_window_preserves_auxiliary_input(cx: &mut TestAppContext) {
    let (workbench, cx) = extension_host_workbench(cx);
    let received = std::rc::Rc::<std::cell::RefCell<String>>::default();
    let other = workbench.update_in(cx, |workbench, window, cx| {
        create_extension_terminal_editor(workbench, "ext-1", window, cx);
        workbench.open_untitled(None, window, cx);
        let id = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Editor, received.clone(), window, cx);
        workbench.open_terminal_editor(id, super::EditorTarget::NewWindow, window, cx);
        id
    });
    cx.run_until_parked();
    let target = workbench.read_with(cx, |workbench, _| workbench.group_window(workbench.editors.id).unwrap());
    cx.update(|window, cx| {
        assert_ne!(target, window.window_handle());
        window.focus(&workbench.read(cx).editor_focus.clone(), cx);
    });
    target.update(cx, |_, window, cx| {
        window.activate_window();
        window.focus(&workbench.read(cx).terminal_view.focus.clone(), cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update(|window, cx| {
        workbench.update(cx, |workbench, cx| show_extension_terminal(workbench, "ext-1", true, window, cx));
    });
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.terminal_view.active_instance_id()), Some(other));
    gpui::VisualTestContext::from_window(target, cx).simulate_keystrokes("x");
    assert_eq!(&*received.borrow(), "x");

    // Without preserveFocus the main window must also become the window receiving key events.
    cx.update(|window, cx| {
        assert_eq!(cx.active_window(), Some(target));
        workbench.update(cx, |workbench, cx| show_extension_terminal(workbench, "ext-1", false, window, cx));
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert_eq!(cx.active_window(), Some(window.window_handle()));
        assert!(workbench.read(cx).terminal_view.focus.is_focused(window));
    });
}

/// terminalService.ts `activeInstance`: a focused panel terminal takes precedence over a newly revealed editor.
#[gpui::test]
fn showing_an_editor_terminal_preserves_input_to_the_focused_panel(cx: &mut TestAppContext) {
    let (workbench, cx) = extension_host_workbench(cx);
    let received = std::rc::Rc::default();
    workbench.update_in(cx, |workbench, window, cx| {
        let first = create_extension_terminal_editor(workbench, "ext-1", window, cx);
        workbench.open_untitled(None, window, cx);
        let panel = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Panel { split_from: None }, std::rc::Rc::clone(&received), window, cx);
        workbench.execute_command("terminal.focus", Vec::new(), window, cx);
        assert!(workbench.terminal_view_visible());
        assert_eq!(workbench.terminal_view.active_instance_id(), Some(panel));

        show_extension_terminal(workbench, "ext-1", true, window, cx);
        assert_eq!(workbench.active_terminal_editor(), Some(first));
        assert_eq!(workbench.terminal_view.group_instances(), vec![vec![panel]]);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("x");
    assert_eq!(&*received.borrow(), "x");
}

/// A terminal in another group keeps the keys. A tab covered by the reveal must stop receiving them.
#[gpui::test]
fn showing_an_editor_terminal_preserves_input_only_to_a_visible_editor(cx: &mut TestAppContext) {
    let (workbench, cx) = extension_host_workbench(cx);
    let received = std::rc::Rc::default();
    workbench.update_in(cx, |workbench, window, cx| {
        create_extension_terminal_editor(workbench, "ext-1", window, cx);
        let side = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Editor, std::rc::Rc::clone(&received), window, cx);
        workbench.open_terminal_editor(side, super::EditorTarget::Side, window, cx);
        show_extension_terminal(workbench, "ext-1", true, window, cx);
        assert_eq!(workbench.active_terminal_editor(), Some(side));
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("x");
    assert_eq!(&*received.borrow(), "x");
    let shown = std::rc::Rc::<std::cell::RefCell<String>>::default();
    workbench.update_in(cx, |workbench, window, cx| {
        let second = create_extension_terminal_editor(workbench, "ext-2", window, cx);
        let input = shown.clone();
        workbench.terminal_view.instance_mut(second).unwrap().process_input = Some(Box::new(move |data| input.borrow_mut().push_str(data)));
        let covered = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Editor, std::rc::Rc::default(), window, cx);
        workbench.open_terminal_editor(covered, super::EditorTarget::SameGroup, window, cx);
        show_extension_terminal(workbench, "ext-2", true, window, cx);
        assert_eq!(workbench.active_terminal_editor(), Some(second));
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("y");
    assert_eq!(&*shown.borrow(), "y");
}

#[gpui::test]
fn showing_a_terminal_editor_focuses_the_window_that_holds_it(cx: &mut TestAppContext) {
    let (workbench, cx) = extension_host_workbench(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        create_extension_terminal_editor(workbench, "ext-1", window, cx);
        workbench.execute_command("workbench.action.moveEditorToNewWindow", Vec::new(), window, cx);
    });
    cx.run_until_parked();
    let target = workbench.read_with(cx, |workbench, _| workbench.group_window(workbench.editors.id).unwrap());
    target.update(cx, |_, window, cx| window.focus(&workbench.read(cx).editor_focus.clone(), cx)).unwrap();
    // Entity::update_in picks the last window to draw. Send the host request in the main window.
    cx.update(|window, cx| {
        assert_ne!(target, window.window_handle());
        workbench.update(cx, |workbench, cx| show_extension_terminal(workbench, "ext-1", false, window, cx));
    });
    cx.run_until_parked();
    target.update(cx, |_, window, cx| assert!(workbench.read(cx).terminal_view.focus.is_focused(window))).unwrap();
}

/// terminalGroupService.ts `createGroup` activates the first panel instance without a call to show().
#[gpui::test]
fn focus_terminal_follows_the_first_panel_terminal_created_by_an_extension(cx: &mut TestAppContext) {
    let (workbench, cx) = extension_host_workbench(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        let editor = create_extension_terminal_editor(workbench, "ext-1", window, cx);
        workbench.open_untitled(None, window, cx);
        let hidden = crate::terminal::ShellLaunchConfig { extension_pty: true, hide_from_user: true, cwd: std::env::temp_dir(), ..Default::default() };
        workbench.add_terminal(hidden, None, window, cx);
        assert_eq!(workbench.terminal_view.last_active_editor, Some(editor));

        let panel = extension_terminal(workbench, crate::workbench::terminal_view::TerminalLocation::Panel { split_from: None }, std::rc::Rc::default(), window, cx);
        assert!(!workbench.terminal_view_visible());
        assert_eq!(workbench.terminal_view.active_instance_id(), Some(panel));
        workbench.execute_command("workbench.action.terminal.focus", Vec::new(), window, cx);
        assert!(workbench.terminal_view_visible());
        assert_eq!(workbench.terminal_view.active_instance_id(), Some(panel));
        assert!(workbench.terminal_view.focus.is_focused(window));
    });
}

/// terminalActions.ts `focusActiveTerminal`: activating a text editor leaves the last terminal available to Focus Terminal.
#[gpui::test]
fn focus_terminal_reveals_the_last_editor_terminal_after_a_text_editor(cx: &mut TestAppContext) {
    let (workbench, cx) = extension_host_workbench(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        let id = create_extension_terminal_editor(workbench, "ext-1", window, cx);
        workbench.open_untitled(None, window, cx);
        assert_eq!(workbench.active_terminal_editor(), None);
        assert_eq!(workbench.terminal_view.active_instance_id(), None, "a hidden tab is not an input target");
        workbench.execute_command("workbench.action.terminal.focus", Vec::new(), window, cx);
        assert!(workbench.terminal_view.groups.is_empty(), "no terminal is created in the panel");
        assert!(!workbench.terminal_view_visible(), "the panel stays closed");
        assert_eq!(workbench.active_terminal_editor(), Some(id));
        assert!(workbench.terminal_view.focus.is_focused(window));

        workbench.execute_command("terminal.focus", Vec::new(), window, cx);
        assert!(workbench.terminal_view_visible(), "explicitly opening the Terminal view still shows the panel");
        let panel = workbench.terminal_view.group_active_instance_id().unwrap();
        workbench.open_untitled(None, window, cx);
        workbench.execute_command("workbench.action.terminal.focus", Vec::new(), window, cx);
        assert_eq!(workbench.terminal_view.active_instance_id(), Some(panel));

        workbench.close_terminal_view(cx);
        show_extension_terminal(workbench, "ext-1", false, window, cx);
        workbench.open_untitled(None, window, cx);
        assert_eq!(workbench.terminal_view.active_instance_id(), Some(panel));
        workbench.execute_command("workbench.action.terminal.focus", Vec::new(), window, cx);
        assert_eq!(workbench.active_terminal_editor(), Some(id));
        assert!(!workbench.terminal_view_visible());
    });
}

/// terminalActions.ts `NewWithProfile` with `{ profileName, location }`: the named profile opens where asked, no
/// picker; an unknown name is an error.
#[gpui::test]
fn new_with_profile_creates_the_named_profile(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (sender, _messages) = std::sync::mpsc::channel();
    let dir = std::env::temp_dir().join(format!("code-gpui-new-with-profile-{}", std::process::id()));
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(sender), cx));
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        let shell = if cfg!(windows) { format!("{}\\System32\\cmd.exe", std::env::var("windir").unwrap()) } else { "/bin/cat".to_owned() };
        let profiles = serde_json::json!({ "Named": { "path": shell, "color": "terminal.ansiRed" } });
        workbench.settings.lock().unwrap().update_value_derived(&crate::terminal::profiles::setting("profiles"), Some(&profiles)).unwrap();

        let outcome = workbench.execute_command("workbench.action.terminal.newWithProfile", vec![serde_json::json!({ "profileName": "Missing" })], window, cx);
        assert!(matches!(&outcome, crate::commands::Outcome::Ready(Err(error)) if error.to_string().contains("Could not find terminal profile")));

        workbench.execute_command("workbench.action.terminal.newWithProfile", vec![serde_json::json!({ "profileName": "Named", "location": "editor" })], window, cx);
        assert!(workbench.quick_inputs.find_id(|owner| matches!(owner, Owner::Terminal(TerminalInput::Profiles { .. }))).is_none(), "no picker");
        let id = workbench.active_terminal_editor().expect("location editor opens a terminal editor");
        let launch = &workbench.terminal_view.instance(id).unwrap().launch;
        assert_eq!((launch.executable.as_path(), launch.color.as_deref()), (Path::new(&shell), Some("terminal.ansiRed")));
    });
    let _ = std::fs::remove_dir_all(dir);
}

/// terminalMenus.ts `getTerminalActionBarArgs` (rscode#1056): the panel's chevron opens the New Terminal dropdown,
/// not the profile picker. A Copilot or Claude profile comes first, the default profile is marked, the same
/// profiles split from a submenu, and a profile item creates its terminal in the panel.
#[gpui::test]
fn the_new_terminal_chevron_opens_the_profiles_dropdown(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (sender, _messages) = std::sync::mpsc::channel();
    let dir = std::env::temp_dir().join(format!("code-gpui-new-dropdown-{}", std::process::id()));
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(sender), cx));
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    let shell = if cfg!(windows) { format!("{}\\System32\\cmd.exe", std::env::var("windir").unwrap()) } else { "/bin/cat".to_owned() };
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.auxiliary_windows.main_window = Some(window.window_handle());
        let profiles = serde_json::json!({ "Named": { "path": shell }, "Claude Shell": { "path": shell } });
        workbench.settings.lock().unwrap().update_value_derived(&crate::terminal::profiles::setting("profiles"), Some(&profiles)).unwrap();
        workbench.settings.lock().unwrap().update_value_derived(&crate::terminal::profiles::setting("defaultProfile"), Some(&serde_json::json!("Named"))).unwrap();
        workbench.execute_command("terminal.focus", Vec::new(), window, cx);
    });
    let initial_id = workbench.read_with(cx, |workbench, _| workbench.terminal_view.active_instance_id().unwrap());
    cx.run_until_parked();
    let chevron = workbench.read_with(cx, |workbench, cx| workbench.drawn_action_bar_item_bounds("terminal", "new-profile", cx));
    cx.simulate_mouse_down(chevron.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
    let actions = workbench.read_with(cx, |workbench, _| workbench.context_menu.as_ref().expect("mouse down opens the dropdown").levels[0].actions.clone());
    cx.simulate_mouse_up(chevron.center(), gpui::MouseButton::Left, gpui::Modifiers::none());
    let title = |action: &MenuAction| match action {
        MenuAction::Command { title, .. } | MenuAction::Submenu { title, .. } => title.clone(),
        MenuAction::Separator => "---".to_owned(),
    };
    let titles: Vec<String> = actions.iter().map(title).collect();
    let submenu = titles.iter().position(|title| title == "Split Terminal with Profile").expect("the split submenu");
    // The platform's default profiles that exist (bash on Linux) are listed beside the configured ones.
    assert_eq!(titles[..6], ["New Terminal", "New Terminal Window", "Split Terminal", "---", "Claude Shell", "---"]);
    let named = titles.iter().position(|title| title == "Named (Default)").expect("the default profile is marked");
    assert!(named < submenu && !titles[6..submenu].contains(&"---".to_owned()), "{titles:?}");
    let MenuAction::Submenu { actions: split, .. } = &actions[submenu] else { unreachable!() };
    assert_eq!(split.iter().map(title).collect::<Vec<_>>(), titles[4..submenu].iter().filter(|title| *title != "---").cloned().collect::<Vec<_>>());
    for title in ["Select Default Profile", "Configure Terminal Settings"] {
        assert_eq!(titles[submenu..].iter().filter(|label| *label == title).count(), 1, "{titles:?}");
    }
    assert!(workbench.read_with(cx, |workbench, _| workbench.quick_inputs.find_id(|owner| matches!(owner, Owner::Terminal(TerminalInput::Profiles { .. }))).is_none()), "no picker");

    workbench.update_in(cx, |workbench, window, cx| workbench.run_context_menu_item(0, named, false, window, cx));
    assert!(workbench.read_with(cx, |workbench, _| workbench.context_menu.is_none()), "selecting the profile closes the dropdown");
    workbench.read_with(cx, |workbench, _| {
        let id = workbench.terminal_view.group_active_instance_id().expect("the profile opens in the panel");
        assert_ne!(id, initial_id);
        assert_eq!(workbench.terminal_view.instance(id).unwrap().launch.executable, Path::new(&shell));
    });
    for key in ["enter", "space"] {
        workbench.update_in(cx, |workbench, window, cx| {
            let focus = workbench.action_bar_focus("terminal", "new-profile", cx);
            window.focus(&focus, cx);
        });
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(key).unwrap() });
        workbench.update_in(cx, |workbench, window, cx| {
            assert!(workbench.context_menu.is_some(), "{key} opens the dropdown");
            workbench.hide_context_menu(window, cx);
        });
    }
    let _ = std::fs::remove_dir_all(dir);
}

// terminalConfiguration.ts `defaultTerminalFontSize`: Reset Font Zoom goes back to the platform's default size.
#[gpui::test]
fn the_terminal_font_zoom_reset_goes_to_the_platform_default_size(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    workbench.update(cx, |workbench, _| {
        // `pin_editor_font` gives the test settings a folder of its own to write to.
        workbench.pin_editor_font();
        workbench.update_setting("terminal.integrated.fontSize", serde_json::json!(20));
    });
    drop(workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.action.terminal.fontZoomReset", Vec::new(), window, cx)));
    cx.run_until_parked();
    let expected = if cfg!(target_os = "macos") { 12. } else { 14. };
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.setting("terminal.integrated.fontSize").as_f64()), Some(expected));
}

/// A workbench in an empty window and `$setEnvironmentVariableCollection` of `A=value` from one extension.
fn collections_window(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut gpui::VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx))
}

fn set_collection(workbench: &gpui::Entity<Workbench>, value: &str, cx: &mut gpui::VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| {
        let collection = serde_json::json!([["A", { "value": value, "type": 1, "variable": "A" }]]);
        let request = exthost::session::ForwardedRequest { req: 1, proxy: "MainThreadTerminalService", method: "$setEnvironmentVariableCollection".into(), args: vec![serde_json::json!("pub.ext"), serde_json::json!(true), collection, serde_json::Value::Null] };
        drop(workbench.handle_terminal_request(request, window, cx));
    });
    cx.run_until_parked();
}

/// environmentVariableService.ts `@throttle(1000) _persistCollectionsEventually`: the first change is written at once,
/// the changes within the next second once at its end, and a change still waiting at quit is written then.
#[gpui::test]
fn environment_collections_are_written_at_most_once_a_second(app_cx: &mut TestAppContext) {
    let (workbench, cx) = collections_window(app_cx);
    let storage = workbench.read_with(cx, |workbench, _| workbench.workspace_storage.clone());
    // The collections written since the last call, `None` when none was: each call clears the key, so a second write
    // of the same value is seen too (`Storage::set` skips a value already stored).
    let written = || {
        let mut storage = storage.lock().unwrap();
        let value = storage.get(crate::terminal::environment_collection::STORAGE_KEY).map(str::to_owned);
        storage.delete(crate::terminal::environment_collection::STORAGE_KEY);
        value
    };
    let has = |written: Option<String>, change: &str| written.is_some_and(|written| written.contains(change));
    set_collection(&workbench, "first", cx);
    assert!(has(written(), "first"), "the first change is written at once");
    cx.executor().advance_clock(std::time::Duration::from_millis(500));
    set_collection(&workbench, "second", cx);
    set_collection(&workbench, "third", cx);
    assert_eq!(written(), None, "the next changes wait for the second to end");
    cx.executor().advance_clock(std::time::Duration::from_millis(499));
    cx.run_until_parked();
    assert_eq!(written(), None);
    cx.executor().advance_clock(std::time::Duration::from_millis(1));
    cx.run_until_parked();
    assert!(has(written(), "third"), "one write at the end of the second, of the last change");
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    assert_eq!(written(), None, "the end of the second writes once");
    workbench.update(cx, |workbench, _| workbench.flush_environment_collections());
    assert_eq!(written(), None, "with no change waiting, a flush writes nothing");
    set_collection(&workbench, "fourth", cx);
    assert!(has(written(), "fourth"), "a second after the last write, a change is written at once");
    cx.executor().advance_clock(std::time::Duration::from_millis(300));
    set_collection(&workbench, "fifth", cx);
    assert_eq!(written(), None, "within a second of the last write");
    // Quit through the owning context. Its cleanup drops the visual context returned by collections_window.
    app_cx.quit();
    assert!(has(written(), "fifth"), "the waiting change is written at quit");
}

/// A window closed with a change still waiting for its write: the change is written as the workbench is released.
#[gpui::test]
fn a_waiting_environment_collection_is_written_when_the_window_closes(cx: &mut TestAppContext) {
    let (workbench, cx) = collections_window(cx);
    let storage = workbench.read_with(cx, |workbench, _| workbench.workspace_storage.clone());
    let stored = || storage.lock().unwrap().get(crate::terminal::environment_collection::STORAGE_KEY).map(str::to_owned).unwrap_or_default();
    set_collection(&workbench, "first", cx);
    set_collection(&workbench, "second", cx);
    assert!(stored().contains("first"), "the second change waits");
    let released = workbench.downgrade();
    drop(workbench);
    cx.update(|window, _| window.remove_window());
    cx.run_until_parked();
    assert!(released.upgrade().is_none(), "the workbench is released");
    assert!(stored().contains("second"), "the waiting change is written as the workbench is released");
}

/// A slow write holds the storage, not the handover: the main thread hands over the next value at once, and the write
/// stores the newest value handed over when it gets the storage.
#[test]
fn a_slow_environment_collection_write_does_not_hold_the_handover() {
    use std::sync::{Arc, Mutex};
    let storage = Arc::new(Mutex::new(storage::Storage::in_memory()));
    let to_write = Arc::new(Mutex::new(Some("first".to_owned())));
    // The storage busy, as with a slow commit, while a background write starts.
    let busy = storage.lock().unwrap();
    let write = std::thread::spawn({
        let (storage, to_write) = (storage.clone(), to_write.clone());
        move || crate::workbench::terminal_host::store_handed_collections(&storage, &to_write)
    });
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let handed = to_write.try_lock().expect("the handover is free while a write waits for the storage");
        assert_eq!(handed.as_deref(), Some("first"), "the write takes its value once it has the storage");
    }
    *to_write.lock().unwrap() = Some("second".to_owned());
    drop(busy);
    write.join().unwrap();
    assert_eq!(storage.lock().unwrap().get(crate::terminal::environment_collection::STORAGE_KEY), Some("second"), "the newest value handed over is stored");
    assert_eq!(*to_write.lock().unwrap(), None);
}
