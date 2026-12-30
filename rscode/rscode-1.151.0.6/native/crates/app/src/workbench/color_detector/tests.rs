use std::path::Path;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::host_sync::{HostMessage, HostSync};
use crate::languages::Languages;
use crate::theme::load_theme;

/// Answers every `$provideDocumentColors` asked so far, `after` it was asked; whether one was.
fn answer_colors(receiver: &Receiver<HostMessage>, after: Duration, cx: &mut VisualTestContext) -> bool {
    cx.run_until_parked();
    let requests: Vec<HostMessage> = receiver.try_iter().filter(|message| message.method == "$provideDocumentColors").collect();
    cx.executor().advance_clock(after);
    let asked = !requests.is_empty();
    for request in requests {
        let _ = request.reply.expect("a call").send(Ok(json!([])));
    }
    cx.run_until_parked();
    asked
}

/// colorDetector.ts (1.150.0, #350197): the color decorations are `NeverGrowsWhenTypingAtEdges` with
/// `collapseOnReplaceEdit`, so text typed at a color's start goes before its box, and the box of a deleted color stays
/// collapsed after the text typed where it was.
#[gpui::test]
fn text_typed_at_a_color_goes_before_its_box(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-color-typing-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "#ff0000\n#00ff00\n#0000ff").unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        workbench
    });
    let positions = workbench.update(cx, |workbench, _| {
        let model_id = workbench.editors.active().unwrap().model_id;
        let color = |line| ColorData { start: Position::new(line, 0), end: Position::new(line, 7), color: [1., 0., 0., 1.], handle: None };
        workbench.color_detector.editors.entry(model_id).or_default();
        workbench.update_color_decorators(model_id, vec![color(0), color(1), color(2)]);
        let editor = workbench.editors.code_editor_mut(model_id).unwrap();
        editor.set_selections(vec![crate::editor::Selection::caret(Position::new(0, 0))]);
        editor.type_text("x");
        editor.set_selections(vec![crate::editor::Selection { anchor: Position::new(1, 0), head: Position::new(2, 7) }]);
        editor.type_text("");
        editor.set_selections(vec![crate::editor::Selection::caret(Position::new(1, 0))]);
        editor.type_text("some text");
        [0, 1].map(|line| editor.injected_text_on(line).iter().map(|injection| injection.position).collect::<Vec<_>>())
    });
    assert_eq!(positions, [vec![Position::new(0, 1)], vec![Position::new(1, 9), Position::new(1, 9)]]);

    // The lines at the end of a color are deleted before the colors are computed again.
    workbench.update(cx, |workbench, cx| {
        let model_id = workbench.editors.active().unwrap().model_id;
        workbench.update_color_decorators(model_id, vec![ColorData { start: Position::new(0, 0), end: Position::new(1, 3), color: [1., 0., 0., 1.], handle: None }]);
        let editor = workbench.editors.code_editor_mut(model_id).unwrap();
        editor.set_selections(vec![crate::editor::Selection { anchor: Position::new(0, 0), head: Position::new(1, 9) }]);
        editor.type_text("ab");
        let editor = workbench.editors.active().unwrap();
        let color = workbench.color_data_at(editor, Position::new(0, 1)).unwrap();
        assert_eq!((color.start, color.end), (Position::new(0, 0), Position::new(0, 2)));
        drop(workbench.create_color_hover(editor, &color, cx));
    });
    std::fs::remove_dir_all(dir).unwrap();
}

/// 'Document Colors' debounce: after six answers of 3000ms an edit computes the colors again after 3000ms, not after
/// `RECOMPUTE_TIME`.
#[gpui::test]
fn the_delay_follows_the_providers_answer_time(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("code-gpui-color-detector-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "red\n").unwrap();
    let workspace = config::workspace::Workspace::folder(dir.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (sender, receiver) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(sender), cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        workbench.language_features.register(REGISTER, vec![json!(1), json!("*")]);
        workbench.color_detector_model_changed(cx);
        workbench.color_providers_changed(cx);
        workbench
    });
    let answer_time = Duration::from_millis(3000);
    assert!(answer_colors(&receiver, answer_time, cx));
    for _ in 0..5 {
        let delay = workbench.update(cx, |workbench, cx| {
            workbench.color_detector_content_changed(cx);
            let key = workbench.color_debounce_key(workbench.editors.active().unwrap());
            workbench.color_detector.debounce.get(&key)
        });
        cx.executor().advance_clock(delay);
        assert!(answer_colors(&receiver, answer_time, cx));
    }
    workbench.update(cx, |workbench, cx| workbench.color_detector_content_changed(cx));
    cx.executor().advance_clock(answer_time - Duration::from_millis(1));
    assert!(!answer_colors(&receiver, Duration::ZERO, cx), "the answers took 3000ms, so the debounce is 3000ms, not RECOMPUTE_TIME");
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    workbench.update(cx, |workbench, cx| workbench.color_detector_content_changed(cx));
    assert!(answer_colors(&receiver, Duration::ZERO, cx));
    cx.executor().advance_clock(answer_time);
    assert!(answer_colors(&receiver, Duration::ZERO, cx), "an edit before the answer computes the colors again");

    let ask = |cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, cx| workbench.color_detector_content_changed(cx));
        cx.executor().advance_clock(answer_time);
        cx.run_until_parked();
        let request = receiver.try_iter().find(|message| message.method == "$provideDocumentColors");
        request.expect("asked though an earlier request has no answer").reply.expect("a call")
    };
    let shown_after = |reply: oneshot::Sender<Result<Value, Value>>, count: usize, cx: &mut VisualTestContext| {
        let red = json!({ "range": { "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 4 }, "color": [1, 0, 0, 1] });
        let _ = reply.send(Ok(json!(vec![red; count])));
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| workbench.editor_colors(workbench.editors.active().unwrap()).len())
    };
    let (first, second) = (ask(cx), ask(cx));
    assert_eq!(shown_after(first, 1, cx), 1, "the first answer shows while the second is awaited");
    assert_eq!(shown_after(second, 2, cx), 2);
    let (first, second) = (ask(cx), ask(cx));
    assert_eq!(shown_after(second, 3, cx), 3);
    assert_eq!(shown_after(first, 1, cx), 3, "an older answer does not replace a newer one");
    let (first, _second) = (ask(cx), ask(cx));
    workbench.update(cx, |workbench, cx| workbench.color_providers_changed(cx));
    assert_eq!(shown_after(first, 1, cx), 0, "nor does it come back after the colors were reset");
}
