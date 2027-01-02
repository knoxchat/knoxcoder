//! The native macOS menu bar: `MenuId.MenubarMainMenu` as menubarControl.ts (electron-browser) sends it, built
//! into the application menu as platform/menubar/electron-main/menubar.ts does, with its app and Window menus.

mod focus;
#[cfg(test)]
mod tests;

pub(super) use focus::{MenubarFocus, MenubarState, mnemonic, underlined_mnemonic};

use std::collections::BTreeMap;

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    Action, AnyWindowHandle, App, Bounds, Context, Div, InteractiveElement, IntoElement, KeyBinding, KeyBindingContextPredicate, Menu, MenuItem, MouseButton, OsAction, ParentElement, Pixels, Rgba, SharedString, Stateful, Styled, SystemMenuType, Window, WindowControlArea, actions, div, px,
};
use gpui::prelude::{FluentBuilder, StatefulInteractiveElement};
#[cfg(target_os = "macos")]
use objc2::{MainThreadMarker, sel};
#[cfg(target_os = "macos")]
use objc2_app_kit::{NSApplication, NSMenuItem};
#[cfg(target_os = "macos")]
use objc2_foundation::NSString;
use serde_json::{Value, json};

use super::{Workbench, output_view};
use super::auxiliary_windows::{AuxiliaryWindow, window_workbench};
use crate::keybindings::Chord;
use super::workspace_actions::recent_openable;
use crate::menus::{MenuAction, MenuId, TOGGLE_MENU_BAR, menu_actions, mnemonic_menu_label};
use crate::recently_opened;
use crate::update::State;

/// GTK 3 Adwaita's `menubar > menuitem`: a 16px minimum height and 4px of padding above and below.
const NATIVE_MENU_BAR_HEIGHT: f32 = 24.;
const APP_ICON_WIDTH: f32 = 35.;
/// The glass button's room after the menu bar: its 4px margin, 2×5px padding and 16px icon.
const GLASS_BUTTON_WIDTH: f32 = 30.;
/// The action bar of the glass button: it has no toolbar container (the button sits beside the menu bar), so the
/// button is its only item and Tab reaches it as a tab stop of its own.
pub(super) const GLASS_BUTTON_BAR: &str = "title-bar-glass";
const MENU_TITLE_FONT_SIZE: f32 = 13.;
const MENU_TITLE_PADDING: f32 = 8.;

fn menu_title_width(label: &str, window: &Window) -> Pixels {
    px(super::panel::text_width(label, MENU_TITLE_FONT_SIZE, window).ceil() + 2. * MENU_TITLE_PADDING)
}

/// activitybarPart.ts `fillContextMenuActions`' Menu and Hide Menu actions.
const TOGGLE_MENU_VISIBILITY: &str = "toggleMenuVisibility";
const HIDE_COMPACT_MENU: &str = "hideCompactMenu";

actions!(menubar, [Hide, HideOthers, ShowAll]);

/// A menu item that runs a command.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = menubar, no_json)]
pub struct RunMenuCommand {
    pub id: String,
}

/// An Open Recent entry of the menu bar, by its index in `Menubar::recent`.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = menubar, no_json)]
pub struct OpenRecentMenuEntry {
    pub index: usize,
}

/// A disabled item. AppKit enables an item only when GPUI has a listener for its action, and this one has none.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = menubar, no_json)]
pub struct DisabledMenuCommand {
    pub id: String,
}

/// The key context of the bindings that give menu items their key equivalents. No element sets it, so the keys
/// still go through the workbench's own resolver first.
const MENU_KEY_EQUIVALENT: &str = "menubar_key_equivalent";

/// What the menu bar shows: the top-level menus with mnemonics dropped, and each command's primary keybinding.
#[derive(Debug, PartialEq)]
pub struct Menubar {
    pub menus: Vec<(String, Vec<MenuAction>)>,
    pub keybindings: BTreeMap<String, Vec<Chord>>,
    /// `getOpenRecentActions`: the labels and entries of the recent folders and workspaces, then of the files.
    pub recent: Vec<(String, Value)>,
    pub recent_workspaces: usize,
    /// The Window menu's Always on Top check.
    pub always_on_top: bool,
    /// `getUpdateMenuItems`: the app menu's update item after About, its title, command and enablement.
    pub update_item: Option<(String, &'static str, bool)>,
}

/// menubarControl.ts `MAX_MENU_RECENT_ENTRIES` and `MAX_MENU_RECENT_LABEL_LENGTH`.
const MAX_MENU_RECENT_ENTRIES: usize = 10;
const MAX_MENU_RECENT_LABEL_LENGTH: usize = 120;
/// The command of the custom menu bar's Open Recent entry `<index>` of `MenubarFocus::recent`.
const OPEN_RECENT_ENTRY: &str = "openRecentMenuEntry/";

/// Runs the menu actions in the window `menu_window` picks.
pub fn install(cx: &mut App) {
    cx.on_action(move |action: &RunMenuCommand, cx| {
        // With the window active, GPUI calls this inside its `window.update`, where a nested update fails.
        let id = action.id.clone();
        cx.defer(move |cx| {
            // menubar.ts `runActionInRenderer`: the focused window runs it; with no window Quit quits, New Window
            // opens one and the others open an empty window first.
            match menu_window(cx) {
                Some(window) => update_menu_window(window, cx, |workbench, window, cx| workbench.run_menu_command(&id, window, cx)),
                None if id == "workbench.action.quit" => cx.quit(),
                None if id == "workbench.action.newWindow" => crate::open_window_or_log(crate::WindowRequest::default(), cx),
                None => {
                    let Ok(window) = crate::open_window(crate::WindowRequest::default(), cx) else { return };
                    let _ = window.update(cx, |workbench, window, cx| workbench.run_menu_command(&id, window, cx));
                }
            }
        });
    });
    cx.on_action(move |action: &OpenRecentMenuEntry, cx| {
        let index = action.index;
        cx.defer(move |cx| {
            let Some(window) = menu_window(cx) else { return };
            update_menu_window(window, cx, |workbench, window, cx| workbench.open_recent_menu_entry(index, window, cx));
        });
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    #[cfg(target_os = "macos")]
    cx.set_dock_menu(dock_menu());
}

/// menubar.ts `install`: the Dock menu's one item, New Window, opens an empty window.
#[cfg(target_os = "macos")]
pub(super) fn dock_menu() -> Vec<MenuItem> {
    vec![MenuItem::action(native_label(&main_label("miNewWindow", "New &&Window")), RunMenuCommand { id: "workbench.action.newWindow".into() })]
}

/// The window menu actions go to: the active workbench or editor window, else the frontmost workbench window, else
/// any (a platform without a window stack).
fn menu_window(cx: &App) -> Option<AnyWindowHandle> {
    let ours = |window: &AnyWindowHandle| window.downcast::<Workbench>().is_some() || window.downcast::<AuxiliaryWindow>().is_some();
    let frontmost = || cx.window_stack().unwrap_or_else(|| cx.windows()).into_iter().find(|window| window.downcast::<Workbench>().is_some());
    cx.active_window().filter(ours).or_else(frontmost)
}

/// Runs `run` on the workbench of `window` with that window.
fn update_menu_window(window: AnyWindowHandle, cx: &mut App, run: impl FnOnce(&mut Workbench, &mut Window, &mut Context<Workbench>)) {
    let _ = window.update(cx, |_, window, cx| {
        let Some(workbench) = window_workbench(window, cx) else { return };
        workbench.update(cx, |workbench, cx| run(workbench, window, cx));
    });
}

impl Workbench {
    /// `MenubarControl.getMenubarMenus` with the keybindings of `getMenubarKeybinding` and `getAdditionalKeybindings`.
    pub fn menubar(&self, window: &Window) -> Menubar {
        let context = self.key_context(window);
        let mut menus = Vec::new();
        for action in menu_actions(&self.menus, MenuId::MenubarMainMenu, &context) {
            if let MenuAction::Submenu { title, actions, .. } = action {
                menus.push((mnemonic_menu_label(&title), actions));
            }
        }
        let mut ids = vec!["workbench.action.quit".to_string()];
        for (_, actions) in &menus {
            collect_command_ids(actions, &mut ids);
        }
        let mut keybindings = BTreeMap::new();
        for id in ids {
            if let Some(item) = self.keybindings.resolver.lookup_primary_keybinding(&id, &context) {
                keybindings.insert(id, item.keybinding.clone());
            }
        }
        // Entries of other schemes (remote) are left out: the port opens `file` paths only.
        let menu_entries = |entries: &[Value]| -> Vec<(String, Value)> {
            let entries = entries.iter().filter(|entry| recently_opened::path(entry).is_some()).take(MAX_MENU_RECENT_ENTRIES);
            // menubarControl.ts escapes `&` (`unmnemonicLabel`) so Electron shows it; GPUI shows the label as is.
            entries.map(|entry| (truncate_middle(&recently_opened::label(entry), MAX_MENU_RECENT_LABEL_LENGTH), entry.clone())).collect()
        };
        let mut recent = menu_entries(&self.recently_opened.workspaces);
        let recent_workspaces = recent.len();
        recent.extend(menu_entries(&self.recently_opened.files));
        let always_on_top = context.get("isWindowAlwaysOnTop") == Some(&Value::Bool(true));
        let update_item = match self.update_state {
            State::Idle { .. } => Some((main_label("miCheckForUpdates", "Check for &&Updates..."), "update.checkForUpdate", true)),
            State::CheckingForUpdates { .. } => Some((main_label("miCheckingForUpdates", "Checking for Updates..."), "update.checking", false)),
            State::AvailableForDownload { .. } => Some((main_label("miDownloadUpdate", "D&&ownload Available Update"), "update.downloadNow", true)),
            State::Downloading { .. } => Some((main_label("miDownloadingUpdate", "Downloading Update..."), "update.downloading", false)),
            State::Ready { .. } => Some((main_label("miRestartToUpdate", "Restart to &&Update"), "update.restartToUpdate", true)),
            State::Uninitialized | State::Disabled(_) | State::Downloaded { .. } | State::Restarting { .. } => None,
        };
        Menubar { menus, keybindings, recent, recent_workspaces, always_on_top, update_item }
    }

    /// `updateMenubar`: `menuUpdater` updates the menu 200 ms later. Every render asks, so a frame does not build the
    /// menus again; the first menu, and the menu of a window come to the front, install at once.
    pub(super) fn schedule_menubar_update(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.installed_menubar.is_none() {
            return self.update_menubar(window, cx);
        }
        if self.menubar_update.is_some() {
            return;
        }
        self.menubar_update = Some(cx.spawn_in(window, async move |workbench, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                workbench.menubar_update = None;
                workbench.update_menubar(window, cx);
            });
        }));
    }

    /// Sets the application menu when what it shows changed, as `updateMenubar` does on menu changes.
    pub(super) fn update_menubar(&mut self, window: &Window, cx: &mut Context<Self>) {
        // The application menu is the focused window's (menubar.ts `onDidChangeWindowFocus`); a window in the
        // background installs its menu again once it comes to the front.
        if !window.is_window_active() && cx.windows().len() > 1 {
            self.installed_menubar = None;
            return;
        }
        let menubar = self.menubar(window);
        if self.installed_menubar.as_ref() == Some(&menubar) {
            return;
        }
        let (menus, key_equivalents) = native_menus(&menubar, cx);
        cx.clear_key_bindings();
        cx.bind_keys(key_equivalents);
        cx.set_menus(menus);
        // AppKit retitles the app menu's first "Preferences" item to "Settings…" on a later main-queue turn.
        #[cfg(target_os = "macos")]
        cx.spawn(async |_, _| fix_up_app_kit_menus()).detach();
        self.installed_menubar = Some(menubar);
    }

    fn open_recent_menu_entry(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, entry)) = self.installed_menubar.as_ref().and_then(|menubar| menubar.recent.get(index)).cloned() else { return };
        self.open_recent_entry(&entry, window, cx);
    }

    /// menubar.ts `createOpenRecentMenuItem`: an entry that fails to open leaves the list.
    fn open_recent_entry(&mut self, entry: &Value, window: &mut Window, cx: &mut Context<Self>) {
        if !self.open_window(vec![recent_openable(entry)], None, false, window, cx) {
            let uri = recently_opened::location(entry).to_string();
            recently_opened::remove(&mut self.shared_storage.lock().unwrap(), &[&uri]);
            self.recently_opened_changed(window, cx);
        }
    }

    /// The commands of the custom menu bar's Open Recent entries, one per entry the menu can list.
    pub(super) fn register_menubar_commands(&mut self) {
        for index in 0..2 * MAX_MENU_RECENT_ENTRIES {
            self.commands.register(format!("{OPEN_RECENT_ENTRY}{index}"), move |workbench, _, window, cx| {
                workbench.open_menubar_recent_entry(index, window, cx);
                crate::commands::Outcome::done()
            });
        }
        // layoutActions.ts registers `ToggleMenubarAction` on Windows and Linux only.
        if cfg!(not(target_os = "macos")) {
            self.commands.register(TOGGLE_MENU_BAR, |workbench, _, _, cx| {
                workbench.toggle_menu_bar();
                cx.notify();
                crate::commands::Outcome::done()
            });
        }
        // activitybarPart.ts `fillContextMenuActions`: Menu and Hide Menu.
        for (command, hide) in [(TOGGLE_MENU_VISIBILITY, false), (HIDE_COMPACT_MENU, true)] {
            self.commands.register(command, move |workbench, _, _, cx| {
                let compact = workbench.menubar_effective_visibility() == "compact";
                workbench.update_setting("window.menuBarVisibility", json!(if hide || compact { "toggle" } else { "compact" }));
                cx.notify();
                crate::commands::Outcome::done()
            });
        }
    }

    /// window.ts `getMenuBarVisibility`: `classic` on macOS and for `compact` with a native menu.
    pub(super) fn menubar_effective_visibility(&self) -> &'static str {
        let visibility = match menubar_visibility(&self.setting("window.menuBarVisibility")) {
            "visible" => "visible",
            "toggle" => "toggle",
            "hidden" => "hidden",
            "compact" => "compact",
            _ => "classic",
        };
        match cfg!(target_os = "macos") || (visibility == "compact" && self.has_native_menu()) {
            true => "classic",
            false => visibility,
        }
    }

    /// layout.ts `toggleMenuBar`: a shown menu bar goes compact, or `toggle` with a native menu; any other comes back.
    fn toggle_menu_bar(&mut self) {
        let next = match self.menubar_effective_visibility() {
            "visible" | "classic" if self.has_native_menu() => "toggle",
            "visible" | "classic" => "compact",
            _ => "classic",
        };
        self.update_setting("window.menuBarVisibility", json!(next));
    }

    /// activitybarPart.ts `fillContextMenuActions`: with the menu bar compact, hidden or toggled, Menu first (checked
    /// while compact), and before it Hide Menu on a right click of the compact menu.
    pub(super) fn activity_bar_menu_toggles(&self, on_compact_menu: bool) -> Vec<MenuAction> {
        let visibility = self.menubar_effective_visibility();
        let mut actions = Vec::new();
        if on_compact_menu && visibility == "compact" {
            let title = crate::nls::localize_key(Some("vs/workbench/browser/parts/activitybar/activitybarPart#hideMenu"), "Hide Menu").into_owned();
            actions.extend([MenuAction::Command { id: HIDE_COMPACT_MENU.into(), title, enabled: true, checked: false, alt: None }, MenuAction::Separator]);
        }
        if matches!(visibility, "compact" | "hidden" | "toggle") {
            let title = crate::nls::localize_key(Some("vs/workbench/browser/parts/activitybar/activitybarPart#menu"), "Menu").into_owned();
            actions.extend([MenuAction::Command { id: TOGGLE_MENU_VISIBILITY.into(), title, enabled: true, checked: visibility == "compact", alt: None }, MenuAction::Separator]);
        }
        actions
    }

    /// activitybarPart.ts `installMenubar`: the compact menu at the top of the activity bar, a button the width of the
    /// bar (activitybarpart.css `.menubar.compact .toolbar-toggle-more`) that opens the menus beside it.
    pub(super) fn activity_bar_compact_menu(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        if !self.compact_menu_in_activity_bar(window) {
            return None;
        }
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let anchor = bounds.clone();
        let open = move |workbench: &mut Self, window: &mut Window, cx: &mut Context<Self>| workbench.show_custom_menu(None, anchor.get(), true, window, cx);
        let foreground = self.color("activityBar.inactiveForeground");
        let label = crate::nls::localize_key(Some("vs/base/browser/ui/menu/menubar#mAppMenu"), "Application Menu").into_owned();
        let button = div()
            .id("activitybar-menubar")
            .debug_selector(|| "activitybar-menubar".into())
            .group(super::ACTIVITY_ITEM_GROUP)
            .role(gpui::Role::Button)
            .aria_label(label)
            .w_full()
            .flex()
            .justify_center()
            .cursor_pointer()
            .child(output_view::bounds_tracker(bounds))
            .child(self.inactive_view_icon("menu", foreground))
            .on_mouse_down(MouseButton::Left, {
                let open = open.clone();
                cx.listener(move |workbench, _, window, cx| {
                    cx.stop_propagation();
                    open(workbench, window, cx)
                })
            })
            // menubar.ts `createOverflowMenu`: a tab stop that Enter and Space open.
            .on_click({
                let open = open.clone();
                cx.listener(move |workbench, event: &gpui::ClickEvent, window, cx| {
                    if event.is_keyboard() {
                        open(workbench, window, cx)
                    }
                })
            })
            .on_a11y_action(gpui::accesskit::Action::Click, {
                let workbench = cx.entity().downgrade();
                move |_, window, cx| {
                    let _ = workbench.update(cx, |workbench, cx| open(workbench, window, cx));
                }
            })
            .on_mouse_down(MouseButton::Right, cx.listener(|workbench, event: &gpui::MouseDownEvent, window, cx| {
                cx.stop_propagation();
                workbench.show_activity_bar_context_menu_on(true, event.position, window, cx)
            }));
        let item = self.action_bar_item("activity-menubar", "menu", button, cx);
        Some(self.action_bar("activity-menubar", true, div().w_full().child(item), cx))
    }

    /// `runActionInRenderer` of a menu click: the command gets `{ from: 'menu' }` (window.ts `vscode:runAction`).
    fn run_menu_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel_keybinding_repeat();
        let outcome = self.execute_command(id, vec![json!({ "from": "menu" })], window, cx);
        super::keyboard::report_failure(outcome, cx);
    }

    pub(super) fn title_bar_left_min_width(&self, window: &Window) -> Pixels {
        let icon = if crate::full_screen::is_full_screen(window) { px(0.) } else { px(APP_ICON_WIDTH) };
        let menu = match menubar_visibility(&self.setting("window.menuBarVisibility")) {
            "hidden" => px(0.),
            "toggle" if self.menubar_focus.state < MenubarState::Focused => px(0.),
            "compact" if self.compact_menu_in_activity_bar(window) => px(0.),
            "compact" => px(APP_ICON_WIDTH),
            _ => px(16. + 2. * MENU_TITLE_PADDING),
        };
        // The glass button (`glass_button`) follows the menu bar under the custom title bar: its room is part of the
        // floor too, or the left area's minimum would leave the button no room beside the folded menu.
        let glass_button = if self.shows_glass_button() { px(GLASS_BUTTON_WIDTH) } else { px(0.) };
        icon + menu + glass_button
    }

    /// titlebarPart.ts `.titlebar-left` of a custom title bar on Windows and Linux: the app icon, 35px wide with the
    /// product icon at 16px (titlebarpart.css `.window-appicon`, none in full screen), then the main window's menu bar.
    /// The icon drags the window, or with `window.doubleClickIconToClose` closes it on a double click instead.
    pub(super) fn title_bar_left(&self, auxiliary: bool, foreground: Rgba, context: Option<&crate::contextkey::KeyContext>, width: Option<Pixels>, window: &Window, cx: &mut Context<Self>) -> Div {
        let close_on_double_click = self.setting("window.doubleClickIconToClose") == true;
        let icon = div()
            .id("window-appicon")
            .debug_selector(|| "window-appicon".into())
            .w(px(APP_ICON_WIDTH))
            .when(width.is_some(), |icon| icon.flex_shrink_0())
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .child(gpui::img(self.app_logo.clone()).size(px(16.)))
            .when(close_on_double_click, |icon| {
                icon.occlude().on_mouse_down(MouseButton::Left, cx.listener(|workbench, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        drop(workbench.execute_command("workbench.action.closeWindow", Vec::new(), window, cx));
                    }
                }))
            });
        // titlebarPart.ts: the app icon only under the custom title bar, the menu bar only without the native menu.
        let native_title_bar = cfg!(target_os = "linux") && self.native_title_bar;
        let show_icon = !crate::full_screen::is_full_screen(window) && !native_title_bar;
        // The glass button (`glass_button`) follows the menu bar and takes its own width off the room the titles fold
        // into, so a folded title never runs under it.
        let glass_button = !auxiliary && self.shows_glass_button();
        let menu_width = width.map(|width| {
            let width = if show_icon { width - px(APP_ICON_WIDTH) } else { width };
            if glass_button { width - px(GLASS_BUTTON_WIDTH) } else { width }
        });
        div()
            .flex()
            .when(show_icon, |left| left.child(icon))
            .children((!auxiliary && !self.has_native_menu()).then(|| self.custom_menubar(foreground, context, menu_width, window, cx)).flatten())
            .when(glass_button, |left| left.child(self.glass_button(foreground, cx)))
    }

    /// Only a glass theme gets the button: under any other theme the title bar stays VS Code's.
    fn shows_glass_button(&self) -> bool {
        self.theme.glass() && !(cfg!(target_os = "linux") && self.native_title_bar) && !self.has_native_menu()
    }

    /// The title bar's Liquid Glass button: the `settings` sliders icon after the menu bar, opening `show_glass_menu`
    /// at its bounds. It is a title bar action like the layout and manage buttons: an action bar item of its own
    /// (`GLASS_BUTTON_BAR`), so Tab focuses it, Enter and Space press it, and the `glass.showMenu` command opens the
    /// same menu from the keyboard.
    fn glass_button(&self, foreground: Rgba, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = crate::nls::localize_key(None, "Glass Transparency and Blur").into_owned();
        let button = div()
            .id("glass-settings")
            .debug_selector(|| "glass-settings".into())
            .ml(px(4.))
            .px(px(5.))
            .h(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .occlude()
            .cursor_pointer()
            .hover(|button| button.bg(self.color("toolbar.hoverBackground")))
            .child(output_view::bounds_tracker(self.glass_button_bounds.clone()))
            .child(self.icon("settings", 16., 16., foreground))
            .aria_label(label)
            .on_mouse_down(MouseButton::Left, cx.listener(|workbench, _, window, cx| {
                cx.stop_propagation();
                workbench.show_glass_menu(workbench.glass_button_bounds.get(), window, cx);
            }))
            .on_click(cx.listener(|workbench, event: &gpui::ClickEvent, window, cx| {
                if event.is_keyboard() {
                    workbench.show_glass_menu(workbench.glass_button_bounds.get(), window, cx);
                }
            }));
        self.action_bar_item(GLASS_BUTTON_BAR, super::themes::GLASS_SHOW_MENU, button, cx)
    }

    /// The menu bar Electron puts under the desktop's title bar on Linux (window.ts `hasNativeMenu`, GTK's menu bar):
    /// the port's menu bar in a row of its own, as gpui_platform_linux draws no menu bar.
    pub(super) fn native_menu_bar(&self, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        if !self.has_native_menu() || crate::full_screen::is_full_screen(window) {
            return None;
        }
        let foreground = self.color("menu.foreground");
        let menubar = self.custom_menubar(foreground, None, None, window, cx)?;
        Some(div().debug_selector(|| "native-menubar".into()).w_full().h(px(NATIVE_MENU_BAR_HEIGHT)).flex_none().bg(self.color("menu.background")).child(menubar.h_full()))
    }

    /// menubarControl.ts `CustomMenubarControl`, the menu bar titlebarPart.ts puts after the app icon on Windows:
    /// a title per top-level menu, or one `menu` button under `compact`.
    pub(super) fn custom_menubar(&self, foreground: Rgba, context: Option<&crate::contextkey::KeyContext>, width: Option<Pixels>, window: &Window, cx: &mut Context<Self>) -> Option<Div> {
        let visibility = self.menubar_effective_visibility();
        // menubar.ts `HIDDEN`: `toggle` shows the bar only while Alt has focused it or a menu is open.
        let shown = match visibility {
            "hidden" => false,
            "toggle" => self.menubar_focus.state >= MenubarState::Focused,
            _ => true,
        };
        // titlebarPart.ts `updateMenubarInstallation`: the title bar leaves a compact menu to the activity bar.
        if self.compact_menu_in_activity_bar(window) {
            self.set_menubar_overflow(None, window, cx);
            return None;
        }
        let selection = self.color("menubar.selectionBackground");
        let selection_foreground = self.theme.color("menubar.selectionForeground");
        let focus_border = self.color("focusBorder");
        let button = |id: SharedString, bounds: Rc<Cell<Bounds<Pixels>>>| {
            div()
                .debug_selector({
                    let id = id.to_string();
                    move || id
                })
                .id(id)
                .h_full()
                .flex()
                .items_center()
                .occlude()
                .child(output_view::bounds_tracker(bounds))
        };
        let menubar = div().h_full().flex().text_size(px(MENU_TITLE_FONT_SIZE)).text_color(foreground);
        if visibility == "compact" {
            self.set_menubar_overflow(None, window, cx);
            let bounds = Rc::new(Cell::new(Bounds::default()));
            let menu = button("menubar-compact".into(), bounds.clone())
                .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _, window, cx| {
                    // A frameless Linux bar moves the window from a press under it (title_bar_style.rs `drag_region`).
                    cx.stop_propagation();
                    workbench.show_custom_menu(None, bounds.get(), false, window, cx)
                }))
                .w(px(APP_ICON_WIDTH))
                .justify_center()
                .hover(|menu| menu.bg(selection))
                .child(self.icon("menu", 16., 16., foreground));
            return Some(menubar.child(menu));
        }
        let focused_bar = self.menubar_focus.state == MenubarState::Focused;
        // A separate native menu row has no title bar context to reuse.
        let own_context;
        let context = match context {
            Some(context) => context,
            None => {
                own_context = self.key_context(window);
                &own_context
            }
        };
        let mut titles: Vec<_> = menu_actions(&self.menus, MenuId::MenubarMainMenu, context).into_iter().filter_map(|action| match action {
            MenuAction::Submenu { title, .. } => Some(title),
            _ => None,
        }).collect();
        // menubar.ts `updateOverflowAction`: save room for the overflow button only after the full row fails to fit.
        // Reserve space for both forms of a localized title so showing its mnemonic cannot shift the overflow.
        let mut overflow_start = None;
        if let Some(width) = width {
            let widths: Vec<_> = titles.iter().map(|title| {
                let label = mnemonic_menu_label(title);
                let mnemonic_label = focus::mnemonic_title(title).0;
                let width = menu_title_width(&label, window);
                if label == mnemonic_label { width } else { width.max(menu_title_width(&mnemonic_label, window)) }
            }).collect();
            let mut used = widths.iter().copied().fold(px(0.), |sum, width| sum + width);
            if used > width {
                let overflow_width = px(16. + 2. * MENU_TITLE_PADDING);
                for title_width in widths.into_iter().rev() {
                    titles.pop();
                    used -= title_width;
                    if used + overflow_width <= width {
                        break;
                    }
                }
                overflow_start = Some(titles.len());
                titles.push(Default::default());
            }
        }
        if !shown {
            self.set_menubar_overflow(overflow_start, window, cx);
            return None;
        }
        self.set_menubar_overflow(overflow_start, window, cx);
        if let Some(index) = self.menubar_focus.pending_mnemonic {
            // Defer from this draw so the buttons' bounds trackers run before either menu level opens.
            let workbench = cx.weak_entity();
            window.defer(cx, move |window, cx| {
                if let Some(workbench) = workbench.upgrade() {
                    workbench.update(cx, |workbench, cx| workbench.resume_menubar_mnemonic(index, window, cx));
                }
            });
        }
        let buttons = titles.into_iter().enumerate().map(|(index, title)| {
            let overflow = overflow_start == Some(index);
            let group: SharedString = if overflow { "menubar-overflow".into() } else { format!("menubar-{index}").into() };
            let highlighted = self.menubar_focus.highlighted(index);
            let label = if overflow {
                let icon_color = if highlighted { selection_foreground.unwrap_or(foreground) } else { foreground };
                self.icon("menubar-more", 16., 16., icon_color).into_any_element()
            } else if self.menubar_focus.show_mnemonics {
                underlined_mnemonic(&title).into_any_element()
            } else {
                mnemonic_menu_label(&title).into_any_element()
            };
            // menubarControl.css: `.open` and `:focus` titles take the selection colors, `:focus` with the focus
            // border; the pointer's hover only while the focus is not in the bar.
            let label = div()
                .px(px(MENU_TITLE_PADDING))
                .rounded(px(5.))
                .line_height(px(22.))
                .when(!focused_bar, |label| label.group_hover(group.clone(), move |label| label.bg(selection)))
                .when(highlighted, |label| label.bg(selection).when_some(selection_foreground, |label, color| label.text_color(color)))
                .when(highlighted && focused_bar, |label| label.relative().child(div().absolute().inset_0().rounded(px(5.)).border_1().border_color(focus_border)))
                .child(label);
            button(group.clone(), self.menubar_focus.title_bounds(index))
                .when(width.is_some(), |button| button.flex_shrink_0())
                .when(overflow, |button| button.aria_label(crate::nls::localize_key(Some("vs/base/browser/ui/menu/menubar#mMore"), "More").into_owned()))
                .group(group)
                .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _, window, cx| {
                    cx.stop_propagation();
                    workbench.menubar_title_mouse_down(index, window, cx)
                }))
                .on_hover(cx.listener(move |workbench, hovered: &bool, window, cx| {
                    if *hovered {
                        workbench.menubar_title_hover(index, window, cx);
                    }
                }))
                .child(label)
        });
        Some(menubar.children(buttons).when_some(self.menubar_focus.handle().filter(|_| focused_bar), |menubar, handle| menubar.track_focus(handle)))
    }

    /// Opens the menu bar's menu `index` below `anchor`, or under `compact` (`None`) a menu of the menus. `beside`:
    /// the activity bar's compact menu opens beside its button (menubar.ts `compactMode` with a horizontal direction).
    pub(super) fn show_custom_menu(&mut self, index: Option<usize>, anchor: Bounds<Pixels>, beside: bool, window: &mut Window, cx: &mut Context<Self>) {
        let menubar = self.menubar(window);
        let actions = match index {
            Some(index) => custom_menu_actions(&menubar, &menubar.menus[index].1),
            None => menubar.menus.iter().map(|(title, actions)| MenuAction::Submenu { title: title.clone(), actions: custom_menu_actions(&menubar, actions), checked: false }).collect(),
        };
        self.menubar_focus.recent = menubar.recent.iter().map(|(_, entry)| entry.clone()).collect();
        let context = self.key_context(window);
        match beside {
            true => self.show_context_menu_beside(actions, &context, anchor, window, cx),
            false => self.show_context_menu_actions(actions, &context, anchor, Vec::new(), window, cx),
        }
    }

    /// window.ts `getMenuBarVisibility` is `compact`.
    fn menubar_is_compact(&self) -> bool {
        self.menubar_effective_visibility() == "compact"
    }

    /// layoutService.ts `isCompactMenuInTitlebar`: a compact menu stays in the title bar only while the activity bar
    /// is at the top, at the bottom or hidden, and the custom title bar shows.
    pub(super) fn compact_menu_in_title_bar(&self, window: &Window) -> bool {
        self.menubar_is_compact() && matches!(self.setting("workbench.activityBar.location").as_str(), Some("top" | "bottom" | "hidden")) && self.shows_custom_title_bar(window)
    }

    /// activitybarPart.ts `shouldInstallMenubar`: the activity bar owns the compact menu unless the title bar does.
    pub(super) fn compact_menu_in_activity_bar(&self, window: &Window) -> bool {
        self.menubar_is_compact() && !self.compact_menu_in_title_bar(window)
    }

    /// The window controls titlebarPart.ts leaves room for on Windows, as Electron's title bar overlay draws them
    /// (titlebarpart.css `.window-icon`): minimize, maximize or restore and close, 46px each. Windows runs them
    /// from their hit test areas; a frameless Linux window from their clicks (electron-browser titlebarPart.ts
    /// `minimizeWindow`, `maximizeWindow` or `unmaximizeWindow`, `closeWindow`, which asks the lifecycle first).
    pub(super) fn window_controls(&self, foreground: Rgba, background: Option<Rgba>, window: &Window, cx: &mut Context<Self>) -> Div {
        let linux = cfg!(target_os = "linux");
        // titlebarpart.css `.window-icon:hover`: dark on a `.light` bar. On Linux titlebarPart.ts `updateStyles` sets
        // `.light` when the bar's background `isLighter` (YIQ brightness of 128 or more); Windows keeps the theme's kind.
        let light = match linux {
            true => background.is_some_and(crate::theme::is_lighter),
            false => self.theme.kind.is_light(),
        };
        let hover = if light { gpui::rgba(0x0000001a) } else { gpui::rgba(0xffffff1a) };
        let control = |id: &'static str, icon: &str, area: WindowControlArea, hover: Rgba| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .h_full()
                .w(px(46.))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .window_control_area(area)
                .hover(move |control| control.bg(hover))
                .child(self.styled_icon(icon, 16., 16., |svg| {
                    svg.text_color(foreground).when(linux && id == "window-close", |svg| svg.group_hover(id, |svg| svg.text_color(gpui::white())))
                }))
        };
        let maximize = if window.is_maximized() { "chrome-restore" } else { "chrome-maximize" };
        div()
            .h_full()
            .flex()
            .child(control("window-minimize", "chrome-minimize", WindowControlArea::Min, hover).when(linux, |control| control.on_click(|_, window, _| window.minimize_window())))
            .child(control("window-maximize", maximize, WindowControlArea::Max, hover).when(linux, |control| control.on_click(|_, window, _| window.zoom_window())))
            .child(control("window-close", "chrome-close", WindowControlArea::Close, gpui::rgba(0xe81123e6)).when(linux, |control| {
                control.group("window-close").on_click(cx.listener(|workbench, _, window, cx| drop(workbench.execute_command("workbench.action.closeWindow", Vec::new(), window, cx))))
            }))
    }
}

/// window.ts `getMenuBarVisibility` under the custom title bar: `default` and unknown values are `classic`.
pub fn menubar_visibility(setting: &Value) -> &str {
    match setting.as_str() {
        Some(visibility @ ("classic" | "visible" | "toggle" | "hidden" | "compact")) => visibility,
        _ => "classic",
    }
}

/// menubarControl.ts `insertActionsBefore` off macOS: the recent entries come before Open Recent's "More...", the
/// update item and a separator before About.
pub fn custom_menu_actions(menubar: &Menubar, actions: &[MenuAction]) -> Vec<MenuAction> {
    let mut items = Vec::new();
    for action in actions {
        match action {
            MenuAction::Command { id, .. } if id == "workbench.action.openRecent" => {
                for (index, (label, _)) in menubar.recent.iter().enumerate() {
                    if index == menubar.recent_workspaces && index > 0 {
                        items.push(MenuAction::Separator);
                    }
                    items.push(MenuAction::Command { id: format!("{OPEN_RECENT_ENTRY}{index}"), title: label.clone(), enabled: true, checked: false, alt: None });
                }
                if !menubar.recent.is_empty() {
                    items.push(MenuAction::Separator);
                }
            }
            MenuAction::Command { id, .. } if id == "workbench.action.showAboutDialog" => {
                if let Some((title, id, enabled)) = &menubar.update_item {
                    items.push(MenuAction::Command { id: id.to_string(), title: mnemonic_menu_label(title), enabled: *enabled, checked: false, alt: None });
                    items.push(MenuAction::Separator);
                }
            }
            MenuAction::Submenu { title, actions, checked } => {
                items.push(MenuAction::Submenu { title: title.clone(), actions: custom_menu_actions(menubar, actions), checked: *checked });
                continue;
            }
            _ => {}
        }
        items.push(action.clone());
    }
    items
}

fn collect_command_ids(actions: &[MenuAction], ids: &mut Vec<String>) {
    for action in actions {
        match action {
            MenuAction::Command { id, .. } => ids.push(id.clone()),
            MenuAction::Submenu { actions, .. } => collect_command_ids(actions, ids),
            MenuAction::Separator => {}
        }
    }
}

/// `Menubar.install`: the app menu, the workbench's menus, then the Window menu before Help.
fn native_menus(menubar: &Menubar, cx: &App) -> (Vec<Menu>, Vec<KeyBinding>) {
    let mut key_equivalents = vec![
        KeyBinding::new("cmd-h", Hide, Some(MENU_KEY_EQUIVALENT)),
        KeyBinding::new("alt-cmd-h", HideOthers, Some(MENU_KEY_EQUIVALENT)),
    ];
    let name = crate::product::name_long();
    let mut app_items = vec![native_command("workbench.action.showAboutDialog", &main_label("mAbout", "About {0}").replace("{0}", name), true, false, menubar, &mut key_equivalents, cx)];
    if let Some((title, id, enabled)) = &menubar.update_item {
        app_items.push(native_command(id, title, *enabled, false, menubar, &mut key_equivalents, cx));
    }
    if let Some((_, preferences)) = menubar.menus.iter().find(|(title, _)| title == "Preferences") {
        app_items.push(MenuItem::separator());
        app_items.push(MenuItem::submenu(Menu::new(native_label(&main_label("miPreferences", "&&Preferences"))).items(native_items(preferences, menubar, &mut key_equivalents, cx))));
        app_items.push(MenuItem::separator());
    }
    app_items.extend([
        MenuItem::os_submenu(main_label("mServices", "Services"), SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action(main_label("mHide", "Hide {0}").replace("{0}", name), Hide),
        MenuItem::action(main_label("mHideOthers", "Hide Others"), HideOthers),
        MenuItem::action(main_label("mShowAll", "Show All"), ShowAll),
        MenuItem::separator(),
        native_command("workbench.action.quit", &main_label("miQuit", "Quit {0}").replace("{0}", name), true, false, menubar, &mut key_equivalents, cx),
    ]);
    let mut menus = vec![Menu::new(name).items(app_items)];
    // menubar.ts `setMacWindowMenu`: fix_up_app_kit_menus makes it the windows menu and adds the AppKit role items.
    let window_menu = |key_equivalents: &mut Vec<KeyBinding>| {
        Menu::new(main_label("mWindow", "Window")).items([
            native_command("workbench.action.toggleWindowAlwaysOnTop", &main_label("mAlwaysOnTop", "Always on Top"), true, menubar.always_on_top, menubar, key_equivalents, cx),
            MenuItem::separator(),
            native_command("workbench.action.switchWindow", &main_label("miSwitchWindow", "Switch &&Window..."), true, false, menubar, key_equivalents, cx),
        ])
    };
    for (title, actions) in &menubar.menus {
        match title.as_str() {
            "Preferences" => continue,
            "Help" => menus.push(window_menu(&mut key_equivalents)),
            _ => {}
        }
        menus.push(Menu::new(top_level_label(title)).items(native_items(actions, menubar, &mut key_equivalents, cx)));
    }
    if !menubar.menus.iter().any(|(title, _)| title == "Help") {
        menus.push(window_menu(&mut key_equivalents));
    }
    (menus, key_equivalents)
}

fn native_items(actions: &[MenuAction], menubar: &Menubar, key_equivalents: &mut Vec<KeyBinding>, cx: &App) -> Vec<MenuItem> {
    let mut items = Vec::new();
    for action in actions {
        // menubarControl.ts `insertActionsBefore`: the recent entries come before Open Recent's "More...".
        if matches!(action, MenuAction::Command { id, .. } if id == "workbench.action.openRecent") {
            for (index, (label, _)) in menubar.recent.iter().enumerate() {
                if index == menubar.recent_workspaces && index > 0 {
                    items.push(MenuItem::separator());
                }
                items.push(MenuItem::action(label.clone(), OpenRecentMenuEntry { index }));
            }
            if !menubar.recent.is_empty() {
                items.push(MenuItem::separator());
            }
        }
        items.push(match action {
            MenuAction::Command { id, title, enabled, checked, .. } => native_command(id, title, *enabled, *checked, menubar, key_equivalents, cx),
            MenuAction::Submenu { title, actions, .. } => MenuItem::submenu(Menu::new(native_label(title)).items(native_items(actions, menubar, key_equivalents, cx))),
            MenuAction::Separator => MenuItem::separator(),
        });
    }
    items
}

/// menubar.ts `createMenuItem` with `withKeybinding`: a keybinding of one chord is the item's key equivalent; one
/// AppKit cannot show, such as a chord sequence, is appended to the label in brackets.
fn native_command(id: &str, title: &str, enabled: bool, checked: bool, menubar: &Menubar, key_equivalents: &mut Vec<KeyBinding>, cx: &App) -> MenuItem {
    let mut label = native_label(title);
    let chords = menubar.keybindings.get(id);
    let key_equivalent = match chords.map(Vec::as_slice) {
        Some([chord]) => chord.menu_keystroke(),
        _ => None,
    };
    if let (None, Some(chords)) = (&key_equivalent, chords) {
        let labels: Vec<String> = chords.iter().map(Chord::label).collect();
        label = format!("{label} [{}]", labels.join(" "));
    }
    // menubar.ts gives the clipboard items their roles, so they also reach native text fields.
    let os_action = match id {
        "editor.action.clipboardCutAction" => Some(OsAction::Cut),
        "editor.action.clipboardCopyAction" => Some(OsAction::Copy),
        "editor.action.clipboardPasteAction" => Some(OsAction::Paste),
        _ => None,
    };
    let item = match enabled {
        true => action_item(label, RunMenuCommand { id: id.to_string() }, os_action, key_equivalent, key_equivalents, cx),
        false => action_item(label, DisabledMenuCommand { id: id.to_string() }, os_action, key_equivalent, key_equivalents, cx),
    };
    item.checked(checked)
}

/// strings.ts `truncateMiddle` with its one-character ellipsis.
fn truncate_middle(value: &str, max_length: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= max_length {
        return value.to_string();
    }
    let prefix: String = chars[..max_length.div_ceil(2) - 1].iter().collect();
    let suffix: String = chars[chars.len() - max_length / 2..].iter().collect();
    format!("{prefix}…{suffix}")
}

/// The label Electron's Cocoa menu shows: mnemonics dropped and "..." drawn as "…".
fn native_label(title: &str) -> String {
    mnemonic_menu_label(title).replace("...", "…")
}

/// The label electron-main/menubar.ts gives a top-level menu, by the menu's English title.
fn top_level_label(title: &str) -> String {
    let key = match title {
        "File" => "mFile",
        "Edit" => "mEdit",
        "Selection" => "mSelection",
        "View" => "mView",
        "Go" => "mGoto",
        "Run" => "mRun",
        "Terminal" => "mTerminal",
        "Help" => "mHelp",
        _ => return title.to_string(),
    };
    native_label(&main_label(key, &format!("&&{title}")))
}

/// A label of electron-main/menubar.ts's own `localize` call `key`.
fn main_label(key: &str, english: &str) -> String {
    crate::nls::localize_key(Some(&format!("vs/platform/menubar/electron-main/menubar#{key}")), english).into_owned()
}

fn action_item<A: Action + Clone>(label: String, action: A, os_action: Option<OsAction>, key_equivalent: Option<String>, key_equivalents: &mut Vec<KeyBinding>, cx: &App) -> MenuItem {
    if let Some(keystroke) = key_equivalent {
        let context = KeyBindingContextPredicate::parse(MENU_KEY_EQUIVALENT).unwrap();
        key_equivalents.push(KeyBinding::load(&keystroke, Box::new(action.clone()), Some(context.into()), false, None, cx).unwrap());
    }
    match os_action {
        Some(os_action) => MenuItem::os_action(label, action, os_action),
        None => MenuItem::action(label, action),
    }
}

/// What GPUI's menus cannot express, set on the AppKit menus gpui_platform_macos `create_menu_bar` built.
#[cfg(target_os = "macos")]
fn fix_up_app_kit_menus() {
    // Test threads have no AppKit menus.
    let Some(mtm) = MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    let preferences = app.mainMenu().and_then(|menu| menu.itemAtIndex(0)).and_then(|item| item.submenu()).and_then(|menu| menu.itemAtIndex(0));
    if let Some(item) = preferences
        && item.submenu().is_some()
    {
        item.setTitle(&NSString::from_str(&native_label(&main_label("miPreferences", "&&Preferences"))));
    }
    // Electron's `role: 'window'`; gpui_platform_macos makes only a menu titled "Window" the windows menu.
    let title = NSString::from_str(&main_label("mWindow", "Window"));
    let Some(window_menu) = app.mainMenu().and_then(|menu| menu.itemWithTitle(&title)).and_then(|item| item.submenu()) else { return };
    if app.windowsMenu().as_ref() != Some(&window_menu) {
        app.setWindowsMenu(Some(&window_menu));
        // Set once the menu is in the menu bar, AppKit lists only the windows ordered in after it.
        for window in app.windows() {
            if window.isVisible() && !window.isExcludedFromWindowsMenu() {
                app.addWindowsItem_title_filename(&window, &window.title(), false);
            }
        }
    }
    // menubar.ts `setMacWindowMenu` roles. AppKit adds its Move & Resize and tiling items after `performZoom:`.
    // SAFETY: each `action` is a selector NSWindow or NSApplication answers; `mtm` proves the main thread.
    let item = |title: &str, action, key: &str| unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), &NSString::from_str(title), Some(action), &NSString::from_str(key))
    };
    window_menu.insertItem_atIndex(&item(&main_label("mMinimize", "Minimize"), sel!(performMiniaturize:), "m"), 0);
    window_menu.insertItem_atIndex(&item(&main_label("mZoom", "Zoom"), sel!(performZoom:), ""), 1);
    window_menu.addItem(&NSMenuItem::separatorItem(mtm));
    window_menu.addItem(&item(&main_label("mBringToFront", "Bring All to Front"), sel!(arrangeInFront:), ""));
}
