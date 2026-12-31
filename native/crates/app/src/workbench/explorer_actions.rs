//! The Explorer's file actions under their upstream command ids (fileActions.ts, fileActions.contribution.ts): new
//! file and folder, rename, delete, copy, cut and paste, the inline name editor of explorerViewer.ts
//! `renderInputBox` with `InlineEditInputBox`, and the undo and redo of the file edits they apply
//! (explorerService.ts `applyBulkEdit`, files.contribution.ts `UndoCommand.addImplementation(110, 'explorer')`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use config::configuration::Overrides;
use config::workspace::{WorkspaceFolder, folder_key};
use files::Resource;
use files::operations::{FileEdit, FileEditOptions, FileUndo};
use gpui::{AsyncWindowContext, Context, Div, DragMoveEvent, ExternalPaths, FocusHandle, FontWeight, HighlightStyle, MouseButton, MouseDownEvent, PromptLevel, Rgba, ScrollHandle, StyledText, Subscription, Task, WeakEntity, Window, deferred, div, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::explorer_find::ExplorerFind;
use super::hover::HoverOptions;
use super::input_box_view::{InputId, InputLook, InputView};
use super::list_scroll::ListId;
use super::search_view::SideBarView;
use crate::commands::Outcome;
use crate::dialog;
use crate::explorer::{Navigation, NewItem};
use crate::file_actions::{self, Deleted, IncrementalNaming, Severity};
use crate::host_sync::FileJob;
use crate::input_box::InputBox;
use crate::menus::MenuId;
use crate::editor::edit_stack::UndoElement;
use crate::undo_redo::Direction;
use crate::uri::Uri;

#[cfg(test)]
mod tests;

/// `UNDO_REDO_SOURCE` of explorerService.ts.
const UNDO_SOURCE: u64 = 1;
/// `MAX_UNDO_FILE_SIZE` of fileActions.ts: 5 MB.
const MAX_UNDO_FILE_SIZE: f64 = 5_000_000.;

pub struct ExplorerState {
    /// The tree's own keyboard focus; `filesExplorerFocus` also holds while the inline editor has it.
    pub focus: FocusHandle,
    pub input: InputView,
    pub input_focus: FocusHandle,
    /// `ExplorerService.editable`.
    pub edit: Option<ExplorerEdit>,
    /// The folder a drag over the tree would drop into; it and its rows draw `list.dropBackground`.
    pub drop_target: Option<PathBuf>,
    /// Where dragged workspace roots would go (explorerViewer.ts `doHandleRootDrop`).
    pub root_drop: Option<RootDrop>,
    expand_timer: Option<Task<()>>,
    pub scroll: ScrollHandle,
    /// A centered reveal asked for before the tree's first layout, which waits for its height.
    pub reveal_after_layout: bool,
    pub find: ExplorerFind,
    pub type_navigation: super::type_navigation::TypeNavigation,
    /// `explorerResourceAvailableEditorIds` of the focused item, by its path. explorerView.ts `setContextKeys` resolves
    /// them when the focus moves and before the context menu shows, not on every read of the keys: a frame takes the
    /// key context about ten times, and asking the editor resolver each time was a tenth of the main thread.
    available_editor_ids: std::cell::RefCell<Option<(PathBuf, String)>>,
    /// How many times `explorer_context` asked the editor resolver for the focused item's editors.
    #[cfg(test)]
    pub(super) editor_ids_lookups: std::cell::Cell<usize>,
}

pub struct ExplorerEdit {
    /// The renamed item; `None` edits the new item's name.
    pub renamed: Option<PathBuf>,
    pub input: InputBox,
    /// The F2 cycle of the selection: name, everything, extension.
    f2_selection: usize,
    /// Moving the focus elsewhere accepts the value.
    _blur: Subscription,
}

/// The root under the pointer and whether the drop goes after it (`ListViewTargetSector` CENTER_BOTTOM or BOTTOM);
/// with no root the roots go to the end.
#[derive(Clone, PartialEq)]
pub struct RootDrop {
    pub target: Option<PathBuf>,
    pub after: bool,
}

impl ExplorerState {
    pub fn new(cx: &mut gpui::App) -> Self {
        ExplorerState { focus: cx.focus_handle().tab_stop(true), input: InputView::default(), input_focus: cx.focus_handle(), edit: None, drop_target: None, root_drop: None, expand_timer: None, scroll: ScrollHandle::new(), reveal_after_layout: false, find: ExplorerFind::new(cx), type_navigation: Default::default(), available_editor_ids: Default::default(), #[cfg(test)] editor_ids_lookups: Default::default() }
    }
}

/// `ExplorerView.TREE_VIEW_STATE_STORAGE_KEY`, workspace storage.
const TREE_VIEW_STATE_KEY: &str = "workbench.explorer.treeViewState";

impl Workbench {
    /// `ExplorerView.storeTreeViewState`. Upstream stores on `onWillSaveState`; the port's caller runs it when the
    /// window closes or the app quits.
    pub(super) fn store_explorer_view_state(&self) {
        let Some(tree) = &self.folder else { return };
        let state = tree.view_state(-f32::from(self.explorer.scroll.offset().y));
        self.workspace_storage.lock().unwrap().set(TREE_VIEW_STATE_KEY, state.to_string());
    }

    pub(super) fn restore_explorer_view_state(&mut self) {
        let expand_single_folder = self.setting("explorer.expandSingleFolderWorkspaces") == json!(true);
        let Some(tree) = &mut self.folder else { return };
        let stored = self.workspace_storage.lock().unwrap().get(TREE_VIEW_STATE_KEY).and_then(|raw| serde_json::from_str::<Value>(raw).ok());
        let Some(state) = stored else { return };
        let scroll_top = tree.restore_view_state(&state);
        // `setTreeInput`: a workspace file with one folder expands it on load even when the stored state has it collapsed.
        if let [folder] = tree.workspace.folders.as_slice()
            && tree.shows_roots()
            && expand_single_folder
        {
            let folder = folder.fs_path().to_path_buf();
            tree.set_expanded(&folder, true);
        }
        self.explorer.scroll.set_offset(gpui::point(px(0.), px(-scroll_top)));
    }

    pub(super) fn register_explorer_actions(&mut self) {
        self.commands.register("explorer.newFile", |workbench, _, window, cx| workbench.new_explorer_item(false, window, cx));
        self.commands.register("explorer.newFolder", |workbench, _, window, cx| workbench.new_explorer_item(true, window, cx));
        self.commands.register("renameFile", |workbench, _, window, cx| workbench.rename_explorer_item(window, cx));
        self.commands.register("moveFileToTrash", |workbench, _, window, cx| workbench.delete_explorer_items(true, window, cx));
        self.commands.register("deleteFile", |workbench, _, window, cx| workbench.delete_explorer_items(false, window, cx));
        self.commands.register("filesExplorer.copy", |workbench, _, _, cx| workbench.copy_explorer_items(false, cx));
        self.commands.register("filesExplorer.cut", |workbench, _, _, cx| workbench.copy_explorer_items(true, cx));
        self.commands.register("filesExplorer.cancelCut", |workbench, _, _, cx| {
            if let Some(tree) = workbench.folder.as_mut() {
                tree.clipboard.clear();
                tree.cut = true;
            }
            cx.notify();
            Outcome::done()
        });
        self.commands.register("filesExplorer.paste", |workbench, _, window, cx| workbench.paste_explorer_items(window, cx));
        self.commands.register("copyFilePath", |workbench, args, window, cx| {
            let resources = workbench.selected_resources(&args, false, window).unwrap_or_default();
            workbench.copy_paths_to_clipboard(false, resources, cx)
        });
        self.commands.register("copyRelativeFilePath", |workbench, args, window, cx| {
            let resources = workbench.selected_resources(&args, false, window).unwrap_or_default();
            workbench.copy_paths_to_clipboard(true, resources, cx)
        });
        self.commands.register("workbench.action.files.copyPathOfActiveFile", |workbench, _, _, cx| {
            let resources = workbench.editors.active().map(|editor| editor.document().path.clone()).into_iter().collect();
            workbench.copy_paths_to_clipboard(false, resources, cx)
        });
        self.commands.register("revealFileInOS", |workbench, args, window, cx| {
            let resources = workbench.selected_resources(&args, true, window);
            workbench.reveal_in_os(resources, cx)
        });
        self.commands.register("workbench.action.files.revealActiveFileInWindows", |workbench, _, _, cx| {
            let resources = workbench.active_file_to_reveal();
            workbench.reveal_in_os(resources, cx)
        });
        self.register_explorer_view_actions();
        self.commands.register("previousCompressedFolder", |workbench, _, _, cx| workbench.move_compressed_focus(Navigation::previous, cx));
        self.commands.register("nextCompressedFolder", |workbench, _, _, cx| workbench.move_compressed_focus(Navigation::next, cx));
        self.commands.register("firstCompressedFolder", |workbench, _, _, cx| workbench.move_compressed_focus(Navigation::first, cx));
        self.commands.register("lastCompressedFolder", |workbench, _, _, cx| workbench.move_compressed_focus(Navigation::last, cx));
    }

    /// The Explorer view's title actions (explorerView.ts) and the File actions that open or reveal it.
    fn register_explorer_view_actions(&mut self) {
        self.commands.register("workbench.files.action.createFileFromExplorer", |workbench, _, window, cx| workbench.execute_command("explorer.newFile", Vec::new(), window, cx));
        self.commands.register("workbench.files.action.createFolderFromExplorer", |workbench, _, window, cx| workbench.execute_command("explorer.newFolder", Vec::new(), window, cx));
        // explorerService.ts `refresh`: the port reads the tree from disk on every draw, so showing the view refreshes it.
        self.commands.register("workbench.files.action.refreshFilesExplorer", |workbench, _, _, cx| {
            if workbench.folder.as_ref().is_some_and(|tree| tree.is_filtering()) {
                return Outcome::done();
            }
            if let Some(tree) = &workbench.folder {
                tree.refresh();
            }
            workbench.side_bar_view = SideBarView::Explorer;
            cx.notify();
            Outcome::done()
        });
        self.commands.register("workbench.files.action.collapseExplorerFolders", |workbench, _, _, cx| {
            if let Some(tree) = workbench.folder.as_mut() {
                tree.collapse_folders();
            }
            cx.notify();
            Outcome::done()
        });
        self.commands.register("workbench.files.action.focusFilesExplorer", |workbench, _, window, cx| workbench.execute_command("workbench.view.explorer", Vec::new(), window, cx));
        self.commands.register("workbench.files.action.showActiveFileInExplorer", |workbench, _, window, cx| {
            let Some(path) = workbench.active_editor_primary_path() else { return Outcome::done() };
            workbench.execute_command("revealInExplorer", vec![json!({ "scheme": "file", "path": path })], window, cx)
        });
        // fileCommands.ts `REVEAL_IN_EXPLORER_COMMAND_ID` over `getResourceForCommand`: the resource, else the focused
        // Explorer row, else the active editor's.
        self.commands.register("revealInExplorer", |workbench, args, window, cx| {
            let focused_row = workbench.folder.as_ref().filter(|_| workbench.explorer.focus.is_focused(window)).and_then(|tree| tree.focused.clone());
            let path = match args.first().filter(|uri| uri["path"].is_string()) {
                Some(uri) => Some(PathBuf::from(crate::uri::json_fs_path(uri))),
                None => focused_row.or_else(|| workbench.editors.active().map(|editor| editor.document().path.clone())),
            };
            let Some(path) = path.filter(|path| workbench.workspace().is_some_and(|workspace| workspace.folder_of(path).is_some())) else {
                // Outside the workspace: the Open Editors view, unless it is hidden.
                if !workbench.view_hidden("explorer", super::view_panes::OPEN_EDITORS_VIEW) {
                    workbench.expand_pane(super::view_panes::PaneContainer::Explorer, super::view_panes::OPEN_EDITORS_VIEW, cx);
                    window.focus(&workbench.open_editors_focus.clone(), cx);
                }
                return Outcome::done();
            };
            workbench.side_bar_view = SideBarView::Explorer;
            workbench.select_explorer_item(&path, window, cx);
            Outcome::done()
        });
    }

    /// The folder section's title actions (explorerView.ts `MenuId.ViewTitle`). A pane header hides them until it is hovered or
    /// `explorer_title_actions_shown` (paneview.css); a container title always shows its lone view's (part.css).
    pub(super) fn explorer_title_actions(&self, shown: bool, cx: &mut Context<Self>) -> Div {
        let refresh_enabled = !self.folder.as_ref().is_some_and(|tree| tree.is_filtering());
        let actions = [
            ("new-file", "New File...", "workbench.files.action.createFileFromExplorer", true),
            ("new-folder", "New Folder...", "workbench.files.action.createFolderFromExplorer", true),
            ("refresh", "Refresh Explorer", "workbench.files.action.refreshFilesExplorer", refresh_enabled),
            ("collapse-all", "Collapse Folders in Explorer", "workbench.files.action.collapseExplorerFolders", true),
        ];
        let hover = self.color("toolbar.hoverBackground");
        // 4px from the header's end, measured against the reference with ui-pair (m12/workspace-folders.json).
        let mut bar = div().ml_auto().mr(px(4.)).flex().gap(px(4.)).when(!shown, |bar| bar.invisible());
        for (icon, title, command, enabled) in actions {
            let foreground = if enabled { self.foreground_or("icon.foreground") } else { self.color("disabledForeground") };
            let action = self.icon(icon, 20., 16., foreground).id(command).debug_selector(move || format!("title-action-{icon}")).rounded(px(4.)).when(enabled, |action| {
                action.cursor_pointer().hover(|action| action.bg(hover)).on_click(cx.listener(move |workbench, _: &gpui::ClickEvent, window, cx| {
                    cx.stop_propagation();
                    workbench.execute_command(command, Vec::new(), window, cx);
                }))
            });
            bar = bar.child(self.action_bar_item(super::view_panes::FILE_VIEW, command, action.child(self.action_hover(title, command, HoverOptions::action_item())), cx));
        }
        self.action_bar(super::view_panes::FILE_VIEW, false, bar, cx)
    }

    /// Shown without a hover: the focus is in the pane, its header or its actions, or `workbench.view.alwaysShowHeaderActions` is on.
    pub(super) fn explorer_title_actions_shown(&self, window: &Window) -> bool {
        let header_focused = self.pane_header_focused(super::view_panes::FILE_VIEW, window);
        let focus_within = self.explorer.focus.is_focused(window) || self.explorer.input_focus.is_focused(window) || self.explorer.find.focus.is_focused(window) || header_focused || self.focused_action_bar(window) == Some(super::view_panes::FILE_VIEW);
        focus_within || self.setting("workbench.view.alwaysShowHeaderActions") == json!(true)
    }

    /// explorerView.ts `previousCompressedStat` and its siblings: moves the focused compact row's current folder.
    fn move_compressed_focus(&mut self, step: fn(&mut Navigation), cx: &mut Context<Self>) -> Outcome {
        let Some(tree) = self.folder.as_mut() else { return Outcome::done() };
        let Some(mut navigation) = tree.focused.as_ref().and_then(|focused| tree.navigation_at(focused)) else { return Outcome::done() };
        step(&mut navigation);
        tree.set_navigation(&navigation);
        cx.notify();
        Outcome::done()
    }

    /// files.ts `getMultiSelectedResources` as local paths; see `selected_resources`.
    pub(super) fn multi_selected_resources(&self, args: &[Value], window: &Window) -> Vec<PathBuf> {
        self.selected_resources(args, true, window).unwrap_or_default()
    }

    /// files.ts `getMultiSelectedResources`: the Explorer's context while it has focus, else the command's
    /// resource, else the active editor's; `None` without any. With `local_only`, for callers that act on local paths
    /// (reveal, terminal, compare, find in folder): a resource no disk path stands for (`toLocalFileUri`: `file` and
    /// `vscode-userdata`, `editor::on_disk`) is left out, and a selection of only such items is empty, not `None`.
    pub(super) fn selected_resources(&self, args: &[Value], local_only: bool, window: &Window) -> Option<Vec<PathBuf>> {
        if let Some(tree) = self.folder.as_ref().filter(|_| self.explorer.focus.is_focused(window)) {
            let context = tree.context(true, true);
            if !context.is_empty() {
                return Some(context.into_iter().filter(|path| !local_only || tree.is_local(path)).collect());
            }
        }
        if let Some(uri) = args.first().filter(|uri| uri["path"].is_string()) {
            return Some((!local_only || uri["scheme"].as_str().is_none_or(crate::editor::on_disk)).then(|| PathBuf::from(crate::uri::json_fs_path(uri))).into_iter().collect());
        }
        let document = self.editors.active()?.document();
        Some((!local_only || crate::editor::on_disk(&document.scheme)).then(|| document.path.clone()).into_iter().collect())
    }

    /// electron-browser fileActions.contribution.ts REVEAL_ACTIVE_FILE_IN_OS: the active editor's `file` resource
    /// (`filterByScheme: [Schemas.file]`), else none, so `revealResourcesInOS` reveals the first folder.
    pub(super) fn active_file_to_reveal(&self) -> Option<Vec<PathBuf>> {
        self.editors.active().map(|editor| editor.document()).filter(|document| document.scheme == "file").map(|document| vec![document.path.clone()])
    }

    /// fileCommands.ts REMOVE_ROOT_FOLDER_COMMAND_ID: `getMultiSelectedResources` kept to the workspace folders, a
    /// root of any scheme (`extUri.isEqual` with each folder's `uri`, as `folder_key` compares).
    pub(super) fn selected_roots(&self, args: &[Value], window: &Window) -> Vec<WorkspaceFolder> {
        let folders = self.workspace().map(|workspace| workspace.folders.clone()).unwrap_or_default();
        if let Some(tree) = self.folder.as_ref().filter(|_| self.explorer.focus.is_focused(window)) {
            let context = tree.context(true, true);
            if !context.is_empty() {
                // Rows are keyed by path: a row at a root's path is the first root there.
                return context.iter().filter_map(|path| folders.iter().find(|folder| folder.fs_path() == path)).cloned().collect();
            }
        }
        let argument = args.first().filter(|uri| uri["path"].is_string()).and_then(|uri| Uri::from_json(uri).ok());
        let argument = argument.map(|uri| WorkspaceFolder::new(uri, String::new()));
        let Some(resource) = argument.or_else(|| self.editors.active().filter(|editor| editor.document().scheme == "file").map(|editor| WorkspaceFolder::file(editor.document().path.clone(), String::new()))) else {
            return Vec::new();
        };
        let key = folder_key(&resource);
        folders.into_iter().filter(|folder| folder_key(folder) == key).collect()
    }

    /// fileCommands.ts `resourcesToClipboard`: one path per line, with `explorer.copyPathSeparator` or
    /// `explorer.copyRelativePathSeparator` when it is `/` or `\`.
    fn copy_paths_to_clipboard(&mut self, relative: bool, resources: Vec<PathBuf>, cx: &mut Context<Self>) -> Outcome {
        if resources.is_empty() {
            return Outcome::done();
        }
        let key = if relative { "explorer.copyRelativePathSeparator" } else { "explorer.copyPathSeparator" };
        let separator = match self.setting(key).as_str() {
            Some(separator @ ("/" | "\\")) => separator.to_string(),
            _ => std::path::MAIN_SEPARATOR_STR.to_string(),
        };
        let workspace = self.workspace();
        let labels: Vec<String> = resources.iter().map(|path| crate::quick_input::path_label_without_prefix(path, workspace, relative, &separator)).collect();
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(labels.join(if cfg!(windows) { "\r\n" } else { "\n" })));
        Outcome::done()
    }

    /// electron-browser fileCommands.ts `revealResourcesInOS`: each resource selected in Finder.
    fn reveal_in_os(&self, resources: Option<Vec<PathBuf>>, cx: &mut Context<Self>) -> Outcome {
        for path in self.paths_to_reveal(resources) {
            cx.reveal_path(&path);
        }
        Outcome::done()
    }

    /// `revealResourcesInOS`'s resources: the selected ones with a local path (`toLocalFileUri`), and the first
    /// workspace folder only when nothing is selected (`resources.length` 0), not for a selection of another scheme.
    pub(super) fn paths_to_reveal(&self, resources: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
        match resources {
            Some(resources) => resources,
            None => self.workspace().and_then(|workspace| workspace.folders.first()).and_then(|folder| folder.local_path()).map(Path::to_path_buf).into_iter().collect(),
        }
    }

    /// `fileService.hasProvider` for `scheme`: the disk's schemes and the extensions' registered providers.
    pub(super) fn has_file_system_provider(&self, scheme: &str) -> bool {
        crate::editor::on_disk(scheme) || self.file_system_providers.contains_key(scheme)
    }

    /// The Explorer's context keys (explorerView.ts `setContextKeys`, `onFocusChanged`, `itemsCopied`).
    pub(super) fn explorer_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        let Some(tree) = self.folder.as_ref() else { return };
        // The find widget is inside the tree's element, so the tree keeps the list's focus keys.
        let input_focused = self.explorer.input_focus.is_focused(window) || self.explorer.find.focus.is_focused(window);
        let focused = input_focused || self.explorer.focus.is_focused(window);
        context.insert("foldersViewVisible".into(), json!(true));
        // The electron-browser externalTerminal contribution registers `terminal.explorerKind`, default `integrated`;
        // core-settings.json holds the browser registry, without it.
        context.insert_if_absent("config.terminal.explorerKind".into(), json!("integrated"));
        context.insert("filesExplorerFocus".into(), json!(focused));
        context.insert("explorerViewletFocus".into(), json!(focused));
        // The Explorer is the only view of the side bar.
        context.insert("sideBarFocus".into(), json!(focused));
        context.insert("listFocus".into(), json!(focused));
        if input_focused {
            context.insert("inputFocus".into(), json!(true));
        }
        // listService.ts `WorkbenchListSupportsMultiSelectContextKey`, `WorkbenchListHasSelectionOrFocus` and the
        // tree's `WorkbenchTreeElement*` keys of the focused row.
        context.insert("listSupportsMultiselect".into(), json!(true));
        context.insert("listHasSelectionOrFocus".into(), json!(tree.focused.is_some() || !tree.selected.is_empty()));
        context.insert("listDoubleSelection".into(), json!(tree.selected.len() == 2));
        // listService.ts `updateCollapseContextKeys`: from the rows the tree last listed, as this runs several times a
        // frame and must not read the disk (rscode#359).
        let focused_row = tree.focused_row();
        if let Some(focused_row) = &focused_row {
            let row = &focused_row.row;
            let collapsible = row.is_dir || row.has_nests;
            context.insert("treeElementCanCollapse".into(), json!(collapsible && row.expanded));
            context.insert("treeElementCanExpand".into(), json!(collapsible && !row.expanded));
            context.insert("treeElementHasChild".into(), json!(focused_row.has_child));
            context.insert("treeElementHasParent".into(), json!(row.depth > 1));
        }
        // Without a focused row the keys describe the last workspace folder, a root.
        // A workspace without folders has no root to describe.
        let Some(stat) = tree.focused.clone().or_else(|| tree.workspace.folders.last().map(|folder| folder.fs_path().to_path_buf())) else { return };
        let is_root = tree.focused.is_none() || tree.is_root(&stat);
        context.insert("explorerResourceIsRoot".into(), json!(is_root));
        let is_folder = || focused_row.as_ref().map_or_else(|| tree.is_folder(&stat), |focused| focused.row.is_dir);
        context.insert("explorerResourceIsFolder".into(), json!(is_root || is_folder()));
        // explorerView.ts `setContextKeys`: the ids of the editors that can open the focused resource.
        // As `file`: Open With of a focused item opens its `file` side (`resource_for_command`), so the ids match its picker.
        if let Some(focused) = &tree.focused {
            let cached = self.explorer.available_editor_ids.borrow().as_ref().filter(|(path, _)| path == focused).map(|(_, ids)| ids.clone());
            let ids = cached.unwrap_or_else(|| {
                #[cfg(test)]
                self.explorer.editor_ids_lookups.set(self.explorer.editor_ids_lookups.get() + 1);
                let ids = self.resource_editors("file", focused, false).into_iter().map(|(id, ..)| id).collect::<Vec<_>>().join(",");
                *self.explorer.available_editor_ids.borrow_mut() = Some((focused.clone(), ids.clone()));
                ids
            });
            context.insert("explorerResourceAvailableEditorIds".into(), json!(ids));
        }
        // `stat.isReadonly` of the item's resource: an item of another scheme is not looked up on the disk at its path.
        context.insert("explorerResourceReadonly".into(), json!(self.readonly(&tree.resource(&stat).scheme, &stat).is_some()));
        let parent = if is_root { None } else { stat.parent() };
        context.insert("explorerResourceParentReadOnly".into(), json!(parent.is_some_and(|parent| self.readonly(&tree.resource(parent).scheme, parent).is_some())));
        // A provider's item is deleted without the trash (`FileSystemProviderCapabilities.Trash` is the disk's).
        context.insert("explorerResourceMoveableToTrash".into(), json!(tree.focused.is_some() && tree.is_local(&stat) && self.setting("files.enableTrash") == json!(true)));
        context.insert("explorerResourceCut".into(), json!(tree.cut && !tree.clipboard.is_empty()));
        context.insert("fileCopied".into(), json!(tree.file_copied));
        let navigation = focused_row.as_ref().and_then(|focused| tree.navigation(&focused.row));
        context.insert("explorerViewletCompressedFocus".into(), json!(navigation.is_some()));
        self.explorer_find_context(context);
        if let Some(navigation) = navigation {
            context.insert("explorerViewletCompressedFirstFocus".into(), json!(navigation.index == 0));
            context.insert("explorerViewletCompressedLastFocus".into(), json!(navigation.index == navigation.items.len() - 1));
        }
        if focused {
            // explorerView.ts `onContextMenu`: the space below the rows stands for the only root.
            let root = (tree.workspace.folders.len() == 1).then(|| tree.workspace.folders[0].fs_path());
            self.explorer_resource_context(tree.focused.as_deref().or(root), context);
        }
    }

    /// explorerView.ts `resourceContext` (contextkeys.ts `ResourceContextKey`) of the focused row, in the view's scope:
    /// while the Explorer has focus it replaces the editor's resource keys, and no focused row clears them.
    fn explorer_resource_context(&self, stat: Option<&Path>, context: &mut crate::contextkey::KeyContext) {
        let keys = ["resource", "resourceScheme", "resourceFilename", "resourceDirname", "resourcePath", "resourceLangId", "resourceExtname", "resourceSet", "isFileSystemResource"];
        for key in keys {
            context.remove(key);
        }
        let Some(stat) = stat else { return };
        if let Some(resource) = self.folder.as_ref().and_then(|tree| tree.provider_resource(stat)) {
            let has_provider = self.has_file_system_provider(&resource.scheme);
            return non_file_resource_context(&resource, self.languages.guess_language(Path::new(resource.basename()), ""), has_provider, context);
        }
        context.insert("resource".into(), json!(crate::editor::uri_string("file", stat)));
        context.insert("resourceScheme".into(), json!("file"));
        context.insert("resourceFilename".into(), json!(stat.file_name().map(|name| name.to_string_lossy()).unwrap_or_default()));
        context.insert("resourceDirname".into(), json!(stat.parent().map(|parent| parent.to_string_lossy().into_owned()).unwrap_or_default()));
        context.insert("resourcePath".into(), json!(stat.to_string_lossy()));
        context.insert("resourceLangId".into(), json!(self.languages.guess_language(stat, "")));
        context.insert("resourceExtname".into(), json!(stat.extension().map(|ext| format!(".{}", ext.to_string_lossy())).unwrap_or_default()));
        context.insert("resourceSet".into(), json!(true));
        context.insert("isFileSystemResource".into(), json!(true));
    }

    /// explorerView.ts `onContextMenu`: the ExplorerContext menu for the right-clicked row, or for the space
    /// below the rows. Its commands get the row (else the sole folder) and the selection holding the row.
    pub(super) fn show_explorer_context_menu(&mut self, stat: Option<&Path>, position: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let tree = self.folder.as_mut().expect("the Explorer shows with a folder");
        tree.context_menu_select(stat);
        tree.file_copied = crate::clipboard::has_resources(cx);
        // explorerView.ts `onContextMenu`: a root's resource is its folder's `uri`, not a `file` URI of its path. Rows are
        // keyed by path, so a row at a root's path counts as that root.
        let uri = |path: &Path| match tree.workspace.folders.iter().find(|folder| folder.fs_path() == path) {
            Some(root) => exthost::session::folder_uri(root),
            None => exthost::scan::file_uri(path),
        };
        let (arg, selection) = match stat {
            Some(stat) => {
                // A compact row's menu acts on its current folder.
                let current = tree.navigation_at(stat).map(|navigation| navigation.current().clone());
                (uri(current.as_deref().unwrap_or(stat)), tree.selected.iter().map(|path| uri(path)).collect())
            }
            None if tree.workspace.folders.len() == 1 => (uri(tree.workspace.folders[0].fs_path()), Vec::new()),
            None => (json!({}), Vec::new()),
        };
        window.focus(&self.explorer.focus.clone(), cx);
        let anchor = gpui::Bounds { origin: position, size: gpui::Size::default() };
        // `setContextKeys` again: an editor registered since the focus moved is offered.
        self.explorer.available_editor_ids.take();
        let context = self.key_context(window);
        self.show_context_menu(MenuId::ExplorerContext, &context, anchor, vec![arg, Value::Array(selection)], window, cx);
    }

    /// `configurationService.updateValue(key, value)`: written where the key is set, else in user settings.
    pub(super) fn update_setting(&mut self, key: &str, value: Value) {
        let mut settings = self.settings.lock().unwrap();
        match settings.update_value_derived(key, Some(&value)) {
            Ok(change) if !change.is_empty() => {
                self.host.send_configuration_change(&settings, &change);
                if let Some(tree) = &self.folder {
                    tree.invalidate_rows();
                }
            }
            Ok(_) => {}
            Err(error) if settings.is_active_layout_setting(key) => {
                let id = settings.layout_settings().expect("active layout").id.clone();
                drop(settings);
                self.layout_write_error(&id, error);
            }
            Err(error) => eprintln!("writing {key}: {error}"),
        }
    }

    pub(super) fn setting(&self, key: &str) -> Value {
        self.settings.lock().unwrap().get_value(Some(key), &Overrides::default()).unwrap_or(Value::Null)
    }

    /// explorerView.ts `selectActiveFile` with `explorer.autoReveal`: selects the active file unless
    /// `explorer.autoRevealExclude` matches it, and with `true` scrolls a row out of view to the middle (`reveal(item, 0.5)`).
    pub(super) fn reveal_active_file(&mut self) {
        let Some(path) = self.active_notebook_resource().map(|(_, path)| path).or_else(|| self.active_editor_primary_path()) else { return };
        // `EditorResourceAccessor.getOriginalUri`: a custom editor or media preview reveals its file.
        let path = self.webview_resource(&path).unwrap_or(path);
        let auto_reveal = self.setting("explorer.autoReveal");
        if auto_reveal == json!(false) || self.auto_reveal_excluded(&path) {
            return;
        }
        let Some(tree) = self.folder.as_mut() else { return };
        if tree.focused.as_ref() == Some(&path) && tree.selected == [path.clone()] {
            return;
        }
        tree.reveal(&path);
        if auto_reveal == json!(true) {
            self.reveal_explorer_focus(true);
        }
    }

    /// `EditorResourceAccessor.getOriginalUri(activeEditor, { supportSideBySide: PRIMARY })`: a diff's modified side,
    /// whichever side has the focus; a multi diff editor has no resource.
    fn active_editor_primary_path(&self) -> Option<PathBuf> {
        if self.editors.active_multi_diff().is_some() {
            return None;
        }
        match self.editors.active_diff() {
            Some(diff) => Some(diff.modified.path.clone()),
            None => self.editors.active().map(|editor| editor.document().path.clone()),
        }
    }

    /// listWidget.ts `reveal` of the focused row when it is not fully in view: to the middle with `center`
    /// (`reveal(item, 0.5)`), else to the nearest edge as the list commands do.
    pub(super) fn reveal_explorer_focus(&mut self, center: bool) {
        let Some(tree) = self.folder.as_ref() else { return };
        let rows = tree.rows();
        let Some(index) = rows.iter().position(|row| tree.focused.as_ref() == Some(&row.path)) else { return };
        let list = crate::list_tree::ListScroll { count: rows.len(), row_height: 22., viewport: f32::from(self.explorer.scroll.bounds().size.height), scroll_top: -f32::from(self.explorer.scroll.offset().y) };
        if center {
            // explorerView.ts reveals in a tree `layoutBody` gave its height.
            if list.viewport == 0. {
                self.explorer.reveal_after_layout = true;
                return;
            }
            let (covered, padding_top) = self.tree_sticky_padding(ListId::Explorer, index);
            if !crate::list_tree::shows_row(list, index, covered) {
                let scroll_top = crate::list_tree::center_scroll_top(list, index, padding_top);
                self.explorer.scroll.set_offset(gpui::point(px(0.), px(-scroll_top)));
            }
            return;
        }
        if let Some(scroll_top) = crate::list_tree::reveal_scroll_top(list, index, false) {
            self.explorer.scroll.set_offset(gpui::point(px(0.), px(-scroll_top)));
        }
    }

    /// explorerService.ts `shouldAutoRevealItem`: the pattern matches the file, with its siblings for `when`, or a
    /// folder above it inside its workspace folder.
    fn auto_reveal_excluded(&self, path: &Path) -> bool {
        let excluded = self.resource_glob_matcher(&|setting, root| setting(root.unwrap_or(Path::new("/")), "explorer.autoRevealExclude").as_object().cloned().unwrap_or_default());
        let Some(parent) = path.parent() else { return false };
        if excluded(path, Some(&|name: &str| parent.join(name).exists())) {
            return true;
        }
        let Some(root) = self.workspace().and_then(|workspace| workspace.folder_of(path)) else { return false };
        path.ancestors().skip(1).take_while(|folder| *folder != root.fs_path()).any(|folder| excluded(folder, None))
    }

    /// listService.ts `workbench.list.multiSelectModifier`, `workbench.list.openMode` and `workbench.tree.expandMode`.
    pub(super) fn list_click_mode(&self) -> ListClickMode {
        ListClickMode {
            alt_multi_select: self.setting("workbench.list.multiSelectModifier") == "alt",
            open_on_double_click: self.setting("workbench.list.openMode") == "doubleClick",
            expand_on_double_click: self.setting("workbench.tree.expandMode") == "doubleClick",
        }
    }

    /// `workbench.tree.indent`, clamped to 0..40 as abstractTree.ts `updateOptions` does; 8 without a number.
    pub(super) fn tree_indent(&self) -> f32 {
        tree_indent(&self.setting("workbench.tree.indent"))
    }

    /// `openExplorerAndCreate`: the new item's row with the name editor, in the focused folder or the focused
    /// file's folder.
    fn new_explorer_item(&mut self, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(tree) = self.folder.as_ref() else {
            if is_dir {
                return Outcome::error("Open a folder or workspace first.");
            }
            return self.execute_command("workbench.action.files.newUntitledFile", Vec::new(), window, cx);
        };
        // While a new item is named, the next one is created next to it.
        let naming_new_item = self.explorer.edit.as_ref().is_some_and(|edit| edit.renamed.is_none());
        let parent = match tree.new_item.as_ref().filter(|_| naming_new_item) {
            Some(item) => item.parent.clone(),
            None => match tree.context(false, false).first() {
                Some(stat) => tree.folder_for(stat),
                None => match tree.workspace.folders.first() {
                    Some(folder) => folder.fs_path().to_path_buf(),
                    None => return Outcome::done(),
                },
            },
        };
        self.cancel_replaced_explorer_edit(window, cx);
        let tree = self.folder.as_mut().expect("checked above");
        tree.expand(&parent);
        tree.new_item = Some(NewItem { parent, is_dir });
        tree.invalidate_rows();
        self.start_explorer_edit(None, InputBox::default(), window, cx);
        Outcome::done()
    }

    /// `renameHandler`: the name editor on the focused item, the name before the extension selected.
    fn rename_explorer_item(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(tree) = self.folder.as_ref() else { return Outcome::done() };
        let Some(stat) = tree.context(false, false).into_iter().next() else { return Outcome::done() };
        let is_dir = tree.is_folder(&stat);
        let name = file_name(&stat);
        let end = match name.rfind('.') {
            Some(dot) if dot > 0 && !is_dir => name[..dot].chars().count(),
            _ => name.chars().count(),
        };
        let mut input = InputBox::new(name);
        input.select(0, end);
        self.cancel_replaced_explorer_edit(window, cx);
        self.start_explorer_edit(Some(stat), input, window, cx);
        Outcome::done()
    }

    /// explorerService.ts `setEditable`: a new edit session cancels the one it replaces, which takes the placeholder of
    /// a new item with it (1.150.0: a placeholder left behind has its parent's path, so deleting it deleted the parent).
    fn cancel_replaced_explorer_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.explorer.edit.is_some() {
            self.finish_explorer_edit(false, window, cx);
        }
    }

    fn start_explorer_edit(&mut self, renamed: Option<PathBuf>, input: InputBox, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.explorer.input_focus.clone();
        let blur = cx.on_blur(&focus, window, |workbench, window, cx| {
            // `InlineEditInputBox`: the window losing focus keeps the edit while the input still has the focus.
            if workbench.explorer.input_focus.is_focused(window) {
                return;
            }
            let valid = workbench.explorer_edit_message().is_none_or(|(_, severity)| severity != Severity::Error);
            workbench.finish_explorer_edit(valid, window, cx);
        });
        self.explorer.input.reset();
        self.explorer.edit = Some(ExplorerEdit { renamed, input, f2_selection: 0, _blur: blur });
        window.focus(&focus, cx);
        self.blink_caret(InputId::Explorer, window, cx);
        cx.notify();
    }

    /// The edited item's folder, and the name it has now (none for the new item).
    fn explorer_edit_parent(&self) -> Option<(PathBuf, Option<String>)> {
        let edit = self.explorer.edit.as_ref()?;
        match &edit.renamed {
            Some(path) => Some((path.parent()?.to_path_buf(), Some(file_name(path)))),
            None => Some((self.folder.as_ref()?.new_item.as_ref()?.parent.clone(), None)),
        }
    }

    /// `validateFileName` of the editor's value.
    pub(super) fn explorer_edit_message(&self) -> Option<(String, Severity)> {
        let (parent, name) = self.explorer_edit_parent()?;
        let children = self.folder.as_ref()?.child_names(&parent);
        file_actions::validate_file_name(&children, name.as_deref(), &self.explorer.edit.as_ref()?.input.value)
    }

    /// explorerviewlet.css `.explorer-item .monaco-inputbox`: a 20px input inside a 1px focusBorder outline
    /// (the message's border while it has one),
    /// and below it the validation message (inputBox.css `.monaco-inputbox-message`).
    pub(super) fn explorer_input_box(&self, label_line: f32, focused: bool, cx: &mut Context<Self>) -> Div {
        let message = self.explorer_edit_message();
        let border = match message.as_ref().map(|(_, severity)| *severity) {
            Some(Severity::Error) => "inputValidation.errorBorder",
            Some(Severity::Warning) => "inputValidation.warningBorder",
            Some(_) => "inputValidation.infoBorder",
            None => "focusBorder",
        };
        let message = message.map(|(message, severity)| {
            let (background, foreground, border) = match severity {
                Severity::Error => ("inputValidation.errorBackground", "inputValidation.errorForeground", "inputValidation.errorBorder"),
                Severity::Warning => ("inputValidation.warningBackground", "inputValidation.warningForeground", "inputValidation.warningBorder"),
                _ => ("inputValidation.infoBackground", "inputValidation.infoForeground", "inputValidation.infoBorder"),
            };
            // Deferred, so it paints over the rows below the edited one as the reference's context view does.
            deferred(
                div()
                    .absolute()
                    .top(px(21.))
                    .left_0()
                    .right_0()
                    .p(px(4.8))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .bg(self.color(background))
                    .text_color(self.foreground_or(foreground))
                    .border_1()
                    .border_color(self.color(border))
                    .child(markdown_bold(&message)),
            )
        });
        div()
            .relative()
            .h(px(label_line))
            .flex()
            .items_center()
            .child(
                div()
                    .w_full()
                    .h(px(20.))
                    .border_1()
                    .rounded(px(4.))
                    .border_color(self.color(border))
                    .bg(self.color("input.background"))
                    .text_color(self.foreground_or("input.foreground"))
                    .flex()
                    .child(div().flex_1().h_full().child(self.input_text(InputId::Explorer, InputLook { password: false, placeholder: None, focused }, cx))),
            )
            .children(message)
    }

    pub(super) fn edit_explorer_input(&mut self, edit: impl FnOnce(&mut InputBox), cx: &mut Context<Self>) {
        if let Some(explorer_edit) = self.explorer.edit.as_mut() {
            edit(&mut explorer_edit.input);
        }
        cx.notify();
    }

    /// Enter accepts a value without an error, Escape cancels, F2 cycles the selection of a file name.
    pub(super) fn explorer_input_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        match key {
            "enter" => {
                if self.explorer_edit_message().is_none_or(|(_, severity)| severity != Severity::Error) {
                    self.finish_explorer_edit(true, window, cx);
                }
            }
            "escape" => self.finish_explorer_edit(false, window, cx),
            "f2" => {
                let Some(edit) = self.explorer.edit.as_mut() else { return true };
                let is_dir = edit.renamed.as_ref().zip(self.folder.as_ref()).is_some_and(|(path, tree)| tree.is_folder(path));
                let Some(dot) = edit.input.value.rfind('.').filter(|_| !is_dir) else { return true };
                let dot = edit.input.value[..dot].chars().count();
                let len = edit.input.len();
                edit.f2_selection = (edit.f2_selection + 1) % 3;
                match edit.f2_selection {
                    1 => edit.input.select(0, len),
                    2 => edit.input.select(dot + 1, len),
                    _ => edit.input.select(0, dot),
                }
                cx.notify();
            }
            _ => return false,
        }
        true
    }

    /// `onFinish` of the editable data: the editor goes, the tree takes the focus back, then the item is
    /// created or renamed.
    fn finish_explorer_edit(&mut self, success: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parent) = self.explorer_edit_parent() else { return };
        let Some(edit) = self.explorer.edit.take() else { return };
        let new_item = self.folder.as_mut().and_then(|tree| {
            tree.invalidate_rows();
            tree.new_item.take()
        });
        self.explorer.input.reset();
        window.focus(&self.explorer.focus.clone(), cx);
        cx.notify();
        let value = edit.input.value;
        if !success {
            return;
        }
        let target = parent.0.join(&value);
        match (edit.renamed, new_item) {
            (Some(renamed), _) if renamed != target => {
                let label = crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#renameBulkEdit", "Rename {0} to {1}", &[&file_name(&renamed), &value]);
                let Some(tree) = self.folder.as_ref() else { return };
                let edits = vec![FileEdit::Rename { old: tree.resource(&renamed), new: tree.resource(&target), options: FileEditOptions::default() }];
                let confirm = self.setting("explorer.confirmUndo") == json!("verbose");
                cx.spawn_in(window, async move |workbench, cx| {
                    if let Err(error) = apply_bulk_edit(&workbench, cx, edits, label, confirm).await {
                        notify_error(&workbench, cx, error).await;
                    }
                })
                .detach();
            }
            (None, Some(NewItem { is_dir, .. })) => self.create_explorer_item(target, is_dir || value.ends_with('/'), value, window, cx),
            _ => {}
        }
    }

    /// `onSuccess` of openExplorerAndCreate: a new folder is selected, a new file opens pinned; a failure offers
    /// to try again (`onErrorWithRetry`).
    fn create_explorer_item(&mut self, target: PathBuf, is_dir: bool, value: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(new) = self.folder.as_ref().map(|tree| tree.resource(&target)) else { return };
        cx.spawn_in(window, async move |workbench, cx| {
            let options = FileEditOptions { folder: Some(is_dir), ..FileEditOptions::default() };
            let edits = vec![FileEdit::Create { new: new.clone(), options, contents: None }];
            match apply_bulk_edit(&workbench, cx, edits, crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#createBulkEdit", "Create {0}", &[&value]), true).await {
                Ok(()) => {
                    let _ = workbench.update_in(cx, |workbench, window, cx| match is_dir {
                        true => workbench.select_explorer_item(&target, window, cx),
                        false => workbench.open_explorer_file(target, true, window, cx),
                    });
                }
                Err(error) => {
                    let retry = workbench.update(cx, |workbench, cx| {
                        cx.notify();
                        workbench.prompt_notification(crate::notifications::Severity::Error, error, &[&crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#retry"), "Retry")])
                    });
                    if let Ok(answer) = retry
                        && answer.await == Ok(Ok(json!(0)))
                    {
                        let _ = workbench.update_in(cx, |workbench, window, cx| workbench.create_explorer_item(target, is_dir, value, window, cx));
                    }
                }
            }
        })
        .detach();
    }

    /// The moves an operation ran, read from the renames of the edits that reverse it (`new` back to `old`).
    pub(super) fn follow_explorer_moves(&mut self, undo: &FileUndo) {
        let Some(tree) = self.folder.as_mut() else { return };
        for edit in undo.operations.iter().flatten() {
            if let FileEdit::Rename { old, new, .. } = edit {
                tree.move_item(&files::disk::fs_path(new), &files::disk::fs_path(old));
            }
        }
    }

    /// `explorerService.select(resource, true)`: revealed, selected and focused.
    pub(super) fn select_explorer_item(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(tree) = self.folder.as_mut() {
            tree.reveal(path);
        }
        self.reveal_explorer_focus(true);
        window.focus(&self.explorer.focus.clone(), cx);
        cx.notify();
    }

    /// `moveFileToTrashHandler` and `deleteFileHandler`: the selection without the workspace folders.
    fn delete_explorer_items(&mut self, use_trash: bool, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(tree) = self.folder.as_ref() else { return Outcome::done() };
        let stats: Vec<PathBuf> = tree.context(true, false).into_iter().filter(|stat| !tree.is_root(stat)).collect();
        if stats.is_empty() {
            return Outcome::done();
        }
        // `resources.distinctParents`: an item inside another deleted one goes with it.
        let distinct: Vec<PathBuf> = stats.iter().filter(|stat| !stats.iter().any(|other| other != *stat && stat.starts_with(other))).cloned().collect();
        // `useTrash` needs the provider's Trash capability, which no extension provider has.
        let use_trash = use_trash && self.setting("files.enableTrash") == json!(true) && distinct.iter().all(|stat| tree.provider_resource(stat).is_none());
        let items: Vec<(PathBuf, files::Resource, bool)> = distinct.into_iter().map(|stat| (tree.resource(&stat), tree.is_folder(&stat), stat)).map(|(resource, is_dir, stat)| (stat, resource, is_dir)).collect();
        cx.spawn_in(window, async move |workbench, cx| delete_files(workbench, cx, items, use_trash).await).detach();
        Outcome::done()
    }

    /// `copyFileHandler` and `cutFileHandler`: `setToCopy` with the selection.
    fn copy_explorer_items(&mut self, cut: bool, cx: &mut Context<Self>) -> Outcome {
        let Some(tree) = self.folder.as_mut() else { return Outcome::done() };
        let stats = tree.context(true, false);
        if !stats.is_empty() {
            crate::clipboard::write_resources(&stats, cx);
            tree.clipboard = stats;
            tree.cut = cut;
            tree.file_copied = true;
            cx.notify();
        }
        Outcome::done()
    }

    /// `pasteFileHandler` for the files on the clipboard (`readResources`), else another app's copied files after
    /// `explorer.confirmPasteNative` asks: each into the focused folder or the focused file's folder under a free
    /// name, or moved there after a cut.
    fn paste_explorer_items(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(tree) = self.folder.as_ref() else { return Outcome::done() };
        if self.explorer.edit.is_some() {
            return Outcome::done();
        }
        let Some(element) = tree.context(false, false).into_iter().next().or_else(|| tree.workspace.folders.first().map(|folder| folder.fs_path().to_path_buf())) else { return Outcome::done() };
        let resources = crate::clipboard::distinct_parents(crate::clipboard::read_resources(cx));
        // explorerView.ts's paste listener: Cmd+V also pastes the files another app copied (`clipboardData.files`).
        let native = match resources.is_empty() {
            true => super::paste_edits::clipboard_contents(cx).map(|(_, _, files)| files).unwrap_or_default(),
            false => Vec::new(),
        };
        let confirm_native = !native.is_empty() && self.setting("explorer.confirmPasteNative") == json!(true);
        let native_message = match native.as_slice() {
            [file] => (crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#confirmPasteNative", "Are you sure you want to paste '{0}'?", &[&file_name(file)]), None),
            files => (crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#confirmMultiPasteNative", "Are you sure you want to paste the following {0} items?", &[&files.len().to_string()]), Some(file_actions::file_names_message(&files.iter().map(|file| file.to_string_lossy().into_owned()).collect::<Vec<_>>()))),
        };
        // Another app's files are on the disk; the Explorer's own are where its tree says.
        let explorer_items = native.is_empty();
        let sources = if explorer_items { resources } else { native };
        let cut = tree.cut;
        let naming = self.incremental_naming();
        let mut pairs = Vec::new();
        for source in sources {
            if element != source && element.starts_with(&source) {
                return Outcome::error(crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#fileIsAncestor"), "File to paste is an ancestor of the destination folder").into_owned());
            }
            let folder = match element == source {
                true => source.parent().expect("a pasted item has a parent").to_path_buf(),
                false => tree.folder_for(&element),
            };
            let (source_resource, is_dir) = match explorer_items {
                true => (tree.resource(&source), tree.is_folder(&source)),
                false => (resource(&source), source.is_dir()),
            };
            let folder_resource = tree.resource(&folder);
            pairs.push((source, source_resource, is_dir, folder, folder_resource));
        }
        let confirm_undo = self.setting("explorer.confirmUndo");
        cx.spawn_in(window, async move |workbench, cx| {
            let (message, detail) = native_message;
            if confirm_native && !confirm_or_stop_asking(&workbench, cx, PromptLevel::Info, message, detail, &crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#pasteButtonLabel"), "&&Paste"), "explorer.confirmPasteNative").await {
                return;
            }
            let mut targets = Vec::new();
            for (source, source_resource, is_dir, folder, folder_resource) in &pairs {
                let name = file_name(source);
                let target = match naming {
                    None if tree_exists(&workbench, cx, &folder.join(&name)) && !confirm(&workbench, cx, PromptLevel::Warning, crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#confirmOverwrite", "A file or folder with the name '{0}' already exists in the destination folder. Do you want to replace it?", &[&name]), None, &crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#replaceButtonLabel"), "&&Replace")).await => continue,
                    None => folder.join(&name),
                    // Moving to the same folder keeps the name.
                    Some(_) if cut => folder.join(&name),
                    Some(naming) => valid_paste_target(folder, &name, *is_dir, naming, |path| tree_exists(&workbench, cx, path)),
                };
                let target_resource = folder_resource.join(&file_name(&target));
                targets.push((source_resource.clone(), target, target_resource, *is_dir));
            }
            if targets.is_empty() {
                return;
            }
            let options = FileEditOptions { overwrite: Some(naming.is_none()), ..FileEditOptions::default() };
            let count = targets.len();
            let first = file_name(&targets[0].1);
            let (edits, label, confirm_before_undo) = match cut {
                true => (
                    targets.iter().map(|(source, _, target, _)| FileEdit::Rename { old: source.clone(), new: target.clone(), options: options.clone() }).collect(),
                    if count > 1 { crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#moveBulkEdit", "Move {0} files", &[&count.to_string()]) } else { crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#moveFileBulkEdit", "Move {0}", &[&first]) },
                    confirm_undo == json!("verbose"),
                ),
                false => (
                    targets.iter().map(|(source, _, target, _)| FileEdit::Copy { old: source.clone(), new: target.clone(), options: FileEditOptions { copy: Some(true), ..options.clone() } }).collect(),
                    if count > 1 { crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#copyBulkEdit", "Paste {0} files", &[&count.to_string()]) } else { crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#copyFileBulkEdit", "Paste {0}", &[&first]) },
                    confirm_undo != json!("light"),
                ),
            };
            let result = apply_bulk_edit(&workbench, cx, edits, label, confirm_before_undo).await;
            let _ = workbench.update_in(cx, |workbench, window, cx| {
                if cut && let Some(tree) = workbench.folder.as_mut() {
                    tree.clipboard.clear();
                    tree.cut = false;
                    tree.file_copied = false;
                }
                if result.is_ok() {
                    let target = targets[0].1.clone();
                    workbench.select_explorer_item(&target, window, cx);
                    if count == 1 && !targets[0].3 {
                        workbench.open_explorer_file(target, true, window, cx);
                        workbench.select_explorer_item(&targets[0].1, window, cx);
                    }
                }
            });
            if let Err(error) = result {
                notify_error(&workbench, cx, error).await;
            }
        })
        .detach();
        Outcome::done()
    }

    /// `UndoCommand` and `RedoCommand` with the Explorer focused: `undo(UNDO_REDO_SOURCE)`.
    pub(super) fn explorer_undo(&mut self, command: &str, window: &mut Window, cx: &mut Context<Self>) -> Option<Outcome> {
        let direction = match command {
            "undo" => Direction::Undo,
            "redo" => Direction::Redo,
            _ => return None,
        };
        let focused = self.explorer.focus.is_focused(window) || self.explorer.input_focus.is_focused(window);
        if !focused || self.setting("explorer.enableUndo") != json!(true) {
            return None;
        }
        let service = self.editors.undo_redo.clone();
        let next = {
            let mut undo = service.borrow_mut();
            match direction {
                Direction::Undo if undo.can_undo_source(UNDO_SOURCE) => undo.undo_source(UNDO_SOURCE),
                Direction::Redo if undo.can_redo_source(UNDO_SOURCE) => undo.redo_source(UNDO_SOURCE),
                _ => return None,
            }
        };
        self.run_undo_steps(service, next, window, cx);
        Some(Outcome::done())
    }
}

/// The Explorer items a drag carries (explorerViewer.ts `FileDragAndDrop`); it draws the drag image
/// (dnd.css `.monaco-drag-image`) with `getDragLabel`.
#[derive(Clone)]
pub struct DraggedItems {
    pub paths: Vec<PathBuf>,
    background: Rgba,
    foreground: Rgba,
    outline: Option<Rgba>,
}

impl Render for DraggedItems {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let label = match self.paths.as_slice() {
            [path] => file_name(path),
            paths => paths.len().to_string(),
        };
        drag_image(label, self.background, self.foreground, self.outline)
    }
}

pub(super) fn drag_image(label: String, background: Rgba, foreground: Rgba, outline: Option<Rgba>) -> gpui::Div {
    div()
        .px(px(7.))
        .py(px(1.))
        .rounded(px(10.))
        .text_size(px(12.))
        .bg(background)
        .text_color(foreground)
        .when_some(outline, |image, color| image.border_1().border_color(color))
        .child(label)
}

impl Workbench {
    /// The items a drag on `path` carries: the selection when it holds `path`, else `path` alone; workspace
    /// folders do not move.
    pub(super) fn explorer_drag(&self, path: &Path) -> Option<DraggedItems> {
        let tree = self.folder.as_ref()?;
        if !tree.shows_roots() && tree.is_root(path) || self.setting("explorer.enableDragAndDrop") != json!(true) {
            return None;
        }
        let paths = match tree.selected.iter().any(|selected| selected == path) {
            true => tree.context(true, false),
            false => vec![path.to_path_buf()],
        };
        Some(DraggedItems {
            paths,
            background: self.color("list.activeSelectionBackground"),
            foreground: self.foreground_or("list.activeSelectionForeground"),
            outline: self.theme.color("list.focusOutline").or(self.theme.color("focusBorder")),
        })
    }

    /// `handleDragOver` with the pointer over `over`, or over the empty area below the rows: the folder it drops into
    /// (a file drops into its folder, the empty area into the last workspace folder), unless that would move an item
    /// onto itself, into its own folder or below itself. Roots alone reorder: over a root, before or after it by
    /// `after` (the pointer in the row's lower half), over the empty area to the end.
    pub(super) fn explorer_drag_over(&mut self, over: Option<&Path>, after: bool, items: &DraggedItems, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = self.folder.as_ref() else { return };
        let root_drop = RootDrop { target: over.filter(|path| tree.is_root(path)).map(Path::to_path_buf), after };
        if items.paths.iter().all(|path| tree.is_root(path)) {
            let accepted = over.is_none() || root_drop.target.is_some();
            self.set_explorer_root_drop(accepted.then_some(root_drop), cx);
            return self.set_explorer_drop_target(None, over, window, cx);
        }
        let tree = self.folder.as_ref().expect("checked above");
        let copy = window.modifiers().alt;
        let target = match over {
            Some(path) => tree.folder_for(path),
            None if !copy && items.paths.iter().all(|source| source.parent().is_some_and(|parent| tree.is_root(parent))) => {
                return self.set_explorer_drop_target(None, over, window, cx);
            }
            None => match last_root(tree) {
                Some(root) => root,
                None => return self.set_explorer_drop_target(None, over, window, cx),
            },
        };
        let rejected = items.paths.iter().filter(|source| !tree.is_root(source)).any(|source| *source == target || (!copy && source.parent() == Some(&target)) || target.starts_with(source));
        self.set_explorer_root_drop((!rejected).then_some(root_drop), cx);
        self.set_explorer_drop_target((!rejected).then_some(target), over, window, cx);
    }

    /// `handleDragOver` for files dragged in from another app (`NativeDragAndDropData`): always a copy, into the
    /// folder under the pointer or the last workspace folder.
    pub(super) fn explorer_external_drag_over(&mut self, over: Option<&Path>, window: &mut Window, cx: &mut Context<Self>) {
        self.set_explorer_root_drop(None, cx);
        let Some(tree) = self.folder.as_ref() else { return };
        let target = match over {
            _ if self.setting("explorer.enableDragAndDrop") != json!(true) => None,
            Some(path) => Some(tree.folder_for(path)),
            None => last_root(tree),
        };
        self.set_explorer_drop_target(target, over, window, cx);
    }

    fn set_explorer_root_drop(&mut self, root_drop: Option<RootDrop>, cx: &mut Context<Self>) {
        if self.explorer.root_drop != root_drop {
            self.explorer.root_drop = root_drop;
            cx.notify();
        }
    }

    /// A collapsed folder held under the pointer for 500ms expands (`autoExpand`).
    fn set_explorer_drop_target(&mut self, target: Option<PathBuf>, over: Option<&Path>, window: &mut Window, cx: &mut Context<Self>) {
        if self.explorer.drop_target == target {
            return;
        }
        self.explorer.drop_target = target.clone();
        self.explorer.expand_timer = None;
        let Some(tree) = self.folder.as_ref() else { return };
        if let Some(folder) = target.filter(|folder| Some(folder.as_path()) == over && !tree.is_expanded(folder)) {
            self.explorer.expand_timer = Some(cx.spawn_in(window, async move |workbench, cx| {
                cx.background_executor().timer(Duration::from_millis(500)).await;
                let _ = workbench.update(cx, |workbench, cx| {
                    if workbench.explorer.drop_target.as_ref() == Some(&folder)
                        && let Some(tree) = workbench.folder.as_mut()
                    {
                        tree.expand(&folder);
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    /// iconLabel.ts with a label array: an `a.label-name` per folder of a compact row, a half-opaque `/` 2px from its
    /// neighbors. explorerviewlet.css underlines the hovered name and, in the focused row, the current one; a name is
    /// the drop target on its own. Pressing a name makes it current (`renderCompressedElements` mousedown).
    pub(super) fn compressed_label(&self, folders: &[(PathBuf, String)], navigation: &Navigation, row_focused: bool, drop_target: Option<&PathBuf>, cx: &mut Context<Self>) -> Div {
        let row = navigation.items.last().expect("a compact row has folders").clone();
        let drop_background = self.color("list.dropBackground");
        div().flex().children(folders.iter().enumerate().map(|(index, (folder, name))| {
            let is_last = index == folders.len() - 1;
            let current = (row.clone(), index);
            let menu_target = (row.clone(), index);
            let over = folder.clone();
            let external_over = folder.clone();
            div()
                .id(("explorer-compressed-name", index))
                .flex()
                .group("explorer-compressed-name")
                .child(
                    div()
                        .rounded(px(3.))
                        .when(row_focused && index == navigation.index, |name| name.underline())
                        .group_hover("explorer-compressed-name", |name| name.underline())
                        .when(drop_target == Some(folder), |name| name.bg(drop_background))
                        .child(name.clone()),
                )
                .when(!is_last, |name| name.child(div().mx(px(2.)).opacity(0.5).child("/")))
                .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _: &MouseDownEvent, _, cx| workbench.set_compressed_current(&current.0, current.1, cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    workbench.set_compressed_current(&menu_target.0, menu_target.1, cx);
                    workbench.show_explorer_context_menu(Some(&menu_target.0), event.position, window, cx);
                }))
                .when(!is_last, |name| {
                    name.on_drag_move(cx.listener(move |workbench, event: &DragMoveEvent<DraggedItems>, window, cx| {
                        if event.bounds.contains(&event.event.position) {
                            cx.stop_propagation();
                            let items = event.drag(cx).clone();
                            workbench.explorer_drag_over(Some(&over), false, &items, window, cx);
                        }
                    }))
                    .on_drag_move(cx.listener(move |workbench, event: &DragMoveEvent<ExternalPaths>, window, cx| {
                        if event.bounds.contains(&event.event.position) {
                            cx.stop_propagation();
                            workbench.explorer_external_drag_over(Some(&external_over), window, cx);
                        }
                    }))
                })
        }))
    }

    fn set_compressed_current(&mut self, row: &Path, index: usize, cx: &mut Context<Self>) {
        let tree = self.folder.as_mut().expect("rows exist only with a folder");
        if let Some(mut navigation) = tree.navigation_at(row) {
            navigation.set_index(index);
            tree.set_navigation(&navigation);
            cx.notify();
        }
    }

    /// `handleExplorerDrop`: Alt copies, otherwise the items move after `explorer.confirmDragAndDrop` asks; dragged
    /// roots reorder first (`doHandleRootDrop`).
    pub(super) fn explorer_drop(&mut self, items: &DraggedItems, window: &mut Window, cx: &mut Context<Self>) {
        self.explorer.expand_timer = None;
        let target = self.explorer.drop_target.take();
        let root_drop = self.explorer.root_drop.take();
        let Some(tree) = self.folder.as_ref() else { return };
        cx.notify();
        let copy = window.modifiers().alt;
        let distinct: Vec<PathBuf> = items.paths.iter().filter(|stat| !items.paths.iter().any(|other| other != *stat && stat.starts_with(other))).cloned().collect();
        let (roots, sources): (Vec<PathBuf>, Vec<PathBuf>) = distinct.iter().cloned().partition(|stat| tree.is_root(stat));
        let source_items: Vec<(Resource, bool)> = sources.iter().map(|source| (tree.resource(source), tree.is_folder(source))).collect();
        let target_resource = target.as_deref().map(|target| tree.resource(target));
        let accepted = match sources.is_empty() {
            true => root_drop.is_some(),
            false => target.is_some(),
        };
        if !accepted {
            return;
        }
        let root_name = |root: &Path| tree.workspace.folders.iter().find(|folder| folder.fs_path() == root).map_or_else(|| file_name(root), |folder| folder.name.clone());
        let target_name = target.as_deref().map(file_name).unwrap_or_default();
        let (message, detail) = match distinct.as_slice() {
            [_, _, ..] if sources.is_empty() => (crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/views/explorerViewer#confirmRootsMove"), "Are you sure you want to change the order of multiple root folders in your workspace?").into_owned(), None),
            [_, _, ..] => (crate::nls::localize_args("vs/workbench/contrib/files/browser/views/explorerViewer#confirmMultiMove", "Are you sure you want to move the following {0} files into '{1}'?", &[&distinct.len().to_string(), &target_name]), Some(file_actions::file_names_message(&distinct.iter().map(|stat| file_name(stat)).collect::<Vec<_>>()))),
            [item] if roots.is_empty() => (crate::nls::localize_args("vs/workbench/contrib/files/browser/views/explorerViewer#confirmMove", "Are you sure you want to move '{0}' into '{1}'?", &[&file_name(item), &target_name]), None),
            [root] => (crate::nls::localize_args("vs/workbench/contrib/files/browser/views/explorerViewer#confirmRootMove", "Are you sure you want to change the order of root folder '{0}' in your workspace?", &[&root_name(root)]), None),
            _ => return,
        };
        let confirm_move = !copy && self.setting("explorer.confirmDragAndDrop") == json!(true);
        let naming = self.incremental_naming();
        let confirm_undo = self.setting("explorer.confirmUndo");
        cx.spawn_in(window, async move |workbench, cx| {
            if confirm_move && !confirm_or_stop_asking(&workbench, cx, PromptLevel::Info, message, detail, &crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/views/explorerViewer#moveButtonLabel"), "&&Move"), "explorer.confirmDragAndDrop").await {
                return;
            }
            if let Some(root_drop) = root_drop.filter(|_| !roots.is_empty()) {
                let reordered = workbench.update_in(cx, |workbench, window, cx| workbench.reorder_workspace_roots(&roots, &root_drop, window, cx));
                if let Ok(Err(error)) = reordered {
                    notify_error(&workbench, cx, error).await;
                }
            }
            let (Some(target), Some(target_resource)) = (target.filter(|_| !sources.is_empty()), target_resource) else { return };
            let suffix = label_suffix(&sources);
            let result = match copy {
                true => {
                    let mut edits = Vec::new();
                    let mut targets = Vec::new();
                    for (source, (source_resource, is_dir)) in sources.iter().zip(&source_items) {
                        let name = file_name(source);
                        let new = match naming {
                            None if tree_exists(&workbench, cx, &target.join(&name)) && !confirm(&workbench, cx, PromptLevel::Warning, overwrite_message(&name), Some(crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#irreversible"), "This action is irreversible!").into_owned()), &crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#replaceButtonLabel"), "&&Replace")).await => continue,
                            None => target.join(&name),
                            Some(naming) => valid_paste_target(&target, &name, *is_dir, naming, |path| tree_exists(&workbench, cx, path)),
                        };
                        let options = FileEditOptions { copy: Some(true), overwrite: Some(naming.is_none()), ..FileEditOptions::default() };
                        edits.push(FileEdit::Copy { old: source_resource.clone(), new: target_resource.join(&file_name(&new)), options });
                        if !is_dir {
                            targets.push(new);
                        }
                    }
                    let result = apply_bulk_edit(&workbench, cx, edits, crate::nls::localize_args("vs/workbench/contrib/files/browser/views/explorerViewer#copy", "Copy {0}", &[&suffix]), confirm_undo != json!("light")).await;
                    if result.is_ok() {
                        let _ = workbench.update_in(cx, |workbench, window, cx| {
                            for target in targets {
                                workbench.open_explorer_file(target, true, window, cx);
                            }
                        });
                    }
                    result
                }
                false => {
                    let moves: Vec<(PathBuf, PathBuf)> = sources.iter().map(|source| (source.clone(), target.join(file_name(source)))).collect();
                    let existing: Vec<String> = moves.iter().filter(|(_, new)| tree_exists(&workbench, cx, new)).map(|(_, new)| file_name(new)).collect();
                    // FILE_MOVE_CONFLICT: a folder that exists asks to merge or replace, anything else to replace.
                    let overwrite = !existing.is_empty();
                    // shortcut: folders merge on the disk only; a provider folder that exists is replaced, upstream merges it too.
                    let on_disk = target_resource.scheme == "file" && source_items.iter().all(|(source, _)| source.scheme == "file");
                    let can_merge = on_disk && moves.iter().any(|(old, new)| new.exists() && can_merge_folders(old, new));
                    if can_merge {
                        match confirm_merge_or_replace(&workbench, cx, &existing).await {
                            FolderConflict::Cancel => return,
                            FolderConflict::Replace => {}
                            FolderConflict::Merge => {
                                let edits = merge_file_edits(&sources, &target, false);
                                if let Err(error) = apply_bulk_edit(&workbench, cx, edits, crate::nls::localize_args("vs/workbench/contrib/files/browser/views/explorerViewer#move", "Move {0}", &[&suffix]), confirm_undo == json!("verbose")).await {
                                    notify_error(&workbench, cx, error).await;
                                }
                                return;
                            }
                        }
                    } else if overwrite {
                        let (message, detail) = match existing.as_slice() {
                            [name] => (overwrite_message(name), crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#irreversible"), "This action is irreversible!").into_owned()),
                            names => (
                                crate::nls::localize_args("vs/workbench/contrib/files/browser/fileImportExport#confirmManyOverwrites", "The following {0} files and/or folders already exist in the destination folder. Do you want to replace them?", &[&names.len().to_string()]),
                                format!("{}\n{}", file_actions::file_names_message(names), crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#irreversible"), "This action is irreversible!")),
                            ),
                        };
                        if !confirm(&workbench, cx, PromptLevel::Warning, message, Some(detail), &crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#replaceButtonLabel"), "&&Replace")).await {
                            return;
                        }
                    }
                    let options = FileEditOptions { overwrite: Some(overwrite), ..FileEditOptions::default() };
                    let edits = moves.iter().zip(&source_items).map(|((_, new), (old, _))| FileEdit::Rename { old: old.clone(), new: target_resource.join(&file_name(new)), options: options.clone() }).collect();
                    apply_bulk_edit(&workbench, cx, edits, crate::nls::localize_args("vs/workbench/contrib/files/browser/views/explorerViewer#move", "Move {0}", &[&suffix]), confirm_undo == json!("verbose")).await
                }
            };
            if let Err(error) = result {
                notify_error(&workbench, cx, error).await;
            }
        })
        .detach();
    }

    /// explorerViewer.ts `doHandleRootDrop`: the roots move before or after the target root, or to the end, with
    /// every folder written back with its name.
    fn reorder_workspace_roots(&mut self, roots: &[PathBuf], root_drop: &RootDrop, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let folders = self.workspace().map(|workspace| workspace.folders.clone()).unwrap_or_default();
        let mut target_index = None;
        let mut source_indices = Vec::new();
        let mut kept = Vec::new();
        let mut moved = Vec::new();
        for (index, folder) in folders.into_iter().enumerate() {
            if root_drop.target.as_deref() == Some(folder.fs_path()) {
                target_index = Some(index);
            }
            let is_moved = roots.iter().any(|root| root == folder.fs_path());
            let name = folder.name.clone();
            let data = (folder, Some(name));
            match is_moved {
                true => {
                    source_indices.push(index);
                    moved.push(data);
                }
                false => kept.push(data),
            }
        }
        let mut at = target_index.map_or(kept.len(), |index| index + usize::from(root_drop.after));
        if target_index.is_some() {
            for source_index in source_indices {
                if source_index < at {
                    at -= 1;
                }
            }
        }
        let at = at.min(kept.len());
        kept.splice(at..at, moved);
        self.update_workspace_folders(0, kept.len(), kept, false, window, cx)
    }

    /// The tree below its last row. A drop there has no target row (explorerViewer.ts `drop`), so it goes into the
    /// last workspace folder; with no root rows that folder is the whole list, highlighted here too.
    pub(super) fn explorer_empty_area(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let whole_list_targeted = cx.has_active_drag()
            && self.folder.as_ref().is_some_and(|tree| !tree.shows_roots() && self.explorer.drop_target.as_ref().is_some_and(|target| tree.is_root(target)));
        div()
            .id("explorer-empty-area")
            .flex_1()
            .when(whole_list_targeted, |area| area.bg(self.color("list.dropBackground")))
            .on_drag_move(cx.listener(|workbench, event: &DragMoveEvent<DraggedItems>, window, cx| {
                if event.bounds.contains(&event.event.position) {
                    let items = event.drag(cx).clone();
                    workbench.explorer_drag_over(None, true, &items, window, cx);
                }
            }))
            .on_drag_move(cx.listener(|workbench, event: &DragMoveEvent<ExternalPaths>, window, cx| {
                if event.bounds.contains(&event.event.position) {
                    workbench.explorer_external_drag_over(None, window, cx);
                }
            }))
            .on_drop(cx.listener(|workbench, items: &DraggedItems, window, cx| workbench.explorer_drop(items, window, cx)))
            .on_drop(cx.listener(|workbench, paths: &ExternalPaths, window, cx| workbench.explorer_import(paths, window, cx)))
    }

    /// fileImportExport.ts `ExternalFileImport.doImport`: folders dropped on a workspace folder ask whether to copy
    /// them, then each dropped item whose name the target already has asks to replace it, and the rest copy in.
    pub(super) fn explorer_import(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        self.explorer.expand_timer = None;
        let Some(target) = self.explorer.drop_target.take() else { return };
        let Some(tree) = self.folder.as_ref() else { return };
        cx.notify();
        window.activate_window();
        let folders: Vec<PathBuf> = paths.paths().iter().filter(|path| path.is_dir()).cloned().collect();
        let ask_about_folders = !folders.is_empty() && tree.is_root(&target);
        let resources = paths.paths().to_vec();
        let target_resource = tree.resource(&target);
        let provider_names = (target_resource.scheme != "file").then(|| tree.child_names(&target));
        let confirm_undo = self.setting("explorer.confirmUndo");
        let auto_open = self.setting("explorer.autoOpenDroppedFile") == json!(true);
        cx.spawn_in(window, async move |workbench, cx| {
            if ask_about_folders {
                // Every dropped folder is a `file` resource, as every workspace folder, so Add is always offered.
                let (message, add, copy) = match folders.as_slice() {
                    [folder] => {
                        let name = file_name(folder);
                        (crate::nls::localize_args("vs/workbench/contrib/files/browser/fileImportExport#dropFolder", "Do you want to copy '{0}' or add '{0}' as a folder to the workspace?", &[&name]), crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#addFolder"), "&&Add Folder to Workspace"), crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#copyFolder"), "&&Copy Folder"))
                    }
                    _ => (crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#dropFolders"), "Do you want to copy the folders or add the folders to the workspace?").into_owned(), crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#addFolders"), "&&Add Folders to Workspace"), crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#copyFolders"), "&&Copy Folders")),
                };
                match prompt(&workbench, cx, PromptLevel::Info, message, &[&add, &copy, &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")]).await {
                    Some(0) => {
                        let _ = workbench.update_in(cx, |workbench, window, cx| {
                            let to_add = folders.into_iter().map(|folder| super::workspace_editing::file_folder_to_add(folder, None)).collect();
                            if let Err(error) = workbench.add_workspace_folders(to_add, None, window, cx) {
                                workbench.notify_error(error);
                            }
                        });
                        return;
                    }
                    Some(1) => {}
                    _ => return,
                }
            }
            if let Err(error) = import_resources(&workbench, cx, (&target, &target_resource, provider_names), resources, confirm_undo != json!("light"), auto_open).await {
                notify_error(&workbench, cx, error).await;
            }
        })
        .detach();
    }

    fn incremental_naming(&self) -> Option<IncrementalNaming> {
        match self.setting("explorer.incrementalNaming").as_str() {
            Some("smart") => Some(IncrementalNaming::Smart),
            Some("disabled") => None,
            _ => Some(IncrementalNaming::Simple),
        }
    }
}

/// `getFileOrFolderLabelSuffix`.
fn label_suffix(items: &[PathBuf]) -> String {
    match items {
        [item] => file_name(item),
        _ if items.iter().all(|item| item.is_dir()) => crate::nls::localize_args("vs/workbench/contrib/files/browser/views/explorerViewer#numberOfFolders", "{0} folders", &[&items.len().to_string()]),
        _ if items.iter().all(|item| !item.is_dir()) => crate::nls::localize_args("vs/workbench/contrib/files/browser/views/explorerViewer#numberOfFiles", "{0} files", &[&items.len().to_string()]),
        _ => format!("{} files and folders", items.len()),
    }
}

/// A validation message's markdown: its only markup is `**bold**` (`renderMarkdown` draws it as `<strong>`).
fn markdown_bold(message: &str) -> StyledText {
    let mut text = String::new();
    let mut bold = Vec::new();
    for (index, part) in message.split("**").enumerate() {
        if index % 2 == 1 {
            bold.push((text.len()..text.len() + part.len(), HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() }));
        }
        text.push_str(part);
    }
    StyledText::new(text).with_highlights(bold)
}

/// `getFileOverwriteConfirm`.
fn overwrite_message(name: &str) -> String {
    crate::nls::localize_args("vs/workbench/contrib/files/browser/fileImportExport#confirmOverwrite", "A file or folder with the name '{0}' already exists in the destination folder. Do you want to replace it?", &[name])
}

/// fileImportExport.ts `FolderConflictChoice`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum FolderConflict {
    Merge,
    Replace,
    Cancel,
}

/// fileImportExport.ts `confirmMergeOrReplace`: folders that already exist in the destination merge or are replaced.
async fn confirm_merge_or_replace(workbench: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, names: &[String]) -> FolderConflict {
    let mut detail = vec![crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#mergeDetail"), "Merging combines the contents of the folders and replaces files with the same name.").into_owned(), crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#irreversible"), "This action is irreversible!").into_owned()];
    let message = match names {
        [name] => crate::nls::localize_args("vs/workbench/contrib/files/browser/fileImportExport#confirmMerge", "A folder with the name '{0}' already exists in the destination folder. Do you want to merge or replace it?", &[name]),
        names => {
            detail.insert(0, file_actions::file_names_message(names));
            crate::nls::localize_args("vs/workbench/contrib/files/browser/fileImportExport#confirmManyMerges", "The following {0} files and/or folders already exist in the destination folder. Do you want to merge or replace them?", &[&names.len().to_string()])
        }
    };
    let detail = detail.join("\n");
    let answer = workbench.update_in(cx, |workbench, window, cx| match workbench.skip_dialogs {
        true => None,
        false => Some(dialog::show_message_box(window, crate::dialog::InTests::Confirm, PromptLevel::Warning, &message, Some(&detail), &[&crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#mergeButtonLabel"), "&&Merge"), &crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#replaceButtonLabel"), "&&Replace"), &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], None, cx)),
    });
    let button = match answer {
        Ok(Some(answer)) => answer.await.map_or(2, |(button, _)| button),
        Ok(None) => 0,
        Err(_) => 2,
    };
    [FolderConflict::Merge, FolderConflict::Replace, FolderConflict::Cancel][button.min(2)]
}

/// fileImportExport.ts `isMergeableFolder`: a symbolic link moves, copies or is replaced as is.
fn is_mergeable_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

/// fileImportExport.ts `canMergeFolders`.
fn can_merge_folders(source: &Path, target: &Path) -> bool {
    is_mergeable_folder(source) && is_mergeable_folder(target)
}

/// fileImportExport.ts `getMergeFileEdits`: `sources` move or copy into `target`; a folder that exists there merges
/// recursively, a file replaces. A move deletes each merged source folder after its contents, not recursively, so it
/// goes only once emptied.
fn merge_file_edits(sources: &[PathBuf], target: &Path, copy: bool) -> Vec<FileEdit> {
    let mut edits = Vec::new();
    for source in sources {
        collect_merge_file_edits(source, target, copy, &mut edits);
    }
    edits
}

fn collect_merge_file_edits(source: &Path, target: &Path, copy: bool, edits: &mut Vec<FileEdit>) {
    let new = target.join(file_name(source));
    if !can_merge_folders(source, &new) {
        let options = FileEditOptions { overwrite: Some(true), copy: Some(copy), ..FileEditOptions::default() };
        edits.push(match copy {
            true => FileEdit::Copy { old: resource(source), new: resource(&new), options },
            false => FileEdit::Rename { old: resource(source), new: resource(&new), options },
        });
        return;
    }
    for child in std::fs::read_dir(source).into_iter().flatten().flatten() {
        collect_merge_file_edits(&child.path(), &new, copy, edits);
    }
    if !copy {
        edits.push(FileEdit::Delete { old: resource(source), options: FileEditOptions { folder: Some(true), skip_trash_bin: Some(true), ..FileEditOptions::default() }, undoes_create: false });
    }
}

/// `deleteFiles`: asks about unsaved changes, then for confirmation (`explorer.confirmDelete`), then deletes;
/// a failure offers to delete permanently, or to retry.
async fn delete_files(workbench: WeakEntity<Workbench>, cx: &mut AsyncWindowContext, items: Vec<(PathBuf, files::Resource, bool)>, mut use_trash: bool) {
    let deleted: Vec<Deleted> = items.iter().map(|(path, _, is_dir)| Deleted { name: file_name(path), is_dir: *is_dir }).collect();
    let mut skip_confirm = false;
    let mut ignore_if_not_exists = false;
    loop {
        let primary = if use_trash { crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#deleteButtonLabelTrash"), "&&Move to Trash") } else { crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#deleteButtonLabel"), "&&Delete") };
        let Ok((dirty, confirm_delete)) = workbench.update(cx, |workbench, _| {
            let dirty = workbench.editors.all_editors().filter(|editor| editor.is_dirty() && items.iter().any(|(item, _, _)| editor.document().path.starts_with(item))).count();
            (dirty, workbench.setting("explorer.confirmDelete") != json!(false))
        }) else {
            return;
        };
        if dirty > 0 {
            let message = match (items.len() > 1, deleted[0].is_dir, dirty) {
                (true, _, _) => crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#dirtyMessageFilesDelete"), "You are deleting files with unsaved changes. Do you want to continue?").into_owned(),
                (false, true, 1) => crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#dirtyMessageFolderOneDelete", "You are deleting a folder {0} with unsaved changes in 1 file. Do you want to continue?", &[&deleted[0].name]),
                (false, true, count) => crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#dirtyMessageFolderDelete", "You are deleting a folder {0} with unsaved changes in {1} files. Do you want to continue?", &[&deleted[0].name, &count.to_string()]),
                (false, false, _) => crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#dirtyMessageFileDelete", "You are deleting {0} with unsaved changes. Do you want to continue?", &[&deleted[0].name]),
            };
            if !confirm(&workbench, cx, PromptLevel::Warning, message, Some(crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#dirtyWarning"), "Your changes will be lost if you don't save them.").into_owned()), &primary).await {
                return;
            }
            skip_confirm = true;
        }
        if !skip_confirm && confirm_delete {
            let (message, detail) = file_actions::delete_confirmation(&deleted, use_trash);
            let confirmed = match use_trash {
                true => confirm_or_stop_asking(&workbench, cx, PromptLevel::Info, message, Some(detail), &primary, "explorer.confirmDelete").await,
                false => confirm(&workbench, cx, PromptLevel::Warning, message, Some(detail), &primary).await,
            };
            if !confirmed {
                return;
            }
        }
        let edits = items
            .iter()
            .zip(&deleted)
            .map(|((_, resource, _), item)| {
                let options = FileEditOptions {
                    recursive: Some(true),
                    folder: Some(item.is_dir),
                    ignore_if_not_exists: Some(ignore_if_not_exists),
                    skip_trash_bin: Some(!use_trash),
                    max_size: Some(MAX_UNDO_FILE_SIZE),
                    ..FileEditOptions::default()
                };
                FileEdit::Delete { old: resource.clone(), options, undoes_create: false }
            })
            .collect();
        let label = if items.len() > 1 { crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#deleteBulkEdit", "Delete {0} files", &[&items.len().to_string()]) } else { crate::nls::localize_args("vs/workbench/contrib/files/browser/fileActions#deleteFileBulkEdit", "Delete {0}", &[&deleted[0].name]) };
        let Err(error) = apply_bulk_edit(&workbench, cx, edits, label, false).await else { return };
        let (message, detail, retry) = match use_trash {
            true => (crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#trashFailed"), "Failed to delete using the Trash. Do you want to permanently delete instead?").into_owned(), Some(file_actions::delete_detail(&deleted).into_owned()), crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#deletePermanentlyButtonLabel"), "&&Delete Permanently")),
            false => (error, None, crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#retryButtonLabel"), "&&Retry")),
        };
        if !confirm(&workbench, cx, PromptLevel::Warning, message, detail, &retry).await {
            return;
        }
        use_trash = false;
        skip_confirm = true;
        ignore_if_not_exists = true;
    }
}

/// `explorerService.applyBulkEdit`: the edits run with the extension host's participants and their undo joins
/// the workbench undo stack under the Explorer's source.
async fn apply_bulk_edit(workbench: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, edits: Vec<FileEdit>, label: String, confirm_before_undo: bool) -> Result<(), String> {
    let receiver = workbench.update(cx, |workbench, _| workbench.host.run_files(FileJob::Apply(edits, None))).map_err(|error| error.to_string())?;
    let undo = receiver.await.map_err(|_| "Canceled".to_string())?.map_err(|error| error.message)?;
    workbench
        .update(cx, |workbench, cx| {
            workbench.follow_explorer_moves(&undo);
            if let Some(tree) = &workbench.folder {
                tree.refresh();
            }
            let group = undo.group;
            let element = UndoElement::File(undo);
            workbench.editors.undo_redo.borrow_mut().push(label, element.resources(), group, UNDO_SOURCE, confirm_before_undo, element);
            cx.notify();
        })
        .map_err(|error| error.to_string())
}

/// `dialogService.confirm`: true for the primary button; with dialogs skipped, confirmed.
pub(super) async fn confirm(workbench: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, level: PromptLevel, message: String, detail: Option<String>, primary: &str) -> bool {
    let answer = workbench.update_in(cx, |workbench, window, cx| match workbench.skip_dialogs {
        true => None,
        false => Some(dialog::show_message_box(window, crate::dialog::InTests::Confirm, level, &message, detail.as_deref(), &[primary, &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], None, cx)),
    });
    match answer {
        Ok(Some(answer)) => matches!(answer.await, Ok((0, _))),
        Ok(None) => true,
        Err(_) => false,
    }
}

/// `dialogService.prompt`: the index of the pressed button; with dialogs skipped, the first.
async fn prompt(workbench: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, level: PromptLevel, message: String, buttons: &[&str]) -> Option<usize> {
    let answer = workbench.update_in(cx, |workbench, window, cx| match workbench.skip_dialogs {
        true => None,
        false => Some(dialog::show_message_box(window, crate::dialog::InTests::Confirm, level, &message, None, buttons, None, cx)),
    });
    match answer {
        Ok(Some(answer)) => answer.await.ok().map(|(button, _)| button),
        Ok(None) => Some(0),
        Err(_) => None,
    }
}

/// `ExternalFileImport.importResources`: a dropped item missing on disk is counted, one whose name `target` already
/// has (in any case, the disk is not PathCaseSensitive) asks to replace it, and the rest copy in as one undoable
/// edit. A single dropped file opens pinned with `explorer.autoOpenDroppedFile`.
/// `target` is the folder's path, its resource and, in a provider folder, the names its provider last listed.
async fn import_resources(workbench: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, target: (&Path, &Resource, Option<Vec<String>>), resources: Vec<PathBuf>, confirm_before_undo: bool, auto_open: bool) -> Result<(), String> {
    let (target, target_resource, provider_names) = target;
    let target_names: std::collections::HashSet<String> = match provider_names {
        Some(names) => names.iter().map(|name| name.to_lowercase()).collect(),
        None => std::fs::read_dir(target).map_err(|error| error.to_string())?.flatten().map(|child| child.file_name().to_string_lossy().to_lowercase()).collect(),
    };
    let mut inaccessible = 0;
    let mut imported = Vec::new();
    for resource in resources {
        if !resource.exists() {
            inaccessible += 1;
            continue;
        }
        let name = file_name(&resource);
        if target_names.contains(&name.to_lowercase()) {
            // shortcut: folders merge on the disk only; a provider folder that exists is replaced, upstream merges it too.
            if target_resource.scheme == "file" && can_merge_folders(&resource, &target.join(&name)) {
                match confirm_merge_or_replace(workbench, cx, std::slice::from_ref(&name)).await {
                    FolderConflict::Cancel => continue,
                    choice => imported.push((resource, choice == FolderConflict::Merge)),
                }
                continue;
            }
            if !confirm(workbench, cx, PromptLevel::Warning, overwrite_message(&name), Some(crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#irreversible"), "This action is irreversible!").into_owned()), &crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#replaceButtonLabel"), "&&Replace")).await {
                continue;
            }
        }
        imported.push((resource, false));
    }
    if inaccessible > 0 {
        let message = match inaccessible {
            1 => crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#fileInaccessible"), "The dropped file could not be accessed for import."),
            _ => crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileImportExport#filesInaccessible"), "Some or all of the dropped files could not be accessed for import."),
        };
        notify_error(workbench, cx, message.into_owned()).await;
    }
    if imported.is_empty() {
        return Ok(());
    }
    let label = match imported.as_slice() {
        [(resource, _)] => crate::nls::localize_args("vs/workbench/contrib/files/browser/fileImportExport#importFile", "Import {0}", &[&file_name(resource)]),
        _ => crate::nls::localize_args("vs/workbench/contrib/files/browser/fileImportExport#importnFile", "Import {0} resources", &[&imported.len().to_string()]),
    };
    let options = FileEditOptions { copy: Some(true), overwrite: Some(true), ..FileEditOptions::default() };
    let mut edits = Vec::new();
    for (old, merge) in &imported {
        match merge {
            true => edits.extend(merge_file_edits(std::slice::from_ref(old), target, true)),
            false => edits.push(FileEdit::Copy { old: resource(old), new: target_resource.join(&file_name(old)), options: options.clone() }),
        }
    }
    apply_bulk_edit(workbench, cx, edits, label, confirm_before_undo).await?;
    if let [(old, false)] = imported.as_slice()
        && auto_open
        && old.is_file()
    {
        let target = target.join(file_name(old));
        let _ = workbench.update_in(cx, |workbench, window, cx| workbench.open_explorer_file(target, true, window, cx));
    }
    Ok(())
}

/// `dialogService.confirm` with the "Do not ask me again" checkbox; a confirmation with the box checked
/// turns `setting` off. With dialogs skipped, confirmed.
async fn confirm_or_stop_asking(workbench: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, level: PromptLevel, message: String, detail: Option<String>, primary: &str, setting: &str) -> bool {
    let ask_label = if setting == "explorer.confirmDragAndDrop" { crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/views/explorerViewer#doNotAskAgain"), "Do not ask me again") } else { crate::nls::localize_key(Some("vs/workbench/contrib/files/browser/fileActions#doNotAskAgain"), "Do not ask me again") };
    let answer = workbench.update_in(cx, |workbench, window, cx| match workbench.skip_dialogs {
        true => None,
        false => Some(dialog::show_message_box(window, crate::dialog::InTests::Confirm, level, &message, detail.as_deref(), &[primary, &crate::nls::localize_key(Some("vs/platform/dialogs/common/dialogs#cancelButton"), "Cancel")], Some(&ask_label), cx)),
    });
    let checked = match answer {
        Ok(Some(answer)) => match answer.await {
            Ok((0, checked)) => checked,
            _ => return false,
        },
        Ok(None) => return true,
        Err(_) => return false,
    };
    if checked {
        let _ = workbench.update(cx, |workbench, _| workbench.update_setting(setting, json!(false)));
    }
    true
}

/// `notificationService.error`.
pub(super) async fn notify_error(workbench: &WeakEntity<Workbench>, cx: &mut AsyncWindowContext, message: String) {
    let _ = workbench.update(cx, |workbench, cx| {
        workbench.notify_error(message);
        cx.notify();
    });
}

/// `findValidPasteFileTarget`: the name, incremented until nothing in the folder has it.
fn valid_paste_target(folder: &Path, name: &str, is_dir: bool, naming: IncrementalNaming, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let mut name = name.to_string();
    while exists(&folder.join(&name)) {
        name = file_actions::increment_file_name(&name, is_dir, naming);
    }
    folder.join(name)
}

/// Where a drop below the rows goes: `explorerService.roots`' last.
fn last_root(tree: &crate::explorer::FileTree) -> Option<PathBuf> {
    tree.workspace.folders.last().map(|folder| folder.fs_path().to_path_buf())
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
}

fn resource(path: &Path) -> Resource {
    Resource::file(path.to_string_lossy())
}

/// `FileTree::exists` from a task: a provider item as its provider last listed it, else the disk.
fn tree_exists(workbench: &WeakEntity<Workbench>, cx: &AsyncWindowContext, path: &Path) -> bool {
    workbench.read_with(cx, |workbench, _| workbench.folder.as_ref().is_some_and(|tree| tree.exists(path))).unwrap_or(false)
}

/// contextkeys.ts `AbstractResourceContextKey.set` of a resource of another scheme: its URI, `uriToPath` (the URI's
/// path), `basename`/`extname` of the path, and `fileService.hasProvider`.
fn non_file_resource_context(resource: &Resource, language: Option<&str>, has_provider: bool, context: &mut crate::contextkey::KeyContext) {
    let uri = Uri { scheme: resource.scheme.clone(), authority: resource.authority.clone(), path: resource.path.clone(), query: resource.query.clone(), fragment: String::new() };
    let name = resource.basename();
    context.insert("resource".into(), json!(uri.to_string(false)));
    context.insert("resourceScheme".into(), json!(resource.scheme));
    context.insert("resourceFilename".into(), json!(name));
    context.insert("resourceDirname".into(), json!(resource.dirname().path));
    context.insert("resourcePath".into(), json!(resource.path));
    context.insert("resourceLangId".into(), json!(language));
    context.insert("resourceExtname".into(), json!(file_actions::extname(name)));
    context.insert("resourceSet".into(), json!(true));
    context.insert("isFileSystemResource".into(), json!(has_provider));
}

/// listWidget.ts `isSelectionSingleChangeEvent`: the modifier that adds a row to a list's selection, Cmd on macOS and Ctrl
/// elsewhere, where GPUI's `platform` is the Super or Windows key. Its `onKeyDown` selects every row with A and the same
/// modifier.
pub(super) fn list_multi_select(modifiers: gpui::Modifiers) -> bool {
    if cfg!(target_os = "macos") { modifiers.platform } else { modifiers.control }
}

/// The modifier `list_multi_select` answers to, held alone.
pub(super) fn list_multi_select_key() -> gpui::Modifiers {
    if cfg!(target_os = "macos") { gpui::Modifiers::command() } else { gpui::Modifiers::control() }
}

impl ListClickMode {
    /// listService.ts `MultipleSelectionController.isSelectionSingleChangeEvent`.
    pub(super) fn multi_select(&self, modifiers: gpui::Modifiers) -> bool {
        if self.alt_multi_select { modifiers.alt } else { list_multi_select(modifiers) }
    }
}

/// How clicks act on list rows; the defaults are Cmd (Ctrl off macOS) for multi-selection and single clicks to open and
/// expand.
pub(super) struct ListClickMode {
    pub(super) alt_multi_select: bool,
    pub(super) open_on_double_click: bool,
    pub(super) expand_on_double_click: bool,
}

/// `workbench.tree.indent` per level: clamped to 0..40 as abstractTree.ts `updateOptions` does, 8 when not a number.
fn tree_indent(value: &Value) -> f32 {
    value.as_f64().map_or(8., |indent| indent.clamp(0., 40.)) as f32
}
