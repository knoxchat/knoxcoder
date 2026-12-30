//! scmViewPane.ts view modes: the list sorted by `SCMTreeSorter` (path, name or status), and the tree of
//! `ResourceTree` folders, compressed with `scm.compactFolders`, folders before files. The mode is `scm.viewMode` in
//! workspace storage, `scm.defaultViewMode` when unset.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{Bounds, ClickEvent, Context, Div, MouseButton, MouseDownEvent, Stateful, div, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::scm_view::{INDENT, ROW_HEIGHT, TWISTIE};
use crate::commands::Outcome;
use crate::explorer::compare_file_names;
use crate::file_icons::FolderIcon;
use crate::menus::MenuId;
use crate::scm::{Group, Provider, Resource};
use crate::search_model::compare_paths;

const VIEW_MODE_KEY: &str = "scm.viewMode";
const VIEW_SORT_KEY: &str = "scm.viewSortKey";

/// One row below a group: a folder (path relative to the root, its label with compressed parents joined by `/`) or a
/// resource, with its tree depth.
#[derive(Clone, Debug, PartialEq)]
pub enum TreeRow {
    Folder { path: PathBuf, label: String, depth: usize },
    Resource { index: usize, depth: usize },
}

/// The view mode settings that shape a group's rows, read once per frame in `scm_changes_pane`.
pub(super) struct ScmViewMode {
    pub(super) tree: bool,
    pub(super) sort_key: String,
    pub(super) compact: bool,
}

impl Workbench {
    pub(super) fn register_scm_view_mode_commands(&mut self) {
        for (ids, mode) in [(["workbench.scm.action.setListViewMode", "workbench.scm.action.setListViewModeNavigation"], "list"), (["workbench.scm.action.setTreeViewMode", "workbench.scm.action.setTreeViewModeNavigation"], "tree")] {
            for id in ids {
                self.commands.register(id, move |workbench, _, _, cx| {
                    workbench.workspace_storage.lock().unwrap().set(VIEW_MODE_KEY, mode.to_string());
                    cx.notify();
                    Outcome::done()
                });
            }
        }
        for (id, key) in [("workbench.scm.action.setSortKey.name", "name"), ("workbench.scm.action.setSortKey.path", "path"), ("workbench.scm.action.setSortKey.status", "status")] {
            self.commands.register(id, move |workbench, _, _, cx| {
                workbench.workspace_storage.lock().unwrap().set(VIEW_SORT_KEY, key.to_string());
                cx.notify();
                Outcome::done()
            });
        }
    }

    /// `ResourceRenderer` of a folder node: twistie, folder icon, the compressed label and `MenuId.SCMResourceFolderContext`
    /// inline on hover and as its context menu, run with the folder's resources (`RepositoryPaneActionRunner`).
    #[allow(clippy::too_many_arguments, reason = "provider, group, folder path and label, depth, tree indent and menu context")]
    pub(super) fn scm_folder_row(&self, provider: &Provider, group: &Group, path: PathBuf, label: String, depth: usize, tree_indent: f32, context: Rc<crate::contextkey::KeyContext>, cx: &mut Context<Self>) -> Stateful<Div> {
        let foreground = self.foreground_or("sideBar.foreground");
        let key = (provider.handle, group.handle, path);
        let expanded = !self.scm.collapsed_folders.contains(&key);
        let icon = self.file_icons.as_ref().and_then(|icons| icons.folder_icon(FolderIcon { path: Path::new(&label), is_root: false, expanded }, self.theme.kind, 13., ROW_HEIGHT, foreground));
        let label_margin = if icon.is_some() { 6. } else { 3. };
        let id = gpui::SharedString::from(format!("scm-folder-{}-{}-{}", provider.handle, group.handle, key.2.display()));
        let hovered = self.scm.hovered_row.as_ref() == Some(&id);
        let hover_id = id.clone();
        let root = super::host_requests::uri_parts(&provider.root_uri).map(|(_, path)| path).unwrap_or_default();
        let paths: Vec<PathBuf> = group.resources.iter().map(resource_path).collect();
        let folder = root.join(&key.2);
        let args: Vec<Value> = folder_resources(&folder, &paths).into_iter().map(|index| Self::resource_arg(provider, group, &group.resources[index])).collect();
        // renderCompressedElements: `fileDecorations: { colors: false, badges: true }`; labels.ts titles the label with
        // its path, then the decoration's tooltip.
        let decoration = self.file_decoration(&folder, true);
        let badge = self.scm_decoration_badge(decoration.as_ref(), foreground, Some(format!("scm-folder-badge-{}-{}-{}", provider.handle, group.handle, key.2.display())));
        let title = match decoration.as_ref().and_then(|decoration| decoration.tooltip.as_deref()) {
            Some(tooltip) => format!("{} \u{2022} {tooltip}", crate::quick_input::path_label(&folder, None)),
            None => crate::quick_input::path_label(&folder, None),
        };
        let hover = self.hover_target(gpui::SharedString::from(format!("{id}-hover")), super::hover::HoverContent::Text(title), super::hover::HoverOptions::mouse());
        let actions = self.inline_actions(MenuId::ScmResourceFolderContext, None, &context, args.clone(), foreground, cx);
        let selector = id.to_string();
        // iconLabel.ts with a compressed label array: the folder segments joined by a half-opaque `/` with 2px on
        // each side (iconlabel.css `.label-separator`).
        let label_box = div().flex_1().min_w_0().ml(px(label_margin));
        let label_box = if label.contains('/') {
            let parts: Vec<&str> = label.split('/').collect();
            let mut children = Vec::with_capacity(parts.len() * 2);
            for (index, part) in parts.iter().enumerate() {
                // Each segment shrinks within the flex box, so the parent's ellipsis reaches the text
                // instead of the box clipping full-width segments.
                children.push(div().min_w_0().truncate().child((*part).to_string()));
                if index + 1 < parts.len() {
                    children.push(div().flex_shrink_0().mx(px(2.)).opacity(0.5).debug_selector(|| "scm-folder-separator".into()).child(if cfg!(windows) { "\\" } else { "/" }));
                }
            }
            label_box.flex().overflow_hidden().text_ellipsis().children(children)
        } else {
            label_box.truncate().child(label)
        };
        div()
            .id(id.clone())
            .debug_selector(move || selector)
            .group(id.clone())
            .on_hover(cx.listener(move |workbench, hovered: &bool, _, cx| workbench.scm_row_hover(hover_id.clone(), hovered, cx)))
            .h(px(ROW_HEIGHT))
            .relative()
            // A group's children: one tree level (`tree_indent`) further in than the group row's twistie.
            .pl(px(INDENT + (1 + depth) as f32 * tree_indent + 3.))
            .pr(px(8.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|row| row.bg(self.color("list.hoverBackground")))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, _, cx| {
                if !workbench.scm.collapsed_folders.remove(&key) {
                    workbench.scm.collapsed_folders.insert(key.clone());
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                let actions = crate::menus::menu_group_actions(&workbench.menus, MenuId::ScmResourceFolderContext, &*context, |group| group != "inline");
                workbench.show_context_menu_actions(actions, &context, Bounds::new(event.position, Default::default()), args.clone(), window, cx);
            }))
            .child(hover)
            .child(self.icon(if expanded { "chevron-down" } else { "chevron-right" }, TWISTIE, 16., foreground))
            // explorerViewer.ts as the Explorer: a theme without folder icons (Seti) puts the label right after the twistie.
            .children(icon.map(|icon| {
                let icon_selector = format!("{id}-icon");
                icon.debug_selector(move || icon_selector).ml(px(3.))
            }))
            .child(label_box)
            .children(self.scm_inline_actions_row(hovered, actions))
            .children(badge)
    }

    pub(super) fn scm_tree_mode(&self) -> bool {
        let stored = self.workspace_storage.lock().unwrap().get(VIEW_MODE_KEY).map(str::to_string);
        stored.map_or(self.setting("scm.defaultViewMode") == json!("tree"), |mode| mode == "tree")
    }

    /// `scm.viewSortKey` in workspace storage, `scm.defaultViewSortKey` when unset.
    fn scm_sort_key(&self) -> String {
        let stored = self.workspace_storage.lock().unwrap().get(VIEW_SORT_KEY).map(str::to_string);
        stored.unwrap_or_else(|| self.setting("scm.defaultViewSortKey").as_str().unwrap_or("path").to_string())
    }

    /// The view mode settings read once per frame so per-group row lookups do not re-lock storage and settings.
    pub(super) fn scm_view_mode(&self) -> ScmViewMode {
        let tree = self.scm_tree_mode();
        // The sort key orders the list only, and the root and the compaction shape the tree only.
        let sort_key = if tree { String::new() } else { self.scm_sort_key() };
        let compact = tree && self.setting("scm.compactFolders") != json!(false);
        ScmViewMode { tree, sort_key, compact }
    }

    /// The rows of one group's resources in `mode`, every folder expanded; `visible_rows` hides what the
    /// collapsed folders cover. Built once for each state of the resources and of the settings the rows come from, not
    /// in every frame: sorting or building the tree of every resource costs time in proportion to the group, while a
    /// frame draws the few dozen rows in view.
    pub(super) fn scm_rows(&self, provider: u64, group: &Group, root: &Path, mode: &ScmViewMode) -> Rc<Vec<TreeRow>> {
        let key = RowsKey { revision: group.revision, tree: mode.tree, sort_key: &mode.sort_key, compact: mode.compact, root: if mode.tree { root } else { Path::new("") } };
        self.scm.row_cache.borrow_mut().rows((provider, group.handle), &key, || {
            if !mode.tree {
                return list_rows(&group.resources, &mode.sort_key);
            }
            let paths: Vec<PathBuf> = group.resources.iter().map(resource_path).collect();
            tree_rows(root, &paths, mode.compact, &|_| false)
        })
    }
}

/// What the rows of a group come from: they stay as built while all of it is the same.
struct RowsKey<'a> {
    revision: u64,
    tree: bool,
    sort_key: &'a str,
    compact: bool,
    root: &'a Path,
}

struct CachedRows {
    revision: u64,
    tree: bool,
    sort_key: String,
    compact: bool,
    root: PathBuf,
    rows: Rc<Vec<TreeRow>>,
}

impl CachedRows {
    fn matches(&self, key: &RowsKey) -> bool {
        (self.revision, self.tree, self.compact) == (key.revision, key.tree, key.compact) && self.sort_key == key.sort_key && self.root == key.root
    }
}

/// The rows of each group as `ScmView` last built them, by provider and group handle.
#[derive(Default)]
pub struct RowCache {
    groups: HashMap<(u64, u64), CachedRows>,
}

impl RowCache {
    /// The rows cached for `group` when they come from `key`, else what `build` returns, which is then cached.
    fn rows(&mut self, group: (u64, u64), key: &RowsKey, build: impl FnOnce() -> Vec<TreeRow>) -> Rc<Vec<TreeRow>> {
        if let Some(cached) = self.groups.get(&group).filter(|cached| cached.matches(key)) {
            return cached.rows.clone();
        }
        let rows = Rc::new(build());
        let cached = CachedRows { revision: key.revision, tree: key.tree, sort_key: key.sort_key.to_string(), compact: key.compact, root: key.root.to_path_buf(), rows: rows.clone() };
        self.groups.insert(group, cached);
        rows
    }

    /// Drops the rows of the groups `shown` rejects, so those of an unregistered or hidden repository do not stay.
    pub(super) fn retain(&mut self, shown: impl Fn(u64, u64) -> bool) {
        self.groups.retain(|(provider, group), _| shown(*provider, *group));
    }
}

/// The rows of a fully expanded `rows` that show when the folders `collapsed` is true for hide their children: the
/// deeper rows that follow such a folder. The same rows as `tree_rows` builds with the folders collapsed.
pub fn visible_rows<'a>(rows: &'a [TreeRow], collapsed: &'a dyn Fn(&Path) -> bool) -> impl Iterator<Item = &'a TreeRow> {
    let mut hidden_below: Option<usize> = None;
    rows.iter().filter(move |row| {
        let (TreeRow::Folder { depth, .. } | TreeRow::Resource { depth, .. }) = row;
        if let Some(folder_depth) = hidden_below {
            if *depth > folder_depth {
                return false;
            }
            hidden_below = None;
        }
        if let TreeRow::Folder { path, .. } = row
            && collapsed(path)
        {
            hidden_below = Some(*depth);
        }
        true
    })
}

fn resource_path(resource: &Resource) -> PathBuf {
    super::host_requests::uri_parts(&resource.uri).map(|(_, path)| path).unwrap_or_default()
}

/// `ResourceTree.collect` of the folder at `folder`: its resources depth first, each node's children in the order
/// they were added.
pub fn folder_resources(folder: &Path, paths: &[PathBuf]) -> Vec<usize> {
    let inside: Vec<(usize, Vec<String>)> = paths
        .iter()
        .enumerate()
        .filter_map(|(index, path)| path.strip_prefix(folder).ok().map(|relative| (index, relative.components().map(|part| part.as_os_str().to_string_lossy().into_owned()).collect())))
        .collect();
    // A resource at the folder's own path is the node's element, collected before its children.
    let mut resources: Vec<usize> = inside.iter().filter(|(_, parts)| parts.is_empty()).map(|(index, _)| *index).collect();
    collect(&inside.iter().filter(|(_, parts)| !parts.is_empty()).map(|(index, parts)| (*index, parts.as_slice())).collect::<Vec<_>>(), &mut resources);
    resources
}

fn collect(nodes: &[(usize, &[String])], resources: &mut Vec<usize>) {
    let mut names: Vec<&String> = Vec::new();
    for (_, parts) in nodes {
        if !names.contains(&&parts[0]) {
            names.push(&parts[0]);
        }
    }
    for name in names {
        let mut deeper = Vec::new();
        for (index, parts) in nodes.iter().filter(|(_, parts)| parts[0] == *name) {
            match parts.len() {
                1 => resources.push(*index),
                _ => deeper.push((*index, &parts[1..])),
            }
        }
        collect(&deeper, resources);
    }
}

/// `SCMTreeSorter` in list mode.
pub fn list_rows(resources: &[Resource], sort_key: &str) -> Vec<TreeRow> {
    let paths: Vec<PathBuf> = resources.iter().map(resource_path).collect();
    let mut order: Vec<usize> = (0..resources.len()).collect();
    order.sort_by(|&a, &b| {
        let name = |index: usize| paths[index].file_name().unwrap_or_default().to_string_lossy();
        if sort_key == "name" {
            return compare_file_names(&name(a), &name(b));
        }
        if sort_key == "status" && resources[a].tooltip != resources[b].tooltip {
            return resources[a].tooltip.cmp(&resources[b].tooltip);
        }
        compare_paths(&paths[a].to_string_lossy(), &paths[b].to_string_lossy())
    });
    order.into_iter().map(|index| TreeRow::Resource { index, depth: 0 }).collect()
}

/// A `ResourceTree` folder: its child folders by name and its resources.
#[derive(Default)]
struct Folder {
    folders: Vec<(String, Folder)>,
    resources: Vec<usize>,
}

/// `ResourceTree` of the resources at `paths` under `root`, then the rows of a compressible tree, folders first by name.
pub fn tree_rows(root: &Path, paths: &[PathBuf], compact: bool, collapsed: &dyn Fn(&Path) -> bool) -> Vec<TreeRow> {
    let mut top = Folder::default();
    for (index, path) in paths.iter().enumerate() {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let mut folder = &mut top;
        let parts: Vec<String> = relative.parent().into_iter().flat_map(|parent| parent.components()).map(|part| part.as_os_str().to_string_lossy().into_owned()).collect();
        for part in parts {
            let position = match folder.folders.iter().position(|(name, _)| *name == part) {
                Some(position) => position,
                None => {
                    folder.folders.push((part, Folder::default()));
                    folder.folders.len() - 1
                }
            };
            folder = &mut folder.folders[position].1;
        }
        folder.resources.push(index);
    }
    let mut rows = Vec::new();
    push_children(&top, PathBuf::new(), 0, paths, compact, collapsed, &mut rows);
    rows
}

fn push_children(folder: &Folder, path: PathBuf, depth: usize, paths: &[PathBuf], compact: bool, collapsed: &dyn Fn(&Path) -> bool, rows: &mut Vec<TreeRow>) {
    let mut folders: Vec<&(String, Folder)> = folder.folders.iter().collect();
    folders.sort_by(|a, b| compare_file_names(&a.0, &b.0));
    for (name, child) in folders {
        let mut label = name.clone();
        let mut child_path = path.join(name);
        let mut node = child;
        // compressedObjectTreeModel.ts: a folder whose only child is a folder joins it.
        while compact && node.resources.is_empty() && node.folders.len() == 1 {
            let (next_name, next) = &node.folders[0];
            label = format!("{label}/{next_name}");
            child_path = child_path.join(next_name);
            node = next;
        }
        rows.push(TreeRow::Folder { path: child_path.clone(), label, depth });
        if !collapsed(&child_path) {
            push_children(node, child_path, depth + 1, paths, compact, collapsed, rows);
        }
    }
    let mut files = folder.resources.clone();
    files.sort_by(|&a, &b| {
        let name = |index: usize| paths[index].file_name().unwrap_or_default().to_string_lossy().into_owned();
        compare_file_names(&name(a), &name(b))
    });
    rows.extend(files.into_iter().map(|index| TreeRow::Resource { index, depth }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resources(paths: &[&str]) -> Vec<Resource> {
        paths.iter().map(|path| Resource { uri: json!({ "scheme": "file", "path": format!("/r/{path}") }), ..Resource::default() }).collect()
    }

    #[test]
    fn the_tree_puts_folders_first_and_compresses_single_folders() {
        let resources = resources(&["b.txt", "src/deep/x.ts", "a.txt", "lib/one.ts", "lib/sub/two.ts"]);
        let paths: Vec<PathBuf> = resources.iter().map(resource_path).collect();
        let rows = tree_rows(Path::new("/r"), &paths, true, &|_| false);
        assert_eq!(
            rows,
            vec![
                TreeRow::Folder { path: "lib".into(), label: "lib".into(), depth: 0 },
                TreeRow::Folder { path: "lib/sub".into(), label: "sub".into(), depth: 1 },
                TreeRow::Resource { index: 4, depth: 2 },
                TreeRow::Resource { index: 3, depth: 1 },
                TreeRow::Folder { path: "src/deep".into(), label: "src/deep".into(), depth: 0 },
                TreeRow::Resource { index: 1, depth: 1 },
                TreeRow::Resource { index: 2, depth: 0 },
                TreeRow::Resource { index: 0, depth: 0 },
            ]
        );
        let collapsed = tree_rows(Path::new("/r"), &paths, true, &|path| path == Path::new("lib"));
        assert_eq!(collapsed.len(), 5);
    }

    /// resourceTree.test.ts: deleting a child does not remove a folder that has its own element.
    #[test]
    fn deleting_the_last_child_keeps_the_parent_resource() {
        let paths: Vec<_> = resources(&["a/foo", "a/foo/x/file.txt", "b/bar.txt"]).iter().map(resource_path).collect();
        let rows = |paths: &[PathBuf]| tree_rows(Path::new("/r"), paths, false, &|_| false);
        assert!(rows(&paths).contains(&TreeRow::Resource { index: 1, depth: 3 }));
        assert_eq!(rows(&paths[..1]), [TreeRow::Folder { path: "a".into(), label: "a".into(), depth: 0 }, TreeRow::Resource { index: 0, depth: 1 }]);
    }

    /// A folder row's actions get `ResourceTree.collect` of its node: depth first in insertion order.
    #[test]
    fn a_folder_collects_its_resources_depth_first() {
        let resources = resources(&["src/b.ts", "src/deep/x.ts", "lib/one.ts", "src/a.ts", "src/deep/y.ts"]);
        let paths: Vec<PathBuf> = resources.iter().map(resource_path).collect();
        assert_eq!(folder_resources(Path::new("/r/src"), &paths), [0, 1, 4, 3]);
        assert_eq!(folder_resources(Path::new("/r/src/deep"), &paths), [1, 4]);
    }

    #[test]
    fn the_list_sorts_by_path_then_by_name() {
        let resources = resources(&["z/a.txt", "b.txt", "a/c.txt"]);
        let order = |rows: Vec<TreeRow>| rows.into_iter().map(|row| match row { TreeRow::Resource { index, .. } => index, TreeRow::Folder { .. } => usize::MAX }).collect::<Vec<_>>();
        assert_eq!(order(list_rows(&resources, "path")), [1, 2, 0]);
        assert_eq!(order(list_rows(&resources, "name")), [0, 1, 2]);
    }

    /// Every set of collapsed folders, each with and without compaction: hiding the rows under them in the fully
    /// expanded rows is `tree_rows` with those folders collapsed.
    #[test]
    fn collapsing_folders_hides_the_rows_under_them_as_the_tree_does() {
        let resources = resources(&["b.txt", "src/deep/x.ts", "src/deep/y.ts", "a.txt", "lib/one.ts", "lib/sub/two.ts", "lib/sub/more/three.ts", "lib/sub/more/four.ts", "lib/z.ts"]);
        let paths: Vec<PathBuf> = resources.iter().map(resource_path).collect();
        for compact in [true, false] {
            let expanded = tree_rows(Path::new("/r"), &paths, compact, &|_| false);
            let folders: Vec<PathBuf> = expanded.iter().filter_map(|row| if let TreeRow::Folder { path, .. } = row { Some(path.clone()) } else { None }).collect();
            assert!(folders.len() >= 4, "the fixture has nested folders: {folders:?}");
            // Each of the 2^n sets of collapsed folders.
            for set in 0..1u32 << folders.len() {
                let collapsed = |path: &Path| folders.iter().position(|folder| folder == path).is_some_and(|bit| set >> bit & 1 == 1);
                let hidden: Vec<TreeRow> = visible_rows(&expanded, &collapsed).cloned().collect();
                assert_eq!(hidden, tree_rows(Path::new("/r"), &paths, compact, &collapsed), "compact {compact}, collapsed set {set:b}");
            }
        }
    }

    #[test]
    fn the_list_shows_every_row_whatever_is_collapsed() {
        let resources = resources(&["z/a.txt", "b.txt"]);
        let rows = list_rows(&resources, "path");
        assert_eq!(visible_rows(&rows, &|_| true).count(), 2);
    }

    fn rows_key<'a>(revision: u64, tree: bool, sort_key: &'a str, root: &'a Path) -> RowsKey<'a> {
        RowsKey { revision, tree, sort_key, compact: true, root }
    }

    #[test]
    fn the_rows_are_built_again_only_when_what_they_come_from_changes() {
        let mut cache = RowCache::default();
        let builds = std::cell::Cell::new(0);
        let rows = |cache: &mut RowCache, group, key: &RowsKey| {
            cache.rows(group, key, || {
                builds.set(builds.get() + 1);
                vec![TreeRow::Resource { index: builds.get(), depth: 0 }]
            })
        };
        let root = Path::new("/r");
        let first = rows(&mut cache, (1, 1), &rows_key(1, false, "path", root));
        assert_eq!(builds.get(), 1);
        // The same state, as in every frame that follows.
        for _ in 0..100 {
            assert!(Rc::ptr_eq(&first, &rows(&mut cache, (1, 1), &rows_key(1, false, "path", root))));
        }
        assert_eq!(builds.get(), 1);
        // Another group has its own rows.
        rows(&mut cache, (1, 2), &rows_key(1, false, "path", root));
        assert_eq!(builds.get(), 2);
        // Resources that changed, the sort key, the view mode and the root each build them again.
        rows(&mut cache, (1, 1), &rows_key(2, false, "path", root));
        rows(&mut cache, (1, 1), &rows_key(2, false, "name", root));
        rows(&mut cache, (1, 1), &rows_key(2, true, "", root));
        rows(&mut cache, (1, 1), &rows_key(2, true, "", Path::new("/other")));
        assert_eq!(builds.get(), 6);
        // A group that is no longer shown is dropped, and built again when it shows.
        cache.retain(|_, group| group == 1);
        rows(&mut cache, (1, 2), &rows_key(1, false, "path", root));
        assert_eq!(builds.get(), 7);
    }
}
