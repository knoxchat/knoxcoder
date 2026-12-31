//! The Repositories view (scmRepositoriesViewPane.ts with scmRepositoryRenderer.ts): a row per repository whose
//! selection is scmViewService.ts `visibleRepositories`, the repository menus, and the `scm/repositories/title`
//! actions with the sort and selection mode toggles. In explorer mode each repository lists its artifact groups and
//! artifacts (`RepositoryTreeDataSource`, `ArtifactGroupRenderer`, `ArtifactRenderer`).

use std::collections::{HashMap, HashSet};

use gpui::{App, Bounds, ClickEvent, Context, Div, FocusHandle, Modifiers, MouseButton, MouseDownEvent, ScrollHandle, SharedString, Window, div, prelude::*, px};
use serde_json::json;

use super::Workbench;
use super::scm_view::{ROW_HEIGHT, TWISTIE};
use super::view_panes::{PaneContainer, SCM_REPOSITORIES_VIEW, ViewPane};
use crate::commands::Outcome;
use crate::menus::MenuId;
use crate::scm::{Artifact, ArtifactGroup, Provider};

pub struct RepositoriesView {
    pub(super) focus: FocusHandle,
    /// Rows whose expansion differs from `collapseByDefault`: top-level repositories start expanded, nested ones collapsed.
    toggled: HashSet<u64>,
    /// The same in explorer mode, by `RepositoryTreeIdentityProvider` id: repositories and artifact groups start
    /// collapsed, artifact folders per `collapseByDefault`.
    explorer_toggled: HashSet<String>,
    /// `scm.repositoriesViewState`'s expanded rows by tree id, which start expanded (`asTreeElement`), and whether it
    /// was stored at all.
    restored: HashSet<String>,
    pub(super) has_view_state: bool,
    /// The last answers of `provideArtifactGroups` per repository and `provideArtifacts` per repository and group.
    artifact_groups: HashMap<u64, Vec<ArtifactGroup>>,
    artifacts: HashMap<(u64, String), Vec<Artifact>>,
    /// Requests in flight by tree id, with their number: an answer to an older request is dropped.
    requests: HashMap<String, u64>,
    last_request: u64,
    /// The tree's selection by repository and tree id; `sync_scm_tree_selection` moves it to the shown repositories.
    selected: Vec<(u64, String)>,
    /// The tree's focus and selection anchor by tree id; without a focused row the focused repository's row, and
    /// `NO_ROW` after `list.clear` took the focus.
    pub(super) focused: Option<String>,
    anchor: Option<String>,
    /// The artifact row under the pointer, so its inline actions render only on hover (or selection with focus).
    hovered: Option<String>,
    scroll: ScrollHandle,
}

impl RepositoriesView {
    pub fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle().tab_stop(true),
            toggled: HashSet::new(),
            explorer_toggled: HashSet::new(),
            restored: HashSet::new(),
            has_view_state: false,
            artifact_groups: HashMap::new(),
            artifacts: HashMap::new(),
            requests: HashMap::new(),
            last_request: 0,
            selected: Vec::new(),
            focused: None,
            anchor: None,
            hovered: None,
            scroll: ScrollHandle::new(),
        }
    }

    pub(super) fn clear_session_state(&mut self) {
        self.toggled.clear();
        self.explorer_toggled.clear();
        self.artifact_groups.clear();
        self.artifacts.clear();
        self.requests.clear();
        self.selected.clear();
        self.focused = None;
        self.anchor = None;
        self.hovered = None;
    }
}

/// A row of the Repositories tree.
pub(super) enum RepositoryRow<'a> {
    Repository { provider: &'a Provider, depth: usize, expandable: bool },
    ArtifactGroup { provider: &'a Provider, group: &'a ArtifactGroup, expandable: bool },
    /// A `ResourceTree` folder of a group that `supportsFolders`, with the compressed folders below it in `label`.
    ArtifactFolder { provider: &'a Provider, group: &'a ArtifactGroup, path: String, label: String, depth: usize, expanded: bool },
    Artifact { provider: &'a Provider, group: &'a ArtifactGroup, artifact: &'a Artifact, label: String, hide_timestamp: bool, depth: usize },
}

impl RepositoryRow<'_> {
    /// `RepositoryTreeIdentityProvider.getId`.
    fn id(&self) -> String {
        match self {
            RepositoryRow::Repository { provider, .. } => repository_id(provider.handle),
            RepositoryRow::ArtifactGroup { provider, group, .. } => group_id(provider.handle, &group.id),
            RepositoryRow::ArtifactFolder { provider, group, path, .. } => folder_id(provider.handle, &group.id, path),
            RepositoryRow::Artifact { provider, group, artifact, .. } => format!("artifact:{}/{}/{}", provider.handle, group.id, artifact.id),
        }
    }
}

/// A tree row as the list commands and the selection see it; `expanded` is none for a row that cannot expand.
struct TreeKey {
    id: String,
    handle: u64,
    kind: RowKind,
    depth: usize,
    expanded: Option<bool>,
}

#[derive(PartialEq)]
enum RowKind {
    Repository,
    ArtifactGroup(String),
    ArtifactFolder,
    Artifact,
}

/// listWidget.ts `changeSelection` with Shift: the range from the anchor to the clicked row, in place of the run of
/// selected rows the anchor is in.
fn range_selection(selection: &[usize], anchor: usize, clicked: usize) -> Vec<usize> {
    let selected = |index: usize| index == anchor || selection.contains(&index);
    let first = (0..=anchor).rev().take_while(|index| selected(*index)).last().unwrap_or(anchor);
    let last = (anchor..).take_while(|index| selected(*index)).last().unwrap_or(anchor);
    let mut result: Vec<usize> = selection.iter().copied().filter(|index| !(first..=last).contains(index)).collect();
    result.extend(anchor.min(clicked)..=anchor.max(clicked));
    result.sort_unstable();
    result.dedup();
    result
}

const NO_ROW: &str = "";
const VIEW_STATE_KEY: &str = "scm.repositoriesViewState";

fn repository_id(handle: u64) -> String {
    format!("repo:{handle}")
}

fn group_id(handle: u64, group: &str) -> String {
    format!("artifactGroup:{handle}/{group}")
}

fn folder_id(handle: u64, group: &str, path: &str) -> String {
    format!("artifactFolder:{handle}/{group}/{path}")
}

/// A `ResourceTree` node of an artifact name split at `/`: children in insertion order.
#[derive(Default)]
struct ArtifactNode<'a> {
    name: &'a str,
    artifact: Option<usize>,
    children: Vec<ArtifactNode<'a>>,
}

impl ArtifactNode<'_> {
    /// `getChildren` of a folder: a node with an artifact and no children is the artifact.
    fn is_folder(&self) -> bool {
        self.artifact.is_none() || !self.children.is_empty()
    }
}

/// One artifact group's answer while its rows are built.
struct ArtifactTree<'a> {
    provider: &'a Provider,
    group: &'a ArtifactGroup,
    artifacts: &'a [Artifact],
    hidden_timestamps: Vec<bool>,
}

/// `hideTimestamp`: an artifact whose `fromNow` is the one before it, in a group with folders only when both are
/// in the same folder (the id up to its last `/`).
fn hidden_timestamps(artifacts: &[Artifact], supports_folders: bool) -> Vec<bool> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_millis() as i64);
    let folder = |id: &str| id.rfind('/').filter(|&slash| slash > 0).map_or(id, |slash| &id[..slash]).to_string();
    let mut hidden = vec![false];
    for pair in artifacts.windows(2) {
        let [previous, artifact] = pair else { unreachable!() };
        let same_time = match (previous.timestamp, artifact.timestamp) {
            (Some(previous), Some(timestamp)) => crate::timeline::from_now(previous, now) == crate::timeline::from_now(timestamp, now),
            _ => false,
        };
        hidden.push(same_time && (!supports_folders || folder(&previous.id) == folder(&artifact.id)));
    }
    hidden.truncate(artifacts.len());
    hidden
}

impl Workbench {
    pub(super) fn register_scm_repositories_commands(&mut self) {
        for key in ["discoveryTime", "name", "path"] {
            // `toggleSortKey`
            self.commands.register(format!("workbench.scm.action.repositories.setSortKey.{key}"), move |workbench, _, _, cx| {
                workbench.scm.sort_key = Some(key);
                cx.notify();
                Outcome::done()
            });
        }
        for mode in ["single", "multiple"] {
            // `toggleSelectionMode`
            self.commands.register(format!("workbench.scm.action.repositories.setSelectionMode.{mode}"), move |workbench, _, _, cx| {
                workbench.update_setting("scm.repositories.selectionMode", json!(mode));
                workbench.scm_selection_mode_changed();
                workbench.scm_explorer_changed(cx);
                cx.notify();
                Outcome::done()
            });
        }
        self.commands.register("workbench.scm.repositories.focus", |workbench, _, window, cx| {
            if workbench.view_hidden("scm", SCM_REPOSITORIES_VIEW) {
                workbench.toggle_view_visibility("scm", SCM_REPOSITORIES_VIEW, cx);
            }
            if workbench.open_moved_view(SCM_REPOSITORIES_VIEW, cx) {
                return Outcome::done();
            }
            workbench.side_bar_view = super::search_view::SideBarView::Scm;
            workbench.set_part_hidden(super::layout::Part::SideBar, false, cx);
            workbench.expand_pane(PaneContainer::Scm, SCM_REPOSITORIES_VIEW, cx);
            window.focus(&workbench.scm.repositories.focus.clone(), cx);
            Outcome::done()
        });
    }

    /// scmViewPane.ts `RepositoryVisibilityAction` per repository in `Menus.Repositories`, rebuilt as repositories come
    /// and go; `scmRepositoryVisible:<provider id>` keys come from `scm_view_context`.
    pub(super) fn sync_scm_repository_menus(&mut self) {
        let prefix = "workbench.scm.action.toggleRepositoryVisibility.";
        self.menus.retain(|item| item.menu != MenuId::ScmRepositories || !matches!(&item.entry, crate::menus::Entry::Command { id, .. } if id.starts_with(prefix)));
        let repositories: Vec<(u64, String)> = self.scm.model.providers.iter().map(|provider| (provider.handle, self.scm_repository_name(provider))).collect();
        for (handle, name) in repositories {
            let id = format!("{prefix}scm{handle}");
            if self.commands.get(&id).is_none() {
                self.commands.register(id.clone(), move |workbench, _, _, cx| {
                    workbench.toggle_scm_repository_visibility(handle);
                    cx.notify();
                    Outcome::done()
                });
            }
            let precondition = crate::contextkey::Expr::deserialize(&format!("scmRepositoryVisibleCount != 1 || scmRepositoryVisible:scm{handle} == false"));
            let toggled = crate::contextkey::Expr::deserialize(&format!("scmRepositoryVisible:scm{handle} == true"));
            let entry = crate::menus::Entry::Command { id, precondition, toggled: crate::menus::Toggled::when(toggled), alt: None };
            self.menus.push(crate::menus::MenuItem { menu: MenuId::ScmRepositories, entry, title: name, group: "0_repositories".into(), order: 0., when: None });
        }
    }

    /// scmViewService.ts `toggleVisibility`.
    fn toggle_scm_repository_visibility(&mut self, handle: u64) {
        let mut visible = self.scm.visible.clone();
        match visible.iter().position(|shown| *shown == handle) {
            Some(index) => drop(visible.remove(index)),
            None if self.scm_single_selection() => visible = vec![handle],
            None => visible.push(handle),
        }
        self.set_visible_scm_repositories(visible);
    }

    pub(super) fn scm_repositories_pane(&self, window: &Window, cx: &mut Context<Self>) -> ViewPane {
        let foreground = self.foreground_or("sideBarSectionHeader.foreground");
        let base_context = self.key_context(window);
        let mut context = base_context.clone();
        self.scm_view_context(&mut context);
        context.insert("view".into(), json!(SCM_REPOSITORIES_VIEW));
        let inline = self.inline_actions(MenuId::ScmSourceControlTitle, Some(SCM_REPOSITORIES_VIEW), &context, Vec::new(), foreground, cx).gap(px(2.));
        let more = self.more_actions_button("scm-repositories-title-more", SCM_REPOSITORIES_VIEW, MenuId::ScmSourceControlTitle, context, Vec::new(), foreground, cx);
        let actions = div().flex().items_center().gap(px(2.)).child(inline).child(self.action_bar_item(SCM_REPOSITORIES_VIEW, "more", more, cx));
        let focused = self.scm.repositories.focus.is_focused(window);
        let repositories = self.scm_repositories();
        let tree = self.scm_repository_tree_from(&repositories);
        let depths = tree.iter().map(|row| match row {
            RepositoryRow::Repository { depth, .. } | RepositoryRow::ArtifactFolder { depth, .. } | RepositoryRow::Artifact { depth, .. } => depth + 1,
            RepositoryRow::ArtifactGroup { .. } => 2,
        });
        let focus = self.scm_tree_focus();
        let active: Vec<usize> = tree.iter().enumerate().filter(|(_, row)| self.scm_tree_row_selected(&row.id()) || focus.as_deref() == Some(&row.id())).map(|(index, _)| index).collect();
        let group = SharedString::from("scm-repositories");
        let guides = self.tree_guides_in_group(group.clone(), depths.collect(), &active);
        let inset = self.pane_row_inset();
        let scroll_top = -f32::from(self.scm.repositories.scroll.offset().y);
        let view = scroll_top - 110.0..scroll_top + f32::from(window.viewport_size().height);
        let space = |height: f32| div().h(px(height)).flex_none().into_any_element();
        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let mut out_of_view = 0.;
        for (index, row) in tree.into_iter().enumerate() {
            let top = index as f32 * ROW_HEIGHT;
            if top + ROW_HEIGHT <= view.start || top >= view.end {
                out_of_view += ROW_HEIGHT;
                continue;
            }
            if out_of_view > 0. {
                rows.push(space(std::mem::take(&mut out_of_view)));
            }
            let row = match row {
                RepositoryRow::Repository { provider, depth, expandable } => self.scm_repositories_row(provider, &repositories, depth, expandable, focused, &base_context, cx),
                row => self.scm_artifact_row(row, focused, &base_context, cx),
            };
            // modernUI padding.css: the rows sit `pane_row_inset` in from the pane's edges, the guides from the row.
            rows.push(div().relative().mx(px(inset)).child(row).children(guides.row(index, 0.)).into_any_element());
        }
        if out_of_view > 0. {
            rows.push(space(out_of_view));
        }
        let list = div().id("scm-repositories").debug_selector(|| "scm-repositories".into()).group(group).track_focus(&self.scm.repositories.focus).children(rows);
        let body = self.scrollable("scm-repositories", Some(&self.scm.repositories.scroll), list, cx).flex_1().into_any_element();
        ViewPane { id: SCM_REPOSITORIES_VIEW, title: "Repositories".into(), description: None, actions: Some(actions.into_any_element()), draws_more: true, show_actions: focused, body }
    }

    /// `updateBodySize`: `scm.repositories.visible` rows (0: no limit), 120 and up in explorer mode.
    pub(super) fn limit_scm_repositories_pane(&mut self) {
        let rows = self.scm_repository_tree().len() as f32;
        let visible = self.setting("scm.repositories.visible").as_u64().unwrap_or(10) as f32;
        let empty = self.scm.model.providers.is_empty();
        let (minimum, maximum) = match self.scm_explorer_enabled() {
            true => (120., f32::INFINITY),
            false if visible == 0. => (ROW_HEIGHT, f32::INFINITY),
            false => {
                let size = rows.min(visible) * ROW_HEIGHT;
                (size, if empty { f32::INFINITY } else { size })
            }
        };
        let Some(view) = self.panes_mut(PaneContainer::Scm).view.as_mut() else { return };
        let Some(index) = view.ids().iter().position(|&id| id == SCM_REPOSITORIES_VIEW) else { return };
        view.set_body_limits(index, minimum, maximum);
    }

    /// `RepositoryTreeDataSource`: each repository under its parent, expanded per `collapseByDefault`; in explorer mode
    /// the top-level repositories each followed by its children, with their artifact groups and artifacts.
    pub(super) fn scm_repository_tree(&self) -> Vec<RepositoryRow<'_>> {
        let repositories = self.scm_repositories();
        self.scm_repository_tree_from(&repositories)
    }

    fn scm_repository_tree_from<'a>(&'a self, repositories: &[&'a Provider]) -> Vec<RepositoryRow<'a>> {
        let top_level = |provider: &&&Provider| provider.parent.is_none_or(|parent| !repositories.iter().any(|other| other.handle == parent));
        let mut rows = Vec::new();
        if self.scm_explorer_enabled() {
            for parent in repositories.iter().filter(top_level) {
                self.push_explorer_rows(parent, &mut rows);
                for child in repositories.iter().filter(|child| child.parent == Some(parent.handle)) {
                    self.push_explorer_rows(child, &mut rows);
                }
            }
            return rows;
        }
        let mut stack: Vec<(&Provider, usize)> = repositories.iter().filter(top_level).rev().map(|provider| (*provider, 0)).collect();
        while let Some((provider, depth)) = stack.pop() {
            let children: Vec<&Provider> = repositories.iter().filter(|child| child.parent == Some(provider.handle)).copied().collect();
            rows.push(RepositoryRow::Repository { provider, depth, expandable: !children.is_empty() });
            if self.scm_repository_expanded(provider.handle, depth) {
                stack.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
            }
        }
        rows
    }

    /// A repository in explorer mode, its artifact groups once loaded and expanded, and their artifacts.
    fn push_explorer_rows<'a>(&'a self, provider: &'a Provider, rows: &mut Vec<RepositoryRow<'a>>) {
        let view = &self.scm.repositories;
        let groups = view.artifact_groups.get(&provider.handle);
        let expandable = provider.has_artifact_provider && groups.is_none_or(|groups| !groups.is_empty());
        rows.push(RepositoryRow::Repository { provider, depth: 0, expandable });
        if !expandable || !view.explorer_toggled.contains(&repository_id(provider.handle)) {
            return;
        }
        for group in groups.into_iter().flatten() {
            let artifacts = view.artifacts.get(&(provider.handle, group.id.clone()));
            let expandable = artifacts.is_none_or(|artifacts| !artifacts.is_empty());
            rows.push(RepositoryRow::ArtifactGroup { provider, group, expandable });
            if !expandable || !view.explorer_toggled.contains(&group_id(provider.handle, &group.id)) {
                continue;
            }
            let Some(artifacts) = artifacts else { continue };
            let hidden_timestamps = hidden_timestamps(artifacts, group.supports_folders);
            if !group.supports_folders {
                for (artifact, &hide_timestamp) in artifacts.iter().zip(&hidden_timestamps) {
                    rows.push(RepositoryRow::Artifact { provider, group, artifact, label: artifact.name.clone(), hide_timestamp, depth: 2 });
                }
                continue;
            }
            let mut root = ArtifactNode::default();
            for (index, artifact) in artifacts.iter().enumerate() {
                let mut node = &mut root;
                for name in artifact.name.split('/').filter(|name| !name.is_empty()) {
                    let position = match node.children.iter().position(|child| child.name == name) {
                        Some(position) => position,
                        None => {
                            node.children.push(ArtifactNode { name, ..Default::default() });
                            node.children.len() - 1
                        }
                    };
                    node = &mut node.children[position];
                }
                node.artifact = Some(index);
            }
            let tree = ArtifactTree { provider, group, artifacts, hidden_timestamps };
            self.push_artifact_nodes(&tree, &root.children, "", 2, true, rows);
        }
    }

    /// The children of an artifact folder; a folder takes in a single folder child of one child
    /// (compressedObjectTreeModel.ts `compress` with `RepositoriesTreeCompressionDelegate`).
    fn push_artifact_nodes<'a>(&self, tree: &ArtifactTree<'a>, nodes: &[ArtifactNode], parent: &str, depth: usize, top: bool, rows: &mut Vec<RepositoryRow<'a>>) {
        let (provider, group) = (tree.provider, tree.group);
        for node in nodes {
            // `getChildren`: the group's own children are `node.element ?? node`, a folder's an artifact without children.
            let artifact = match top {
                true => node.artifact,
                false => node.artifact.filter(|_| !node.is_folder()),
            };
            if let Some(index) = artifact {
                let artifact = &tree.artifacts[index];
                let label = artifact.name.rsplit('/').next().unwrap_or(&artifact.name).to_string();
                rows.push(RepositoryRow::Artifact { provider, group, artifact, label, hide_timestamp: tree.hidden_timestamps[index], depth });
                continue;
            }
            let mut last = node;
            let mut path = format!("{parent}{}", node.name);
            while let [child] = last.children.as_slice()
                && child.is_folder()
                && child.children.len() == 1
            {
                last = child;
                path = format!("{path}/{}", child.name);
            }
            // `renderCompressedElements` labels a compressed folder with its whole path.
            let label = if std::ptr::eq(last, node) { node.name.to_string() } else { path.clone() };
            // `collapseByDefault`: a folder whose one child is a folder without an artifact starts expanded.
            let folder_child = matches!(last.children.as_slice(), [child] if child.artifact.is_none());
            let id = folder_id(provider.handle, &group.id, &path);
            let view = &self.scm.repositories;
            let expanded = (folder_child || view.restored.contains(&id)) != view.explorer_toggled.contains(&id);
            rows.push(RepositoryRow::ArtifactFolder { provider, group, path: path.clone(), label, depth, expanded });
            if expanded {
                self.push_artifact_nodes(tree, &last.children, &format!("{path}/"), depth + 1, false, rows);
            }
        }
    }

    fn scm_repository_expanded(&self, handle: u64, depth: usize) -> bool {
        match self.scm_explorer_enabled() {
            true => self.scm.repositories.explorer_toggled.contains(&repository_id(handle)),
            false => (depth == 0 || self.scm.repositories.restored.contains(&repository_id(handle))) != self.scm.repositories.toggled.contains(&handle),
        }
    }

    /// `RepositoryRenderer` with `MenuId.SCMSourceControlInline`: selected while shown in the Changes view.
    fn scm_repositories_row(&self, provider: &Provider, repositories: &[&Provider], depth: usize, expandable: bool, list_focused: bool, base_context: &crate::contextkey::KeyContext, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let handle = provider.handle;
        let id = repository_id(handle);
        let selected = self.scm_tree_row_selected(&id);
        let (selection, selection_foreground) = match list_focused {
            true => (self.color("list.activeSelectionBackground"), self.theme.color("list.activeSelectionForeground")),
            false => (self.color("list.inactiveSelectionBackground"), self.theme.color("list.inactiveSelectionForeground")),
        };
        let foreground = match selected {
            true => selection_foreground.unwrap_or(self.foreground_or("sideBar.foreground")),
            false => self.foreground_or("sideBar.foreground"),
        };
        let outline = self.scm_tree_focus_outline(&id, list_focused);
        let twistie = match expandable {
            true => self.icon(if self.scm_repository_expanded(handle, depth) { "chevron-down" } else { "chevron-right" }, TWISTIE, 16., foreground),
            false => div().w(px(TWISTIE)).flex_none(),
        };
        div()
            .id(gpui::SharedString::from(format!("scm-repositories-row-{handle}")))
            .debug_selector(move || format!("scm-repositories-row-{handle}"))
            .relative()
            .h(px(ROW_HEIGHT))
            .rounded(px(4.))
            // abstractTree.ts: `DefaultIndent` (8) + (depth - 1) * indent, its depth counting from 1; the twistie's 6px
            // padding-right with its translateX(3px) puts the contents 3px after the chevron. modernUI padding.css: 4px right.
            .pl(px(11. + depth as f32 * self.tree_indent()))
            .pr(px(4.))
            .flex()
            .items_center()
            .cursor_pointer()
            .text_color(foreground)
            .when(selected, |row| row.bg(selection))
            .when(!selected, |row| row.hover(|row| row.bg(self.color("list.hoverBackground"))))
            .children(outline.map(|outline| div().absolute().inset_0().rounded(px(4.)).border_1().border_color(outline)))
            .child(twistie.id(("scm-repositories-twistie", handle)).mr(px(3.)).on_click(cx.listener(move |workbench, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                workbench.toggle_scm_tree_row(handle, None, repository_id(handle), cx);
                cx.notify();
            })))
            .children(self.scm_repository_parts(provider, repositories, MenuId::ScmSourceControlInline, std::rc::Rc::new(Self::scm_repository_context_from(base_context, provider)), gpui::FontWeight::NORMAL, foreground, cx))
            .on_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| {
                window.focus(&workbench.scm.repositories.focus.clone(), cx);
                workbench.click_scm_tree_row(&repository_id(handle), event.modifiers());
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                let selection = workbench.scm.visible.clone();
                workbench.show_scm_source_control_menu(handle, selection, event.position, window, cx);
            }))
    }

    /// `ArtifactGroupRenderer` and `ArtifactRenderer`: the icon, the name and description, the artifact's time since
    /// (a line in place of one equal to the row above's until hovered), and the inline actions on hover or selection.
    fn scm_artifact_row(&self, row: RepositoryRow, list_focused: bool, base_context: &crate::contextkey::KeyContext, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let (provider, group, depth) = match &row {
            RepositoryRow::Repository { .. } => unreachable!("repository rows are `scm_repositories_row`"),
            RepositoryRow::ArtifactGroup { provider, group, .. } => (*provider, *group, 1),
            RepositoryRow::ArtifactFolder { provider, group, depth, .. } | RepositoryRow::Artifact { provider, group, depth, .. } => (*provider, *group, *depth),
        };
        let id = row.id();
        let handle = provider.handle;
        let selected = self.scm_tree_row_selected(&id);
        let outline = self.scm_tree_focus_outline(&id, list_focused);
        let (selection, selection_foreground) = match list_focused {
            true => (self.color("list.activeSelectionBackground"), self.theme.color("list.activeSelectionForeground")),
            false => (self.color("list.inactiveSelectionBackground"), self.theme.color("list.inactiveSelectionForeground")),
        };
        let foreground = match selected {
            true => selection_foreground.unwrap_or(self.foreground_or("sideBar.foreground")),
            false => self.foreground_or("sideBar.foreground"),
        };
        let (expandable, expanded) = match &row {
            RepositoryRow::ArtifactGroup { expandable, .. } => (*expandable, self.scm.repositories.explorer_toggled.contains(&id)),
            RepositoryRow::ArtifactFolder { expanded, .. } => (true, *expanded),
            _ => (false, false),
        };
        let twistie = match expandable {
            true => self.icon(if expanded { "chevron-down" } else { "chevron-right" }, TWISTIE, 16., foreground),
            false => div().w(px(TWISTIE)).flex_none(),
        };
        let mut context = Self::scm_context_from(base_context, provider, None, None);
        let (icon, label, description, timestamp, menu, args) = match &row {
            RepositoryRow::ArtifactGroup { group, .. } => {
                context.insert("scmArtifactGroup".into(), json!(group.id));
                (group.icon.clone(), group.name.clone(), None, None, Some(MenuId::ScmArtifactGroupContext), vec![Self::provider_arg(provider), group.dto.clone()])
            }
            RepositoryRow::ArtifactFolder { label, .. } => (Some("folder".to_string()), label.clone(), None, None, None, Vec::new()),
            RepositoryRow::Artifact { artifact, label, hide_timestamp, .. } => {
                context.insert("scmArtifactGroupId".into(), json!(group.id));
                context.insert("scmArtifactIsHistoryItemRef".into(), json!(provider.history_item_ref.as_ref().is_some_and(|reference| reference["id"].as_str() == Some(&artifact.id))));
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_millis() as i64);
                let timestamp = artifact.timestamp.map(|timestamp| crate::timeline::from_now(timestamp, now)).unwrap_or_default();
                let icon = artifact.icon.clone().or(group.icon.clone());
                (icon, label.clone(), artifact.description.clone(), Some((timestamp, *hide_timestamp)), Some(MenuId::ScmArtifactContext), vec![Self::provider_arg(provider), artifact.dto.clone()])
            }
            RepositoryRow::Repository { .. } => unreachable!(),
        };
        let row_id = SharedString::from(format!("scm-repositories-{id}"));
        let hovered = self.scm.repositories.hovered.as_deref() == Some(id.as_str());
        // scm.css `.actions` is `display: none` until the row is hovered or selected with the list focused; hidden
        // actions take no width so the timestamp column stays aligned.
        let actions = menu.filter(|_| hovered || (selected && list_focused)).map(|menu| self.inline_actions(menu, None, &context, args.clone(), foreground, cx).flex_none());
        let hover_id = id.clone();
        let timestamp = timestamp.map(|(timestamp, duplicate)| {
            let container = div().flex_none().ml(px(2.)).mr(px(4.));
            match duplicate {
                // scm.css: the focused row keeps its focus class even when the list loses keyboard focus.
                true => container
                    .min_w(px(6.))
                    .h(px(ROW_HEIGHT))
                    .when(!selected && self.scm.repositories.focused.as_deref() != Some(id.as_str()), |line| {
                        line.border_l_1().border_color(foreground).debug_selector(|| "scm-duplicate-timestamp-bar".into())
                    })
                    .opacity(0.25)
                    .group_hover(row_id.clone(), |line| line.border_l_0().opacity(0.5))
                    .child(div().invisible().group_hover(row_id.clone(), |time| time.visible()).child(timestamp)),
                false => container.opacity(0.5).child(timestamp),
            }
        });
        let toggle_id = id.clone();
        let toggle_group = matches!(row, RepositoryRow::ArtifactGroup { .. }).then(|| group.id.clone());
        // `onTreeDidOpen` runs the command with the repository and the artifact, not the command's own arguments.
        let command = match &row {
            RepositoryRow::Artifact { artifact, .. } => artifact.command.as_ref().and_then(|command| command["id"].as_str()).map(str::to_string),
            _ => None,
        };
        let select_id = id.clone();
        let menu_context = context.clone();
        let menu_args = args.clone();
        div()
            .id(row_id.clone())
            .group(row_id.clone())
            .on_hover(cx.listener(move |workbench, hovered: &bool, _, cx| workbench.scm_artifact_row_hover(hover_id.clone(), hovered, cx)))
            .relative()
            .h(px(ROW_HEIGHT))
            .rounded(px(4.))
            // abstractTree.ts: `DefaultIndent` (8) + (depth - 1) * indent, its depth counting from 1; the twistie's 6px
            // padding-right with its translateX(3px) puts the contents 3px after the chevron. modernUI padding.css: 4px right.
            .pl(px(11. + depth as f32 * self.tree_indent()))
            .pr(px(4.))
            .flex()
            .items_center()
            .cursor_pointer()
            .text_color(foreground)
            .when(selected, |row| row.bg(selection))
            .when(!selected, |row| row.hover(|row| row.bg(self.color("list.hoverBackground"))))
            .children(outline.map(|outline| div().absolute().inset_0().rounded(px(4.)).border_1().border_color(outline)))
            .child(twistie.id(SharedString::from(format!("scm-repositories-twistie-{id}"))).mr(px(3.)).when(expandable, |twistie| {
                twistie.on_click(cx.listener(move |workbench, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    workbench.toggle_scm_artifact_row(handle, toggle_group.clone(), toggle_id.clone(), cx);
                    cx.notify();
                }))
            }))
            .children(icon.map(|icon| self.icon(&icon, 16., 16., foreground).mr(px(2.))))
            .child(div().flex_1().min_w_0().flex().items_center().overflow_hidden().whitespace_nowrap().child(div().flex_none().child(label)).children(description.map(|description| div().min_w_0().ml(px(6.)).overflow_hidden().text_ellipsis().text_size(px(12.)).opacity(0.7).child(description))))
            .children(timestamp)
            .children(actions)
            .on_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| {
                window.focus(&workbench.scm.repositories.focus.clone(), cx);
                workbench.click_scm_tree_row(&select_id, event.modifiers());
                // workbench.list.openMode: doubleClick opens the artifact only on the second click.
                if let Some(command) = command.as_ref().filter(|_| workbench.setting("workbench.list.openMode").as_str() != Some("doubleClick") || event.click_count() >= 2) {
                    drop(workbench.execute_command(command, args.clone(), window, cx));
                }
                cx.notify();
            }))
            .when(matches!(menu, Some(MenuId::ScmArtifactContext)), |row| {
                row.on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                    // `collectContextMenuActions`: the menu without its `inline` group.
                    let actions = crate::menus::menu_group_actions(&workbench.menus, MenuId::ScmArtifactContext, &menu_context, |group| group != "inline");
                    workbench.show_context_menu_actions(actions, &menu_context, Bounds::new(event.position, Default::default()), menu_args.clone(), window, cx);
                }))
            })
    }

    /// `on_hover` of an artifact row: remembers the row under the pointer so its inline actions render.
    fn scm_artifact_row_hover(&mut self, id: String, hovered: &bool, cx: &mut Context<Self>) {
        if !Self::set_row_hover(&mut self.scm.repositories.hovered, id, *hovered) {
            return;
        }
        let part = self.scm_view_part(SCM_REPOSITORIES_VIEW, PaneContainer::Scm);
        self.notify_parts(&[super::part_view::CachedPart::Grid(part)], cx);
    }

    pub(super) fn scm_tree_row_selected(&self, id: &str) -> bool {
        self.scm.repositories.selected.iter().any(|(_, selected)| selected == id)
    }

    /// `updateTreeSelection` on `onDidChangeVisibleRepositories`: once the shown repositories differ from the
    /// selection's repositories, the selection becomes its repositories still shown and the newly shown ones.
    pub(super) fn sync_scm_tree_selection(&mut self) {
        let mut old: Vec<u64> = Vec::new();
        for (handle, _) in &self.scm.repositories.selected {
            if !old.contains(handle) {
                old.push(*handle);
            }
        }
        let visible = &self.scm.visible;
        if old.len() == visible.len() && old.iter().all(|handle| visible.contains(handle)) {
            return;
        }
        let mut selection: Vec<u64> = old.into_iter().filter(|handle| visible.contains(handle)).collect();
        for provider in self.scm_repositories() {
            if visible.contains(&provider.handle) && !selection.contains(&provider.handle) {
                selection.push(provider.handle);
            }
        }
        self.scm.repositories.selected = selection.into_iter().map(|handle| (handle, repository_id(handle))).collect();
    }

    /// The tree's focused row, else the focused repository's.
    fn scm_tree_focus(&self) -> Option<String> {
        self.scm.repositories.focused.clone().or(self.scm.focused.map(repository_id))
    }

    fn scm_tree_focus_outline(&self, id: &str, list_focused: bool) -> Option<gpui::Rgba> {
        let focused = list_focused && self.scm_tree_focus().as_deref() == Some(id);
        self.theme.color("list.focusOutline").or(self.theme.color("focusBorder")).filter(|_| focused)
    }

    /// Expands or collapses a row: a repository outside explorer mode against `collapseByDefault`, else as
    /// `toggle_scm_artifact_row`.
    fn toggle_scm_tree_row(&mut self, handle: u64, group: Option<String>, id: String, cx: &mut Context<Self>) {
        // `onTreeContentHeightChange` runs `updateTreeSelection` too.
        self.sync_scm_tree_selection();
        if id != repository_id(handle) || self.scm_explorer_enabled() {
            return self.toggle_scm_artifact_row(handle, group, id, cx);
        }
        if !self.scm.repositories.toggled.remove(&handle) {
            self.scm.repositories.toggled.insert(handle);
        }
    }

    /// Expands or collapses a repository, artifact group (`group`) or folder row; a repository or group asks for its
    /// children the first time it expands.
    pub(super) fn toggle_scm_artifact_row(&mut self, handle: u64, group: Option<String>, id: String, cx: &mut Context<Self>) {
        let view = &mut self.scm.repositories;
        if view.explorer_toggled.remove(&id) {
            return;
        }
        let folder = id.starts_with("artifactFolder:");
        view.explorer_toggled.insert(id);
        let loaded = match &group {
            _ if folder => true,
            Some(group) => view.artifacts.contains_key(&(handle, group.clone())),
            None => view.artifact_groups.contains_key(&handle),
        };
        if !loaded {
            self.load_scm_artifacts(handle, group, cx);
        }
    }

    /// `RepositoryTreeDataSource.getChildren` of a repository (no `group`) or of one of its artifact groups; a
    /// repository without an artifact provider has none.
    fn load_scm_artifacts(&mut self, handle: u64, group: Option<String>, cx: &mut Context<Self>) {
        let has_provider = self.scm.model.provider(handle).is_some_and(|provider| provider.has_artifact_provider);
        let view = &mut self.scm.repositories;
        if !has_provider {
            view.artifact_groups.insert(handle, Vec::new());
            return;
        }
        let id = match &group {
            Some(group) => group_id(handle, group),
            None => repository_id(handle),
        };
        view.last_request += 1;
        let request = view.last_request;
        view.requests.insert(id.clone(), request);
        let call = match &group {
            Some(group) => self.host.call_cancellable("ExtHostSCM", "$provideArtifacts", vec![json!(handle), json!(group)]),
            None => self.host.call_cancellable("ExtHostSCM", "$provideArtifactGroups", vec![json!(handle)]),
        };
        cx.spawn(async move |workbench, cx| {
            let answer = call.await.ok().and_then(Result::ok).unwrap_or_default();
            let _ = workbench.update(cx, |workbench, cx| {
                let view = &mut workbench.scm.repositories;
                if view.requests.get(&id) != Some(&request) {
                    return;
                }
                view.requests.remove(&id);
                let list = answer.as_array().into_iter().flatten();
                match group {
                    Some(group) => drop(view.artifacts.insert((handle, group), list.filter_map(Artifact::from_dto).collect())),
                    None => {
                        view.artifact_groups.insert(handle, list.filter_map(ArtifactGroup::from_dto).collect());
                        workbench.load_expanded_scm_artifacts(handle, cx);
                    }
                }
                workbench.limit_scm_repositories_pane();
                cx.notify();
            });
        })
        .detach();
    }

    /// `updateRepository` in explorer mode on `onDidChangeArtifacts` or a new current history item ref: the expanded
    /// repository and groups ask again, the collapsed ones when they next expand.
    pub(super) fn refresh_scm_artifacts(&mut self, handle: u64, cx: &mut Context<Self>) {
        if !self.scm_explorer_enabled() {
            return;
        }
        let view = &mut self.scm.repositories;
        let expanded = |id: String| view.explorer_toggled.contains(&id);
        let groups: Vec<String> = view.artifacts.keys().filter(|(owner, group)| *owner == handle && expanded(group_id(handle, group))).map(|(_, group)| group.clone()).collect();
        let reload_groups = view.artifact_groups.contains_key(&handle) && expanded(repository_id(handle));
        view.artifacts.retain(|(owner, group), _| *owner != handle || groups.contains(group));
        if !reload_groups {
            view.artifact_groups.remove(&handle);
            return;
        }
        self.load_scm_artifacts(handle, None, cx);
        for group in groups {
            self.load_scm_artifacts(handle, Some(group), cx);
        }
    }

    /// `refreshNode` of an expanded repository and its expanded groups in explorer mode: their children load once.
    pub(super) fn load_expanded_scm_artifacts(&mut self, handle: u64, cx: &mut Context<Self>) {
        let view = &self.scm.repositories;
        let has_provider = self.scm.model.provider(handle).is_some_and(|provider| provider.has_artifact_provider);
        if !has_provider || !self.scm_explorer_enabled() || !view.explorer_toggled.contains(&repository_id(handle)) {
            return;
        }
        let Some(groups) = view.artifact_groups.get(&handle) else {
            if !view.requests.contains_key(&repository_id(handle)) {
                self.load_scm_artifacts(handle, None, cx);
            }
            return;
        };
        let unloaded: Vec<String> = groups
            .iter()
            .map(|group| group.id.clone())
            .filter(|group| {
                let id = group_id(handle, group);
                view.explorer_toggled.contains(&id) && !view.requests.contains_key(&id) && !view.artifacts.contains_key(&(handle, group.clone()))
            })
            .collect();
        for group in unloaded {
            self.load_scm_artifacts(handle, Some(group), cx);
        }
    }

    /// The `scm.repositories.explorer` handler's and the `didFinishLoadingRepositories` autorun's `tree.expand` of a
    /// lone repository in explorer mode.
    pub(super) fn expand_lone_scm_repository(&mut self, cx: &mut Context<Self>) {
        let repositories = self.scm_repositories();
        if !self.scm_explorer_enabled() || repositories.len() != 1 {
            return;
        }
        let handle = repositories[0].handle;
        if !self.scm.repositories.explorer_toggled.contains(&repository_id(handle)) {
            self.toggle_scm_artifact_row(handle, None, repository_id(handle), cx);
        }
    }

    /// `runOnChange(explorerEnabledConfig)`: the tree's rows load again and a lone repository expands.
    pub(super) fn scm_explorer_changed(&mut self, cx: &mut Context<Self>) {
        let handles: Vec<u64> = self.scm_repositories().iter().map(|provider| provider.handle).collect();
        for handle in handles {
            self.load_expanded_scm_artifacts(handle, cx);
        }
        self.expand_lone_scm_repository(cx);
    }

    /// `storeTreeViewState` on `onWillSaveState`: the expanded rows, and in explorer mode the expanded repositories and
    /// groups under collapsed rows.
    pub(super) fn store_scm_repositories_view_state(&self) {
        let mut expanded: Vec<String> = self.scm_tree_keys().into_iter().filter(|key| key.expanded == Some(true)).map(|key| key.id).collect();
        if self.scm_explorer_enabled() {
            for id in &self.scm.repositories.explorer_toggled {
                if !id.starts_with("artifactFolder:") && !expanded.contains(id) {
                    expanded.push(id.clone());
                }
            }
        }
        self.workspace_storage.lock().unwrap().set(VIEW_STATE_KEY, json!({ "expanded": expanded }).to_string());
    }

    /// `loadTreeViewState`: a stored expanded row starts expanded, a repository or artifact group in explorer mode
    /// through `collapseByDefault`.
    pub(super) fn restore_scm_repositories_view_state(&mut self) {
        let stored = self.workspace_storage.lock().unwrap().get(VIEW_STATE_KEY).and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok());
        let view = &mut self.scm.repositories;
        view.has_view_state = stored.is_some();
        let Some(stored) = stored else { return };
        view.restored = stored["expanded"].as_array().into_iter().flatten().filter_map(|id| id.as_str()).map(String::from).collect();
        for id in &view.restored {
            if id.starts_with("repo:") || id.starts_with("artifactGroup:") {
                view.explorer_toggled.insert(id.clone());
            }
        }
    }

    /// listService.ts keys of the focused Repositories tree: `listFocus`, `listSupportsMultiselect` and the focused
    /// row's `WorkbenchTreeElement*` keys.
    pub(super) fn scm_repositories_list_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        if !self.scm.repositories.focus.is_focused(window) {
            return;
        }
        context.insert("listFocus".into(), json!(true));
        context.insert("listSupportsMultiselect".into(), json!(!self.scm_single_selection()));
        let keys = self.scm_tree_keys();
        let focused = self.scm_tree_focus();
        if !self.scm.repositories.selected.is_empty() {
            context.insert("listHasSelectionOrFocus".into(), json!(true));
        }
        let Some(index) = keys.iter().position(|key| Some(&key.id) == focused.as_ref()) else { return };
        let key = &keys[index];
        context.insert("listHasSelectionOrFocus".into(), json!(true));
        context.insert("treeElementCanCollapse".into(), json!(key.expanded == Some(true)));
        context.insert("treeElementCanExpand".into(), json!(key.expanded == Some(false)));
        context.insert("treeElementHasChild".into(), json!(keys.get(index + 1).is_some_and(|child| child.depth > key.depth)));
        context.insert("treeElementHasParent".into(), json!(crate::list_tree::parent(&keys.iter().map(|key| key.depth).collect::<Vec<_>>(), index).is_some()));
    }

    fn scm_tree_keys(&self) -> Vec<TreeKey> {
        let toggled = &self.scm.repositories.explorer_toggled;
        let mut keys = Vec::new();
        for row in self.scm_repository_tree() {
            let id = row.id();
            let (handle, kind, depth, expanded) = match row {
                RepositoryRow::Repository { provider, depth, expandable } => (provider.handle, RowKind::Repository, depth, expandable.then(|| self.scm_repository_expanded(provider.handle, depth))),
                RepositoryRow::ArtifactGroup { provider, group, expandable } => (provider.handle, RowKind::ArtifactGroup(group.id.clone()), 1, expandable.then(|| toggled.contains(&id))),
                RepositoryRow::ArtifactFolder { provider, depth, expanded, .. } => (provider.handle, RowKind::ArtifactFolder, depth, Some(expanded)),
                RepositoryRow::Artifact { provider, depth, .. } => (provider.handle, RowKind::Artifact, depth, None),
            };
            keys.push(TreeKey { id, handle, kind, depth, expanded });
        }
        keys
    }

    fn scm_tree_selection(&self, keys: &[TreeKey]) -> Vec<usize> {
        (0..keys.len()).filter(|&index| self.scm_tree_row_selected(&keys[index].id)).collect()
    }

    /// `onTreeSelectionChange`: selected repositories are the shown ones, selected artifact groups and artifacts show
    /// their repositories; a selection with a folder or with both keeps the shown repositories.
    fn select_scm_tree_rows(&mut self, keys: &[TreeKey], indices: &[usize]) {
        let rows: Vec<&TreeKey> = indices.iter().map(|&index| &keys[index]).collect();
        self.scm.repositories.selected = rows.iter().map(|row| (row.handle, row.id.clone())).collect();
        if rows.is_empty() {
            return;
        }
        let mut handles = Vec::new();
        for row in &rows {
            if !handles.contains(&row.handle) {
                handles.push(row.handle);
            }
        }
        let repositories = rows.iter().all(|row| row.kind == RowKind::Repository);
        if repositories || rows.iter().all(|row| matches!(row.kind, RowKind::ArtifactGroup(_) | RowKind::Artifact)) {
            self.set_visible_scm_repositories(handles);
        }
    }

    /// listWidget.ts `MouseController.changeSelection`: a click focuses the row and selects it alone; in `multiple`
    /// selection mode Cmd+click (Ctrl+click off macOS) adds or removes it and Shift+click selects the range from the anchor. The row's
    /// repository takes the focus once shown.
    pub(super) fn click_scm_tree_row(&mut self, id: &str, modifiers: Modifiers) {
        let keys = self.scm_tree_keys();
        let Some(index) = keys.iter().position(|key| key.id == id) else { return };
        let multiple = !self.scm_single_selection();
        let multi_select = multiple && self.list_click_mode().multi_select(modifiers);
        let mut selection = self.scm_tree_selection(&keys);
        if multiple && modifiers.shift {
            let focus = self.scm_tree_focus();
            let anchor = [&self.scm.repositories.anchor, &focus].into_iter().flatten().find_map(|id| keys.iter().position(|key| key.id == *id)).unwrap_or(index);
            self.scm.repositories.anchor = Some(keys[anchor].id.clone());
            selection = range_selection(&selection, anchor, index);
        } else {
            match selection.iter().position(|selected| *selected == index) {
                Some(position) if multi_select => drop(selection.remove(position)),
                None if multi_select => selection.push(index),
                _ => selection = vec![index],
            }
            self.scm.repositories.anchor = Some(id.to_string());
        }
        self.select_scm_tree_rows(&keys, &selection);
        self.scm.repositories.focused = Some(id.to_string());
        if self.scm.visible.contains(&keys[index].handle) {
            self.focus_scm_repository(Some(keys[index].handle));
        }
    }

    /// listCommands.ts on the Repositories tree while it has the focus; false for a command of another list.
    pub(super) fn scm_repositories_list_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.scm.repositories.focus.is_focused(window) {
            return false;
        }
        let keys = self.scm_tree_keys();
        if keys.is_empty() {
            return true;
        }
        let focused = self.scm_tree_focus();
        let focus = keys.iter().position(|key| Some(&key.id) == focused.as_ref());
        let depths: Vec<usize> = keys.iter().map(|key| key.depth).collect();
        let last = keys.len() - 1;
        let next = match id {
            "list.focusDown" | "list.focusAnyDown" => focus.map_or(0, |index| (index + 1).min(last)),
            "list.focusUp" | "list.focusAnyUp" => focus.map_or(last, |index| index.saturating_sub(1)),
            "list.focusFirst" | "list.focusAnyFirst" => 0,
            "list.focusLast" | "list.focusAnyLast" => last,
            "list.focusPageDown" | "list.focusPageUp" => {
                let scroll = &self.scm.repositories.scroll;
                let list = crate::list_tree::ListScroll { count: keys.len(), row_height: ROW_HEIGHT, viewport: f32::from(scroll.bounds().size.height), scroll_top: -f32::from(scroll.offset().y) };
                let Some((target, scroll_top)) = crate::list_tree::page_focus(list, id == "list.focusPageDown", focus) else { return true };
                scroll.set_offset(gpui::point(px(0.), px(-scroll_top)));
                target
            }
            "list.focusParent" => {
                let Some(parent) = focus.and_then(|index| crate::list_tree::parent(&depths, index)) else { return true };
                parent
            }
            // `expand` answers false for an expanded row, which then moves to its first child; `collapse` to the parent.
            "list.expand" | "list.collapse" => {
                let Some(index) = focus else { return true };
                let expand = id == "list.expand";
                match keys[index].expanded {
                    Some(expanded) if expanded != expand => {
                        self.toggle_scm_tree_key(&keys[index], cx);
                        cx.notify();
                        return true;
                    }
                    _ if expand && depths.get(index + 1).is_some_and(|child| *child > depths[index]) => index + 1,
                    _ if expand => return true,
                    _ => {
                        let Some(parent) = crate::list_tree::parent(&depths, index) else { return true };
                        parent
                    }
                }
            }
            "list.toggleExpand" if focus.is_some_and(|index| keys[index].expanded.is_some()) => {
                self.toggle_scm_tree_key(&keys[focus.expect("checked by the guard")], cx);
                cx.notify();
                return true;
            }
            // `selectElement`: `expandOnlyOnTwistieClick` keeps the row as it is, the focus becomes the selection and an
            // artifact runs its command (`onTreeDidOpen`).
            "list.select" | "list.selectAndPreserveFocus" | "list.toggleExpand" => {
                let Some(index) = focus else { return true };
                self.scm.repositories.anchor = Some(keys[index].id.clone());
                self.select_scm_tree_rows(&keys, &[index]);
                self.scm.repositories.focused = Some(keys[index].id.clone());
                self.open_scm_artifact(&keys[index], window, cx);
                cx.notify();
                return true;
            }
            "list.expandSelectionDown" | "list.expandSelectionUp" => {
                let next = match (focus, id == "list.expandSelectionDown") {
                    (None, true) => 0,
                    (None, false) => last,
                    (Some(index), true) => (index + 1).min(last),
                    (Some(index), false) => index.saturating_sub(1),
                };
                if focus == Some(next) || self.scm_single_selection() {
                    return true;
                }
                let mut selection = self.scm_tree_selection(&keys);
                crate::list_tree::expand_multi_selection(&mut selection, focus.as_ref(), &next);
                selection.sort_unstable();
                self.select_scm_tree_rows(&keys, &selection);
                next
            }
            // `list.selectAll`: the focused row's siblings and their shown descendants, with their parent once all
            // are selected.
            "list.selectAll" if !self.scm_single_selection() => {
                let selection = self.scm_tree_selection(&keys);
                let start = match focus {
                    Some(index) if !selection.contains(&index) => Some(index),
                    _ => selection.first().copied(),
                };
                let scope = start.and_then(|start| crate::list_tree::parent(&depths, start));
                let mut all: Vec<usize> = match scope {
                    Some(scope) => (scope + 1..=crate::list_tree::last_descendant(&depths, scope)).collect(),
                    None => (0..keys.len()).collect(),
                };
                if let Some(scope) = scope.filter(|_| selection.len() == all.len()) {
                    all.insert(0, scope);
                }
                self.select_scm_tree_rows(&keys, &all);
                cx.notify();
                return true;
            }
            // `setSelection` without a browser event: the shown repositories stay.
            "list.toggleSelection" => {
                let Some(index) = focus else { return true };
                let view = &mut self.scm.repositories;
                match view.selected.iter().position(|(_, id)| *id == keys[index].id) {
                    Some(position) => drop(view.selected.remove(position)),
                    None => view.selected.push((keys[index].handle, keys[index].id.clone())),
                }
                cx.notify();
                return true;
            }
            // An empty selection leaves the shown repositories; with one row or none selected the focus goes too.
            "list.clear" => {
                let view = &mut self.scm.repositories;
                if view.selected.len() <= 1 {
                    view.focused = Some(NO_ROW.into());
                }
                view.selected.clear();
                view.anchor = None;
                cx.notify();
                return true;
            }
            _ => return false,
        };
        self.focus_scm_tree_row(&keys[next], next, keys.len());
        cx.notify();
        true
    }

    /// listCommands.ts `navigate`: the row takes the focus and the anchor and scrolls into view; a repository row is
    /// the focused repository (`onTreeDidChangeFocus`).
    fn focus_scm_tree_row(&mut self, key: &TreeKey, index: usize, count: usize) {
        self.scm.repositories.focused = Some(key.id.clone());
        self.scm.repositories.anchor = Some(key.id.clone());
        let scroll = &self.scm.repositories.scroll;
        let viewport = f32::from(scroll.bounds().size.height);
        if viewport > 0.
            && let Some(scroll_top) = super::scm_view::reveal_offset(index as f32 * ROW_HEIGHT, ROW_HEIGHT, count as f32 * ROW_HEIGHT, viewport, -f32::from(scroll.offset().y))
        {
            scroll.set_offset(gpui::point(px(0.), px(-scroll_top)));
        }
        if key.kind == RowKind::Repository {
            self.focus_scm_repository(Some(key.handle));
        }
    }

    fn toggle_scm_tree_key(&mut self, key: &TreeKey, cx: &mut Context<Self>) {
        let group = match &key.kind {
            RowKind::ArtifactGroup(group) => Some(group.clone()),
            _ => None,
        };
        self.toggle_scm_tree_row(key.handle, group, key.id.clone(), cx);
    }

    /// `onTreeDidOpen`: an artifact runs its command with its repository and itself.
    fn open_scm_artifact(&mut self, key: &TreeKey, window: &mut Window, cx: &mut Context<Self>) {
        if key.kind != RowKind::Artifact {
            return;
        }
        let rows = self.scm_repository_tree();
        let Some(RepositoryRow::Artifact { provider, artifact, .. }) = rows.iter().find(|row| row.id() == key.id) else { return };
        let Some(command) = artifact.command.as_ref().and_then(|command| command["id"].as_str()).map(str::to_string) else { return };
        let args = vec![Self::provider_arg(provider), artifact.dto.clone()];
        drop(rows);
        drop(self.execute_command(&command, args, window, cx));
    }
}

