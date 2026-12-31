//! outlineActions.ts and outlineViewState.ts: the Outline view's title actions (Collapse All or Expand All, then
//! Follow Cursor, Filter on Type and Sort By under More Actions...) and their state in workspace storage.


use gpui::{Bounds, Context, Div, MouseButton, MouseDownEvent, Window, div, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::hover::{HoverContent, HoverOptions};
use super::outline_pane::Status;
use crate::commands::Outcome;
use crate::contextkey::Expr;
use crate::menus::{Entry, MenuAction, MenuId, MenuItem, Toggled, menu_actions};
use crate::outline_model::OutlineChildren;

/// outlineViewState.ts `persist`: `outline/state` in workspace storage.
const STATE_KEY: &str = "outline/state";
/// outline.ts `IOutlinePane.Id`.
const OUTLINE_VIEW: &str = "outline";

/// outline.ts `OutlineSortOrder`, stored as its number.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum SortOrder {
    #[default]
    ByPosition,
    ByName,
    ByKind,
}

pub struct OutlineViewState {
    pub follow_cursor: bool,
    pub filter_on_type: bool,
    pub sort_by: SortOrder,
}

impl Default for OutlineViewState {
    fn default() -> Self {
        Self { follow_cursor: false, filter_on_type: true, sort_by: SortOrder::ByPosition }
    }
}

/// notebookOutline.ts `MenuId.NotebookOutlineFilter`: command, setting, localization key and title, in group order.
const NOTEBOOK_OUTLINE_FILTERS: [(&str, &str, &str, &str); 3] = [
    ("notebook.outline.toggleShowMarkdownHeadersOnly", "notebook.outline.showMarkdownHeadersOnly", "vs/workbench/contrib/notebook/browser/contrib/outline/notebookOutline#toggleShowMarkdownHeadersOnly", "Markdown Headers Only"),
    ("notebook.outline.toggleCodeCells", "notebook.outline.showCodeCells", "vs/workbench/contrib/notebook/browser/contrib/outline/notebookOutline#toggleCodeCells", "Code Cells"),
    ("notebook.outline.toggleCodeCellSymbols", "notebook.outline.showCodeCellSymbols", "vs/workbench/contrib/notebook/browser/contrib/outline/notebookOutline#toggleCodeCellSymbols", "Code Cell Symbols"),
];

impl Workbench {
    pub(super) fn register_outline_actions(&mut self) {
        // notebookOutline.ts: the Filter Entries toggles flip their user setting.
        for (id, setting, _, _) in NOTEBOOK_OUTLINE_FILTERS {
            self.commands.register(id, move |workbench, _, _, cx| {
                let shown = workbench.setting(setting) == true;
                workbench.update_user_setting(setting, json!(!shown));
                cx.notify();
                Outcome::done()
            });
        }
        self.commands.register("outline.collapse", |workbench, _, _, cx| {
            workbench.set_outline_all_expanded(false, cx);
            Outcome::done()
        });
        self.commands.register("outline.expand", |workbench, _, _, cx| {
            workbench.set_outline_all_expanded(true, cx);
            Outcome::done()
        });
        self.commands.register("outline.followCursor", |workbench, _, _, cx| {
            workbench.outline_pane.view_state.follow_cursor = !workbench.outline_pane.view_state.follow_cursor;
            workbench.outline_view_state_changed(cx);
            workbench.reveal_outline_active_element(true, cx);
            Outcome::done()
        });
        self.commands.register("outline.filterOnType", |workbench, _, _, cx| {
            workbench.outline_pane.view_state.filter_on_type = !workbench.outline_pane.view_state.filter_on_type;
            workbench.outline_view_state_changed(cx);
            Outcome::done()
        });
        for (id, order) in [("outline.sortByPosition", SortOrder::ByPosition), ("outline.sortByName", SortOrder::ByName), ("outline.sortByKind", SortOrder::ByKind)] {
            self.commands.register(id, move |workbench, _, _, cx| {
                workbench.outline_pane.view_state.sort_by = order;
                workbench.outline_view_state_changed(cx);
                Outcome::done()
            });
        }
    }

    /// outlineViewState.ts `restore`.
    pub(super) fn restore_outline_state(&mut self) {
        let stored = self.workspace_storage.lock().unwrap().get(STATE_KEY).and_then(|raw| serde_json::from_str::<Value>(raw).ok());
        let Some(stored) = stored else { return };
        let state = &mut self.outline_pane.view_state;
        state.follow_cursor = stored["followCursor"] == true;
        state.sort_by = match stored["sortBy"].as_u64() {
            Some(1) => SortOrder::ByName,
            Some(2) => SortOrder::ByKind,
            _ => SortOrder::ByPosition,
        };
        if let Some(filter_on_type) = stored["filterOnType"].as_bool() {
            state.filter_on_type = filter_on_type;
        }
    }

    /// outlineViewState.ts `persist` on every change.
    pub(super) fn outline_view_state_changed(&mut self, cx: &mut Context<Self>) {
        let state = &self.outline_pane.view_state;
        let stored = json!({ "followCursor": state.follow_cursor, "sortBy": state.sort_by as u8, "filterOnType": state.filter_on_type });
        self.workspace_storage.lock().unwrap().set(STATE_KEY, stored.to_string());
        cx.notify();
    }

    /// `tree.collapseAll` and `tree.expandAll` over every row with children, the hidden ones included.
    pub(super) fn set_outline_all_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if let Some((tab, parents)) = self.notebook_outline_parents() {
            for id in parents {
                self.set_outline_row_expanded(tab, &id, expanded);
            }
            cx.notify();
            return;
        }
        let Status::Ready { model_id, outline, .. } = &self.outline_pane.status else { return };
        let model_id = *model_id;
        let mut ids: Vec<String> = outline.groups.iter().map(|group| group.id.clone()).collect();
        let mut stack: Vec<&crate::outline_model::OutlineElement> = outline.groups.iter().flat_map(|group| &group.children).collect();
        while let Some(element) = stack.pop() {
            if !element.children.is_empty() {
                ids.push(element.id.clone());
            }
            stack.extend(&element.children);
        }
        for id in ids {
            self.set_outline_row_expanded(model_id, &id, expanded);
        }
        cx.notify();
    }

    /// outlinePane.ts `updateAllCollapsedCtx`: every top node, the ones the filters hide too, is a leaf or collapsed.
    pub(super) fn outline_all_collapsed(&self) -> bool {
        if let Some(all_collapsed) = self.notebook_outline_all_collapsed() {
            return all_collapsed;
        }
        let Status::Ready { model_id, outline, .. } = &self.outline_pane.status else { return false };
        let collapsed = |id: &str| !self.outline_row_expanded(*model_id, id);
        match outline.children {
            OutlineChildren::Elements => outline.groups[0].children.iter().all(|element| element.children.is_empty() || collapsed(&element.id)),
            OutlineChildren::Groups => outline.groups.iter().all(|group| collapsed(&group.id)),
        }
    }

    /// The `view/title` items of outlineActions.ts.
    fn outline_menus() -> Vec<MenuItem> {
        let mut items = Vec::new();
        let mut add = |id: &str, key: &str, title: &str, group: &str, order, when: &str, toggled: Option<&str>| {
            let entry = Entry::Command { id: id.to_string(), precondition: None, toggled: Toggled::when(toggled.and_then(Expr::deserialize)), alt: None };
            items.push(MenuItem { menu: MenuId::ViewTitle, entry, title: crate::nls::localize_key(Some(key), title).into_owned(), group: group.to_string(), order, when: Expr::deserialize(&format!("view == {OUTLINE_VIEW}{when}")) });
        };
        add("outline.collapse", "vs/workbench/contrib/outline/browser/outlineActions#collapse", "Collapse All", "navigation", 0., " && outlineAllCollapsed == false", None);
        add("outline.expand", "vs/workbench/contrib/outline/browser/outlineActions#expand", "Expand All", "navigation", 0., " && outlineAllCollapsed", None);
        add("outline.followCursor", "vs/workbench/contrib/outline/browser/outlineActions#followCur", "Follow Cursor", "config", 1., "", Some("outlineFollowsCursor"));
        add("outline.filterOnType", "vs/workbench/contrib/outline/browser/outlineActions#filterOnType", "Filter on Type", "config", 2., "", Some("outlineFiltersOnType"));
        add("outline.sortByPosition", "vs/workbench/contrib/outline/browser/outlineActions#sortByPosition", "Sort By: Position", "sort", 1., "", Some("outlineSortMode == 0"));
        add("outline.sortByName", "vs/workbench/contrib/outline/browser/outlineActions#sortByName", "Sort By: Name", "sort", 2., "", Some("outlineSortMode == 1"));
        add("outline.sortByKind", "vs/workbench/contrib/outline/browser/outlineActions#sortByKind", "Sort By: Category", "sort", 3., "", Some("outlineSortMode == 2"));
        items
    }

    fn outline_menu_context(&self, window: &Window) -> crate::contextkey::KeyContext {
        let state = &self.outline_pane.view_state;
        let mut context = self.key_context(window);
        context.insert("view".into(), json!(OUTLINE_VIEW));
        context.insert("outlineFollowsCursor".into(), json!(state.follow_cursor));
        context.insert("outlineFiltersOnType".into(), json!(state.filter_on_type));
        context.insert("outlineSortMode".into(), json!(state.sort_by as u8));
        context.insert("outlineAllCollapsed".into(), json!(self.outline_all_collapsed()));
        context
    }

    /// The pane's title toolbar: the navigation actions as icons, the rest under More Actions....
    pub(super) fn outline_title_actions(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let menus = Self::outline_menus();
        let context = self.outline_menu_context(window);
        let navigation: Vec<MenuItem> = menus.iter().filter(|item| item.group == "navigation").cloned().collect();
        let secondary: Vec<MenuItem> = menus.iter().filter(|item| item.group != "navigation").cloned().collect();
        let mut bar = div().flex().pr(px(8.));
        // notebookOutline.ts: Filter Entries (MenuId.NotebookOutlineFilter, navigation order -1) while a notebook
        // editor is active.
        if self.active_notebook_editor().is_some() {
            let mut filters = Vec::new();
            for (index, (id, setting, key, title)) in NOTEBOOK_OUTLINE_FILTERS.into_iter().enumerate() {
                if index == 1 {
                    filters.push(MenuAction::Separator);
                }
                filters.push(MenuAction::Command { id: id.into(), title: crate::nls::localize_key(Some(key), title).into_owned(), enabled: true, checked: self.setting(setting) == true, alt: None });
            }
            let filter = self.outline_menu_button("filter", crate::nls::localize_key(Some("vs/workbench/contrib/notebook/browser/contrib/outline/notebookOutline#filter"), "Filter Entries").into_owned(), filters, context.clone(), false, cx);
            bar = bar.child(self.action_bar_item(OUTLINE_VIEW, "filter", filter, cx));
        }
        // Keyed by slot: Collapse All and Expand All take turns.
        for (slot, action) in menu_actions(&navigation, MenuId::ViewTitle, &context).into_iter().enumerate() {
            let MenuAction::Command { id, title, .. } = action else { continue };
            let icon = if id == "outline.collapse" { "collapse-all" } else { "expand-all" };
            let button = self.outline_action_button(icon, title).on_click(cx.listener(move |workbench, _: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                drop(workbench.execute_command(&id, Vec::new(), window, cx));
            }));
            bar = bar.child(self.action_bar_item(OUTLINE_VIEW, &slot.to_string(), button, cx));
        }
        let secondary_actions = menu_actions(&secondary, MenuId::ViewTitle, &context);
        let more = self.outline_menu_button("ellipsis", crate::nls::localize_key(Some("vs/base/browser/ui/toolbar/toolbar#moreActions"), "More Actions...").into_owned(), secondary_actions, context, true, cx);
        bar.child(self.action_bar_item(OUTLINE_VIEW, "more", more, cx))
    }

    /// A button opening `actions` where the mouse went down, or below the button for Enter and Space; the view's "..."
    /// when `more`.
    fn outline_menu_button(&self, icon: &'static str, title: String, actions: Vec<MenuAction>, context: crate::contextkey::KeyContext, more: bool, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let (pressed_actions, pressed_context) = (actions.clone(), context.clone());
        let menu = move |workbench: &mut Workbench, actions: Vec<MenuAction>| if more { workbench.view_secondary_actions(OUTLINE_VIEW, actions) } else { actions };
        self.outline_action_button(icon, title)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let actions = menu(workbench, pressed_actions.clone());
                    workbench.show_context_menu_actions(actions, &pressed_context, Bounds::new(event.position, Default::default()), Vec::new(), window, cx);
                }),
            )
            .on_click(cx.listener(move |workbench, event: &gpui::ClickEvent, window, cx| {
                if event.is_keyboard() {
                    let actions = menu(workbench, actions.clone());
                    workbench.show_context_menu_actions(actions, &context, Bounds::new(event.position(), Default::default()), Vec::new(), window, cx);
                }
            }))
    }

    fn outline_action_button(&self, icon: &'static str, title: String) -> gpui::Stateful<Div> {
        let foreground = self.foreground_or("sideBarSectionHeader.foreground");
        self.icon(icon, 22., 16., foreground)
            .id(gpui::SharedString::from(format!("outline-action-{icon}")))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|action| action.bg(self.color("toolbar.hoverBackground")))
            .child(self.hover_target(gpui::SharedString::from(format!("outline-action-hover-{icon}")), HoverContent::Text(title), HoverOptions::action_item()))
    }
}
