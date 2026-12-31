use std::path::Path;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;

/// A folder with `a.txt` (plaintext) open in the active editor.
fn open<'a>(cx: &'a mut TestAppContext, name: &str) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-language-status-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "text\n").unwrap();
    let workspace = config::workspace::Workspace::folder(dir.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (sender, _receiver) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(sender), cx);
        workbench.register_language_status();
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        workbench
    });
    cx.run_until_parked();
    (workbench, cx)
}

fn status(id: &str, severity: u64, source: &str, selector: Value) -> Value {
    json!({ "id": id, "name": id, "selector": selector, "severity": severity, "label": format!("$(check) {id}"), "detail": "", "busy": false, "source": source })
}

fn set(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, handle: u64, status: Value) {
    workbench.update(cx, |workbench, cx| workbench.set_language_status(handle, status, cx));
}

fn ids(statuses: &[Status]) -> Vec<String> {
    statuses.iter().map(|status| status.id.clone()).collect()
}

fn view(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> LanguageStatusView {
    workbench.read_with(cx, |workbench, _| workbench.language_status_view())
}

fn run(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, command: &str, id: &str) {
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command(command, vec![json!(id)], window, cx));
}

fn stored(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, key: &str) -> Option<String> {
    workbench.read_with(cx, |workbench, _| workbench.profile_storage.lock().unwrap().get(key).map(str::to_owned))
}

#[gpui::test]
fn statuses_of_the_model_sort_by_severity_source_and_id_then_score(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "order");
    set(&workbench, cx, 1, status("b", 1, "S", json!("plaintext")));
    set(&workbench, cx, 2, status("a", 1, "S", json!("*")));
    set(&workbench, cx, 3, status("z", 3, "Z", json!("*")));
    set(&workbench, cx, 4, status("c", 1, "A", json!("*")));
    set(&workbench, cx, 5, status("r", 3, "A", json!("rust")));
    assert_eq!(ids(&view(&workbench, cx).combined), ["z", "c", "a", "b"]);

    let mut exact = status("same", 1, "T", json!("plaintext"));
    exact["label"] = json!("exact");
    set(&workbench, cx, 6, exact);
    let mut any = status("same", 1, "T", json!("*"));
    any["label"] = json!("any");
    set(&workbench, cx, 7, any);
    let labels: Vec<String> = view(&workbench, cx).combined.iter().filter(|status| status.id == "same").map(|status| status.label.clone()).collect();
    assert_eq!(labels, ["exact", "any"]);
}

#[gpui::test]
fn the_combined_entry_shows_the_first_severity_or_the_spinner_of_an_unpinned_busy_status(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "combined");
    assert_eq!(view(&workbench, cx).combined_text(), None);
    set(&workbench, cx, 1, status("info", 1, "S", json!("*")));
    assert_eq!(view(&workbench, cx).combined_text(), Some("$(bracket)"));
    set(&workbench, cx, 2, status("warning", 2, "S", json!("*")));
    assert_eq!(view(&workbench, cx).combined_text(), Some("$(bracket-dot)"));
    set(&workbench, cx, 3, status("error", 3, "S", json!("*")));
    assert_eq!(view(&workbench, cx).combined_text(), Some("$(bracket-error)"));

    let mut busy = status("info", 1, "S", json!("*"));
    busy["busy"] = json!(true);
    set(&workbench, cx, 1, busy);
    assert_eq!(view(&workbench, cx).combined_text(), Some(BUSY));
    run(&workbench, cx, PIN, "info");
    assert_eq!(view(&workbench, cx).combined_text(), Some("$(bracket-error)"));
    workbench.update(cx, |workbench, cx| {
        let (combined, dedicated) = workbench.language_status_items(workbench.color("statusBar.foreground"), cx);
        assert!(combined.is_some());
        assert_eq!(dedicated.len(), 1);
    });
}

#[gpui::test]
fn pinning_moves_a_status_into_its_own_entry_and_persists(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "pin");
    let mut warning = status("lint", 2, "S", json!("*"));
    warning["command"] = json!({ "id": "lint.run", "title": "Run", "arguments": [1] });
    set(&workbench, cx, 1, warning);
    set(&workbench, cx, 2, status("other", 1, "S", json!("*")));
    let rows = hover_rows(&view(&workbench, cx));
    assert_eq!(rows[0], HoverRow { severity: Some(("info", Some("notificationsInfoIcon.foreground"))), label: "$(check) lint".into(), detail: String::new(), command: Some(("Run".into(), "lint.run".into(), vec![json!(1)], None)), pinned: false, id: "lint".into() });
    assert_eq!((rows[1].severity, rows[1].pinned), (Some(("check", None)), false));

    run(&workbench, cx, PIN, "lint");
    let pinned = view(&workbench, cx);
    assert_eq!(ids(&pinned.dedicated), ["lint"]);
    assert_eq!(ids(&pinned.combined), ["lint", "other"]);
    assert_eq!(stored(&workbench, cx, KEY_DEDICATED_ITEMS).as_deref(), Some(r#"["lint"]"#));
    let entry = dedicated_entry(&pinned.dedicated[0]);
    assert_eq!((entry.entry_id.as_str(), entry.text.as_str(), entry.kind, entry.command), ("status.languageStatus.lint", "$(check) lint", Some("warning"), Some(json!({ "id": "lint.run", "arguments": [1] }))));
    assert!(hover_rows(&pinned)[0].pinned);

    run(&workbench, cx, UNPIN, "lint");
    assert!(view(&workbench, cx).dedicated.is_empty());
    assert_eq!(stored(&workbench, cx, KEY_DEDICATED_ITEMS), None);
}

#[gpui::test]
fn removing_a_status_drops_it_and_its_entry(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "remove");
    set(&workbench, cx, 1, status("a", 1, "S", json!("*")));
    set(&workbench, cx, 2, status("b", 1, "S", json!("*")));
    run(&workbench, cx, PIN, "a");
    workbench.update(cx, |workbench, cx| workbench.remove_language_status(1, cx));
    let after = view(&workbench, cx);
    assert_eq!(ids(&after.combined), ["b"]);
    assert!(after.dedicated.is_empty());
    workbench.update(cx, |workbench, cx| workbench.remove_language_status(2, cx));
    assert_eq!(view(&workbench, cx).combined_text(), None);
}

#[gpui::test]
fn a_changed_status_wiggles_when_new_to_the_user_or_severe_and_flashes_when_severe(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "attention");
    let attention = |workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.language_status.serial, workbench.language_status.wiggle, workbench.language_status.flash));
    set(&workbench, cx, 1, status("a", 1, "S", json!("*")));
    assert_eq!(attention(&workbench, cx), (1, true, false));
    set(&workbench, cx, 1, status("a", 1, "S", json!("*")));
    assert_eq!(attention(&workbench, cx).0, 1, "an unchanged view model does not animate again");

    workbench.update(cx, |workbench, _| {
        for _ in 0..3 {
            workbench.language_status.serial += 1;
            workbench.count_language_status_interaction();
            workbench.count_language_status_interaction();
        }
    });
    assert_eq!(stored(&workbench, cx, KEY_INTERACT_COUNT).as_deref(), Some("3"));
    set(&workbench, cx, 2, status("b", 1, "S", json!("*")));
    assert_eq!((attention(&workbench, cx).1, attention(&workbench, cx).2), (false, false));
    set(&workbench, cx, 3, status("c", 2, "S", json!("*")));
    assert_eq!((attention(&workbench, cx).1, attention(&workbench, cx).2), (true, true));
    let mut busy = status("d", 3, "S", json!("*"));
    busy["busy"] = json!(true);
    set(&workbench, cx, 4, busy);
    assert_eq!((attention(&workbench, cx).1, attention(&workbench, cx).2), (false, false));

    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("editor.inlayHints.Reset", vec![], window, cx));
    assert_eq!(stored(&workbench, cx, KEY_INTERACT_COUNT), None);
}

/// limitIndicator.test.ts "distinguishes diagnostic truncation from editor highlight limits".
#[gpui::test]
fn too_many_problems_warn_whether_the_editor_or_the_source_cut_them(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "limit-problems");
    let uri = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().uri());
    let mut details = Vec::new();
    for (count, truncated) in [(5000, false), (5001, false), (1001, true), (5001, true), (5000, false)] {
        let markers: Vec<Value> = (0..count).map(|index| json!({ "severity": 8, "message": format!("problem {}", index + 1), "startLineNumber": index + 1, "startColumn": 1, "endLineNumber": index + 1, "endColumn": 2 })).collect();
        workbench.update(cx, |workbench, cx| workbench.change_many_markers("test", &json!([[uri.clone(), markers, truncated]]), cx));
        details.push(view(&workbench, cx).combined.iter().filter(|status| status.id == "diagnosticsLimitInfo").map(|status| status.detail.clone()).collect::<Vec<_>>());
    }
    let expected: [&[&str]; 5] = [
        &[],
        &["Only 5000 problems are rendered in the editor for performance reasons."],
        &["Some problems are not shown in the problems view for performance reasons."],
        &["Some problems are not shown in the problems view, and only 5000 problems are rendered in the editor for performance reasons."],
        &[],
    ];
    assert_eq!(details, expected);
}

fn problems_limit_count(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> usize {
    view(workbench, cx).combined.iter().filter(|status| status.id == "diagnosticsLimitInfo").count()
}

fn change_markers(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, uri: &Value, count: usize) {
    let markers: Vec<Value> = (0..count).map(|index| json!({ "severity": 8, "message": format!("problem {}", index + 1), "startLineNumber": index + 1, "startColumn": 1, "endLineNumber": index + 1, "endColumn": 2 })).collect();
    workbench.update(cx, |workbench, cx| workbench.change_many_markers("test", &json!([[uri, markers, false]]), cx));
}

/// limitIndicator.test.ts "respects validation visibility and read-only changes": the workbench's text editors get
/// `renderValidationDecorations` `on` or `off` from `problems.visibility` (textEditor.ts), never `editable`.
#[gpui::test]
fn the_problems_limit_follows_problems_visibility(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "limit-visibility");
    let uri = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().uri());
    change_markers(&workbench, cx, &uri, 5001);
    let mut counts = vec![problems_limit_count(&workbench, cx)];
    for visible in [false, true] {
        workbench.update(cx, |workbench, cx| {
            let before = workbench.model_creation_options();
            let change = workbench.settings.lock().unwrap().update_value("problems.visibility", Some(&json!(visible)), config::service::Target::User, None, &[]).unwrap();
            workbench.configuration_changed(&change, before, cx);
        });
        counts.push(problems_limit_count(&workbench, cx));
        let error_ruler_lines = workbench.read_with(cx, |workbench, _| workbench.marker_ruler_lines(workbench.editors.active().unwrap())[2].0.len());
        assert_eq!(error_ruler_lines > 0, visible);
    }
    assert_eq!(counts, [1, 0, 1]);
}

/// limitIndicator.test.ts "uses the modified editor in a diff".
#[gpui::test]
fn a_diff_editor_reports_the_limit_of_its_modified_side(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "limit-diff");
    let (original, modified) = workbench.update_in(cx, |workbench, window, cx| {
        let active = |workbench: &Workbench| {
            let document = workbench.editors.active().unwrap().document();
            (crate::diff_editor::Side { scheme: document.scheme.clone(), path: document.path.clone() }, document.uri())
        };
        let original = active(workbench);
        let path = original.0.path.with_file_name("b.txt");
        std::fs::write(&path, "other\n").unwrap();
        workbench.open_file(path, true, window, cx);
        let modified = active(workbench);
        workbench.show_diff_editor(original.0, modified.0, None, None, &Value::Null, window, cx);
        (original.1, modified.1)
    });
    change_markers(&workbench, cx, &original, 5001);
    let mut counts = vec![problems_limit_count(&workbench, cx)];
    change_markers(&workbench, cx, &modified, 5001);
    counts.push(problems_limit_count(&workbench, cx));
    change_markers(&workbench, cx, &modified, 5000);
    counts.push(problems_limit_count(&workbench, cx));
    assert_eq!(counts, [0, 1, 0]);
}

/// limitIndicator.test.ts "keeps Configure actions for folding and color limits".
#[gpui::test]
fn folding_and_color_limits_warn_with_a_configure_command(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "limit-folding");
    workbench.update(cx, |workbench, _| {
        let editor = workbench.editors.active_mut().unwrap();
        let end = {
            let document = editor.document();
            let line = document.lines.len() - 1;
            crate::editor::Position::new(line, document.lines[line].chars().count())
        };
        let text = "a\n  b\n".repeat(12);
        editor.execute_edits(vec![(crate::editor::Position::default(), end, text.trim_end_matches('\n').to_owned(), false)], None, crate::editor::EditReason::Unknown("test"));
        editor.folding_limit = 10;
        editor.refresh_folding_ranges();
        let model_id = workbench.editors.active().unwrap().model_id;
        workbench.color_detector.editors.entry(model_id).or_default().limited = Some(1);
    });
    let statuses: Vec<(String, String, Option<Value>)> = view(&workbench, cx).combined.into_iter().map(|status| (status.id, status.detail, status.command)).collect();
    let configure = |setting: &str| Some(json!({ "id": "workbench.action.openSettings", "title": "Configure", "arguments": [setting] }));
    assert_eq!(statuses, [
        ("decoratorsLimitInfo".to_string(), "only 1 shown for performance reasons".to_string(), configure("editor.colorDecoratorsLimit")),
        ("foldingLimitInfo".to_string(), "only 10 shown for performance reasons".to_string(), configure("editor.foldingMaximumRegions")),
    ]);
}

/// languageStatus.ts counts the combined entry's hover showing, not the pointer passing over the entry.
#[gpui::test]
fn the_interaction_count_follows_the_hover_showing(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "interact-count");
    set(&workbench, cx, 1, status("info", 1, "S", json!("*")));
    cx.run_until_parked();
    let entry = workbench.read_with(cx, |workbench, _| workbench.language_status.bounds.get());
    cx.simulate_mouse_move(entry.center(), None, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(stored(&workbench, cx, KEY_INTERACT_COUNT), None, "the pointer entering before the hover delay");
    cx.executor().advance_clock(std::time::Duration::from_millis(1500));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.hovers.is_shown()));
    assert_eq!(stored(&workbench, cx, KEY_INTERACT_COUNT).as_deref(), Some("1"));
}

/// languageStatus.ts `renderItem`: the pin action's label shows as its native title over the hover.
#[gpui::test]
fn the_pin_shows_its_title_over_the_hover(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "pin-title");
    set(&workbench, cx, 1, status("info", 1, "S", json!("*")));
    cx.run_until_parked();
    let entry = workbench.read_with(cx, |workbench, _| workbench.language_status.bounds.get());
    cx.simulate_mouse_move(entry.center(), None, gpui::Modifiers::none());
    cx.executor().advance_clock(std::time::Duration::from_millis(1500));
    cx.run_until_parked();
    let pin = cx.debug_bounds("language-status-pin-0").expect("the hover's pin");
    cx.simulate_mouse_move(pin.center(), None, gpui::Modifiers::none());
    cx.executor().advance_clock(std::time::Duration::from_millis(1000));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.hovers.is_shown()), "the hover stays under its own tooltip");
    assert!(cx.debug_bounds("title-tooltip").is_some(), "Add to Status Bar shows");
}

/// hoverWidget.css `.markdown-hover .hover-contents .codicon` takes the hover's 12px font: the pin's action label is
/// 12px plus its 3px padding (ref-hover: `.action-label.codicon-pin` 18px wide), and the label's icon 12px.
#[gpui::test]
fn the_hover_codicons_take_its_font_size(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "hover-codicons");
    set(&workbench, cx, 1, status("info", 1, "S", json!("*")));
    cx.run_until_parked();
    let (size, label) = workbench.update_in(cx, |workbench, window, cx| (workbench.language_status_hover(window, cx).0, text_width(" info", false, window)));
    assert_eq!(size.width, 12. + label + RIGHT_PADDING + 18.);
    let entry = workbench.read_with(cx, |workbench, _| workbench.language_status.bounds.get());
    cx.simulate_mouse_move(entry.center(), None, gpui::Modifiers::none());
    cx.executor().advance_clock(std::time::Duration::from_millis(1500));
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("language-status-pin-0").expect("the hover's pin").size.width, gpui::px(18.));
}

/// modernUI statusBar.css: the hovered `{}` stacks the default compactHoverBackground #FFFFFF1F over Dark Modern's
/// hoverBackground #F1F1F133; on the #181818 status bar the reference shows #5A5A5A.
#[gpui::test]
fn hovering_the_compact_pair_marks_the_hovered_entry(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "compact-hover");
    set(&workbench, cx, 1, status("info", 1, "S", json!("*")));
    cx.run_until_parked();
    let entry = workbench.read_with(cx, |workbench, _| workbench.language_status.bounds.get());
    cx.simulate_mouse_move(entry.center(), None, gpui::Modifiers::none());
    cx.run_until_parked();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.language_status.compact_hover), Some(ID));
    let painted = gpui::rgb(0x181818).blend(over(gpui::rgba(0xFFFFFF1F), gpui::rgba(0xF1F1F133)));
    assert_eq!((painted.r * 255.).round(), 90.);
}

/// languageStatus.css `wiggle` with the default `ease` timing: halfway through the first keyframe the icon has turned
/// ease(0.5) of 0.04, not half of it.
#[test]
fn the_wiggle_eases_each_keyframe() {
    let (turn, scale) = wiggle_frame(0.075);
    let eased = super::super::editor_view::ease(0.5);
    assert!((eased - 0.5).abs() > 0.2, "ease(0.5) is about 0.80");
    assert!((turn - 0.04 * eased).abs() < 1e-6 && (scale - (1. + 0.1 * eased)).abs() < 1e-6, "{turn} {scale}");
    assert_eq!(wiggle_frame(0.3), (-0.04, 1.2));
}
