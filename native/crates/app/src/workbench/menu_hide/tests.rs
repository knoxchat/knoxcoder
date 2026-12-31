use std::path::Path;
use std::sync::{Arc, Mutex};

use gpui::TestAppContext;
use serde_json::{Map, Value, json};
use storage::Storage;

use super::{HIDDEN_COMMANDS_KEY, Workbench, update_hidden};
use crate::menus::{Entry, MenuId, MenuItem};

fn window(storage: Storage, cx: &mut TestAppContext) -> gpui::WindowHandle<Workbench> {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    cx.add_window(move |_, cx| {
        let host = crate::host_sync::HostSync::new(std::sync::mpsc::channel().0);
        let mut workbench = Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), crate::default_settings(), host, cx);
        let storage = Arc::new(Mutex::new(storage));
        workbench.restore_profile_state(storage.clone(), storage);
        workbench
    })
}

fn is_hidden(workbench: &Workbench, id: &str) -> bool {
    let entry = Entry::Command { id: id.into(), precondition: None, toggled: None, alt: None };
    workbench.is_menu_item_hidden(&MenuItem { menu: MenuId::ScmTitle, entry, title: id.into(), group: "navigation".into(), order: 0., when: None })
}

/// Drawing a toolbar does not wait for the profile storage, whose lock the extension host holds while it writes the
/// file (docs/performance.md, "Rules for hot paths").
#[gpui::test]
fn a_toolbar_does_not_wait_for_the_profile_storage(cx: &mut TestAppContext) {
    let mut storage = Storage::in_memory();
    storage.set(HIDDEN_COMMANDS_KEY, json!({ "SCMTitle": ["a"] }).to_string());
    let window = window(storage, cx);
    let storage = window.update(cx, |workbench, _, _| workbench.profile_storage.clone()).unwrap();
    let (locked, is_locked) = std::sync::mpsc::channel();
    let (read, is_read) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let _storage = storage.lock().unwrap();
        locked.send(()).unwrap();
        is_read.recv_timeout(std::time::Duration::from_secs(5)).is_ok()
    });
    is_locked.recv().unwrap();
    let hidden = window.update(cx, |workbench, _, _| is_hidden(workbench, "a")).unwrap();
    let _ = read.send(());
    assert!(writer.join().unwrap(), "the read waited for the writer");
    assert!(hidden);
}

/// A window reads the hidden items when it takes the profile's storage, and follows the ones another window of the
/// profile hides and resets (storage.ts `onDidChangeValue`).
#[gpui::test]
fn a_window_follows_the_items_another_window_hides(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("rscode-hidden-other-window-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("state.vscdb");
    Storage::open(&file).set(HIDDEN_COMMANDS_KEY, json!({ "SCMTitle": ["a"] }).to_string());
    let (first, second) = (window(Storage::open(&file), cx), window(Storage::open(&file), cx));
    cx.run_until_parked();
    let hidden = |cx: &mut TestAppContext| second.update(cx, |workbench, _, _| ["a", "b"].map(|id| is_hidden(workbench, id))).unwrap();
    assert_eq!(hidden(cx), [true, false], "the stored items");
    first.update(cx, |workbench, _, cx| workbench.set_menu_item_hidden(MenuId::ScmTitle, "b", true, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(hidden(cx), [true, true]);
    first.update(cx, |workbench, _, cx| workbench.reset_hidden_menu_items(MenuId::ScmTitle, cx)).unwrap();
    cx.run_until_parked();
    assert_eq!(hidden(cx), [false, false]);
    // The windows still hold state.vscdb open, which Windows refuses to delete.
    let _ = std::fs::remove_dir_all(dir);
}

/// menuService.ts `updateHidden`: a menu lists the ids whose state is not their default, and leaves the data with its
/// last one; an item hidden by default is listed while it shows.
#[test]
fn the_hidden_commands_list_what_differs_from_the_default() {
    let mut data = Map::new();
    let mut update = |id: &str, hidden: bool, by_default: bool| {
        update_hidden(&mut data, "SCMTitle", id, hidden, by_default);
        Value::Object(data.clone())
    };
    assert_eq!(update("a", true, false), json!({ "SCMTitle": ["a"] }));
    assert_eq!(update("a", true, false), json!({ "SCMTitle": ["a"] }), "once");
    assert_eq!(update("b", false, true), json!({ "SCMTitle": ["a", "b"] }));
    assert_eq!(update("a", false, false), json!({ "SCMTitle": ["b"] }));
    assert_eq!(update("b", true, true), json!({}));
}
