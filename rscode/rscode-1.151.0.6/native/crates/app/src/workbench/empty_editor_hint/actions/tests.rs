use exthost::scan::ScannedExtension;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::workbench::goto_symbol::tests::{open, run};

fn labels(groups: Vec<Vec<Entry>>) -> Vec<String> {
    let mut labels = Vec::new();
    for (index, group) in groups.into_iter().enumerate() {
        if index > 0 {
            labels.push("---".to_owned());
        }
        labels.extend(group.into_iter().map(|entry| entry.label));
    }
    labels
}

/// emptyEditorHintActions.test.ts without chat: the rows, the editor last picked from the hint first, Escape closing the
/// hint of this model only.
#[gpui::test]
fn the_actions_hint_offers_the_last_picked_editor_first_and_escape_closes_it(cx: &mut TestAppContext) {
    let (workbench, cx, _, _) = open(cx, "empty-hint-actions", "text");
    let hex = json!({ "displayName": "Hex", "contributes": { "customEditors": [{ "viewType": "hexEditor.hexedit", "displayName": "Hex Editor", "priority": "option", "selector": [{ "filenamePattern": "*" }] }] } });
    workbench.update(cx, |workbench, _| {
        let app_root = workbench.app_root.clone();
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), app_root.join("keybindings-unused.json"));
        workbench.extensions.push(ScannedExtension { id: "ms-vscode.hexeditor".into(), location: std::path::PathBuf::new(), description: hex.into() });
        workbench.update_setting(ACTIONS_SETTING, json!(true));
    });
    run(&workbench, cx, "workbench.action.files.newUntitledFile");
    let shown = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, _| {
            window.refresh();
            let editor = workbench.editors.active().unwrap();
            (labels(workbench.empty_editor_hint_entry_groups(editor)), workbench.empty_editor_hint_actions_visible())
        })
    };
    let open_with_another = ["Select a Language", "---", "Open With Another Editor..."];
    cx.run_until_parked();
    assert_eq!(shown(cx), (open_with_another.map(str::to_owned).to_vec(), true));

    // The untitled plain text file matches `*.txt` (`getResourceForPatternMatching`).
    let markdown = json!({ "displayName": "Markdown", "contributes": { "customEditors": [{ "viewType": MARKDOWN_EDITOR, "displayName": "Markdown Editor", "priority": "option", "selector": [{ "filenamePattern": "*.md" }, { "filenamePattern": "*.txt" }] }] } });
    workbench.update(cx, |workbench, _| workbench.extensions.push(ScannedExtension { id: "vscode.markdown-language-features".into(), location: std::path::PathBuf::new(), description: markdown.into() }));
    assert_eq!(shown(cx).0, ["Select a Language", "---", "Open in Markdown Editor"]);
    workbench.update(cx, |workbench, _| workbench.profile_storage.lock().unwrap().set(LAST_UNTITLED_EDITOR, "hexEditor.hexedit".into()));
    let (rows, _) = shown(cx);
    assert_eq!(rows, ["Select a Language", "---", "Open in Hex Editor"]);
    workbench.update_in(cx, |workbench, window, _| {
        let editor = workbench.editors.active().unwrap();
        let groups = workbench.empty_editor_hint_entry_groups(editor);
        assert!(groups[1][0].editor_picker, "a split row with the editor picker");
        let label = workbench.empty_editor_hint_aria_label(editor, window);
        assert!(label.starts_with("Empty editor actions: Select a Language (") && label.ends_with("), Open in Hex Editor. Start typing to dismiss. Toggle accessibility.verbosity.emptyEditorHint in settings to disable this hint."), "{label}");
    });

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(!workbench.empty_editor_hint_actions_visible(), "Escape closes it");
        assert!(!workbench.shows_empty_editor_hint(workbench.editors.active().unwrap()), "the classic hint stays closed too");
    });
    run(&workbench, cx, "workbench.action.files.newUntitledFile");
    assert!(shown(cx).1, "another model shows it");
}

/// emptyEditorHintActions.test.ts (1.150.0, #349453, #351642): Escape hides the classic hint of this model too, and
/// the footer's "dismiss" link hides the list.
#[gpui::test]
fn escape_hides_the_classic_hint_and_dismiss_hides_the_list(cx: &mut TestAppContext) {
    let (workbench, cx, _, _) = open(cx, "empty-hint-dismiss", "text");
    workbench.update(cx, |workbench, _| {
        let app_root = workbench.app_root.clone();
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), app_root.join("keybindings-unused.json"));
        workbench.update_setting(ACTIONS_SETTING, json!(false));
    });
    run(&workbench, cx, "workbench.action.files.newUntitledFile");
    let visible = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.empty_editor_hint_visible());
    assert!(visible(cx), "the classic hint");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!visible(cx), "Escape hides the classic hint");

    workbench.update(cx, |workbench, _| workbench.update_setting(ACTIONS_SETTING, json!(true)));
    run(&workbench, cx, "workbench.action.files.newUntitledFile");
    workbench.update_in(cx, |_, window, _| window.refresh());
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.empty_editor_hint_actions_visible()), "the list");
    let dismiss = cx.debug_bounds("empty-editor-hint-actions-dismiss").expect("the dismiss link is drawn");
    cx.simulate_click(dismiss.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    assert!(!visible(cx), "dismiss hides the list");
}

/// `layout`: the list shrinks to a narrow editor and moves up in a short one, keeping three lines above it, and does
/// not fit below 236px width or under its height plus those lines.
#[test]
fn the_list_fits_the_editor_or_gives_way_to_the_classic_hint() {
    assert_eq!(actions_layout(800., 800., 18., 116.), Some((336., 200.)));
    assert_eq!(actions_layout(300., 300., 18., 116.), Some((284., 75.)));
    assert_eq!(actions_layout(800., 150., 10., 116.), Some((336., 34.)), "moves up from the top quarter");
    assert_eq!(actions_layout(800., 169., 18., 116.), None, "three lines and the list need 170px");
    assert_eq!(actions_layout(235., 800., 18., 116.), None);
}
