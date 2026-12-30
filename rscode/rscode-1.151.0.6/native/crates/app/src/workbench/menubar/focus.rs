//! menubar.ts `MenuBar`'s focus states of the custom menu bar (Windows and Linux): Alt focuses the titles and shows
//! their mnemonics, the mnemonics and the arrow keys open and switch the menus, and the pointer moves between open
//! menus.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui::{Bounds, Context, FocusHandle, HighlightStyle, Keystroke, Modifiers, Pixels, Point, StyledText, Subscription, UnderlineStyle, Window, px};
use serde_json::Value;

use super::{custom_menu_actions, menubar_visibility};
use crate::keybindings::{OS, Os};
use crate::menus::{MenuAction, MenuId, menu_actions};
use crate::workbench::Workbench;

/// menubar.ts `MenubarState`, in its order: a state at least `Focused` has the focus, `Open` a menu.
#[derive(Clone, Copy, Debug, Default, PartialEq, PartialOrd)]
pub enum MenubarState {
    Hidden,
    #[default]
    Visible,
    Focused,
    Open,
}

#[derive(Default)]
pub struct MenubarFocus {
    pub state: MenubarState,
    /// `focusedMenu.index`: the title with the focus, or whose menu is open.
    pub focused: Option<usize>,
    /// Original title index to open once the toggle bar has measured its buttons.
    pub(super) pending_mnemonic: Option<usize>,
    mnemonics_in_use: bool,
    /// `updateMnemonicVisibility`: the titles underline their mnemonics.
    pub show_mnemonics: bool,
    awaiting_alt_release: bool,
    /// The focused `.menubar-menu-button` while the bar has the focus.
    handle: Option<FocusHandle>,
    focus_to_return: Option<FocusHandle>,
    _blur: Option<Subscription>,
    /// Where each title was drawn, for the menu below it and the pointer over it while a menu is open.
    title_bounds: RefCell<Vec<Rc<Cell<Bounds<Pixels>>>>>,
    /// The first folded title's index, which is also the index of the overflow button.
    overflow_start: Cell<Option<usize>>,
    /// The Open Recent entries of the menu last opened, which its `openRecentMenuEntry/<index>` items open.
    pub recent: Vec<Value>,
}

impl MenubarFocus {
    pub fn title_bounds(&self, index: usize) -> Rc<Cell<Bounds<Pixels>>> {
        let mut bounds = self.title_bounds.borrow_mut();
        while bounds.len() <= index {
            bounds.push(Rc::default());
        }
        bounds[index].clone()
    }

    pub fn handle(&self) -> Option<&FocusHandle> {
        self.handle.as_ref()
    }

    fn title_at(&self, position: Point<Pixels>) -> Option<usize> {
        let bounds = self.title_bounds.borrow();
        let count = self.overflow_start.get().map_or(bounds.len(), |start| start + 1);
        bounds.iter().take(count).position(|bounds| bounds.get().contains(&position))
    }

    fn visible_index(&self, index: usize) -> usize {
        self.overflow_start.get().map_or(index, |start| index.min(start))
    }

    /// The title `.menubar-menu-button.open` or `:focus` highlights.
    pub fn highlighted(&self, index: usize) -> bool {
        self.state >= MenubarState::Focused && self.focused.map(|focused| self.visible_index(focused)) == Some(index)
    }
}

/// The title as menubar.ts `updateLabels` shows it, from its `&&` mnemonic form: the text, and the byte range of the
/// mnemonic character it underlines. A lone `&` is a literal `&` (`mnemonicMenuLabel` escapes it).
pub fn mnemonic_title(title: &str) -> (String, Option<Range<usize>>) {
    let mut text = String::new();
    let mut mnemonic = None;
    let mut chars = title.chars().peekable();
    while let Some(char) = chars.next() {
        if char != '&' {
            text.push(char);
            continue;
        }
        if chars.peek() != Some(&'&') {
            text.push('&');
            continue;
        }
        chars.next();
        match chars.peek() {
            Some(&next) if mnemonic.is_none() && next != '&' && !next.is_whitespace() => {
                chars.next();
                mnemonic = Some(text.len()..text.len() + next.len_utf8());
                text.push(next);
            }
            _ => text.push('&'),
        }
    }
    (text, mnemonic)
}

/// The title with its mnemonic underlined (the `<u>` or `.mnemonic` element with `text-decoration: underline`).
pub fn underlined_mnemonic(title: &str) -> StyledText {
    let (text, range) = mnemonic_title(title);
    let underline = HighlightStyle { underline: Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false }), ..Default::default() };
    StyledText::new(text).with_highlights(range.map(|range| (range, underline)))
}

/// `MENU_MNEMONIC_REGEX`'s mnemonic of a title, lower case as `registerMnemonic` keys it.
pub fn mnemonic(title: &str) -> Option<String> {
    let (text, range) = mnemonic_title(title);
    range.map(|range| text[range].to_lowercase())
}

impl Workbench {
    pub(super) fn set_menubar_overflow(&self, start: Option<usize>, window: &Window, cx: &mut Context<Self>) {
        if self.menubar_focus.overflow_start.replace(start) != start && self.menubar_focus.state == MenubarState::Open {
            // A resize can change both the anchor and the menu behind it. Dismiss the old popup after the draw.
            let workbench = cx.weak_entity();
            let menu = self.context_menus_shown;
            window.defer(cx, move |window, cx| {
                if let Some(workbench) = workbench.upgrade() {
                    workbench.update(cx, |workbench, cx| {
                        if workbench.context_menus_shown == menu && workbench.menubar_focus.state == MenubarState::Open {
                            workbench.set_menubar_unfocused(window, cx);
                        }
                    });
                }
            });
        }
    }

    /// The `&&` titles of the main menu, as the custom menu bar shows them.
    fn menubar_titles(&self, window: &Window) -> Vec<String> {
        let context = self.key_context(window);
        let mut titles = Vec::new();
        for action in menu_actions(&self.menus, MenuId::MenubarMainMenu, &context) {
            if let MenuAction::Submenu { title, .. } = action {
                titles.push(title);
            }
        }
        titles
    }

    /// The main window's custom menu bar takes the keys, off macOS; `compact` (its overflow button) and `hidden` not.
    fn menubar_takes_keys(&self, window: &Window) -> bool {
        OS != Os::Macintosh && self.auxiliary_part_of_window(window).is_none() && !matches!(self.menubar_effective_visibility(), "compact" | "hidden")
    }

    /// `shouldAltKeyFocus`.
    fn menubar_alt_focuses(&self) -> bool {
        self.setting("window.customMenuBarAltFocus") != false || menubar_visibility(&self.setting("window.menuBarVisibility")) == "toggle"
    }

    fn menubar_mnemonics_enabled(&self) -> bool {
        self.setting("window.enableMenuBarMnemonics") != false
    }

    /// `setUnfocusedState`.
    pub(in crate::workbench) fn set_menubar_unfocused(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hidden = match menubar_visibility(&self.setting("window.menuBarVisibility")) {
            "toggle" | "hidden" => true,
            "classic" => crate::full_screen::is_full_screen(window),
            _ => false,
        };
        self.set_menubar_state(if hidden { MenubarState::Hidden } else { MenubarState::Visible }, window, cx);
        self.menubar_focus.mnemonics_in_use = false;
        self.menubar_focus.show_mnemonics = false;
        cx.notify();
    }

    /// The `focusState` setter: leaving the focus closes the menu and gives the focus back.
    fn set_menubar_state(&mut self, state: MenubarState, window: &mut Window, cx: &mut Context<Self>) {
        let was = self.menubar_focus.state;
        if state == was {
            return;
        }
        self.menubar_focus.state = state;
        if was == MenubarState::Open && state < MenubarState::Open {
            self.close_menubar_menu(window, cx);
        }
        if state == MenubarState::Focused {
            let handle = self.menubar_focus.handle.get_or_insert_with(|| cx.focus_handle()).clone();
            if !handle.is_focused(window) {
                if was < MenubarState::Focused {
                    self.menubar_focus.focus_to_return = window.focused(cx);
                }
                window.focus(&handle, cx);
                self.menubar_focus._blur = Some(cx.on_blur(&handle, window, |workbench, window, cx| {
                    // `FOCUS_OUT` to an element outside the bar: no focus to give back. Opening a menu moves the
                    // focus into it, which keeps the bar focused.
                    if workbench.menubar_focus.state == MenubarState::Focused {
                        workbench.menubar_focus.focus_to_return = None;
                        workbench.set_menubar_unfocused(window, cx);
                    }
                }));
            }
        }
        if was >= MenubarState::Focused && state < MenubarState::Focused {
            self.menubar_focus.pending_mnemonic = None;
            self.menubar_focus.focused = None;
            self.menubar_focus._blur = None;
            let handle_focused = self.menubar_focus.handle.as_ref().is_some_and(|handle| handle.is_focused(window));
            match self.menubar_focus.focus_to_return.take() {
                Some(focus) if handle_focused => window.focus(&focus, cx),
                None if handle_focused => window.blur(cx),
                _ => {}
            }
        }
        cx.notify();
    }

    /// `onMenuTriggered`: a title's menu opens, or closes when it is the open one.
    fn trigger_menubar_menu(&mut self, index: usize, clicked: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.menubar_focus.state == MenubarState::Open && self.menubar_focus.focused == Some(index) {
            return self.set_menubar_unfocused(window, cx);
        }
        self.open_menubar_menu(index, !clicked, window, cx);
    }

    /// `showCustomMenu`: the menu of title `index` below it, its first item focused when `select_first`.
    fn open_menubar_menu(&mut self, index: usize, select_first: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.menubar_focus.pending_mnemonic = None;
        let menubar = self.menubar(window);
        let actions = if self.menubar_focus.overflow_start.get() == Some(index) {
            // Keep the mnemonic markers on the folded titles so the popup can use the same keys as the bar.
            self.menubar_titles(window).into_iter().zip(&menubar.menus).skip(index).map(|(title, (_, actions))| {
                MenuAction::Submenu { title, actions: custom_menu_actions(&menubar, actions), checked: false }
            }).collect()
        } else {
            let Some((_, actions)) = menubar.menus.get(index) else { return };
            custom_menu_actions(&menubar, actions)
        };
        if actions.is_empty() {
            return;
        }
        match self.menubar_focus.state {
            MenubarState::Open => self.close_menubar_menu(window, cx),
            // Opened from an unfocused bar (a press, Alt+mnemonic): the focus goes back there once the bar lets go.
            MenubarState::Hidden | MenubarState::Visible => self.menubar_focus.focus_to_return = window.focused(cx),
            MenubarState::Focused => {}
        }
        self.menubar_focus.state = MenubarState::Open;
        self.menubar_focus.focused = Some(index);
        let anchor = self.menubar_focus.title_bounds(index).get();
        self.menubar_focus.recent = menubar.recent.iter().map(|(_, entry)| entry.clone()).collect();
        let context = self.key_context(window);
        self.show_context_menu_actions(actions, &context, anchor, Vec::new(), window, cx);
        let mnemonics = self.menubar_focus.mnemonics_in_use && self.menubar_mnemonics_enabled();
        let Some(menu) = self.context_menu.as_mut() else { return };
        menu.menubar = true;
        menu.mnemonics = mnemonics;
        if select_first {
            let root = &mut menu.levels[0];
            root.focused = super::super::context_menu::focus_next(&root.actions, root.actions.len() - 1);
            menu.keyboard_navigation = true;
        }
        cx.notify();
    }

    /// `cleanupCustomMenu`: the open menu goes without leaving the focused state.
    fn close_menubar_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.context_menu.as_mut().filter(|menu| menu.menubar) {
            menu.menubar = false;
            self.hide_context_menu(window, cx);
        }
    }

    /// A menu the bar opened hid itself (an item ran, a press outside it, the window's blur): `setUnfocusedState`.
    pub(in crate::workbench) fn menubar_menu_hidden(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menubar_focus.state == MenubarState::Open {
            self.set_menubar_unfocused(window, cx);
        }
    }

    /// `focusPrevious` and `focusNext`: the next title gets the focus, or its menu opens when one is open.
    fn move_menubar_focus(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.menubar_focus.pending_mnemonic = None;
        let count = self.menubar_focus.overflow_start.get().map_or_else(|| self.menubar_titles(window).len(), |start| start + 1);
        let Some(index) = self.menubar_focus.focused.filter(|_| count > 0).map(|index| self.menubar_focus.visible_index(index)) else { return };
        let next = if forward { (index + 1) % count } else { (index + count - 1) % count };
        if next == index {
            return;
        }
        match self.menubar_focus.state {
            MenubarState::Open => self.open_menubar_menu(next, true, window, cx),
            MenubarState::Focused => {
                self.menubar_focus.focused = Some(next);
                cx.notify();
            }
            _ => {}
        }
    }

    fn menubar_mnemonic_index(&self, key: &str, window: &Window) -> Option<usize> {
        self.menubar_titles(window).iter().position(|title| mnemonic(title).as_deref() == Some(key))
    }

    pub(super) fn resume_menubar_mnemonic(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.menubar_focus.pending_mnemonic != Some(index) {
            return;
        }
        self.menubar_focus.pending_mnemonic = None;
        if self.menubar_focus.state != MenubarState::Focused || !self.menubar_focus.handle().is_some_and(|handle| handle.is_focused(window)) {
            return;
        }
        let bounds = self.menubar_focus.title_bounds(self.menubar_focus.visible_index(index)).get();
        if bounds.size.width > px(0.) && bounds.size.height > px(0.) {
            self.trigger_menubar_mnemonic(index, window, cx);
        }
    }

    /// menubar.ts `showCustomMenu`: a folded title opens as a submenu of the overflow.
    fn trigger_menubar_mnemonic(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.menubar_focus.pending_mnemonic.is_some()
            || (self.menubar_focus.state < MenubarState::Focused && menubar_visibility(&self.setting("window.menuBarVisibility")) == "toggle")
        {
            // Only a drawn title bar or Linux's separate menu row can resume the mnemonic.
            let draws_menu = if self.has_native_menu() { !crate::full_screen::is_full_screen(window) } else { self.shows_custom_title_bar(window) };
            if !draws_menu {
                self.menubar_focus.pending_mnemonic = None;
                return;
            }
            self.menubar_focus.pending_mnemonic = Some(index);
            self.menubar_focus.focused = Some(index);
            self.set_menubar_state(MenubarState::Focused, window, cx);
            return;
        }
        if let Some(start) = self.menubar_focus.overflow_start.get().filter(|start| index >= *start) {
            self.open_menubar_menu(start, true, window, cx);
            self.run_context_menu_item(0, index - start, false, window, cx);
        } else {
            self.trigger_menubar_menu(index, false, window, cx);
        }
    }

    /// `onModifierKeyToggled` of a modifier change: Alt pressed on a focused bar leaves it; the titles underline
    /// their mnemonics while Alt is held.
    pub(in crate::workbench) fn menubar_modifiers_changed(&mut self, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        if !self.menubar_takes_keys(window) {
            return;
        }
        let alt_alone = modifiers == Modifiers { alt: true, ..Default::default() };
        if self.menubar_focus.state >= MenubarState::Focused && alt_alone {
            self.set_menubar_unfocused(window, cx);
            self.menubar_focus.awaiting_alt_release = true;
        }
        if !modifiers.alt {
            self.menubar_focus.awaiting_alt_release = false;
        }
        if self.menubar_mnemonics_enabled() && self.menubar_focus.state != MenubarState::Open {
            let show = (!self.menubar_focus.awaiting_alt_release && modifiers.alt) || self.menubar_focus.mnemonics_in_use;
            if show != self.menubar_focus.show_mnemonics {
                self.menubar_focus.show_mnemonics = show;
                cx.notify();
            }
        }
    }

    /// `onModifierKeyToggled` of Alt pressed and released alone: the first title gets the focus and the
    /// mnemonics, or a focused bar lets go.
    pub(in crate::workbench) fn menubar_alt_released(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.menubar_takes_keys(window) || self.menubar_focus.awaiting_alt_release {
            return;
        }
        if self.menubar_focus.state < MenubarState::Focused && self.menubar_alt_focuses() {
            self.menubar_focus.mnemonics_in_use = true;
            self.menubar_focus.show_mnemonics = self.menubar_mnemonics_enabled();
            self.menubar_focus.focused = Some(0);
            self.set_menubar_state(MenubarState::Focused, window, cx);
        } else if self.menubar_focus.state != MenubarState::Open {
            self.set_menubar_unfocused(window, cx);
        }
    }

    /// The bar's own keydown listener, which runs before the keybindings: the arrow keys, Escape, and the titles'
    /// Down and Enter; with a menu open, the keys its menu leaves (Left at its root, Right off a submenu item) and
    /// Escape at its root, which closes it back to the focused title (`onDidCancel`).
    pub(in crate::workbench) fn menubar_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let state = self.menubar_focus.state;
        if state < MenubarState::Focused || keystroke.modifiers.modified() {
            return false;
        }
        let key = keystroke.key.as_str();
        if state == MenubarState::Open {
            let Some(menu) = self.context_menu.as_ref().filter(|menu| menu.menubar) else { return false };
            let root = menu.levels.len() == 1;
            let open = &menu.levels[menu.levels.len() - 1];
            let on_submenu = open.focused.is_some_and(|index| matches!(open.actions[index], MenuAction::Submenu { .. }));
            match key {
                "left" if root => self.move_menubar_focus(false, window, cx),
                "right" if !on_submenu => self.move_menubar_focus(true, window, cx),
                "escape" if root => self.set_menubar_state(MenubarState::Focused, window, cx),
                _ => return false,
            }
            return true;
        }
        match key {
            "left" => self.move_menubar_focus(false, window, cx),
            "right" => self.move_menubar_focus(true, window, cx),
            "escape" => self.set_menubar_unfocused(window, cx),
            "down" | "enter" => {
                let Some(index) = self.menubar_focus.focused else { return false };
                self.open_menubar_menu(self.menubar_focus.visible_index(index), true, window, cx);
            }
            // Tab does not leave a menu bar that is not compact.
            "tab" => {}
            _ => {
                let mnemonic = self.menubar_focus.mnemonics_in_use && self.menubar_mnemonics_enabled();
                let Some(index) = self.menubar_mnemonic_index(key, window).filter(|_| mnemonic) else { return false };
                self.trigger_menubar_mnemonic(index, window, cx);
            }
        }
        true
    }

    /// The window's keydown listener for Alt+mnemonic, after the keybindings left the key.
    pub(in crate::workbench) fn menubar_mnemonic_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let modifiers = keystroke.modifiers;
        if !self.menubar_takes_keys(window) || !self.menubar_mnemonics_enabled() || !modifiers.alt || modifiers.control {
            return false;
        }
        let Some(index) = self.menubar_mnemonic_index(&keystroke.key, window) else { return false };
        self.menubar_focus.mnemonics_in_use = true;
        self.menubar_focus.show_mnemonics = true;
        self.trigger_menubar_mnemonic(index, window, cx);
        true
    }

    /// A press on a title: `onMenuTriggered` with `clicked`, the menu open without a focused item.
    pub(in crate::workbench) fn menubar_title_mouse_down(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.trigger_menubar_menu(index, true, window, cx);
    }

    /// The pointer over title `index` (`MOUSE_ENTER`): an open menu switches to it, a focused bar moves its focus.
    pub(in crate::workbench) fn menubar_title_hover(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        match self.menubar_focus.state {
            MenubarState::Open if self.menubar_focus.focused != Some(index) => self.open_menubar_menu(index, false, window, cx),
            MenubarState::Focused if self.menubar_focus.focused != Some(index) => {
                self.menubar_focus.pending_mnemonic = None;
                self.menubar_focus.focused = Some(index);
                cx.notify();
            }
            _ => {}
        }
    }

    /// The pointer moved over the block of an open menu bar menu, which covers the titles.
    pub(in crate::workbench) fn menubar_block_mouse_move(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self.menubar_focus.title_at(position) {
            self.menubar_title_hover(index, window, cx);
        }
    }

    /// An Open Recent entry of the menu bar menu last opened.
    pub(in crate::workbench) fn open_menubar_recent_entry(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.menubar_focus.recent.get(index).cloned() else { return };
        self.open_recent_entry(&entry, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles_show_their_mnemonic_underlined_and_a_lone_ampersand_as_is() {
        assert_eq!(mnemonic_title("&&File"), ("File".to_owned(), Some(0..1)));
        assert_eq!(mnemonic_title("Se&&lection"), ("Selection".to_owned(), Some(2..3)));
        assert_eq!(mnemonic_title("ファイル(&&F)"), ("ファイル(F)".to_owned(), Some(13..14)));
        assert_eq!(mnemonic_title("A & B"), ("A & B".to_owned(), None));
        assert_eq!(mnemonic_title("Go"), ("Go".to_owned(), None));
        assert_eq!(mnemonic("&&Help").as_deref(), Some("h"));
    }
}
