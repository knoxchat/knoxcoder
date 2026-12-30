//! Test coverage in the workbench: testCoverageService.ts (the opened coverage and its test filter),
//! testCoverageView.ts with testCoverageBars.ts (the Test Coverage view), the gutter of codeCoverageDecorations.ts and
//! mainThreadTesting.ts `$appendCoverage`.

use std::collections::{HashMap, HashSet};

use gpui::{ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement, Rgba, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px};
use serde_json::{Value, json};

use super::Workbench;
use super::model_events::Cursor;
use crate::editor::Reveal;
use crate::commands::Outcome;
use crate::main_thread_quick_open::Owner;
use crate::quick_input::{Entry, Item, Kind, QuickInput};
use crate::testing::{RunTask, TestResult, parent_id};
use crate::testing_coverage::{CoverageCount, CoverageDetail, CoverageNode, CoverageUri, DeclarationNode, FileCoverage, InlineCoverage, SerializedFileCoverage, TestCoverage, coverage_color, declaration_tree, detail_ranges, display_percent, displayed_stat, total_coverage_percent};

#[cfg(test)]
mod tests;

/// constants.ts `Testing.CoverageViewId`.
pub(super) const TEST_COVERAGE_VIEW: &str = "workbench.view.testCoverage";
const ROW_HEIGHT: f32 = 22.;

/// `ITestCoverageService` with the Test Coverage view's tree state.
#[derive(Default)]
pub struct CoverageService {
    /// `selected`: the opened coverage's result id and `fromTaskId`.
    pub selected: Option<(String, String)>,
    /// `filterToTest`.
    pub filter_to_test: Option<String>,
    /// `showInline`.
    pub show_inline: bool,
    /// codeCoverageDecorations.ts `hoveredSubject` `lineNo`: the editor whose line numbers the mouse is over, which
    /// shows its inline coverage; `line_numbers_target` is set by a line number's move before the editor's.
    pub hovered_line_numbers: Option<u32>,
    pub line_numbers_target: Option<u32>,
    /// `hoveredSubject` of a range with `showInline`: the editor's model id and the range's index in `inline`.
    pub hovered_range: Option<(u32, usize)>,
    /// The inline coverage of each editor's file, by model id, as `sync_inline_coverage` last made it.
    pub inline: HashMap<u32, Vec<InlineCoverage>>,
    /// The `CoverageToolbarWidget` view zone of each editor that shows the toolbar, by model id.
    pub toolbar_zones: HashMap<u32, u32>,
    /// The toolbar's Rerun run while it is not complete (`isRunning`).
    pub toolbar_rerun: Option<String>,
    /// The view's `CoverageSortOrder`, stored as `testing.coverageSortOrder`.
    pub sort_order: SortOrder,
    /// The view's rows flipped from their default collapse state, and its selected row, by URI.
    pub toggled: HashSet<String>,
    pub selected_row: Option<String>,
}

/// testCoverageView.ts `CoverageSortOrder`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum SortOrder {
    Coverage,
    #[default]
    Location,
    Name,
}

/// A drawn row of the Test Coverage view: `CurrentlyFilteredTo`, a file or folder node, folders with one folder
/// child compressed into one row as `WorkbenchCompressibleObjectTree` does, or a declaration in its `file`.
#[derive(Clone, Debug, PartialEq)]
pub struct CoverageRow {
    pub id: String,
    pub label: String,
    pub file: Option<FileCoverage>,
    pub declaration: Option<DeclarationRow>,
    pub depth: usize,
    pub folder: bool,
    pub collapsible: bool,
    pub collapsed: bool,
}

/// `DeclarationCoverageNode` as `DeclarationCoverageRenderer` draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct DeclarationRow {
    pub detail: CoverageDetail,
    pub attributable: Option<(CoverageCount, CoverageCount)>,
}

/// codeCoverageDecorations.ts `CLASS_HIT` and `CLASS_MISS` of a line's `lineNumberClassName`s.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LineCoverage {
    pub hit: bool,
    pub miss: bool,
}

impl Workbench {
    pub(super) fn register_testing_coverage_commands(&mut self) {
        self.commands.register("testing.coverage.close", |workbench, _, _, cx| {
            workbench.testing.coverage.selected = None;
            cx.notify();
            Outcome::done()
        });
        self.commands.register("testing.openCoverage", |workbench, _, _, cx| {
            let task = workbench.testing.results.first().and_then(|result| result.tasks.iter().position(|task| task.coverage.is_some()).map(|task| (result.id.clone(), task)));
            match task {
                Some((result, task)) => workbench.open_coverage(&result, task, true, cx),
                None => drop(workbench.notify(crate::notifications::Notification::new(crate::notifications::Severity::Info, crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testExplorerActions#testing.noCoverage"), "No coverage information available on the last test run.").into_owned()))),
            }
            cx.notify();
            Outcome::done()
        });
        self.commands.register("testing.coverageFilterToTest", |workbench, _, window, cx| {
            let tests = workbench.selected_coverage().map(|(_, _, coverage)| coverage.all_per_test_ids()).unwrap_or_default();
            workbench.pick_coverage_test(tests, window, cx);
            Outcome::done()
        });
        // codeCoverageDecorations.ts `FilterCoverageToTestInEditor`: the tests of the active editor's file.
        self.commands.register("testing.coverageFilterToTestInEditor", |workbench, _, window, cx| {
            let file = workbench.editors.active().and_then(|editor| workbench.file_coverage(&editor.document().uri()));
            if let Some(file) = file.filter(|file| !file.per_test.is_empty()) {
                workbench.pick_coverage_test(file.per_test.into_iter().collect(), window, cx);
            }
            Outcome::done()
        });
        self.commands.register("testing.toggleInlineCoverage", |workbench, _, _, cx| {
            workbench.testing.coverage.show_inline = !workbench.testing.coverage.show_inline;
            cx.notify();
            Outcome::done()
        });
        self.commands.register("testing.coverageViewChangeSorting", |workbench, _, window, cx| {
            workbench.pick_coverage_sort_order(window, cx);
            Outcome::done()
        });
        self.commands.register("testing.toggleCoverageInExplorer", |workbench, _, _, cx| {
            let shown = workbench.setting("testing.showCoverageInExplorer") != false;
            workbench.update_setting("testing.showCoverageInExplorer", json!(!shown));
            cx.notify();
            Outcome::done()
        });
        self.commands.register("testing.coverageToggleToolbar", |workbench, _, _, cx| {
            let enabled = workbench.setting("testing.coverageToolbarEnabled") != false;
            workbench.update_setting("testing.coverageToolbarEnabled", json!(!enabled));
            cx.notify();
            Outcome::done()
        });
        for (id, next) in [("testing.coverage.goToNextMissedLine", true), ("testing.coverage.goToPreviousMissedLine", false)] {
            self.commands.register(id, move |workbench, _, _, cx| {
                workbench.go_to_missed_line(next, cx);
                Outcome::done()
            });
        }
        self.commands.register("testing.coverageViewCollapseAll", |workbench, _, _, cx| {
            let expanded: Vec<String> = workbench.coverage_rows().into_iter().filter(|row| row.collapsible && !row.collapsed).map(|row| row.id).collect();
            for id in expanded {
                workbench.toggle_coverage_row(&id);
            }
            cx.notify();
            Outcome::done()
        });
    }

    /// mainThreadTesting.ts `$appendCoverage`: the task's coverage, made by its first report.
    pub(super) fn append_coverage(&mut self, run: &str, task_id: &str, coverage: &Value, cx: &mut Context<Self>) {
        let Some(file) = SerializedFileCoverage::from_value(coverage) else { return };
        let Some(result) = self.testing.result_mut(run) else { return };
        let completed = result.completed_at.is_some();
        let Some(task) = result.tasks.iter_mut().find(|task| task.id == task_id) else { return };
        let first = task.coverage.is_none();
        task.coverage.get_or_insert_with(TestCoverage::default).append(&file);
        // The `$runControllerTests` reply can complete the run before this queued report reaches the workbench.
        if completed && first && self.testing.coverage.selected.is_none() {
            self.coverage_result_completed(run, cx);
        }
    }

    /// `selected`, gone with its result (testCoverageService.ts closes it on `removed`).
    pub(super) fn selected_coverage(&self) -> Option<(&TestResult, &RunTask, &TestCoverage)> {
        let (result_id, task_id) = self.testing.coverage.selected.as_ref()?;
        let result = self.testing.results.iter().find(|result| &result.id == result_id)?;
        let task = result.tasks.iter().find(|task| &task.id == task_id)?;
        Some((result, task, task.coverage.as_ref()?))
    }

    /// `openCoverage`: the task's coverage unfiltered, and the Test Coverage view with `focus`.
    pub(super) fn open_coverage(&mut self, result: &str, task: usize, focus: bool, cx: &mut Context<Self>) {
        let Some(result) = self.testing.results.iter().find(|candidate| candidate.id == result) else { return };
        if result.tasks[task].coverage.is_none() {
            return;
        }
        self.testing.coverage.selected = Some((result.id.clone(), result.tasks[task].id.clone()));
        self.testing.coverage.filter_to_test = None;
        if focus {
            self.show_view_container(super::view_locations::TESTING_CONTAINER, cx);
        }
        // The results row's label, the editors' coverage and the Test Coverage view follow the selection.
        cx.notify();
    }

    /// `onResultsChanged` with `completed`: the first task with coverage opens without focus, else coverage closes.
    pub(super) fn coverage_result_completed(&mut self, run: &str, cx: &mut Context<Self>) {
        let task = self.testing.results.iter().find(|result| result.id == run).and_then(|result| result.tasks.iter().position(|task| task.coverage.is_some()));
        match task {
            Some(task) => self.open_coverage(run, task, false, cx),
            None => {
                self.testing.coverage.selected = None;
                cx.notify();
            }
        }
    }

    /// The service's and codeCoverageDecorations.ts's testingContextKeys.ts keys.
    pub(super) fn testing_coverage_context(&self, context: &mut crate::contextkey::KeyContext) {
        let selected = self.selected_coverage();
        let file = self.editors.active().and_then(|editor| self.file_coverage(&editor.document().uri()));
        let per_test = match &file {
            Some(file) => !file.per_test.is_empty(),
            None => selected.is_some_and(|(_, _, coverage)| !coverage.all_per_test_ids().is_empty()),
        };
        for (key, value) in [
            ("testing.isTestCoverageOpen", selected.is_some()),
            ("testing.hasPerTestCoverage", per_test),
            ("testing.isCoverageFilteredToTest", self.testing.coverage.filter_to_test.is_some()),
            ("testing.hasCoverageInFile", file.is_some()),
            ("testing.inlineCoverageEnabled", self.testing.coverage.show_inline),
            ("testing.hasInlineCoverageDetails", self.editors.active().is_some_and(|editor| self.testing.coverage.inline.get(&editor.model_id).is_some_and(|ranges| !ranges.is_empty()))),
            ("testing.coverageToolbarEnabled", self.setting("testing.coverageToolbarEnabled") != false),
        ] {
            context.insert(key.to_owned(), json!(value));
        }
    }

    /// `report.getUri` of the opened coverage for an editor's document URI.
    pub(super) fn file_coverage(&self, uri: &Value) -> Option<FileCoverage> {
        let (_, _, coverage) = self.selected_coverage()?;
        coverage.file(&CoverageUri::from_value(uri)).cloned()
    }

    /// `TestCoverageChangePerTestFilterAction`: "Entire run", then each of `tests`.
    fn pick_coverage_test(&mut self, tests: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((result, _, _)) = self.selected_coverage() else { return };
        let common_prefix = common_prefix_length(&tests);
        let mut entries = vec![Entry::Item(Item { handle: 0, label: crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/codeCoverageDisplayUtils#testing.allTests"), "Entire run").into_owned(), ..Item::default() }), Entry::Separator(None)];
        for (index, test) in tests.iter().enumerate() {
            let (label, description) = label_for_item(result, test, common_prefix);
            entries.push(Entry::Item(Item { handle: index as i64 + 1, label, description, ..Item::default() }));
        }
        let previous = self.testing.coverage.filter_to_test.as_ref().and_then(|test| tests.iter().position(|id| id == test)).map(|index| index as i64 + 1);
        let (sender, receiver) = futures::channel::oneshot::channel();
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/codeCoverageDisplayUtils#testing.pickTest"), "Pick a test to show coverage for").into_owned());
        input.set_items(entries);
        input.set_active_items(&previous.into_iter().collect::<Vec<_>>());
        let id = self.quick_inputs.add(input, Owner::Debug(Some(sender)));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
        cx.spawn(async move |this, cx| {
            let Some(handle) = receiver.await.ok().flatten().and_then(|handle| handle.parse::<usize>().ok()) else { return };
            let _ = this.update(cx, |workbench, cx| {
                workbench.testing.coverage.filter_to_test = handle.checked_sub(1).map(|index| tests[index].clone());
                cx.notify();
            });
        })
        .detach();
    }

    /// `TestCoverageChangeSortingAction`.
    fn pick_coverage_sort_order(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let orders = [
            (SortOrder::Location, crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testCoverageView#testing.coverageSortByLocation"), "Sort by Location"), crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testCoverageView#testing.coverageSortByLocationDescription"), "Files are sorted alphabetically, declarations are sorted by position")),
            (SortOrder::Coverage, crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testCoverageView#testing.coverageSortByCoverage"), "Sort by Coverage"), crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testCoverageView#testing.coverageSortByCoverageDescription"), "Files and declarations are sorted by total coverage")),
            (SortOrder::Name, crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testCoverageView#testing.coverageSortByName"), "Sort by Name"), crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testCoverageView#testing.coverageSortByNameDescription"), "Files and declarations are sorted alphabetically")),
        ];
        let entries = orders.iter().enumerate().map(|(handle, (_, label, description))| Entry::Item(Item { handle: handle as i64, label: label.to_string(), description: Some(description.to_string()), ..Item::default() })).collect();
        let (sender, receiver) = futures::channel::oneshot::channel();
        let mut input = QuickInput::new(0, Kind::QuickPick);
        input.placeholder = Some(crate::nls::localize_key(Some("vs/workbench/contrib/testing/browser/testCoverageView#testing.coverageSortPlaceholder"), "Sort the Test Coverage view...").into_owned());
        input.set_items(entries);
        let id = self.quick_inputs.add(input, Owner::Debug(Some(sender)));
        self.show_quick_input(id, window, cx);
        self.flush_quick_input_events(window, cx);
        cx.spawn(async move |this, cx| {
            let Some(handle) = receiver.await.ok().flatten().and_then(|handle| handle.parse::<usize>().ok()) else { return };
            let _ = this.update(cx, |workbench, cx| {
                workbench.testing.coverage.sort_order = orders[handle].0;
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_coverage_row(&mut self, id: &str) {
        let toggled = &mut self.testing.coverage.toggled;
        if !toggled.remove(id) {
            toggled.insert(id.to_owned());
        }
    }

    /// `TestCoverageTree.setInput`: `CurrentlyFilteredTo`, then from each top node the first file or node with
    /// several children, folders expanded and files collapsed.
    pub(super) fn coverage_rows(&self) -> Vec<CoverageRow> {
        let Some((result, _, coverage)) = self.selected_coverage() else { return Vec::new() };
        let filtered;
        let mut tree = &coverage.tree;
        let mut rows = Vec::new();
        if let Some(test) = &self.testing.coverage.filter_to_test {
            filtered = coverage.filter_tree_for_test(test);
            tree = &filtered;
            if let Some(item) = result.items.get(test) {
                let label = crate::nls::localize_args("vs/workbench/contrib/testing/browser/testCoverageView#filteredToTest", "Showing coverage for \"{0}\"", &[item.label()]);
                rows.push(CoverageRow { id: "filtered-to".into(), label, file: None, declaration: None, depth: 0, folder: false, collapsible: false, collapsed: false });
            }
        }
        let mut tops = Vec::new();
        for mut node in tree.children.values() {
            while node.value.as_ref().is_none_or(|value| value.kind != crate::testing_coverage::CoverageKind::File) && node.children.len() == 1 {
                node = node.children.values().next().expect("one child");
            }
            tops.push(node);
        }
        for node in self.sorted_coverage_nodes(tops) {
            self.push_coverage_rows(node, 0, &mut rows);
        }
        rows
    }

    fn push_coverage_rows(&self, mut node: &CoverageNode, depth: usize, rows: &mut Vec<CoverageRow>) {
        let mut label = node_label(node);
        // A folder whose only child is a folder draws with it on one row.
        while node.children.len() == 1 && node.children.values().next().is_some_and(|child| !child.children.is_empty()) {
            node = node.children.values().next().expect("one child");
            label = format!("{label}/{}", node_label(node));
        }
        let file = node.value.clone().expect("coverage nodes carry their value");
        let id = file.uri.to_uri_string();
        let folder = !node.children.is_empty();
        let collapsible = folder || file.declaration.is_some_and(|declaration| declaration.total > 0);
        // Folders start expanded, files collapsed.
        let collapsed = collapsible && folder == self.testing.coverage.toggled.contains(&id);
        rows.push(CoverageRow { id, label, file: Some(file.clone()), declaration: None, depth, folder, collapsible, collapsed });
        if !collapsible || collapsed {
            return;
        }
        if folder {
            for child in self.sorted_coverage_nodes(node.children.values().collect()) {
                self.push_coverage_rows(child, depth + 1, rows);
            }
            return;
        }
        if let Some(details) = self.cached_coverage_details(&file) {
            self.push_declaration_rows(&file, details, &declaration_tree(details), depth + 1, rows);
        }
    }

    /// `updateWithDetails`' children of an expanded file or declaration, each collapsed.
    fn push_declaration_rows(&self, file: &FileCoverage, details: &[CoverageDetail], nodes: &[DeclarationNode], depth: usize, rows: &mut Vec<CoverageRow>) {
        for node in self.sorted_declarations(nodes, details) {
            let id = format!("{}#{}", file.uri.to_uri_string(), node.detail);
            let collapsible = !node.children.is_empty();
            let collapsed = collapsible && !self.testing.coverage.toggled.contains(&id);
            let detail = details[node.detail].clone();
            let declaration = DeclarationRow { attributable: node.attributable(details), detail };
            rows.push(CoverageRow { id, label: declaration.detail.name.clone(), file: Some(file.clone()), declaration: Some(declaration), depth, folder: false, collapsible, collapsed });
            if collapsible && !collapsed {
                self.push_declaration_rows(file, details, &node.children, depth + 1, rows);
            }
        }
    }

    /// testCoverageView.ts `Sorter` of declarations.
    fn sorted_declarations<'a>(&self, nodes: &'a [DeclarationNode], details: &[CoverageDetail]) -> Vec<&'a DeclarationNode> {
        let mut nodes: Vec<_> = nodes.iter().collect();
        let name = |node: &DeclarationNode| details[node.detail].name.to_lowercase();
        match self.testing.coverage.sort_order {
            SortOrder::Location => nodes.sort_by_key(|node| details[node.detail].location.start),
            SortOrder::Name => nodes.sort_by_key(|node| name(node)),
            SortOrder::Coverage => nodes.sort_by(|a, b| {
                let tpc = |node: &DeclarationNode| node.attributable(details).map(|(statement, branch)| total_coverage_percent(statement, Some(branch), None));
                let by_tpc = match (tpc(a), tpc(b)) {
                    (Some(a), Some(b)) => b.total_cmp(&a),
                    _ => std::cmp::Ordering::Equal,
                };
                let hits = |node: &DeclarationNode| details[node.detail].count.as_number();
                by_tpc.then(hits(b).cmp(&hits(a))).then_with(|| name(a).cmp(&name(b)))
            }),
        }
        nodes
    }

    /// testCoverageView.ts `Sorter` of file nodes.
    fn sorted_coverage_nodes<'a>(&self, mut nodes: Vec<&'a CoverageNode>) -> Vec<&'a CoverageNode> {
        let value = |node: &&'a CoverageNode| node.value.clone().expect("coverage nodes carry their value");
        match self.testing.coverage.sort_order {
            SortOrder::Location | SortOrder::Name => nodes.sort_by_key(|node| value(node).uri.to_uri_string().to_lowercase()),
            SortOrder::Coverage => nodes.sort_by(|a, b| value(b).total_percent().total_cmp(&value(a).total_percent())),
        }
        nodes
    }

    /// The Test Coverage view, laid out with the testing container's panes while coverage is open.
    pub(super) fn test_coverage_view_pane(&self, cx: &mut Context<Self>) -> super::view_panes::ViewPane {
        let per_test = self.selected_coverage().is_some_and(|(_, _, coverage)| !coverage.all_per_test_ids().is_empty());
        // The `navigation` group: Change Sort Order (1), Collapse All (2), Clear Coverage (10), then the per-test filter
        // without an order.
        let filter_icon = if self.testing.coverage.filter_to_test.is_some() { "filter-filled" } else { "filter" };
        let actions = div()
            .flex()
            .child(self.search_action("sort-precedence", "testing.coverageViewChangeSorting", true, cx))
            .child(self.search_action("collapse-all", "testing.coverageViewCollapseAll", true, cx))
            .child(self.search_action("close", "testing.coverage.close", true, cx))
            .when(per_test, |actions| actions.child(self.search_action(filter_icon, "testing.coverageFilterToTest", true, cx)));
        let mut body = div().id("test-coverage-tree").flex_1().min_h_0().overflow_y_scroll().flex().flex_col();
        for row in self.coverage_rows() {
            // `onDidChangeCollapseState`: an expanded file loads its details for its declarations.
            if let Some(file) = row.file.as_ref().filter(|_| !row.folder && row.declaration.is_none() && row.collapsible && !row.collapsed) {
                self.coverage_details(file, cx);
            }
            body = body.child(self.coverage_row(row, cx));
        }
        super::view_panes::ViewPane { id: TEST_COVERAGE_VIEW, title: "Test Coverage".into(), description: None, actions: Some(actions.into_any_element()), draws_more: false, show_actions: false, body: body.into_any_element() }
    }

    /// `FileCoverageRenderer` (twistie, resource label, `ManagedTestCoverageBars`), `DeclarationCoverageRenderer` or
    /// `CurrentlyFilteredToRenderer`.
    fn coverage_row(&self, row: CoverageRow, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let foreground = self.foreground_or("icon.foreground");
        let id = row.id;
        let selected = self.testing.coverage.selected_row.as_ref() == Some(&id);
        let element = div()
            .id(gpui::SharedString::from(format!("coverage-row:{id}")))
            .h(px(ROW_HEIGHT))
            .flex_none()
            .mx(px(self.pane_row_inset()))
            .rounded(px(4.))
            .pl(px(self.tree_indent() * row.depth as f32 + 11.))
            .flex()
            .items_center()
            .cursor_pointer();
        let element = self.list_row_selection(element, selected, false, false);
        let Some(file) = row.file else {
            let label = div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(row.label);
            return element.child(div().w(px(19.)).flex_none()).child(label).on_click(cx.listener(|workbench, _: &ClickEvent, window, cx| {
                workbench.execute_command("testing.coverageFilterToTest", Vec::new(), window, cx);
            }));
        };
        let twistie_id = id.clone();
        let twistie = div().id(gpui::SharedString::from(format!("coverage-twistie:{id}"))).w(px(19.)).h_full().flex().items_center().flex_none();
        let twistie = match row.collapsible {
            true => twistie.child(self.icon(if row.collapsed { "chevron-right" } else { "chevron-down" }, 16., 16., foreground)).on_click(cx.listener(move |workbench, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                workbench.toggle_coverage_row(&twistie_id);
                cx.notify();
            })),
            false => twistie,
        };
        // testCoverageView.ts never sets `show-file-icons` on its tree, so the resource label draws no file icon.
        let label = div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(row.label);
        let (icon, bars, options) = match &row.declaration {
            Some(declaration) => {
                let icon = match declaration.detail.count.is_hit() {
                    true => self.icon("check", 16., 16., foreground),
                    false => self.icon("circle-outline", 16., 16., self.color("testing.iconUnset")),
                };
                let bars = declaration.attributable.map(|(statement, branch)| self.coverage_bars(statement, Some(branch), None, false, true));
                let location = declaration.detail.location;
                let end = if declaration.detail.position { location.start } else { location.end };
                let selection = json!({ "startLineNumber": location.start.line, "startColumn": location.start.column, "endLineNumber": end.line, "endColumn": end.column });
                (Some(icon), bars, json!({ "selection": selection, "selectionRevealType": 3 }))
            }
            None => (None, (file.kind != crate::testing_coverage::CoverageKind::Bypassed).then(|| self.coverage_bars(file.statement, file.branch, file.declaration, false, true)), Value::Null),
        };
        let open = (!row.folder).then(|| file.uri.clone());
        element.child(twistie).children(icon).child(label).children(bars).on_click(cx.listener(move |workbench, _: &ClickEvent, window, cx| {
            workbench.testing.coverage.selected_row = Some(id.clone());
            if let Some(uri) = &open {
                let uri = json!({ "scheme": uri.scheme, "authority": uri.authority, "path": uri.path });
                if let Err(error) = workbench.try_show_text_document(&uri, &options, window, cx) {
                    workbench.notify_error(error["message"].as_str().unwrap_or("Unable to open the editor").to_owned());
                }
            }
            cx.notify();
        }))
    }

    /// testCoverageBars.ts `ManagedTestCoverageBars`: the displayed percent at precision 2, then the statement, function
    /// and branch bars, or `compact` at precision 0 and one bar of the percent (testing.css `.test-coverage-bars`); the
    /// percent hidden without `overall_shown` (`overall: false`).
    pub(super) fn coverage_bars(&self, statement: CoverageCount, branch: Option<CoverageCount>, declaration: Option<CoverageCount>, compact: bool, overall_shown: bool) -> Div {
        let thresholds = self.setting("testing.coverageBarThresholds");
        let method = self.setting("testing.displayedCoveragePercent");
        let overall_stat = displayed_stat(statement, branch, declaration, method.as_str().unwrap_or("totalCoverage"));
        let overall = display_percent(overall_stat, if compact { 0 } else { 2 });
        let selector = format!("test-coverage-bars:{overall}");
        let mut bars = div().flex().flex_none().items_center().gap(px(4.)).text_size(px(11.)).mr(px(12.)).debug_selector(move || selector).when(overall_shown, |bars| bars.child(overall));
        if compact {
            return bars.child(self.coverage_bar(overall_stat, false, &thresholds));
        }
        for count in [Some(statement), declaration, branch].into_iter().flatten() {
            bars = bars.child(self.coverage_bar(count.percent(), count.total == 0, &thresholds));
        }
        bars
    }

    /// `ExplorerTestCoverageBars`: an Explorer row's compact bars while coverage is open and
    /// `testing.showCoverageInExplorer` is on.
    pub(super) fn explorer_coverage_bars(&self, path: &std::path::Path) -> Option<Div> {
        if self.setting("testing.showCoverageInExplorer") == false {
            return None;
        }
        let (_, _, coverage) = self.selected_coverage()?;
        let file = coverage.computed_for_uri(&CoverageUri::file(&path.to_string_lossy()))?;
        Some(self.coverage_bars(file.statement, file.branch, file.declaration, true, true))
    }

    /// `renderBar`: 16px wide, filled to the floored percent, in the threshold's chart color or half the foreground
    /// at a zero total.
    fn coverage_bar(&self, percent: f64, zero: bool, thresholds: &Value) -> Div {
        let color: Rgba = match zero {
            true => Rgba { a: 0.5, ..self.color("foreground") },
            false => self.color(coverage_color(percent, thresholds)),
        };
        let fill = Rgba { a: color.a * 0.7, ..color };
        div().relative().w(px(16.)).h(px(8.)).border_1().border_color(color).rounded(px(2.)).overflow_hidden().child(div().absolute().left_0().top_0().bottom_0().w(px((percent * 16.).floor() as f32)).bg(fill))
    }

    /// codeCoverageDecorations.ts `apply` for the gutter: each line's `coverage-deco-hit` and `coverage-deco-miss`
    /// from the statements and branches of the file's details, loaded once per file and test filter.
    pub(super) fn coverage_lines(&self, uri: &Value, line_count: usize, cx: &mut Context<Self>) -> HashMap<usize, LineCoverage> {
        let mut lines = HashMap::new();
        let Some(file) = self.file_coverage(uri) else { return lines };
        let Some(details) = self.coverage_details(&file, cx) else { return lines };
        for range in detail_ranges(details) {
            let Some(hit) = range.hit(details) else { continue };
            // A report's lines are the extension's: the model's line range bounds them (`validateRange`).
            let start = (range.range.start.line as usize).max(1);
            let end = (range.range.end.line as usize).min(line_count);
            for line in start..=end {
                let marks: &mut LineCoverage = lines.entry(line - 1).or_default();
                if hit { marks.hit = true } else { marks.miss = true }
            }
        }
        lines
    }

    /// codeCoverageDecorations.ts `apply` with `testing.coverageMinimapEnabled`: each covered or missed line in the
    /// minimap's gutter, as `(first line, last line, color)`. A line both hit and missed shows the miss.
    pub(super) fn coverage_minimap_lines(&self, uri: &Value, line_count: usize, cx: &mut Context<Self>) -> Vec<(usize, usize, Rgba)> {
        if self.setting("testing.coverageMinimapEnabled") == json!(false) {
            return Vec::new();
        }
        let (hit, miss) = (self.color("testing.coveredMinimapBackground"), self.color("testing.uncoveredMinimapBackground"));
        let mut lines: Vec<_> = self.coverage_lines(uri, line_count, cx).into_iter().map(|(line, marks)| (line, line, if marks.miss { miss } else { hit })).collect();
        lines.sort_by_key(|(line, ..)| *line);
        lines
    }

    /// `navigateToMissedLine`: the cursor to the first column of the nearest missed range's start line after (`next`)
    /// or before the cursor's line, else the first or last one, revealed in the center. Empty ranges do not count.
    fn go_to_missed_line(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(editor) = self.editors.active() else { return };
        let (current, line_count) = (editor.selections[0].head.line, editor.document().lines.len());
        let Some(file) = self.file_coverage(&editor.document().uri()) else { return };
        let Some(details) = self.cached_coverage_details(&file) else { return };
        let mut missed = Vec::new();
        for range in detail_ranges(details) {
            if range.hit(details) == Some(false) && !range.range.is_empty() {
                missed.push((range.range.start.line as usize).clamp(1, line_count) - 1);
            }
        }
        let target = match next {
            true => missed.iter().filter(|line| **line > current).min().or(missed.iter().min()),
            false => missed.iter().filter(|line| **line < current).max().or(missed.iter().max()),
        };
        let Some(&line) = target else { return };
        let position = crate::editor::Position::new(line, 0);
        let viewport = self.editors.viewport;
        let editor = self.editors.active_mut().expect("checked above");
        editor.set_selections(vec![crate::editor::Selection { anchor: position, head: position }]);
        editor.reveal_range(position, position, crate::editor::VerticalReveal::Center, viewport);
        self.cursor_position_changed(Cursor { moved: true, source: "api", reveal: Reveal::Nothing }, cx);
        self.editor_scrolled(cx);
        cx.notify();
    }

    /// The opened coverage's details of a file for the test filter, loaded on first ask.
    pub(super) fn coverage_details(&self, file: &FileCoverage, cx: &mut Context<Self>) -> Option<&[CoverageDetail]> {
        let (_, _, coverage) = self.selected_coverage()?;
        let key = (file.uri.clone(), self.testing.coverage.filter_to_test.clone());
        if !coverage.details.contains_key(&key) {
            let (selected, file_id) = (self.testing.coverage.selected.clone().expect("open"), file.id.clone());
            cx.spawn(async move |this, cx| this.update(cx, |workbench, cx| workbench.load_coverage_details(selected, key, file_id, cx))).detach();
        }
        self.cached_coverage_details(file)
    }

    /// The opened coverage's loaded details of a file for the test filter.
    pub(super) fn cached_coverage_details(&self, file: &FileCoverage) -> Option<&[CoverageDetail]> {
        let (_, _, coverage) = self.selected_coverage()?;
        coverage.details.get(&(file.uri.clone(), self.testing.coverage.filter_to_test.clone()))?.as_deref()
    }

    /// `FileCoverage.details` / `detailsForTest`: `$getCoverageDetails` of the file's id, cached on the coverage
    /// with `None` while it loads.
    fn load_coverage_details(&mut self, selected: (String, String), key: crate::testing_coverage::DetailsKey, file_id: String, cx: &mut Context<Self>) {
        let Some(coverage) = self.coverage_of_mut(&selected) else { return };
        if coverage.details.contains_key(&key) {
            return;
        }
        coverage.details.insert(key.clone(), None);
        let reply = self.host.call_cancellable("ExtHostTesting", "$getCoverageDetails", vec![json!(file_id), json!(key.1)]);
        cx.spawn(async move |this, cx| {
            let details = match reply.await {
                Ok(Ok(Value::Array(details))) => details.iter().filter_map(crate::testing_coverage::CoverageDetail::from_value).collect(),
                _ => Vec::new(),
            };
            let _ = this.update(cx, |workbench, cx| {
                if let Some(coverage) = workbench.coverage_of_mut(&selected) {
                    coverage.details.insert(key, Some(details));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn coverage_of_mut(&mut self, (result, task): &(String, String)) -> Option<&mut TestCoverage> {
        let result = self.testing.result_mut(result)?;
        result.tasks.iter_mut().find(|candidate| &candidate.id == task)?.coverage.as_mut()
    }

    /// The `coverage-deco-gutter` background of a line number: covered, uncovered, or both striped (testing.css).
    pub(super) fn coverage_gutter(&self, line: LineCoverage) -> Option<Div> {
        let (hit, miss) = (self.color("testing.coveredGutterBackground"), self.color("testing.uncoveredGutterBackground"));
        let high_contrast = self.theme.kind.is_high_contrast();
        let fill = div().absolute().inset_0();
        let fill = match (line.hit, line.miss) {
            (false, false) => return None,
            (true, true) => fill.child(super::editor_view::quick_diff::stripes(hit, miss, 6., true)),
            _ if high_contrast => fill,
            (true, false) => fill.bg(hit),
            (false, true) => fill.bg(miss),
        };
        // testing.css `.hc-black .coverage-deco-gutter::before`: borders and no fill, though the striped rule outranks
        // it; a line both hit and missed takes the miss rule's border color, declared last.
        Some(match high_contrast {
            true => fill.border_t(px(3.)).border_b(px(3.)).border_l(px(5.)).border_color(if line.miss { miss } else { hit }),
            false => fill,
        })
    }
}

fn node_label(node: &CoverageNode) -> String {
    node.value.as_ref().expect("coverage nodes carry their value").uri.basename().to_owned()
}

/// testId.ts `getLengthOfCommonPrefix`: bounded by the number of tests, not the paths' length, as upstream.
fn common_prefix_length(tests: &[String]) -> usize {
    if tests.is_empty() {
        return 0;
    }
    let paths: Vec<Vec<&str>> = tests.iter().map(|test| test.split('\0').collect()).collect();
    let mut common = 0;
    while common < paths.len() - 1 {
        for pair in paths.windows(2) {
            if pair[0].get(common) != pair[1].get(common) {
                return common;
            }
        }
        common += 1;
    }
    common
}

/// codeCoverageDisplayUtils.ts `getLabelForItem`: the test's label, its parents past the common prefix described.
fn label_for_item(result: &TestResult, test: &str, common_prefix: usize) -> (String, Option<String>) {
    let mut ids = vec![test];
    while let Some(parent) = parent_id(ids[ids.len() - 1]) {
        ids.push(parent);
    }
    let mut parts = Vec::new();
    for id in ids.into_iter().rev() {
        let Some(item) = result.items.get(id) else { break };
        parts.push(item.label().to_owned());
    }
    let relevant = parts.get(common_prefix..).unwrap_or_default();
    match relevant {
        [] => (String::new(), None),
        [only] => (only.clone(), None),
        [parents @ .., last] => (last.clone(), Some(parents.join(" \u{203A} "))),
    }
}
