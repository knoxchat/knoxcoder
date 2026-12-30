use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;

use config::workspace::Workspace;
use exthost::scan::scan_extension;
use exthost::session::ForwardedRequest;
use gpui::TestAppContext;
use serde_json::{Value, json};

use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::layout::Part;
use crate::workbench::part_view::CachedPart;

/// labels.ts `alignBadgeLastCharacter` (1.148.0 labels.test.ts): the last grapheme splits off only where shaping and
/// bidi layout survive the split.
#[test]
fn a_badge_splits_off_its_last_character_only_where_safe() {
    let split = |badge: &str| super::split_badge_last_character(badge).map(|(prefix, last)| [prefix, last]);
    assert_eq!(split("2, M").unwrap(), ["2, ", "M"]);
    assert_eq!(split("123, e\u{0301}").unwrap(), ["123, ", "e\u{0301}"], "one grapheme of two chars");
    let kept_whole = ["تم", "2, تم", "تم, M", "١, ٢", "\u{202E}1, M", "कक", "fi"];
    assert_eq!(kept_whole.map(split), [None, None, None, None, None, None, None]);
    let split_off = ["↓M", "↓M, M", "2, M", "M"].map(|badge| split(badge).map(|parts| parts.concat()));
    assert_eq!(split_off, [Some("↓M".into()), Some("↓M, M".into()), Some("2, M".into()), Some("M".into())]);
}

#[gpui::test]
fn explorer_rows_ask_each_provider_once_and_show_the_answer(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-decorations-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/a.ts"), "").unwrap();
    // Windows canonical paths are `\\?\` verbatim ones, which no editor resource uses.
    let dir = if cfg!(windows) { dir } else { dir.canonicalize().unwrap() };
    let (sender, receiver) = std::sync::mpsc::channel();
    let folder = Workspace::folder(dir.clone());
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, Some(folder), Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx));
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| drop(window.draw(cx)));
        cx.run_until_parked();
    };
    drop(workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.view.explorer", Vec::new(), window, cx)));
    draw(cx);
    receiver.try_iter().for_each(drop);

    let register = ForwardedRequest { req: 1, proxy: "MainThreadDecorations", method: "$registerDecorationProvider".into(), args: vec![json!(7), json!("Git")] };
    drop(workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(register, window, cx)));
    draw(cx);
    let mut asked = Vec::new();
    for message in receiver.try_iter().filter(|message| message.method == "$provideDecorations") {
        assert_eq!(message.args[0], json!(7));
        let mut reply = serde_json::Map::new();
        for request in message.args[1].as_array().unwrap() {
            let path = crate::uri::json_fs_path(&request["uri"]);
            if path.ends_with("src") {
                reply.insert(request["id"].to_string(), json!([false, "Folder", "F", null]));
            }
            asked.push(std::path::PathBuf::from(path));
        }
        let _ = message.reply.unwrap().send(Ok(Value::Object(reply)));
    }
    draw(cx);
    assert_eq!(asked, vec![dir.join("src")], "the one visible row");
    draw(cx);
    assert_eq!(receiver.try_iter().filter(|message| message.method == "$provideDecorations").count(), 0, "cached");
    let letter = workbench.read_with(cx, |workbench, _| workbench.file_decoration(&dir.join("src"), true).and_then(|decoration| decoration.letter));
    assert_eq!(letter.as_deref(), Some("F"));
}

/// A decoration answer redraws the labels that asked (decorationsService.ts `onDidChangeDecorations`): the side
/// bar's view, not the Workbench and with it every part.
#[gpui::test]
fn an_answer_redraws_the_side_bar_alone(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-decorations-redraw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ts"), "").unwrap();
    // Windows canonical paths are `\\?\` verbatim ones, which no editor resource uses.
    let dir = if cfg!(windows) { dir } else { dir.canonicalize().unwrap() };
    let (sender, receiver) = std::sync::mpsc::channel();
    let folder = Workspace::folder(dir.clone());
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, Some(folder), Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx));
    let draw = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| drop(window.draw(cx)));
        cx.run_until_parked();
    };
    drop(workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("workbench.view.explorer", Vec::new(), window, cx)));
    draw(cx);
    let register = ForwardedRequest { req: 1, proxy: "MainThreadDecorations", method: "$registerDecorationProvider".into(), args: vec![json!(7), json!("Git")] };
    drop(workbench.update_in(cx, |workbench, window, cx| workbench.handle_host_request(register, window, cx)));
    draw(cx);
    let side_bar_renders = |cx: &mut gpui::VisualTestContext| workbench.read_with(cx, |workbench, cx| workbench.part_view_entity(CachedPart::Grid(Part::SideBar)).unwrap().read(cx).renders);
    let before = side_bar_renders(cx);
    let notified = Rc::new(Cell::new(0));
    let _observer = {
        let notified = notified.clone();
        cx.update(|_, cx| cx.observe(&workbench, move |_, _| notified.set(notified.get() + 1)))
    };

    let request = receiver.try_iter().find(|message| message.method == "$provideDecorations").expect("the row asked");
    let id = request.args[1][0]["id"].to_string();
    let reply = serde_json::Map::from_iter([(id, json!([false, "Modified", "M", null]))]);
    let _ = request.reply.unwrap().send(Ok(Value::Object(reply)));
    draw(cx);
    assert_eq!(notified.get(), 0, "the workbench stays unnotified");
    assert!(side_bar_renders(cx) > before, "the side bar draws the answer");
    let letter = workbench.read_with(cx, |workbench, _| workbench.file_decoration(&dir.join("a.ts"), false).and_then(|decoration| decoration.letter));
    assert_eq!(letter.as_deref(), Some("M"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[gpui::test]
fn problems_decorate_the_file_before_other_providers_and_bubble_to_its_folder(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::path::PathBuf::from(crate::uri::fs_path("file", "", "/w"));
    let file_path = dir.join("src").join("a.ts");
    let (sender, _receiver) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx));
    let marker = |severity: u64| json!({ "severity": severity, "message": "m", "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 2 });
    let uri = json!({ "$mid": 1, "scheme": "file", "path": "/w/src/a.ts" });
    workbench.update(cx, |workbench, cx| {
        let mut decorations = workbench.decorations.borrow_mut();
        decorations.register(7);
        decorations.set(7, &file_path.to_string_lossy(), crate::decorations::DecorationData::from_reply(&json!([false, "Modified", "M", { "id": "gitDecoration.modifiedResourceForeground" }])));
        drop(decorations);
        workbench.change_many_markers("ts", &json!([[uri, [marker(4), marker(8)]]]), cx);
    });
    let file = workbench.read_with(cx, |workbench, _| workbench.file_decoration(&file_path, false)).unwrap();
    assert_eq!((file.letter.as_deref(), file.color.as_deref(), file.tooltip.as_deref()), (Some("2, M"), Some("list.errorForeground"), Some("2 problems in this file \u{2022} Modified")));
    let folder = workbench.read_with(cx, |workbench, _| workbench.file_decoration(&dir.join("src"), true)).unwrap();
    assert!(folder.bubbled);

    workbench.update(cx, |workbench, cx| workbench.change_many_markers("ts", &json!([[uri, [marker(1)]]]), cx));
    let file = workbench.read_with(cx, |workbench, _| workbench.file_decoration(&file_path, false)).unwrap();
    assert_eq!(file.letter.as_deref(), Some("M"), "hints and infos do not decorate");
}

/// explorerViewer.ts `getChildren` and explorerDecorationsProvider.ts: a missing single folder shows a file item of its
/// own resource, a missing root of a multi-root workspace stays a folder; both carry the "!" decoration.
#[gpui::test]
fn a_workspace_root_that_fails_to_resolve_is_decorated_with_its_error(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let dir = std::env::temp_dir().join(format!("rscode-root-error-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("present")).unwrap();
    let file = dir.join("two.code-workspace");
    std::fs::write(&file, r#"{ "folders": [{ "path": "present" }, { "path": "missing" }] }"#).unwrap();
    let missing = dir.join("missing");
    let expected = (Some("!".to_owned()), Some("list.invalidItemForeground".to_owned()), Some(format!("Unable to resolve workspace folder (Unable to resolve nonexistent file '{}')", missing.display())));
    let decoration = |workbench: &Workbench, path: &Path, is_dir| workbench.file_decoration(path, is_dir).map(|decoration| (decoration.letter, decoration.color, decoration.tooltip));

    for workspace in [Workspace::folder(missing.clone()), Workspace::from_file(file.clone())] {
        let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let app_root = app_root.clone();
        let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, Some(workspace), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx));
        workbench.read_with(cx, |workbench, _| {
            let rows = workbench.folder.as_ref().unwrap().rows();
            let missing_row = rows.iter().find(|row| row.path == missing).expect("a row for the missing root");
            assert_eq!(decoration(workbench, &missing, missing_row.is_dir), Some(expected.clone()));
            assert_eq!(workbench.theme.color("list.invalidItemForeground"), Some(gpui::rgb(0xB89500)));
            if rows.len() == 1 {
                assert!(!missing_row.is_dir, "the single folder's placeholder is a file item");
            } else {
                assert!(missing_row.is_dir);
                assert_eq!(decoration(workbench, &dir.join("present"), true), None);
            }
        });
    }
    std::fs::remove_dir_all(dir).unwrap();
}
