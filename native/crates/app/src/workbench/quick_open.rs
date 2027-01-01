//! Quick Open's file picks (anythingQuickAccess.ts) in the workbench: the editor history of historyService.ts, the
//! file list a search loads once per picker (FileQueryCacheState), and opening the accepted file.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::configuration::Overrides;
use gpui::{AppContext, Context, Task, Window};
use search::ripgrep::Cancellation;
use serde_json::Value;
use storage::Storage;

use super::Workbench;
use super::quick_access::{Accept, Provider};
use super::model_events::Cursor;
use crate::anything_quick_access::{self, FileEntry, FilePick, TextRange};
use crate::editor::{OpenEditor, Position, Reveal, Selection, VerticalReveal, on_disk};
use crate::editor_history::{EditorHistory, HISTORY_STORAGE_KEY, Recent};
use crate::fuzzy_scorer::{self, FuzzyScorerCache};
use crate::quick_input::{Button, Entry, Item};

/// The glob expression a `ResourceGlobMatcher` reads from a folder's settings, or the global ones for `None`.
pub(super) type ExpressionFor = dyn Fn(search::query::Setting, Option<&Path>) -> serde_json::Map<String, Value>;

pub const PLACEHOLDER: &str = "Search files by name (append {0} to go to line or {1} to go to symbol), or paste a link";
/// `SYMBOL_PICKS_MERGE_DELAY`: how long the history picks wait for the file results before showing alone.
const MERGE_DELAY: Duration = Duration::from_millis(200);
/// rawSearchService.ts `new LRUCache(4)`: the rankings of the recent filters a picker keeps.
const RECENT_FILE_RESULTS: usize = 4;

/// `pickState` of one Quick Open picker.
pub struct FilePickState {
    pub input: i64,
    last_original_filter: Option<String>,
    last_filter: Option<String>,
    /// The filter of the picks on screen, which stay while the picks of the typed one are scored.
    shown_filter: Option<String>,
    pub last_range: Option<TextRange>,
    scorer_cache: FuzzyScorerCache,
    /// The workspace files; `None` while the search loads them.
    files: Option<Arc<Vec<FileEntry>>>,
    /// The file picks of the last `RECENT_FILE_RESULTS` filters, the latest last, each with the history picks they
    /// leave out, scored in the background (rawSearchService.ts `rankings`, #351881).
    file_results: VecDeque<(String, Vec<PathBuf>, Vec<FilePick>)>,
    _scoring: Option<Task<()>>,
    merge_delay_passed: bool,
    cancellation: Arc<Cancellation>,
    _load: Task<()>,
}

impl Drop for FilePickState {
    fn drop(&mut self) {
        self.cancellation.cancel();
    }
}

impl Workbench {
    /// Switches to the folder's workspace storage and reads the editor history from it.
    pub fn restore_workspace_state(&mut self, storage: Arc<Mutex<Storage>>) {
        // Upstream reloads the window for another workspace: the active layout saves as the window closes.
        self.save_named_layout_on_shutdown();
        self.named_layouts = Default::default();
        self.workspace_storage = storage;
        // `applyNamedLayoutSettingsAtStartup`: the settings of the active named layout before the workbench renders.
        let change = self.update_named_layout_settings();
        if !change.is_empty() {
            self.host.send_configuration_change(&self.settings.lock().unwrap(), &change);
        }
        self.restore_pending_comments();
        self.reset_part_grid();
        self.restore_active_side_bar_container();
        let stored = self.workspace_storage.lock().unwrap().get(HISTORY_STORAGE_KEY).map(str::to_owned);
        let excluded = self.history_exclude_matcher();
        self.quick_access.editor_history = EditorHistory::load(stored.as_deref(), |path| !excluded(path, None));
        self.restore_find_state();
        self.restore_search_history();
        self.restore_explorer_view_state();
        self.restore_scm_repositories_view_state();
        self.restore_scm_view_state();
        self.restore_editor_view_states();
        self.restore_editor_part_state();
        // explorerView.ts: the view shown at startup runs `selectActiveFile(true)` for the restored editor.
        self.reveal_active_file();
        self.restore_debug_state();
        self.restore_problems_state();
        self.restore_debug_console_state();
        self.restore_outline_state();
        self.restore_testing_filter();
        self.restore_test_exclusions();
    }

    /// `handleActiveEditorChangeInHistory`. Upstream saves on shutdown only; the port saves on each change, as its
    /// storage writes synchronously and the app can exit without a shutdown phase.
    pub(super) fn record_editor_history(&mut self) {
        let Some(editor) = self.editors.active() else { return };
        // A notebook editor's history entry is its notebook (a cell model is what its code editor edits), a custom editor's
        // or media preview's the file it shows (historyService.ts keeps the editor input; customEditorInput.ts's resource is
        // that file, not the webview panel's placeholder). shortcut: reopening an entry uses the file's default editor, so a
        // custom editor picked with Reopen With reopens in the default one where upstream reopens the same editor; upgrade
        // when the history holds editor inputs.
        let file = match self.active_notebook_resource() {
            Some((scheme, path)) => on_disk(&scheme).then_some(path),
            None => self.webview_resource(&editor.document().path).or_else(|| file_of(editor)),
        };
        let tab = self.editors.active_tab().unwrap_or(editor);
        let entry = file.or_else(|| file_of(tab)).map_or_else(|| Recent::Editor { scheme: tab.document().scheme.clone(), path: tab.document().path.clone() }, Recent::File);
        if self.quick_access.editor_history.entries.first() == Some(&entry) || matches!(&entry, Recent::File(path) if self.history_exclude_matcher()(path, None)) {
            return;
        }
        self.quick_access.editor_history.add(entry);
        self.save_editor_history();
    }

    pub(super) fn remove_from_editor_history(&mut self, entry: &Recent) {
        if self.quick_access.editor_history.remove(entry) {
            self.save_editor_history();
        }
    }

    /// The history as picks. An editor that is no file has its own name, and is there only while it is open: upstream
    /// forgets it with its input (`updateHistoryOnEditorDispose`).
    fn recent_picks(&self) -> Vec<FilePick> {
        let pick = |path: &PathBuf| FilePick::new(path.clone(), self.workspace());
        let picks = self.quick_access.editor_history.entries.iter().filter_map(|entry| match entry {
            Recent::File(path) => Some(pick(path)),
            Recent::Editor { scheme, path } => {
                let groups = self.editors.group_ids_mru().into_iter().filter(|group| self.part_of_group(*group).is_some());
                let shows = |editor: &&OpenEditor| (&editor.document().scheme, &editor.document().path) == (scheme, path);
                let (group, editor) = groups.into_iter().find_map(|group| Some((group, self.editors.group_tabs(group).0.iter().find(shows)?)))?;
                let description = self.untitled_description(editor).unwrap_or_default();
                Some(FilePick { editor: Some((group, editor.model_id)), label: self.editor_name(editor), description, ..pick(path) })
            }
        });
        picks.collect()
    }

    /// historyService.ts `clearRecentlyOpened`.
    pub(super) fn clear_editor_history(&mut self) {
        self.quick_access.editor_history.entries.clear();
        self.save_editor_history();
    }

    fn save_editor_history(&self) {
        let serialized = self.quick_access.editor_history.serialize();
        self.workspace_storage.lock().unwrap().set(HISTORY_STORAGE_KEY, serialized);
    }

    /// `includeInHistory`: `ExcludeResourceGlobMatcher` over `files.exclude` and `search.exclude`.
    fn history_exclude_matcher(&self) -> impl Fn(&Path, Option<&dyn Fn(&str) -> bool>) -> bool + use<> {
        self.resource_glob_matcher(&|setting, root| search::query::excludes(root.unwrap_or(Path::new("/")), setting, true).unwrap_or_default())
    }

    /// `ResourceGlobMatcher`: matches the path relative to its workspace folder with that folder's expression, and
    /// the absolute path too when a pattern is absolute; a path outside every folder matches the global expression
    /// by its absolute path. `has_sibling` answers an expression's `when` clauses.
    pub(super) fn resource_glob_matcher(&self, expression_for: &ExpressionFor) -> impl Fn(&Path, Option<&dyn Fn(&str) -> bool>) -> bool + use<> {
        let workspace = self.workspace().cloned();
        let settings = self.settings.lock().unwrap();
        let matcher_for = |root: Option<&Path>| {
            let setting = |_: &Path, key: &str| settings.get_value(Some(key), &Overrides { resource: root, ..Overrides::default() }).unwrap_or(Value::Null);
            let expression = expression_for(&setting, root);
            let has_absolute_path = expression.keys().any(|key| key.starts_with('/'));
            (files::glob::parse_exclude_expression(&expression, files::glob::Options::default()), has_absolute_path)
        };
        let folder_matchers: Vec<_> = workspace.iter().flat_map(|workspace| &workspace.folders).map(|folder| matcher_for(Some(folder.fs_path()))).collect();
        let global_matcher = matcher_for(None);
        move |path: &Path, has_sibling: Option<&dyn Fn(&str) -> bool>| {
            let absolute = path.to_string_lossy();
            let folder = workspace.as_ref().and_then(|workspace| workspace.folder_of_resource("file", path).map(|folder| (workspace, folder)));
            let ((matcher, has_absolute_path), relative) = match folder {
                Some((workspace, folder)) => {
                    let index = workspace.folders.iter().position(|candidate| candidate == folder).expect("folder of this workspace");
                    let relative = path.iter().skip(folder.fs_path().iter().count()).collect::<PathBuf>().to_string_lossy().into_owned();
                    (&folder_matchers[index], Some(relative))
                }
                None => (&global_matcher, None),
            };
            if matcher.matches(relative.as_deref().unwrap_or(&absolute), None, has_sibling).is_some() {
                return true;
            }
            let Some(relative) = relative.filter(|_| *has_absolute_path) else { return false };
            matcher.matches(&absolute, None, has_sibling).is_some() && !matcher.is_excepted(&relative, None)
        }
    }

    /// `AnythingQuickAccessProvider._getPicks`: `None` keeps the shown picks, which a changed `:line` suffix does
    /// not re-sort and which wait for the file list up to the merge delay.
    pub(super) fn file_picks(&mut self, id: i64, original_filter: &str, window: &Window, cx: &mut Context<Self>) -> Option<(Vec<Entry>, Vec<Accept>, bool)> {
        if self.quick_access.files.as_ref().is_none_or(|state| state.input != id) {
            self.quick_access.files = Some(self.load_file_query_cache(id, window, cx));
        }
        let include_history = self.setting("search.quickOpen.includeHistory").as_bool().unwrap_or(true);
        let sort_by_recency = self.setting("search.quickOpen.history.filterSortOrder") == "recency";
        let workspace = self.workspace().cloned();
        let home = std::env::var("HOME").unwrap_or_default();
        let recent = self.recent_picks();
        let state = self.quick_access.files.as_mut().expect("set above");

        let filter_with_range = anything_quick_access::extract_range_from_filter(original_filter, &["@"]);
        let filter = filter_with_range.as_ref().map_or(original_filter, |(filter, _)| filter.as_str()).to_owned();
        state.last_range = filter_with_range.map(|(_, range)| range);
        if state.last_original_filter.as_deref() != Some(original_filter) && state.last_filter.as_deref() == Some(filter.as_str()) {
            return None;
        }
        state.last_original_filter = Some(original_filter.to_owned());
        state.last_filter = Some(filter.clone());

        let query = fuzzy_scorer::prepare_query(&filter);
        let history = anything_quick_access::editor_history_picks(recent, &query, include_history, sort_by_recency, &mut state.scorer_cache);
        let history_paths: Vec<PathBuf> = history.iter().map(|pick| pick.path.clone()).collect();
        let files = match &state.files {
            _ if query.piece.normalized.is_empty() => Some(Vec::new()),
            Some(files) => match state.file_results.iter().position(|(scored_filter, scored_history, _)| *scored_filter == filter && *scored_history == history_paths) {
                Some(index) => {
                    let recent = state.file_results.remove(index).expect("found above");
                    let picks = recent.2.clone();
                    state.file_results.push_back(recent);
                    Some(picks)
                }
                // Scoring a large workspace takes longer than a frame; the shown picks stay until it ends.
                _ => {
                    let (files, history) = (files.clone(), history.clone());
                    state._scoring = Some(cx.spawn_in(window, async move |workbench, cx| {
                        let picks = cx.background_spawn(async move { anything_quick_access::file_picks(&files, &query, &history, workspace.as_ref(), &home, &mut FuzzyScorerCache::default()) }).await;
                        let _ = workbench.update_in(cx, |workbench, window, cx| workbench.file_picks_scored(id, (filter, history_paths, picks), window, cx));
                    }));
                    return None;
                }
            },
            None => None,
        };
        // applyFastAndSlowPicks: history picks alone show once the merge delay passed, and not when empty.
        if files.is_none() && (!state.merge_delay_passed || history.is_empty()) {
            return None;
        }
        state.shown_filter = Some(filter);

        let mut entries = Vec::new();
        let mut accepts = Vec::new();
        if query.piece.normalized.is_empty() {
            self.help_picks(id, &mut entries, &mut accepts, window);
        }
        if !history.is_empty() {
            entries.push(Entry::Separator(Some(crate::nls::localize_key(Some("vs/workbench/contrib/search/browser/anythingQuickAccess#recentlyOpenedSeparator"), "recently opened").into_owned())));
            for pick in &history {
                entries.push(self.file_pick_entry(pick, accepts.len() as i64, true));
                accepts.push(match pick.editor {
                    Some((group, model_id)) => Accept::RecentEditor { group, model_id },
                    None => Accept::File { path: pick.path.clone() },
                });
            }
        }
        let loading = files.is_none();
        let files = files.unwrap_or_default();
        if !files.is_empty() {
            entries.push(Entry::Separator(Some(crate::nls::localize_key(Some("vs/workbench/contrib/search/browser/anythingQuickAccess#fileResultsSeparator"), "file results").into_owned())));
            for pick in &files {
                entries.push(self.file_pick_entry(pick, accepts.len() as i64, false));
                accepts.push(Accept::File { path: pick.path.clone() });
            }
        }
        if accepts.is_empty() && !original_filter.is_empty() {
            entries = vec![Entry::Item(Item { handle: 0, label: crate::nls::localize_key(Some("vs/workbench/contrib/search/browser/anythingQuickAccess#noAnythingResults"), "No matching results").into_owned(), ..Item::default() })];
            accepts = vec![Accept::Nothing];
        }
        Some((entries, accepts, loading))
    }

    /// `createAnythingPick`: the file icon, the Open to the Side button, and for a history entry the remove button,
    /// kept visible as a dirty dot.
    fn file_pick_entry(&self, pick: &FilePick, handle: i64, in_history: bool) -> Entry {
        let editor = pick.editor.and_then(|(group, model_id)| self.editors.group_tabs(group).0.iter().find(|editor| editor.model_id == model_id));
        let mut buttons = vec![self.open_to_side_button("vs/workbench/contrib/search/browser/anythingQuickAccess#openToSide", "vs/workbench/contrib/search/browser/anythingQuickAccess#openToBottom")];
        if in_history {
            let dirty = match editor {
                Some(editor) => self.editor_shows_dirty(editor),
                None => self.editors.find("file", &pick.path).is_some_and(|index| self.editors.editors[index].is_dirty()),
            };
            let codicon = if dirty { "circle-filled" } else { "close" };
            buttons.push(Button { handle: 1, codicon: Some(codicon.into()), tooltip: Some(crate::nls::localize_key(Some("vs/workbench/contrib/search/browser/anythingQuickAccess#closeEditor"), "Remove from Recently Opened").into_owned()), always_visible: dirty, ..Button::default() });
        }
        Entry::Item(Item {
            handle,
            label: pick.label.clone(),
            description: Some(pick.description.clone()).filter(|description| !description.is_empty()),
            file_icon: editor.is_none_or(|editor| editor.document().scheme == "untitled").then(|| pick.path.clone()),
            buttons,
            label_highlights: pick.label_highlights.clone(),
            description_highlights: pick.description_highlights.clone(),
            ..Item::default()
        })
    }

    /// The pick button that opens to the side, after `workbench.editor.openSideBySideDirection`.
    pub(super) fn open_to_side_button(&self, side_key: &str, bottom_key: &str) -> Button {
        let (codicon, tooltip) = match self.setting("workbench.editor.openSideBySideDirection") == "down" {
            true => ("split-vertical", crate::nls::localize_key(Some(bottom_key), "Open to the Bottom")),
            false => ("split-horizontal", crate::nls::localize_key(Some(side_key), "Open to the Side")),
        };
        Button { handle: 0, codicon: Some(codicon.into()), tooltip: Some(tooltip.into_owned()), ..Button::default() }
    }

    /// `createFileQueryCache`: one search lists the workspace files and the opened files outside it, then the picks
    /// update; the merge delay lets the history picks show alone while it runs.
    fn load_file_query_cache(&self, id: i64, window: &Window, cx: &mut Context<Self>) -> FilePickState {
        let cancellation = Arc::new(Cancellation::default());
        let list = self.list_files(cancellation.clone());
        let load = cx.spawn_in(window, async move |workbench, cx| {
            let merge_delay = cx.background_executor().timer(MERGE_DELAY);
            let search = cx.background_spawn(async move { list() });
            let mut search = std::pin::pin!(search);
            let finished = futures::select_biased! {
                files = futures::FutureExt::fuse(&mut search) => Some(files),
                _ = futures::FutureExt::fuse(merge_delay) => None,
            };
            let files = match finished {
                Some(files) => files,
                None => {
                    let _ = workbench.update_in(cx, |workbench, window, cx| workbench.file_query_cache_progress(id, None, window, cx));
                    search.await
                }
            };
            let _ = workbench.update_in(cx, |workbench, window, cx| workbench.file_query_cache_progress(id, Some(files), window, cx));
        });
        FilePickState {
            input: id,
            last_original_filter: None,
            last_filter: None,
            shown_filter: None,
            last_range: None,
            scorer_cache: FuzzyScorerCache::default(),
            files: None,
            file_results: VecDeque::new(),
            _scoring: None,
            merge_delay_passed: false,
            cancellation,
            _load: load,
        }
    }

    /// Lists the files of the workspace and of the open editors outside it, on the thread that calls the result.
    pub(super) fn list_files(&self, cancellation: Arc<Cancellation>) -> impl FnOnce() -> Vec<FileEntry> + Send + use<> {
        let folders: Vec<PathBuf> = self.workspace().iter().flat_map(|workspace| &workspace.folders).filter_map(|folder| folder.local_path()).map(Path::to_path_buf).collect();
        let settings = self.settings.clone();
        let query = search::query::file_query(&folders, &serde_json::json!({ "filePattern": "", "sortByScore": true }), &|folder, key| {
            settings.lock().unwrap().get_value(Some(key), &Overrides { resource: Some(folder), ..Overrides::default() }).unwrap_or(Value::Null)
        });
        // `getOutOfWorkspaceEditorResources`.
        let extra_files: Vec<FileEntry> = self
            .editors
            .editors
            .iter()
            .filter_map(file_of)
            .filter(|path| !folders.iter().any(|folder| path.starts_with(folder)))
            .map(|path| FileEntry { relative_path: path.to_string_lossy().into_owned(), path })
            .collect();
        let rg = search::ripgrep::rg_path(&self.app_root);
        move || {
            let mut files = extra_files;
            if !query.folder_queries.is_empty() {
                let result = search::file_search::search(&query, &rg, &cancellation, &mut |folder, relative_path| {
                    files.push(FileEntry { relative_path: relative_path.to_owned(), path: folder.join(relative_path) });
                });
                if let Err(error) = result {
                    eprintln!("quick open file search: {error}");
                }
            }
            files
        }
    }

    /// The file picks of a filter, scored off the main thread: the picker's picks update with them.
    fn file_picks_scored(&mut self, id: i64, results: (String, Vec<PathBuf>, Vec<FilePick>), window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.quick_access.files.as_mut().filter(|state| state.input == id) else { return };
        state.file_results.retain(|(filter, history, _)| (filter, history) != (&results.0, &results.1));
        if state.file_results.len() == RECENT_FILE_RESULTS {
            state.file_results.pop_front();
        }
        state.file_results.push_back(results);
        // The value did not change; a cleared last filter keeps the `:line` check in file_picks from skipping the update.
        state.last_filter = None;
        self.update_quick_access_picks_preserving_active(id, window, cx);
        self.flush_quick_input_events(window, cx);
        cx.notify();
    }

    /// The merge delay passed (`None`) or the file list loaded: the picker's picks update.
    fn file_query_cache_progress(&mut self, id: i64, files: Option<Vec<FileEntry>>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.quick_access.files.as_mut().filter(|state| state.input == id) else { return };
        match files {
            Some(files) => state.files = Some(Arc::new(files)),
            None => state.merge_delay_passed = true,
        }
        // The value did not change; a cleared last filter keeps the `:line` check in file_picks from skipping the update.
        state.last_filter = None;
        self.update_quick_access_picks_preserving_active(id, window, cx);
        self.flush_quick_input_events(window, cx);
        cx.notify();
    }

    /// pickerQuickAccess.ts `applyFastAndSlowPicks`: when the slow file results replace picks the fast phase already
    /// showed, the pick that was active among them stays active if it is still in the merged items; otherwise replacing
    /// the items would make the first pick active again (for Quick Open, the active editor instead of the previous one).
    /// The picks of another filter are new items, so their first one is active.
    fn update_quick_access_picks_preserving_active(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        // A result that lands after a prefix like `>` was typed is not for the picks of that prefix.
        if self.quick_inputs.get(id).is_none_or(|input| Provider::for_value(&input.input_box.value) != Provider::Files) {
            return;
        }
        let shown_filter = |workbench: &Self| workbench.quick_access.files.as_ref().and_then(|state| state.shown_filter.clone());
        let filter = shown_filter(self);
        let active = self.quick_inputs.get(id).and_then(|input| Some(input.rows[input.focused?].item.clone()));
        self.update_quick_access_picks(id, window, cx);
        if shown_filter(self) != filter {
            return;
        }
        let (Some(active), Some(input)) = (active, self.quick_inputs.get_mut(id)) else { return };
        // The handle is only the place in the list.
        let same = |item: &Item| item.label == active.label && item.file_icon == active.file_icon;
        if let Some(handle) = input.rows.iter().map(|row| &row.item).find(|item| same(item)).map(|item| item.handle) {
            input.set_active_items(&[handle]);
        }
    }

    /// `openAnything`: the file opens pinned unless `workbench.editor.enablePreviewFromQuickOpen`, at the `:line`
    /// range of the filter, and keeps the focus in the picker when accepted in the background.
    pub(super) fn open_file_pick(&mut self, path: PathBuf, in_background: bool, window: &mut Window, cx: &mut Context<Self>) {
        let enable_preview = self.setting("workbench.editor.enablePreview").as_bool().unwrap_or(true);
        let enable_preview_from_quick_open = self.setting("workbench.editor.enablePreviewFromQuickOpen").as_bool().unwrap_or(false);
        let pinned = in_background || !enable_preview_from_quick_open || !enable_preview;
        let range = self.quick_access.files.as_ref().and_then(|state| state.last_range);
        self.open_file(path.clone(), pinned, window, cx);
        if let Some(range) = range {
            self.select_range(&path, range, cx);
        }
        match in_background {
            true => window.focus(&self.quick_inputs.focus, cx),
            false => window.focus(&self.editor_focus, cx),
        }
    }

    /// `applyTextEditorOptions`: the selection, validated against the text, then revealed in the center.
    pub(super) fn select_range(&mut self, path: &Path, range: TextRange, cx: &mut Context<Self>) {
        self.select_range_revealed(path, range, VerticalReveal::Center, cx);
    }

    /// `applyTextEditorOptions` with a `selectionRevealType`.
    pub(super) fn select_range_revealed(&mut self, path: &Path, range: TextRange, reveal: VerticalReveal, cx: &mut Context<Self>) {
        let viewport = self.editors.viewport;
        let Some(editor) = self.editors.active_mut().filter(|editor| editor.document().path == path) else { return };
        let document = editor.document();
        let lines = &document.lines;
        let validate = |line: usize, column: usize| {
            let line = line.clamp(1, lines.len()) - 1;
            Position::new(line, column.clamp(1, lines[line].chars().count() + 1) - 1)
        };
        let selection = Selection { anchor: validate(range.start_line_number, range.start_column), head: validate(range.end_line_number, range.end_column) };
        drop(document);
        editor.set_selections(vec![selection]);
        // A new editor has no size yet: it reveals once laid out, as an editor opens at its size upstream.
        match viewport.height == 0. && matches!(reveal, VerticalReveal::CenterIfOutsideViewport) {
            true => editor.reveal_after_layout = Some(selection.start()),
            false => editor.reveal_range(selection.start(), selection.end(), reveal, viewport),
        }
        self.cursor_position_changed(Cursor { moved: true, source: "code.navigation", reveal: Reveal::Nothing }, cx);
        self.editor_scrolled(cx);
    }
}

/// The file on the disk that an editor shows.
fn file_of(editor: &OpenEditor) -> Option<PathBuf> {
    let document = editor.document();
    on_disk(&document.scheme).then(|| document.path.clone())
}

#[cfg(test)]
mod tests;
