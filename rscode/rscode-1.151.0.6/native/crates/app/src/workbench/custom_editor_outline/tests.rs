use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::host_sync::{HostMessage, HostSync};
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::uri::Uri;
use crate::workbench::outline_pane::Status;

const VIEW_TYPE: &str = "test.pdf";

fn scratch() -> PathBuf {
    static MADE: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("rscode-custom-outline-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(dir.join("folder")).unwrap();
    for name in ["a.pdf", "b.pdf", "c.pdf", "d.pdf"] {
        std::fs::write(dir.join("folder").join(name), "%PDF").unwrap();
    }
    dir
}

/// A window on `<dir>/folder` with the readonly `test.pdf` provider registered with `supportsOutline`.
fn open<'a>(cx: &'a mut TestAppContext, dir: &Path) -> (gpui::Entity<Workbench>, Receiver<HostMessage>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let workspace = config::workspace::Workspace::folder(dir.join("folder"));
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("user/User"), Some(workspace.clone()))));
    let (sender, receiver) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(sender), cx));
    cx.update(|window, _| window.activate_window());
    let extension = json!({ "id": "port.test", "location": { "scheme": "file", "path": "/ext" } });
    let args = [extension, json!(VIEW_TYPE), json!({}), json!({ "supportsOutline": true }), json!(false), json!(false)];
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_custom_editors_request("$registerCustomEditorProvider", &args, window, cx)));
    cx.run_until_parked();
    (workbench, receiver, cx)
}

/// The next message to `method`, the ones before it dropped.
fn next(receiver: &Receiver<HostMessage>, method: &str) -> HostMessage {
    loop {
        let message = receiver.try_recv().unwrap_or_else(|_| panic!("no {method}"));
        if message.method == method {
            return message;
        }
    }
}

fn answer(message: HostMessage, value: Value, cx: &mut VisualTestContext) {
    let _ = message.reply.expect("a call").send(Ok(value));
    cx.run_until_parked();
}

/// Opens `name` in the `test.pdf` editor: the host creates the document and resolves the webview, then is asked for
/// the outline, whose request is returned.
fn open_pdf(workbench: &gpui::Entity<Workbench>, receiver: &Receiver<HostMessage>, dir: &Path, name: &str, cx: &mut VisualTestContext) -> HostMessage {
    let resource = Uri::file(&dir.join("folder").join(name).to_string_lossy()).to_json();
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.open_with_resolver(&resource, Some(VIEW_TYPE), json!({ "pinned": true }), window, cx)));
    cx.run_until_parked();
    answer(next(receiver, "$createCustomDocument"), json!({ "editable": false }), cx);
    answer(next(receiver, "$resolveCustomEditor"), Value::Null, cx);
    let outline = next(receiver, "$resolveCustomEditorOutline");
    assert_eq!(outline.args[1..], [json!(VIEW_TYPE), resource]);
    assert!(outline.cancellable, "the host's resolveCustomEditorOutline reads its token");
    outline
}

fn host_event(workbench: &gpui::Entity<Workbench>, method: &str, args: Vec<Value>, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.handle_custom_editors_request(method, &args, window, cx)));
    cx.run_until_parked();
}

fn run(workbench: &gpui::Entity<Workbench>, command: &str, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
    cx.run_until_parked();
}

/// The names of the outline of each of `names`' panels, `none` without one.
fn outlines(workbench: &gpui::Entity<Workbench>, names: &[&str], cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| {
        names
            .iter()
            .map(|name| {
                let panel = workbench.webview_panels.panels.iter().find(|panel| panel.title == *name);
                match panel.and_then(|panel| panel.custom.as_ref()).and_then(|custom| custom.outline.as_ref()) {
                    Some(outline) => format!("{:?}", outline.symbols.iter().map(|symbol| symbol.name.as_str()).collect::<Vec<_>>()),
                    None => "none".into(),
                }
            })
            .collect()
    })
}

fn sections() -> Value {
    json!([
        { "id": 0, "name": "Introduction", "detail": "Page 1", "kind": 14 },
        { "id": 1, "name": "Methods", "kind": 1, "children": [{ "id": 2, "name": "Background", "kind": 14 }] },
        { "id": 3, "name": "Results", "detail": "Page 4", "kind": 14 },
    ])
}

/// customEditorOutline.test.ts: the symbols of the extension, flattened in document order, the active one by id,
/// an update of the active one alone, and the picks of Go to Symbol with their icons and details.
#[test]
fn shows_the_symbols_of_the_extension_and_reveals_only_those_of_the_latest_version() {
    let mut outline = CustomOutline::default();
    let symbols = sections().as_array().unwrap().iter().filter_map(OutlineSymbol::from_dto).collect();
    assert!(outline.update(1, Some(symbols), 2), "new symbols");
    assert_eq!(outline.all.iter().map(|symbol| (symbol.id, symbol.name.as_str())).collect::<Vec<_>>(), [(0, "Introduction"), (1, "Methods"), (2, "Background"), (3, "Results")]);
    let model = outline.model();
    let path = |model: &OutlineModel, position| model.item_enclosing_position(position, None).map(|item| model.path_to(&item.id).unwrap().iter().map(|element| element.symbol.name.clone()).collect::<Vec<_>>());
    assert_eq!(path(&model, outline.active_position().unwrap()), Some(vec!["Methods".to_string(), "Background".to_string()]), "getPath: the active symbol below its ancestors");
    assert!(!outline.update(1, None, 0), "only the active symbol changed");
    assert_eq!(path(&model, outline.active_position().unwrap()), Some(vec!["Introduction".to_string()]));
    assert!(!outline.update(1, None, -1));
    assert_eq!(outline.active_position(), None, "no symbol at the position of the editor");

    let rows = |value: &str| {
        let (entries, accepts, _) = outline_picks("1", &outline, value);
        let ids: Vec<_> = accepts.iter().map(|accept| match accept {
            Accept::OutlineSymbol(target) => target.id,
            _ => -1,
        }).collect();
        let labels: Vec<_> = entries.iter().map(|entry| match entry {
            Entry::Item(item) => format!("{}|{}|{:?}", item.label, item.description.clone().unwrap_or_default(), item.label_highlights),
            _ => "--".into(),
        }).collect();
        (labels, ids)
    };
    assert_eq!(rows("@"), (vec!["$(symbol-string) Introduction|Page 1|[]".to_string(), "$(symbol-module) Methods||[]".into(), "$(symbol-string) Background||[]".into(), "$(symbol-string) Results|Page 4|[]".into()], vec![0, 1, 2, 3]));
    assert_eq!(rows("@res"), (vec!["$(symbol-string) Results|Page 4|[17..20]".to_string()], vec![3]), "the label without its icon is filtered, the matches past it");
    assert_eq!(rows("@zzz"), (vec!["No matching entries||[]".to_string()], vec![-1]));
    {
        // gotoSymbolQuickAccess.ts `empty`, scoped so the later rows stay English.
        let _pack = crate::nls::test_pack::set(json!({ "vs/workbench/contrib/codeEditor/browser/quickaccess/gotoSymbolQuickAccess": { "empty": "Keine passenden Einträge" } }));
        assert_eq!(rows("@zzz"), (vec!["Keine passenden Einträge||[]".to_string()], vec![-1]));
    }
    // fuzzyScore matches nothing for an empty query: only the bare `@` lists every symbol.
    assert_eq!(rows("@ ").1, [-1]);

    let reloaded = vec![OutlineSymbol { id: 0, name: "Abstract".into(), detail: None, kind: 14, children: Vec::new() }];
    assert!(outline.update(2, Some(reloaded), -1));
    let (_, accepts, _) = outline_picks("1", &outline, "@");
    let expected = OutlineSymbolTarget { handle: "1".into(), version: 2, id: 0 };
    assert!(matches!(accepts.as_slice(), [Accept::OutlineSymbol(target)] if *target == expected), "the picks carry the version they were made for");
}

/// mainThreadCustomEditors.test.ts "the outline of a custom editor shows while the extension resolves it, takes the
/// updates of its panel, and goes when it fails, closes or loses its provider".
#[gpui::test]
fn the_outline_shows_while_resolving_and_goes_when_it_fails_closes_or_loses_its_provider(cx: &mut TestAppContext) {
    let dir = scratch();
    let (workbench, receiver, cx) = open(cx, &dir);
    let names = ["a.pdf", "b.pdf", "c.pdf", "d.pdf"];
    let pending: Vec<HostMessage> = names.iter().map(|name| open_pdf(&workbench, &receiver, &dir, name, cx)).collect();
    let handles: Vec<Value> = pending.iter().map(|message| message.args[0].clone()).collect();
    // Like the extension host, send the symbols of a panel before its outline resolves.
    host_event(&workbench, "$onDidChangeCustomEditorOutline", vec![handles[0].clone(), json!(1), json!([{ "id": 0, "name": "Introduction", "kind": 14 }]), json!(0)], cx);
    host_event(&workbench, "$onDidChangeCustomEditorOutline", vec![handles[3].clone(), json!(1), json!([{ "id": 0, "name": "Appendix", "kind": 14 }]), json!(0)], cx);
    assert_eq!(outlines(&workbench, &names, cx), [r#"["Introduction"]"#, "[]", "[]", r#"["Appendix"]"#]);

    // The first resolves, the second fails, and the third closes while it resolves, which a late success doesn't undo.
    let mut pending = pending.into_iter();
    let (first, second, third, fourth) = (pending.next().unwrap(), pending.next().unwrap(), pending.next().unwrap(), pending.next().unwrap());
    answer(first, json!(true), cx);
    answer(second, json!(false), cx);
    let third_title = workbench.update(cx, |workbench, cx| {
        let index = workbench.editors.editors.iter().position(|editor| workbench.custom_panel_of(editor).is_some_and(|panel| panel.title == "c.pdf")).unwrap();
        workbench.editors.activate(index);
        workbench.editors_changed(cx);
        workbench.custom_panel_of(workbench.editors.active().unwrap()).unwrap().title.clone()
    });
    assert_eq!(third_title, "c.pdf");
    run(&workbench, "workbench.action.closeActiveEditor", cx);
    let third_reply = third.reply.unwrap();
    assert!(third_reply.is_canceled(), "closing the editor cancels its outline request");
    let _ = third_reply.send(Ok(json!(true)));
    cx.run_until_parked();
    assert_eq!(outlines(&workbench, &names, cx), [r#"["Introduction"]"#, "none", "none", r#"["Appendix"]"#]);

    // The provider goes while the fourth resolves, and a late success doesn't bring the outlines back.
    host_event(&workbench, "$unregisterEditorProvider", vec![json!(VIEW_TYPE)], cx);
    let fourth_reply = fourth.reply.unwrap();
    assert!(fourth_reply.is_canceled(), "the provider's disposables cancel the request");
    let _ = fourth_reply.send(Ok(json!(true)));
    cx.run_until_parked();
    assert_eq!(outlines(&workbench, &names, cx), ["none", "none", "none", "none"]);
    let _ = std::fs::remove_dir_all(dir);
}

/// The Outline view, the breadcrumbs and Go to Symbol in Editor show a custom editor's symbols with the active one at
/// the top of its view; a click reveals in place keeping the focus, a double click pins the preview editor, a pick
/// focuses it, and a symbol of an earlier version is not revealed. gotoSymbolQuickAccess.test.ts: a picker opened
/// before the editor has symbols shows them once it has some, with its filter.
#[gpui::test]
fn the_outline_breadcrumbs_and_go_to_symbol_show_a_custom_editor_s_symbols(cx: &mut TestAppContext) {
    let dir = scratch();
    let (workbench, receiver, cx) = open(cx, &dir);
    // Follow Cursor, off by default (OutlineViewState), selects the active symbol.
    workbench.update(cx, |workbench, _| workbench.outline_pane.view_state.follow_cursor = true);
    let resource = Uri::file(&dir.join("folder/a.pdf").to_string_lossy()).to_json();
    // A preview editor, which a double click pins.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.open_with_resolver(&resource, Some(VIEW_TYPE), json!({}), window, cx)));
    cx.run_until_parked();
    answer(next(&receiver, "$createCustomDocument"), json!({ "editable": false }), cx);
    answer(next(&receiver, "$resolveCustomEditor"), Value::Null, cx);
    let request = next(&receiver, "$resolveCustomEditorOutline");
    let handle = request.args[0].clone();

    // Go to Symbol opened while the outline is empty fills in with the filter once the symbols arrive.
    run(&workbench, "workbench.action.gotoSymbol", cx);
    cx.simulate_input("M");
    let labels = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let input = workbench.quick_inputs.current().unwrap();
            input.order.iter().map(|row| input.rows[*row].item.label.clone()).collect::<Vec<_>>()
        })
    };
    assert_eq!(labels(cx), ["No matching entries"]);
    let rows = |cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, cx| {
            workbench.refresh_outline_pane(cx);
            let Status::Ready { model_id, outline, .. } = &workbench.outline_pane.status else { return Vec::new() };
            workbench.outline_rows(*model_id, outline).iter().map(|row| format!("{}{} {}", "  ".repeat(row.depth), row.element.unwrap().symbol.name, row.element.unwrap().symbol.detail)).collect::<Vec<_>>()
        })
    };
    let message = workbench.read_with(cx, |workbench, _| workbench.outline_message());
    assert_eq!(message.as_deref(), Some("No symbols found in document 'a.pdf'"), "the outline shows while the extension resolves it");
    host_event(&workbench, "$onDidChangeCustomEditorOutline", vec![handle.clone(), json!(1), sections(), json!(2)], cx);
    answer(request, json!(true), cx);
    assert_eq!(labels(cx), ["$(symbol-module) Methods"]);
    run(&workbench, "workbench.action.closeQuickOpen", cx);

    assert_eq!(rows(cx), ["Introduction Page 1", "Methods ", "  Background ", "Results Page 4"]);
    let breadcrumbs = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.breadcrumb_symbols(workbench.editors.active().unwrap()));
    assert_eq!(breadcrumbs(cx), [(Some(1), "Methods".to_string()), (Some(14), "Background".to_string())]);
    workbench.update(cx, |workbench, _| assert_eq!(workbench.outline_pane.selected.len(), 1, "the active symbol is selected in the Outline view"));
    host_event(&workbench, "$onDidChangeCustomEditorOutline", vec![handle.clone(), json!(1), Value::Null, json!(3)], cx);
    assert_eq!(breadcrumbs(cx), [(Some(14), "Results".to_string())], "the active symbol alone changed");
    host_event(&workbench, "$onDidChangeCustomEditorOutline", vec![handle.clone(), json!(1), Value::Null, json!(-1)], cx);
    assert_eq!(breadcrumbs(cx), [(None, "\u{2026}".to_string())], "no active symbol in a non-empty outline");
    workbench.update(cx, |workbench, _| workbench.update_user_setting("breadcrumbs.showStrings", json!(false)));
    host_event(&workbench, "$onDidChangeCustomEditorOutline", vec![handle.clone(), json!(1), Value::Null, json!(2)], cx);
    assert_eq!(breadcrumbs(cx), [(Some(1), "Methods".to_string())], "the breadcrumbs hide the kinds their settings hide");

    let pinned = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| !workbench.editors.active().unwrap().preview);
    let reveals = || receiver.try_iter().filter(|message| message.method == "$revealCustomEditorOutlineSymbol").map(|message| message.args).collect::<Vec<_>>();
    reveals();
    assert!(!pinned(cx));
    workbench.update_in(cx, |workbench, window, cx| workbench.reveal_outline_symbol("root/provider_0/Results", false, window, cx));
    assert_eq!(reveals(), [vec![handle.clone(), json!(1), json!(3), json!(true)]], "a click reveals keeping the focus");
    assert!(!pinned(cx));
    workbench.update_in(cx, |workbench, window, cx| workbench.reveal_outline_symbol("root/provider_0/Results", true, window, cx));
    assert_eq!(reveals(), [vec![handle.clone(), json!(1), json!(3), json!(false)]]);
    assert!(pinned(cx), "a double click pins the editor");

    run(&workbench, "workbench.action.gotoSymbol", cx);
    cx.simulate_input("Res");
    run(&workbench, "workbench.action.acceptSelectedQuickOpenItem", cx);
    assert_eq!(reveals(), [vec![handle.clone(), json!(1), json!(3), json!(false)]], "a pick reveals and focuses");

    // A picker left open over a reload reveals nothing of the earlier version.
    run(&workbench, "workbench.action.gotoSymbol", cx);
    host_event(&workbench, "$onDidChangeCustomEditorOutline", vec![handle.clone(), json!(2), json!([{ "id": 0, "name": "Abstract", "kind": 14 }]), json!(0)], cx);
    run(&workbench, "workbench.action.acceptSelectedQuickOpenItem", cx);
    assert!(reveals().is_empty(), "the symbols of an earlier version");
    assert_eq!(rows(cx), ["Abstract "]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn custom_symbol_names_keep_literal_icon_text_and_their_spoken_detail() {
    let mut outline = CustomOutline::default();
    let name = r"Results $(gear) \$(check) $(loading~spin)";
    outline.update(1, Some(vec![OutlineSymbol { id: 0, name: name.into(), detail: Some("Page 2".into()), kind: 14, children: Vec::new() }]), 0);
    let (entries, _, _) = outline_picks("1", &outline, "@res");
    let Entry::Item(item) = &entries[0] else { panic!("expected a symbol") };
    assert_eq!(item.label, r"$(symbol-string) Results \$(gear) \$(check) \$(loading~spin)");
    assert_eq!(item.aria_label.as_deref(), Some(format!("{name}, Page 2").as_str()));
    assert_eq!(aria_label("Chapter", ""), "Chapter");
}
