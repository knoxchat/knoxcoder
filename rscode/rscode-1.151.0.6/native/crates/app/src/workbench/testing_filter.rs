//! The Testing explorer's filter box (testingExplorerFilter.ts) and the filter it applies (testExplorerFilterState.ts
//! and testingExplorerView.ts `TestsFilter`).

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::LazyLock;

use gpui::{App, Bounds, Context, Div, FocusHandle, MouseButton, MouseDownEvent, Pixels, Task, Window, div, prelude::*, px};
use regex::Regex;
use serde_json::{Value, json};

use super::Workbench;
use super::input_box_view::{InputId, InputLook, InputView};
use super::output_view::bounds_tracker;
use crate::commands::Outcome;
use crate::history::HistoryNavigator;
use crate::input_box::InputBox;
use crate::menus::MenuAction;
use crate::testing::{ResultState, parent_id};

/// testingExplorerFilter.ts's `history`, a workspace StoredValue.
const HISTORY_KEY: &str = "testing.filterHistory2";
/// testExplorerFilterState.ts's `fuzzy`, a profile StoredValue.
const FUZZY_KEY: &str = "testHistoryFuzzy";

/// `TestFilterTerm` with testingExplorerFilter.ts's `testFilterDescriptions`.
const FAILED: &str = "@failed";
const EXECUTED: &str = "@executed";
const CURRENT_DOC: &str = "@doc";
const OPENED_FILES: &str = "@openedFiles";
const HIDDEN: &str = "@hidden";
type FilterDescription = fn() -> std::borrow::Cow<'static, str>;
const TERMS: [(&str, FilterDescription); 5] = [
    (FAILED, || crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testingExplorerFilter#testing.filters.showOnlyFailed"), "Show Only Failed Tests")),
    (EXECUTED, || crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testingExplorerFilter#testing.filters.showOnlyExecuted"), "Show Only Executed Tests")),
    (CURRENT_DOC, || crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testingExplorerFilter#testing.filters.currentFile"), "Show in Active File Only")),
    (OPENED_FILES, || crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testingExplorerFilter#testing.filters.openedFiles"), "Show in Opened Files Only")),
    (HIDDEN, || crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testingExplorerFilter#testing.filters.showExcludedTests"), "Show Hidden Tests")),
];

static TAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!?@([^ ,:]+)").unwrap());
static EXTRA_WHITESPACE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s\s+").unwrap());

/// The filter box with its history and the parsed `TestExplorerFilterState`.
pub struct TestingFilter {
    pub input: InputBox,
    pub view: InputView,
    pub focus: FocusHandle,
    pub state: FilterState,
    history: HistoryNavigator,
    applying: Option<Task<()>>,
    menu_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl TestingFilter {
    pub fn new(cx: &mut App) -> Self {
        TestingFilter {
            input: InputBox::default(),
            view: InputView::default(),
            focus: cx.focus_handle(),
            state: FilterState::default(),
            history: HistoryNavigator::new(Vec::new(), 100),
            applying: None,
            menu_bounds: Rc::default(),
        }
    }
}

/// testExplorerFilterState.ts `TestExplorerFilterState`: the text, and what `setText` parsed from it.
#[derive(Default)]
pub struct FilterState {
    pub text: String,
    terms: HashSet<String>,
    /// `globList`: lowercase, `false` for a `!` exclusion.
    globs: Vec<(bool, String)>,
    include_tags: HashSet<String>,
    exclude_tags: HashSet<String>,
    pub fuzzy: bool,
}

impl FilterState {
    pub fn set_text(&mut self, text: &str) {
        if text == self.text {
            return;
        }
        self.terms.clear();
        self.globs.clear();
        self.include_tags.clear();
        self.exclude_tags.clear();
        let mut glob_text = String::new();
        let mut last = 0;
        for found in TAG_RE.captures_iter(text) {
            let tag = found.get(0).expect("the whole match");
            let mut next = tag.end();
            let is_term = TERMS.iter().any(|(term, _)| *term == tag.as_str());
            if is_term {
                self.terms.insert(tag.as_str().to_owned());
            }
            // `@ctrlId:tagId`, or quoted as `@ctrlId:"tag \"id"`.
            let is_tag = text[next..].starts_with(':');
            if is_tag {
                next += 1;
                let delimiter = match text[next..].chars().next() {
                    Some(quote @ ('"' | '\'')) => {
                        next += 1;
                        quote
                    }
                    _ => ' ',
                };
                let mut tag_id = String::new();
                let mut chars = text[next..].chars();
                while let Some(char) = chars.next() {
                    if char == delimiter {
                        break;
                    }
                    next += char.len_utf8();
                    if char == '\\' {
                        let Some(escaped) = chars.next() else { break };
                        next += escaped.len_utf8();
                        tag_id.push(escaped);
                    } else {
                        tag_id.push(char);
                    }
                }
                let namespaced = format!("{}\0{tag_id}", &found[1]);
                match tag.as_str().starts_with('!') {
                    true => self.exclude_tags.insert(namespaced),
                    false => self.include_tags.insert(namespaced),
                };
                next += 1;
            }
            // Other `@` text, such as a test named "@smoke", is filter text.
            if !is_term && !is_tag {
                continue;
            }
            glob_text += text.get(last..tag.start()).unwrap_or_default();
            last = next;
        }
        glob_text += text.get(last..).unwrap_or_default().trim();
        for filter in files::glob::split_glob_aware(&glob_text, ',') {
            let filter = filter.trim();
            match filter.strip_prefix('!') {
                _ if filter.is_empty() => {}
                Some(excluded) => self.globs.push((false, excluded.to_lowercase())),
                None => self.globs.push((true, filter.to_lowercase())),
            }
        }
        self.text = text.to_owned();
    }

    pub fn is_filtering_for(&self, term: &str) -> bool {
        self.terms.contains(term)
    }

    /// `toggleFilteringFor`: the text with the term appended, or with its first occurrence taken out.
    fn toggled_text(&self, term: &str) -> String {
        let text = self.text.trim();
        match self.is_filtering_for(term) {
            false if text.is_empty() => term.to_owned(),
            false => format!("{text} {term}"),
            true => EXTRA_WHITESPACE_RE.replace_all(&text.replacen(term, "", 1), " ").trim().to_owned(),
        }
    }
}

/// testingExplorerView.ts `FilterResult`, ordered so the lowest of the filters wins.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FilterResult {
    Exclude,
    Inherit,
    Include,
}

/// A tree node's `TreeVisibility` from `TestsFilter.filter`.
#[derive(PartialEq)]
enum Visibility {
    Hidden,
    Visible,
    Recurse,
}

impl Workbench {
    /// The tests the explorer's filter leaves visible, by indexTreeModel.ts: a `Recurse` node shows when a descendant
    /// does, a hidden one hides its subtree. `None` while nothing filters. Also answers the tests `Include`d, whose
    /// parents a text filter expands.
    pub(super) fn testing_filtered_tests(&self) -> Option<(HashSet<String>, Vec<String>)> {
        let state = &self.testing_view.filter.state;
        let by_location = state.is_filtering_for(CURRENT_DOC) || state.is_filtering_for(OPENED_FILES);
        let hides_excluded = !self.testing.excluded.is_empty() && !state.is_filtering_for(HIDDEN);
        if !hides_excluded && state.terms.is_empty() && state.globs.is_empty() && state.include_tags.is_empty() && state.exclude_tags.is_empty() {
            return None;
        }
        let documents = if by_location { self.testing_filter_documents() } else { Vec::new() };
        let mut visible = HashSet::new();
        let mut included = Vec::new();
        for id in self.testing_top_level() {
            self.filter_test(&id, &documents, &mut visible, &mut included);
        }
        Some((visible, included))
    }

    /// testingExplorerView.ts `getTreeIncludeExclude` in `visible` mode: the roots (or `within`), each first test
    /// below whose visible runnable children are most of its children, and the hidden tests under an included one.
    pub(super) fn testing_include_exclude(&self, group: u64, within: Option<&[String]>) -> (Vec<String>, Vec<String>) {
        let visible = self.testing_filtered_tests().map(|(visible, _)| visible);
        let mut include = Vec::new();
        let mut exclude = Vec::new();
        for root in within.unwrap_or(&self.testing.collection.roots) {
            if !self.testing.collection.items.contains_key(root) || include.contains(root) {
                continue;
            }
            include.push(root.clone());
            for child in self.testing.collection.children_of(root) {
                self.include_or_exclude(child, true, group, visible.as_ref(), &mut include, &mut exclude);
            }
        }
        (include, exclude)
    }

    fn include_or_exclude(&self, id: &str, mut included: bool, group: u64, visible: Option<&HashSet<String>>, include: &mut Vec<String>, exclude: &mut Vec<String>) {
        let collection = &self.testing.collection;
        if !collection.items.contains_key(id) {
            return;
        }
        let is_visible = |id: &str| visible.is_none_or(|visible| visible.contains(id));
        if !is_visible(id) {
            if included {
                exclude.push(id.to_owned());
            }
            return;
        }
        let runnable = |id: &str| collection.items.get(id).is_some_and(|test| crate::testing::default_profile(&self.testing.profiles, group, test).is_some());
        let children = collection.children_of(id);
        let visible_runnable = children.iter().filter(|child| is_visible(child) && runnable(child)).count();
        // One visible child probably fans out later, so it is that child that gets included.
        if !included && runnable(id) && (visible_runnable == 0 || visible_runnable * 2 >= children.len()) && visible_runnable != 1 {
            include.push(id.to_owned());
            included = true;
        }
        for child in children {
            self.include_or_exclude(child, included, group, visible, include, exclude);
        }
    }

    /// The explorer's top level: index.ts shows a single root's children there.
    pub(super) fn testing_top_level(&self) -> Vec<String> {
        let collection = &self.testing.collection;
        match collection.roots.as_slice() {
            [only] => collection.children_of(only).to_vec(),
            roots => roots.to_vec(),
        }
    }

    fn filter_test(&self, id: &str, documents: &[String], visible: &mut HashSet<String>, included: &mut Vec<String>) -> bool {
        let Some(item) = self.testing.collection.items.get(id) else { return false };
        let state = &self.testing_view.filter.state;
        if !state.is_filtering_for(HIDDEN) && self.testing.excluded.iter().any(|excluded| excluded == id) {
            return false;
        }
        let tags: Vec<&str> = item.item["tags"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
        let tags = match state.include_tags.is_empty() && state.exclude_tags.is_empty() {
            true => FilterResult::Include,
            false => match (state.include_tags.is_empty() || tags.iter().any(|tag| state.include_tags.contains(*tag))) && tags.iter().all(|tag| !state.exclude_tags.contains(*tag)) {
                true => FilterResult::Include,
                false => FilterResult::Inherit,
            },
        };
        let result_state = self.testing.state_of(id).unwrap_or_default();
        let test_state = if state.is_filtering_for(FAILED) {
            if matches!(result_state, ResultState::Failed | ResultState::Errored) { FilterResult::Include } else { FilterResult::Inherit }
        } else if state.is_filtering_for(EXECUTED) {
            if result_state != ResultState::Unset { FilterResult::Include } else { FilterResult::Inherit }
        } else {
            FilterResult::Include
        };
        let location = match documents.is_empty() || documents.iter().any(|document| self.has_test_in_or_parent_of(document, id)) {
            true => FilterResult::Include,
            false => FilterResult::Inherit,
        };
        let visibility = match self.test_filter_text(id).min(location).min(test_state).min(tags) {
            FilterResult::Exclude => Visibility::Hidden,
            FilterResult::Include => {
                included.push(id.to_owned());
                Visibility::Visible
            }
            FilterResult::Inherit => Visibility::Recurse,
        };
        if visibility == Visibility::Hidden {
            return false;
        }
        let mut descendant_visible = false;
        for child in self.testing.collection.children_of(id) {
            descendant_visible |= self.filter_test(child, documents, visible, included);
        }
        let shown = visibility == Visibility::Visible || descendant_visible;
        if shown {
            visible.insert(id.to_owned());
        }
        shown
    }

    /// `TestsFilter.testFilterText`: the first of the test and its parents a glob decides.
    fn test_filter_text(&self, id: &str) -> FilterResult {
        let state = &self.testing_view.filter.state;
        let Some((first_include, _)) = state.globs.first() else { return FilterResult::Include };
        let top_level_root = match self.testing.collection.roots.as_slice() {
            [only] => Some(only.as_str()),
            _ => None,
        };
        let mut test = Some(id);
        while let Some(id) = test.filter(|id| Some(*id) != top_level_root) {
            let mut included = if *first_include { FilterResult::Inherit } else { FilterResult::Include };
            let label = self.testing.collection.items.get(id).map(|item| item.label().to_lowercase()).unwrap_or_default();
            for (include, text) in &state.globs {
                let matches = if state.fuzzy { crate::filters::fuzzy_contains(&label, text) } else { label.contains(text.as_str()) };
                if matches {
                    included = if *include { FilterResult::Include } else { FilterResult::Exclude };
                }
            }
            if included != FilterResult::Inherit {
                return included;
            }
            test = parent_id(id);
        }
        FilterResult::Inherit
    }

    /// `hasNodeInOrParentOfUri`: the test, or a test under it, is in the document and has a range or can expand.
    fn has_test_in_or_parent_of(&self, document: &str, id: &str) -> bool {
        let collection = &self.testing.collection;
        let mut queue = vec![id.to_owned()];
        while let Some(id) = queue.pop() {
            let Some(item) = collection.items.get(&id) else { continue };
            if !item.path().is_some_and(|path| std::path::Path::new(document).starts_with(path)) {
                continue;
            }
            if !item.item["range"].is_null() || item.expand == crate::testing::ExpandState::Expandable {
                return true;
            }
            queue.extend(collection.children_of(&id).iter().cloned());
        }
        false
    }

    /// The `file` paths `filterToDocumentUri` gets: every open editor's for `@openedFiles`, else the active one's.
    fn testing_filter_documents(&self) -> Vec<String> {
        let file_path = |editor: &crate::editor::OpenEditor| (editor.document().scheme == "file").then(|| editor.document().path.to_string_lossy().into_owned());
        if !self.testing_view.filter.state.is_filtering_for(OPENED_FILES) {
            return self.editors.active().and_then(file_path).into_iter().collect();
        }
        let mut paths = Vec::new();
        for group in self.groups_in_grid_order() {
            paths.extend(self.editors.group_tabs(group).0.iter().filter_map(file_path));
        }
        paths
    }

    /// Restores the filter text (`lastValue`), its history and Fuzzy Match.
    pub(super) fn restore_testing_filter(&mut self) {
        let stored: Value = self.workspace_storage.lock().unwrap().get(HISTORY_KEY).and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default();
        // An older version stored only the values.
        let (last, values) = match stored.as_array() {
            Some(values) => (String::new(), values.as_slice()),
            None => (stored["lastValue"].as_str().unwrap_or_default().to_owned(), stored["values"].as_array().map(Vec::as_slice).unwrap_or_default()),
        };
        let history = values.iter().filter_map(Value::as_str).map(str::to_owned).collect();
        let fuzzy = self.profile_storage.lock().unwrap().get(FUZZY_KEY) == Some("true");
        let filter = &mut self.testing_view.filter;
        filter.history = HistoryNavigator::new(history, 100);
        filter.state.fuzzy = fuzzy;
        filter.input.set_value(last.clone());
        filter.state.set_text(&last);
    }

    pub(super) fn register_testing_filter_commands(&mut self) {
        for (term, _) in TERMS {
            self.commands.register(format!("testing.filters.toggle{term}"), move |workbench, _, window, cx| {
                let text = workbench.testing_view.filter.state.toggled_text(term);
                workbench.edit_testing_filter(|input| input.set_value(text), window, cx);
                workbench.apply_testing_filter(cx);
                Outcome::done()
            });
        }
        self.commands.register("testing.filters.toggleFuzzy", |workbench, _, _, cx| {
            let filter = &mut workbench.testing_view.filter;
            filter.state.fuzzy = !filter.state.fuzzy;
            workbench.profile_storage.lock().unwrap().set(FUZZY_KEY, filter.state.fuzzy.to_string());
            workbench.testing_filter_changed(cx);
            Outcome::done()
        });
    }

    /// `onInputDidChange` after the 400 ms `Delayer`: the input's value goes into the history and applies.
    pub(super) fn edit_testing_filter(&mut self, edit: impl FnOnce(&mut InputBox), window: &mut Window, cx: &mut Context<Self>) {
        let before = self.testing_view.filter.input.value.clone();
        edit(&mut self.testing_view.filter.input);
        cx.notify();
        if self.testing_view.filter.input.value == before {
            return;
        }
        self.testing_view.filter.applying = Some(cx.spawn_in(window, async move |workbench, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(400)).await;
            let _ = workbench.update(cx, |workbench, cx| {
                let filter = &mut workbench.testing_view.filter;
                filter.history.add_to_history(&filter.input.value, false);
                workbench.apply_testing_filter(cx);
            });
        }));
    }

    fn apply_testing_filter(&mut self, cx: &mut Context<Self>) {
        let filter = &mut self.testing_view.filter;
        let text = filter.input.value.clone();
        let stored = json!({ "lastValue": text, "values": filter.history.elements() });
        self.workspace_storage.lock().unwrap().set(HISTORY_KEY, stored.to_string());
        if text != filter.state.text {
            filter.state.set_text(&text);
            self.testing_filter_changed(cx);
        }
    }

    /// testingExplorerView.ts on a filter change: with text, the tree expands to each test the filter includes.
    fn testing_filter_changed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        if self.testing_view.filter.state.text.is_empty() {
            return;
        }
        let Some((_, included)) = self.testing_filtered_tests() else { return };
        for test in included {
            self.expand_test_ancestors(&test);
        }
    }

    /// `history.showPrevious` and `history.showNext` in the filter box.
    pub(super) fn show_testing_filter_history_value(&mut self, previous: bool, window: &mut Window, cx: &mut Context<Self>) {
        let filter = &mut self.testing_view.filter;
        let value = match previous {
            true => filter.history.show_previous_value(&filter.input.value),
            false => Some(filter.history.show_next_value(&filter.input.value)),
        };
        if let Some(value) = value {
            self.edit_testing_filter(|input| input.set_value(value), window, cx);
        }
    }

    /// The history input's keys while the filter box has the focus.
    pub(super) fn testing_filter_context(&self, window: &Window, context: &mut crate::contextkey::KeyContext) {
        if !self.testing_view.filter.focus.is_focused(window) {
            return;
        }
        for key in ["inputFocus", "historyNavigationWidgetFocus", "historyNavigationForwardsEnabled", "historyNavigationBackwardsEnabled"] {
            context.insert(key.into(), json!(true));
        }
    }

    /// testing.css `.testing-filter-action-bar`: the SuggestEnabledInput (suggestEnabledInput.ts, 20px lines of 13px
    /// text, padded 2px 6px) with More Filters... at its right.
    pub(super) fn testing_filter_box(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let filter = &self.testing_view.filter;
        let focused = filter.focus.is_focused(window);
        let border = if focused { self.color("focusBorder") } else { self.theme.color("input.border").unwrap_or(gpui::transparent_black().into()) };
        // `updateFilterActiveState`: checked while a test is hidden.
        let checked = !self.testing.excluded.is_empty();
        let foreground = if checked { self.foreground_or("inputOption.activeForeground") } else { self.foreground_or("icon.foreground") };
        let bounds = filter.menu_bounds.clone();
        let mut more_filters = self.icon("filter", 22., 16., foreground);
        if checked {
            more_filters = more_filters.bg(self.color("inputOption.activeBackground"));
        }
        let more_filters = more_filters
            .id("testing-filter-menu")
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|button| button.bg(self.color("toolbar.hoverBackground")))
            .child(bounds_tracker(bounds.clone()))
            .on_mouse_down(MouseButton::Left, cx.listener(move |workbench, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                workbench.show_testing_filter_menu(bounds.get(), window, cx);
            }));
        let look = InputLook { password: false, placeholder: Some(crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testingExplorerFilter#testExplorerFilter"), "Filter (e.g. text, !exclude, @tag)").into_owned()), focused };
        let input = div()
            .relative()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .py(px(2.))
            .pl(px(6.))
            .pr(px(30.))
            .rounded(px(4.))
            .border_1()
            .border_color(border)
            .bg(self.color("input.background"))
            .text_color(self.foreground_or("input.foreground"))
            .cursor_text()
            .child(div().flex_1().min_w_0().h(px(20.)).flex().text_size(px(13.)).child(self.input_text(InputId::TestingFilter, look, cx)))
            .child(div().absolute().top_0().bottom_0().right(px(3.)).flex().items_center().child(more_filters));
        div().flex_none().mx(px(12.)).my(px(4.)).flex().child(input)
    }

    /// `FiltersDropdownMenuActionViewItem.getActions`.
    fn show_testing_filter_menu(&mut self, anchor: Bounds<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let state = &self.testing_view.filter.state;
        let item = |id: String, title: &str, checked: bool, enabled: bool| MenuAction::Command { id, title: title.into(), enabled, checked, alt: None };
        let mut actions: Vec<MenuAction> = TERMS[..4].iter().map(|(term, title)| item(format!("testing.filters.toggle{term}"), &title(), state.is_filtering_for(term), true)).collect();
        actions.push(MenuAction::Separator);
        actions.push(item("testing.filters.toggleFuzzy".into(), &crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testingExplorerFilter#testing.filters.fuzzyMatch"), "Fuzzy Match"), state.fuzzy, true));
        actions.push(MenuAction::Separator);
        let any_hidden = !self.testing.excluded.is_empty();
        actions.push(item(format!("testing.filters.toggle{HIDDEN}"), &TERMS[4].1(), state.is_filtering_for(HIDDEN), any_hidden));
        actions.push(item("testing.unhideAllTests".into(), &crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testingExplorerFilter#testing.filters.removeTestExclusions"), "Unhide All Tests"), false, any_hidden));
        let context = self.key_context(window);
        self.show_dropdown_menu_actions(actions, &context, anchor, Vec::new(), window, cx);
    }
}

#[cfg(test)]
mod tests;
