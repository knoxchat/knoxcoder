use std::path::Path;

use exthost::scan::scan_extension;
use gpui::TestAppContext;
use serde_json::json;

use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::menus::MenuAction;
use crate::theme::load_theme;
use crate::workbench::Workbench;

use super::available_editors;

fn titles(actions: &[MenuAction]) -> Vec<String> {
    let mut titles = Vec::new();
    for action in actions {
        match action {
            MenuAction::Command { title, checked, .. } => titles.push(format!("{title}{}", if *checked { " *" } else { "" })),
            MenuAction::Submenu { title, actions, .. } => titles.push(format!("{title} [{}]", titles_joined(actions))),
            MenuAction::Separator => titles.push("-".into()),
        }
    }
    titles
}

fn titles_joined(actions: &[MenuAction]) -> String {
    titles(actions).join(", ")
}

#[gpui::test]
fn markdown_editor_files_offer_their_editors_in_the_breadcrumbs(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let markdown = scan_extension(&app_root.join("extensions/markdown-language-features"), true).unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-editor-type-picker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b, code) = (dir.join("a.txt"), dir.join("b.txt"), dir.join("c.rs"));
    std::fs::write(&a, "one\n").unwrap();
    std::fs::write(&b, "two\n").unwrap();
    std::fs::write(&code, "fn main() {}\n").unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.extensions = vec![markdown];
        // The Markdown Editor's `when`: only WebView2 has EditContext.
        workbench.context_keys.insert("isEditContextSupported".into(), json!(true));
        workbench
    });
    let menu = |cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| {
            let available = workbench.breadcrumbs_editor_types().map(|types| {
                let (id, label, _) = types.editors.iter().find(|(id, _, _)| *id == types.current).unwrap();
                types.label(id, label)
            });
            workbench.show_editor_type_menu(window, cx);
            let actions = workbench.context_menu.as_ref().map(|menu| titles(&menu.levels[0].actions)).unwrap_or_default();
            workbench.hide_context_menu(window, cx);
            (available, actions)
        })
    };

    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(code.clone(), true, window, cx));
    assert_eq!(menu(cx), (None, Vec::new()), "only the text editor opens .rs files");

    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(a.clone(), true, window, cx));
    let (label, actions) = menu(cx);
    assert_eq!(label.as_deref(), Some("Text Editor"));
    assert_eq!(actions, ["Text Editor *", "Markdown Editor", "-", "Set Default for '*.txt' [Text Editor *, Markdown Editor]"]);
    let title_menu = |cx: &mut gpui::VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| {
            workbench.show_editor_title_menu(gpui::Bounds::default(), false, window, cx);
            let actions = workbench.context_menu.as_ref().map(|menu| titles(&menu.levels[0].actions)).unwrap_or_default();
            workbench.hide_context_menu(window, cx);
            actions.into_iter().rev().take(2).collect::<Vec<_>>()
        })
    };
    let reopen_with = "Reopen Editor With [Text Editor *, Markdown Editor, -, Set Default for '*.txt' [Text Editor *, Markdown Editor]]";
    assert_eq!(title_menu(cx), [reopen_with, "-"], "the title's `...` ends with the same editor types");
    workbench.update_in(cx, |workbench, _, _| workbench.update_setting("breadcrumbs.showEditorType", json!(false)));
    assert_eq!(title_menu(cx), [reopen_with, "-"], "breadcrumbs.showEditorType hides the breadcrumbs' control only");
    workbench.update_in(cx, |workbench, _, _| workbench.update_setting("breadcrumbs.showEditorType", json!(true)));

    let uri = |path: &Path| json!({ "scheme": "file", "path": path.to_string_lossy() });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("selectForCompare", vec![uri(&a)], window, cx)));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("compareFiles", vec![uri(&b)], window, cx)));
    cx.run_until_parked();
    let (label, actions) = menu(cx);
    assert_eq!(label.as_deref(), Some("Text Diff Editor"));
    assert_eq!(actions, ["Text Diff Editor *", "Markdown Editor", "-", "Set Default (Diff Only) for '*.txt' [Text Diff Editor *, Markdown Editor]", "-", "Open Original", "Open Modified"]);

    // breadcrumbsControl.ts: the control is computed per group when its active editor changes. An editor opened before
    // the extensions registered (the command line's file) on a first start keeps none; a split's new group computes its own.
    let shown = |cx: &mut gpui::VisualTestContext| workbench.update_in(cx, |workbench, _, cx| workbench.editor_type_picker(cx).is_some());
    let editors_known = workbench.update(cx, |workbench, _| workbench.restore_custom_editors_memento());
    assert!(!editors_known);
    workbench.update(cx, |workbench, _| workbench.store_custom_editors_memento());
    workbench.update_in(cx, |workbench, window, cx| workbench.open_startup_file(b.clone(), &[], editors_known, window, cx));
    assert!(!shown(cx));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.splitEditor", Vec::new(), window, cx)));
    assert!(shown(cx));
    let first = workbench.update(cx, |workbench, _| workbench.groups_in_grid_order()[0]);
    assert!(!workbench.update(cx, |workbench, _| workbench.with_group(first, |workbench| workbench.editor_type_control().is_some())));

    // contributedCustomEditors.ts: the next start reads the registered editors from the memento, so its control shows.
    workbench.update(cx, |workbench, _| {
        let contributes = json!({ "notebooks": [{ "type": "txt-notebook", "displayName": "Text Notebook", "priority": "option", "selector": [{ "filenamePattern": "*.txt" }] }] });
        let description = json!({ "displayName": "Notebooks", "contributes": contributes });
        workbench.extensions.push(exthost::scan::ScannedExtension { id: "pub.notebooks".into(), location: dir.clone(), description: description.into() });
        workbench.store_custom_editors_memento();
        workbench.editor_type_controls.borrow_mut().clear();
    });
    let editors_known = workbench.update(cx, |workbench, _| workbench.restore_custom_editors_memento());
    assert!(editors_known);
    workbench.update_in(cx, |workbench, window, cx| workbench.open_startup_file(b.clone(), &[], editors_known, window, cx));
    assert!(shown(cx));

    // Until the extensions register, the control lists the memento's editors, not the installed ones.
    workbench.update(cx, |workbench, _| {
        workbench.extensions.clear();
        workbench.editor_type_controls.borrow_mut().clear();
    });
    let (_, actions) = menu(cx);
    assert!(actions.iter().any(|action| action == "Markdown Editor"), "{actions:?}");
    assert!(actions.iter().any(|action| action == "Text Notebook - Notebooks"), "notebookServiceImpl.ts: notebook types come from their own memento: {actions:?}");
    workbench.update(cx, |workbench, _| {
        workbench.store_custom_editors_memento();
        workbench.editor_type_controls.borrow_mut().clear();
    });
    assert!(!shown(cx));
    std::fs::remove_dir_all(dir).unwrap();
}

fn editor(id: &str, universal_option: bool) -> (String, String, String, u8, bool) {
    (id.into(), id.into(), "Built-in".into(), 0, universal_option)
}

fn ids(editors: Option<Vec<(String, String, String)>>) -> Option<Vec<String>> {
    editors.map(|editors| editors.into_iter().map(|(id, _, _)| id).collect())
}

// editorTypePicker.test.ts 'hidden editor types are omitted unless currently active'.
#[test]
fn hidden_editor_types_are_omitted_unless_currently_active() {
    let editors = || vec![editor("default", false), editor("test.markdownEditor", false), editor("test.markdownPreview", false)];
    let hidden = ["test.markdownPreview"];
    assert_eq!(ids(available_editors(editors(), "test.markdownEditor", &hidden)), Some(vec!["default".into(), "test.markdownEditor".into()]));
    assert_eq!(ids(available_editors(editors(), "test.markdownPreview", &hidden)), Some(vec!["default".into(), "test.markdownEditor".into(), "test.markdownPreview".into()]));
}

// editorTypePicker.test.ts 'unconfigured universal optional matches only make the picker visible while active'.
#[test]
fn unconfigured_universal_optional_matches_only_make_the_picker_visible_while_active() {
    let editors = || vec![editor("default", false), editor("test.universalPreview", true)];
    assert_eq!(ids(available_editors(editors(), "default", &[])), None);
    assert_eq!(ids(available_editors(editors(), "test.universalPreview", &[])), Some(vec!["default".into(), "test.universalPreview".into()]));
}

/// breadcrumbsControl.ts `_updateEditorTypeControl` runs for every editor with breadcrumbs: a media preview too.
#[gpui::test]
fn an_image_preview_offers_its_editors_in_the_breadcrumbs(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    let image = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/webviews/image.png");
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(image.clone(), true, window, cx));
    cx.run_until_parked();
    let (label, actions) = workbench.update_in(cx, |workbench, window, cx| {
        let label = workbench.editor_type_picker(cx).map(|_| workbench.breadcrumbs_editor_types().unwrap().current);
        workbench.show_editor_type_menu(window, cx);
        (label, workbench.context_menu.as_ref().map(|menu| titles(&menu.levels[0].actions)).unwrap_or_default())
    });
    assert_eq!(label.as_deref(), Some(crate::workbench::media_preview::IMAGE_PREVIEW_EDITOR_ID));
    assert_eq!(actions[..3], ["Image Preview *".to_owned(), "Text Editor".to_owned(), "-".to_owned()]);
}

// The chevron sits 2px after the label in Chromium, which keeps text widths in 1/64px units: a whole-pixel ceil
// pushed it up to 1px further.
#[gpui::test]
fn the_chevron_follows_the_label_without_whole_pixel_rounding(cx: &mut TestAppContext) {
    use gpui::{AvailableSpace, IntoElement, ParentElement, Styled, canvas, div, point, px, size};
    let cx = cx.add_empty_window();
    let chevron_x = std::rc::Rc::new(std::cell::Cell::new(px(0.)));
    let captured = chevron_x.clone();
    cx.draw(point(px(0.), px(0.)), size(AvailableSpace::MinContent, AvailableSpace::MinContent), |_, _| {
        div().flex().child(div().text_size(px(11.)).child("Text")).child(canvas(move |bounds, _, _| captured.set(bounds.origin.x), |_, _, _, _| {}).size(px(1.))).into_any_element()
    });
    // The test text system shapes 0.6em per glyph: 4 * 6.6 = 26.4, then layout snaps up to the 2x device pixel.
    assert_eq!(chevron_x.get(), px(26.5));
}

// editorTypePicker.test.ts 'returns undefined when the active editor is not among the matched editors' (1.151.0, #352734).
#[test]
fn returns_none_when_the_active_editor_is_not_among_the_matched_editors() {
    let editors = || vec![editor("default", false), editor("test.markdownEditor", false)];
    assert_eq!(ids(available_editors(editors(), "luna.editor", &[])), None);
}

/// An untitled file (1.151.0): openWithEditorPicker.test.ts 'excludes editors that cannot open untitled resources when
/// picking for an untitled file' (#352732), editorTypePicker.test.ts 'set default submenu is omitted for extensionless
/// resources' and contextkeys.test.ts 'canSwitchUntitledEditor distinguishes text-backed editors from binary custom
/// editors' (#352734).
#[gpui::test]
fn an_untitled_file_offers_only_the_editors_that_can_open_it(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let editors = json!([
        { "viewType": "test.markdownEditor", "displayName": "Markdown Editor", "selector": [{ "filenamePattern": "*.md" }] },
        { "viewType": "test.textOption", "displayName": "Text Option", "priority": "option", "selector": [{ "filenamePattern": "*.txt" }] },
        { "viewType": "test.schemeOnlyEditor", "displayName": "Scheme Only Editor", "selector": [{ "filenamePattern": "custom-scheme:/**" }] },
        { "viewType": "test.emptyGlobEditor", "displayName": "Empty Glob Editor", "priority": "option", "selector": [{ "filenamePattern": " " }] },
        { "viewType": "test.untitledOnly", "displayName": "Untitled Only", "priority": "option", "selector": [{ "filenamePattern": "untitled:/**" }] },
    ]);
    let description = json!({ "displayName": "Test Editors", "contributes": { "customEditors": editors } });
    let extension = exthost::scan::ScannedExtension { id: "pub.test-editors".into(), location: app_root.clone(), description: description.into() };
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.extensions = vec![extension];
        workbench
    });
    workbench.update_in(cx, |workbench, window, cx| workbench.open_untitled(None, window, cx));
    cx.run_until_parked();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.reopen_active_editor_with(None, window, cx)));
    let (placeholder, items) = workbench.read_with(cx, |workbench, _| {
        let input = workbench.quick_inputs.current().unwrap();
        let items: Vec<String> = input
            .items()
            .iter()
            .map(|entry| match entry {
                crate::quick_input::Entry::Item(item) => format!("{}: {}", item.label, item.description.clone().unwrap_or_default()),
                _ => "---".into(),
            })
            .collect();
        (input.placeholder.clone(), items)
    });
    assert_eq!(placeholder.as_deref(), Some("Select editor for 'Untitled-1'"));
    // customEditors.ts gives every contributed editor `createUntitledEditorInput`, so the media previews' `*.png`
    // globs apply to an untitled file too; the scheme-only and empty globs do not.
    assert_eq!(items, ["Text Editor: Active and Default", "Markdown Editor: ", "Image Preview: ", "Video Preview: ", "Audio Preview: ", "Text Option: ", "Untitled Only: "]);
    cx.simulate_keystrokes("escape");

    // The breadcrumbs' picker of the plain text untitled file: no "Set Default for '*.txt'" for a resource without an extension.
    let actions = workbench.update_in(cx, |workbench, _, _| workbench.available_editor_types(&[]).map(|types| (types.editors.len(), types.resource)));
    let (count, resource) = actions.expect("the text editor and the *.txt option editor");
    assert_eq!(count, 2);
    let titles = workbench.update_in(cx, |workbench, _, _| {
        let types = workbench.available_editor_types(&[]).unwrap();
        titles(&workbench.editor_type_actions(types))
    });
    assert_eq!(titles, ["Text Editor *", "Text Option - Test Editors"]);

    // `canSwitchUntitledEditor`: the text editor, or a custom editor backed by the text model while the model is there.
    let can_switch = workbench.read_with(cx, |workbench, _| {
        let file = json!({ "scheme": "file", "path": "/workspace/example.txt" });
        [
            workbench.can_switch_untitled_editor(&resource, "default"),
            workbench.can_switch_untitled_editor(&resource, "luna.editor"),
            workbench.can_switch_untitled_editor(&file, "luna.editor"),
        ]
    });
    assert_eq!(can_switch, [true, false, true]);
}
