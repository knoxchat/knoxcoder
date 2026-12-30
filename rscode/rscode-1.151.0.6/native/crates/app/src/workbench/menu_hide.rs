//! Hiding a toolbar's items: menuService.ts `PersistedMenuHideState` with its storage, and toolbar.ts
//! `WorkbenchToolBar`, whose hidden items move into the "..." and whose context menu hides, shows and resets them.
//! The toolbars of the Source Control view (`MenuId.SCMTitle`, `SCMSourceControlTitle` and `SCMSourceControlInline`).

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::rc::Rc;

use gpui::{Bounds, Context, MouseButton, MouseDownEvent, Pixels, Point, Stateful, Window, prelude::*};
use serde_json::{Map, Value, json};

use super::Workbench;
use super::context_menu::ItemRun;
use crate::contextkey::KeyContext;
use crate::menus::{Entry, MenuAction, MenuId, MenuItem, compare_menu_items, menu_item_actions};
use crate::nls::{localize_args, localize_key};

/// `PersistedMenuHideState._key`, in `StorageScope.PROFILE`: the ids by menu whose state is not their default.
pub(super) const HIDDEN_COMMANDS_KEY: &str = "menu.hiddenCommands";

/// The items registered with `isHiddenByDefault` (scmViewPane.ts).
const HIDDEN_BY_DEFAULT: [(MenuId, &str); 2] = [(MenuId::ScmTitle, "workbench.scm.action.setListViewModeNavigation"), (MenuId::ScmTitle, "workbench.scm.action.setTreeViewModeNavigation")];

/// `MenuId.id` of the menus whose toolbar hides items; the other toolbars do not draw a hidden item's menu yet.
fn hideable_menu(menu: MenuId) -> Option<&'static str> {
    match menu {
        MenuId::ScmTitle => Some("SCMTitle"),
        MenuId::ScmSourceControlTitle => Some("SCMSourceControlTitle"),
        MenuId::ScmSourceControlInline => Some("SCMSourceControlInline"),
        _ => None,
    }
}

/// The group a toolbar draws as buttons (`primaryGroup`), the rest being its "...".
pub(super) fn primary_group(menu: MenuId) -> &'static str {
    match menu {
        MenuId::ScmTitle | MenuId::ScmSourceControlTitle | MenuId::ViewTitle => "navigation",
        _ => "inline",
    }
}

fn hidden_by_default(menu: MenuId, id: &str) -> bool {
    HIDDEN_BY_DEFAULT.contains(&(menu, id))
}

fn lists(data: &Map<String, Value>, menu: &str, id: &str) -> bool {
    data.get(menu).and_then(Value::as_array).is_some_and(|ids| ids.iter().any(|other| other == id))
}

/// `PersistedMenuHideState.updateHidden`: `_data` with the item listed while its state is not its default.
fn update_hidden(data: &mut Map<String, Value>, menu: &str, id: &str, hidden: bool, hidden_by_default: bool) {
    if hidden == hidden_by_default {
        let Some(Value::Array(ids)) = data.get_mut(menu) else { return };
        ids.retain(|other| other != id);
        if ids.is_empty() {
            data.remove(menu);
        }
    } else if !lists(data, menu, id) {
        match data.get_mut(menu) {
            Some(Value::Array(ids)) => ids.push(json!(id)),
            _ => drop(data.insert(menu.to_owned(), json!([id]))),
        }
    }
}

impl Workbench {
    /// The id an item is hidden by: its command's, or its submenu's `MenuId.id`.
    fn menu_item_id(&self, item: &MenuItem) -> Option<String> {
        match &item.entry {
            Entry::Command { id, .. } => Some(id.clone()),
            Entry::Submenu { submenu, .. } => self.submenu_ids.get(submenu).cloned(),
        }
    }

    /// Reads `_data` from the profile's storage. The toolbars draw from this copy: the extension host holds the
    /// storage's lock while it writes the file.
    pub(super) fn load_hidden_commands(&mut self) {
        // As upstream, text that does not parse hides nothing.
        let data = self.profile_storage.lock().unwrap().get(HIDDEN_COMMANDS_KEY).and_then(|raw| serde_json::from_str(raw).ok());
        self.hidden_commands = data.unwrap_or_default();
    }

    /// `PersistedMenuHideState.isHidden`.
    pub(super) fn is_menu_item_hidden(&self, item: &MenuItem) -> bool {
        let Some(menu) = hideable_menu(item.menu) else { return false };
        let Some(id) = self.menu_item_id(item) else { return false };
        lists(&self.hidden_commands, menu, &id) != hidden_by_default(item.menu, &id)
    }

    fn set_menu_item_hidden(&mut self, menu: MenuId, id: &str, hidden: bool, cx: &mut Context<Self>) {
        let Some(menu_id) = hideable_menu(menu) else { return };
        update_hidden(&mut self.hidden_commands, menu_id, id, hidden, hidden_by_default(menu, id));
        self.store_hidden_commands(cx);
    }

    /// `PersistedMenuHideState.reset` of one menu.
    fn reset_hidden_menu_items(&mut self, menu: MenuId, cx: &mut Context<Self>) {
        let Some(menu_id) = hideable_menu(menu) else { return };
        self.hidden_commands.remove(menu_id);
        self.store_hidden_commands(cx);
    }

    /// `PersistedMenuHideState._persist`, which the other windows of the profile follow.
    fn store_hidden_commands(&mut self, cx: &mut Context<Self>) {
        let value = json!(self.hidden_commands).to_string();
        self.profile_storage.lock().unwrap().set(HIDDEN_COMMANDS_KEY, value.clone());
        let storage = self.profile_storage.clone();
        cx.defer(move |cx| super::activity_bar_menu::follow_profile_storage_write(&storage, HIDDEN_COMMANDS_KEY, value, cx));
        cx.notify();
    }

    /// The items of a toolbar's primary group in `context`, in order, the hidden ones too.
    pub(super) fn toolbar_primary_items(&self, menu: MenuId, context: &KeyContext) -> Vec<&MenuItem> {
        let primary = primary_group(menu);
        let mut items: Vec<&MenuItem> = self.menus.iter().filter(|item| item.menu == menu && item.group == primary && item.when.as_ref().is_none_or(|when| when.evaluate(context))).collect();
        items.sort_by(|a, b| compare_menu_items(a, b));
        items
    }

    /// The actions of a toolbar's "...": `WorkbenchToolBar.setActions` puts the hidden primary items before `secondary`.
    pub(super) fn with_hidden_toolbar_actions(&self, menu: MenuId, context: &KeyContext, secondary: Vec<MenuAction>) -> Vec<MenuAction> {
        if hideable_menu(menu).is_none() {
            return secondary;
        }
        let mut actions = menu_item_actions(&self.menus, menu, context, |item| item.group == primary_group(menu) && self.is_menu_item_hidden(item));
        if !actions.is_empty() && !secondary.is_empty() {
            actions.push(MenuAction::Separator);
        }
        actions.extend(secondary);
        actions
    }

    /// `button` with its toolbar's context menu; `item` is the button's menu item, none for the "...".
    pub(super) fn toolbar_context_menu(&self, menu: MenuId, item: Option<&MenuItem>, context: &KeyContext, button: Stateful<gpui::Div>, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        if hideable_menu(menu).is_none() {
            return button;
        }
        let item = item.cloned();
        let context = context.clone();
        button.on_mouse_down(
            MouseButton::Right,
            cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                workbench.show_toolbar_context_menu(menu, item.as_ref(), &context, event.position, window, cx);
            }),
        )
    }

    /// toolbar.ts' `contextmenu` listener: Configure Keybinding for a command, Hide, a toggle per item that can be
    /// hidden, and Reset Menu once one is not in its default state.
    fn show_toolbar_context_menu(&mut self, menu: MenuId, item: Option<&MenuItem>, context: &KeyContext, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu_id) = hideable_menu(menu) else { return };
        let command = |id: String, title: String, enabled: bool, checked: bool| MenuAction::Command { id, title, enabled, checked, alt: None };
        let mut actions = Vec::new();
        let mut runs: HashMap<String, ItemRun> = HashMap::new();
        if let Some(MenuItem { entry: Entry::Command { id, .. }, when, .. }) = item {
            // menuService.ts `createConfigureKeybindingAction`: the item's `when` only for a command without a keybinding.
            let when = when.as_ref().filter(|_| self.keybindings.resolver.lookup_primary_keybinding(id, context).is_none()).map(|when| format!(" +when:{}", when.serialize()));
            let query = format!("@command:{id}{}", when.unwrap_or_default());
            let action = format!("configureKeybinding/{id}");
            actions.push(command(action.clone(), localize_key(Some("vs/platform/actions/common/menuService#configure keybinding"), "Configure Keybinding").into_owned(), true, false));
            runs.insert(action, Rc::new(move |workbench, window, cx| super::keyboard::report_failure(workbench.execute_command(super::keybindings_editor_view::OPEN_COMMAND, vec![json!(query)], window, cx), cx)));
        }
        match item.and_then(|item| Some((item, self.menu_item_id(item)?))) {
            Some((item, id)) => {
                let action = format!("hide/{menu_id}/{id}");
                actions.push(command(action.clone(), localize_args("vs/platform/actions/common/menuService#hide.label", "Hide '{0}'", &[&item.title]), true, false));
                runs.insert(action, Rc::new(move |workbench, _, cx| workbench.set_menu_item_hidden(menu, &id, true, cx)));
            }
            None => actions.push(command("label".into(), localize_key(Some("vs/platform/actions/browser/toolbar#hide"), "Hide").into_owned(), false, false)),
        }
        actions.push(MenuAction::Separator);
        let mut modified = false;
        for item in self.toolbar_primary_items(menu, context) {
            let Some(id) = self.menu_item_id(item) else { continue };
            let hidden = self.is_menu_item_hidden(item);
            modified |= hidden != hidden_by_default(menu, &id);
            let action = format!("toggle/{menu_id}/{id}");
            actions.push(command(action.clone(), item.title.clone(), true, !hidden));
            runs.insert(action, Rc::new(move |workbench, _, cx| workbench.set_menu_item_hidden(menu, &id, !hidden, cx)));
        }
        if modified {
            actions.push(MenuAction::Separator);
            actions.push(command("resetThisMenu".into(), localize_key(Some("vs/platform/actions/browser/toolbar#resetThisMenu"), "Reset Menu").into_owned(), true, false));
            runs.insert("resetThisMenu".into(), Rc::new(move |workbench, _, cx| workbench.reset_hidden_menu_items(menu, cx)));
        }
        if matches!(actions.last(), Some(MenuAction::Separator)) {
            actions.pop();
        }
        self.show_context_menu_actions(actions, context, Bounds::new(position, Default::default()), Vec::new(), window, cx);
        if let Some(menu) = self.context_menu.as_mut() {
            menu.item_runs = runs;
        }
    }
}
