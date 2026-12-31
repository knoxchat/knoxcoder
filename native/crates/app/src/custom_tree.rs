//! An extension's tree view on the main thread (treeView.ts `TreeView`, mainThreadTreeViews.ts
//! `TreeViewDataProvider`): the items the host sent by handle, the children fetched per parent, and the
//! expanded, selected and focused items.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

/// views.ts `TreeItemCollapsibleState`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Collapsible {
    None,
    Collapsed,
    Expanded,
}

#[derive(Clone, Debug)]
pub struct TreeItem {
    pub handle: String,
    pub parent: Option<String>,
    pub collapsible: Collapsible,
    /// The host's `ITreeItem`, for the label, description, icon, tooltip, command and context value.
    pub dto: Value,
    /// views.ts `ResolvableTreeItem.resolved`: `$resolve` filled in the tooltip and command; a refresh resets it.
    pub resolved: bool,
}

impl TreeItem {
    pub fn from_dto(dto: Value) -> TreeItem {
        let collapsible = match dto["collapsibleState"].as_u64() {
            Some(1) => Collapsible::Collapsed,
            Some(2) => Collapsible::Expanded,
            _ => Collapsible::None,
        };
        TreeItem { handle: dto["handle"].as_str().unwrap_or_default().to_owned(), parent: dto["parentHandle"].as_str().map(str::to_owned), collapsible, dto, resolved: false }
    }

    /// `ITreeItem.checkbox.isChecked`, for an item with a checkbox.
    pub fn checked(&self) -> Option<bool> {
        self.dto["checkbox"]["isChecked"].as_bool()
    }

    /// treeView.ts `TreeRenderer.renderElement`: the label, else the resource's base name.
    pub fn label(&self) -> String {
        if let Some(label) = self.dto["label"]["label"].as_str() {
            // treeView.ts: a markdown label `~~text~~` is drawn struck through.
            return label.strip_prefix("~~").and_then(|label| label.strip_suffix("~~")).unwrap_or(label).to_owned();
        }
        let path = self.dto["resourceUri"]["path"].as_str().unwrap_or_default();
        path.rsplit('/').next().unwrap_or_default().to_owned()
    }

    pub fn strikethrough(&self) -> bool {
        self.dto["label"]["label"].as_str().is_some_and(|label| label.len() > 4 && label.starts_with("~~") && label.ends_with("~~"))
    }

    pub fn description(&self) -> Option<String> {
        match &self.dto["description"] {
            Value::String(description) => Some(description.clone()),
            // `description: true` shows the resource's folder (treeView.ts `resourceLabel` with `hidePath: false`).
            Value::Bool(true) => {
                let resource = &self.dto["resourceUri"];
                let path = resource["path"].as_str()?;
                if resource["scheme"] == "file" {
                    let path = crate::uri::json_fs_path(resource);
                    return Some(std::path::Path::new(&path).parent().map(|folder| folder.to_string_lossy().into_owned()).unwrap_or_default());
                }
                Some(path.rsplit_once('/').map(|(folder, _)| folder.to_owned()).unwrap_or_default())
            }
            _ => None,
        }
    }

    pub fn theme_icon(&self) -> Option<&str> {
        self.dto["themeIcon"]["id"].as_str()
    }
}

/// mainThreadTreeViews.ts `TreeViewDragAndDropController`.
#[derive(Clone, Debug, Default)]
pub struct DragAndDrop {
    pub drop_mime_types: Vec<String>,
    pub drag_mime_types: Vec<String>,
    /// `hasHandleDrag`: a drag asks the host for its data transfer (`$handleDrag`).
    pub has_handle_drag: bool,
}

/// One view's tree. `roots` is `None` until the first fetch (`TreeViewDataProvider.isEmpty`).
#[derive(Default)]
pub struct CustomTree {
    pub items: HashMap<String, TreeItem>,
    pub roots: Option<Vec<String>>,
    /// treeView.ts `_isEmpty` negated: the last root fetch returned items. A `$refresh` keeps it until the new roots arrive.
    pub has_roots: bool,
    pub children: HashMap<String, Vec<String>>,
    pub expanded: HashSet<String>,
    pub selection: Vec<String>,
    pub focus: Option<String>,
    /// `TreeView.message`: a string, or an `IMarkdownString`.
    pub message: Option<Value>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub badge: Option<Value>,
    pub has_provider: bool,
    pub can_select_many: bool,
    pub show_collapse_all: bool,
    /// `$hasResolve`: the host resolves an item's tooltip and command on demand.
    pub has_resolve: bool,
    pub manually_manage_checkboxes: bool,
    /// `TreeViewDragAndDropController`, made when the extension handles a drag or a drop.
    pub drag_and_drop: Option<DragAndDrop>,
    /// Parents whose children are being fetched, so a redraw does not ask again.
    pub fetching: HashSet<Option<String>>,
    /// treeView.ts `TreeDataSource.getChildren`: parents whose last fetch failed, left unresolved and not asked
    /// again until a refresh or the view showing, so a redraw does not ask every frame.
    pub fetch_failed: HashSet<Option<String>>,
    /// treeView.ts `elementsToRefresh`: the parents a `$refresh` asked for while the view's tree was hidden, `None`
    /// for the whole tree. They are fetched again when the tree shows, which no other event does: a tree whose roots
    /// came back empty keeps `has_roots` false, and with it the view's welcome content, until a refresh lands.
    pub to_refresh: Vec<Option<String>>,
}

impl CustomTree {
    /// `TreeViewDataProvider.getChildrenBatch` without a parent clears the items, then `postGetChildren` keeps the
    /// new ones; an item the host sent as Expanded starts expanded.
    /// treeView.ts `findCheckboxesUpdated`: unchecked children of a checked parent become checked; those are returned.
    pub fn set_children(&mut self, parent: Option<&str>, dtos: Vec<Value>) -> Vec<String> {
        let parent_checked = parent.and_then(|parent| self.items.get(parent)).and_then(TreeItem::checked) == Some(true);
        let mut checked = Vec::new();
        if parent.is_none() {
            self.items.clear();
            self.children.clear();
        }
        let mut handles = Vec::new();
        for dto in dtos {
            let mut item = TreeItem::from_dto(dto);
            if !self.manually_manage_checkboxes && parent_checked && item.checked() == Some(false) {
                item.dto["checkbox"]["isChecked"] = Value::Bool(true);
                checked.push(item.handle.clone());
            }
            if item.collapsible == Collapsible::Expanded && !self.items.contains_key(&item.handle) {
                self.expanded.insert(item.handle.clone());
            }
            handles.push(item.handle.clone());
            self.items.insert(item.handle.clone(), item);
        }
        match parent {
            Some(parent) => drop(self.children.insert(parent.to_owned(), handles)),
            None => {
                self.has_roots = !handles.is_empty();
                self.roots = Some(handles);
            }
        }
        checked
    }

    /// `getItemsToRefresh` and `updateTreeItem`: known items take the new properties; the parents whose children
    /// changed (an item's handle changed, or the whole tree for `None`) are returned to fetch again.
    pub fn refresh(&mut self, items: &serde_json::Map<String, Value>) -> Vec<Option<String>> {
        let mut refetch = Vec::new();
        let mut checkboxes = Vec::new();
        for (old_handle, dto) in items {
            let Some(current) = self.items.get(old_handle) else { continue };
            let item = TreeItem::from_dto(dto.clone());
            if current.checked() != item.checked() {
                checkboxes.push(item.handle.clone());
            }
            if item.handle == *old_handle {
                self.items.insert(item.handle.clone(), item);
                continue;
            }
            self.items.remove(old_handle);
            refetch.push(item.parent.clone());
            self.items.insert(item.handle.clone(), item);
        }
        // treeView.ts `refresh`: a refreshed item's children are fetched again, so only its parents follow it.
        for handle in checkboxes {
            self.check_parents(&handle, &mut Vec::new());
        }
        refetch
    }

    /// checkbox.ts `setCheckbox`, then treeView.ts `setCascadingCheckboxUpdates` unless the extension manages its
    /// checkboxes: the fetched children take the item's state, and a parent is checked when all its children are.
    /// Returns the changed items, the toggled one first.
    pub fn set_checked(&mut self, handle: &str, checked: bool) -> Vec<String> {
        let item = self.items.get_mut(handle).expect("a drawn checkbox's item");
        item.dto["checkbox"]["isChecked"] = Value::Bool(checked);
        let mut changed = vec![handle.to_owned()];
        if !self.manually_manage_checkboxes {
            self.check_children(handle, checked, &mut changed);
            self.check_parents(handle, &mut changed);
        }
        changed
    }

    fn check_children(&mut self, handle: &str, checked: bool, changed: &mut Vec<String>) {
        for child in self.children.get(handle).cloned().unwrap_or_default() {
            let Some(item) = self.items.get_mut(&child).filter(|item| item.checked().is_some_and(|state| state != checked)) else { continue };
            item.dto["checkbox"]["isChecked"] = Value::Bool(checked);
            changed.push(child.clone());
            self.check_children(&child, checked, changed);
        }
    }

    fn check_parents(&mut self, handle: &str, changed: &mut Vec<String>) {
        let Some(parent) = self.items[handle].parent.clone() else { return };
        let Some(parent_checked) = self.items.get(&parent).and_then(TreeItem::checked) else { return };
        let Some(children) = self.children.get(&parent) else { return };
        let states: Vec<bool> = children.iter().filter_map(|child| self.items.get(child)?.checked()).collect();
        let all_checked = !states.is_empty() && states.iter().all(|checked| *checked);
        let some_unchecked = states.contains(&false);
        if all_checked == parent_checked || !all_checked && !some_unchecked {
            return;
        }
        self.items.get_mut(&parent).unwrap().dto["checkbox"]["isChecked"] = Value::Bool(all_checked);
        changed.push(parent.clone());
        self.check_parents(&parent, changed);
    }

    /// The rows the tree draws: each visible item with its depth, children under an expanded parent once fetched.
    pub fn rows(&self) -> Vec<(&TreeItem, usize)> {
        let mut rows = Vec::new();
        if let Some(roots) = &self.roots {
            self.push_rows(roots, 0, &mut rows);
        }
        rows
    }

    fn push_rows<'a>(&'a self, handles: &[String], depth: usize, rows: &mut Vec<(&'a TreeItem, usize)>) {
        for handle in handles {
            let Some(item) = self.items.get(handle) else { continue };
            rows.push((item, depth));
            if item.collapsible != Collapsible::None && self.expanded.contains(handle) && let Some(children) = self.children.get(handle) {
                self.push_rows(children, depth + 1, rows);
            }
        }
    }

    /// Expanded items without fetched children: the ones `rows` needs next.
    pub fn missing_children(&self) -> Vec<String> {
        let mut missing = Vec::new();
        for (item, _) in self.rows() {
            if item.collapsible != Collapsible::None && self.expanded.contains(&item.handle) && !self.children.contains_key(&item.handle) {
                missing.push(item.handle.clone());
            }
        }
        missing
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn item(handle: &str, parent: Option<&str>, state: u64) -> Value {
        json!({ "handle": handle, "parentHandle": parent, "label": { "label": handle }, "collapsibleState": state })
    }

    #[test]
    fn rows_show_fetched_children_of_expanded_items_only() {
        let mut tree = CustomTree::default();
        tree.set_children(None, vec![item("a", None, 1), item("b", None, 2), item("c", None, 0)]);
        assert_eq!(tree.missing_children(), vec!["b".to_string()]);
        tree.set_children(Some("b"), vec![item("b/1", Some("b"), 0)]);
        tree.set_children(Some("a"), vec![item("a/1", Some("a"), 0)]);
        let rows: Vec<_> = tree.rows().into_iter().map(|(item, depth)| (item.handle.clone(), depth)).collect();
        assert_eq!(rows, vec![("a".into(), 0), ("b".into(), 0), ("b/1".into(), 1), ("c".into(), 0)]);
    }

    #[test]
    fn refresh_updates_known_items_and_refetches_the_parent_of_a_changed_handle() {
        let mut tree = CustomTree::default();
        tree.set_children(None, vec![item("a", None, 1)]);
        tree.set_children(Some("a"), vec![item("a/1", Some("a"), 0)]);
        let mut renamed = item("a/2", Some("a"), 0);
        renamed["label"] = json!({ "label": "~~two~~" });
        let changes = json!({ "a": { "handle": "a", "label": { "label": "A" }, "collapsibleState": 1 }, "a/1": renamed, "x": item("x", None, 0) });
        assert_eq!(tree.refresh(changes.as_object().unwrap()), vec![Some("a".to_string())]);
        assert_eq!(tree.items["a"].label(), "A");
        assert_eq!((tree.items["a/2"].label(), tree.items["a/2"].strikethrough()), ("two".to_string(), true));
        assert!(!tree.items.contains_key("x"));
    }

    fn checkbox(handle: &str, parent: Option<&str>, checked: bool) -> Value {
        let mut item = item(handle, parent, if parent.is_none() { 1 } else { 0 });
        item["checkbox"] = json!({ "isChecked": checked });
        item
    }

    #[test]
    fn a_checkbox_cascades_to_its_children_and_its_parent_follows_them() {
        let mut tree = CustomTree::default();
        tree.set_children(None, vec![checkbox("a", None, false)]);
        tree.set_children(Some("a"), vec![checkbox("a/1", Some("a"), false), checkbox("a/2", Some("a"), true), item("a/3", Some("a"), 0)]);
        assert_eq!(tree.set_checked("a/1", true), vec!["a/1".to_string(), "a".to_string()]);
        assert_eq!(tree.set_checked("a", false), vec!["a".to_string(), "a/1".to_string(), "a/2".to_string()]);
        assert_eq!(tree.set_children(Some("a"), vec![checkbox("a/1", Some("a"), false)]), Vec::<String>::new());
        tree.set_checked("a", true);
        assert_eq!(tree.set_children(Some("a"), vec![checkbox("a/1", Some("a"), false)]), vec!["a/1".to_string()], "findCheckboxesUpdated");
        assert_eq!(tree.items["a/1"].checked(), Some(true));

        tree.manually_manage_checkboxes = true;
        assert_eq!(tree.set_checked("a/1", false), vec!["a/1".to_string()]);
        assert_eq!(tree.items["a"].checked(), Some(true));
    }
}
