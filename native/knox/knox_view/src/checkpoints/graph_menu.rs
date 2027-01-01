// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The menus of the checkpoint graph, and the questions before what they do (`checkpointGraph.ts`).

use super::graph::{Branch, BranchFilter, Column, Graph};
use super::graph_view::{Compare, GraphView};
use crate::text::Text;

/// What the menu was opened on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuTarget {
    Columns,
    Row(String),
    File { id: String, path: String },
    Branch(String),
    Tag { id: String, tag: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    pub x: f32,
    pub y: f32,
    pub target: MenuTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    ToggleColumn(Column),
    CreateCheckpoint,
    Checkout(String),
    CherryPick(String),
    Revert(String),
    OpenWorktree(String),
    Restore {
        id: String,
        rewinds_memory: bool,
    },
    /// Opens a checkpoint, and compares it with the workspace.
    CompareWithWorkspace(String),
    /// Opens a checkpoint; the next row that is clicked is compared with it.
    PickCompared(String),
    Pin {
        id: String,
        is_pinned: bool,
    },
    Copy(String),
    ExportCheckpoint(String),
    ExportPatch(String),
    OpenDiff {
        id: String,
        path: String,
    },
    OpenDiffWithWorkspace {
        id: String,
        path: String,
    },
    OpenAtRevision {
        id: String,
        path: String,
    },
    OpenFile(String),
    CopyPath {
        path: String,
        is_absolute: bool,
    },
    SwitchBranch(String),
    DeleteBranch(String),
    Filter(BranchFilter),
    Ask(Prompt),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuEntry {
    Separator,
    Item { label_key: &'static str, detail_key: Option<&'static str>, action: MenuAction },
}

/// A question, or a name to enter, before something is done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prompt {
    Delete {
        id: String,
    },
    CreateBranch {
        base: String,
    },
    Merge {
        source: String,
        target: String,
    },
    ResetFile {
        id: String,
        path: String,
    },
    ResetWorkingTree {
        id: String,
    },
    RenameBranch {
        id: String,
        name: String,
    },
    AddTag {
        id: String,
    },
    DeleteTag {
        id: String,
        tag: String,
    },
    /// Files in conflict, or why it did not work. 2.x has the title of conflicts for both.
    Notice {
        title: &'static str,
        lines: Vec<String>,
    },
}

impl Prompt {
    pub fn title_key(&self) -> &'static str {
        match self {
            Self::Delete { .. } => "checkpointGraph.deleteTitle",
            Self::CreateBranch { .. } => "checkpointGraph.createBranchTitle",
            Self::Merge { .. } => "checkpointGraph.mergeTitle",
            Self::ResetFile { .. } => "checkpointGraph.resetFileTitle",
            Self::ResetWorkingTree { .. } => "checkpointGraph.resetWorkingTreeTitle",
            Self::RenameBranch { .. } => "checkpointGraph.renameBranchTitle",
            Self::AddTag { .. } => "checkpointGraph.addTagTitle",
            Self::DeleteTag { .. } => "checkpointGraph.deleteTagTitle",
            Self::Notice { title, .. } => *title,
        }
    }

    pub fn body(&self) -> Option<Text> {
        Some(match self {
            Self::Delete { .. } => Text::key("checkpointGraph.deleteBody"),
            Self::Merge { .. } => Text::key("checkpointGraph.mergeBody"),
            Self::ResetFile { path, .. } => Text::with("checkpointGraph.resetFileBody", &[("path", path)]),
            Self::ResetWorkingTree { .. } => Text::key("checkpointGraph.resetWorkingTreeBody"),
            Self::DeleteTag { tag, .. } => Text::with("checkpointGraph.deleteTagBody", &[("tag", tag)]),
            Self::CreateBranch { .. } | Self::RenameBranch { .. } | Self::AddTag { .. } | Self::Notice { .. } => return None,
        })
    }

    /// The button that does it. A notice only closes.
    pub fn confirm_key(&self) -> Option<&'static str> {
        Some(match self {
            Self::Delete { .. } => "checkpointGraph.menu.delete",
            Self::CreateBranch { .. } => "checkpointGraph.menu.createBranch",
            Self::Merge { .. } => "checkpointGraph.menu.merge",
            Self::ResetFile { .. } => "checkpointGraph.menu.resetFile",
            Self::ResetWorkingTree { .. } => "checkpointGraph.menu.resetWorkingTree",
            Self::RenameBranch { .. } => "checkpointGraph.menu.renameBranch",
            Self::AddTag { .. } => "checkpointGraph.menu.addTag",
            Self::DeleteTag { .. } => "checkpointGraph.menu.deleteTag",
            Self::Notice { .. } => return None,
        })
    }

    pub fn has_input(&self) -> bool {
        matches!(self, Self::CreateBranch { .. } | Self::RenameBranch { .. } | Self::AddTag { .. })
    }
}

fn item(label_key: &'static str, action: MenuAction) -> MenuEntry {
    MenuEntry::Item { label_key, detail_key: None, action }
}

fn explained(label_key: &'static str, detail_key: &'static str, action: MenuAction) -> MenuEntry {
    MenuEntry::Item { label_key, detail_key: Some(detail_key), action }
}

fn working_tree_entries(graph: &Graph) -> Vec<MenuEntry> {
    let mut entries = vec![item("checkpointGraph.menu.createCheckpoint", MenuAction::CreateCheckpoint)];
    if let Some(head) = &graph.head {
        let reset = MenuAction::Ask(Prompt::ResetWorkingTree { id: head.clone() });
        entries.extend([MenuEntry::Separator, item("checkpointGraph.menu.resetWorkingTree", reset)]);
    }
    entries
}

fn checkpoint_entries(id: &str, description: &str, is_pinned: bool) -> Vec<MenuEntry> {
    let own = || id.to_string();
    let restore = |rewinds_memory| MenuAction::Restore { id: own(), rewinds_memory };
    vec![
        explained("checkpointGraph.menu.checkout", "checkpointGraph.menu.checkoutHint", MenuAction::Checkout(own())),
        explained("checkpointGraph.menu.cherryPick", "checkpointGraph.menu.cherryPickHint", MenuAction::CherryPick(own())),
        explained("checkpointGraph.menu.revert", "checkpointGraph.menu.revertHint", MenuAction::Revert(own())),
        explained("checkpointGraph.menu.openWorktree", "checkpointGraph.menu.openWorktreeHint", MenuAction::OpenWorktree(own())),
        item("checkpointGraph.menu.restore", restore(false)),
        item("checkpointGraph.menu.restoreFiles", restore(false)),
        item("checkpointGraph.menu.restoreMemory", restore(true)),
        MenuEntry::Separator,
        item("checkpointGraph.menu.diffWorkspace", MenuAction::CompareWithWorkspace(own())),
        item("checkpointGraph.menu.compare", MenuAction::PickCompared(own())),
        MenuEntry::Separator,
        item("checkpointGraph.menu.createBranch", MenuAction::Ask(Prompt::CreateBranch { base: own() })),
        item("checkpointGraph.menu.addTag", MenuAction::Ask(Prompt::AddTag { id: own() })),
        MenuEntry::Separator,
        item(if is_pinned { "checkpointGraph.menu.unpin" } else { "checkpointGraph.menu.pin" }, MenuAction::Pin { id: own(), is_pinned: !is_pinned }),
        item("checkpointGraph.menu.copyId", MenuAction::Copy(own())),
        item("checkpointGraph.menu.copyDescription", MenuAction::Copy(description.into())),
        item("checkpointGraph.menu.export", MenuAction::ExportCheckpoint(own())),
        explained("checkpointGraph.menu.exportPatch", "checkpointGraph.menu.exportPatchHint", MenuAction::ExportPatch(own())),
        MenuEntry::Separator,
        item("checkpointGraph.menu.delete", MenuAction::Ask(Prompt::Delete { id: own() })),
    ]
}

fn file_entries(id: &str, path: &str, is_working_tree: bool, compare: Option<&Compare>) -> Vec<MenuEntry> {
    let of = || (id.to_string(), path.to_string());
    let ((id, path), is_comparing) = (of(), compare.is_some());
    let mut entries = vec![item("checkpointGraph.menu.viewDiff", MenuAction::OpenDiff { id, path })];
    if !is_working_tree {
        let (id, path) = of();
        entries.push(item("checkpointGraph.menu.viewAtRevision", MenuAction::OpenAtRevision { id, path }));
        if !is_comparing {
            let (id, path) = of();
            entries.push(item("checkpointGraph.menu.diffWorking", MenuAction::OpenDiffWithWorkspace { id, path }));
        }
    }
    entries.push(item("checkpointGraph.menu.openFile", MenuAction::OpenFile(of().1)));
    if !is_working_tree && !is_comparing {
        let (id, path) = of();
        entries.extend([MenuEntry::Separator, item("checkpointGraph.menu.resetFile", MenuAction::Ask(Prompt::ResetFile { id, path }))]);
    }
    let copy = |is_absolute| MenuAction::CopyPath { path: of().1, is_absolute };
    let copies = [item("checkpointGraph.menu.copyRelativePath", copy(false)), item("checkpointGraph.menu.copyAbsolutePath", copy(true))];
    entries.push(MenuEntry::Separator);
    entries.extend(copies);
    entries
}

fn branch_entries(branch: &Branch, graph: &Graph, filter: &BranchFilter) -> Vec<MenuEntry> {
    let id = || branch.id.clone();
    let mut entries = Vec::new();
    if !branch.is_active {
        entries.push(explained("checkpointGraph.menu.switchBranch", "checkpointGraph.menu.switchHint", MenuAction::SwitchBranch(id())));
        if let Some(target) = graph.active_branch() {
            entries.push(item("checkpointGraph.menu.merge", MenuAction::Ask(Prompt::Merge { source: id(), target: target.id.clone() })));
        }
    }
    if branch.is_deletable() {
        entries.push(item("checkpointGraph.menu.deleteBranch", MenuAction::DeleteBranch(id())));
    }
    entries.push(item("checkpointGraph.menu.renameBranch", MenuAction::Ask(Prompt::RenameBranch { id: id(), name: branch.name.clone() })));
    let label = if filter.includes(branch) { "checkpointGraph.menu.unselectBranch" } else { "checkpointGraph.menu.selectBranch" };
    entries.push(item(label, MenuAction::Filter(filter.toggle(branch, &graph.branches))));
    entries.push(item("checkpointGraph.menu.copyBranch", MenuAction::Copy(branch.name.clone())));
    entries
}

impl GraphView {
    /// The rows of the open menu.
    pub fn menu_entries(&self) -> Vec<MenuEntry> {
        let Some(menu) = &self.menu else { return Vec::new() };
        match &menu.target {
            MenuTarget::Columns => {
                let label = |column| match (column, self.ui.is_hidden(column)) {
                    (Column::Date, true) => "checkpointGraph.columns.show.date",
                    (Column::Date, false) => "checkpointGraph.columns.hide.date",
                    (Column::Kind, true) => "checkpointGraph.columns.show.kind",
                    (Column::Kind, false) => "checkpointGraph.columns.hide.kind",
                    (Column::Id, true) => "checkpointGraph.columns.show.id",
                    (Column::Id, false) => "checkpointGraph.columns.hide.id",
                };
                Column::ALL.into_iter().map(|column| item(label(column), MenuAction::ToggleColumn(column))).collect()
            }
            MenuTarget::Row(id) => match self.graph.node(id) {
                Some(node) if node.is_working_tree() => working_tree_entries(&self.graph),
                Some(node) => checkpoint_entries(id, &node.description, node.is_pinned),
                None => Vec::new(),
            },
            MenuTarget::File { id, path } => match self.graph.node(id) {
                Some(node) => file_entries(id, path, node.is_working_tree(), self.compare.as_ref()),
                None => Vec::new(),
            },
            MenuTarget::Branch(id) => match self.graph.branches.iter().find(|branch| branch.id == *id) {
                Some(branch) => branch_entries(branch, &self.graph, &self.ui.filter),
                None => Vec::new(),
            },
            MenuTarget::Tag { id, tag } => {
                let delete = Prompt::DeleteTag { id: id.clone(), tag: tag.clone() };
                vec![item("checkpointGraph.menu.copyTag", MenuAction::Copy(tag.clone())), item("checkpointGraph.menu.deleteTag", MenuAction::Ask(delete))]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkpoints::graph::LaneColor;
    use crate::checkpoints::{Node, WORKING_TREE};
    use crate::text::assert_translated;

    fn view() -> GraphView {
        let node = |id: &str| Node { id: id.into(), description: format!("About {id}"), ..Node::default() };
        let branch = |id: &str, name: &str, is_active| Branch { id: id.into(), name: name.into(), head_id: "a".into(), is_active, color: LaneColor::Theme(0) };
        let branches = vec![branch("m", "main", false), branch("f", "feature", true), branch("w", "what-if/x", false)];
        let graph = Graph::new(vec![node("b"), node("a")], branches, Some("b".into()), vec!["x.ts".into()]);
        let mut view = GraphView::default();
        view.set_graph(graph);
        view
    }

    /// The labels without what they share, and `-` for a separator.
    fn labels(view: &mut GraphView, target: MenuTarget) -> Vec<&'static str> {
        view.menu = Some(Menu { x: 0.0, y: 0.0, target });
        let entries = view.menu_entries();
        let keys = entries.iter().flat_map(|entry| match entry {
            MenuEntry::Separator => vec![],
            MenuEntry::Item { label_key, detail_key, .. } => [Some(*label_key), *detail_key].into_iter().flatten().collect(),
        });
        assert_translated(keys);
        let short = |key: &'static str| key.trim_start_matches("checkpointGraph.").trim_start_matches("menu.").trim_start_matches("columns.");
        entries.iter().map(|entry| if let MenuEntry::Item { label_key, .. } = entry { short(label_key) } else { "-" }).collect()
    }

    #[test]
    fn menus() {
        let mut view = view();
        let row = |id: &str| MenuTarget::Row(id.into());
        let file = |id: &str| MenuTarget::File { id: id.into(), path: "x.ts".into() };
        let branch = |id: &str| MenuTarget::Branch(id.into());
        view.ui.hidden_columns.push(Column::Kind);
        assert_eq!(labels(&mut view, MenuTarget::Columns), ["hide.date", "show.kind", "hide.id"]);
        assert_eq!(labels(&mut view, row(WORKING_TREE)), ["createCheckpoint", "-", "resetWorkingTree"]);
        assert_eq!(
            labels(&mut view, row("a")),
            [
                "checkout",
                "cherryPick",
                "revert",
                "openWorktree",
                "restore",
                "restoreFiles",
                "restoreMemory",
                "-",
                "diffWorkspace",
                "compare",
                "-",
                "createBranch",
                "addTag",
                "-",
                "pin",
                "copyId",
                "copyDescription",
                "export",
                "exportPatch",
                "-",
                "delete"
            ]
        );
        assert_eq!(labels(&mut view, row("gone")), Vec::<&str>::new());
        assert_eq!(labels(&mut view, file(WORKING_TREE)), ["viewDiff", "openFile", "-", "copyRelativePath", "copyAbsolutePath"]);
        assert_eq!(
            labels(&mut view, file("a")),
            ["viewDiff", "viewAtRevision", "diffWorking", "openFile", "-", "resetFile", "-", "copyRelativePath", "copyAbsolutePath"]
        );
        view.compare = Some(Compare::Workspace);
        assert_eq!(labels(&mut view, file("a")), ["viewDiff", "viewAtRevision", "openFile", "-", "copyRelativePath", "copyAbsolutePath"]);
        assert_eq!(labels(&mut view, branch("f")), ["renameBranch", "unselectBranch", "copyBranch"]);
        assert_eq!(labels(&mut view, branch("m")), ["switchBranch", "merge", "renameBranch", "unselectBranch", "copyBranch"]);
        view.ui.filter = BranchFilter::Active;
        assert_eq!(labels(&mut view, branch("w")), ["switchBranch", "merge", "deleteBranch", "renameBranch", "selectBranch", "copyBranch"]);
        assert_eq!(labels(&mut view, MenuTarget::Tag { id: "a".into(), tag: "t".into() }), ["copyTag", "deleteTag"]);
    }

    #[test]
    fn questions() {
        let id = || "a".to_string();
        let prompts = [
            Prompt::Delete { id: id() },
            Prompt::CreateBranch { base: id() },
            Prompt::Merge { source: id(), target: id() },
            Prompt::ResetFile { id: id(), path: "x.ts".into() },
            Prompt::ResetWorkingTree { id: id() },
            Prompt::RenameBranch { id: id(), name: id() },
            Prompt::AddTag { id: id() },
            Prompt::DeleteTag { id: id(), tag: "v1".into() },
            Prompt::Notice { title: "checkpointGraph.conflictsTitle", lines: vec!["x.ts".into()] },
        ];
        assert_translated(prompts.iter().flat_map(|prompt| [Some(prompt.title_key()), prompt.confirm_key()]).flatten());
        for prompt in &prompts {
            let shown = prompt.body().map(|body| body.show(knox_util::i18n::Language::English));
            assert_eq!(shown.is_none(), prompt.has_input() || matches!(prompt, Prompt::Notice { .. }), "a question says what happens");
            assert!(shown.is_none_or(|text| !text.contains("{{") && !text.starts_with("checkpointGraph.")));
        }
    }
}
