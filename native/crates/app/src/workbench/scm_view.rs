//! The Source Control view (scmViewPane.ts with scmInput.ts and activity.ts): the `MainThreadSCM` requests, the
//! repository's input box and action button, the resource groups with their resources and inline actions, the
//! `scm/title` actions, the activity bar badge and the status bar entries of the active repository.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui::{Bounds, ClickEvent, Context, Div, FocusHandle, MouseButton, MouseDownEvent, Rgba, Window, div, img, prelude::*, px};
use serde_json::{Value, json};

use super::Workbench;
use super::hover::{HoverContent, HoverOptions};
use super::input_box_view::{InputId, InputLook, InputView, WordWrap, input_preview_wheel};
use super::scm_tree::TreeRow;
use super::view_panes::{PaneContainer, SCM_CHANGES_VIEW, ViewPane};
use crate::commands::Outcome;
use crate::editor::TextDocument;
use crate::input_box::InputBox;
use crate::main_thread_status_bar::{StatusEntry, set_or_update_entry};
use crate::menus::{CommandIcon, MenuId};
use crate::scm::{Group, Provider, Resource, Scm, ScmChange};
use crate::workbench::host_requests::uri_parts;

/// scm.css: list rows are 22px.
pub(super) const ROW_HEIGHT: f32 = 22.;
/// The tree's indent per level (`workbench.tree.indent` 8) plus the twistie (16).
pub(super) const INDENT: f32 = 8.;
pub(super) const TWISTIE: f32 = 16.;

/// A row of the Changes view with its tree depth (abstractTree.ts, from 1), whether it is the selected one, and its
/// height; `None` for a row out of view, drawn as empty space of `height`.
struct ScmRow {
    depth: usize,
    selected: bool,
    height: f32,
    element: Option<gpui::AnyElement>,
}

/// The rows of the Changes view as they are built. listView.ts renders only the rows in view: rows outside `view`
/// take their place without being built, and the rows share one context per resource state, as a clone of the
/// workbench's keys per row made a frame of 540 resources take 125 ms.
struct ScmRows {
    rows: Vec<ScmRow>,
    /// Where the next row starts in the list.
    top: f32,
    /// The y-offset and height of the first selected row, even when out of view, so reveal scrolls without building
    /// offscreen rows.
    selected_span: Option<(f32, f32)>,
    view: std::ops::Range<f32>,
    base_context: crate::contextkey::KeyContext,
    contexts: HashMap<(u64, Option<u64>, Option<String>), Rc<crate::contextkey::KeyContext>>,
}

impl ScmRows {
    fn in_view(&self, height: f32) -> bool {
        self.top + height > self.view.start && self.top < self.view.end
    }

    fn next_row_in_view(&self) -> bool {
        self.in_view(ROW_HEIGHT)
    }

    fn push(&mut self, depth: usize, selected: bool, height: f32, element: gpui::AnyElement) {
        if selected && self.selected_span.is_none() {
            self.selected_span = Some((self.top, height));
        }
        self.rows.push(ScmRow { depth, selected, height, element: Some(element) });
        self.top += height;
    }

    fn push_out_of_view(&mut self, depth: usize, selected: bool, height: f32) {
        if selected && self.selected_span.is_none() {
            self.selected_span = Some((self.top, height));
        }
        self.rows.push(ScmRow { depth, selected, height, element: None });
        self.top += height;
    }

    fn context(&mut self, provider: &Provider, group: Option<&Group>, resource: Option<&Resource>) -> Rc<crate::contextkey::KeyContext> {
        let key = (provider.handle, group.map(|group| group.handle), resource.and_then(|resource| resource.context_value.clone()));
        let base = &self.base_context;
        self.contexts
            .entry(key)
            .or_insert_with(|| {
                let mut context = base.clone();
                insert_scm_context(&mut context, provider, group, resource);
                Rc::new(context)
            })
            .clone()
    }
}

/// Settings read once per frame in `scm_changes_pane` so per-repository and per-group loops do not re-lock settings
/// or workspace storage.
struct ScmFrameConfig {
    view_mode: super::scm_tree::ScmViewMode,
    show_action_button: bool,
    tree_indent: f32,
    has_folder_icons: bool,
    input_line_height: f32,
    input_min_lines: f32,
    input_max_lines: f32,
    input_word_wrap: WordWrap,
}

impl ScmFrameConfig {
    /// scmInput.ts `SCMInputWidget.getContentHeight`: the value's wrapped rows with the editor's 2px top and bottom
    /// padding, grown from `scm.inputMinLineCount` lines up to `scm.inputMaxLineCount` (1 and 10, each clamped to 1..50).
    fn input_content_height(&self, row_count: usize) -> f32 {
        let content = row_count as f32 * self.input_line_height + 4.;
        // `clamp` of base/common/numbers.ts: the maximum wins over a larger minimum.
        content.max(self.input_min_lines * self.input_line_height + 4.).min(self.input_max_lines * self.input_line_height + 4.)
    }
}

/// listView.ts `reveal` for a variable-height list: the scroll top that brings `[top, top + height)` into view at the
/// nearest edge, or `None` when already in view.
pub(super) fn reveal_offset(top: f32, height: f32, total_height: f32, viewport: f32, scroll_top: f32) -> Option<f32> {
    let target = match (top < scroll_top, top + height > scroll_top + viewport) {
        (false, false) => return None,
        (true, _) => top,
        (false, true) => top + height - viewport,
    };
    Some(target.clamp(0., (total_height - viewport).max(0.)))
}

/// scmViewService.ts `ISCMViewServiceState` but its sort key: the repositories by `getProviderStorageKey` and the
/// shown ones by their index there.
struct PreviousState {
    all: Vec<String>,
    visible: Vec<i64>,
}

const VISIBLE_REPOSITORIES_KEY: &str = "scm:view:visibleRepositories";

/// scmViewService.ts `compareRepositoryRootPaths`: segment by segment, so a repository comes right before the ones
/// nested in it.
fn compare_repository_root_paths(one: &str, other: &str) -> std::cmp::Ordering {
    let (one, other): (Vec<&str>, Vec<&str>) = (one.split('/').collect(), other.split('/').collect());
    for (one, other) in one.iter().zip(&other) {
        let order = crate::explorer::compare_file_names(one, other);
        if order.is_ne() {
            return order;
        }
    }
    one.len().cmp(&other.len())
}

/// `getProviderStorageKey`.
fn scm_provider_storage_key(provider: &Provider) -> String {
    match provider.root_uri.is_null() {
        true => format!("{}:{}", provider.id, provider.label),
        false => format!("{}:{}:{}", provider.id, provider.label, crate::debug::uri_string(&provider.root_uri)),
    }
}

/// The view's state besides the model.
pub struct ScmView {
    pub model: Scm,
    pub input: InputBox,
    pub input_view: InputView,
    pub input_focus: FocusHandle,
    pub list_focus: FocusHandle,
    /// The input box models of the source controls (`inputBoxDocumentUri`), by provider handle.
    input_models: HashMap<u64, (String, std::path::PathBuf)>,
    /// The scroll tops of the inputs drawn as previews, by provider handle.
    preview_scroll_tops: std::cell::RefCell<HashMap<u64, Rc<std::cell::Cell<f32>>>>,
    /// Collapsed groups, by provider and group handle.
    collapsed: HashSet<(u64, u64)>,
    /// The selected row: provider, group, resource handle (`None` for the group row).
    pub selected: Option<(u64, u64, Option<u64>)>,
    /// The Changes view row under the pointer, so its inline actions render only while hovered (`scm.css .actions
    /// display: none` until `:hover`).
    pub(super) hovered_row: Option<gpui::SharedString>,
    /// The handle the input box shows, so a provider switch reloads it.
    shown_input: Option<u64>,
    /// Collapsed tree-mode folders: provider, group and the folder relative to the root.
    pub(super) collapsed_folders: HashSet<(u64, u64, std::path::PathBuf)>,
    /// scmViewService.ts: the focused repository, whose input the input box edits.
    pub(super) focused: Option<u64>,
    /// `activeRepository`: the last changed of the active editor's repository and the focused one.
    active: Option<u64>,
    /// The active editor the active repository last followed.
    active_editor: Option<(String, std::path::PathBuf)>,
    /// Collapsed repository rows, by provider handle.
    pub(super) collapsed_repositories: HashSet<u64>,
    /// scmViewService.ts `visibleRepositories`: the selected repositories by `selectionIndex`, hidden ones included.
    pub(super) visible: Vec<u64>,
    /// `toggleSortKey`: the Repositories view's sort key once picked, else `scm.repositories.sortOrder`'s.
    pub(super) sort_key: Option<&'static str>,
    /// `didFinishLoadingRepositories`, and the debounced `eventuallyFinishLoading` that sets it.
    pub(super) finished_loading: bool,
    finish_loading: Option<gpui::Task<()>>,
    previous_state: Option<PreviousState>,
    did_select_repository: bool,
    pub(super) repositories: super::scm_repositories_view::RepositoriesView,
    pub(super) input_histories: super::scm_actions::InputHistories,
    /// `scm.autoReveal`: whether the Changes view drew since the last frame and as of the last frame, the active
    /// editor's resource and the shown repositories it last revealed for, and a selected row to scroll into view.
    changes_drawn: std::cell::Cell<bool>,
    changes_shown: bool,
    revealed_editor: Option<(String, std::path::PathBuf)>,
    revealed_repositories: Vec<u64>,
    reveal_selected: std::cell::Cell<bool>,
    /// The rows of each group, built when its resources or the view mode change rather than in every frame.
    pub(super) row_cache: std::cell::RefCell<super::scm_tree::RowCache>,
}

impl ScmView {
    pub fn new(cx: &mut gpui::App) -> Self {
        ScmView {
            model: Scm::default(),
            input: InputBox::default(),
            input_view: InputView::default(),
            input_focus: cx.focus_handle().tab_stop(true),
            list_focus: cx.focus_handle().tab_stop(true),
            input_models: HashMap::new(),
            preview_scroll_tops: Default::default(),
            collapsed: HashSet::new(),
            selected: None,
            hovered_row: None,
            shown_input: None,
            collapsed_folders: HashSet::new(),
            focused: None,
            active: None,
            active_editor: None,
            collapsed_repositories: HashSet::new(),
            visible: Vec::new(),
            sort_key: None,
            finished_loading: false,
            finish_loading: None,
            previous_state: None,
            did_select_repository: false,
            repositories: super::scm_repositories_view::RepositoriesView::new(cx),
            input_histories: Default::default(),
            changes_drawn: std::cell::Cell::new(false),
            changes_shown: false,
            revealed_editor: None,
            revealed_repositories: Vec::new(),
            reveal_selected: std::cell::Cell::new(false),
            row_cache: Default::default(),
        }
    }
}

impl Workbench {
    pub(in crate::workbench) fn register_scm_commands(&mut self) {
        self.commands.register("workbench.view.scm", |workbench, _, window, cx| {
            workbench.show_view_container(super::view_locations::SCM_CONTAINER, cx);
            workbench.focus_scm_input(window, cx);
            cx.notify();
            Outcome::done()
        });
        self.commands.register("scm.acceptInput", |workbench, _, window, cx| workbench.accept_scm_input(window, cx));
        self.commands.register("scm.clearInput", |workbench, _, window, cx| {
            workbench.edit_scm_input(|input| input.set_value(String::new()), window, cx);
            Outcome::done()
        });
        self.commands.register("scm.clearValidation", |workbench, _, _, cx| {
            if let Some(provider) = workbench.focused_scm_provider_mut() {
                provider.input.validation = None;
            }
            cx.notify();
            Outcome::done()
        });
    }

    /// One `MainThreadSCM` request.
    pub(crate) fn handle_scm_request(&mut self, method: &str, args: &[Value], window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        self.record_scm_input_value(method, args);
        if method == "$onDidChangeHistoryProviderHistoryItemRefs" {
            if let (Some(handle), Some(changes)) = (args.first().and_then(Value::as_u64), args.get(1)) {
                self.scm_history_item_refs_changed(handle, changes["silent"] == true, cx);
            }
            return Outcome::done();
        }
        if method == "$onDidChangeArtifacts" {
            if let Some(handle) = args.first().and_then(Value::as_u64) {
                self.refresh_scm_artifacts(handle, cx);
            }
            return Outcome::done();
        }
        let change = self.scm.model.apply(method, args);
        if method == "$onDidChangeHistoryProviderCurrentHistoryItemRefs"
            && let Some(handle) = args.first().and_then(Value::as_u64)
        {
            self.refresh_scm_artifacts(handle, cx);
        }
        // `artifactProvider` read by the view's repository autorun.
        if method == "$updateSourceControl"
            && let Some(handle) = args.first().and_then(Value::as_u64)
        {
            self.load_expanded_scm_artifacts(handle, cx);
        }
        let quick_diff_changed = matches!(method, "$registerSourceControl" | "$unregisterSourceControl" | "$spliceResourceStates")
            || (method == "$updateSourceControl"
                && args.get(1).and_then(Value::as_object).is_some_and(|features| {
                    ["hasQuickDiffProvider", "hasSecondaryQuickDiffProvider", "quickDiffLabel", "secondaryQuickDiffLabel"]
                        .iter()
                        .any(|key| features.contains_key(*key))
                }));
        if quick_diff_changed {
            self.quick_diffs.generation += 1;
        }
        match change {
            ScmChange::None => return Outcome::done(),
            ScmChange::Registered(handle) => self.scm_registered(handle, args.get(6).cloned().unwrap_or(Value::Null), cx),
            ScmChange::Changed => {}
        }
        if method == "$spliceResourceStates" {
            self.scm_group_resources_changed(cx);
        }
        let handle = args.first().and_then(Value::as_u64);
        if method == "$setInputBoxValue"
            && let Some(handle) = handle
        {
            let value = self.scm.model.provider(handle).map(|provider| provider.input.value.clone()).unwrap_or_default();
            self.sync_scm_input_model(handle, &value, cx);
            if self.focused_scm_provider().map(|provider| provider.handle) == Some(handle) {
                self.scm.input.set_value(value);
            }
        }
        if method == "$unregisterSourceControl"
            && let Some(handle) = handle
            && let Some((scheme, path)) = self.scm.input_models.remove(&handle)
            && let Some(index) = self.editors.models.iter().position(|model| model.document().is(&scheme, &path))
        {
            self.editors.models.remove(index);
            self.send_host_changes();
        }
        if method == "$unregisterSourceControl"
            && let Some(handle) = handle
        {
            self.scm.preview_scroll_tops.borrow_mut().remove(&handle);
            self.remove_scm_repository_view(handle, cx);
        }
        self.load_scm_input();
        self.refresh_scm_status_entries();
        let _ = window;
        cx.notify();
        Outcome::done()
    }

    /// `$registerSourceControl`: the input box's text model (`createModelReference` of `inputBoxDocumentUri`, which
    /// the host then sees as a document) and the selection the host hears of for the first repository.
    fn scm_registered(&mut self, handle: u64, input_uri: Value, cx: &mut Context<Self>) {
        self.eventually_finish_scm_loading(cx);
        if let Ok((scheme, path)) = uri_parts(&input_uri) {
            let document = TextDocument::from_text(scheme, &path, "", "utf8".into(), Some("scminput"), &self.languages, &self.settings.lock().unwrap());
            self.editors.open_model(document);
            self.scm.input_models.insert(handle, (scheme.to_string(), path));
            self.send_host_changes();
        }
        self.add_scm_repository_view(handle, cx);
        self.restore_scm_input(handle, cx);
        self.load_expanded_scm_artifacts(handle, cx);
    }

    /// scmViewService.ts `onDidAddRepository`: a repository registered, focused when nothing is.
    fn add_scm_repository_view(&mut self, handle: u64, cx: &mut Context<Self>) {
        self.eventually_finish_scm_loading(cx);
        let focus = self.show_added_scm_repository(handle);
        self.sync_scm_tree_selection();
        self.sync_scm_repository_menus();
        if focus && self.focused_scm_provider().is_none() {
            self.focus_scm_repository(Some(handle));
        }
    }

    /// scmViewService.ts `onDidRemoveRepository`: a repository unregistered. With none left shown the first
    /// repository shows, and the first shown repository takes the removed one's focus.
    fn remove_scm_repository_view(&mut self, handle: u64, cx: &mut Context<Self>) {
        self.eventually_finish_scm_loading(cx);
        self.scm.visible.retain(|visible| *visible != handle);
        if self.visible_scm_providers().is_empty() {
            self.scm.visible.extend(self.scm_repositories().first().map(|provider| provider.handle));
        }
        self.sync_scm_tree_selection();
        self.sync_scm_repository_menus();
        if self.scm.focused == Some(handle) {
            self.scm.focused = None;
            self.focus_scm_repository(self.visible_scm_providers().first().map(|provider| provider.handle));
        }
    }

    /// scmViewService.ts `onDidAddRepository`: until repositories finish loading, `previousState` picks the shown ones:
    /// a repository it lacks shows them all, the first one it showed replaces those shown so far, and once one it
    /// showed came, one it hid stays hidden. After that, one found later (a submodule) that it hid stays hidden too.
    /// Else it shows in `multiple` selection mode or as the first shown one. False when the focus stays as it is.
    fn show_added_scm_repository(&mut self, handle: u64) -> bool {
        let single = self.scm_single_selection();
        let key = self.scm.model.provider(handle).map(scm_provider_storage_key);
        if let Some(previous) = self.scm.previous_state.as_ref().filter(|_| self.scm.finished_loading && self.scm.did_select_repository && !self.scm.visible.is_empty()) {
            let index = previous.all.iter().position(|stored| Some(stored) == key.as_ref());
            if index.is_some_and(|index| !previous.visible.contains(&(index as i64))) {
                return false;
            }
        }
        if let Some(previous) = self.scm.previous_state.as_ref().filter(|_| !self.scm.finished_loading) {
            match previous.all.iter().position(|stored| Some(stored) == key.as_ref()) {
                None => {
                    if !single || self.scm.visible.is_empty() {
                        self.scm.visible = self.scm_repositories().iter().map(|provider| provider.handle).collect();
                    }
                    self.scm.did_select_repository = false;
                    return false;
                }
                Some(index) if !previous.visible.contains(&(index as i64)) => {
                    if self.scm.did_select_repository {
                        return false;
                    }
                }
                Some(_) => {
                    if !self.scm.did_select_repository {
                        self.scm.visible.clear();
                        self.scm.focused = None;
                        self.scm.did_select_repository = true;
                    }
                }
            }
        }
        if !single || self.scm.visible.is_empty() {
            self.scm.visible.push(handle);
        }
        true
    }

    /// `onWillSaveState`, once repositories finished loading: every repository and the shown ones by their index.
    pub(super) fn store_scm_view_state(&mut self) {
        if !self.scm.finished_loading {
            return;
        }
        let all: Vec<String> = self.scm_repositories().into_iter().map(scm_provider_storage_key).collect();
        let visible = self.visible_scm_providers().into_iter().map(|provider| {
            let key = scm_provider_storage_key(provider);
            all.iter().position(|stored| *stored == key).map_or(-1, |index| index as i64)
        });
        let mut state = PreviousState { visible: visible.collect(), all };
        let stored = json!({ "all": state.all, "visible": state.visible, "sortKey": self.scm_repository_sort_key() });
        self.workspace_storage.lock().unwrap().set(VISIBLE_REPOSITORIES_KEY, stored.to_string());
        // Repositories not found yet (submodules) keep their earlier visibility for when they come.
        if let Some(previous) = self.scm.previous_state.take() {
            for (index, key) in previous.all.iter().enumerate() {
                if state.all.contains(key) {
                    continue;
                }
                if previous.visible.contains(&(index as i64)) {
                    state.visible.push(state.all.len() as i64);
                }
                state.all.push(key.clone());
            }
        }
        self.scm.previous_state = Some(state);
    }

    /// The service's constructor: `previousState` with its sort key, in `single` selection mode one shown repository.
    pub(super) fn restore_scm_view_state(&mut self) {
        let stored = self.workspace_storage.lock().unwrap().get(VISIBLE_REPOSITORIES_KEY).and_then(|raw| serde_json::from_str::<Value>(raw).ok());
        let Some(stored) = stored else { return };
        let strings = |key: &str| stored[key].as_array().into_iter().flatten().filter_map(|value| value.as_str().map(String::from)).collect::<Vec<_>>();
        let mut visible: Vec<i64> = stored["visible"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
        if self.scm_single_selection() {
            visible.truncate(1);
        }
        self.scm.sort_key = match stored["sortKey"].as_str() {
            Some("name") => Some("name"),
            Some("path") => Some("path"),
            Some("discoveryTime") => Some("discoveryTime"),
            _ => None,
        };
        self.scm.previous_state = Some(PreviousState { all: strings("all"), visible });
    }

    /// `extensionService.onWillStop`: the shown repositories are kept for the extension host's next repositories,
    /// while per-session provider handles and view state are reset so restarted handles starting from 0 register cleanly.
    pub(super) fn scm_extension_host_stopping(&mut self) {
        self.store_scm_view_state();
        self.scm.finished_loading = false;
        self.scm.finish_loading = None;
        self.scm.did_select_repository = false;
        self.scm.visible.clear();
        self.scm.focused = None;
        self.scm.active = None;
        self.scm.shown_input = None;
        self.scm.preview_scroll_tops.borrow_mut().clear();
        self.scm.selected = None;
        self.scm.hovered_row = None;
        self.scm.collapsed.clear();
        self.scm.collapsed_folders.clear();
        self.scm.collapsed_repositories.clear();
        self.scm.revealed_repositories.clear();
        self.scm.row_cache.borrow_mut().retain(|_, _| false);
        self.scm.repositories.clear_session_state();
        for (_, (scheme, path)) in self.scm.input_models.drain() {
            self.editors.models.retain(|model| !model.document().is(&scheme, &path));
        }
    }

    /// scmViewService.ts `eventuallyFinishLoading` (`@debounce(5000)`): `didFinishLoadingRepositories` turns true 5 s
    /// after the last repository came or went, and the Repositories view then expands a lone repository.
    fn eventually_finish_scm_loading(&mut self, cx: &mut Context<Self>) {
        if self.scm.finished_loading {
            return;
        }
        self.scm.finish_loading = Some(cx.spawn(async move |workbench, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(5)).await;
            let _ = workbench.update(cx, |workbench, cx| {
                workbench.scm.finished_loading = true;
                if !workbench.scm.repositories.has_view_state {
                    workbench.expand_lone_scm_repository(cx);
                }
                cx.notify();
            });
        }));
    }

    /// scmViewService.ts `repositories`: every repository, in the sort key's order.
    pub(in crate::workbench) fn scm_repositories(&self) -> Vec<&Provider> {
        let mut providers: Vec<&Provider> = self.scm.model.providers.iter().collect();
        match self.scm_repository_sort_key() {
            "name" => providers.sort_by_key(|provider| self.scm_repository_name(provider)),
            "path" => providers.sort_by(|a, b| compare_repository_root_paths(a.root_uri["path"].as_str().unwrap_or_default(), b.root_uri["path"].as_str().unwrap_or_default())),
            _ => {}
        }
        providers
    }

    /// `visibleRepositories`: the selected repositories; sorted by discovery time they keep their selection order.
    pub(in crate::workbench) fn visible_scm_providers(&self) -> Vec<&Provider> {
        let repositories = self.scm_repositories();
        self.visible_scm_providers_from(&repositories)
    }

    fn visible_scm_providers_from<'a>(&self, repositories: &[&'a Provider]) -> Vec<&'a Provider> {
        let mut providers: Vec<&'a Provider> = repositories.iter().copied().filter(|provider| self.scm.visible.contains(&provider.handle)).collect();
        if self.scm_repository_sort_key() == "discoveryTime" {
            providers.sort_by_key(|provider| self.scm.visible.iter().position(|handle| *handle == provider.handle));
        }
        providers
    }

    /// `ISCMRepositorySortKey`: the picked one, else `getViewSortOrder`.
    pub(super) fn scm_repository_sort_key(&self) -> &'static str {
        self.scm.sort_key.unwrap_or_else(|| match self.setting("scm.repositories.sortOrder").as_str() {
            Some("name") => "name",
            Some("path") => "path",
            _ => "discoveryTime",
        })
    }

    pub(super) fn scm_single_selection(&self) -> bool {
        self.setting("scm.repositories.selectionMode") == json!("single")
    }

    /// The `visibleRepositories` setter: a focused repository no longer shown hands the focus to the first shown one.
    pub(super) fn set_visible_scm_repositories(&mut self, handles: Vec<u64>) {
        // scmRepositoriesViewPane.ts `updateTreeSelection`: a change from outside the tree moves its focus to the
        // shown repository.
        if self.scm.visible != handles {
            self.scm.repositories.focused = None;
        }
        self.scm.visible = handles;
        self.sync_scm_tree_selection();
        if self.scm.focused.is_some_and(|focused| !self.scm.visible.contains(&focused)) {
            self.scm.focused = None;
            let first = self.scm_repositories().into_iter().find(|provider| self.scm.visible.contains(&provider.handle));
            self.focus_scm_repository(first.map(|provider| provider.handle));
        }
    }

    /// The `scm.repositories.selectionMode` change: `single` keeps the first shown repository, `multiple` shows all.
    pub(super) fn scm_selection_mode_changed(&mut self) {
        let repositories: Vec<u64> = self.scm_repositories().iter().map(|provider| provider.handle).collect();
        let visible: Vec<u64> = self.visible_scm_providers().iter().map(|provider| provider.handle).collect();
        if self.scm_single_selection() && visible.len() > 1 {
            self.set_visible_scm_repositories(vec![visible[0]]);
        } else if !self.scm_single_selection() && repositories.len() > 1 {
            self.set_visible_scm_repositories(repositories);
        }
    }

    /// scmViewService.ts `focus`: the focused repository's input is the one the input box edits, the host hears of it
    /// (mainThreadSCM.ts `onDidFocusRepository`) and it becomes the active repository.
    pub(super) fn focus_scm_repository(&mut self, handle: Option<u64>) {
        if self.scm.focused == handle || handle.is_some_and(|handle| !self.scm.visible.contains(&handle)) {
            return;
        }
        self.scm.focused = handle;
        self.scm.active = handle;
        self.host.send("ExtHostSCM", "$setSelectedSourceControl", vec![json!(handle)]);
        self.load_scm_input();
        self.refresh_scm_status_entries();
    }

    /// mainThreadSCM.ts `name`: the workspace folder's name when the root is one, else the root's base name, else
    /// the label.
    pub(super) fn scm_repository_name(&self, provider: &Provider) -> String {
        let Ok((_, root)) = super::host_requests::uri_parts(&provider.root_uri) else { return provider.label.clone() };
        let root = root.as_path();
        if let Some(folder) = self.workspace().and_then(|workspace| workspace.folder_of_resource(provider.root_uri["scheme"].as_str().unwrap_or("file"), root)).filter(|folder| folder.fs_path() == root) {
            return folder.name.clone();
        }
        root.file_name().map_or_else(|| provider.label.clone(), |name| name.to_string_lossy().into_owned())
    }

    /// scmRepositoryRenderer.ts: the provider label for repositories at one root, else labels.ts `shorten` of the
    /// parent folders of the same-named ones.
    pub(super) fn scm_repository_description(&self, repositories: &[&Provider], provider: &Provider) -> Option<String> {
        let root = provider.root_uri["path"].as_str()?;
        if repositories.iter().filter(|other| other.root_uri["path"].as_str() == Some(root)).count() > 1 {
            return Some(provider.label.clone());
        }
        let own_name = self.scm_repository_name(provider);
        let same_name: Vec<_> = repositories.iter().filter(|other| other.root_uri["path"].is_string() && self.scm_repository_name(other) == own_name).collect();
        if same_name.len() < 2 {
            return None;
        }
        let parents: Vec<_> = same_name.iter().map(|other| super::host_requests::uri_parts(&other.root_uri).map(|(_, path)| path).unwrap_or_default().parent().map(|parent| crate::quick_input::path_label(parent, self.workspace())).unwrap_or_default()).collect();
        let position = same_name.iter().position(|other| other.handle == provider.handle)?;
        Some(crate::quick_input::shorten(&parents).swap_remove(position))
    }

    pub(super) fn focused_scm_provider(&self) -> Option<&Provider> {
        self.scm.focused.and_then(|handle| self.scm.model.provider(handle))
    }

    fn focused_scm_provider_mut(&mut self) -> Option<&mut Provider> {
        self.scm.focused.and_then(|handle| self.scm.model.provider_mut(handle))
    }

    /// scmViewService.ts `activeRepository`: the repository of the active editor or the focused one, whichever
    /// changed last.
    pub(in crate::workbench) fn active_scm_provider(&self) -> Option<&Provider> {
        self.scm.active.and_then(|handle| self.scm.model.provider(handle)).or_else(|| self.focused_scm_provider())
    }

    /// `_activeEditorRepositoryObs`: a newly active editor inside a repository (`scmService.getRepository`, the
    /// deepest root holding it) makes that repository active.
    pub(in crate::workbench) fn follow_active_editor_repository(&mut self) {
        let Some(editor) = self.editors.active() else { return };
        let key = (editor.document().scheme.clone(), editor.document().path.clone());
        if self.scm.active_editor.as_ref() == Some(&key) {
            return;
        }
        let repository = self.scm_repository_of(&key.0, &key.1).map(|provider| provider.handle);
        self.scm.active_editor = Some(key);
        if repository.is_some() && repository != self.scm.active {
            self.scm.active = repository;
            self.refresh_scm_status_entries();
        }
    }

    /// scmViewPane.ts `revealActiveEditorResource` with `scm.autoReveal`, run each frame before the parts draw, while
    /// the Changes view drew in the frame before: a new active editor reveals its resource expanding its collapsed
    /// ancestors; the view shown again or a change of the shown repositories reveals it only where no collapsed
    /// ancestor hides it (#351225).
    pub(in crate::workbench) fn auto_reveal_scm_resource(&mut self) {
        // A part that kept its frame still shows the Changes view it drew.
        let shown = self.scm.changes_drawn.replace(false) || (self.scm.changes_shown && self.is_view_visible(super::view_panes::SCM_CHANGES_VIEW));
        let was_shown = std::mem::replace(&mut self.scm.changes_shown, shown);
        if !shown {
            return;
        }
        let editor_changed = !self.active_editor_scm_resource_is(self.scm.revealed_editor.as_ref());
        let repositories_changed = self.scm.visible != self.scm.revealed_repositories;
        if was_shown && !editor_changed && !repositories_changed {
            return;
        }
        let editor = self.active_editor_scm_resource();
        self.scm.revealed_editor = editor.clone();
        self.scm.revealed_repositories = self.scm.visible.clone();
        let Some(editor) = editor else { return };
        if self.setting("scm.autoReveal") == json!(false) {
            return;
        }
        self.reveal_scm_resource(&editor, was_shown && editor_changed);
    }

    /// `EditorResourceAccessor.getOriginalUri(activeEditor, { supportSideBySide: PRIMARY })`: a diff's modified side; a
    /// multi diff editor has none.
    fn active_editor_scm_resource(&self) -> Option<(String, std::path::PathBuf)> {
        if self.editors.active_multi_diff().is_some() {
            return None;
        }
        if let Some(diff) = self.editors.active_diff() {
            return Some((diff.modified.scheme.clone(), diff.modified.path.clone()));
        }
        let document = self.editors.pane_editor()?.document();
        Some((document.scheme.clone(), document.path.clone()))
    }

    /// `active_editor_scm_resource() == resource` without a copy, as it runs each frame.
    fn active_editor_scm_resource_is(&self, resource: Option<&(String, std::path::PathBuf)>) -> bool {
        let is = |scheme: &str, path: &std::path::Path| resource.is_some_and(|(other_scheme, other_path)| other_scheme == scheme && other_path == path);
        if self.editors.active_multi_diff().is_some() {
            return resource.is_none();
        }
        if let Some(diff) = self.editors.active_diff() {
            return is(&diff.modified.scheme, &diff.modified.path);
        }
        match self.editors.pane_editor() {
            Some(editor) => is(&editor.document().scheme, &editor.document().path),
            None => resource.is_none(),
        }
    }

    /// `revealResource`: the last group of a shown repository that lists the resource, by its source or, as a staged
    /// change's diff, its `multiDiffEditorModifiedUri` (#349972), gets it selected and scrolled into view;
    /// `expand_collapsed` expands the collapsed repository, group and folders above it, else such a resource is skipped.
    fn reveal_scm_resource(&mut self, uri: &(String, std::path::PathBuf), expand_collapsed: bool) {
        let matches = |resource: &Resource| {
            let is_uri = |value: &Value| uri_parts(value).is_ok_and(|(scheme, path)| scheme == uri.0 && path == uri.1);
            is_uri(&resource.uri) || resource.multi_diff_modified.as_ref().is_some_and(is_uri)
        };
        if let Some((provider, group, Some(resource))) = self.scm.selected
            && self.scm.model.provider(provider).and_then(|provider| provider.groups.iter().find(|other| other.handle == group)).and_then(|group| group.resources.iter().find(|other| other.handle == resource)).is_some_and(matches)
        {
            return;
        }
        let providers = self.visible_scm_providers();
        let show_repositories = providers.len() > 1 || self.setting("scm.alwaysShowRepositories") == json!(true);
        let tree = self.scm_tree_mode();
        let mut found = None;
        'providers: for provider in providers {
            for group in provider.groups.iter().rev() {
                let Some(resource) = group.resources.iter().find(|resource| matches(resource)) else { continue };
                let root = std::path::PathBuf::from(provider.root_uri["path"].as_str().unwrap_or_default());
                let path = std::path::PathBuf::from(resource.uri["path"].as_str().unwrap_or_default());
                let relative = path.strip_prefix(&root).unwrap_or(&path);
                let folders: Vec<_> = match tree {
                    true => self.scm.collapsed_folders.iter().filter(|(p, g, folder)| (*p, *g) == (provider.handle, group.handle) && relative != folder.as_path() && relative.starts_with(folder)).cloned().collect(),
                    false => Vec::new(),
                };
                let hidden = (show_repositories && self.scm.collapsed_repositories.contains(&provider.handle)) || self.scm.collapsed.contains(&(provider.handle, group.handle)) || !folders.is_empty();
                if hidden && !expand_collapsed {
                    continue;
                }
                found = Some(((provider.handle, group.handle, resource.handle), folders));
                break 'providers;
            }
        }
        let Some(((provider, group, resource), folders)) = found else { return };
        if show_repositories {
            self.scm.collapsed_repositories.remove(&provider);
        }
        self.scm.collapsed.remove(&(provider, group));
        for folder in folders {
            self.scm.collapsed_folders.remove(&folder);
        }
        self.scm.selected = Some((provider, group, Some(resource)));
        self.scm.reveal_selected.set(true);
    }

    /// `scmService.getRepository`: the deepest repository root holding the resource. The root is the extension host's
    /// `UriComponents`, compared as the model's path (`uri_parts`): on Windows a `file` root's path is `/c:/...`.
    fn scm_repository_of(&self, scheme: &str, path: &std::path::Path) -> Option<&Provider> {
        self.scm
            .model
            .providers
            .iter()
            .filter_map(|provider| uri_parts(&provider.root_uri).ok().filter(|(root_scheme, root)| *root_scheme == scheme && path.starts_with(root)).map(|(_, root)| (provider, root)))
            .max_by_key(|(_, root)| root.as_os_str().len())
            .map(|(provider, _)| provider)
    }

    /// activity.ts `SCMActiveResourceContextKeyController`: the active editor's repository and whether one of its
    /// groups lists the editor's resource.
    fn scm_active_resource_context(&self, context: &mut crate::contextkey::KeyContext) {
        let Some(document) = self.editors.pane_editor().map(|editor| editor.document()) else { return };
        let Some(provider) = self.scm_repository_of(&document.scheme, &document.path) else { return };
        // `key_context` is a hot path (docs/performance.md): only a resource with the editor's file name pays for
        // `uri_parts`, which turns a Windows `/c:/...` path into the model's `C:\...`. A non-file model's name keeps
        // its URI's `?query` and `#fragment` (`uri_parts`), so the URI's last segment only has to start it.
        let name = document.path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let is_resource = |resource: &Resource| {
            resource.uri["path"].as_str().and_then(|path| path.rsplit('/').next()).is_some_and(|segment| name.starts_with(segment))
                && uri_parts(&resource.uri).is_ok_and(|(scheme, path)| scheme == document.scheme && path == document.path)
        };
        let has_changes = provider.groups.iter().any(|group| group.resources.iter().any(is_resource));
        context.insert("scmActiveResourceHasChanges".into(), json!(has_changes));
        // mainThreadSCM.ts `MainThreadSCMProvider.id`, not the extension's `id`.
        context.insert("scmActiveResourceRepository".into(), json!(format!("scm{}", provider.handle)));
    }

    /// activity.ts `_updateStatusBar`: the active repository's `statusBarCommands` as `status.scm.<index>` entries.
    pub(super) fn refresh_scm_status_entries(&mut self) {
        self.status_entries.retain(|entry| !entry.entry_id.starts_with("status.scm."));
        let Some(provider) = self.active_scm_provider() else { return };
        let root = provider.root_uri["path"].as_str().map(|path| path.rsplit('/').next().unwrap_or_default().to_string());
        let label = match root {
            Some(root) => format!("{root} ({})", provider.label),
            None => provider.label.clone(),
        };
        let entries: Vec<StatusEntry> = provider
            .status_bar_commands
            .iter()
            .enumerate()
            .map(|(index, command)| {
                let tooltip = match command["tooltip"].as_str() {
                    Some(tooltip) => format!("{label} - {tooltip}"),
                    None => label.clone(),
                };
                StatusEntry {
                    entry_id: format!("status.scm.{index}"),
                    extension_id: None,
                    id: format!("status.scm.{index}"),
                    name: crate::nls::localize_key(Some("vs/workbench/contrib/scm/browser/activity#status.scm"), "Source Control").into_owned(),
                    text: command["title"].as_str().unwrap_or_default().to_string(),
                    tooltip: Some(Value::String(tooltip)),
                    // activity.ts `command.id ? command : undefined`: Git empties the id while a sync runs.
                    command: command["id"].as_str().filter(|id| !id.is_empty()).map(|id| json!({ "id": id, "arguments": command["arguments"] })),
                    color: None,
                    background_color: None,
                    kind: None,
                    align_left: true,
                    // The first entry at 10000, each next one right after the one before it (compact).
                    priority: 10000. - index as f64 * 1e-6,
                    secondary: 0,
                    show_progress: false,
                }
            })
            .collect();
        for entry in entries {
            set_or_update_entry(&mut self.status_entries, entry);
        }
    }

    /// activity.ts: the badge of the Source Control view, `scm.countBadge` `all` (default, every repository, selected
    /// or not), `focused` or `off`.
    pub(in crate::workbench) fn scm_badge(&self) -> u64 {
        match self.setting("scm.countBadge").as_str().unwrap_or("all") {
            "off" => 0,
            "focused" => self.active_scm_provider().map_or(0, Provider::count),
            _ => self.scm.model.providers.iter().map(Provider::count).sum(),
        }
    }

    pub(super) fn focus_scm_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = self.scm.input_focus.clone();
        window.focus(&focus, cx);
        self.blink_caret(InputId::ScmInput, window, cx);
    }

    /// scmInput.ts: an edit of the input box sets the repository's input, which the host hears.
    pub(in crate::workbench) fn edit_scm_input(&mut self, edit: impl FnOnce(&mut InputBox), window: &mut Window, cx: &mut Context<Self>) {
        let selection = self.scm.input.selection;
        edit(&mut self.scm.input);
        let _ = window;
        let Some(handle) = self.scm.focused else { return };
        let Some(provider) = self.scm.model.provider_mut(handle) else { return };
        if provider.input.value == self.scm.input.value {
            if selection != self.scm.input.selection && self.scm.input_view.reveal_caret() {
                cx.notify();
            }
            return;
        }
        let value = self.scm.input.value.clone();
        provider.input.value = value.clone();
        provider.input.validation = None;
        self.host.send("ExtHostSCM", "$onInputBoxValueChange", vec![json!(handle), json!(value)]);
        self.sync_scm_input_model(handle, &value, cx);
        cx.notify();
    }

    /// The input boxes' text models, which live as long as their source control.
    pub(super) fn scm_input_models(&self) -> Vec<(String, std::path::PathBuf)> {
        self.scm.input_models.values().cloned().collect()
    }

    /// The text model of the input box shown, whose indentation its snippets take.
    pub(super) fn shown_scm_input_model(&self) -> Option<&crate::editor::OpenEditor> {
        let (scheme, path) = self.scm.shown_input.and_then(|handle| self.scm.input_models.get(&handle))?;
        self.editors.model(scheme, path)
    }

    pub(super) fn sync_scm_input_model(&mut self, handle: u64, value: &str, cx: &mut Context<Self>) {
        if self.scm.focused == Some(handle) {
            self.scm.input_view.reveal_caret();
        }
        let Some((scheme, path)) = self.scm.input_models.get(&handle).cloned() else { return };
        self.replace_model_text(&scheme, &path, value.to_string(), true, cx);
    }

    /// `scm.acceptInput`: the provider's `acceptInputCommand` with its arguments.
    fn accept_scm_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(command) = self.focused_scm_provider().and_then(|provider| provider.accept_input_command.clone()) else { return Outcome::done() };
        self.run_dto_command(&command, window, cx)
    }

    /// Runs an `ICommandDto` (`{ id, arguments }`).
    fn run_dto_command(&mut self, command: &Value, window: &mut Window, cx: &mut Context<Self>) -> Outcome {
        let Some(id) = command["id"].as_str().map(str::to_string) else { return Outcome::done() };
        let args = command["arguments"].as_array().cloned().unwrap_or_default();
        self.execute_command(&id, args, window, cx)
    }

    /// The context keys of a resource or group row (`scmProvider`, `scmProviderRootUri`, `scmProviderHasRootUri`,
    /// `scmResourceGroup`, `scmResourceState`), on top of the workbench's.
    pub(super) fn scm_context(&self, provider: &Provider, group: Option<&Group>, resource: Option<&Resource>, window: &Window) -> crate::contextkey::KeyContext {
        Self::scm_context_from(&self.key_context(window), provider, group, resource)
    }

    /// The context keys of a resource or group row on top of an already built workbench `base` context.
    pub(super) fn scm_context_from(base: &crate::contextkey::KeyContext, provider: &Provider, group: Option<&Group>, resource: Option<&Resource>) -> crate::contextkey::KeyContext {
        let mut context = base.clone();
        insert_scm_context(&mut context, provider, group, resource);
        context
    }

    /// The context keys of a repository's own menus, `scm/sourceControl` and `scm/repository`: `scm_context_from` with
    /// the provider's `contextValue` as `scmProviderContext`, unset without one (menus.ts `getRepositoryContextMenu`
    /// and `getRepositoryMenu`; the title, group and resource menus do not get the key).
    pub(super) fn scm_repository_context_from(base: &crate::contextkey::KeyContext, provider: &Provider) -> crate::contextkey::KeyContext {
        let mut context = Self::scm_context_from(base, provider, None, None);
        if let Some(value) = &provider.context_value {
            context.insert("scmProviderContext".into(), json!(value));
        }
        context
    }

    /// The key context while the view has focus: the repository and the input's state.
    pub(in crate::workbench) fn scm_key_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        self.scm_active_resource_context(context);
        let Some(provider) = self.active_scm_provider() else { return };
        context.insert("scm.providerCount".into(), json!(self.scm.model.providers.len()));
        if self.scm.input_focus.is_focused(window) {
            context.insert("scmRepository".into(), json!(true));
            context.insert("scmInputHasValidationMessage".into(), json!(provider.input.validation.is_some()));
            // scmInput.ts: the caret at line 1 column 1, or at the end of the last line.
            context.insert("scmInputIsInFirstPosition".into(), json!(self.scm.input.selection.1 == 0));
            context.insert("scmInputIsInLastPosition".into(), json!(self.scm.input.selection.1 == self.scm.input.len()));
        }
        if self.side_bar_view == super::search_view::SideBarView::Scm {
            context.insert("activeViewlet".into(), json!("workbench.view.scm"));
        }
        self.scm_repositories_list_context(window, context);
    }

    /// The `ISCMResource` argument a resource menu action gets, as `MainThreadSCMResource.toJSON`.
    pub(super) fn resource_arg(provider: &Provider, group: &Group, resource: &Resource) -> Value {
        json!({ "$mid": 3, "sourceControlHandle": provider.handle, "groupHandle": group.handle, "handle": resource.handle })
    }

    fn group_arg(provider: &Provider, group: &Group) -> Value {
        json!({ "$mid": 4, "sourceControlHandle": provider.handle, "groupHandle": group.handle })
    }

    pub(super) fn provider_arg(provider: &Provider) -> Value {
        json!({ "$mid": 5, "handle": provider.handle })
    }

    /// The Source Control container: the Changes pane, the Graph pane while the active repository has a history
    /// provider, then the contributed views. Several repositories, or `scm.alwaysShowRepositories`, show a row per
    /// repository with its children below it (scmViewPane.ts `SCMTreeDataSource.getChildren`).
    pub(in crate::workbench) fn scm_side_bar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let laid_out = self.scm_panes.view.as_ref().is_some_and(|view| view.ids().contains(&super::view_panes::SCM_REPOSITORIES_VIEW));
        let mut panes: Vec<ViewPane> = laid_out.then(|| self.scm_repositories_pane(window, cx)).into_iter().collect();
        panes.push(self.scm_changes_pane(window, cx));
        panes.extend(self.active_scm_provider().filter(|provider| provider.has_history_provider).map(|provider| self.scm_graph_pane(provider, window, cx)));
        self.view_pane_container(PaneContainer::Scm, "Source Control", panes, window, cx).child(div().h(px(5.)).flex_none())
    }

    pub(in crate::workbench) fn scm_changes_pane(&self, window: &Window, cx: &mut Context<Self>) -> ViewPane {
        // `auto_reveal_scm_resource` sees the view shown in the next frame of the workbench.
        self.scm.changes_drawn.set(true);
        if !self.scm.changes_shown {
            let workbench = cx.entity_id();
            cx.defer(move |cx| cx.notify(workbench));
        }
        let foreground = self.foreground_or("sideBarSectionHeader.foreground");
        let repositories = self.scm_repositories();
        let providers = self.visible_scm_providers_from(&repositories);
        let show_repositories = providers.len() > 1 || self.setting("scm.alwaysShowRepositories") == json!(true);
        let base_context = self.key_context(window);
        // `updateScmProviderContextKeys` and `getActionsContext`: the title sees a repository only when it is the only row.
        let (mut context, args) = match (show_repositories, providers.first()) {
            (false, Some(provider)) => (Self::scm_context_from(&base_context, provider, None, None), vec![Self::provider_arg(provider)]),
            _ => (base_context.clone(), Vec::new()),
        };
        self.scm_view_context(&mut context);
        // paneview.css: a header action is its 20px label and a 4px margin, 24px apart as these 22px buttons 2px apart.
        let inline = self.inline_actions(MenuId::ScmTitle, Some(SCM_CHANGES_VIEW), &context, args.clone(), foreground, cx).gap(px(2.));
        let more = self.scm_more_actions(context, args, foreground, cx);
        let actions = div().flex().items_center().gap(px(2.)).child(inline).child(self.action_bar_item(SCM_CHANGES_VIEW, "more", more, cx));
        let show_actions = self.scm.input_focus.is_focused(window) || self.scm.list_focus.is_focused(window);
        // scmViewPane.ts: no repository shows the view's welcome content.
        let body = match providers.is_empty() {
            true => div().flex().flex_col().children(self.view_welcome(super::views_welcome::SCM_VIEW, window, cx)).into_any_element(),
            false => {
                let handle = self.scrollable_handle("scm-list");
                // shortcut: the input rows count 34px without their validation message, which the margin above the view
                // makes up for; measure the input rows if a longer one shows.
                let view = self.list_view_range("scm-list", window);
                let frame = self.scm_frame_config();
                let mut rows = ScmRows { rows: Vec::new(), top: 0., selected_span: None, view, base_context, contexts: HashMap::new() };
                for provider in &providers {
                    if show_repositories {
                        if rows.next_row_in_view() {
                            let context = rows.context(provider, None, None);
                            rows.push(1, false, ROW_HEIGHT, self.scm_repository_row(provider, &repositories, providers.len(), context, cx).into_any_element());
                        } else {
                            rows.push_out_of_view(1, false, ROW_HEIGHT);
                        }
                        if self.scm.collapsed_repositories.contains(&provider.handle) {
                            continue;
                        }
                    }
                    self.push_scm_repository_children(&mut rows, provider, providers.len(), usize::from(show_repositories), &frame, window, cx);
                }
                self.scm.row_cache.borrow_mut().retain(|provider, group| providers.iter().any(|shown| shown.handle == provider && shown.groups.iter().any(|candidate| candidate.handle == group)));
                let total_height = rows.top;
                let selected_span = rows.selected_span;
                if self.scm.reveal_selected.get() {
                    let viewport = f32::from(handle.bounds().size.height);
                    if viewport <= 0. {
                        window.request_animation_frame();
                    } else {
                        self.scm.reveal_selected.set(false);
                        if let Some((top, height)) = selected_span
                            && let Some(scroll_top) = reveal_offset(top, height, total_height, viewport, -f32::from(handle.offset().y))
                        {
                            handle.set_offset(gpui::point(px(0.), px(-scroll_top)));
                            window.request_animation_frame();
                        }
                    }
                }
                let rows = rows.rows;
                let depths = rows.iter().map(|row| row.depth).collect();
                let active: Vec<usize> = rows.iter().enumerate().filter(|(_, row)| row.selected).map(|(index, _)| index).collect();
                let group = gpui::SharedString::from("scm-list");
                let guides = self.tree_guides_in_group(group.clone(), depths, &active);
                let inset = self.pane_row_inset();
                let space = |height: f32| div().h(px(height)).flex_none();
                let mut children = Vec::new();
                let mut out_of_view = 0.;
                for (index, row) in rows.into_iter().enumerate() {
                    let Some(element) = row.element else {
                        out_of_view += row.height;
                        continue;
                    };
                    if out_of_view > 0. {
                        children.push(space(std::mem::take(&mut out_of_view)));
                    }
                    // modernUI padding.css: the rows sit `pane_row_inset` in from the pane's edges, the guides from the row.
                    children.push(div().relative().mx(px(inset)).child(element).children(guides.row(index, 0.)));
                }
                if out_of_view > 0. {
                    children.push(space(out_of_view));
                }
                self.scrollable("scm-list", None, div().id("scm-list").debug_selector(|| "scm-list".into()).group(group).track_focus(&self.scm.list_focus).children(children), cx).flex_1().into_any_element()
            }
        };
        ViewPane { id: SCM_CHANGES_VIEW, title: "Changes".into(), description: None, actions: Some(actions.into_any_element()), draws_more: true, show_actions, body }
    }

    fn scm_frame_config(&self) -> ScmFrameConfig {
        let lines = |key: &str, default: f32| self.setting(key).as_f64().map_or(default, |lines| lines.clamp(1., 50.) as f32);
        ScmFrameConfig {
            view_mode: self.scm_view_mode(),
            show_action_button: self.setting("scm.showActionButton") != json!(false),
            tree_indent: self.tree_indent(),
            has_folder_icons: self.file_icons.as_ref().is_some_and(crate::file_icons::FileIconTheme::has_folder_icons),
            input_line_height: self.scm_input_line_height(),
            input_min_lines: lines("scm.inputMinLineCount", 1.),
            input_max_lines: lines("scm.inputMaxLineCount", 10.),
            input_word_wrap: self.input_word_wrap(InputId::ScmInput),
        }
    }

    /// A repository's input, action button (`scm.showActionButton`) and groups; the groups show when some has
    /// changes, or for the only repository without an action button.
    fn push_scm_repository_children(&self, rows: &mut ScmRows, provider: &Provider, repository_count: usize, level: usize, frame: &ScmFrameConfig, window: &Window, cx: &mut Context<Self>) {
        if provider.input.visible {
            // scmViewPane.ts `InputRenderer.getHeight`: the input editor's content height and 10px around it.
            let content_height = frame.input_content_height(self.input_row_count(InputId::ScmInput, frame.input_word_wrap, &provider.input.value, window));
            let height = content_height + 10.;
            if rows.in_view(height) {
                rows.push(1 + level, false, height, self.scm_input_row(provider, level, content_height, frame, window, cx).into_any_element());
            } else {
                rows.push_out_of_view(1 + level, false, height);
            }
        }
        let button = provider.action_button.as_ref().filter(|button| button["command"].is_object() && frame.show_action_button);
        if let Some(button) = button {
            const ACTION_BUTTON_HEIGHT: f32 = 36.;
            if rows.in_view(ACTION_BUTTON_HEIGHT) {
                rows.push(1 + level, false, ACTION_BUTTON_HEIGHT, self.scm_action_button(provider.handle, button, level, frame.tree_indent, cx).into_any_element());
            } else {
                rows.push_out_of_view(1 + level, false, ACTION_BUTTON_HEIGHT);
            }
        }
        let has_some_changes = provider.groups.iter().any(|group| !group.resources.is_empty());
        if !has_some_changes && !(repository_count == 1 && button.is_none()) {
            return;
        }
        let root = super::host_requests::uri_parts(&provider.root_uri).map(|(_, path)| path).unwrap_or_default();
        let tree = frame.view_mode.tree;
        let list_focused = self.scm.list_focus.is_focused(window);
        for group in provider.groups.iter().filter(|group| !(group.hide_when_empty && group.resources.is_empty())) {
            let selected = self.scm.selected == Some((provider.handle, group.handle, None));
            if rows.next_row_in_view() {
                let context = rows.context(provider, Some(group), None);
                rows.push(1 + level, selected, ROW_HEIGHT, self.scm_group_row(provider, group, level, frame.tree_indent, context, window, cx).into_any_element());
            } else {
                rows.push_out_of_view(1 + level, selected, ROW_HEIGHT);
            }
            if self.scm.collapsed.contains(&(provider.handle, group.handle)) {
                continue;
            }
            let collapsed = |folder: &std::path::Path| self.scm.collapsed_folders.contains(&(provider.handle, group.handle, folder.to_path_buf()));
            let group_rows = self.scm_rows(provider.handle, group, &root, &frame.view_mode);
            for row in super::scm_tree::visible_rows(&group_rows, &collapsed) {
                match row {
                    TreeRow::Folder { depth, .. } if !rows.next_row_in_view() => rows.push_out_of_view(2 + level + *depth, false, ROW_HEIGHT),
                    TreeRow::Folder { path, label, depth } => {
                        let context = rows.context(provider, Some(group), None);
                        rows.push(2 + level + depth, false, ROW_HEIGHT, self.scm_folder_row(provider, group, path.clone(), label.clone(), *depth + level, frame.tree_indent, context, cx).into_any_element());
                    }
                    TreeRow::Resource { index, depth } => {
                        let resource = &group.resources[*index];
                        let selected = self.scm.selected == Some((provider.handle, group.handle, Some(resource.handle)));
                        let row_depth = 2 + level + if tree { *depth } else { 0 };
                        if !rows.next_row_in_view() {
                            rows.push_out_of_view(row_depth, selected, ROW_HEIGHT);
                            continue;
                        }
                        let context = rows.context(provider, Some(group), Some(resource));
                        rows.push(row_depth, selected, ROW_HEIGHT, self.scm_resource_row(provider, group, resource, tree.then_some(*depth), level, frame, list_focused, context, cx).into_any_element());
                    }
                }
            }
        }
    }

    /// A repository row of the Changes view: the twistie, then `scm_repository_parts` with `MenuId.SCMTitle`.
    fn scm_repository_row(&self, provider: &Provider, repositories: &[&Provider], repository_count: usize, context: Rc<crate::contextkey::KeyContext>, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let foreground = self.foreground_or("sideBar.foreground");
        let handle = provider.handle;
        let collapsed = self.scm.collapsed_repositories.contains(&handle);
        let selected = self.scm.focused == Some(handle) && repository_count > 1;
        div()
            .id(gpui::SharedString::from(format!("scm-repository-{handle}")))
            .debug_selector(move || format!("scm-repository-{handle}"))
            .h(px(ROW_HEIGHT))
            // abstractTree.ts depth 1: DefaultIndent (8) + twistie translateX(3px), and 3px after the 16px chevron.
            .pl(px(INDENT + 3.))
            .pr(px(8.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .cursor_pointer()
            .when(selected, |row| row.bg(self.color("list.inactiveSelectionBackground")))
            .when(!selected, |row| row.hover(|row| row.bg(self.color("list.hoverBackground"))))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, _, cx| {
                workbench.focus_scm_repository(Some(handle));
                if !workbench.scm.collapsed_repositories.remove(&handle) {
                    workbench.scm.collapsed_repositories.insert(handle);
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| workbench.show_scm_source_control_menu(handle, Vec::new(), event.position, window, cx)))
            .child(self.icon(if collapsed { "chevron-right" } else { "chevron-down" }, TWISTIE, 16., foreground).mr(px(3.)))
            .children(self.scm_repository_parts(provider, repositories, MenuId::ScmTitle, context, gpui::FontWeight::BOLD, foreground, cx))
    }

    /// scmRepositoryRenderer.ts `RepositoryRenderer`: the repository icon (`repo-selected` while shown among several),
    /// the name (`parent / name` in explorer mode) with a description telling same-named repositories apart,
    /// then the status bar commands and `menu`'s actions, and the count per `scm.providerCountBadge`.
    /// `context` is the provider's (`scm_context` without a group).
    pub(super) fn scm_repository_parts(&self, provider: &Provider, repositories: &[&Provider], menu: MenuId, context: Rc<crate::contextkey::KeyContext>, name_weight: gpui::FontWeight, foreground: Rgba, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        let handle = provider.handle;
        let icon = match provider.icon.as_deref() {
            Some(icon) if icon != "repo" => icon,
            _ if self.scm.visible.contains(&handle) && repositories.len() > 1 => "repo-selected",
            _ => "repo",
        };
        let parent = provider.parent.filter(|_| self.scm_explorer_enabled()).and_then(|parent| repositories.iter().find(|other| other.handle == parent));
        let name = match parent {
            Some(parent) => format!("{} / {}", self.scm_repository_name(parent), self.scm_repository_name(provider)),
            None => self.scm_repository_name(provider),
        };
        let root = super::host_requests::uri_parts(&provider.root_uri).ok().map(|(_, root)| root);
        let description = self.scm_repository_description(repositories, provider);
        let title = match root {
            Some(root) => format!("{}: {}", provider.label, crate::quick_input::path_label(&root, None)),
            None => provider.label.clone(),
        };
        let mut toolbar = div().flex().items_center().overflow_hidden();
        for (index, command) in provider.status_bar_commands.iter().enumerate() {
            let label = command["title"].as_str().unwrap_or_default().to_string();
            let tooltip = command["tooltip"].as_str().map_or_else(|| label.clone(), str::to_string);
            let command = command.clone();
            let id = gpui::SharedString::from(format!("scm-repository-status-{menu:?}-{handle}-{index}"));
            // util.ts `StatusBarActionViewItem`: each text run is a span, a flex item, so its outer whitespace
            // collapses; scm.css gives it 2px margin-left.
            let span = |text: &str| Some(text.trim()).filter(|text| !text.is_empty()).map(|text| div().ml(px(2.)).child(text.to_string()).into_any_element());
            let chars: Vec<char> = label.chars().collect();
            let mut parts = Vec::new();
            let mut text = String::new();
            let mut at = 0;
            let mut icon_index = 0usize;
            while at < chars.len() {
                if let Some((name, spin, length)) = super::quick_input_view::icon_spec_at(&chars[at..]) {
                    parts.extend(span(&std::mem::take(&mut text)));
                    let icon = if spin {
                        let animation_id = gpui::SharedString::from(format!("scm-repository-status-spin-{menu:?}-{handle}-{index}-{icon_index}"));
                        self.spinning_icon(&name, 16., 16., animation_id, |icon| icon.text_color(foreground))
                    } else {
                        self.icon(&name, 16., 16., foreground)
                    };
                    parts.push(icon.into_any_element());
                    icon_index += 1;
                    at += length;
                    continue;
                }
                text.push(chars[at]);
                at += 1;
            }
            parts.extend(span(&text));
            toolbar = toolbar.child(
                div()
                    .id(id.clone())
                    .ml(px(4.))
                    // modernUI: the action label's padding is 2px.
                    .px(px(2.))
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    // actionbar.css `.action-label`: 11px.
                    .text_size(px(11.))
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .hover(|action| action.bg(self.color("toolbar.hoverBackground")))
                    .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                        cx.stop_propagation();
                        drop(workbench.run_dto_command(&command, window, cx));
                    }))
                    .children(parts)
                    .child(self.hover_target(id.clone(), HoverContent::Text(tooltip), HoverOptions::mouse())),
            );
        }
        toolbar = toolbar.child(self.inline_actions(menu, None, &context, vec![Self::provider_arg(provider)], foreground, cx));
        // `connectPrimaryMenu`: the actions outside the primary group are the toolbar's "...".
        let primary = super::menu_hide::primary_group(menu);
        let secondary = self.with_hidden_toolbar_actions(menu, &context, crate::menus::menu_group_actions(&self.menus, menu, &*context, |group| group != primary));
        if !secondary.is_empty() {
            let more = self.icon("toolbar-more", 22., 16., foreground);
            let args = vec![Self::provider_arg(provider)];
            let more = more.id(gpui::SharedString::from(format!("scm-repository-more-{menu:?}-{handle}"))).debug_selector(move || format!("scm-repository-more-{menu:?}-{handle}"));
            let more = self.toolbar_context_menu(menu, None, &context, more, cx);
            toolbar = toolbar.child(
                more.rounded(px(4.))
                    .cursor_pointer()
                    .hover(|icon| icon.bg(self.color("toolbar.hoverBackground")))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            workbench.show_context_menu_actions(secondary.clone(), &context, Bounds::new(event.position, Default::default()), args.clone(), window, cx);
                        }),
                    )
                    .child(self.hover_target(
                        gpui::SharedString::from(format!("scm-repository-more-hover-{menu:?}-{handle}")),
                        HoverContent::Text(crate::nls::localize_key(Some("vs/base/browser/ui/toolbar/toolbar#moreActions"), "More Actions...").into_owned()),
                        HoverOptions::action_item(),
                    )),
            );
        }
        let count = provider.count();
        let show_count = match self.setting("scm.providerCountBadge").as_str() {
            Some("visible") => true,
            Some("auto") => count > 0,
            _ => false,
        };
        let badge = show_count.then(|| {
            div()
                .ml(px(4.))
                .min_w(px(18.))
                .h(px(18.))
                .px(px(5.))
                .rounded(px(11.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.))
                .bg(self.color("badge.background"))
                .text_color(self.color("badge.foreground"))
                .child(count.to_string())
        });
        let mut parts = vec![
            self.icon(icon, 18., 16., foreground).pr(px(2.)).into_any_element(),
            div().flex_none().min_w_0().overflow_hidden().whitespace_nowrap().font_weight(name_weight).child(name).into_any_element(),
        ];
        parts.extend(description.map(|description| div().ml(px(6.)).flex_none().whitespace_nowrap().text_size(px(12.)).opacity(0.7).child(description).into_any_element()));
        parts.push(div().flex_1().min_w(px(24.)).flex().justify_end().child(toolbar).into_any_element());
        parts.extend(badge.map(IntoElement::into_any_element));
        parts.push(self.hover_target(gpui::SharedString::from(format!("scm-repository-hover-{menu:?}-{handle}")), HoverContent::Text(title), HoverOptions::mouse()).into_any_element());
        parts
    }

    /// scmViewService.ts `explorerEnabledConfig`: `scm.repositories.explorer` in `single` selection mode.
    pub(super) fn scm_explorer_enabled(&self) -> bool {
        self.setting("scm.repositories.explorer") == json!(true) && self.scm_single_selection()
    }

    /// scmInput.ts `_getEditorFontSize`: `scm.inputFontSize`, the input editor's `fontSize`.
    pub(super) fn scm_input_font_size(&self) -> f32 {
        self.setting("scm.inputFontSize").as_f64().unwrap_or(13.) as f32
    }

    /// scmInput.ts `_getEditorLineHeight`: `scm.inputFontSize` times 1.5, rounded.
    pub(super) fn scm_input_line_height(&self) -> f32 {
        (self.scm_input_font_size() * 1.5).round()
    }

    /// The input box shows the active repository's input once, then keeps its own state while edited.
    pub(in crate::workbench) fn load_scm_input(&mut self) {
        let shown = self.focused_scm_provider().map(|provider| (provider.handle, provider.input.value.clone()));
        if shown.as_ref().map(|shown| shown.0) != self.scm.shown_input {
            self.scm.shown_input = shown.as_ref().map(|shown| shown.0);
            self.scm.input.set_value(shown.map(|shown| shown.1).unwrap_or_default());
            self.scm.input_view.reveal_caret();
        }
    }

    /// scmInput.ts `getPlaceholderText`: Git's sourceControl.ts already localized the template.
    fn scm_input_placeholder(&self, template: &str) -> String {
        if !template.contains("{0}") {
            return template.to_owned();
        }
        let binding = self.keybindings.resolver.lookup_primary_keybinding("scm.acceptInput", &self.context_keys);
        let label = binding.map(|item| crate::keybindings::label(&item.keybinding));
        template.replace("{0}", label.as_deref().unwrap_or(if cfg!(target_os = "macos") { "Cmd+Enter" } else { "Ctrl+Enter" }))
    }

    /// scmViewPane.ts `InputRenderer`: the input editor with its placeholder (`{0}` the commit key), 2px border radius
    /// and `input.*` colors, and the validation message under it.
    /// One input box edits the focused repository's input; another repository's input shows its value until a click
    /// focuses that repository.
    fn scm_input_row(&self, provider: &Provider, level: usize, content_height: f32, frame: &ScmFrameConfig, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let editing = self.scm.focused == Some(provider.handle);
        let focused = editing && self.scm.input_focus.is_focused(window);
        let placeholder = self.scm_input_placeholder(&provider.input.placeholder);
        let border = match (focused, &provider.input.validation) {
            (_, Some((_, 0))) => self.theme.color("inputValidation.errorBorder"),
            (_, Some((_, 1))) => self.theme.color("inputValidation.warningBorder"),
            (_, Some(_)) => self.theme.color("inputValidation.infoBorder"),
            (true, None) => self.theme.color("focusBorder"),
            (false, None) => self.theme.color("input.border"),
        };
        let look = InputLook { password: false, placeholder: Some(placeholder), focused };
        let input = match editing {
            true => self.input_text(InputId::ScmInput, look, cx).into_any_element(),
            // Another repository's input is a preview until clicked; it scrolls by itself as its editor does.
            false => {
                let line_height = px(frame.input_line_height);
                let line = |text: String| div().h(line_height).flex().items_center().whitespace_nowrap().child(text);
                let lines: Vec<_> = match provider.input.value.is_empty() {
                    true => vec![line(look.placeholder.unwrap_or_default()).text_color(self.color("input.placeholderForeground"))],
                    false => self.input_rows(InputId::ScmInput, frame.input_word_wrap, &provider.input.value, window).into_iter().map(|text| line(text.to_string())).collect(),
                };
                let max_scroll_top = (lines.len() as f32 * frame.input_line_height + 4. - content_height).max(0.);
                let scroll_top = self.scm.preview_scroll_tops.borrow_mut().entry(provider.handle).or_default().clone();
                scroll_top.set(scroll_top.get().min(max_scroll_top));
                let handle = provider.handle;
                let rows = div().debug_selector(move || format!("scm-input-preview-{handle}")).absolute().top(px(2. - scroll_top.get())).left_0().flex().flex_col().children(lines);
                div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .child(rows)
                    .when(max_scroll_top > 0., |preview| preview.child(input_preview_wheel(scroll_top, max_scroll_top)))
                    .into_any_element()
            }
        };
        // modernUI roundedCorners.css: 4px when the SCM view sits in the panel.
        let container = self.movable_view(SCM_CHANGES_VIEW).map_or(PaneContainer::Scm.container_id(), |view| self.view_container(&view));
        let in_panel = self.container_location(container) == super::layout::Part::Panel;
        let handle = provider.handle;
        let field = div()
            .debug_selector(move || format!("scm-input-field-{handle}"))
            // The editor's content height inside the 1px border.
            .h(px(content_height + 2.))
            .px(px(6.))
            // scmInput.ts sets the editor's `fontSize` from `scm.inputFontSize`, with the line height.
            .text_size(px(self.scm_input_font_size()))
            .flex()
            .items_start()
            .rounded(px(if in_panel { 4. } else { 2. }))
            .bg(self.color("input.background"))
            .text_color(self.color("input.foreground"))
            .border_1()
            .border_color(border.unwrap_or(gpui::transparent_black().into()))
            .cursor_text()
            .child(input);
        let validation = provider.input.validation.clone().filter(|_| focused).map(|(message, kind)| {
            let key = ["error", "warning", "info"][kind.min(2) as usize];
            div()
                .px(px(6.))
                .py(px(4.))
                .text_size(px(12.))
                .bg(self.color(&format!("inputValidation.{key}Background")))
                .text_color(self.foreground_or(&format!("inputValidation.{key}Foreground")))
                .child(message)
        });
        div()
            .id(gpui::SharedString::from(format!("scm-input-{handle}")))
            .pl(px(scm_control_inset(level, frame.tree_indent)))
            .pr(px(8.))
            .pt(px(4.))
            .pb(px(4.))
            .when(!editing, |row| {
                row.on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                    workbench.focus_scm_repository(Some(handle));
                    workbench.focus_scm_input(window, cx);
                    cx.notify();
                }))
            })
            .child(field)
            .children(validation)
    }

    /// scmViewPane.ts `ActionButtonRenderer`: the button with its title (`$(icon)` labels) and, with secondary
    /// commands, the dropdown part after a separator.
    fn scm_action_button(&self, handle: u64, button: &Value, level: usize, tree_indent: f32, cx: &mut Context<Self>) -> Div {
        let enabled = button["enabled"] != false;
        let foreground = self.color("button.foreground");
        let background = self.color("button.background");
        let command = button["command"].clone();
        let title = command["title"].as_str().unwrap_or_default().to_string();
        let label = self.button_label(&title, foreground);
        let main = div()
            .id(gpui::SharedString::from(format!("scm-action-button-{handle}")))
            .debug_selector(move || format!("scm-action-button-{handle}"))
            .flex_1()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .when(enabled, |main| main.cursor_pointer().hover(|main| main.bg(self.color("button.hoverBackground"))))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                if enabled {
                    drop(workbench.run_dto_command(&command, window, cx));
                }
            }))
            .child(label);
        let secondary = button["secondaryCommands"].as_array().filter(|groups| !groups.is_empty()).cloned();
        let dropdown = secondary.map(|groups| {
            let bounds = Rc::new(std::cell::Cell::new(Bounds::default()));
            let measured = bounds.clone();
            let chevron = self
                .icon("chevron-down", 26., 16., foreground)
                .id(gpui::SharedString::from(format!("scm-action-button-dropdown-{handle}")))
                .debug_selector(move || format!("scm-action-button-dropdown-{handle}"))
                .when(enabled, |chevron| chevron.cursor_pointer().hover(|chevron| chevron.bg(self.color("button.hoverBackground"))))
                .on_mouse_down(MouseButton::Left, stop_action_mouse_down)
                .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                    cx.stop_propagation();
                    if enabled {
                        workbench.show_scm_secondary_commands(&groups, bounds.get(), window, cx);
                    }
                }))
                .child(gpui::canvas(move |element_bounds, _, _| measured.set(element_bounds), |_, _, _, _| {}).absolute().size_full())
                // button.ts `ButtonWithDropdown`: the dropdown button's title, in `getDefaultHoverDelegate('element')`.
                .child(self.hover_target(
                    gpui::SharedString::from(format!("scm-action-button-dropdown-hover-{handle}")),
                    HoverContent::Text(crate::nls::localize_key(Some("vs/base/browser/ui/button/button#button dropdown more actions"), "More Actions...").into_owned()),
                    HoverOptions::element(),
                ));
            div().flex().h_full().items_center().child(div().w(px(1.)).h(px(16.)).bg(self.theme.color("button.separator").unwrap_or(foreground))).child(chevron)
        });
        // scmViewPane.ts `ListDelegate.getHeight`: the row is `DEFAULT_HEIGHT` 28 plus 8, the button centered in it.
        div()
            .h(px(36.))
            .flex_none()
            .flex()
            .items_center()
            .pl(px(scm_control_inset(level, tree_indent)))
            .pr(px(8.))
            .child(div().flex_1().h(px(26.)).flex().rounded(px(2.)).bg(background).text_color(foreground).when(!enabled, |button| button.opacity(0.4)).child(main).children(dropdown))
    }

    /// scmViewPane.ts `SCMActionButton.setButton`: `secondaryCommands` (`ICommandDto[][]`) as the dropdown's
    /// actions, a separator between groups, each running its command with its own arguments. Items get positional
    /// ids, as git's entries share `git.commit` and differ only in arguments.
    fn show_scm_secondary_commands(&mut self, groups: &[Value], anchor: Bounds<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let mut actions = Vec::new();
        let mut runs: HashMap<String, super::context_menu::ItemRun> = HashMap::new();
        for commands in groups.iter().filter_map(Value::as_array).filter(|commands| !commands.is_empty()) {
            for command in commands {
                let id = format!("scm-action-button-secondary-{}", runs.len());
                // menu.ts `MenuActionViewItem.updateLabel`: `stripIcons(this.action.label)`; the space it leaves
                // before the text collapses in the DOM, so it is trimmed here.
                let title = crate::command_palette::strip_icons(command["title"].as_str().unwrap_or_default()).trim().to_string();
                actions.push(crate::menus::MenuAction::Command { id: id.clone(), title, enabled: true, checked: false, alt: None });
                let command = command.clone();
                runs.insert(id, Rc::new(move |workbench: &mut Workbench, window: &mut Window, cx: &mut Context<Workbench>| super::keyboard::report_failure(workbench.run_dto_command(&command, window, cx), cx)));
            }
            actions.push(crate::menus::MenuAction::Separator);
        }
        actions.pop();
        let context = self.key_context(window);
        self.show_context_menu_actions(actions, &context, anchor, Vec::new(), window, cx);
        if let Some(menu) = self.context_menu.as_mut() {
            menu.item_runs = runs;
        }
    }

    /// scm.css `.actions`: `display: none` unless the row is hovered, selected with the list focused, or
    /// `scm.alwaysShowActions` is on. Hidden actions take no width, so the status letter or bubble keeps the shared
    /// 8px trailing gap; when shown the name truncates before the badge.
    pub(super) fn scm_inline_actions_row(&self, shown: bool, actions: Div) -> Option<Div> {
        (shown || self.setting("scm.alwaysShowActions") == json!(true)).then(|| div().flex_shrink_0().flex().child(actions))
    }

    /// Updates a row-hover slot and returns whether it changed.
    pub(super) fn set_row_hover<T: PartialEq>(slot: &mut Option<T>, key: T, entered: bool) -> bool {
        let next = if entered {
            Some(key)
        } else if slot.as_ref() == Some(&key) {
            None
        } else {
            return false;
        };
        let changed = *slot != next;
        if changed {
            *slot = next;
        }
        changed
    }

    /// The part that currently shows `view`, following a view moved out of its default container.
    pub(super) fn scm_view_part(&self, view: &'static str, fallback: PaneContainer) -> super::layout::Part {
        let container = self.movable_view(view).map_or(fallback.container_id(), |view| self.view_container(&view));
        self.container_location(&container)
    }

    /// `on_hover` of a Changes row: remembers the row under the pointer so its inline actions render.
    pub(super) fn scm_row_hover(&mut self, row: gpui::SharedString, hovered: &bool, cx: &mut Context<Self>) {
        if !Self::set_row_hover(&mut self.scm.hovered_row, row, *hovered) {
            return;
        }
        let part = self.scm_view_part(SCM_CHANGES_VIEW, PaneContainer::Scm);
        self.notify_parts(&[super::part_view::CachedPart::Grid(part)], cx);
    }

    fn scm_group_row(&self, provider: &Provider, group: &Group, level: usize, tree_indent: f32, context: Rc<crate::contextkey::KeyContext>, window: &Window, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let foreground = self.foreground_or("sideBar.foreground");
        let collapsed = self.scm.collapsed.contains(&(provider.handle, group.handle));
        // modernUI padding.css: 2px between a row's inline actions.
        let actions = self.inline_actions(MenuId::ScmResourceGroupContext, None, &context, vec![Self::group_arg(provider, group)], foreground, cx).gap(px(2.));
        let key = (provider.handle, group.handle);
        let selected = self.scm.selected == Some((provider.handle, group.handle, None));
        let list_focused = self.scm.list_focus.is_focused(window);
        // countBadge.css under fontRamp.css: 19px high, 10px text, 6px after the actions; scm.css 1.148.0: a box of
        // `padding-inline: calc((spacing-size160 - 1ch) / 2)` around tabular digits, with a circle at least 19px wide
        // centered on it (`::before`), which overflows the box of one digit; modernUI padding.css: a `spacing-size40`
        // right margin over scm.css's 3px.
        let badge_selector = format!("scm-group-count-{}-{}", provider.handle, group.handle);
        let count = group.resources.len().to_string();
        let digit_width = super::panel::text_width("0", 10., window);
        let box_width = 16. - digit_width + digit_width * count.len() as f32;
        let circle_width = box_width.max(19.);
        let overflow = (circle_width - box_width) / 2.;
        let badge = div()
            .debug_selector(move || badge_selector)
            .flex_none()
            .ml(px(6. - overflow))
            .mr(px(4. - overflow))
            .w(px(circle_width))
            .h(px(19.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(10.))
            .line_height(px(11.))
            .font_features(gpui::FontFeatures::new([(gpui::FontFeatureTag::expect_valid(*b"tnum"), 1)]))
            .bg(self.color("badge.background"))
            .text_color(self.color("badge.foreground"))
            .child(count);
        let id = gpui::SharedString::from(format!("scm-group-{}-{}", provider.handle, group.handle));
        let hovered = self.scm.hovered_row.as_ref() == Some(&id);
        let hover_id = id.clone();
        let menu_context = context.clone();
        let menu_args = vec![Self::group_arg(provider, group)];
        div()
            .id(id.clone())
            .debug_selector(|| id.to_string())
            .group(id.clone())
            .on_hover(cx.listener(move |workbench, hovered: &bool, _, cx| workbench.scm_row_hover(hover_id.clone(), hovered, cx)))
            .h(px(ROW_HEIGHT))
            // abstractTree.ts `indentSize`: DefaultIndent (8) + level * tree_indent, plus twistie translateX(3px).
            .pl(px(INDENT + level as f32 * tree_indent + 3.))
            // scm.css `.resource-group`: 4px right padding.
            .pr(px(4.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .cursor_pointer()
            .when(selected, |row| row.bg(self.color("list.inactiveSelectionBackground")))
            .when(!selected, |row| row.hover(|row| row.bg(self.color("list.hoverBackground"))))
            .on_click(cx.listener(move |workbench, _: &ClickEvent, _, cx| {
                workbench.focus_scm_repository(Some(key.0));
                workbench.scm.selected = Some((key.0, key.1, None));
                if !workbench.scm.collapsed.remove(&key) {
                    workbench.scm.collapsed.insert(key);
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                let actions = crate::menus::menu_group_actions(&workbench.menus, MenuId::ScmResourceGroupContext, &*menu_context, |group| group != "inline");
                workbench.show_context_menu_actions(actions, &menu_context, Bounds::new(event.position, Default::default()), menu_args.clone(), window, cx);
            }))
            .child(self.icon(if collapsed { "chevron-right" } else { "chevron-down" }, TWISTIE, 16., foreground))
            .child(div().flex_1().min_w_0().ml(px(3.)).truncate().child(group.label.clone()))
            .children(self.scm_inline_actions_row(hovered || (selected && list_focused), actions))
            .child(badge)
    }

    /// scmViewPane.ts `ResourceRenderer`: file icon, name, the folder as description, inline actions on hover and the
    /// decoration letter from the resource's tooltip and color (git's `letter` via its decoration provider).
    #[allow(clippy::too_many_arguments, reason = "provider, group, resource, tree depth, repo level, frame config and menu context")]
    fn scm_resource_row(&self, provider: &Provider, group: &Group, resource: &Resource, tree_depth: Option<usize>, level: usize, frame: &ScmFrameConfig, list_focused: bool, context: Rc<crate::contextkey::KeyContext>, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let foreground = self.foreground_or("sideBar.foreground");
        let path = super::host_requests::uri_parts(&resource.uri).map(|(_, path)| path).unwrap_or_default();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let root = super::host_requests::uri_parts(&provider.root_uri).map(|(_, path)| path).unwrap_or_default();
        // scmViewPane.ts `ResourceRenderer`: `hidePath` in tree mode.
        let folder = match tree_depth {
            Some(_) => String::new(),
            None => path.parent().and_then(|parent| parent.strip_prefix(&root).ok()).map(|folder| folder.to_string_lossy().into_owned()).unwrap_or_default(),
        };
        let args = vec![Self::resource_arg(provider, group, resource)];
        let actions = self.inline_actions(MenuId::ScmResourceStateContext, None, &context, args.clone(), foreground, cx).gap(px(2.));
        let decoration = self.file_decoration(&path, false);
        // labels.ts titles the label with its path, then the decoration's tooltip.
        let title = match decoration.as_ref().and_then(|decoration| decoration.tooltip.as_deref()) {
            Some(tooltip) => format!("{} \u{2022} {tooltip}", crate::quick_input::path_label(&path, None)),
            None => crate::quick_input::path_label(&path, None),
        };
        let language = self.languages.language_of(&path, "").to_string();
        let icon = self.file_icons.as_ref().and_then(|icons| icons.file_icon(&path, &language, self.theme.kind, 13., ROW_HEIGHT, foreground));
        // scmViewPane.ts `shouldAlignSCMTreeIconsAndTwisties`: in list mode (or in tree mode when the file icon theme
        // has no folder icons), file icons take the twistie's place (`align-icons-and-twisties`); in tree mode with
        // folder icons, files keep the 16px twistie space so their icons align with sibling folders' icons and clear
        // the indent guides.
        let align_icons = icon.is_some() && (tree_depth.is_none() || !frame.has_folder_icons);
        let indent = (1 + level + tree_depth.unwrap_or(0)) as f32 * frame.tree_indent;
        let icon_selector = format!("scm-resource-icon-{}-{}-{}", provider.handle, group.handle, resource.handle);
        let key = (provider.handle, group.handle, Some(resource.handle));
        let selected = self.scm.selected == Some(key);
        let id = gpui::SharedString::from(format!("scm-resource-{}-{}-{}", provider.handle, group.handle, resource.handle));
        let hovered = self.scm.hovered_row.as_ref() == Some(&id);
        let hover_id = id.clone();
        let handles = (provider.handle, group.handle, resource.handle);
        let editor_command = resource.command.clone().filter(|command| matches!(command["id"].as_str(), Some("_workbench.open" | "_workbench.diff")));
        let label = div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .child(div().min_w_0().truncate().when(resource.strike_through, |name| name.line_through()).child(name))
            .when(!folder.is_empty(), |label| label.child(div().flex_1().min_w_0().ml(px(6.)).truncate().text_size(px(12.)).opacity(0.7).child(folder)));
        div()
            .id(id.clone())
            .debug_selector(|| id.to_string())
            .group(id.clone())
            .on_hover(cx.listener(move |workbench, hovered: &bool, _, cx| workbench.scm_row_hover(hover_id.clone(), hovered, cx)))
            .h(px(ROW_HEIGHT))
            .relative()
            .pr(px(8.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .cursor_pointer()
            .when(resource.faded, |row| row.opacity(0.7))
            .when(selected, |row| row.bg(self.color("list.inactiveSelectionBackground")))
            .when(!selected, |row| row.hover(|row| row.bg(self.color("list.hoverBackground"))))
            .on_click(cx.listener(move |workbench, event: &ClickEvent, window, cx| {
                workbench.focus_scm_repository(Some(key.0));
                workbench.scm.selected = Some(key);
                // workbench.list.openMode: in doubleClick mode a single click selects without opening the resource.
                if workbench.setting("workbench.list.openMode").as_str() != Some("doubleClick") || event.click_count() >= 2 {
                    // scmViewPane.ts `open`: `_workbench.open`/`_workbench.diff` arrive converted and run here; the ext host keeps only other commands.
                    if let Some(command) = editor_command.as_ref() {
                        drop(workbench.run_dto_command(command, window, cx));
                    } else {
                        // `ResourceTree.open`: a single click previews with the focus kept, a double click pins and focuses.
                        let preserve_focus = event.click_count() < 2;
                        drop(workbench.host.call("ExtHostSCM", "$executeResourceCommand", vec![json!(handles.0), json!(handles.1), json!(handles.2), json!(preserve_focus)]));
                    }
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |workbench, event: &MouseDownEvent, window, cx| {
                let actions = crate::menus::menu_group_actions(&workbench.menus, MenuId::ScmResourceStateContext, &*context, |group| group != "inline");
                workbench.show_context_menu_actions(actions, &context, Bounds::new(event.position, Default::default()), args.clone(), window, cx);
            }))
            .child(self.hover_target(gpui::SharedString::from(format!("{id}-hover")), HoverContent::Text(title), HoverOptions::mouse()))
            .map(|row| match (icon, align_icons) {
                (Some(icon), true) => row.pl(px(INDENT + indent)).child(icon.debug_selector(move || icon_selector).flex_shrink_0().mr(px(6.))).child(label),
                (icon, false) => {
                    let label_margin = if icon.is_some() { 6. } else { 3. };
                    row.pl(px(INDENT + indent + 3.))
                        .child(div().w(px(TWISTIE)).flex_none())
                        .children(icon.map(|icon| icon.debug_selector(move || icon_selector).flex_shrink_0().ml(px(3.))))
                        .child(label.ml(px(label_margin)))
                }
                (None, true) => unreachable!("align_icons requires icon.is_some()"),
            })
            .children(self.scm_inline_actions_row(hovered || (selected && list_focused), actions))
            .children(self.scm_decoration_badge(decoration.as_ref(), foreground, Some(format!("scm-resource-badge-{}-{}-{}", handles.0, handles.1, handles.2))))
    }

    /// scm.css `.monaco-decoration-badge-content` and `.monaco-icon-label::after`: a folder's bubble dot and a
    /// resource's status letters end at the row's 8px right padding (modernUI padding.css). The letters center their
    /// last character in a 16px box (`alignBadgeLastCharacter: true`); the dot is as wide as its 11px glyph.
    pub(super) fn scm_decoration_badge(&self, decoration: Option<&crate::decorations::Decoration>, foreground: Rgba, selector: Option<String>) -> Option<Div> {
        let decoration = decoration?;
        let color = decoration.color.as_deref().and_then(|color| self.theme.color(color)).unwrap_or(foreground);
        let badge = if decoration.bubbled {
            self.icon("circle-filled", 11., 11., color).flex_none().ml(px(5.)).opacity(0.4)
        } else {
            let letter = decoration.letter.clone()?;
            let badge = div().flex_none().ml(px(5.)).h(px(16.)).flex().items_center().whitespace_nowrap().text_size(px(11.)).font_weight(gpui::FontWeight::SEMIBOLD).opacity(0.75).text_color(color);
            match super::file_decorations::split_badge_last_character(&letter) {
                Some((prefix, last)) => badge.children((!prefix.is_empty()).then_some(prefix)).child(div().flex_none().w(px(16.)).flex().justify_center().child(last)),
                None => badge.min_w(px(16.)).justify_center().child(letter),
            }
        };
        Some(match selector {
            Some(selector) => badge.debug_selector(move || selector),
            None => badge,
        })
    }

    /// The `inline` group of a menu as icon buttons (`createAndFillInActionBarActions` with `primaryGroup` inline or
    /// navigation): a command's icon, else its title.
    /// In a title, `bar` names the view whose action bar (actionbar.ts) the buttons are items of.
    pub(in crate::workbench) fn inline_actions(&self, menu: MenuId, bar: Option<&'static str>, context: &crate::contextkey::KeyContext, args: Vec<Value>, foreground: Rgba, cx: &mut Context<Self>) -> Div {
        let mut buttons = div().flex().items_center();
        for item in self.toolbar_primary_items(menu, context).into_iter().filter(|item| !self.is_menu_item_hidden(item)) {
            let (id, button) = match &item.entry {
                crate::menus::Entry::Command { id, .. } => (id.clone(), self.command_button(id, item.title.clone(), args.clone(), foreground, cx)),
                crate::menus::Entry::Submenu { submenu, .. } => {
                    let button = self.submenu_button(*submenu, self.submenu_icons.get(submenu), item.title.clone(), context.clone(), args.clone(), foreground, cx);
                    (format!("{submenu:?}"), button)
                }
            };
            let button = self.toolbar_context_menu(menu, Some(item), context, button, cx);
            buttons = buttons.child(match bar {
                Some(bar) => self.action_bar_item(bar, &id, button, cx),
                None => button,
            });
        }
        buttons
    }

    /// A command's or submenu's icon in a toolbar: its codicon or image, else its title.
    pub(in crate::workbench) fn command_icon(&self, icon: Option<&CommandIcon>, title: &str, foreground: Rgba) -> Div {
        match icon {
            Some(CommandIcon::Codicon(name)) => self.icon(name, 22., 16., foreground),
            Some(CommandIcon::Image(light, dark)) => {
                let path = if self.theme.kind == crate::theme::ThemeKind::Light { light } else { dark };
                div().size(px(22.)).flex().items_center().justify_center().child(img(path.clone()).size(px(16.)))
            }
            None => div().px(px(4.)).child(title.to_string()),
        }
    }

    /// A submenu as a toolbar button (`SubmenuEntryActionViewItem`): its icon opens the submenu below it, whose
    /// commands get `args`.
    pub(in crate::workbench) fn submenu_button(&self, submenu: MenuId, icon: Option<&CommandIcon>, title: String, context: crate::contextkey::KeyContext, args: Vec<Value>, foreground: Rgba, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let bounds = Rc::new(std::cell::Cell::new(Bounds::default()));
        let measured = bounds.clone();
        let key = format!("{submenu:?}-{}", args.first().map(Value::to_string).unwrap_or_default());
        self.command_icon(icon, &title, foreground)
            .id(gpui::SharedString::from(format!("submenu-button-{key}")))
            .debug_selector(move || format!("submenu-button-{submenu:?}"))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|icon| icon.bg(self.color("toolbar.hoverBackground")))
            .on_mouse_down(MouseButton::Left, stop_action_mouse_down)
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let actions = crate::menus::menu_actions(&workbench.menus, submenu, &context);
                workbench.show_context_menu_actions(actions, &context, bounds.get(), args.clone(), window, cx);
            }))
            .child(gpui::canvas(move |element_bounds, _, _| measured.set(element_bounds), |_, _, _, _| {}).absolute().size_full())
            .child(self.hover_target(gpui::SharedString::from(format!("submenu-button-hover-{key}")), HoverContent::Text(title), HoverOptions::action_item()))
    }

    /// A menu command as a toolbar button (`MenuEntryActionViewItem`): its icon, else its title, with its hover.
    pub(in crate::workbench) fn command_button(&self, id: &str, title: String, args: Vec<Value>, foreground: Rgba, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        self.command_button_with_icon(id, self.command_icons.get(id), title, args, foreground, cx)
    }

    pub(in crate::workbench) fn command_button_with_icon(&self, id: &str, icon: Option<&crate::menus::CommandIcon>, title: String, args: Vec<Value>, foreground: Rgba, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        self.bare_command_button(id, icon, title, args, foreground, cx).rounded(px(4.)).hover(|icon| icon.bg(self.color("toolbar.hoverBackground")))
    }

    /// `command_button_with_icon` without a background under the pointer, as in the title bar.
    pub(in crate::workbench) fn bare_command_button(&self, id: &str, icon: Option<&crate::menus::CommandIcon>, title: String, args: Vec<Value>, foreground: Rgba, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let icon = self.command_icon(icon, &title, foreground);
        let command = id.to_string();
        icon.id(gpui::SharedString::from(format!("command-button-{id}-{}", args.first().map(Value::to_string).unwrap_or_default())))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, stop_action_mouse_down)
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                drop(workbench.execute_command(&command, args.clone(), window, cx));
            }))
            .child(self.hover_target(gpui::SharedString::from(format!("command-button-hover-{id}")), HoverContent::Text(title), HoverOptions::action_item()))
    }

    /// A split button submenu (menuEntryActionViewItem.ts `DropdownWithDefaultActionViewItem`, `togglePrimaryAction`):
    /// the command last run from its dropdown, stored per workspace as `<submenu>_lastActionId`, else the first, and
    /// a chevron that opens the submenu. None when the submenu has no commands. With `exclude_primary`
    /// (`excludePrimaryActionFromDropdown`, no `togglePrimaryAction`) the first command stays the primary, the dropdown
    /// leaves it out, and a checked primary paints `actionBar.toggledBackground` across both parts.
    pub(in crate::workbench) fn split_button(&self, submenu: MenuId, submenu_title: String, exclude_primary: bool, context: &crate::contextkey::KeyContext, args: Vec<Value>, foreground: Rgba, cx: &mut Context<Self>) -> Option<gpui::Stateful<Div>> {
        let actions = crate::menus::menu_actions(&self.menus, submenu, context);
        let storage_key = format!("{submenu:?}_lastActionId");
        let last = (!exclude_primary).then(|| self.workspace_storage.lock().unwrap().get(&storage_key).map(str::to_string)).flatten();
        let commands = || actions.iter().filter_map(|action| match action {
            crate::menus::MenuAction::Command { id, title, checked, .. } => Some((id, title, *checked)),
            _ => None,
        });
        let (id, title, checked) = commands().find(|(id, ..)| last.as_ref() == Some(*id)).or_else(|| commands().next())?;
        let primary_selector = format!("split-button-primary-{id}");
        let primary = self.command_button(id, title.clone(), args.clone(), foreground, cx).debug_selector(move || primary_selector);
        let primary_id = id.clone();
        let toggled = (exclude_primary && checked).then(|| self.theme.color("actionBar.toggledBackground").unwrap_or(self.color("inputOption.activeBackground")));
        let bounds = Rc::new(std::cell::Cell::new(Bounds::default()));
        let measured = bounds.clone();
        let context = context.clone();
        // shortcut: every group's split button of this submenu shows open, upgrade when two groups show one.
        let open = self.context_menu.as_ref().is_some_and(|menu| menu.primary_action_storage_key.as_ref() == Some(&storage_key));
        let hover = self.color("toolbar.hoverBackground");
        // menuEntryActionViewItem.css: a 16px chevron label pulled 3px under the primary action (`margin-left: -3px`);
        // absolute in a 13px right padding, as a negative margin zeroes the button's width in taffy.
        let dropdown = self
            .icon("chevron-down", 16., 12., foreground)
            .h(px(22.))
            .absolute()
            .right_0()
            .rounded(px(5.))
            .when(open, |icon| icon.bg(self.color("toolbar.activeBackground")))
            .id(gpui::SharedString::from(format!("split-button-dropdown-{submenu:?}")))
            .debug_selector(move || format!("split-button-dropdown-{submenu:?}"))
            .cursor_pointer()
            .hover(move |icon| icon.bg(hover))
            .on_mouse_down(MouseButton::Left, stop_action_mouse_down)
            .on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let mut actions = crate::menus::menu_actions(&workbench.menus, submenu, &context);
                if exclude_primary {
                    actions = without_command(actions, &primary_id);
                }
                workbench.show_context_menu_actions(actions, &context, bounds.get(), args.clone(), window, cx);
                if let Some(menu) = workbench.context_menu.as_mut() {
                    menu.primary_action_storage_key = Some(storage_key.clone());
                    menu.remember_primary_action = !exclude_primary;
                }
            }))
            .child(gpui::canvas(move |element_bounds, _, _| measured.set(element_bounds), |_, _, _, _| {}).absolute().size_full())
            .child(self.hover_target(gpui::SharedString::from(format!("split-button-hover-{submenu:?}")), HoverContent::Text(submenu_title), HoverOptions::action_item()));
        let button = div().id(gpui::SharedString::from(format!("split-button-{submenu:?}"))).debug_selector(move || format!("split-button-{submenu:?}")).relative().flex().flex_none().pr(px(13.)).rounded(px(5.));
        Some(button.when_some(toggled, |button, toggled| button.bg(toggled)).hover(move |button| button.bg(hover)).child(primary).child(dropdown))
    }

}

/// scm.css `padding-left: 11px` of the input, the action button and the notice after their tree indent; modernUI
/// padding.css drops it for a root row (`aria-level="1"`, no repository rows), which the tree inset already offsets.
fn scm_control_inset(level: usize, tree_indent: f32) -> f32 {
    match level {
        0 => INDENT,
        _ => INDENT + level as f32 * tree_indent + 11.,
    }
}

/// `actions` without the command `id`, then `Separator.clean`: no separator first, last or after another.
fn without_command(actions: Vec<crate::menus::MenuAction>, id: &str) -> Vec<crate::menus::MenuAction> {
    let mut cleaned = Vec::new();
    for action in actions {
        match &action {
            crate::menus::MenuAction::Command { id: command, .. } if command == id => continue,
            crate::menus::MenuAction::Separator if matches!(cleaned.last(), None | Some(crate::menus::MenuAction::Separator)) => continue,
            _ => cleaned.push(action),
        }
    }
    if matches!(cleaned.last(), Some(crate::menus::MenuAction::Separator)) {
        cleaned.pop();
    }
    cleaned
}

/// actionViewItems.ts `EventHelper.stop(e, true)` on mouse down: an action takes no focus and the header under it
/// neither focuses nor starts a drag.
pub(super) fn stop_action_mouse_down(_: &MouseDownEvent, window: &mut Window, cx: &mut gpui::App) {
    window.prevent_default();
    cx.stop_propagation();
}

fn insert_scm_context(context: &mut crate::contextkey::KeyContext, provider: &Provider, group: Option<&Group>, resource: Option<&Resource>) {
    context.insert("scmProvider".into(), json!(provider.id));
    context.insert("scmProviderRootUri".into(), json!(provider.root_uri["path"]));
    context.insert("scmProviderHasRootUri".into(), json!(!provider.root_uri.is_null()));
    if let Some(group) = group {
        context.insert("scmResourceGroup".into(), json!(group.id));
        context.insert("scmResourceGroupState".into(), json!(group.context_value.clone().unwrap_or_default()));
    }
    if let Some(resource) = resource {
        context.insert("scmResourceState".into(), json!(resource.context_value.clone().unwrap_or_default()));
    }
}

#[cfg(test)]
mod tests;
