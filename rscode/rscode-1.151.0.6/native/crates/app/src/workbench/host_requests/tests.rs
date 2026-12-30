use std::path::{Path, PathBuf};

use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::{Value, json};

use crate::editor::injected_text::{InjectedText, InjectionOwner, WrapWidth};
use crate::editor::{EditReason, Position, Selection};
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;

fn workbench_in<'a>(name: &str, cx: &'a mut TestAppContext) -> (PathBuf, gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("far.js"), "one\ntwo\nthree").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    (dir, workbench, cx)
}

fn open(workbench: &gpui::Entity<Workbench>, args: Vec<Value>, cx: &mut VisualTestContext) -> Result<Value, Value> {
    workbench.update_in(cx, |workbench, window, cx| workbench.api_open_editor(&args, window, cx))
}

fn file_uri(path: &Path) -> Value {
    crate::editor::uri_value("file", path)
}

#[cfg(windows)]
#[gpui::test]
fn a_definition_reuses_the_unc_tab_in_the_requested_group_before_a_hidden_model(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("show-definition-unc", cx);
    workbench.update_in(cx, |workbench, window, cx| {
        let [first, target, hidden] = [r"\\Host\share\cc.d.ts", r"\\HOST\share\cc.d.ts", r"\\host\share\cc.d.ts"].map(|path| {
            let mut document = workbench.read_document("file", &dir.join("far.js")).unwrap();
            document.path = PathBuf::from(path);
            document
        });
        let requested = hidden.uri();
        workbench.editors.open(first, false);
        workbench.activate_column(&json!(1), None);
        workbench.editors.open(target, false);
        let expected = workbench.editors.active().unwrap().model_id;
        workbench.editors.open_model(hidden);
        workbench.host.send_tabs(&workbench.editors);
        workbench.activate_column(&json!(0), None);
        workbench.try_show_text_document(&requested, &json!({ "position": 1 }), window, cx).unwrap();
        assert_eq!(workbench.editors.active().unwrap().model_id, expected);
        assert_eq!(workbench.editors.editors.len(), 1);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn workbench_open_shows_files_and_untitled_files_and_rejects_other_strings(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("workbench-open", cx);
    let selection = json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 4 });
    assert_eq!(open(&workbench, vec![file_uri(&dir.join("far.js")), json!([1, { "selection": selection }])], cx), Ok(Value::Null));
    let selection = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selection());
    assert_eq!(selection, Selection { anchor: Position { line: 1, column: 0 }, head: Position { line: 1, column: 3 } });

    // commands.test.ts #138925: an untitled resource with a path is dirty from the start.
    let untitled = json!({ "scheme": "untitled", "path": dir.join("untitled-file.txt").to_string_lossy() });
    assert_eq!(open(&workbench, vec![untitled], cx), Ok(Value::Null));
    let (name, dirty) = workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        (editor.document().name(), editor.is_dirty())
    });
    assert_eq!((name.as_str(), dirty), ("untitled-file.txt", true));
    // untitledTextEditorModel.ts `revert`: emptied and clean, never read from or written to its file; the input closes.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.files.revert", Vec::new(), window, cx)));
    let names = workbench.read_with(cx, |workbench, _| workbench.editors.editors.iter().map(|editor| editor.document().name()).collect::<Vec<_>>());
    assert_eq!(names, ["far.js"]);
    assert!(!dir.join("untitled-file.txt").exists());

    assert!(open(&workbench, vec![json!("file:///some/path/not/http")], cx).is_err());
    assert_eq!(open(&workbench, vec![json!({ "scheme": "command", "path": "workbench.action.quit" })], cx), Ok(Value::Null));
    std::fs::remove_dir_all(dir).unwrap();
}

/// editorPanes.ts `editorOpenErrorDialog`.
#[gpui::test]
fn an_unopenable_link_error_follows_the_display_language_pack(cx: &mut TestAppContext) {
    let _pack = crate::nls::test_pack::set(json!({
        "vs/workbench/browser/parts/editor/editorPanes": { "editorOpenErrorDialog": "„{0}“ kann nicht geöffnet werden" },
    }));
    let (dir, workbench, cx) = workbench_in("workbench-open-error", cx);
    let error = open(&workbench, vec![json!("ftp://example.com")], cx).unwrap_err();
    assert_eq!(error["message"], "„ftp://example.com“ kann nicht geöffnet werden");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn workbench_open_reads_a_line_fragment_as_the_selection(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("workbench-open-fragment", cx);
    // markdown-language-features documentLink.test.ts `Should navigate to fragment by line`: `vscode.open` of `#L2`.
    let uri = json!({ "scheme": "file", "path": dir.join("far.js").to_string_lossy(), "fragment": "L3" });
    let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("_workbench.open", vec![uri, Value::Null], window, cx));
    assert!(matches!(outcome, crate::commands::Outcome::Ready(Ok(_))));
    let selection = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selection());
    assert_eq!(selection.head, Position { line: 2, column: 0 });
    std::fs::remove_dir_all(dir).unwrap();
}

/// markdown-language-features openDocumentLink.ts (#352736): a middle-clicked link runs `_workbench.open` with
/// `MODAL_GROUP` (-4) and the fragment's selection, which opens the file in the modal editor.
#[gpui::test]
fn workbench_open_with_the_modal_group_opens_the_modal_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("workbench-open-modal", cx);
    let selection = json!({ "startLineNumber": 3, "startColumn": 1, "endLineNumber": 3, "endColumn": 1 });
    let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("_workbench.open", vec![file_uri(&dir.join("far.js")), json!([-4, { "selection": selection }])], window, cx));
    assert!(matches!(outcome, crate::commands::Outcome::Ready(Ok(_))));
    cx.run_until_parked();
    let (modal, path, head) = workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        (workbench.modal_group_open(), editor.document().path.clone(), editor.selection().head)
    });
    assert_eq!((modal, path, head), (true, dir.join("far.js"), Position { line: 2, column: 0 }));
    std::fs::remove_dir_all(dir).unwrap();
}

/// abstractCodeEditorService.ts `getCSSTextForModelDecorationInlineClassName` writes `textDecoration` as it is, so a
/// `display: none` after a `;` hides the range: i18n extensions show the `before` text in place of the key.
#[gpui::test]
fn a_decoration_type_with_display_none_hides_its_text(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decorations-hidden", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx)).unwrap();
    let width = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().line_layout(1).width());
    let options = json!({ "textDecoration": "none; display: none;", "before": { "contentText": "zwei!" } });
    request("$registerTextEditorDecorationType", vec![json!("me.i18n"), json!("hides"), options], cx);
    assert_eq!(width(cx), 3.);
    // The second line, "two": "wo" hidden.
    request("$trySetDecorationsFast", vec![json!(id), json!("hides"), json!([2, 2, 2, 4])], cx);
    assert_eq!(width(cx), 6.);
    // The hidden range follows an edit before it.
    workbench.update(cx, |workbench, _| {
        let editor = workbench.editors.active_mut().unwrap();
        editor.set_selections(vec![Selection::caret(Position::new(1, 0))]);
        editor.type_text("--");
    });
    assert_eq!(width(cx), 8.);
    request("$removeTextEditorDecorationType", vec![json!("hides")], cx);
    assert_eq!(width(cx), 5.);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn decoration_types_set_and_remove_editor_decorations(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decorations", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    let options = json!({ "isWholeLine": true, "backgroundColor": { "id": "merge.currentHeaderBackground" }, "after": { "contentText": " (Current Change)" } });
    request("$registerTextEditorDecorationType", vec![json!("vscode.merge-conflict"), json!("TextEditorDecorationType1"), options], cx).unwrap();
    request("$trySetDecorationsFast", vec![json!(id), json!("TextEditorDecorationType1"), json!([2, 1, 2, 4])], cx).unwrap();
    let decorations = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().text_decorations.clone());
    assert_eq!((decorations.len(), decorations[0].start, decorations[0].end), (1, Position::new(1, 0), Position::new(1, 3)));
    // The `after` text is an inline span: it takes room after "two" instead of being drawn over the line.
    let content = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().injected_text_on(1).to_vec());
    let after = InjectedText { position: Position::new(1, 3), columns: 17., content: " (Current Change)".into(), wrap: WrapWidth::Chars, owner: InjectionOwner::DecorationContent, id: 1, at_range_start: false };
    assert_eq!(content, [after]);
    // A second set replaces the type's decorations; removing the type clears them.
    request("$trySetDecorations", vec![json!(id), json!("TextEditorDecorationType1"), json!([])], cx).unwrap();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().text_decorations.is_empty()));
    request("$trySetDecorationsFast", vec![json!(id), json!("TextEditorDecorationType1"), json!([1, 1, 1, 2])], cx).unwrap();
    request("$removeTextEditorDecorationType", vec![json!("TextEditorDecorationType1")], cx).unwrap();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().text_decorations.is_empty()));
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().injected_text.is_empty()));
    std::fs::remove_dir_all(dir).unwrap();
}

/// abstractCodeEditorService.ts `_collectOutlineSettingsCSSText`: a CSS outline is drawn outside the range's box,
/// `outlineWidth` wide on each side, where a border would sit inside it.
#[gpui::test]
fn a_decoration_outline_is_drawn_outside_its_range(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decoration-outline", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    let options = json!({ "outlineColor": "#ff0000", "outlineStyle": "solid", "outlineWidth": "2px" });
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("TextEditorDecorationType1"), options], cx).unwrap();
    request("$trySetDecorationsFast", vec![json!(id), json!("TextEditorDecorationType1"), json!([3, 2, 3, 5])], cx).unwrap();
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let (line_height, char_width) = workbench.update_in(cx, |workbench, window, _| {
        let metrics = workbench.editor_metrics(workbench.editors.active().unwrap(), window);
        (metrics.line_height, metrics.char_width)
    });
    let outline = cx.debug_bounds("text-decoration-outline-2").expect("the outline is drawn");
    // GPUI rounds the layout to whole pixels.
    assert_eq!((f32::from(outline.size.width), f32::from(outline.size.height)), ((3. * char_width + 4.).round(), line_height + 4.));
    std::fs::remove_dir_all(dir).unwrap();
}

/// codeEditorWidget.ts `setDecorationsByType`: a decoration's own `after` merges with its type's field by field, its
/// range tracks edits with the type's `rangeBehavior`, and its `hoverMessage` shows in the content hover.
#[gpui::test]
fn decorations_merge_their_render_options_track_edits_and_show_their_hover_message(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decoration-render-options", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    // `DecorationRangeBehavior.ClosedClosed`: typing at an edge does not grow the range.
    let options = json!({ "rangeBehavior": 1, "after": { "contentText": "type", "color": "#8b949e", "margin": "0 0 0 1ch" } });
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("TextEditorDecorationType1"), options], cx).unwrap();
    let range = json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 4 });
    let decoration = json!({ "range": range, "hoverMessage": [{ "value": "Decoration hover message" }], "renderOptions": { "after": { "contentText": "    \u{2190} own" } } });
    request("$trySetDecorations", vec![json!(id), json!("TextEditorDecorationType1"), json!([decoration])], cx).unwrap();
    // The own text over the type's, its spaces collapsed, after the type's 1ch margin.
    let after = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().injected_text.iter().map(|injection| (injection.position, injection.columns, injection.content.clone())).collect::<Vec<_>>());
    assert_eq!(after(cx), [(Position::new(1, 3), 7., " \u{2190} own".to_string())]);

    workbench.update(cx, |workbench, _| {
        let editor = workbench.editors.active_mut().unwrap();
        editor.move_to(Position::new(0, 0), false);
        editor.type_text("\n\n\n");
        editor.move_to(Position::new(4, 3), false);
        editor.type_text("s");
    });
    let range = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().text_decorations.iter().map(|decoration| (decoration.start, decoration.end)).collect::<Vec<_>>());
    assert_eq!(range, [(Position::new(4, 0), Position::new(4, 3))]);
    assert_eq!(after(cx)[0].0, Position::new(4, 3));

    let hover = |line: usize, column: usize, cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let anchor = crate::workbench::content_hover::Anchor { model_id: 0, line, start: column, end: column };
            let parts = workbench.text_decoration_hover_parts(workbench.editors.active().unwrap(), anchor);
            parts.into_iter().map(|part| (part.start, part.end, matches!(part.content, crate::workbench::content_hover::PartContent::Markdown(ref messages) if messages == &[json!({ "value": "Decoration hover message" })]))).collect::<Vec<_>>()
        })
    };
    assert_eq!(hover(4, 1, cx), [(Position::new(4, 0), Position::new(4, 3), true)]);
    assert!(hover(4, 4, cx).is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Where two types color one range, the one registered first wins (its rule is last in the sheet), whatever the
/// order they are set in, and a themed rule over both; an extension's range is clamped to the model; a built-in
/// decoration set around an extension's keeps its content at its decoration.
#[gpui::test]
fn the_first_registered_type_wins_ranges_are_clamped_and_built_in_decorations_keep_the_content(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decoration-order", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("A"), json!({ "color": "#ff0000", "after": { "contentText": "a" } })], cx).unwrap();
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("B"), json!({ "color": "#0000ff" })], cx).unwrap();
    request("$trySetDecorationsFast", vec![json!(id), json!("A"), json!([1, 1, 1, 4])], cx).unwrap();
    request("$trySetDecorationsFast", vec![json!(id), json!("B"), json!([1, 1, 1, 4])], cx).unwrap();
    let drawn = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let editor = workbench.editors.active().unwrap();
            let styles = workbench.text_decoration_styles(editor, &Workbench::decorations_on(editor, 0..=0), 0, 4);
            crate::workbench::editor_view::text_decorations::overlay_text_decoration_styles(Vec::new(), &styles)[0].1.color
        })
    };
    let color = |hex: u32| Some(gpui::Hsla::from(gpui::rgb(hex)));
    assert_eq!(drawn(cx), color(0xff0000));
    // A theme kind's rule is more specific than every type's unthemed one.
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("C"), json!({ "light": { "color": "#00ff00" }, "dark": { "color": "#00ff00" } })], cx).unwrap();
    request("$trySetDecorationsFast", vec![json!(id), json!("C"), json!([1, 1, 1, 4])], cx).unwrap();
    assert_eq!(drawn(cx), color(0x00ff00));
    request("$removeTextEditorDecorationType", vec![json!("C")], cx).unwrap();

    let range = json!({ "startLineNumber": 99, "startColumn": 9, "endLineNumber": 2, "endColumn": 99 });
    request("$trySetDecorations", vec![json!(id), json!("B"), json!([{ "range": range }])], cx).unwrap();
    let ranges = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().text_decorations.iter().map(|decoration| (decoration.key.clone(), decoration.start, decoration.end)).collect::<Vec<_>>());
    assert_eq!(ranges(cx)[1], ("B".to_string(), Position::new(1, 3), Position::new(2, 5)));

    // A built-in decoration before the extension's, then removed: the extension's `after` stays at its end.
    workbench.update(cx, |workbench, _| {
        let editor = workbench.editors.active_mut().unwrap();
        editor.replace_decorations("built-in", vec![crate::editor::decoration_types::TextDecoration::new("built-in", Position::new(2, 0), Position::new(2, 1))]);
    });
    request("$trySetDecorationsFast", vec![json!(id), json!("A"), json!([1, 1, 1, 4])], cx).unwrap();
    workbench.update(cx, |workbench, _| {
        let editor = workbench.editors.active_mut().unwrap();
        editor.replace_decorations("built-in", Vec::new());
        editor.move_to(Position::new(0, 0), false);
        editor.type_text("x");
    });
    let after = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().injected_text.iter().map(|injection| (injection.id, injection.position)).collect::<Vec<_>>());
    assert_eq!(ranges(cx).iter().map(|(key, ..)| key.as_str()).collect::<Vec<_>>(), ["B", "A"]);
    assert_eq!(after, [(3, Position::new(0, 4))]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// An `after` at a line's end drops its trailing space when it is set (the view line's `nowrap`), and keeps drawing
/// the text whose width took its room after typing moves the line's end past it.
#[gpui::test]
fn a_contents_trimmed_text_is_drawn_after_an_edit(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decoration-content-trim", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("T"), json!({ "rangeBehavior": 1, "after": { "contentText": "xy  " } })], cx).unwrap();
    request("$trySetDecorationsFast", vec![json!(id), json!("T"), json!([1, 1, 1, 4])], cx).unwrap();
    workbench.update(cx, |workbench, _| {
        let editor = workbench.editors.active_mut().unwrap();
        assert_eq!(editor.injected_text[0].content, "xy");
        editor.move_to(Position::new(0, 3), false);
        editor.type_text("z");
    });
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let char_width = workbench.read_with(cx, |workbench, _| workbench.editor_font_size(workbench.editors.active().unwrap()) * crate::workbench::inlay_hints::EDITOR_CHAR_EM);
    let content = cx.debug_bounds("decoration-content-1").expect("the after content is drawn");
    // GPUI rounds the layout to half pixels; a third char ("xy ") would be 7 px wider.
    let width = f32::from(content.size.width);
    assert!((width - 2. * char_width).abs() <= 0.5, "{width} for chars {char_width} wide");
    std::fs::remove_dir_all(dir).unwrap();
}

/// inlineDecorations.ts `_getOrCreateViewModelDecoration` widens an `isWholeLine` decoration from the model's current
/// text, so Error Lens's message (#890) stays at the end of its line through edits, undo and another editor's edits.
#[gpui::test]
fn a_whole_line_decorations_content_stays_at_the_lines_end_after_edits(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decoration-whole-line-edit", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    let options = json!({ "isWholeLine": true, "before": { "contentText": "b" }, "after": { "contentText": "a" } });
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("T"), options], cx).unwrap();
    // An empty range inside "three".
    request("$trySetDecorationsFast", vec![json!(id), json!("T"), json!([3, 3, 3, 3])], cx).unwrap();
    workbench.update(cx, |workbench, _| {
        let content = |editor: &crate::editor::OpenEditor| editor.injected_text.iter().map(|injection| injection.position).collect::<Vec<_>>();
        let editor = workbench.editors.active_mut().unwrap();
        assert_eq!(content(editor), [Position::new(2, 0), Position::new(2, 5)]);
        // On another line.
        editor.move_to(Position::new(0, 0), false);
        editor.type_text("x");
        assert_eq!(content(editor), [Position::new(2, 0), Position::new(2, 5)]);
        // On its own line, which gets longer, and back.
        editor.move_to(Position::new(2, 5), false);
        editor.type_text("s!");
        assert_eq!(content(editor), [Position::new(2, 0), Position::new(2, 7)]);
        editor.undo().unwrap();
        assert_eq!(content(editor), [Position::new(2, 0), Position::new(2, 5)]);
        // Another editor of the model makes the line longer.
        let mut other = crate::editor::OpenEditor::of_model(editor.model.clone(), false, editor.model_id + 1);
        other.move_to(Position::new(2, 5), false);
        other.type_text("ws");
        editor.sync_with_model();
        assert_eq!(content(editor), [Position::new(2, 0), Position::new(2, 7)]);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// abstractCodeEditorService.ts `getCSSTextForModelDecorationContentClassName`: `width` makes the content an
/// inline block, its border box with `box-sizing: border-box` once a border is set, and the margin takes room
/// outside it.
#[gpui::test]
fn a_decorations_content_box_takes_its_width_and_margin(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decoration-content-box", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    let options = json!({ "after": { "contentText": "ab", "width": "5ch", "padding": "0 1ch", "border": "1px solid", "borderWidth": "0 0 0 2px", "borderColor": "rebeccapurple", "margin": "0 0 0 2ch", "backgroundColor": "hsl(280, 60%, 40%)" } });
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("TextEditorDecorationType1"), options], cx).unwrap();
    request("$trySetDecorationsFast", vec![json!(id), json!("TextEditorDecorationType1"), json!([1, 1, 1, 4])], cx).unwrap();
    let columns = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().injected_text[0].columns);
    assert_eq!(columns, 7.);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let char_width = workbench.read_with(cx, |workbench, _| workbench.editor_font_size(workbench.editors.active().unwrap()) * crate::workbench::inlay_hints::EDITOR_CHAR_EM);
    let content = cx.debug_bounds("decoration-content-1").expect("the after content is drawn");
    // GPUI rounds the layout to whole pixels.
    assert_eq!(f32::from(content.size.width), (5. * char_width).round());

    // The IntelliJ-style blame gutter's `background`: a tint layer over the gutter's color, and its
    // uncommitted lines' `color-mix()`.
    workbench.read_with(cx, |workbench, _| {
        let gutter = workbench.theme.color("editorGutter.background").unwrap();
        let tinted = workbench.css_value_color("linear-gradient(rgba(246, 106, 10, 0.32), rgba(246, 106, 10, 0.32)), var(--vscode-editorGutter-background)").unwrap();
        assert!((tinted.r - (0.32 * 246. / 255. + 0.68 * gutter.r)).abs() < 1e-4 && (tinted.b - (0.32 * 10. / 255. + 0.68 * gutter.b)).abs() < 1e-4 && tinted.a == 1., "{tinted:?}");
        let mixed = workbench.css_value_color("color-mix(in srgb, #ff0000 35%, transparent)").unwrap();
        assert!((mixed.r - 1.).abs() < 1e-4 && (mixed.a - 0.35).abs() < 1e-4, "{mixed:?}");
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// inlineDecorations.ts `_getOrCreateViewModelDecoration`: `isWholeLine: true` expands the view range to column 0
/// through the line's end, so `after` content on a zero-width `Range(line, 1, line, 1)` sits at the end of the line
/// and stays there after edits, and `before` sits at column 0.
#[gpui::test]
fn whole_line_decoration_content_sits_at_line_edges_and_tracks_edits(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decoration-whole-line-content", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("Blame"), json!({ "isWholeLine": true, "rangeBehavior": 1 })], cx).unwrap();
    let decorations = json!([
        { "range": { "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 1 }, "renderOptions": { "after": { "contentText": " blame" } } },
        { "range": { "startLineNumber": 3, "startColumn": 3, "endLineNumber": 3, "endColumn": 3 }, "renderOptions": { "before": { "contentText": "tag " } } },
    ]);
    request("$trySetDecorations", vec![json!(id), json!("Blame"), decorations], cx).unwrap();
    let injections = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            workbench
                .editors
                .active()
                .unwrap()
                .injected_text
                .iter()
                .filter(|injection| injection.owner == InjectionOwner::DecorationContent)
                .map(|injection| (injection.position, injection.content.clone()))
                .collect::<Vec<_>>()
        })
    };
    // Line 1 is "two" (len 3): `after` sits at (1, 3); line 2 is "three": `before` sits at (2, 0).
    assert_eq!(injections(cx), [(Position::new(1, 3), " blame".to_string()), (Position::new(2, 0), "tag ".to_string())]);

    // Typing at the end of line 1 extends it to "two extra" (len 9): `after` stays at the new end of line.
    workbench.update(cx, |workbench, _| {
        let editor = workbench.editors.active_mut().unwrap();
        editor.move_to(Position::new(1, 3), false);
        editor.type_text(" extra");
    });
    assert_eq!(injections(cx), [(Position::new(1, 9), " blame".to_string()), (Position::new(2, 0), "tag ".to_string())]);

    // Inserting a line above shifts both decorations down one line while keeping them at the line edges.
    workbench.update(cx, |workbench, _| {
        let editor = workbench.editors.active_mut().unwrap();
        editor.move_to(Position::new(0, 0), false);
        editor.type_text("\n");
    });
    assert_eq!(injections(cx), [(Position::new(2, 9), " blame".to_string()), (Position::new(3, 0), "tag ".to_string())]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// textModel.ts `_validateRangeRelaxedNoAllocations`: `Number.MAX_VALUE` (`f64::MAX`) columns are preserved and
/// clamped to the end of the line instead of being dropped.
#[gpui::test]
fn max_value_float_range_coordinates_clamp_to_line_end(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("decoration-max-value", cx);
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    request("$registerTextEditorDecorationType", vec![json!("test"), json!("Blame"), json!({})], cx).unwrap();
    let decoration = json!({
        "range": { "startLineNumber": 2, "startColumn": f64::MAX, "endLineNumber": 2, "endColumn": f64::MAX },
        "renderOptions": { "after": { "contentText": " blame" } },
    });
    request("$trySetDecorations", vec![json!(id), json!("Blame"), json!([decoration])], cx).unwrap();
    let (ranges, injections) = workbench.read_with(cx, |workbench, _| {
        let editor = workbench.editors.active().unwrap();
        let ranges = editor.text_decorations.iter().map(|decoration| (decoration.start, decoration.end)).collect::<Vec<_>>();
        let injections = editor
            .injected_text
            .iter()
            .filter(|injection| injection.owner == InjectionOwner::DecorationContent)
            .map(|injection| (injection.position, injection.content.clone()))
            .collect::<Vec<_>>();
        (ranges, injections)
    });
    assert_eq!(ranges, [(Position::new(1, 3), Position::new(1, 3))]);
    assert_eq!(injections, [(Position::new(1, 3), " blame".to_string())]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// mainThreadEditor.ts `setConfiguration`: the code editor takes the extension's cursorStyle and lineNumbers
/// (`updateOptions`), and `_updatePropertiesNow` sends the changed options back once.
#[gpui::test]
fn set_options_apply_the_cursor_style_and_line_numbers(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-set-options-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("far.js"), "one\ntwo").unwrap();
    let (sender, messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx));
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let added: Vec<Value> = messages.try_iter().filter(|message| message.method == "$acceptDocumentsAndEditorsDelta").map(|message| message.args[0]["addedEditors"][0]["options"].clone()).collect();
    assert_eq!((&added[0]["cursorStyle"], &added[0]["lineNumbers"]), (&json!(1), &json!(1)));

    let set = |options: Value, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", "$trySetOptions", &[json!(id), options], window, cx));
    assert_eq!(set(json!({ "cursorStyle": 2, "lineNumbers": 2 }), cx), Ok(Value::Null));
    let line_numbers = workbench.read_with(cx, |workbench, _| workbench.line_numbers(workbench.editors.active().unwrap()));
    assert_eq!(line_numbers, crate::workbench::editor_view::LineNumbers::Relative);
    let sent: Vec<Value> = messages.try_iter().filter(|message| message.method == "$acceptEditorPropertiesChanged").map(|message| message.args[1]["options"].clone()).collect();
    assert_eq!(sent.len(), 1);
    assert_eq!((&sent[0]["cursorStyle"], &sent[0]["lineNumbers"]), (&json!(2), &json!(2)));
    // An unchanged configuration sends nothing.
    set(json!({ "cursorStyle": 2, "lineNumbers": 2 }), cx).unwrap();
    assert_eq!(messages.try_iter().filter(|message| message.method == "$acceptEditorPropertiesChanged").count(), 0);

    // `zenMode.hideLineNumbers` turns the drawn line numbers off, and the host hears it.
    let zen_line_numbers = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.toggle_zen_mode(false, window, cx));
        messages.try_iter().filter(|message| message.method == "$acceptEditorPropertiesChanged").map(|message| message.args[1]["options"]["lineNumbers"].clone()).collect::<Vec<_>>()
    };
    assert_eq!(zen_line_numbers(cx), [json!(0)]);
    assert_eq!(zen_line_numbers(cx), [json!(2)]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn text_editor_show_and_hide_open_and_close_the_editor(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("show-hide-editor", cx);
    std::fs::write(dir.join("near.js"), "four").unwrap();
    open(&workbench, vec![file_uri(&dir.join("far.js"))], cx).unwrap();
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    let request = |method: &str, args: Vec<Value>, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadTextEditors", method, &args, window, cx));
    // extHostTextEditor.ts `show(column)`: the editor's document opens in that column.
    assert_eq!(request("$tryShowEditor", vec![json!(id), json!(1)], cx), Ok(Value::Null));
    let (groups, active) = workbench.read_with(cx, |workbench, _| (workbench.groups_in_grid_order().len(), workbench.editors.active().unwrap().document().name()));
    assert_eq!((groups, active.as_str()), (2, "far.js"));
    // `hide()` closes the editor in its group; an unknown id is no error.
    let id = workbench.read_with(cx, |workbench, _| crate::host_sync::snapshot_id(workbench.editors.active().unwrap()));
    assert_eq!(request("$tryHideEditor", vec![json!(id)], cx), Ok(Value::Null));
    // The emptied second group closes too (`workbench.editor.closeEmptyGroups`).
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.groups_in_grid_order().len()), 1);
    assert_eq!(request("$tryHideEditor", vec![json!("unknown")], cx), Ok(Value::Null));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn view_columns_pick_or_add_groups_in_grid_order(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("view-columns", cx);
    let show = |position: i64, cx: &mut VisualTestContext| {
        let uri = file_uri(&dir.join("far.js"));
        workbench.update_in(cx, |workbench, window, cx| workbench.try_show_text_document(&uri, &json!({ "position": position }), window, cx)).unwrap();
        workbench.read_with(cx, |workbench, _| (workbench.groups_in_grid_order().len(), workbench.groups_in_grid_order().iter().position(|group| *group == workbench.editors.id).unwrap()))
    };
    // window.test.ts `editor, assign and check view columns`: One, Two and Three are the first three groups.
    assert_eq!(show(0, cx), (1, 0));
    assert_eq!(show(1, cx), (2, 1));
    assert_eq!(show(2, cx), (3, 2));
    assert_eq!(show(0, cx), (3, 0));
    // ACTIVE keeps the group, SIDE takes the neighbour to the right.
    assert_eq!(show(-1, cx), (3, 0));
    assert_eq!(show(-2, cx), (3, 1));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn workbench_open_reads_a_provider_resource_through_the_host(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (sender, messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx));
    let uri = json!({ "scheme": "fake-fs", "path": "/a/b.txt" });
    let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("_workbench.open", vec![uri.clone()], window, cx));
    let crate::commands::Outcome::Pending(mut opened) = outcome else { panic!("the open waits for the provider") };
    let asked = messages.try_iter().find(|message| message.method == "resolveTextContent").expect("asked the host");
    assert_eq!(asked.args, [uri.clone()]);
    let _ = asked.reply.expect("a call").send(Ok(json!(b"from the provider".to_vec())));
    cx.run_until_parked();
    assert_eq!(opened.try_recv().unwrap(), Some(Ok(Value::Null)));
    let text = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().lines.join("\n")));
    assert_eq!(text.as_deref(), Some("from the provider"));

    // mainThreadDocumentContentProviders.ts `$onVirtualDocumentChange`: computeMoreMinimalEdits keeps "from the " untouched.
    _ = messages.try_iter().count();
    workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocumentContentProviders", "$onVirtualDocumentChange", &[uri.clone(), json!("from the server")], window, cx)).unwrap();
    let changed = messages.try_iter().find(|message| message.method == "$acceptModelChanged").expect("the host hears the change");
    let offsets: Vec<u64> = changed.args[1]["changes"].as_array().unwrap().iter().map(|change| change["rangeOffset"].as_u64().unwrap()).collect();
    assert!(!offsets.is_empty() && offsets.iter().all(|&offset| offset >= 9), "changes at {offsets:?}");
    let text = workbench.read_with(cx, |workbench, _| workbench.editors.active().map(|editor| editor.document().lines.join("\n")));
    assert_eq!(text.as_deref(), Some("from the server"));
}

/// mainThreadLanguages.ts `$tokensAtPosition`: without a grammar the line is one Other token; a model that is not
/// open has none.
#[gpui::test]
fn tokens_at_position_answers_the_token_of_an_open_model(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("tokens-at-position", cx);
    let uri = file_uri(&dir.join("far.js"));
    let position = json!({ "lineNumber": 2, "column": 2 });
    let ask = |cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadLanguages", "$tokensAtPosition", &[uri.clone(), position.clone()], window, cx));
    assert_eq!(ask(cx), Ok(Value::Null));
    assert_eq!(open(&workbench, vec![uri.clone()], cx), Ok(Value::Null));
    assert_eq!(ask(cx), Ok(json!({ "type": 0, "range": { "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 4 } })));
    std::fs::remove_dir_all(dir).unwrap();
}

/// mainThreadLanguages.ts `$computeFullSyntaxHighlighting`: a language by its name, tokens with one style merged,
/// a token per newline; an unknown language is one plain token.
#[gpui::test]
fn full_syntax_highlighting_tokenizes_with_the_theme(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let languages = Languages::new(&exthost::scan::scan_builtin_extensions(&app_root.join("extensions")).unwrap());
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, languages, crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
    let ask = |source: &str, language: &str, cx: &mut VisualTestContext| {
        let args = [json!(source), json!(language)];
        workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadLanguages", "$computeFullSyntaxHighlighting", &args, window, cx)).unwrap()
    };
    let result = ask("let x\nx", "TypeScript", cx);
    let tokens: Vec<(u64, u64)> = result["tokens"].as_array().unwrap().iter().map(|token| (token["length"].as_u64().unwrap(), token["foreground"].as_u64().unwrap())).collect();
    let color = |index: u64| result["colorMap"][index as usize].as_str().unwrap().to_owned();
    assert_eq!(tokens.iter().map(|(length, _)| length).sum::<u64>(), 7);
    assert_eq!(tokens[0].0, 3, "`let`");
    assert_eq!(color(tokens[0].1), "#569cd6ff");
    assert_eq!(tokens[tokens.len() - 2], (1, 0), "the newline");
    assert_eq!(result["colorMap"][0], "");
    assert_eq!(ask("ab", "no-such-language", cx)["tokens"], json!([{ "length": 2, "foreground": 0, "fontStyle": 0 }]));
}

#[gpui::test]
fn workspace_encodings_read_files_encoding_of_the_resource_language(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-encoding-language-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("User")).unwrap();
    std::fs::write(dir.join("User/settings.json"), r#"{ "[plaintext]": { "files.encoding": "iso88591", "files.autoGuessEncoding": true } }"#).unwrap();
    std::fs::write(dir.join("server.log"), "log").unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    let settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    let ask = |method: &str, path: &Path, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.resolve_text_file_encoding(method, &file_uri(path), &Value::Null, &Value::Null));
    let text = dir.join("notes.txt");
    assert_eq!(ask("$resolveDecoding", &text, cx), json!({ "preferredEncoding": "iso88591", "guessEncoding": true, "candidateGuessEncodings": [] }));
    assert_eq!(ask("$resolveEncoding", &text, cx), json!({ "encoding": "iso88591", "addBOM": false }));
    let log = dir.join("server.log");
    assert_eq!(ask("$resolveEncoding", &log, cx)["encoding"], "utf8", "no language matches the path");
    assert_eq!(open(&workbench, vec![file_uri(&log)], cx), Ok(Value::Null));
    assert_eq!(ask("$resolveEncoding", &log, cx)["encoding"], "iso88591", "the open model is plaintext");
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn the_extension_host_reads_default_settings_from_the_workbench(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), PathBuf::from("/nonexistent/User"), None);
    let settings = std::sync::Arc::new(std::sync::Mutex::new(settings));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    let ask = |path: &str, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.default_settings_content(&json!({ "scheme": "vscode", "authority": "defaultsettings", "path": path })));
    assert!(ask("/defaultSettings.jsonc", cx).as_str().unwrap().starts_with('{'));
    assert!(ask("/keybindings.json", cx).as_str().unwrap().starts_with("// Override key bindings"));
    assert_eq!(ask("/missing.json", cx), Value::Null);
}

/// mainThreadDocuments.ts \`$trySaveDocument\` awaits \`textFileService.save\`: an untitled document's answer comes once
/// the save dialog picked its file and the text is written.
#[gpui::test]
fn save_document_answers_after_the_save_dialog(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-save-after-dialog-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let settings = std::sync::Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)));
    drop(settings.lock().unwrap().update_value("files.simpleDialog.enable", Some(&json!(true)), config::service::Target::User, None, &[]).unwrap());
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    let (requests, received) = futures::channel::mpsc::unbounded();
    workbench.update_in(cx, |_, window, cx| crate::workbench::extension_host_restart::serve_main_thread_requests(received, window, cx));
    let uri = workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocuments", "$tryCreateDocument", &[json!({ "content": "hello" })], window, cx)).unwrap();

    let (reply, answer) = std::sync::mpsc::channel();
    requests.unbounded_send(crate::main_thread::HostRequest { proxy: "MainThreadDocuments", method: "$trySaveDocument".into(), args: vec![uri], reply }).unwrap();
    cx.run_until_parked();
    assert!(answer.try_recv().is_err(), "no answer while the save dialog is open");
    let target = dir.join("saved.txt");
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.with_current_quick_input(window, cx, |input| input.edit_input(|input_box| input_box.set_value(target.to_string_lossy().into_owned())));
        _ = workbench.execute_command("workbench.action.acceptSelectedQuickOpenItem", vec![], window, cx);
    });
    cx.run_until_parked();
    assert_eq!(answer.try_recv().unwrap(), Ok(json!(true)));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");
    std::fs::remove_dir_all(dir).unwrap();
}

/// mainThreadDocuments.ts `_handleAsResourceInput`: `openTextDocument(uri, { encoding })` of an open, clean model of
/// an extension's file system provider decodes the bytes the provider reads again (textFileEditorModel.ts `setEncodingInternal`).
#[gpui::test]
fn open_document_with_an_encoding_decodes_a_provider_model_again(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("provider-encoding", cx);
    let uri = json!({ "scheme": "fake-fs", "path": "/a/latin.txt" });
    let bytes = json!(b"caf\xe9".to_vec());
    let open = |encoding: Value, cx: &mut VisualTestContext| workbench.update(cx, |workbench, cx| workbench.try_open_document(&uri, &json!({ "encoding": encoding }), &bytes, false, cx));
    open(json!("utf8"), cx).unwrap();
    open(json!("iso88591"), cx).unwrap();
    let document = workbench.read_with(cx, |workbench, _| workbench.editors.model("fake-fs", Path::new("/a/latin.txt")).map(|model| (model.document().lines.join("\n"), model.document().encoding.clone())));
    assert_eq!(document, Some(("café".to_string(), "iso88591".to_string())));
    std::fs::remove_dir_all(dir).unwrap();
}

/// uriIdentityService.ts `asCanonicalUri` keeps the casing opened first in any group: `openTextDocument` of another
/// casing resolves to the model whose only editor is in another group.
#[gpui::test]
fn open_document_in_another_casing_finds_the_model_in_another_group(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("casing-other-group", cx);
    assert_eq!(open(&workbench, vec![file_uri(&dir.join("far.js"))], cx), Ok(Value::Null));
    crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
    let opened = workbench.update(cx, |workbench, cx| workbench.try_open_document(&file_uri(&dir.join("FAR.js")), &json!({}), &Value::Null, true, cx));
    assert_eq!(opened.unwrap()["path"], file_uri(&dir.join("far.js"))["path"]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// textFileEditorModel.ts resolves a new model with `acceptTextOnly`: `openTextDocument` of a binary file fails, so an
/// extension can fall back to `vscode.open` and its Image Preview (rscode#1678).
#[gpui::test]
fn open_document_rejects_a_binary_file(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("binary-document", cx);
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01";
    std::fs::write(dir.join("image.png"), png).unwrap();
    std::fs::write(dir.join("utf16.txt"), b"\xff\xfeh\0i\0").unwrap();
    let ask = |uri: &Value, content: Value, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocuments", "$tryOpenDocument", &[uri.clone(), json!({}), content], window, cx))
    };
    let assert_binary = |result: Result<Value, Value>| assert!(result.unwrap_err().to_string().contains("File seems to be binary and cannot be opened as text"));

    let image = file_uri(&dir.join("image.png"));
    assert_binary(ask(&image, Value::Null, cx));
    assert_binary(ask(&json!({ "scheme": "fake-fs", "path": "/image.png" }), json!(png.to_vec()), cx));
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.model("file", &dir.join("image.png")).is_none()));
    assert!(ask(&file_uri(&dir.join("utf16.txt")), Value::Null, cx).is_ok());

    // The placeholder of a binary file has an empty model, which is not the file's text.
    workbench.update(cx, |workbench, cx| {
        let placeholder = workbench.read_file_editor_document("file", &dir.join("image.png"), false, false);
        workbench.editors.open(placeholder, true);
        workbench.editors_changed(cx);
    });
    assert_binary(ask(&image, Value::Null, cx));
    std::fs::remove_dir_all(dir).unwrap();
}

/// `files_changed` leaves the placeholder of a binary file alone, so a file that became text is read again when an
/// extension asks for it. Its tabs show the text without coming to the front.
#[gpui::test]
fn open_document_reads_a_binary_placeholder_again(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("binary-became-text", cx);
    let (file, other) = (dir.join("data.txt"), dir.join("other.txt"));
    std::fs::write(&file, b"a\0\0\0b").unwrap();
    std::fs::write(&other, "other").unwrap();
    workbench.update(cx, |workbench, cx| {
        for path in [&file, &other] {
            let document = workbench.read_file_editor_document("file", path, false, false);
            workbench.editors.open(document, false);
        }
        workbench.editors_changed(cx);
    });
    // A second group shows the placeholder too, behind the other file.
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.editors.activate(0);
        drop(workbench.execute_command("workbench.action.splitEditor", Vec::new(), window, cx));
        let document = workbench.read_file_editor_document("file", &other, false, false);
        workbench.editors.open(document, false);
        workbench.editors_changed(cx);
    });
    cx.run_until_parked();
    let ask = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocuments", "$tryOpenDocument", &[file_uri(&file), json!({}), Value::Null], window, cx))
    };
    assert!(ask(cx).is_err());

    std::fs::write(&file, "one\ntwo").unwrap();
    assert_eq!(ask(cx).unwrap(), file_uri(&file));
    workbench.read_with(cx, |workbench, _| {
        let tabs: Vec<_> = workbench.editors.all_tabs().map(|tab| (tab.document().path.clone(), tab.document().lines.clone(), tab.document().open_error.is_some())).collect();
        let group = [(file.clone(), vec!["one".to_string(), "two".to_string()], false), (other.clone(), vec!["other".to_string()], false)];
        assert_eq!(tabs, [group.clone(), group].concat());
        assert_eq!(workbench.editors.active().unwrap().document().path, other);
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// Open Anyway gives the active group a text model of its own beside the other group's placeholder. An extension that
/// asks for the file must not replace the unsaved text.
#[gpui::test]
fn open_document_keeps_unsaved_text_beside_a_binary_placeholder(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("binary-open-anyway", cx);
    let file = dir.join("data.txt");
    std::fs::write(&file, b"a\0\0\0b").unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        let document = workbench.read_file_editor_document("file", &file, false, false);
        workbench.editors.open(document, false);
        workbench.editors_changed(cx);
        drop(workbench.execute_command("workbench.action.splitEditor", Vec::new(), window, cx));
    });
    cx.run_until_parked();
    workbench.update(cx, |workbench, cx| {
        workbench.reopen_file_editor("file", &file, false, true, cx);
        workbench.editors.active_mut().unwrap().execute_edits(vec![(Position::new(0, 0), Position::new(0, 0), "unsaved ".into(), false)], None, EditReason::ApplyEdits);
    });
    std::fs::write(&file, "text by now").unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocuments", "$tryOpenDocument", &[file_uri(&file), json!({}), Value::Null], window, cx)).unwrap();
    workbench.read_with(cx, |workbench, _| {
        let active = workbench.editors.active().unwrap();
        assert!(active.is_dirty());
        assert!(active.document().lines[0].starts_with("unsaved "));
    });
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn open_document_keeps_an_edit_made_to_a_binary_placeholder(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("binary-edited", cx);
    let file = dir.join("data.txt");
    std::fs::write(&file, b"a\0\0\0b").unwrap();
    workbench.update(cx, |workbench, cx| {
        let document = workbench.read_file_editor_document("file", &file, false, false);
        workbench.editors.open(document, false);
        workbench.editors_changed(cx);
        workbench.editors.active_mut().unwrap().execute_edits(vec![(Position::new(0, 0), Position::new(0, 0), "unsaved".into(), false)], None, EditReason::ApplyEdits);
    });
    std::fs::write(&file, "text by now").unwrap();
    workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocuments", "$tryOpenDocument", &[file_uri(&file), json!({}), Value::Null], window, cx)).unwrap();
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.clone()), ["unsaved"]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn open_document_of_a_deleted_binary_placeholder_says_it_does_not_read(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("binary-deleted", cx);
    let file = dir.join("data.bin");
    std::fs::write(&file, b"a\0\0\0b").unwrap();
    workbench.update(cx, |workbench, cx| {
        let document = workbench.read_file_editor_document("file", &file, false, false);
        workbench.editors.open(document, false);
        workbench.editors_changed(cx);
    });
    std::fs::remove_file(&file).unwrap();
    let answer = workbench.update_in(cx, |workbench, window, cx| workbench.answer_host_request("MainThreadDocuments", "$tryOpenDocument", &[file_uri(&file), json!({}), Value::Null], window, cx));
    assert!(answer.unwrap_err().to_string().contains("Unable to read file"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The diff editor opens its sides itself: a changed binary file still gets its diff instead of an error.
#[gpui::test]
fn a_diff_of_a_binary_file_still_opens(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("binary-diff", cx);
    for name in ["old.bin", "new.bin"] {
        std::fs::write(dir.join(name), b"a\0\0\0b").unwrap();
    }
    let sides = vec![file_uri(&dir.join("old.bin")), file_uri(&dir.join("new.bin"))];
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("_workbench.diff", sides, window, cx)));
    cx.run_until_parked();
    assert!(workbench.read_with(cx, |workbench, _| workbench.editors.active_diff().is_some()));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn open_document_rejects_an_existing_model_over_the_sync_limit(cx: &mut TestAppContext) {
    let (dir, workbench, cx) = workbench_in("large-model-sync", cx);
    let uri = file_uri(&dir.join("far.js"));
    open(&workbench, vec![uri.clone()], cx).unwrap();
    workbench.update(cx, |workbench, cx| {
        workbench.editors.active_mut().unwrap().document_mut().too_large_for_syncing = true;
        let error = workbench.try_open_document(&uri, &json!({}), &Value::Null, false, cx).unwrap_err();
        assert!(error.to_string().contains("Files above 50MB"));
    });
    std::fs::remove_dir_all(dir).unwrap();
}
