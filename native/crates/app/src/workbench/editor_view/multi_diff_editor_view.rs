//! The multi diff editor (multiDiffEditor.ts, multiDiffEditorWidgetImpl.ts, diffEditorItemTemplate.ts): one list of
//! the files that scrolls as a whole, each a sticky header (collapse chevron, file icon, name, folder, status, the
//! `multiDiffEditor/resource/title` toolbar and Open File) over the file's diff, side by side or inline below the
//! 900px breakpoint, a binary file placeholder where a model does not load. Each file side is a code editor
//! (`FileDiff::editor`) the list scrolls and places its rows in with view zones and hidden lines; the rows draw the
//! fills, placeholders and inline deleted lines over them. Opened by `_workbench.openMultiDiffEditor`
//! (editorCommands.ts) and `_workbench.openScmMultiDiffEditor` (scmMultiDiffSourceResolver.ts).

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{AnyElement, BoxShadow, Context, Div, FontWeight, Rgba, StyledText, Window, canvas, div, point, prelude::*, px};
use serde_json::{Value, json};

use super::diff_editor_view::{DiffOwner, char_ranges_with, diagonal_fill};
use super::diff_gutter::{GutterItem, HunkAction, HunkContext, hunk_context};
use super::font_info::EditorFontStyled as _;
use super::unchanged_regions_view::{BAR_BOX, bar_cursor};
use crate::diff_editor::unchanged_regions::{RevealPreference, UnchangedDrag};
use super::{EditorMetrics, Workbench};
use crate::commands::Outcome;
use crate::contextkey::Expr;
use crate::diff_editor::{Side, ZoneSide, diff_options, next_diff, sash_left};
use crate::editor::{EditReason, OpenEditor, Position, Scroll, TextDocument, TextModel, VerticalReveal, Viewport, expand_tabs, split_query, uri_value};
use crate::workbench::comment_thread_floating::FloatingHost;
use crate::workbench::comment_thread_floating_layout::Span;
use crate::menus::{Entry, MenuId};
use crate::multi_diff_editor::{EMPTY_MODEL, FileDiff, FileListRow, MULTI_DIFF_EDITOR_SCHEME, MultiDiffInput, Opening, Row, Variant, map_to_modified_document, sticky_header_top};
use crate::workbench::hover::{HoverContent, HoverOptions};
use crate::workbench::list_scroll::{ListId, ListScroller};
use crate::workbench::host_requests::uri_parts;
use crate::workbench::scm_tree::{TreeRow, tree_rows};
use crate::workbench::scm_view::{INDENT, TWISTIE};
use crate::file_icons::FolderIcon;
use crate::search_model::compare_paths;

/// multiDiffEditor.ts `MultiDiffEditor.ID`.
const MULTI_DIFF_EDITOR_ID: &str = "multiDiffEditor";
/// diffEditorItemTemplate.ts `binaryFilePlaceholderContentHeight`.
const BINARY_PLACEHOLDER_HEIGHT: f32 = 100.;
/// hideUnchangedRegionsFeature.ts `PlaceholderViewZone` heights: the cards variant's disclosure control
/// (style.css `diff-hidden-lines-disclosure`, its bars `spacing.size80`) and the `noCards` one.
const DISCLOSURE_HEIGHT: f32 = Variant::CARDS.placeholder_height;
const DISCLOSURE_BAR: f32 = 8.;
const NO_CARDS_PLACEHOLDER: f32 = Variant::NO_CARDS.placeholder_height;
/// common/multiDiffEditor.ts `multiDiffEditorFileListHiddenStorageKey` (StorageScope.PROFILE).
const FILE_LIST_HIDDEN_KEY: &str = "multiDiffEditor.fileListHidden";
/// common/multiDiffEditor.ts `multiDiffEditorFileListViewModeStorageKey` (StorageScope.PROFILE): `tree`, else a list.
const FILE_LIST_VIEW_MODE_KEY: &str = "multiDiffEditor.fileListViewMode";
/// common/multiDiffEditor.ts `multiDiffEditorFileListPositionStorageKey` (StorageScope.PROFILE): `left`, else right.
const FILE_LIST_POSITION_KEY: &str = "multiDiffEditor.fileListPosition";
/// multiDiffEditorWithFileListWidget.ts `DEFAULT_FILE_LIST_WIDTH`, `MIN_FILE_LIST_WIDTH`, `MIN_DIFF_EDITOR_WIDTH` and
/// `FILE_LIST_WIDTH_STORAGE_KEY` (StorageScope.PROFILE).
const FILE_LIST_WIDTH: f32 = 260.;
const MIN_FILE_LIST_WIDTH: f32 = 160.;
const MIN_DIFF_EDITOR_WIDTH: f32 = 400.;
const FILE_LIST_WIDTH_KEY: &str = "multiDiffEditor.fileListWidth";
/// editorOptions.ts defaults of the item's DiffEditorWidget, which unlike textEditor.ts and textDiffEditor.ts sets
/// neither `lineNumbersMinChars` nor `lineDecorationsWidth`.
const LINE_NUMBERS_MIN_CHARS: usize = 5;
const LINE_DECORATIONS_WIDTH: f32 = 10.;

/// actions.ts `MenuId.EditorTitle` items of the multi diff editor: command, icon, title, order and `when`.
const TITLE_ACTIONS: [(&str, &str, &str, f64, &str); 4] = [
    ("multiDiffEditor.goToPreviousChange", "arrow-up", "Go to Previous Change", 1., "activeEditor == 'multiDiffEditor'"),
    ("multiDiffEditor.goToNextChange", "arrow-down", "Go to Next Change", 2., "activeEditor == 'multiDiffEditor'"),
    ("multiDiffEditor.collapseAll", "collapse-all", "Collapse All Diffs", 100., "activeEditor == 'multiDiffEditor' && !multiDiffEditorAllCollapsed"),
    ("multiDiffEditor.expandAll", "expand-all", "Expand All Diffs", 100., "activeEditor == 'multiDiffEditor' && multiDiffEditorAllCollapsed"),
];

/// multiDiffEditorInput.ts `raceTimeout(vm.waitForDiffOr1s(), 1000)`.
const OPENING_TIMEOUT: Duration = Duration::from_secs(1);

/// The lines of a multi diff side: the empty model of an added or deleted file's missing side, or its model's.
enum SideLines<'a> {
    Missing,
    Model(std::cell::Ref<'a, TextDocument>),
}

impl std::ops::Deref for SideLines<'_> {
    type Target = [String];

    fn deref(&self) -> &[String] {
        match self {
            SideLines::Missing => &EMPTY_MODEL,
            SideLines::Model(document) => &document.lines,
        }
    }
}
/// scmMultiDiffSourceResolver.ts `ScmMultiDiffSourceResolver.scheme`.
const SCM_MULTI_DIFF_SOURCE: &str = "scm-multi-diff-source";

/// The `.monaco-sash` between the diffs and the file list: hovered after the hover delay, and while dragged the
/// pointer's x and the list's width at the press.
#[derive(Default)]
pub(in crate::workbench) struct MultiDiffSash {
    hovered: bool,
    hover: Option<gpui::Task<()>>,
    drag: Option<(f32, f32)>,
    /// A file's split sash (diffEditorSash.ts): the file whose sash shows its hover border, the pending hover, and
    /// the dragged one's file, the pointer's x and the sash's left at the press.
    split_hovered: Option<usize>,
    split_hover: Option<gpui::Task<()>>,
    split_drag: Option<(usize, f32, f32)>,
}

/// An open layout debug log: the multi diff editor's model id, the log model's path and the state it last wrote.
pub(in crate::workbench) struct MultiDiffLayoutLog {
    multi_diff: u32,
    log: PathBuf,
    previous: Value,
}

impl Workbench {
    pub(in crate::workbench) fn register_multi_diff_editor_commands(&mut self) {
        self.commands.register("_workbench.openMultiDiffEditor", |workbench, args, window, cx| workbench.open_multi_diff_editor(args, window, cx));
        self.commands.register("_workbench.openScmMultiDiffEditor", |workbench, args, window, cx| workbench.open_scm_multi_diff_editor(args, window, cx));
        for (id, collapsed) in [("multiDiffEditor.collapseAll", true), ("multiDiffEditor.expandAll", false)] {
            self.commands.register(id, move |workbench, _, _, cx| {
                if let Some(input) = workbench.active_multi_diff_mut() {
                    input.set_all_collapsed(collapsed);
                    cx.notify();
                }
                Outcome::done()
            });
        }
        for (id, next) in [("multiDiffEditor.goToNextChange", true), ("multiDiffEditor.goToPreviousChange", false)] {
            self.commands.register(id, move |workbench, _, _, cx| {
                if let Some((file, line)) = workbench.active_multi_diff_mut().and_then(|input| input.navigate(next)) {
                    workbench.scroll_multi_diff_to(file, line);
                    cx.notify();
                }
                Outcome::done()
            });
        }
        self.commands.register("multiDiffEditor.goToFile", |workbench, args, window, cx| workbench.go_to_multi_diff_file(args, window, cx));
        // actions.ts `ToggleSyncSplitViewAction` (#350132).
        self.commands.register("multiDiffEditor.toggleSyncSplitView", |workbench, _, _, cx| {
            let synced = workbench.setting("multiDiffEditor.syncSplitView") != json!(false);
            workbench.update_setting("multiDiffEditor.syncSplitView", json!(!synced));
            cx.notify();
            Outcome::done()
        });
        // actions.ts `ToggleFileListAction` (`toggleMultiDiffEditorFileList`) and `FocusFileListAction`, which shows a hidden list.
        for (id, toggle) in [("multiDiffEditor.toggleFileList", true), ("multiDiffEditor.focusFileList", false)] {
            self.commands.register(id, move |workbench, _, window, cx| {
                if workbench.editors.active_multi_diff().is_none() {
                    return Outcome::done();
                }
                let mut storage = workbench.profile_storage.lock().unwrap();
                let hidden = storage.get(FILE_LIST_HIDDEN_KEY) == Some("true");
                match (hidden, toggle) {
                    (true, _) => storage.delete(FILE_LIST_HIDDEN_KEY),
                    (false, true) => storage.set(FILE_LIST_HIDDEN_KEY, "true".into()),
                    (false, false) => {}
                }
                drop(storage);
                if !toggle {
                    window.focus(&workbench.multi_diff_file_list_focus, cx);
                }
                cx.notify();
                Outcome::done()
            });
        }
        // actions.ts `SetFileListViewModeAction` (`setMultiDiffEditorFileListViewMode`): the open editors reorder.
        for (id, tree) in [("multiDiffEditor.viewFileListAsTree", true), ("multiDiffEditor.viewFileListAsList", false)] {
            self.commands.register(id, move |workbench, _, _, cx| {
                if workbench.editors.active_multi_diff().is_none() {
                    return Outcome::done();
                }
                match tree {
                    true => workbench.profile_storage.lock().unwrap().set(FILE_LIST_VIEW_MODE_KEY, "tree".into()),
                    false => workbench.profile_storage.lock().unwrap().delete(FILE_LIST_VIEW_MODE_KEY),
                }
                let orders: Vec<_> = workbench.editors.multi_diffs.iter().map(|(id, input)| (*id, workbench.multi_diff_file_order(&input.files))).collect();
                for (id, order) in orders {
                    workbench.editors.multi_diffs.get_mut(&id).expect("listed above").reorder(&order);
                }
                workbench.update_multi_diff_editor(cx);
                cx.notify();
                Outcome::done()
            });
        }
        // actions.ts `SetFileListPositionAction` (`setMultiDiffEditorFileListPosition`).
        for (id, left) in [("multiDiffEditor.positionFileListLeft", true), ("multiDiffEditor.positionFileListRight", false)] {
            self.commands.register(id, move |workbench, _, _, cx| {
                if workbench.editors.active_multi_diff().is_none() {
                    return Outcome::done();
                }
                let mut storage = workbench.profile_storage.lock().unwrap();
                match left {
                    true => storage.set(FILE_LIST_POSITION_KEY, "left".into()),
                    false => storage.delete(FILE_LIST_POSITION_KEY),
                }
                cx.notify();
                Outcome::done()
            });
        }
        self.commands.register("multiDiffEditor.openLayoutDebug", |workbench, _, _, cx| {
            workbench.open_multi_diff_layout_debug(cx);
            Outcome::done()
        });
    }

    /// `observableMultiDiffEditorFileListVisible`: the user has not hidden the list. Every input of the port offers
    /// it (multiDiffEditorInput.ts `showFileList ?? true`).
    fn multi_diff_file_list_visible(&self) -> bool {
        self.profile_storage.lock().unwrap().get(FILE_LIST_HIDDEN_KEY) != Some("true")
    }

    /// The split view's size of the list: the width the user dragged it to (`_preferredFileListWidth`), squeezed while
    /// the diffs need the room.
    fn multi_diff_file_list_width(&self, input: &MultiDiffInput) -> f32 {
        let preferred = self.profile_storage.lock().unwrap().get(FILE_LIST_WIDTH_KEY).and_then(|width| width.parse().ok()).unwrap_or(FILE_LIST_WIDTH);
        clamp_file_list_width(preferred, input.body_width.get())
    }

    /// `observableMultiDiffEditorFileListPosition`.
    fn multi_diff_file_list_on_left(&self) -> bool {
        self.profile_storage.lock().unwrap().get(FILE_LIST_POSITION_KEY) == Some("left")
    }

    /// actions.ts `OpenMultiDiffEditorLayoutDebugAction`: an `inmemory` jsonl model in the side group whose first line
    /// sets the layout state; multiDiffEditorLayoutDebug.ts then appends a JSON patch line per change of the state.
    fn open_multi_diff_layout_debug(&mut self, cx: &mut Context<Self>) {
        let Some(multi_diff) = self.editors.active_tab().map(|tab| tab.model_id).filter(|id| self.editors.multi_diffs.contains_key(id)) else { return };
        let state = self.multi_diff_layout_state(multi_diff).expect("the active tab is a multi diff editor");
        let id = self.editors.editors.len() + self.editors.models.len() + 1;
        let path = PathBuf::from(format!("/multi-diff-editor-layout-{id}.jsonl"));
        let line = json!({ "timestamp": now_millis(), "set": state });
        let document = TextDocument::from_text("inmemory", &path, &format!("{line}\n"), "utf8".into(), Some("jsonl"), &self.languages, &self.settings.lock().unwrap());
        self.activate_column(&json!(crate::workbench::webview_panels::SIDE_GROUP), Some(("inmemory", &path)));
        self.editors.open(document, false);
        self.multi_diff_layout_logs.push(MultiDiffLayoutLog { multi_diff, log: path, previous: state });
        self.editors_changed(cx);
    }

    /// multiDiffEditorWidgetImpl.ts `layoutDebugState` of the multi diff editor `multi_diff`, while it is open.
    fn multi_diff_layout_state(&self, multi_diff: u32) -> Option<Value> {
        let input = self.editors.multi_diffs.get(&multi_diff)?;
        let side_by_side = self.diff_side_by_side();
        let line_height = self.multi_diff_line_height();
        let mut offset = 0.;
        let mut items = Vec::new();
        for file in &input.files {
            let height = self.multi_diff_file_height(file, side_by_side, line_height);
            let uri = |side: &Option<Side>| side.as_ref().map(|side| crate::editor::uri_string(&side.scheme, &side.path));
            let label = file.label_side().map(|side| split_query(&side.scheme, &side.path).0.to_string_lossy().into_owned());
            items.push(json!({ "label": label, "originalUri": uri(&file.original), "modifiedUri": uri(&file.modified), "collapsed": file.collapsed, "verticalState": { "contentHeight": height, "itemViewportOffset": offset - input.scroll_top } }));
            offset += height;
        }
        Some(json!({ "scrollTop": input.scroll_top, "viewHeight": input.view_height.get(), "contentHeight": offset, "items": items }))
    }

    /// multiDiffEditorLayoutDebug.ts `createMultiDiffEditorLayoutDebugModel`'s autorun: each log whose multi diff editor
    /// and model are open gets `{ timestamp, patch }` when the state changed.
    pub(in crate::workbench) fn append_multi_diff_layout_logs(&mut self) {
        for mut log in std::mem::take(&mut self.multi_diff_layout_logs) {
            let Some(state) = self.multi_diff_layout_state(log.multi_diff) else { continue };
            let Some(model) = self.editors.model_mut("inmemory", &log.log) else { continue };
            let patch = json_patch(&log.previous, &state, "");
            if !patch.is_empty() {
                let end = Position::new(model.document().lines.len() - 1, model.document().lines.last().map_or(0, |line| line.chars().count()));
                let line = json!({ "timestamp": now_millis(), "patch": patch });
                drop(model.execute_edits(vec![(end, end, format!("{line}\n"), false)], None, EditReason::ApplyEdits));
                log.previous = state;
            }
            self.multi_diff_layout_logs.push(log);
        }
    }

    /// editorCommands.ts `_workbench.openMultiDiffEditor`: `{ multiDiffSourceUri?, title, resources?, reveal? }`.
    fn open_multi_diff_editor(&mut self, args: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let options = args.first().cloned().unwrap_or(Value::Null);
        if options["resources"].is_null() && options["multiDiffSourceUri"]["scheme"] == "scm-history-item" {
            return self.open_scm_history_item_multi_diff(options, window, cx);
        }
        let resources: Vec<(Value, Value, Value)> = options["resources"].as_array().into_iter().flatten().map(|resource| (resource["originalUri"].clone(), resource["modifiedUri"].clone(), Value::Null)).collect();
        let reveal = reveal_of(&options);
        let input = match self.multi_diff_input(&options["multiDiffSourceUri"], &options["title"], resources) {
            Ok(input) => input,
            Err(error) => return Outcome::Ready(Err(error)),
        };
        self.open_multi_diff_resources(input, reveal, window, cx)
    }

    /// scmMultiDiffSourceResolver.ts `OpenScmGroupAction`: `{ title, repositoryUri, resourceGroupId }`, the group's
    /// resources sorted by path, with the `scmResourceGroup` and `scmProvider` context keys.
    fn open_scm_multi_diff_editor(&mut self, args: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let options = args.first().cloned().unwrap_or(Value::Null);
        let repository = match uri_parts(&options["repositoryUri"]) {
            Ok((_, path)) => path,
            Err(error) => return Outcome::Ready(Err(error)),
        };
        let group_id = options["resourceGroupId"].as_str().unwrap_or_default();
        let Some((resources, context_keys)) = self.scm_group_resources(&repository, group_id) else { return Outcome::done() };
        let source = json!({ "scheme": SCM_MULTI_DIFF_SOURCE, "path": format!("{}?{group_id}", repository.display()) });
        let mut input = match self.multi_diff_input(&source, &options["title"], resources) {
            Ok(input) => input,
            Err(error) => return Outcome::Ready(Err(error)),
        };
        input.context_keys = context_keys;
        self.open_multi_diff_resources(input, (Value::Null, None), window, cx)
    }

    /// `ScmResolvedMultiDiffSource.resources`: the group's resources sorted by path, and its context keys.
    fn scm_group_resources(&self, repository: &Path, group_id: &str) -> Option<(Vec<(Value, Value, Value)>, Vec<(String, Value)>)> {
        let provider = self.scm.model.providers.iter().find(|provider| uri_parts(&provider.root_uri).is_ok_and(|(_, root)| root == repository))?;
        let group = provider.groups.iter().find(|group| group.id == group_id)?;
        let mut resources: Vec<&crate::scm::Resource> = group.resources.iter().collect();
        resources.sort_by_key(|resource| uri_parts(&resource.uri).map(|(_, path)| path).unwrap_or_default());
        let resources = resources
            .into_iter()
            .map(|resource| (resource.multi_diff_original.clone().unwrap_or(Value::Null), resource.multi_diff_modified.clone().unwrap_or(Value::Null), resource.uri.clone()))
            .collect();
        Some((resources, vec![("scmResourceGroup".to_string(), json!(group.id)), ("scmProvider".to_string(), json!(provider.id))]))
    }

    /// `ScmResolvedMultiDiffSource` observes its group's `onDidChangeResources`: every open editor of an SCM group
    /// takes the group's new files once their models load (multiDiffEditorInput.ts keeps the documents of before
    /// while the new ones resolve).
    pub(in crate::workbench) fn scm_group_resources_changed(&mut self, cx: &mut Context<Self>) {
        let mut updates = Vec::new();
        for (id, input) in &self.editors.multi_diffs {
            let Some(source) = input.source.as_ref().filter(|source| source.scheme == SCM_MULTI_DIFF_SOURCE) else { continue };
            let source_path = source.path.to_string_lossy();
            let Some((repository, group_id)) = source_path.rsplit_once('?') else { continue };
            let Some((resources, _)) = self.scm_group_resources(Path::new(repository), group_id) else { continue };
            let Ok(new) = self.multi_diff_input(&Value::Null, &Value::Null, resources) else { continue };
            let same = new.files.len() == input.files.len() && new.files.iter().zip(&input.files).all(|(new, old)| new.original == old.original && new.modified == old.modified);
            if !same {
                updates.push((*id, new.files));
            }
        }
        for (id, files) in updates {
            let loaded = self.load_multi_diff_models(&files);
            cx.spawn(async move |workbench, cx| {
                let resolved = loaded.await;
                drop(workbench.update(cx, |workbench, cx| {
                    workbench.open_multi_diff_models(resolved, cx);
                    let Some(input) = workbench.editors.multi_diffs.get_mut(&id) else { return };
                    input.set_files(files);
                    workbench.update_multi_diff_editor(cx);
                    cx.notify();
                }));
            })
            .detach();
        }
    }

    /// scmMultiDiffSourceResolver.ts `ScmHistoryItemResolver`: a `scm-history-item` source's query names the repository
    /// (`scm<handle>`), the history item and its parent; the item's changes are the files, each opening its modified URI.
    fn open_scm_history_item_multi_diff(&mut self, options: Value, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let query: Value = options["multiDiffSourceUri"]["query"].as_str().and_then(|query| serde_json::from_str(query).ok()).unwrap_or(Value::Null);
        let handle = query["repositoryId"].as_str().and_then(|id| id.strip_prefix("scm")).and_then(|handle| handle.parse::<u64>().ok());
        let (Some(handle), Some(item)) = (handle, query["historyItemId"].as_str()) else { return Outcome::Ready(Err(exthost::main_thread::serialized_error("Invalid scm-history-item source"))) };
        let call = self.host.call_cancellable("ExtHostSCM", "$provideHistoryItemChanges", vec![json!(handle), json!(item), query["historyItemParentId"].clone()]);
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let changes = call.await.ok().and_then(Result::ok).unwrap_or(Value::Null);
            let changes: Vec<Value> = changes.as_array().cloned().unwrap_or_default();
            let resources = changes.iter().map(|change| (change["originalUri"].clone(), change["modifiedUri"].clone(), change["modifiedUri"].clone())).collect();
            let display_id = query["historyItemDisplayId"].as_str().or(query["historyItemId"].as_str()).unwrap_or_default().to_string();
            let reveal = reveal_of(&options);
            let result = workbench.update_in(cx, |workbench, window, cx| {
                let mut input = workbench.multi_diff_input(&options["multiDiffSourceUri"], &options["title"], resources)?;
                for (file, change) in input.files.iter_mut().zip(&changes) {
                    let name = change["modifiedUri"]["path"].as_str().and_then(|path| Path::new(path).file_name());
                    file.go_to_file_title = name.map(|name| format!("{} ({display_id})", name.to_string_lossy()));
                }
                drop(workbench.open_multi_diff_resources(input, reveal, window, cx));
                Ok(Value::Null)
            });
            drop(sender.send(result.unwrap_or_else(|_| Err(exthost::main_thread::serialized_error("Canceled")))));
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// The input of a source URI, a title and (original, modified, go to file) URIs, each possibly null.
    fn multi_diff_input(&self, source: &Value, title: &Value, resources: Vec<(Value, Value, Value)>) -> Result<MultiDiffInput, Value> {
        let mut files = Vec::new();
        for (original, modified, go_to_file) in resources {
            files.push(FileDiff::new(side_of(&original)?, side_of(&modified)?, (!go_to_file.is_null()).then_some(go_to_file)));
        }
        let mut input = MultiDiffInput::new(side_of(source)?, title.as_str().map(str::to_string), files);
        let order = self.multi_diff_file_order(&input.files);
        input.reorder(&order);
        Ok(input)
    }

    /// Opens every side's model, a missing one from its content or file system provider, then shows the editor.
    /// `reveal` is a modified URI and the range to reveal in its file.
    fn open_multi_diff_resources(&mut self, input: MultiDiffInput, reveal: (Value, Option<diff::Range>), window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let reveal = side_of(&reveal.0).ok().flatten().map(|side| (side, reveal.1));
        let loaded = self.load_multi_diff_models(&input.files);
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn_in(window, async move |workbench, cx| {
            let resolved = loaded.await;
            let result = workbench.update_in(cx, |workbench, window, cx| {
                workbench.open_multi_diff_models(resolved, cx);
                workbench.show_multi_diff_editor(input, reveal, cx);
                // multiDiffEditorWidget.ts: an open without `preserveFocus` focuses the first change.
                window.focus(&workbench.editor_focus, cx);
                Ok(Value::Null)
            });
            drop(sender.send(result.unwrap_or_else(|_| Err(exthost::main_thread::serialized_error("Canceled")))));
        })
        .detach();
        Outcome::Pending(receiver)
    }

    /// The contents of the files' sides that have no model: a content provider's text, `Null` for a file read from disk.
    fn load_multi_diff_models(&self, files: &[FileDiff]) -> impl std::future::Future<Output = Vec<(Value, Option<Value>)>> + use<> {
        let missing: Vec<&Side> = files.iter().flat_map(|file| [&file.original, &file.modified]).flatten().filter(|side| self.editors.model(&side.scheme, &side.path).is_none()).collect();
        let contents: Vec<_> = missing
            .into_iter()
            .map(|side| {
                let uri = uri_value(&side.scheme, &side.path);
                let content = (side.scheme != "file").then(|| self.host.call("workbench", "resolveTextContent", vec![uri.clone()]));
                (uri, content)
            })
            .collect();
        async move {
            let mut resolved = Vec::new();
            for (uri, content) in contents {
                let content = match content {
                    Some(content) => content.await.ok().and_then(Result::ok),
                    None => Some(Value::Null),
                };
                resolved.push((uri, content));
            }
            resolved
        }
    }

    fn open_multi_diff_models(&mut self, resolved: Vec<(Value, Option<Value>)>, cx: &mut Context<Self>) {
        for (uri, content) in resolved {
            // A model that does not load leaves its file with the binary file placeholder.
            if let Some(content) = content {
                self.try_open_document(&uri, &Value::Null, &content, false, cx).ok();
            }
        }
    }

    /// `openEditor` of a `MultiDiffEditorInput`: an open one of the same source is activated with the new files,
    /// else a new one opens as a preview; `reveal` makes the file of that modified side active and reveals the range
    /// if any (multiDiffEditor.ts `_applyOptions`: the default side, highlighted).
    fn show_multi_diff_editor(&mut self, input: MultiDiffInput, reveal: Option<(Side, Option<diff::Range>)>, cx: &mut Context<Self>) {
        let existing = input.source.as_ref().and_then(|source| self.editors.editors.iter().position(|editor| self.editors.multi_diffs.get(&editor.model_id).is_some_and(|open| open.source.as_ref() == Some(source))));
        match existing {
            Some(index) => {
                self.editors.activate(index);
                let id = self.editors.editors[index].model_id;
                let open = self.editors.multi_diffs.get_mut(&id).expect("found above");
                open.label = input.label;
                open.context_keys = input.context_keys;
                open.set_files(input.files);
            }
            None => {
                let id = self.editors.multi_diffs.len() + self.editors.editors.len() + 1;
                let entry = TextDocument::from_text(MULTI_DIFF_EDITOR_SCHEME, Path::new(&format!("/{id}")), "", "utf8".into(), Some("plaintext"), &self.languages, &self.settings.lock().unwrap());
                self.leave_locked_group(MULTI_DIFF_EDITOR_SCHEME, &entry.path);
                self.editors.open_multi_diff(entry, input, true);
            }
        }
        self.marked_text = None;
        let id = self.editors.active_tab().expect("shown above").model_id;
        let timeout = cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(OPENING_TIMEOUT).await;
            let _ = workbench.update(cx, |workbench, cx| {
                let Some(group) = workbench.editors.group_of_tab(id) else { return };
                workbench.with_group(group, |workbench| workbench.reveal_opened_multi_diff(id, true, cx));
            });
        });
        let input = self.active_multi_diff_mut().expect("shown above");
        input.opening = Some(Opening { reveal, cursor: input.cursor, scroll_top: input.scroll_top, waiting: true, _timeout: timeout });
        self.update_multi_diff_editor(cx);
        self.reveal_opened_multi_diff(id, false, cx);
        self.editors_changed(cx);
    }

    /// Shows an opened multi diff editor once every file has a diff or it `timed_out`. Its reveal waits for the files
    /// above, which have no height before their diffs, and a range for an up to date diff of its own file
    /// (`_revealRangeOnceDiffIsComputed`). A scroll or another active editor or file meanwhile ends it.
    pub(super) fn reveal_opened_multi_diff(&mut self, id: u32, timed_out: bool, cx: &mut Context<Self>) {
        let active = self.editors.active_tab().is_some_and(|tab| tab.model_id == id);
        let Some(input) = self.editors.multi_diffs.get_mut(&id) else { return };
        let Some(opening) = &mut input.opening else { return };
        let computing = |file: &FileDiff| file.diff.is_none() && file.pending_diff.is_some();
        opening.waiting &= !timed_out && input.files.iter().any(computing);
        let position = |side: &Side| input.files.iter().position(|file| file.modified.as_ref() == Some(side));
        let revealed = opening.reveal.as_ref().and_then(|(side, range)| Some((position(side)?, *range)));
        // Without a reveal the first change is shown, and a file without a range needs no diff.
        let needed = revealed.map_or(Some(0), |(file, range)| range.map(|_| file));
        let above = revealed.map_or(0, |(file, _)| file);
        cx.notify();
        if opening.waiting || input.files[..above].iter().any(computing) || needed.and_then(|file| input.files.get(file)).is_some_and(|file| file.pending_diff.is_some()) {
            return;
        }
        let moved = (input.cursor, input.scroll_top) != (opening.cursor, opening.scroll_top);
        input.opening = None;
        if !active || moved {
            return;
        }
        if let Some((file, Some(range))) = revealed {
            self.reveal_multi_diff_range(file, range, None, true, cx);
        } else if let Some((file, None)) = revealed {
            input.reveal(file, None);
            self.scroll_multi_diff_to(file, None);
        } else if input.cursor.is_none()
            // multiDiffEditorWidgetImpl.ts "Initialize first change": without an active file, the first change.
            && let Some((file, _)) = input.navigate(true)
        {
            // `_goToFile` reveals the file without a range: the list scrolls to the file's top.
            self.scroll_multi_diff_to(file, None);
        }
    }

    /// Starts new diffs of the active multi diff editor's files whose models changed, with
    /// `diffEditor.hideUnchangedRegions` counts; a file with a side whose model is not open is unloadable. Then each
    /// file's side editors (attached once their model is open) get the zones and hidden lines of its rows, and the
    /// scroll of the part of the file the list shows (diffEditorItemTemplate.ts `render`).
    pub(in crate::workbench) fn update_multi_diff_editor(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editors.active_tab().map(|tab| tab.model_id).filter(|id| self.editors.multi_diffs.contains_key(id)) else { return };
        let mut input = self.editors.multi_diffs.remove(&id).expect("checked above");
        input.set_split_synced(self.setting("multiDiffEditor.syncSplitView") != json!(false));
        let options = diff_options(|key| self.setting(key));
        let count = |key: &str| self.setting(key).as_u64().unwrap_or(3) as usize;
        let counts = (count("diffEditor.hideUnchangedRegions.minimumLineCount"), count("diffEditor.hideUnchangedRegions.contextLineCount"));
        for (index, file) in input.files.iter_mut().enumerate() {
            let model = |side: &Option<Side>| side.as_ref().map(|side| self.editors.model(&side.scheme, &side.path));
            let (original, modified) = (model(&file.original), model(&file.modified));
            file.unloadable = matches!(original, Some(None)) || matches!(modified, Some(None));
            if !file.unloadable {
                let (original, modified) = (original.flatten().map(|model| model.text_model()), modified.flatten().map(|model| model.text_model()));
                let version = |model: &Option<std::cell::Ref<TextModel>>| model.as_ref().map_or(0, |model| model.version_id);
                let versions = (version(&original), version(&modified));
                if let Some(delay) = next_diff(file.diff.as_ref(), &mut file.pending_diff, versions, options, cx.background_executor().now()) {
                    let owner = DiffOwner { id, key: Rc::default(), original: file.original.clone(), modified: file.modified.clone() };
                    file.pending_diff = Some(Self::start_diff(owner, versions, options, delay, cx));
                }
                file.update(original.as_deref(), modified.as_deref(), counts);
            }
            if file.original_editor.is_none()
                && let Some(side) = &file.original
            {
                file.original_editor = self.editors.side_editor(side);
            }
            if file.modified_editor.is_none()
                && let Some(side) = &file.modified
            {
                file.modified_editor = self.editors.side_editor(side);
                // A reveal before the model opened (`MultiDiffInput::reveal`) places the caret once the editor attaches.
                if let (Some(editor), Some((_, line))) = (file.modified_editor.as_mut(), input.cursor.filter(|cursor| cursor.0 == index)) {
                    editor.set_selections(vec![crate::editor::Selection::caret(crate::editor::Position::new(line - 1, 0))]);
                }
            }
        }
        let side_by_side = self.diff_side_by_side();
        let line_height = self.multi_diff_line_height();
        let variant = self.multi_diff_variant();
        let mut content_spans = Vec::new();
        let mut file_top = 0.;
        let focused = input.focused_editor().map(|editor| editor.model_id);
        for file in &mut input.files {
            // The focused side's find space is the group viewport's, each other side's its own area's.
            let find_space = |editor: Option<&OpenEditor>| match editor {
                Some(editor) if Some(editor.model_id) == focused => self.editors.viewport.top_whitespace,
                Some(editor) => self.code_editor_viewport(editor.model_id).top_whitespace,
                None => 0.,
            };
            file.find_space = (find_space(file.editor(ZoneSide::Original)), find_space(file.editor(ZoneSide::Modified)));
            file.clear_layout();
            let rows = self.multi_diff_rows(file, side_by_side);
            if side_by_side {
                file.place_layout(ZoneSide::Original, &rows, line_height, variant.placeholder_height);
            }
            file.place_layout(ZoneSide::Modified, &rows, line_height, variant.placeholder_height);
            let file_height = self.multi_diff_file_height(file, side_by_side, line_height);
            content_spans.push((file_top + variant.editor_top, file_height - variant.header_height - variant.content_bottom_padding));
            file_top += file_height;
        }
        // multiDiffEditorWidgetImpl.ts: a scroll of the focused editor (a reveal of its cursor) scrolls the list.
        if let Some((index, _)) = input.cursor
            && let Some(editor) = input.focused_editor()
        {
            let moved = editor.scroll.top - input.files[index].synced_scroll;
            if moved != 0. {
                input.scroll_top = (input.scroll_top + moved).clamp(0., (file_top - input.view_height.get()).max(0.));
            }
        }
        let view_height = input.view_height.get();
        for (file, (content_top, content_height)) in input.files.iter_mut().zip(content_spans) {
            // diffEditorItemTemplate.ts `render`: the editor is at most the view tall and scrolls the rest.
            let scroll = (input.scroll_top - content_top).clamp(0., (content_height - view_height).max(0.));
            for editor in [file.original_editor.as_mut(), file.modified_editor.as_mut()].into_iter().flatten() {
                editor.scroll.top = scroll;
            }
            file.synced_scroll = scroll;
        }
        if let Some((index, line)) = input.cursor.as_mut()
            && let Some(editor) = input.files[*index].modified_editor.as_ref()
        {
            *line = editor.selection().head.line + 1;
        }
        // editorGroupView.ts pins a preview editor once it is dirty.
        if self.multi_diff_dirty(&input)
            && let Some(tab) = self.editors.editors.iter_mut().find(|tab| tab.model_id == id)
        {
            tab.preview = false;
        }
        self.editors.multi_diffs.insert(id, input);
    }

    /// `MultiDiffEditorInput.isDirty`: a side model of a file is dirty, and not about to be auto saved.
    pub(in crate::workbench) fn multi_diff_dirty(&self, input: &MultiDiffInput) -> bool {
        let sides = input.files.iter().flat_map(|file| [&file.original, &file.modified]).flatten();
        sides.filter_map(|side| self.editors.model(&side.scheme, &side.path)).any(|model| model.is_dirty() && !self.editor_is_saving(model))
    }

    /// The context keys of an active multi diff editor: `activeEditor` and `multiDiffEditorAllCollapsed`.
    pub(in crate::workbench) fn insert_multi_diff_editor_context(&self, context: &mut crate::contextkey::KeyContext, window: &Window) {
        let Some(input) = self.editors.active_multi_diff() else { return };
        context.insert("activeEditor".into(), json!(MULTI_DIFF_EDITOR_ID));
        context.insert("multiDiffEditorAllCollapsed".into(), json!(input.all_collapsed()));
        context.insert("multiDiffEditorFileListAvailable".into(), json!(true));
        context.insert("multiDiffEditorFileListEnabled".into(), json!(self.multi_diff_file_list_visible()));
        context.insert("multiDiffEditorFileListViewMode".into(), json!(if self.multi_diff_tree_mode() { "tree" } else { "list" }));
        context.insert("multiDiffEditorFileListPosition".into(), json!(if self.multi_diff_file_list_on_left() { "left" } else { "right" }));
        if self.multi_diff_file_list_focus.is_focused(window) {
            context.insert("listFocus".into(), json!(true));
            context.insert("multiDiffEditorFileListFocus".into(), json!(true));
            let focused = self.editors.active_multi_diff().map(|input| (input, self.multi_diff_file_list_focused_row(input)));
            if let Some((input, (rows, Some(index)))) = focused {
                let collapsed = match &rows[index] {
                    TreeRow::Folder { path, .. } => Some(input.collapsed_folders.contains(path)),
                    TreeRow::Resource { .. } => None,
                };
                context.insert("treeElementCanCollapse".into(), json!(collapsed == Some(false)));
                context.insert("treeElementCanExpand".into(), json!(collapsed == Some(true)));
                context.insert("treeElementHasChild".into(), json!(rows.get(index + 1).is_some_and(|child| row_depth(child) > row_depth(&rows[index]))));
                context.insert("treeElementHasParent".into(), json!(row_depth(&rows[index]) > 0));
            }
        }
    }

    /// The file list's list keys while it has the focus, over its rows. `list.select` opens the focused file
    /// (multiDiffEditorFileList.ts `_open` without `preserveFocus`): expanded, revealed and focused; on a folder it
    /// toggles it (listCommands.ts `selectElement`), as `list.expand` and `list.collapse` open and close it or move
    /// to its first child and its parent.
    pub(in crate::workbench) fn multi_diff_file_list_command(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.multi_diff_file_list_focus.is_focused(window) {
            return false;
        }
        let Some(input) = self.editors.active_multi_diff() else { return false };
        let (rows, focus) = self.multi_diff_file_list_focused_row(input);
        let keys: Vec<FileListRow> = rows.iter().map(row_key).collect();
        let last = keys.len().saturating_sub(1);
        let depth = |index: usize| row_depth(&rows[index]);
        let target = match id {
            "list.focusDown" | "list.focusAnyDown" => focus.map_or(0, |row| (row + 1).min(last)),
            "list.focusUp" | "list.focusAnyUp" => focus.map_or(0, |row| row.saturating_sub(1)),
            "list.focusFirst" | "list.focusAnyFirst" => 0,
            "list.focusLast" | "list.focusAnyLast" => last,
            "list.expand" | "list.collapse" | "list.select" => {
                let Some(row) = focus else { return true };
                let input = self.active_multi_diff_mut().expect("found above");
                let expand = id == "list.expand";
                match &keys[row] {
                    FileListRow::Folder(path) if id == "list.select" => {
                        if !input.collapsed_folders.remove(path) {
                            input.collapsed_folders.insert(path.clone());
                        }
                    }
                    FileListRow::Folder(path) if input.collapsed_folders.contains(path) == expand => {
                        match expand {
                            true => input.collapsed_folders.remove(path),
                            false => input.collapsed_folders.insert(path.clone()),
                        };
                    }
                    FileListRow::Folder(_) if expand => {
                        if rows.get(row + 1).is_some_and(|_| depth(row + 1) > depth(row)) {
                            input.file_list_focus = Some(keys[row + 1].clone());
                        }
                    }
                    &FileListRow::File(file) if id == "list.select" => {
                        input.reveal(file, None);
                        self.scroll_multi_diff_to(file, None);
                        window.focus(&self.editor_focus, cx);
                    }
                    _ if !expand => {
                        if let Some(parent) = (0..row).rev().find(|&parent| depth(parent) < depth(row)) {
                            input.file_list_focus = Some(keys[parent].clone());
                        }
                    }
                    _ => {}
                }
                cx.notify();
                return true;
            }
            _ => return false,
        };
        let Some(target) = keys.get(target).cloned() else { return true };
        self.active_multi_diff_mut().expect("found above").file_list_focus = Some(target);
        cx.notify();
        true
    }

    pub(in crate::workbench) fn active_multi_diff_mut(&mut self) -> Option<&mut MultiDiffInput> {
        let id = self.editors.active_tab()?.model_id;
        self.editors.multi_diffs.get_mut(&id)
    }

    /// Scrolls the active multi diff editor to file `index`: its top, or `line` (1-based, modified) in the middle.
    fn scroll_multi_diff_to(&mut self, index: usize, line: Option<usize>) {
        let side_by_side = self.diff_side_by_side();
        let line_height = self.multi_diff_line_height();
        let input = self.editors.active_multi_diff().expect("called on the active multi diff editor");
        let heights: Vec<f32> = input.files.iter().map(|file| self.multi_diff_file_height(file, side_by_side, line_height)).collect();
        let file_top: f32 = heights[..index].iter().sum();
        let total: f32 = heights.iter().sum();
        let view_height = input.view_height.get();
        let target = match line {
            None => file_top,
            Some(line) => {
                let rows = self.multi_diff_rows(&input.files[index], side_by_side);
                let row = rows.iter().position(|row| matches!(row, Row::Line { modified: Some(modified), .. } if *modified + 1 == line)).unwrap_or(0);
                let variant = self.multi_diff_variant();
                let row_top = file_top + variant.editor_top + rows_height(&rows[..row], line_height, variant.placeholder_height);
                row_top - (view_height - line_height) / 2.
            }
        };
        let max = (total - view_height).max(0.);
        self.active_multi_diff_mut().expect("found above").scroll_top = target.clamp(0., max);
    }

    /// multiDiffEditorWidgetImpl.ts `reveal` of a 1-based range (#350136, #350424): the file expands and turns active,
    /// and the list, not the file's editor, scrolls the row of the range's start to the middle, never above the file.
    /// `side` defaults to the original document unless the file was added. Inline, an original range shows where the
    /// modified document has it, or on its deleted row, which neither scrolls sideways nor highlights. The side's
    /// editor scrolls the range into view sideways, and `highlight` shows it for 350ms.
    pub(in crate::workbench) fn reveal_multi_diff_range(&mut self, index: usize, range: diff::Range, side: Option<ZoneSide>, highlight: bool, cx: &mut Context<Self>) {
        let side_by_side = self.diff_side_by_side();
        let line_height = self.multi_diff_line_height();
        let variant = self.multi_diff_variant();
        let input = self.active_multi_diff_mut().expect("called on the active multi diff editor");
        input.files[index].collapsed = false;
        let caret_line = input.files[index].modified_editor.as_ref().map_or(1, |editor| editor.selection().head.line + 1);
        input.cursor = Some((index, caret_line));
        input.original_focused = false;
        input.file_list_focus = None;
        let input = self.editors.active_multi_diff().expect("found above");
        let file = &input.files[index];
        let (mut range, mut side, mut deleted) = (range, side.unwrap_or(if file.original.is_some() { ZoneSide::Original } else { ZoneSide::Modified }), false);
        if side == ZoneSide::Original && !side_by_side {
            let changes = file.diff.as_ref().map_or(&[][..], |diff| &diff.diff.changes);
            match map_to_modified_document(range, changes) {
                Some(modified) => (range, side) = (modified, ZoneSide::Modified),
                None => deleted = true,
            }
        }
        let rows = self.multi_diff_rows(file, side_by_side);
        let shows_start = |row: &Row| match *row {
            Row::Line { original, modified } => (if side == ZoneSide::Original { original } else { modified }) == Some(range.start.line - 1),
            Row::Hidden { region, .. } => {
                let region = &file.unchanged[region];
                (if side == ZoneSide::Original { region.hidden_original() } else { region.hidden_modified() }).contains(range.start.line)
            }
            _ => false,
        };
        let row = rows.iter().position(shows_start).unwrap_or(0);
        let heights: Vec<f32> = input.files.iter().map(|file| self.multi_diff_file_height(file, side_by_side, line_height)).collect();
        let file_top: f32 = heights[..index].iter().sum();
        let max = (heights.iter().sum::<f32>() - input.view_height.get()).max(0.);
        let row_top = file_top + variant.editor_top + rows_height(&rows[..row], line_height, variant.placeholder_height);
        let scroll_top = file_top.max(row_top - input.view_height.get() / 2.).clamp(0., max);
        let focused = input.focused_editor().map(|editor| editor.model_id);
        let viewport = file.editor(side).map(|editor| if Some(editor.model_id) == focused { self.editors.viewport } else { self.code_editor_viewport(editor.model_id) });
        let input = self.active_multi_diff_mut().expect("found above");
        input.scroll_top = scroll_top;
        let (Some(editor), Some(viewport)) = (input.files[index].editor_mut(side), viewport) else { return };
        if deleted {
            return;
        }
        let document = editor.document();
        let position = |at: diff::Position| {
            let line = (at.line - 1).min(document.lines.len() - 1);
            Position::new(line, (at.column - 1).min(document.lines[line].chars().count()))
        };
        let (start, end) = (position(range.start), position(range.end));
        drop(document);
        // diffEditorItemTemplate.ts `revealRangeHorizontally` renders the range first: the content is as wide as its line.
        let width = editor.line_layout(start.line).width() * viewport.char_width;
        editor.saw_line_width(width);
        // The list owns the editor's vertical scroll position.
        let top = editor.scroll.top;
        editor.reveal_range(start, end, VerticalReveal::Simple, viewport);
        editor.scroll.top = top;
        let model_id = editor.model_id;
        if highlight {
            self.highlight_symbol_range(model_id, start, end, cx);
        }
    }

    /// compressedVirtualizedScrollView.ts `_scrollableElement` of the multi diff editor of model `model`: the files'
    /// heights are its scroll height.
    pub(in crate::workbench) fn multi_diff_list_scroller(&self, model: u32) -> ListScroller {
        let input = &self.editors.multi_diffs[&model];
        let side_by_side = self.diff_side_by_side();
        let line_height = self.multi_diff_line_height();
        let height: f32 = input.files.iter().map(|file| self.multi_diff_file_height(file, side_by_side, line_height)).sum();
        let bounds = input.view_bounds.get();
        ListScroller::Placed { bounds, top: input.scroll_top, max: height - f32::from(bounds.size.height) }
    }

    /// actions.ts `GoToFileAction`: opens the file's `goToFileUri`, else the resource the header passed.
    fn go_to_multi_diff_file(&mut self, args: Vec<Value>, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(uri) = args.into_iter().next() else { return Outcome::done() };
        let Some(input) = self.editors.active_multi_diff() else { return Outcome::done() };
        let side = uri_parts(&uri).ok().map(|(scheme, path)| Side { scheme: scheme.to_string(), path });
        let file = input.files.iter().find(|file| side.is_some() && (file.modified == side || file.original == side));
        let title = file.and_then(|file| file.go_to_file_title.clone());
        let target = file.and_then(|file| file.go_to_file.clone()).unwrap_or(uri);
        let outcome = self.execute_command("vscode.open", vec![target.clone()], window, cx);
        // textEditorService.ts sets the label as the file input's preferred name, which fileEditorInput.ts
        // `allowLabelOverride` refuses for the schemes the workbench owns.
        let Ok((scheme, path)) = uri_parts(&target) else { return outcome };
        let Some(title) = title.filter(|_| !matches!(scheme, "file" | "vscode-userdata" | "vscode-remote")) else { return outcome };
        let side = Side { scheme: scheme.to_string(), path };
        let receiver = match outcome {
            Outcome::Ready(result) => {
                self.set_preferred_name(&side, title);
                return Outcome::Ready(result);
            }
            Outcome::Pending(receiver) => receiver,
        };
        let (sender, opened) = futures::channel::oneshot::channel();
        cx.spawn(async move |workbench, cx| {
            let result = receiver.await.unwrap_or_else(|_| Err(exthost::main_thread::serialized_error("Canceled")));
            drop(workbench.update(cx, |workbench, cx| {
                workbench.set_preferred_name(&side, title);
                cx.notify();
            }));
            drop(sender.send(result));
        })
        .detach();
        Outcome::Pending(opened)
    }

    fn set_preferred_name(&mut self, side: &Side, name: String) {
        if let Some(editor) = self.editors.model_mut(&side.scheme, &side.path) {
            editor.text_model_mut().preferred_name = Some(name);
        }
    }

    /// Whether an inline file shows the original line numbers: `diffEditor.hideOriginalLineNumbers` null (the default)
    /// takes the `noCards` variant's `hideOriginalLineNumbers: true` (multiDiffEditorInput.ts, diffEditorItemTemplate.ts).
    fn multi_diff_original_numbers(&self) -> bool {
        self.setting("diffEditor.hideOriginalLineNumbers") == json!(false)
    }

    fn multi_diff_line_height(&self) -> f32 {
        self.global_editor_font_info().line_height
    }

    pub(in crate::workbench) fn multi_diff_variant(&self) -> Variant {
        Variant::of(&self.setting("multiDiffEditor.experimental.variant"))
    }

    /// diffEditorItemTemplate.ts `render`: the width of a file's diff editor, the list's less the variant's insets.
    fn multi_diff_width(&self) -> f32 {
        self.editors.diff_part_width.get() - 2. * self.multi_diff_variant().inset
    }

    /// A side's lines: an empty model without a resource, none while its model is not open.
    fn multi_diff_lines(&self, side: &Option<Side>) -> Option<SideLines<'_>> {
        match side {
            None => Some(SideLines::Missing),
            Some(side) => self.editors.model(&side.scheme, &side.path).map(|model| SideLines::Model(model.document())),
        }
    }

    fn multi_diff_rows(&self, file: &FileDiff, side_by_side: bool) -> Vec<Row> {
        if file.collapsed {
            return Vec::new();
        }
        let (Some(original), Some(modified)) = (self.multi_diff_lines(&file.original), self.multi_diff_lines(&file.modified)) else { return Vec::new() };
        // commentsController.ts `isEditorInlineOriginal`: the inline original has no comments, so no zones.
        let original_zones = if side_by_side { file.own_zones(ZoneSide::Original) } else { Vec::new() };
        file.rows(&original, modified.len(), side_by_side, self.multi_diff_variant().cards, &original_zones, &file.own_zones(ZoneSide::Modified))
    }

    /// diffEditorWidget.ts layout of a file's side editors: side by side the original left of the gutter and the
    /// modified after its 1px border; inline the modified after the gutter and the original line numbers, if shown.
    /// Each is (side, left in the diff editor, width).
    fn multi_diff_columns(&self, file: &FileDiff, side_by_side: bool, metrics: EditorMetrics) -> Vec<(ZoneSide, f32, f32)> {
        let (original_width, gutter_width) = self.multi_diff_split(file, side_by_side);
        let part_width = self.multi_diff_width();
        let modified_left = original_width + gutter_width;
        if side_by_side {
            return vec![(ZoneSide::Original, 0., original_width), (ZoneSide::Modified, modified_left + 1., part_width - modified_left - 1.)];
        }
        let left = modified_left + if self.multi_diff_original_numbers() { metrics.line_numbers_width } else { 0. };
        vec![(ZoneSide::Modified, left, part_width - left)]
    }

    /// A file side editor's metrics: its file's, with the side's comment lane (`diff_side_decorations_width`).
    pub(in crate::workbench) fn multi_diff_editor_metrics(&self, editor: &OpenEditor, window: &Window) -> EditorMetrics {
        let input = self.editors.active_multi_diff().expect("a multi diff side is drawn in the active multi diff");
        let (file, _) = input.side_of(editor.model_id).expect("checked by the caller");
        let metrics = self.multi_diff_metrics(&input.files[file], window);
        EditorMetrics { decorations_width: self.diff_side_decorations_width(editor, LINE_DECORATIONS_WIDTH), ..metrics }
    }

    /// A file's header and, expanded, its diff's content height or the binary file placeholder's and the padding below.
    fn multi_diff_file_height(&self, file: &FileDiff, side_by_side: bool, line_height: f32) -> f32 {
        let variant = self.multi_diff_variant();
        if file.collapsed {
            return variant.header_height;
        }
        let content = match file.unloadable {
            true => BINARY_PLACEHOLDER_HEIGHT,
            false => rows_height(&self.multi_diff_rows(file, side_by_side), line_height, variant.placeholder_height),
        };
        variant.header_height + content + variant.content_bottom_padding
    }

    /// The code area of each expanded file side with comments (side by side both, inline the modified one,
    /// `isEditorInlineOriginal`), as diffEditorItemTemplate.ts lays its editor out: as tall as its content, in view as
    /// far as the list shows it (`FloatingWidgetRoom.getViewport`).
    pub(in crate::workbench) fn multi_diff_floating_hosts(&self, window: &Window) -> Vec<MultiDiffFloatingHost> {
        let Some(input) = self.editors.active_multi_diff() else { return Vec::new() };
        let side_by_side = self.diff_side_by_side();
        let line_height = self.multi_diff_line_height();
        let part_width = self.multi_diff_width();
        let variant = self.multi_diff_variant();
        let window_height = f32::from(window.viewport_size().height);
        let mut hosts = Vec::new();
        let mut file_top = 0.;
        for (index, file) in input.files.iter().enumerate() {
            let file_height = self.multi_diff_file_height(file, side_by_side, line_height);
            let top = file_top + variant.editor_top;
            file_top += file_height;
            if file.collapsed || file.unloadable {
                continue;
            }
            let rows = self.multi_diff_rows(file, side_by_side);
            let metrics = self.multi_diff_metrics(file, window);
            let (original_width, gutter_width) = self.multi_diff_split(file, side_by_side);
            let modified_left = original_width + gutter_width;
            // (side, left, width, line number lanes); side by side the modified cell starts after its 1px left border.
            let sides = match side_by_side {
                true => [Some((ZoneSide::Original, 0., original_width, 1.)), Some((ZoneSide::Modified, modified_left + 1., part_width - modified_left - 1., 1.))],
                false => {
                    let lanes = if self.multi_diff_original_numbers() { 2. } else { 1. };
                    [None, Some((ZoneSide::Modified, modified_left, part_width - modified_left, lanes))]
                }
            };
            for (side, left, width, number_lanes) in sides.into_iter().flatten() {
                let Some(editor) = file.editor(side) else { continue };
                let content_left = metrics.glyph_margin_width() + number_lanes * metrics.line_numbers_width + self.diff_side_decorations_width(editor, LINE_DECORATIONS_WIDTH);
                let tops = side_line_tops(&rows, side, editor.document().lines.len(), line_height, variant.placeholder_height);
                // `getBottomForLineNumber(lineCount)`: the room is measured from the end of the last line.
                let content_bottom = tops.iter().rev().find_map(|top| *top).map_or(0., |top| top + line_height);
                // diffEditorItemTemplate.ts: `scrollBeyondLastLine: false`.
                let viewport = Viewport { width: width - content_left, height: file_height - variant.header_height - variant.content_bottom_padding, char_width: metrics.char_width, line_height, top_whitespace: 0., scroll_beyond_last_line: false, ..self.editors.viewport };
                let room = Span { top: input.scroll_top - top, bottom: input.scroll_top - top + input.view_height.get() };
                // `getScrollableHeight`: the widgets reach as far below the content as the window is tall.
                let host = FloatingHost { model_id: editor.model_id, viewport, scroll: Scroll::default(), scrollable_height: content_bottom + window_height, tops: Some(tops), room: Some(room) };
                hosts.push(MultiDiffFloatingHost { host, file: index, side, top, left: variant.inset + left, content_left, content_bottom });
            }
        }
        hosts
    }

    /// `FloatingWidgetRoom._update` of each file side: its floating widgets laid out, the room after its last line
    /// reaches their bottom.
    pub(in crate::workbench) fn lay_out_multi_diff_floating_widgets(&mut self, window: &Window) {
        let hosts = self.multi_diff_floating_hosts(window);
        let mut rooms = Vec::new();
        for host in &hosts {
            let bottom = self.lay_out_floating_widgets_in(&host.host, window);
            rooms.push((host.file, host.side, (bottom - host.content_bottom).ceil().max(0.)));
        }
        let Some(input) = self.active_multi_diff_mut() else { return };
        for file in &mut input.files {
            file.room = (0., 0.);
        }
        for (file, side, room) in rooms {
            match side {
                ZoneSide::Original => input.files[file].room.0 = room,
                ZoneSide::Modified => input.files[file].room.1 = room,
            }
        }
    }

    /// The editor title's `navigation` actions whose `when` holds in `context`.
    pub(super) fn multi_diff_title_actions(&self, context: &crate::contextkey::KeyContext, cx: &mut Context<Self>) -> Vec<(f64, gpui::Stateful<Div>)> {
        let mut actions = Vec::new();
        for (command, icon, title, order, when) in TITLE_ACTIONS {
            if Expr::deserialize(when).is_some_and(|when| when.evaluate(context)) {
                actions.push((order, self.multi_diff_action(command, icon, title, Vec::new(), cx)));
            }
        }
        actions
    }

    fn multi_diff_action(&self, command: &'static str, icon: &str, title: &'static str, args: Vec<Value>, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let id = gpui::SharedString::from(format!("multi-diff-{command}-{}", args.first().map(Value::to_string).unwrap_or_default()));
        self.icon(icon, 22., 16., self.color("icon.foreground"))
            .id(id.clone())
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|icon| icon.bg(self.color("toolbar.hoverBackground")))
            .on_click(cx.listener(move |workbench, _, window, cx| {
                cx.stop_propagation();
                drop(workbench.execute_command(command, args.clone(), window, cx));
            }))
            .child(self.hover_target(gpui::SharedString::from(format!("{id}-hover")), HoverContent::Action { title, command }, HoverOptions::mouse()))
    }

    /// multiDiffEditorWithFileListWidget.ts: the diffs, with the file list on its side of them while it is visible.
    pub(super) fn multi_diff_editor_body(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let input = self.editors.active_multi_diff().expect("drawn for the active multi diff editor");
        let body_width = input.body_width.clone();
        let measure = canvas(
            move |bounds, window, cx| {
                // The list's width follows the editor's, as the widget's `layout` sets `_width`.
                if body_width.replace(f32::from(bounds.size.width)) != f32::from(bounds.size.width) {
                    crate::workbench::part_view::redraw_after_frame(window, cx);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let body = div().flex_1().min_h_0().flex().relative().child(measure);
        if input.opening.as_ref().is_some_and(|opening| opening.waiting) {
            return body;
        }
        let list = self.multi_diff_list(window, cx);
        if !self.multi_diff_file_list_visible() {
            return body.child(list);
        }
        let width = self.multi_diff_file_list_width(input);
        let left = self.multi_diff_file_list_on_left();
        let file_list = self.multi_diff_file_list(width, window, cx);
        let boundary = if left { width } else { input.body_width.get() - width };
        let body = match left {
            true => body.child(file_list).child(list),
            false => body.child(list).child(file_list),
        };
        // splitview.css `.separator-border`: a 1px line on the left of the second view.
        body.child(div().absolute().top_0().bottom_0().left(px(boundary)).w(px(1.)).bg(self.color("multiDiffEditor.border")))
            .child(self.multi_diff_file_list_sash(boundary, width, cx))
            .when(self.multi_diff_sash.drag.is_some(), |body| body.child(self.multi_diff_file_list_sash_drag(left, cx)))
    }

    /// The split view's sash at `boundary`: drags the list's width and stores it (`onDidSashChange`); a double click
    /// gives back the default width (`onDidSashReset`).
    fn multi_diff_file_list_sash(&self, boundary: f32, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let size = self.sash_size();
        let active = self.multi_diff_sash.hovered || self.multi_diff_sash.drag.is_some();
        let hover = self.sash_hover_size();
        div()
            .id("multi-diff-file-list-sash")
            .debug_selector(|| "multi-diff-file-list-sash".into())
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(boundary - size / 2.))
            .w(px(size))
            .cursor(gpui::CursorStyle::ResizeColumn)
            .children(self.sash_highlight("multi-diff-file-list-sash", active, div().absolute().top_0().bottom_0().left(px((size - hover) / 2.)).w(px(hover)).rounded(px(hover / 2.))))
            .on_hover(cx.listener(|workbench, over: &bool, window, cx| {
                workbench.multi_diff_sash.hovered = false;
                workbench.multi_diff_sash.hover = None;
                if *over {
                    let delay = workbench.sash_hover_delay();
                    workbench.multi_diff_sash.hover = Some(cx.spawn_in(window, async move |workbench, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = workbench.update(cx, |workbench, cx| {
                            workbench.multi_diff_sash.hovered = true;
                            cx.notify();
                        });
                    }));
                }
                cx.notify();
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |workbench, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        workbench.profile_storage.lock().unwrap().delete(FILE_LIST_WIDTH_KEY);
                    } else {
                        workbench.multi_diff_sash.drag = Some((f32::from(event.position.x), width));
                    }
                    cx.notify();
                }),
            )
            .into_any_element()
    }

    /// Follows the pointer anywhere in the window while the sash drags.
    fn multi_diff_file_list_sash_drag(&self, left: bool, cx: &mut Context<Self>) -> AnyElement {
        let workbench = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let moved = workbench.clone();
                window.on_mouse_event(move |event: &gpui::MouseMoveEvent, _, _, cx| {
                    moved.update(cx, |workbench, cx| workbench.drag_multi_diff_file_list_sash(f32::from(event.position.x), left, cx));
                });
                let released = workbench.clone();
                window.on_mouse_event(move |_: &gpui::MouseUpEvent, _, _, cx| {
                    released.update(cx, |workbench, cx| {
                        workbench.multi_diff_sash.drag = None;
                        cx.notify();
                    });
                });
            },
        )
        .size_0()
        .into_any_element()
    }

    /// diffEditorSash.ts `DiffEditorSash` of file `index`, its left at `left` in the file's editor: a drag moves the
    /// split, a double click gives back the default (`resetSash`). Both resize every file while
    /// `multiDiffEditor.syncSplitView` is on (#350132).
    fn multi_diff_split_sash(&self, index: usize, left: f32, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let size = self.sash_size();
        let hover = self.sash_hover_size();
        let id = gpui::SharedString::from(format!("multi-diff-split-sash-{index}"));
        let active = self.multi_diff_sash.split_hovered == Some(index) || self.multi_diff_sash.split_drag.is_some_and(|drag| drag.0 == index);
        div()
            .id(id.clone())
            .debug_selector({
                let id = id.clone();
                move || id.to_string()
            })
            .absolute()
            .w(px(size))
            .cursor(gpui::CursorStyle::ResizeColumn)
            .children(self.sash_highlight(id, active, div().absolute().top_0().bottom_0().left(px((size - hover) / 2.)).w(px(hover)).rounded(px(hover / 2.))))
            .on_hover(cx.listener(move |workbench, over: &bool, window, cx| {
                let sash = &mut workbench.multi_diff_sash;
                sash.split_hovered = sash.split_hovered.filter(|hovered| *hovered != index);
                sash.split_hover = None;
                if *over {
                    let delay = workbench.sash_hover_delay();
                    workbench.multi_diff_sash.split_hover = Some(cx.spawn_in(window, async move |workbench, cx| {
                        cx.background_executor().timer(delay).await;
                        let _ = workbench.update(cx, |workbench, cx| {
                            workbench.multi_diff_sash.split_hovered = Some(index);
                            cx.notify();
                        });
                    }));
                }
                cx.notify();
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |workbench, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if event.click_count == 2 {
                        workbench.multi_diff_sash.split_drag = None;
                        workbench.active_multi_diff_mut().expect("drawn for the active multi diff editor").resize_split(index, None);
                    } else {
                        workbench.multi_diff_sash.split_drag = Some((index, f32::from(event.position.x), left));
                    }
                    cx.notify();
                }),
            )
    }

    /// Follows the pointer anywhere in the window while a file's split sash drags.
    fn multi_diff_split_sash_drag(&self, cx: &mut Context<Self>) -> AnyElement {
        let workbench = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let moved = workbench.clone();
                window.on_mouse_event(move |event: &gpui::MouseMoveEvent, _, _, cx| {
                    moved.update(cx, |workbench, cx| workbench.drag_multi_diff_split_sash(f32::from(event.position.x), cx));
                });
                let released = workbench.clone();
                window.on_mouse_event(move |_: &gpui::MouseUpEvent, _, _, cx| {
                    released.update(cx, |workbench, cx| {
                        workbench.multi_diff_sash.split_drag = None;
                        cx.notify();
                    });
                });
            },
        )
        .size_0()
        .into_any_element()
    }

    /// `SashLayout.sashLeft`'s setter: the ratio is the dragged left over the width, clamped when read.
    fn drag_multi_diff_split_sash(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some((index, start_x, start_left)) = self.multi_diff_sash.split_drag else { return };
        let width = self.multi_diff_width();
        let Some(input) = self.active_multi_diff_mut() else { return };
        input.resize_split(index, Some((start_left + x - start_x) / width));
        cx.notify();
    }

    fn drag_multi_diff_file_list_sash(&mut self, x: f32, left: bool, cx: &mut Context<Self>) {
        let Some((start, start_width)) = self.multi_diff_sash.drag else { return };
        let Some(input) = self.editors.active_multi_diff() else { return };
        let moved = if left { x - start } else { start - x };
        let width = clamp_file_list_width(start_width + moved, input.body_width.get());
        self.profile_storage.lock().unwrap().set(FILE_LIST_WIDTH_KEY, width.to_string());
        cx.notify();
    }

    /// multiDiffEditorFileList.ts: one row per file, its label and status letter, a click reveals the file; as a tree
    /// (View as Tree) the files sit under their compressed folders, which a click collapses, and show no path.
    fn multi_diff_file_list(&self, width: f32, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let input = self.editors.active_multi_diff().expect("drawn for the active multi diff editor");
        let (foreground, description) = (self.color("foreground"), self.color("descriptionForeground"));
        let active = input.cursor.map(|cursor| cursor.0);
        let list_focused = self.multi_diff_file_list_focus.is_focused(window);
        let focused_row = input.file_list_focus.clone().or(active.map(FileListRow::File)).filter(|_| list_focused);
        let selection = if list_focused { "list.activeSelectionBackground" } else { "list.inactiveSelectionBackground" };
        let focus_outline = self.theme.color("list.focusOutline").or(self.theme.color("focusBorder"));
        let tree = self.multi_diff_tree_mode();
        let rows = self.multi_diff_file_list_rows(input).into_iter().map(|row| {
            let (index, depth) = match row {
                TreeRow::Folder { path, label, depth } => {
                    let focused = focused_row.as_ref() == Some(&FileListRow::Folder(path.clone()));
                    return self.multi_diff_folder_row(input, path, label, depth, cx).mx(px(4.)).rounded(px(4.)).when(focused, |row| row.when_some(focus_outline, |row, color| row.border_1().border_color(color)));
                }
                TreeRow::Resource { index, depth } => (index, depth),
            };
            let file = &input.files[index];
            let (letter, color) = match file.status() {
                Some("A") => ("A", "gitDecoration.addedResourceForeground"),
                Some("D") => ("D", "gitDecoration.deletedResourceForeground"),
                Some("R") => ("R", "gitDecoration.modifiedResourceForeground"),
                _ => ("M", "gitDecoration.modifiedResourceForeground"),
            };
            div()
                .id(("multi-diff-file-list-item", index))
                // modernUI padding.css and roundedCorners.css: rows inset 4px from the list's sides, 4px corners.
                .mx(px(4.))
                .rounded(px(4.))
                .h(px(22.))
                .px(px(8.))
                .when(tree, |row| row.pl(px(8. + TWISTIE + INDENT * depth as f32)))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(active == Some(index), |row| row.bg(self.color(selection)))
                .when(focused_row == Some(FileListRow::File(index)), |row| row.when_some(focus_outline, |row, color| row.border_1().border_color(color)))
                .hover(|row| row.bg(self.color("list.hoverBackground")))
                .child(div().flex_1().min_w_0().overflow_hidden().children(file.label_side().map(|side| self.multi_diff_label(side, file.modified.is_none(), !tree, foreground, description))))
                .child(div().flex_none().ml(px(8.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(self.color(color)).child(letter))
                // A click opens with `preserveFocus` (listService.ts `ResourceNavigator`), in the list it focused.
                .on_click(cx.listener(move |workbench, _, window, cx| {
                    window.focus(&workbench.multi_diff_file_list_focus, cx);
                    let Some(input) = workbench.active_multi_diff_mut() else { return };
                    if index < input.files.len() {
                        input.reveal(index, None);
                        workbench.scroll_multi_diff_to(index, None);
                        cx.notify();
                    }
                }))
        });
        let list = div()
            .id("multi-diff-file-list")
            .debug_selector(|| "multi-diff-file-list".into())
            .track_focus(&self.multi_diff_file_list_focus)
            .font_family(".SystemUIFont")
            .text_size(px(13.))
            .text_color(foreground)
            .bg(self.color("multiDiffEditor.background"))
            .children(rows);
        self.scrollable("multi-diff-file-list", None, list, cx).w(px(width)).flex_none().h_full()
    }

    /// The file list's rows and the index of the focused one: the row the keys moved to, else the active file's.
    fn multi_diff_file_list_focused_row(&self, input: &MultiDiffInput) -> (Vec<TreeRow>, Option<usize>) {
        let rows = self.multi_diff_file_list_rows(input);
        let focused = input.file_list_focus.clone().or(input.cursor.map(|cursor| FileListRow::File(cursor.0)));
        let focus = focused.and_then(|focused| rows.iter().position(|row| row_key(row) == focused));
        (rows, focus)
    }

    /// The file list's rows: the files in order, or as a tree under their folders, without a collapsed one's.
    fn multi_diff_file_list_rows(&self, input: &MultiDiffInput) -> Vec<TreeRow> {
        if !self.multi_diff_tree_mode() {
            return (0..input.files.len()).map(|index| TreeRow::Resource { index, depth: 0 }).collect();
        }
        tree_rows(&self.multi_diff_tree_root(&input.files), &file_paths(&input.files), true, &|folder| input.collapsed_folders.contains(folder))
    }

    /// `MultiDiffEditorFolderRenderer`: twistie, folder icon and the compressed folders' names; a click collapses it.
    fn multi_diff_folder_row(&self, input: &MultiDiffInput, path: PathBuf, label: String, depth: usize, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let foreground = self.color("foreground");
        let expanded = !input.collapsed_folders.contains(&path);
        let icon = self.file_icons.as_ref().and_then(|icons| icons.folder_icon(FolderIcon { path: Path::new(&label), is_root: false, expanded }, self.theme.kind, 13., 22., foreground)).unwrap_or_else(|| div().w(px(16.)));
        div()
            .id(gpui::SharedString::from(format!("multi-diff-file-list-folder-{}", path.display())))
            .debug_selector({
                let selector = format!("multi-diff-file-list-folder-{}", path.display());
                move || selector
            })
            .h(px(22.))
            .pl(px(INDENT * depth as f32))
            .pr(px(8.))
            .flex()
            .items_center()
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(|row| row.bg(self.color("list.hoverBackground")))
            .on_click(cx.listener(move |workbench, _, window, cx| {
                window.focus(&workbench.multi_diff_file_list_focus, cx);
                let Some(input) = workbench.active_multi_diff_mut() else { return };
                if !input.collapsed_folders.remove(&path) {
                    input.collapsed_folders.insert(path.clone());
                }
                input.file_list_focus = Some(FileListRow::Folder(path.clone()));
                cx.notify();
            }))
            .child(self.icon(if expanded { "chevron-down" } else { "chevron-right" }, TWISTIE, 16., foreground))
            .child(icon.mr(px(6.)))
            .child(div().flex_1().min_w_0().overflow_hidden().child(label))
    }

    /// `observableMultiDiffEditorFileListViewMode`.
    fn multi_diff_tree_mode(&self) -> bool {
        self.profile_storage.lock().unwrap().get(FILE_LIST_VIEW_MODE_KEY) == Some("tree")
    }

    /// `getFileListElements`' root: the workspace folder of the files' common folder, else that folder.
    fn multi_diff_tree_root(&self, files: &[FileDiff]) -> PathBuf {
        let paths = file_paths(files);
        let mut common: Vec<_> = paths.first().and_then(|path| path.parent()).map(|parent| parent.components().collect()).unwrap_or_default();
        for path in &paths {
            let parent: Vec<_> = path.parent().map(|parent| parent.components().collect()).unwrap_or_default();
            let shared = common.iter().zip(&parent).take_while(|(one, other)| one == other).count();
            common.truncate(shared);
        }
        let common: PathBuf = common.into_iter().collect();
        self.workspace_folders().into_iter().find(|folder| common.starts_with(folder)).unwrap_or(common)
    }

    /// `sortMultiDiffEditorFileListItems`, which orders the diffs as the file list shows them: by path as a list,
    /// folders first as a tree.
    fn multi_diff_file_order(&self, files: &[FileDiff]) -> Vec<usize> {
        let paths = file_paths(files);
        if !self.multi_diff_tree_mode() {
            let mut order: Vec<usize> = (0..paths.len()).collect();
            order.sort_by(|&one, &other| compare_paths(&paths[one].to_string_lossy(), &paths[other].to_string_lossy()));
            return order;
        }
        let rows = tree_rows(Path::new("/"), &paths, true, &|_| false);
        rows.into_iter().filter_map(|row| if let TreeRow::Resource { index, .. } = row { Some(index) } else { None }).collect()
    }

    /// The diffs: the files' visible rows and placeholders, the unchanged regions' placeholders over them (their bars
    /// reach into the lines around), then the headers on top, each stuck to the top while its file scrolls under it.
    fn multi_diff_list(&self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let id = self.editors.active_tab().expect("drawn for the active tab").model_id;
        let input = &self.editors.multi_diffs[&id];
        let (part_width, view_height, view_bounds) = (self.editors.diff_part_width.clone(), input.view_height.clone(), input.view_bounds.clone());
        let measure = canvas(
            move |bounds, _, _| {
                part_width.set(f32::from(bounds.size.width));
                view_height.set(f32::from(bounds.size.height));
                view_bounds.set(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let mut toolbar_context = self.key_context(window);
        toolbar_context.extend(input.context_keys.iter().cloned());
        let side_by_side = self.diff_side_by_side();
        let line_height = self.multi_diff_line_height();
        let variant = self.multi_diff_variant();
        let inset = variant.inset;
        let (scroll_top, height) = (input.scroll_top, input.view_height.get());
        let visible = |top: f32, bottom: f32| bottom >= scroll_top && top <= scroll_top + height;
        let (mut editors, mut rows, mut placeholders, mut gutters, mut headers, mut lines) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut sashes = Vec::new();
        let focused = self.editor_focus.is_focused(window);
        let panel_border = self.color("panel.border");
        let mut file_top = 0.;
        for (index, file) in input.files.iter().enumerate() {
            let file_rows = self.multi_diff_rows(file, side_by_side);
            let file_height = self.multi_diff_file_height(file, side_by_side, line_height);
            if visible(file_top, file_top + file_height) {
                let metrics = self.multi_diff_metrics(file, window);
                let cursor = input.cursor.filter(|cursor| cursor.0 == index).map(|cursor| cursor.1);
                let split = self.multi_diff_split(file, side_by_side);
                let mut top = file_top + variant.editor_top;
                if file.unloadable && !file.collapsed {
                    rows.push(self.multi_diff_binary_placeholder(index, file, cx).absolute().top(px(top - scroll_top)).left(px(inset)).right(px(inset)).h(px(BINARY_PLACEHOLDER_HEIGHT)));
                }
                if !file.unloadable && !file.collapsed {
                    // multiDiffEditorWidgetImpl.ts `render`: at most the view's height, scrolled to stay in view.
                    let editor_height = (file_height - variant.header_height - variant.content_bottom_padding).min(height);
                    let editor_top = top + file.synced_scroll - scroll_top;
                    for (side, left, width) in self.multi_diff_columns(file, side_by_side, metrics) {
                        let Some(editor) = file.editor(side) else { continue };
                        let area = div().absolute().top(px(editor_top)).left(px(inset + left)).w(px(width)).h(px(editor_height)).flex().bg(self.color("editor.background"));
                        editors.push(area.children(self.code_editor_area(editor, window, cx)));
                    }
                    if side_by_side {
                        sashes.push(self.multi_diff_split_sash(index, split.0 + split.1, cx).top(px(editor_top)).h(px(editor_height)).left(px(inset + split.0 + split.1 - self.sash_size() / 2.)));
                    }
                }
                gutters.extend(self.multi_diff_gutter(index, file, &file_rows, side_by_side, cursor, top - scroll_top, height, cx));
                for row in file_rows {
                    let row_height = row.height(line_height, variant.placeholder_height);
                    if visible(top, top + row_height) {
                        let element = self.multi_diff_row(id, index, file, row, side_by_side, split, metrics, cx).absolute().top(px(top - scroll_top)).left(px(inset)).right(px(inset)).h(px(row_height));
                        if matches!(row, Row::Hidden { .. }) { placeholders.push(element) } else { rows.push(element) }
                    }
                    top += row_height;
                }
                let active = focused && input.cursor.is_some_and(|cursor| cursor.0 == index);
                let header_top = sticky_header_top(file_top, file_height, scroll_top, variant.header_height);
                // diffEditorItemTemplate.ts `render`: the header casts its shadow once the file scrolls under it.
                let shadow = header_top > file_top || file.synced_scroll > 0.;
                if variant.cards {
                    if !file.collapsed {
                        lines.push(self.multi_diff_card_body(active).top(px(file_top + variant.editor_top - scroll_top)).h(px(file_height - variant.editor_top)));
                    }
                } else {
                    // style.css `multiDiffEntry::after`: a line under the file, edge to edge while its header is hovered
                    // or it is active, which also draws `::before` over the line above.
                    let full = active || input.hovered_header == Some(index);
                    let line_inset = if full { 0. } else { 10. };
                    let line = || div().absolute().h(px(1.)).bg(panel_border);
                    lines.push(line().top(px(file_top + file_height - 1. - scroll_top)).left(px(line_inset)).right(px(line_inset)));
                    if full {
                        lines.push(line().top(px(file_top - if index == 0 { 0. } else { 1. } - scroll_top)).left_0().right_0());
                    }
                }
                headers.push(self.multi_diff_header(index, file, active, shadow, variant, &toolbar_context, cx).absolute().top(px(header_top - scroll_top)).left_0().right_0());
            }
            file_top += file_height;
        }
        let floating: Vec<Div> = self.multi_diff_floating_hosts(window).into_iter().filter(|side| visible(side.top, side.top + side.host.viewport.height)).map(|side| {
            let widgets = self.floating_comment_widgets(&side.host, side.content_left, window, cx);
            div().absolute().top(px(side.top - scroll_top)).left(px(side.left)).w(px(side.content_left + side.host.viewport.width)).h(px(side.host.viewport.height)).children(widgets)
        }).collect();
        let resource = match &input.source {
            Some(source) => crate::editor::uri_value(&source.scheme, &source.path),
            None => self.editors.active_tab().expect("drawn for the active tab").document().uri(),
        };
        let content_menu = self.multi_diff_floating_menu(&toolbar_context, resource, window, cx);
        let font = self.global_editor_font(window);
        div()
            .id("multi-diff-editor")
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .overflow_hidden()
            .bg(self.color("multiDiffEditor.background"))
            .font_family(font.family)
            .font_fallbacks(font.fallbacks)
            .child(measure)
            .children(editors)
            .children(rows)
            .children(placeholders)
            .children(gutters)
            .children(floating)
            .children(sashes)
            .when(self.multi_diff_sash.split_drag.is_some(), |body| body.child(self.multi_diff_split_sash_drag(cx)))
            .children(headers)
            .children(lines)
            .child(self.list_scroll_layer(ListId::MultiDiff(id), cx))
            .children(content_menu)
    }

    /// A file's editor metrics: line numbers as wide as the longer side's last number.
    fn multi_diff_metrics(&self, file: &FileDiff, window: &Window) -> EditorMetrics {
        let line_count = [&file.original, &file.modified].into_iter().filter_map(|side| self.multi_diff_lines(side)).map(|lines| lines.len()).max().unwrap_or(1);
        let mut metrics = EditorMetrics::measure_with_min_chars(window, self.global_editor_font(window), line_count, super::LineNumbers::On, LINE_NUMBERS_MIN_CHARS);
        metrics.decorations_width = LINE_DECORATIONS_WIDTH;
        metrics
    }

    /// diffEditorWidget.ts layout of a file's diff editor without an overview ruler (`renderOverviewRuler: false`):
    /// side by side the original left of the sash at the file's split ratio, less the gutter; inline no original.
    /// Returns the original's width and the gutter's, which the modified editor follows.
    fn multi_diff_split(&self, file: &FileDiff, side_by_side: bool) -> (f32, f32) {
        let gutter_width = self.gutter_width(&self.multi_diff_hunk_actions(file, side_by_side));
        if !side_by_side {
            return (0., gutter_width);
        }
        let ratio = self.editors.active_multi_diff().and_then(|input| input.split_ratio_of(file));
        (sash_left(ratio, self.multi_diff_width()) - gutter_width, gutter_width)
    }

    /// The hunk toolbar actions in a file's diff editor, whose scoped context keys name its sides.
    fn multi_diff_hunk_actions(&self, file: &FileDiff, side_by_side: bool) -> Vec<HunkAction> {
        let uri = |side: &Option<Side>| side.as_ref().map_or(Value::Null, |side| json!(crate::editor::uri_string(&side.scheme, &side.path)));
        let context = crate::contextkey::KeyContext::from_iter([("isInDiffEditor".to_string(), json!(true)), ("diffEditorOriginalUri".to_string(), uri(&file.original)), ("diffEditorModifiedUri".to_string(), uri(&file.modified))]);
        self.hunk_actions(MenuId::DiffEditorHunkToolbar, file.modified.as_ref(), !side_by_side, &context)
    }

    /// A file's `DiffEditorGutter` over its `rows`, which start `view_top` below the list's top: each change from the
    /// end of the modified line above it to the next modified line's top, `cursor` the file's cursor line.
    #[allow(clippy::too_many_arguments, reason = "the file, its rows and their place in the list")]
    fn multi_diff_gutter(&self, index: usize, file: &FileDiff, rows: &[Row], side_by_side: bool, cursor: Option<usize>, view_top: f32, view_height: f32, cx: &mut Context<Self>) -> Option<Div> {
        let actions = self.multi_diff_hunk_actions(file, side_by_side);
        let (original_width, gutter_width) = self.multi_diff_split(file, side_by_side);
        let (Some(computed), Some(modified), true) = (&file.diff, &file.modified, gutter_width > 0. && !file.collapsed) else { return None };
        let line_height = self.multi_diff_line_height();
        let count = self.multi_diff_lines(&file.modified)?.len();
        let variant = self.multi_diff_variant();
        let tops = side_line_tops(rows, ZoneSide::Modified, count, line_height, variant.placeholder_height);
        let content_bottom = tops.iter().rev().find_map(|top| *top).map_or(0., |top| top + line_height);
        let (mut items, mut changes) = (Vec::new(), Vec::new());
        for change in &computed.diff.changes {
            let (start, end) = (change.modified.start - 1, change.modified.end - 1);
            let top = match start {
                0 => Some(0.),
                start => tops[start - 1].map(|top| top + line_height),
            };
            let bottom = if end < count { tops[end] } else { Some(content_bottom) };
            let (Some(top), Some(bottom)) = (top, bottom) else { continue };
            let show_always = cursor.is_some_and(|line| change.modified.contains(line));
            items.push((change.original.start, GutterItem { top, height: bottom - top, show_always }));
            changes.push(change);
        }
        let context = |index: usize| -> HunkContext {
            let (original, modified, change, versions) = (file.original.clone(), modified.clone(), changes[index].clone(), computed.versions);
            Rc::new(move |workbench| hunk_context(workbench, original.as_ref(), &modified, &change, versions))
        };
        let gutter = self.gutter(format!("multi-diff-gutter-{index}").into(), &actions, items, context, view_top, view_height, cx);
        Some(gutter.absolute().top(px(view_top)).left(px(variant.inset + original_width)).h(px(rows_height(rows, line_height, variant.placeholder_height))))
    }

    /// diffEditorItemTemplate.ts header (style.css `multiDiffEditor-compact`, and `multiDiffEditor-card` in `variant`):
    /// the collapse chevron, the file's icon, name and folder, the status flag, the original name of a renamed file
    /// struck through, then the `MultiDiffEditorFileToolbar` (the extensions' `navigation` items and Open File) run with
    /// the file's resource, shown while the header is hovered or the file is `active` (the active file with focus in the
    /// editor). A click on the header outside the chevron and the toolbar collapses the file (`headerClickToCollapse`).
    /// `shadow`: the file scrolls under its header.
    #[allow(clippy::too_many_arguments, reason = "the file, its state and the variant it draws in")]
    fn multi_diff_header(&self, index: usize, file: &FileDiff, active: bool, shadow: bool, variant: Variant, context: &crate::contextkey::KeyContext, cx: &mut Context<Self>) -> Div {
        let foreground = self.color("foreground");
        let description = self.color("descriptionForeground");
        let chevron = if file.collapsed { "chevron-right" } else { "chevron-down" };
        let id = self.editors.active_tab().expect("drawn for the active tab").model_id;
        let toggle = move |workbench: &mut Workbench, cx: &mut Context<Workbench>| {
            let Some(input) = workbench.editors.multi_diffs.get_mut(&id) else { return };
            if let Some(file) = input.files.get_mut(index) {
                file.collapsed = !file.collapsed;
                input.cursor = Some((index, 1));
                cx.notify();
            }
        };
        let collapse = div()
            .id(("multi-diff-collapse", index))
            .mx(px(6.))
            .p(px(4.))
            .rounded(px(6.))
            .cursor_pointer()
            .hover(|button| button.bg(self.color("toolbar.hoverBackground")))
            .active(|button| button.bg(self.color("toolbar.activeBackground")))
            .child(self.icon(chevron, 16., 16., foreground))
            .on_click(cx.listener(move |workbench, _, _, cx| {
                cx.stop_propagation();
                toggle(workbench, cx);
            }));
        let label = file.label_side().map(|side| self.multi_diff_label(side, file.modified.is_none(), true, foreground, description));
        let renamed = file.original.as_ref().filter(|_| file.status() == Some("R")).map(|original| self.multi_diff_label(original, true, true, foreground, description));
        let status = file.status().map(|status| {
            let color = match status {
                "A" => "gitDecoration.addedResourceForeground",
                "D" => "gitDecoration.deletedResourceForeground",
                _ => "gitDecoration.modifiedResourceForeground",
            };
            let flag = div().w(px(16.)).flex_none().mx(px(10.)).flex().justify_center().text_size(px(11.)).line_height(px(22.)).font_weight(FontWeight::SEMIBOLD).opacity(0.9);
            flag.when_some(self.theme.color(color), |flag, color| flag.text_color(color)).child(status)
        });
        let resource = file.label_side().map(|side| uri_value(&side.scheme, &side.path));
        let toolbar = resource.map(|resource| self.multi_diff_toolbar(resource, context, cx)).unwrap_or_default();
        let group = format!("multi-diff-header-{index}");
        let toolbar = div().flex_none().flex().items_center().px(px(8.)).children(toolbar).when(!active, |toolbar| toolbar.invisible().group_hover(group.clone(), |toolbar| toolbar.visible()));
        let content = div()
            .id(("multi-diff-header", index))
            .group(group)
            .flex()
            .items_center()
            .cursor_pointer()
            .text_color(foreground)
            .font_family(".SystemUIFont")
            .text_size(px(13.))
            .on_hover(cx.listener(move |workbench, hovered: &bool, _, cx| {
                let Some(input) = workbench.editors.multi_diffs.get_mut(&id) else { return };
                input.hovered_header = match *hovered {
                    true => Some(index),
                    false => input.hovered_header.filter(|hovered| *hovered != index),
                };
                cx.notify();
            }))
            .on_click(cx.listener(move |workbench, _, _, cx| toggle(workbench, cx)))
            .child(collapse)
            .child(div().flex_1().min_w_0().flex().items_center().overflow_hidden().children(label).children(status).children(renamed))
            .child(toolbar);
        if !variant.cards {
            let background = match active {
                true => self.color("list.inactiveSelectionBackground"),
                false => self.color("multiDiffEditor.background"),
            };
            let content = content.h(px(variant.header_height)).bg(background);
            return div().child(content.when(!active, |header| header.hover(|header| header.bg(self.color("list.hoverBackground"))).active(|header| header.bg(self.color("toolbar.activeBackground")))));
        }
        // style.css `multiDiffEditor-card`: the header content is the card's top, over the sticky header's shadow
        // (`.header.shadow[aria-expanded='true']`) 4px taller, square and without its top border.
        let base = self.color("sideBarSectionHeader.background");
        let overlay = |key: &str| self.theme.color(key).map_or(base, |color| base.blend(color));
        let background = if active { overlay("list.focusBackground") } else { base };
        let border = if active { self.card_focus_border() } else { self.card_border() };
        let sticky = shadow && !file.collapsed;
        let content = content
            .h(px(if sticky { 36. } else { 32. }))
            .border_1()
            .border_color(border)
            .bg(background)
            .when(!active, |content| content.hover(|content| content.bg(overlay("toolbar.hoverBackground"))).active(|content| content.bg(overlay("toolbar.activeBackground"))));
        let content = match (sticky, file.collapsed) {
            (true, _) => content.border_t_0().shadow(vec![BoxShadow { color: self.color("scrollbar.shadow").into(), offset: point(px(0.), px(6.)), blur_radius: px(6.), spread_radius: px(-6.), inset: false }]),
            (false, true) => content.rounded(px(6.)),
            (false, false) => content.border_b_0().rounded_t(px(6.)),
        };
        div().px(px(8.)).when(!sticky, |header| header.pt(px(4.))).bg(self.color("multiDiffEditor.background")).child(content)
    }

    /// style.css `multiDiffEditor-card .editorParent`: the card's sides and rounded bottom around the diff editor, in
    /// the focus border while the file is `active` (`:focus-within`).
    fn multi_diff_card_body(&self, active: bool) -> Div {
        let border = if active { self.card_focus_border() } else { self.card_border() };
        div().absolute().left(px(8.)).right(px(8.)).border_1().border_t_0().border_color(border).rounded_b(px(6.))
    }

    /// `var(--vscode-widget-border, var(--vscode-editorWidget-border, transparent))`.
    fn card_border(&self) -> Rgba {
        self.theme.color("widget.border").or_else(|| self.theme.color("editorWidget.border")).unwrap_or(Rgba { r: 0., g: 0., b: 0., a: 0. })
    }

    /// The card's border with the focus in it; High Contrast themes take `contrastActiveBorder` first.
    fn card_focus_border(&self) -> Rgba {
        let contrast = self.theme.kind.is_high_contrast().then(|| self.theme.color("contrastActiveBorder")).flatten();
        contrast.unwrap_or_else(|| self.color("focusBorder"))
    }

    /// The `MultiDiffEditorFileToolbar` primary group by order: the `navigation*` items whose `when` holds, with
    /// actions.ts Open File at order 22.
    fn multi_diff_toolbar(&self, resource: Value, context: &crate::contextkey::KeyContext, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items: Vec<(f64, AnyElement)> = vec![(22., self.multi_diff_action("multiDiffEditor.goToFile", "go-to-file", "Open File", vec![resource.clone()], cx).into_any_element())];
        let foreground = self.color("icon.foreground");
        for item in self.menus.iter().filter(|item| item.menu == MenuId::MultiDiffEditorFileToolbar && item.group.starts_with("navigation") && item.when.as_ref().is_none_or(|when| when.evaluate(context))) {
            let Entry::Command { id, .. } = &item.entry else { continue };
            items.push((item.order, self.command_button(id, item.title.clone(), vec![resource.clone()], foreground, cx).into_any_element()));
        }
        items.sort_by(|a, b| a.0.total_cmp(&b.0));
        items.into_iter().map(|(_, element)| element).collect()
    }

    /// A `ResourceLabel` of a side: file icon, name (14px) and the folder as its description.
    fn multi_diff_label(&self, side: &Side, strikethrough: bool, show_folder: bool, foreground: gpui::Rgba, description: gpui::Rgba) -> Div {
        let path = split_query(&side.scheme, &side.path).0;
        let language = self.editors.model(&side.scheme, &side.path).map(|model| model.document().language_id.clone()).unwrap_or_default();
        let icon = self.file_icons.as_ref().and_then(|icons| icons.file_icon(path, &language, self.theme.kind, 13., 22., foreground));
        let folder = path.parent().map(|folder| crate::quick_input::path_label(folder, self.workspace())).unwrap_or_default();
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        div()
            .flex_none()
            .flex()
            .items_center()
            .line_height(px(22.))
            .whitespace_nowrap()
            .children(icon.map(|icon| icon.mr(px(6.))))
            .child(div().when(strikethrough, |name| name.line_through()).child(name))
            .when(show_folder && !folder.is_empty(), |label| label.child(div().ml(px(6.)).text_size(px(12.)).text_color(description).opacity(0.7).child(folder)))
    }

    /// diffEditorItemTemplate.ts `binary-file-placeholder`: "Binary file changed" and, with both sides, Open Diff,
    /// which opens the text diff editor pinned (`openDiffEditor`).
    fn multi_diff_binary_placeholder(&self, index: usize, file: &FileDiff, cx: &mut Context<Self>) -> Div {
        let sides = file.original.as_ref().zip(file.modified.as_ref()).map(|(original, modified)| (uri_value(&original.scheme, &original.path), uri_value(&modified.scheme, &modified.path)));
        let open_diff = sides.map(|(original, modified)| {
            div()
                .id(("multi-diff-open-binary", index))
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .cursor_pointer()
                .bg(self.color("button.secondaryBackground"))
                .text_color(self.color("button.secondaryForeground"))
                .hover(|button| button.bg(self.color("button.secondaryHoverBackground")))
                .child(crate::nls::localize_key(Some("vs/editor/browser/widget/multiDiffEditor/diffEditorItemTemplate#openBinaryDiff"), "Open Diff").into_owned())
                .on_click(cx.listener(move |workbench, _, window, cx| {
                    drop(workbench.execute_command("_workbench.diff", vec![original.clone(), modified.clone(), Value::Null, json!([null, { "pinned": true }])], window, cx));
                }))
        });
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .font_family(".SystemUIFont")
            .text_size(px(13.))
            .bg(self.color("editor.background"))
            .text_color(self.color("descriptionForeground"))
            .child(crate::nls::localize_key(Some("vs/editor/browser/widget/multiDiffEditor/diffEditorItemTemplate#binaryFileChanged"), "Binary file changed").into_owned())
            .children(open_diff)
    }

    /// What a row of a file shows over its side editors, which draw the lines and keep the rest as view zones (`side_layout`):
    /// side by side the fill of the side without a line, the gutter's room (`split`, from `multi_diff_split`) and
    /// the modified cell's border; inline the original line numbers with `diffEditor.hideOriginalLineNumbers: false`
    /// and the deleted lines; a hidden region's placeholder; or the fill below a row's view zones.
    fn multi_diff_row(&self, id: u32, index: usize, file: &FileDiff, row: Row, side_by_side: bool, split: (f32, f32), metrics: EditorMetrics, cx: &mut Context<Self>) -> Div {
        let (original, modified) = (file.editor(ZoneSide::Original), file.editor(ZoneSide::Modified));
        let original_numbers = self.multi_diff_original_numbers();
        let metrics_of = |editor: Option<&OpenEditor>| EditorMetrics { decorations_width: editor.map_or(metrics.decorations_width, |editor| self.diff_side_decorations_width(editor, LINE_DECORATIONS_WIDTH)), ..metrics };
        let (original_metrics, modified_metrics) = (metrics_of(original), metrics_of(modified));
        let room_after = |side: ZoneSide, line: Option<usize>| {
            let (editor, room) = if side == ZoneSide::Original { (original, file.room.0) } else { (modified, file.room.1) };
            let own = file.own_zones(side).iter().filter(|zone| Some(zone.0) == line.map(|line| line + 1)).map(|zone| zone.1).sum::<f32>();
            own + room_after(editor, line, room)
        };
        let (width, gutter_width) = split;
        // modernUI shadows.css: the modified side's left border in surface.border.
        let border = self.color("surface.border");
        let pair = |original_cell: Div, modified_cell: Div| {
            div()
                .flex()
                .child(original_cell.w(px(width)).flex_none())
                .child(div().w(px(gutter_width)).flex_none())
                .child(modified_cell.flex_1().min_w_0().border_l_1().border_color(border))
        };
        let inline = |cell: Div| div().flex().child(div().w(px(gutter_width)).flex_none()).child(cell.flex_1().min_w_0());
        match row {
            Row::Hidden { region, .. } => self.multi_diff_hidden(id, index, file, region, modified_metrics, if side_by_side { 0. } else { gutter_width }, cx),
            Row::Zones { original: original_line, modified: modified_line, height } if side_by_side => pair(
                self.multi_diff_zone_fill(room_after(ZoneSide::Original, original_line), height, original_metrics),
                self.multi_diff_zone_fill(room_after(ZoneSide::Modified, modified_line), height, modified_metrics),
            ),
            Row::Zones { modified: modified_line, height, .. } => inline(self.multi_diff_zone_fill(room_after(ZoneSide::Modified, modified_line), height, modified_metrics)),
            Row::Top { original: original_top, modified: modified_top } if side_by_side => {
                let height = original_top.max(modified_top);
                pair(self.multi_diff_zone_fill(original_top, height, original_metrics), self.multi_diff_zone_fill(modified_top, height, modified_metrics))
            }
            Row::Top { modified: modified_top, .. } => inline(self.multi_diff_zone_fill(modified_top, modified_top, modified_metrics)),
            Row::Line { original: original_line, modified: modified_line } if side_by_side => {
                let cell = |line: Option<usize>, metrics: EditorMetrics| if line.is_some() { div() } else { self.multi_diff_fill(metrics) };
                pair(cell(original_line, original_metrics), cell(modified_line, modified_metrics))
            }
            Row::Line { original: original_line, modified: Some(_) } => inline(self.multi_diff_original_number(original_line.filter(|_| original_numbers), metrics)),
            Row::Line { original: original_line, modified: None } => {
                let line = original_line.expect("a row shows at least one line");
                inline(self.multi_diff_line(index, file, original, line, original_numbers, modified_metrics))
            }
        }
    }

    /// The diagonal fill of a row of view zones below the side's own zones and `room` (diffEditorViewZones.ts fills
    /// the alignment), `height` tall.
    fn multi_diff_zone_fill(&self, top: f32, height: f32, metrics: EditorMetrics) -> Div {
        let content_left = metrics.glyph_margin_width() + metrics.line_numbers_width + metrics.decorations_width;
        let fill = self.theme.color("diffEditor.diagonalFill").filter(|_| top < height);
        div().relative().h(px(height)).children(fill.map(|color| diagonal_fill(color).absolute().top(px(top)).bottom_0().right_0().left(px(content_left)).bg(self.color("editor.background"))))
    }

    /// The inline original line number column left of the modified editor (`diffEditor.hideOriginalLineNumbers: false`).
    fn multi_diff_original_number(&self, line: Option<usize>, metrics: EditorMetrics) -> Div {
        let column = super::line_number_column(metrics.line_numbers_width).h(px(metrics.line_height)).text_size(px(metrics.font_size)).font_weight(metrics.font_weight).line_height(px(metrics.line_height));
        div().flex().child(column.bg(self.color("editor.background")).text_color(self.color("editorLineNumber.foreground")).children(line.map(|line| (line + 1).to_string())))
    }

    /// One inline deleted line of the original (0-based `index`), in a view zone of the modified editor: its number
    /// left of the editor with `original_number`, the margin background and sign, the line and character backgrounds
    /// of its change, indent guides and the highlighted text (inlineDiffDeletedCodeMargin.ts and renderLines.ts).
    /// viewZones.ts puts a zone's `domNode` in the lines content, which viewLines.ts moves by the scroll left
    /// (`_linesContent.setLeft`): the text, its guides and its character backgrounds move by the modified editor's
    /// scroll left, the margin and the sign stay.
    fn multi_diff_line(&self, file_index: usize, file: &FileDiff, model: Option<&OpenEditor>, index: usize, original_number: bool, metrics: EditorMetrics) -> Div {
        let scroll_left = file.editor(ZoneSide::Modified).map_or(0., |editor| editor.scroll.left);
        let side = ZoneSide::Original;
        let line_number = index + 1;
        let changes = file.diff.as_ref().map_or(&[][..], |diff| &diff.diff.changes[..]);
        let change = changes.iter().find(|change| change.original.contains(line_number));
        let decorations_width = metrics.decorations_width;
        let number_width = if original_number { metrics.line_numbers_width } else { 0. };
        let content_left = number_width + metrics.glyph_margin_width() + metrics.line_numbers_width + decorations_width;
        let mut content = div().absolute().top_0().bottom_0().right_0().left(px(content_left)).overflow_hidden();
        let mut scrolled = div().absolute().top_0().bottom_0().right_0().left(px(-scroll_left));
        let document = model.map(|model| model.document());
        let text = document.as_ref().and_then(|document| document.lines.get(index));
        if let Some(change) = change {
            content = content.children(self.line_background(side));
            if let (Some(model), Some(text), false) = (model, text, change.modified.is_empty()) {
                let layout = model.model_text_layout(index);
                let ranges = char_ranges_with(change, side, line_number, text.chars().count(), metrics.char_width, true, |column| layout.text_x_at(column));
                scrolled = scrolled.children(ranges.into_iter().map(|(left, width)| self.char_background(side, left, width)));
            }
        }
        if let (Some(model), Some(text)) = (model, text) {
            let tab_size = model.document().indentation.tab_size;
            for level in 0..model.text_model().guides.get(index).copied().unwrap_or(0) {
                let x = (level * model.document().indentation.indent_size()) as f32 * metrics.char_width;
                scrolled = scrolled.child(div().absolute().top_0().left(px(x)).w(px(1.)).h_full().bg(self.color("editorIndentGuide.background1")));
            }
            let highlights = model.document().tokens.highlights(&self.theme, &self.languages, &model.document().lines, index, tab_size, self.bracket_pair_colorization(model));
            scrolled = scrolled.child(div().debug_selector(move || format!("multi-diff-deleted-line-{file_index}-{line_number}")).absolute().top_0().left_0().whitespace_nowrap().child(StyledText::new(expand_tabs(text, tab_size)).with_highlights(highlights)));
        }
        let content = content.child(scrolled);
        div()
            .relative()
            .h(px(metrics.line_height))
            .flex()
            .overflow_hidden()
            .text_size(px(metrics.font_size))
            .font_weight(metrics.font_weight)
            // diffEditorViewZones.ts `RenderOptions.fromEditor(this._editors.modified)`; a deleted file has no modified editor.
            .when_some(file.editor(ZoneSide::Modified).or(model), |row, editor| row.font_features(self.editor_option(editor, &crate::workbench::editor_options::FONT_LIGATURES)))
            .line_height(px(metrics.line_height))
            .text_color(self.color("editor.foreground"))
            .bg(self.color("editor.background"))
            .when(change.is_some(), |row| row.children(self.margin_background(side, content_left)))
            .child(super::line_number_column(number_width).text_color(self.color("editorLineNumber.foreground")).when(original_number, |lane| lane.child(line_number.to_string())))
            .child(div().w(px(metrics.glyph_margin_width() + metrics.line_numbers_width)).flex_none())
            .child(div().w(px(decorations_width)).flex_none().when(change.is_some() && self.diff_render_indicators(), |lane| lane.child(self.diff_sign(side, metrics))))
            .child(content)
    }

    /// `createFakeLinesDiv`: the diagonal fill of the side without a line.
    fn multi_diff_fill(&self, metrics: EditorMetrics) -> Div {
        let content_left = metrics.glyph_margin_width() + metrics.line_numbers_width + metrics.decorations_width;
        let color = self.theme.color("diffEditor.diagonalFill");
        div().relative().h(px(metrics.line_height)).bg(self.color("editor.background")).children(color.map(|color| diagonal_fill(color).absolute().top_0().bottom_0().right_0().left(px(content_left))))
    }

    /// hideUnchangedRegionsFeature.ts `diff-hidden-lines`, as unchanged_regions_view.rs `unchanged_placeholder` draws
    /// it: the unfold icon and "{n} hidden lines" (double click) show the whole region, the bars above and below
    /// show `revealLineCount` more lines on their side or follow a drag, the breadcrumbs of the hidden range reveal
    /// their symbol; style.css `multiDiffEditor-compact` rounds it, without a shadow. `lead`: the inline gutter left of
    /// the editor.
    #[allow(clippy::too_many_arguments, reason = "the region and where its editor starts")]
    fn multi_diff_hidden(&self, id: u32, index: usize, file: &FileDiff, region: usize, metrics: EditorMetrics, lead: f32, cx: &mut Context<Self>) -> Div {
        let content_left = metrics.glyph_margin_width() + metrics.line_numbers_width + metrics.decorations_width;
        let hidden_count = file.unchanged[region].hidden_modified().len();
        let element_id = |part: &str| gpui::SharedString::from(format!("multi-diff-hidden-{index}-{region}-{part}"));
        let change = move |workbench: &mut Workbench, cx: &mut Context<Workbench>, change: &dyn Fn(&mut crate::diff_editor::unchanged_regions::UnchangedRegion, usize)| {
            let reveal = workbench.reveal_line_count();
            if let Some(region) = workbench.editors.multi_diffs.get_mut(&id).and_then(|input| input.files.get_mut(index)).and_then(|file| file.unchanged.get_mut(region)) {
                change(region, reveal);
                cx.notify();
            }
        };
        let focus = self.color("focusBorder");
        let dragged = self.editors.multi_diffs.get(&id).and_then(|input| input.unchanged_drag).filter(|(file, drag)| *file == index && drag.region == region).map(|(_, drag)| drag);
        let unchanged = file.unchanged[region];
        let compact = self.multi_diff_variant().cards;
        let bar = |top: bool| {
            let title = if top { crate::nls::localize_key(Some("vs/editor/browser/widget/diffEditor/features/hideUnchangedRegionsFeature#diff.hiddenLines.top"), "Click or drag to show more above") } else { crate::nls::localize_key(Some("vs/editor/browser/widget/diffEditor/features/hideUnchangedRegionsFeature#diff.bottom"), "Click or drag to show more below") };
            let group = format!("multi-diff-bar-{index}-{region}-{top}");
            let fill = match compact {
                true => div().absolute().inset_0(),
                false => div().absolute().left_0().right_0().top(px(4.)).h(px(4.)),
            };
            let fill = match dragged {
                Some(drag) if drag.top == top => fill.bg(focus),
                Some(_) => fill,
                None => fill.group_hover(group.clone(), |fill| fill.bg(focus)),
            };
            div()
                .id(element_id(if top { "top" } else { "bottom" }))
                .debug_selector(move || format!("multi-diff-hidden-{index}-{region}-{}", if top { "top" } else { "bottom" }))
                .group(group)
                .absolute()
                .left_0()
                .right_0()
                .top(px(match (compact, top) {
                    (true, true) => 0.,
                    (true, false) => DISCLOSURE_HEIGHT - DISCLOSURE_BAR,
                    (false, true) => -6.,
                    (false, false) => NO_CARDS_PLACEHOLDER - 6.,
                }))
                .h(px(if compact { DISCLOSURE_BAR } else { BAR_BOX }))
                .cursor(bar_cursor(unchanged, top))
                .child(fill)
                .child(self.hover_target(element_id(if top { "top-hover" } else { "bottom-hover" }), HoverContent::Text(title.into()), HoverOptions::mouse()))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |workbench, event: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let Some(input) = workbench.editors.multi_diffs.get_mut(&id) else { return };
                        let start_count = if top { unchanged.visible_top } else { unchanged.visible_bottom };
                        input.unchanged_drag = Some((index, UnchangedDrag { region, top, start_y: f32::from(event.position.y), start_count, moved: false }));
                        cx.notify();
                    }),
                )
        };
        let (top_bar, bottom_bar) = (bar(true), bar(false));
        let mut crumbs = self.unchanged_breadcrumbs(&file.symbols, unchanged, &format!("multi-diff-breadcrumb-{index}-{region}"), move |workbench, line, cx| change(workbench, cx, &|region, _| region.show_modified_line(line, RevealPreference::FromBottom)), cx);
        if compact {
            // style.css `diff-hidden-lines-disclosure`: 8px bars around a 24px row that toggles the whole region,
            // its label between two border lines, the fold icon over the line numbers.
            if let Some(separator) = crumbs.first_mut() {
                *separator = div().child("\u{a0}\u{b7}\u{a0}").into_any_element();
            }
            let revealed = unchanged.is_fully_revealed();
            let text = if revealed { crate::nls::localize_key(Some("vs/editor/browser/widget/diffEditor/features/hideUnchangedRegionsFeature#diff.hiddenLines.collapse"), "Collapse unchanged lines").into_owned() } else { crate::nls::localize_args("vs/editor/browser/widget/diffEditor/features/hideUnchangedRegionsFeature#hiddenLines", "{0} hidden lines", &[&hidden_count.to_string()]) };
            let action = if revealed { crate::nls::localize_key(Some("vs/editor/browser/widget/diffEditor/features/hideUnchangedRegionsFeature#diff.hiddenLines.collapse"), "Collapse unchanged lines").into_owned() } else { crate::nls::localize_args("vs/editor/browser/widget/diffEditor/features/hideUnchangedRegionsFeature#diff.hiddenLines.expand", "Show {0} hidden lines", &[&hidden_count.to_string()]) };
            let border = self.theme.color("widget.border").or_else(|| self.theme.color("contrastBorder"));
            let line = || div().flex_1().min_w(px(12.)).h(px(1.)).when_some(border, |line, color| line.bg(color));
            let center = div()
                .id(element_id("toggle"))
                .debug_selector(move || format!("multi-diff-hidden-{index}-{region}-toggle"))
                .absolute()
                .top(px(DISCLOSURE_BAR))
                .left(px(10.))
                .right(px(10.))
                .h(px(24.))
                .flex()
                .items_center()
                .overflow_hidden()
                .rounded(px(6.))
                .cursor_pointer()
                .font_family(".SystemUIFont")
                .text_size(px(11.))
                .line_height(px(16.))
                .text_color(self.color("descriptionForeground"))
                .hover(|center| center.bg(self.color("list.hoverBackground")).text_color(self.color("foreground")))
                .child(self.hover_target(element_id("toggle-hover"), HoverContent::Text(action.into()), HoverOptions::mouse()))
                .child(div().w(px(lead + content_left)).flex_none().relative().h_full().child(div().absolute().top_0().bottom_0().left(px(lead + metrics.glyph_margin_width() - 10.)).w(px(metrics.line_numbers_width)).flex().items_center().justify_center().child(self.icon(if revealed { "fold" } else { "unfold" }, 16., 16., self.color("descriptionForeground")))))
                .child(div().flex_1().min_w_0().flex().items_center().child(line()).child(div().mx(px(6.)).min_w_0().flex().items_center().overflow_hidden().whitespace_nowrap().child(text).children(crumbs)).child(line()))
                .on_click(cx.listener(move |workbench, _, _, cx| change(workbench, cx, &|region, _| if region.is_fully_revealed() { region.collapse_all() } else { region.show_all() })));
            return div().relative().h(px(DISCLOSURE_HEIGHT)).bg(self.color("editor.background")).child(center).child(top_bar).child(bottom_bar).when(dragged.is_some(), |zone| zone.child(self.unchanged_drag_listener(Self::drag_multi_diff_bar, Self::release_multi_diff_bar, cx)));
        }
        let unfold = div()
            .id(element_id("unfold"))
            .cursor_pointer()
            .child(self.icon("unfold", 16., 16., self.color("diffEditor.unchangedRegionForeground")))
            .child(self.hover_target(element_id("unfold-hover"), HoverContent::Text(crate::nls::localize_key(Some("vs/editor/browser/widget/diffEditor/features/hideUnchangedRegionsFeature#showUnchangedRegion"), "Show Unchanged Region").into_owned()), HoverOptions::mouse()))
            .on_click(cx.listener(move |workbench, _, _, cx| change(workbench, cx, &|region, _| region.show_all())));
        let label = div()
            .id(element_id("label"))
            .cursor_pointer()
            .child(crate::nls::localize_args("vs/editor/browser/widget/diffEditor/features/hideUnchangedRegionsFeature#hiddenLines", "{0} hidden lines", &[&hidden_count.to_string()]))
            .child(self.hover_target(element_id("label-hover"), HoverContent::Text(crate::nls::localize_key(Some("vs/editor/browser/widget/diffEditor/features/hideUnchangedRegionsFeature#diff.hiddenLines.expandAll"), "Double click to unfold").into_owned()), HoverOptions::mouse()))
            .on_click(cx.listener(move |workbench, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    change(workbench, cx, &|region, _| region.show_all());
                }
            }));
        let center = div()
            .absolute()
            .inset_0()
            .flex()
            .overflow_hidden()
            .font_family(".SystemUIFont")
            .text_size(px(13.))
            .line_height(px(14.))
            .bg(self.color("diffEditor.unchangedRegionBackground"))
            .text_color(self.color("diffEditor.unchangedRegionForeground"))
            .rounded(px(6.))
            .child(div().w(px(content_left)).flex_none().flex().items_center().pl(px(6.)).child(unfold))
            .child(div().flex_1().min_w_0().flex().justify_center().items_center().whitespace_nowrap().child(label).children(crumbs));
        div().relative().child(center).child(top_bar).child(bottom_bar).when(dragged.is_some(), |zone| zone.child(self.unchanged_drag_listener(Self::drag_multi_diff_bar, Self::release_multi_diff_bar, cx)))
    }

    /// The drag of a bar the pointer pressed: each line height of movement shows or hides one line on its side.
    fn drag_multi_diff_bar(&mut self, y: f32, cx: &mut Context<Self>) {
        let line_height = self.multi_diff_line_height();
        let Some(input) = self.active_multi_diff_mut() else { return };
        let Some((file, drag)) = input.unchanged_drag else { return };
        let delta = y - drag.start_y;
        input.unchanged_drag = Some((file, UnchangedDrag { moved: drag.moved || delta.abs() > 2., ..drag }));
        let line_delta = (delta / line_height).round() as isize;
        let region = &mut input.files[file].unchanged[drag.region];
        if drag.top {
            region.visible_top = drag.start_count.saturating_add_signed(line_delta).min(region.line_count - region.visible_bottom);
        } else {
            let count = drag.start_count.saturating_add_signed(-line_delta).min(region.line_count - region.visible_top);
            self.set_multi_diff_visible_bottom(file, drag.region, count);
        }
        cx.notify();
    }

    /// A release without movement shows `revealLineCount` more lines on the bar's side; in the cards variant a fully
    /// revealed region collapses instead (`_compactControl && _isFullyRevealed`).
    fn release_multi_diff_bar(&mut self, cx: &mut Context<Self>) {
        let reveal = self.reveal_line_count();
        let variant_cards = self.multi_diff_variant().cards;
        let Some(input) = self.active_multi_diff_mut() else { return };
        let Some((file, drag)) = input.unchanged_drag.take() else { return };
        cx.notify();
        if drag.moved {
            return;
        }
        let mut region = input.files[file].unchanged[drag.region];
        if variant_cards && region.is_fully_revealed() {
            input.files[file].unchanged[drag.region].collapse_all();
            return;
        }
        if drag.top {
            input.files[file].unchanged[drag.region].show_more_above(reveal);
            return;
        }
        region.show_more_below(reveal);
        self.set_multi_diff_visible_bottom(file, drag.region, region.visible_bottom);
    }

    /// `_runWithLowerScrollAnchor` through diffEditorItemTemplate.ts `runWithModifiedEditorScrollAnchor`: lines shown
    /// above the bottom of a hidden range keep the line below it in place in the list.
    fn set_multi_diff_visible_bottom(&mut self, file: usize, region: usize, count: usize) {
        let side_by_side = self.diff_side_by_side();
        let line_height = self.multi_diff_line_height();
        let input = self.active_multi_diff_mut().expect("called on the active multi diff editor");
        let region = &mut input.files[file].unchanged[region];
        let added = count as f32 - region.visible_bottom as f32;
        region.visible_bottom = count;
        let input = self.editors.active_multi_diff().expect("checked above");
        let total: f32 = input.files.iter().map(|file| self.multi_diff_file_height(file, side_by_side, line_height)).sum();
        let max = (total - input.view_height.get()).max(0.);
        let input = self.active_multi_diff_mut().expect("checked above");
        input.scroll_top = (input.scroll_top + added * line_height).clamp(0., max);
    }

    /// Asks for the outline of each file's modified model while the file hides unchanged regions (the
    /// diffEditorBreadcrumbs source of each file's diff editor), again once the model changed.
    pub(in crate::workbench) fn update_multi_diff_symbols(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.editors.active_tab().map(|tab| tab.model_id) else { return };
        let Some(input) = self.editors.multi_diffs.get(&id) else { return };
        let mut requests = Vec::new();
        for (index, file) in input.files.iter().enumerate().filter(|(_, file)| !file.unchanged.is_empty()) {
            let Some(model) = file.modified.as_ref().and_then(|side| self.editors.model(&side.scheme, &side.path)) else { continue };
            let version = model.text_model().version_id;
            if file.symbols_version != Some(version) {
                requests.push((index, version, self.outline_symbols(model)));
            }
        }
        for (index, version, outline) in requests {
            self.editors.multi_diffs.get_mut(&id).expect("found above").files[index].symbols_version = Some(version);
            cx.spawn(async move |workbench, cx| {
                let symbols = outline.await;
                let _ = workbench.update(cx, |workbench, cx| {
                    if let Some(file) = workbench.editors.multi_diffs.get_mut(&id).and_then(|input| input.files.get_mut(index)).filter(|file| file.symbols_version == Some(version)) {
                        file.symbols = symbols;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }
}

/// multiDiffEditorWithFileListWidget.ts 1.148.0: the diffs keep their minimum width only while the list keeps its own,
/// so in a narrow editor the diffs give up width first.
fn clamp_file_list_width(width: f32, body_width: f32) -> f32 {
    let diffs_minimum = MIN_DIFF_EDITOR_WIDTH.min(body_width - MIN_FILE_LIST_WIDTH).max(0.);
    width.min(body_width - diffs_minimum).max(MIN_FILE_LIST_WIDTH)
}

/// A side's URI, none for null.
fn side_of(uri: &Value) -> Result<Option<Side>, Value> {
    if uri.is_null() {
        return Ok(None);
    }
    let (scheme, path) = uri_parts(uri)?;
    Ok(Some(Side { scheme: scheme.to_string(), path }))
}

/// A side's room when `line` is its editor's last line.
fn room_after(editor: Option<&OpenEditor>, line: Option<usize>, room: f32) -> f32 {
    match (editor, line) {
        (Some(editor), Some(line)) if line + 1 == editor.document().lines.len() => room,
        _ => 0.,
    }
}

/// Where a side's editor draws each of its `count` lines below the file's header, None for a hidden one; inline the
/// deleted lines are the modified editor's view zones.
fn side_line_tops(rows: &[Row], side: ZoneSide, count: usize, line_height: f32, placeholder_height: f32) -> Vec<Option<f32>> {
    let mut tops = vec![None; count];
    let mut top = 0.;
    for row in rows {
        if let Row::Line { original, modified } = *row {
            let line = match side {
                ZoneSide::Original => original,
                ZoneSide::Modified => modified,
            };
            if let Some(line) = line {
                tops[line] = Some(top);
            }
        }
        top += row.height(line_height, placeholder_height);
    }
    tops
}

/// A file side's code area: its floating comment widgets' host, the editor's top in the list and its left, the
/// gutter's width and the bottom of the last line in the editor.
pub(in crate::workbench) struct MultiDiffFloatingHost {
    pub(in crate::workbench) host: FloatingHost,
    file: usize,
    side: ZoneSide,
    top: f32,
    left: f32,
    content_left: f32,
    content_bottom: f32,
}

/// editorCommands.ts `_workbench.openMultiDiffEditor` `reveal`: the modified URI and the 1-based range.
fn reveal_of(options: &Value) -> (Value, Option<diff::Range>) {
    let range = &options["reveal"]["range"];
    let number = |key: &str| range[key].as_u64().map(|value| value.max(1) as usize);
    let range = (|| Some(diff::Range::new(number("startLineNumber")?, number("startColumn")?, number("endLineNumber")?, number("endColumn")?)))();
    (options["reveal"]["modifiedUri"].clone(), range)
}

fn rows_height(rows: &[Row], line_height: f32, placeholder_height: f32) -> f32 {
    rows.iter().map(|row| row.height(line_height, placeholder_height)).sum()
}

#[cfg(test)]
mod tests;

fn now_millis() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis())
}

/// multiDiffEditorLayoutDebug.ts `createJsonPatch`: arrays of another length and values of another kind are replaced
/// whole, objects and arrays of one length patched per key or index; `path` is the JSON pointer of the pair.
fn json_patch(previous: &Value, next: &Value, path: &str) -> Vec<Value> {
    if previous == next {
        return Vec::new();
    }
    let pointer = |key: &str| format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
    match (previous, next) {
        (Value::Array(previous), Value::Array(next)) if previous.len() == next.len() => {
            let mut operations = Vec::new();
            for (index, (previous, next)) in previous.iter().zip(next).enumerate() {
                operations.extend(json_patch(previous, next, &pointer(&index.to_string())));
            }
            operations
        }
        (Value::Object(previous), Value::Object(next)) => {
            let mut operations = Vec::new();
            for key in previous.keys().filter(|key| !next.contains_key(*key)) {
                operations.push(json!({ "op": "remove", "path": pointer(key) }));
            }
            for (key, value) in next {
                match previous.get(key) {
                    None => operations.push(json!({ "op": "add", "path": pointer(key), "value": value })),
                    Some(previous) => operations.extend(json_patch(previous, value, &pointer(key))),
                }
            }
            operations
        }
        _ => vec![json!({ "op": "replace", "path": path, "value": next })],
    }
}

/// `getItemUri`'s path of each file: its modified side's, else its original's.
fn file_paths(files: &[FileDiff]) -> Vec<PathBuf> {
    files.iter().map(|file| file.label_side().map(|side| split_query(&side.scheme, &side.path).0.to_path_buf()).unwrap_or_default()).collect()
}

fn row_depth(row: &TreeRow) -> usize {
    match row {
        TreeRow::Folder { depth, .. } | TreeRow::Resource { depth, .. } => *depth,
    }
}

fn row_key(row: &TreeRow) -> FileListRow {
    match row {
        TreeRow::Folder { path, .. } => FileListRow::Folder(path.clone()),
        TreeRow::Resource { index, .. } => FileListRow::File(*index),
    }
}
