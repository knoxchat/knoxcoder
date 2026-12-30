use std::collections::HashMap;

use serde_json::json;

use super::*;
use crate::scm_history::COLOR_REGISTRY;

fn item(id: &str, parents: &[&str]) -> HistoryItem {
    HistoryItem { id: id.into(), parent_ids: parents.iter().map(|parent| parent.to_string()).collect(), ..HistoryItem::default() }
}

fn merge_graph(items: &[HistoryItem]) -> Vec<HistoryItemViewModel> {
    to_history_item_view_models(items, &HashMap::new(), None, None, None, false, false, None)
}

/// M merges A and B, which both come from C.
fn merge_items() -> Vec<HistoryItem> {
    vec![item("M", &["A", "B"]), item("A", &["C"]), item("B", &["C"]), item("C", &[])]
}

#[test]
fn merge_commit_branches_out_and_joins_back() {
    use Segment::*;
    let [fg1, fg2, ..] = COLOR_REGISTRY;
    let view_models = merge_graph(&merge_items());

    let merge = &view_models[0];
    assert_eq!(
        graph_paths(merge),
        [
            GraphPath { color: fg2, width: 1., segments: vec![Move(11., 11.), Arc { radius: 11., sweep: true, x: 22., y: 22. }, Move(11., 11.), Line(11., 11.)] },
            GraphPath { color: fg1, width: 1., segments: vec![Move(11., 11.), Line(11., 22.)] },
        ]
    );
    assert_eq!(graph_discs(merge), [(7., None), (5., Some(fg1)), (4., None), (2., Some(fg1))]);

    let join = &view_models[3];
    assert_eq!(
        graph_paths(join),
        [
            GraphPath { color: fg2, width: 1., segments: vec![Move(22., 0.), Arc { radius: 11., sweep: true, x: 11., y: 11. }, Line(11., 11.)] },
            GraphPath { color: fg1, width: 1., segments: vec![Move(11., 0.), Line(11., 11.)] },
        ]
    );
    assert_eq!(graph_discs(join), [(6., None), (4., Some(fg1))]);
}

#[test]
fn history_options_ask_for_the_ref_revisions_after_the_loaded_items() {
    let current = HistoryItemRef { id: "refs/heads/main".into(), revision: Some("abc".into()), ..HistoryItemRef::default() };
    let remote = HistoryItemRef { id: "refs/remotes/origin/main".into(), ..HistoryItemRef::default() };
    let options = history_options(&[current, remote], 50, 100);
    assert_eq!(options, json!({ "historyItemRefs": ["abc", "refs/remotes/origin/main"], "limit": 50, "skip": 100 }));
}

#[test]
fn load_more_follows_a_page_that_ends_before_the_root() {
    let items = merge_items();
    assert!(has_more(&merge_graph(&items[..3])));
    assert!(!has_more(&merge_graph(&items)));
    assert!(!has_more(&[]));
}

#[test]
fn changes_of_an_item_compare_it_with_its_first_parent() {
    let view_models = merge_graph(&merge_items());
    let refs = CurrentRefs::default();
    assert_eq!(changes_request(&view_models[0], &refs, None), Some(("M".into(), Some("A".into()))));
    assert_eq!(changes_request(&view_models[3], &refs, None), Some(("C".into(), None)));
}

fn reference(id: &str, category: Option<&str>) -> HistoryItemRef {
    HistoryItemRef { id: id.into(), name: id.rsplit('/').next().unwrap().into(), category: category.map(str::to_string), ..HistoryItemRef::default() }
}

// scmHistoryViewPane.ts `_resolveHistoryItemFilter`.
#[test]
fn a_refs_filter_keeps_the_refs_still_there_and_falls_back_to_auto() {
    let current = [Some(reference("refs/heads/main", None)), None, None];
    let filter = RefsFilter::Refs(vec!["refs/heads/a".into(), "refs/heads/gone".into()]);
    let answer = vec![reference("refs/heads/a", None), reference("refs/heads/b", None)];
    let (filter, refs) = resolve_refs_filter(&filter, answer, &current);
    assert_eq!(filter, RefsFilter::Refs(vec!["refs/heads/a".into()]));
    assert_eq!(refs.len(), 1);
    let (filter, refs) = resolve_refs_filter(&RefsFilter::Refs(vec!["refs/heads/gone".into()]), vec![reference("refs/heads/a", None)], &current);
    assert_eq!((filter, refs[0].id.as_str()), (RefsFilter::Auto, "refs/heads/main"));
    let (filter, refs) = resolve_refs_filter(&RefsFilter::All, vec![reference("refs/heads/a", None), reference("refs/tags/v1", None)], &current);
    assert_eq!((filter, refs.len()), (RefsFilter::All, 2));
}

// `_getGraphColorMap`: the current refs keep their colors, the filter's other refs take their item's.
#[test]
fn graph_color_map_colors_only_the_current_refs() {
    let current = HistoryItemRef { color: Some(HISTORY_ITEM_REF_COLOR), ..reference("refs/heads/main", None) };
    let refs = [Some(current.clone()), None, None];
    let colors = graph_color_map(&refs, &[current, reference("refs/heads/a", None)]);
    assert_eq!(colors.get("refs/heads/main"), Some(&Some(HISTORY_ITEM_REF_COLOR)));
    assert_eq!(colors.get("refs/heads/a"), Some(&None));
    let detached = graph_color_map(&[None, None, None], &[reference("refs/heads/a", None)]);
    assert_eq!(detached.get("refs/heads/a"), Some(&None));
}

// `SCMHistoryItemRefsActionViewItem.updateLabel`.
#[test]
fn the_picker_label_names_the_filter() {
    let current = [Some(reference("refs/heads/main", None)), Some(reference("refs/remotes/origin/main", None)), None];
    assert_eq!(refs_filter_label(&RefsFilter::Auto, &[], &current), ("Auto".into(), "main, main".into()));
    assert_eq!(refs_filter_label(&RefsFilter::All, &[], &current).0, "All");
    let one = [reference("refs/heads/a", None)];
    assert_eq!(refs_filter_label(&RefsFilter::Refs(vec!["refs/heads/a".into()]), &one, &current), ("a".into(), "a".into()));
    let two = [reference("refs/heads/a", None), reference("refs/heads/b", None)];
    assert_eq!(refs_filter_label(&RefsFilter::Refs(vec!["refs/heads/a".into(), "refs/heads/b".into()]), &two, &current), ("2 Items".into(), "a, b".into()));
}

// `HistoryItemRefPicker`: All and Auto exclude each other and the refs.
#[test]
fn all_and_auto_are_exclusive_in_the_ref_picker() {
    use super::ref_picker::{accepted_filter, exclusive_selection};
    let id = |handle: i64| ["all", "auto", "refs/heads/a", "refs/heads/b"][handle as usize].to_string();
    assert_eq!(exclusive_selection(&[1], &[1, 2], id), vec![2]);
    assert_eq!(exclusive_selection(&[2], &[0, 2], id), vec![0]);
    assert_eq!(exclusive_selection(&[2, 3], &[1, 2, 3], id), vec![1]);
    assert_eq!(exclusive_selection(&[2, 3], &[2], id), vec![2]);
    let refs = [reference("refs/heads/a", None), reference("refs/heads/b", None)];
    assert_eq!(accepted_filter(&[2, 3], &refs), Some(RefsFilter::Refs(vec!["refs/heads/a".into(), "refs/heads/b".into()])));
    assert_eq!(accepted_filter(&[1], &refs), Some(RefsFilter::Auto));
    assert_eq!(accepted_filter(&[], &refs), None);
}

// `_createQuickPickItems`: All, Auto, then the refs by category; a list filter's refs move up and are selected.
#[test]
fn the_ref_picker_groups_refs_by_category() {
    use super::ref_picker::ref_picker_items;
    use crate::quick_input::Entry;
    let refs = || vec![reference("refs/tags/v1", Some("tags")), reference("refs/heads/a", Some("branches")), reference("refs/heads/b", Some("branches"))];
    let labels = |entries: &[Entry]| -> Vec<String> {
        entries
            .iter()
            .map(|entry| match entry {
                Entry::Item(item) => item.label.clone(),
                Entry::Separator(label) => format!("--{}", label.clone().unwrap_or_default()),
                Entry::Header(header) => header.label.clone(),
            })
            .collect()
    };
    let (entries, _, selected) = ref_picker_items(refs(), &RefsFilter::Auto);
    assert_eq!(labels(&entries), ["All", "Auto", "--branches", "a", "b", "--tags", "v1"]);
    assert_eq!(selected, [1]);
    let (entries, ordered, selected) = ref_picker_items(refs(), &RefsFilter::Refs(vec!["refs/tags/v1".into()]));
    assert_eq!(labels(&entries), ["All", "Auto", "--", "v1", "--branches", "a", "b"]);
    assert_eq!(ordered[selected[0] as usize - 2].id, "refs/tags/v1");
}

struct HistoryRow(gpui::Entity<Workbench>, HistoryItemViewModel);

impl gpui::Render for HistoryRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0.update(cx, |workbench, cx| workbench.scm_history_item_row(1, 0, &self.1, false, cx))
    }
}

#[gpui::test]
fn a_subject_draws_its_icons(cx: &mut gpui::TestAppContext) {
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let view_model = merge_graph(&[HistoryItem { subject: "$(github) Merge pull request".into(), ..item("M", &[]) }]).remove(0);
    let (_, cx) = cx.add_window_view(|_, cx| {
        let workbench = cx.new(|cx| Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx));
        HistoryRow(workbench, view_model)
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("codicon-github").is_some());
}

/// scmHistoryViewPane.test.ts "sorts history item changes by path in list mode" (#349929).
#[test]
fn sorts_history_item_changes_by_path_in_list_mode() {
    let paths = ["Hausgeist.UnitTests/Tests.cs", "Hausgeist/Program.cs", "Zeta.md", "alpha.md", "docs/readme.md"];
    let mut changes: Vec<Value> = paths.iter().map(|path| json!({ "uri": { "path": format!("/repo/{path}") } })).collect();
    sort_history_item_changes(&mut changes);
    let sorted: Vec<&str> = changes.iter().map(|change| &change["uri"]["path"].as_str().unwrap()["/repo/".len()..]).collect();
    assert_eq!(sorted, ["alpha.md", "Zeta.md", "docs/readme.md", "Hausgeist/Program.cs", "Hausgeist.UnitTests/Tests.cs"]);
}

#[test]
fn scm_graph_localizes_filter_hover_and_change_title_without_translating_refs_or_git_markdown() {
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/contrib/scm/browser/scmHistoryViewPane": {
            "all": "Wszystkie", "allHistoryItemRefs": "Wszystkie odwołania", "auto": "Automatycznie",
            "items": "Elementy: {0}", "incomingChanges": "Zmiany przychodzące",
            "scmGraphViewOutdated": "Kliknij {0}, aby odświeżyć wykres."
        }
    }));
    let refs = [reference("refs/heads/All", None), reference("refs/heads/Auto", None)];
    let current = CurrentRefs::default();
    assert_eq!(refs_filter_label(&RefsFilter::All, &[], &current), ("Wszystkie".into(), "Wszystkie odwołania".into()));
    assert_eq!(refs_filter_label(&RefsFilter::Auto, &[], &current).0, "Automatycznie");
    let filter = RefsFilter::Refs(refs.iter().map(|reference| reference.id.clone()).collect());
    assert_eq!(refs_filter_label(&filter, &refs, &current), ("Elementy: 2".into(), "All, Auto".into()));
    let (entries, _, _) = ref_picker::ref_picker_items(refs.to_vec(), &filter);
    let crate::quick_input::Entry::Item(all) = &entries[0] else { panic!() };
    assert_eq!((all.label.as_str(), all.description.as_deref()), ("Wszystkie", Some("Wszystkie odwołania")));
    assert_eq!(outdated_hover(), HoverContent::Markdown(json!({ "value": "Kliknij $(refresh), aby odświeżyć wykres.", "supportThemeIcons": true })));
    let tooltip = json!([{ "value": "$(account) **All**" }, { "value": "Zmieniono plik Auto" }]);
    let commit = HistoryItem { message: "All".into(), tooltip: Some(tooltip.clone()), ..item("a", &[]) };
    assert_eq!(history_item_hover(&commit), HoverContent::Markdown(tooltip));
    let path = json!({ "path": "/repo/All" });
    assert_eq!(change_title(&item(SCM_INCOMING_HISTORY_ITEM_ID, &["abc"]), &path, &path), "All (abc) ↔ All (Zmiany przychodzące)");
}

/// scmHistory.ts `toHistoryItemHoverContent` with `includeReferences` (scmHistoryViewPane.ts): before the last section,
/// the commands, a label per reference, in the reference's color on `historyItemHoverLabelForeground`, else on the
/// default label colors, with its icon and name; a lone tooltip or a commit without references stays as it comes.
#[test]
fn a_history_item_hover_shows_the_references_before_the_commands() {
    let reference = |name: &str, icon: &str, color: Option<ColorId>| HistoryItemRef { id: format!("refs/{name}"), name: name.into(), color, icon: Some(json!({ "id": icon })), ..HistoryItemRef::default() };
    let tooltip = json!([{ "value": "$(account) **Ana**" }, { "value": "[abc1234](command:git.viewCommit)", "isTrusted": { "enabledCommands": ["git.viewCommit"] } }]);
    let references = vec![reference("main", "target", Some(HISTORY_ITEM_REF_COLOR)), reference("origin/main", "cloud", Some(HISTORY_ITEM_REMOTE_REF_COLOR)), reference("v0.21.0", "tag", None)];
    let commit = HistoryItem { tooltip: Some(tooltip.clone()), references, ..item("a", &[]) };
    let HoverContent::Markdown(Value::Array(sections)) = history_item_hover(&commit) else { panic!("not markdown sections") };
    let label = |name: &str, icon: &str, foreground: &str, background: &str| {
        format!("<span title=\"{name}\" style=\"color:var(--vscode-scmGraph-{foreground});background-color:var(--vscode-scmGraph-{background});border-radius:10px;\">&nbsp;$({icon})&nbsp;{name}&nbsp;&nbsp;</span>")
    };
    let value = [
        label("main", "target", "historyItemHoverLabelForeground", "historyItemRefColor"),
        label("origin/main", "cloud", "historyItemHoverLabelForeground", "historyItemRemoteRefColor"),
        label("v0.21.0", "tag", "historyItemHoverDefaultLabelForeground", "historyItemHoverDefaultLabelBackground"),
    ]
    .concat()
        + "\n\n---\n\n";
    assert_eq!(sections, [tooltip[0].clone(), json!({ "value": value, "supportHtml": true, "supportThemeIcons": true, "class": "history-item-hover-references" }), tooltip[1].clone()]);

    // The name is encoded in the title (`$` too) and escaped as text (`MarkdownString.appendText`).
    let odd = HistoryItem { references: vec![reference("a\"<b>_$(x)", "git-branch", None)], ..commit.clone() };
    let HoverContent::Markdown(sections) = history_item_hover(&odd) else { panic!("not markdown") };
    let value = sections[1]["value"].as_str().unwrap();
    assert!(value.starts_with("<span title=\"a&quot;&lt;b&gt;_&#36;(x)\" "), "{value}");
    assert!(value.contains("&nbsp;$(git-branch)&nbsp;a\"<b\\>\\_$\\(x\\)&nbsp;&nbsp;</span>"), "{value}");

    assert_eq!(history_item_hover(&HistoryItem { references: Vec::new(), ..commit.clone() }), HoverContent::Markdown(tooltip));
    let single = json!({ "value": "Fix the cursor" });
    assert_eq!(history_item_hover(&HistoryItem { tooltip: Some(single.clone()), ..commit }), HoverContent::Markdown(single));
}

/// scmHistoryViewPane.ts `HistoryItemLoadMoreRenderer` with `scm.graph.pageOnScroll` on (default) vs off:
/// scrolling the load-more row into view automatically requests the next page without clicking, stops once an empty
/// page arrives, and stays manual when `scm.graph.pageOnScroll` is false.
#[gpui::test]
fn scm_graph_auto_loads_more_commits_on_scroll_and_respects_page_on_scroll_setting(cx: &mut gpui::TestAppContext) {
    use std::path::Path;

    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = crate::theme::load_theme(&[exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-scm-graph-scroll-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), settings, crate::host_sync::HostSync::new(sender), cx));

    let page_commits = |start: usize, count: usize| -> Value {
        Value::Array(
            (start..start + count)
                .map(|i| json!({ "id": format!("c{i}"), "parentIds": [format!("c{}", i + 1)], "subject": format!("Commit {i}"), "message": format!("Commit {i}") }))
                .collect(),
        )
    };
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
        cx.run_until_parked();
    };
    let take_history_calls = || -> Vec<crate::host_sync::HostMessage> {
        receiver.try_iter().filter(|message| message.method == "$provideHistoryItems").collect()
    };

    workbench.update_in(cx, |workbench, window, cx| {
        let input = json!({ "scheme": "vscode-scm", "path": "git/scm0/input" });
        drop(workbench.handle_scm_request("$registerSourceControl", &[json!(0), Value::Null, json!("git"), json!("Git"), json!({ "scheme": "file", "path": "/w/repo" }), Value::Null, input], window, cx));
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "hasHistoryProvider": true })], window, cx));
        drop(workbench.handle_scm_request("$onDidChangeHistoryProviderCurrentHistoryItemRefs", &[json!(0), json!({ "id": "refs/heads/main", "name": "main", "revision": "c0" }), Value::Null, Value::Null], window, cx));
        drop(workbench.execute_command("workbench.view.scm", Vec::new(), window, cx));
    });
    draw(cx);

    // Answer the initial page with 60 commits so the load-more row sits below the viewport.
    let mut initial = take_history_calls();
    assert_eq!(initial.len(), 1, "initial graph load requests page 1");
    assert_eq!(initial[0].args[1]["skip"], json!(0));
    initial.remove(0).reply.unwrap().send(Ok(page_commits(0, 60))).unwrap();
    draw(cx);
    assert!(take_history_calls().is_empty(), "offscreen load-more row does not auto-load before scrolling");

    // Scroll to the bottom of the graph list: the load-more row enters view and automatically requests page 2.
    workbench.update(cx, |workbench, cx| {
        workbench.set_list_scroll(crate::workbench::list_scroll::ListId::Scrollable("scm-graph-list"), gpui::point(0., 1e6), cx);
    });
    draw(cx);
    let mut second = take_history_calls();
    assert_eq!(second.len(), 1, "scrolling to the bottom automatically loads the next page");
    assert_eq!(second[0].args[1]["skip"], json!(60));

    // Answer with an empty page: graph marks itself exhausted and stops requesting.
    second.remove(0).reply.unwrap().send(Ok(json!([]))).unwrap();
    draw(cx);
    assert!(take_history_calls().is_empty(), "an empty page stops auto-loading");
    assert!(cx.debug_bounds("scm-graph-load-more").is_none(), "exhausted graph hides load-more row");

    // With `scm.graph.pageOnScroll: false`, scrolling to the bottom does not auto-load; clicking does.
    workbench.update_in(cx, |workbench, _window, cx| {
        workbench.settings.lock().unwrap().update_value_derived("scm.graph.pageOnScroll", Some(&json!(false))).unwrap();
        workbench.refresh_scm_graph(cx);
    });
    draw(cx);
    let mut manual_first = take_history_calls();
    assert_eq!(manual_first.len(), 1);
    manual_first.remove(0).reply.unwrap().send(Ok(page_commits(0, 60))).unwrap();
    draw(cx);
    workbench.update(cx, |workbench, cx| {
        workbench.set_list_scroll(crate::workbench::list_scroll::ListId::Scrollable("scm-graph-list"), gpui::point(0., 1e6), cx);
    });
    draw(cx);
    assert!(take_history_calls().is_empty(), "pageOnScroll=false does not auto-load on scroll");
    let button = cx.debug_bounds("scm-graph-load-more").expect("manual Load More... row is visible");
    cx.simulate_click(button.center(), gpui::Modifiers::none());
    draw(cx);
    let manual_second = take_history_calls();
    assert_eq!(manual_second.len(), 1, "clicking Load More... loads the next page when pageOnScroll is false");
    let _ = std::fs::remove_dir_all(dir);
}
