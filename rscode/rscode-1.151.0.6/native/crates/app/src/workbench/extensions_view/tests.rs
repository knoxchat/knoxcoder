//! The views each search shows (extensionsViewlet.ts context keys and `when` clauses) and the gallery dates.

use super::*;

fn titles(value: &str, has_installed: bool) -> Vec<std::borrow::Cow<'static, str>> {
    visible_views(value, has_installed, true, false).into_iter().map(|view| view.title).collect()
}

#[test]
fn default_views_depend_on_installed_extensions() {
    assert_eq!(titles("", false), ["Installed", "Popular", "Recommended"]);
    assert_eq!(titles("", true), ["Installed", "Recommended"]);
    assert_eq!(titles("@sort:name", true), ["Installed", "Recommended"]);
    assert_eq!(titles("@sort:updateDate", true), ["Installed"]);
}

#[test]
fn searches_pick_their_views() {
    assert_eq!(titles("yaml", true), ["Marketplace"]);
    assert_eq!(titles("@popular", true), ["Marketplace"]);
    assert_eq!(titles("category:themes", true), ["Marketplace"]);
    assert_eq!(titles("@installed", true), ["Installed"]);
    assert_eq!(titles("@installed yaml", true), ["Installed"]);
    assert_eq!(titles("@enabled", true), ["Enabled"]);
    assert_eq!(titles("@disabled", true), ["Disabled"]);
    assert_eq!(titles("@outdated", true), ["Available Updates"]);
    assert_eq!(titles("@updates", true), ["Available Updates", "Recently Updated"]);
    assert_eq!(titles("@builtin", true), ["Features", "Themes", "Programming Languages"]);
    assert_eq!(titles("@builtin json", true), ["Builtin"]);
    assert_eq!(titles("@recommended", true), ["Workspace Recommendations", "Other Recommendations"]);
    assert_eq!(visible_views("@recommended", true, false, false).into_iter().map(|view| view.title).collect::<Vec<_>>(), ["Other Recommendations"]);
    assert_eq!(titles("@restartrequired", true), ["Restart Required"]);
    assert_eq!(titles("@contribute:themes", true), ["Installed"]);
}

#[test]
fn a_virtual_workspace_adds_its_unsupported_views() {
    let titles = |virtual_workspace: bool| visible_views("@workspaceUnsupported", true, true, virtual_workspace).into_iter().map(|view| view.title).collect::<Vec<_>>();
    assert_eq!(titles(false), ["Disabled in Restricted Mode", "Limited in Restricted Mode"]);
    assert_eq!(titles(true), ["Disabled in Restricted Mode", "Limited in Restricted Mode", "Disabled in Virtual Workspaces", "Limited in Virtual Workspaces"]);
    let view = visible_views("@workspaceUnsupported:virtualPartial", true, true, true).into_iter().find(|view| view.title == "Disabled in Virtual Workspaces").unwrap();
    assert!(view.lists_nothing(&view.view_query("@workspaceUnsupported:virtualPartial")));
}

#[test]
fn views_turn_the_search_into_their_query() {
    let view = |value: &str, title: &str| visible_views(value, false, true, false).into_iter().find(|view| view.title == title).unwrap().view_query(value);
    assert_eq!(view("", "Installed"), "@installed");
    assert_eq!(view("@sort:name", "Installed"), "@sort:name @installed");
    assert_eq!(view("", "Popular"), "");
    assert_eq!(view("", "Recommended"), "@recommended:all");
    assert_eq!(view("@updates", "Available Updates"), "@outdated");
    assert_eq!(view("@updates", "Recently Updated"), "@recentlyUpdated");
    assert_eq!(view("@builtin", "Themes"), "@builtin category:themes");
}

#[test]
fn reads_gallery_dates() {
    assert_eq!(iso_millis("1970-01-01T00:00:00.000Z"), Some(0.));
    assert_eq!(iso_millis("2024-03-01T12:30:15.5Z"), Some(1_709_296_215_500.));
    assert_eq!(iso_millis("not a date"), None);
}

/// extensionsViewlet.ts `ExtensionsViewPaneContainer`: the views are panes; an empty `OutdatedExtensionsView`
/// collapses to its header (`setExpanded(count > 0)`), and a header click stores the expansion in the container's state.
#[gpui::test]
fn the_views_are_panes_and_an_empty_outdated_view_collapses(cx: &mut gpui::TestAppContext) {
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (sender, messages) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(sender), cx);
        // An empty window starts without the side bar.
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench
    });
    cx.simulate_resize(gpui::size(gpui::px(1024.), gpui::px(768.)));
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.extensions.search", vec![serde_json::json!("@updates")], window, cx)));
    cx.run_until_parked();
    let activations: Vec<_> = messages.try_iter().filter(|message| message.method == "$activateByEvent").map(|message| message.args[0].clone()).collect();
    assert_eq!(activations, ["onCommand:workbench.extensions.search", "onLanguage:plaintext", "onLanguage"], "languageService.ts: the search box's model activates `onLanguage` extensions such as Emmet");
    let outdated = cx.debug_bounds("pane-header-workbench.views.extensions.searchOutdated").expect("Available Updates is a pane");
    let recent = cx.debug_bounds("pane-header-workbench.views.extensions.searchRecentlyUpdated").expect("Recently Updated is a pane");
    assert_eq!(recent.top() - outdated.top(), gpui::px(28.), "the empty Available Updates view is its header");
    cx.simulate_click(outdated.center(), gpui::Modifiers::none());
    cx.run_until_parked();
    let state = workbench.read_with(cx, |workbench, _| workbench.workspace_storage.lock().unwrap().get("workbench.view.extensions.state").map(str::to_owned));
    let state: serde_json::Value = serde_json::from_str(&state.expect("the click stores the views' state")).unwrap();
    assert_eq!(state["workbench.views.extensions.searchOutdated"]["collapsed"], serde_json::json!(false));
}

/// A gallery icon that arrives redraws the view its row drew in (the side bar's), not the Workbench and with it
/// every part.
#[gpui::test]
fn an_arriving_icon_redraws_the_rows_view_alone(cx: &mut gpui::TestAppContext) {
    use std::io::{Read, Write};
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_part_hidden(crate::workbench::layout::Part::SideBar, false, cx);
        workbench
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.run_until_parked();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/icon.png", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 1024]).unwrap();
        stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
    });
    let side_bar = workbench.read_with(cx, |workbench, _| workbench.part_view_entity(crate::workbench::part_view::CachedPart::Grid(crate::workbench::layout::Part::SideBar)).unwrap().clone());
    let (workbench_notified, side_bar_notified) = (std::rc::Rc::new(std::cell::Cell::new(0)), std::rc::Rc::new(std::cell::Cell::new(0)));
    let _observers = cx.update(|_, cx| {
        let (workbench_seen, side_bar_seen) = (workbench_notified.clone(), side_bar_notified.clone());
        (cx.observe(&workbench, move |_, _| workbench_seen.set(workbench_seen.get() + 1)), cx.observe(&side_bar, move |_, _| side_bar_seen.set(side_bar_seen.get() + 1)))
    });

    workbench.update(cx, |workbench, cx| workbench.request_extension_icon(&url, side_bar.entity_id(), cx));
    cx.run_until_parked();
    server.join().unwrap();
    assert!(workbench.read_with(cx, |workbench, _| workbench.extensions_viewlet.icons.contains_key(&url)));
    assert_eq!(side_bar_notified.get(), 1, "the row's view draws the icon");
    assert_eq!(workbench_notified.get(), 0, "the workbench stays unnotified");
}

/// extensionsWorkbenchService.ts `toggleApplyExtensionToAllProfiles`: the pack members change scope with the pack,
/// a language pack among them stays as it is.
#[gpui::test]
fn apply_to_all_profiles_toggles_the_pack_and_its_members(cx: &mut gpui::TestAppContext) {
    let root = std::env::temp_dir().join(format!("apply-to-all-profiles-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let user = UserExtensions::new(root.join("extensions"), "1.147.0");
    let manifests = [
        ("pack", serde_json::json!({ "extensionPack": ["port.member", "port.de"] })),
        ("member", serde_json::json!({})),
        ("de", serde_json::json!({ "contributes": { "localizations": [{ "languageId": "de" }] } })),
    ];
    for (name, extra) in manifests {
        let folder = root.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let mut manifest = serde_json::json!({ "name": name, "publisher": "port", "version": "1.0.0", "engines": { "vscode": "^1.80.0" } });
        manifest.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        std::fs::write(folder.join("package.json"), manifest.to_string()).unwrap();
        user.install_folder(&folder).unwrap();
    }
    let app_root = std::path::Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, crate::languages::Languages::new(&[]), crate::default_settings(), crate::host_sync::HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.extensions_viewlet.user = Some(user.clone_for_profile());
        workbench.rescan_installed_extensions();
        workbench
    });
    let scoped = |workbench: &Workbench| {
        let mut scoped: Vec<_> = workbench.extensions_viewlet.installed.iter().filter(|extension| extension.description["isApplicationScoped"] == true).map(|extension| extension.id.to_lowercase()).collect();
        scoped.sort();
        scoped
    };
    assert_eq!(workbench.read_with(cx, |workbench, _| scoped(workbench)), ["port.de"]);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.extensions.action.toggleApplyToAllProfiles", vec![serde_json::json!("port.pack")], window, cx)));
    assert_eq!(workbench.read_with(cx, |workbench, _| scoped(workbench)), ["port.de", "port.member", "port.pack"]);
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.extensions.action.toggleApplyToAllProfiles", vec![serde_json::json!("port.pack")], window, cx)));
    assert_eq!(workbench.read_with(cx, |workbench, _| scoped(workbench)), ["port.de"]);
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn merged_store_pages_follow_the_sort_and_install_count_for_an_empty_query() {
    let order = |value: &str| merge_order(&gallery_options(&Query::parse(value)));
    for value in ["", "@popular", "@sort:installs", "@sort:installs toml"] {
        assert_eq!(order(value), Some(exthost::stores::SortBy::InstallCount), "{value}");
    }
    assert_eq!(order("toml"), None);
    assert_eq!(order("@sort:name toml"), Some(exthost::stores::SortBy::Title));
    assert_eq!(order("@recentlyPublished"), Some(exthost::stores::SortBy::PublishedDate));
}

/// A store's total counts rows it then drops, so the pager stops once the pages asked cover the total.
#[test]
fn a_store_has_more_until_its_pages_cover_its_total() {
    let paging = |pages_loaded: usize, total: usize| StorePaging { store: "open-vsx".into(), snapshot: None, pages_loaded, total, error: None };
    assert!(paging(1, PAGE_SIZE + 1).has_more());
    assert!(!paging(2, 2 * PAGE_SIZE).has_more(), "the second page was the last, however many rows it kept");
    assert!(!StorePaging { error: Some("offline".into()), ..paging(1, 3 * PAGE_SIZE) }.has_more());
}

/// `CopyExtensionAction`: the link line names the extension's own store, and is left out when its store has no page.
#[test]
fn copied_extension_info_names_its_store_and_skips_a_missing_link() {
    let mut mirror = exthost::stores::test_support::vscode_store("mirror", "https://mirror.example/gallery");
    mirror.name = "Company Mirror".into();
    let stores = exthost::stores::Stores::new(vec![exthost::stores::test_support::vscode_store("open-vsx", "https://open-vsx.org/vscode/gallery"), mirror], "1.148.0");
    let gallery = GalleryExtension { id: "pub.ext".into(), name: "ext".into(), version: "1.0.0".into(), publisher_display_name: "Pub".into(), detail_link: "https://mirror.example/item?itemName=pub.ext".into(), store: "mirror".into(), ..Default::default() };
    let extension = Extension { local: None, gallery: Some(gallery.clone()), state: ExtensionState::Uninstalled, enablement: EnablementState::EnabledGlobally, running: false, restart_required: false };
    let last_line = |extension: &Extension| copy_text(&stores, extension).lines().last().unwrap_or_default().to_owned();
    assert_eq!(last_line(&extension), "Company Mirror Link: https://mirror.example/item?itemName=pub.ext");
    let linkless = Extension { gallery: Some(GalleryExtension { detail_link: String::new(), ..gallery }), ..extension };
    assert_eq!(last_line(&linkless), "Publisher: Pub");
    assert_eq!(gallery_link(&linkless), None, "Copy Link copies nothing for it");
}

/// extensionEnablementService.ts `_isDisabledInEnv`: `--disable-extensions` keeps every user extension out of the
/// window and leaves the built-in ones, and `--disable-extension <id>` names one whatever its origin. Neither is
/// written to storage, so the extensions the host starts with are the only place the flags can take effect.
#[test]
fn the_command_line_flags_disable_extensions_at_startup() {
    let dir = std::env::temp_dir().join(format!("rscode-disable-in-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let scan = |name: &str, is_builtin: bool| {
        let folder = dir.join(name);
        std::fs::create_dir_all(&folder).unwrap();
        let manifest = serde_json::json!({ "name": name, "publisher": "test", "version": "1.0.0", "engines": { "vscode": "*" } });
        std::fs::write(folder.join("package.json"), manifest.to_string()).unwrap();
        exthost::scan::scan_extension(&folder, is_builtin).unwrap()
    };
    let extensions = [scan("one", false), scan("two", false), scan("builtin", true)];
    let disabled = |disabled_in_env: &[String], disable_all: bool| disabled_at_startup(&extensions, &mut storage::Storage::in_memory(), None, disabled_in_env, disable_all, &[], None, None);
    assert!(disabled(&[], false).is_empty(), "no flag leaves every extension enabled");
    assert_eq!(disabled(&[], true), ["test.one", "test.two"], "--disable-extensions keeps the built-in extensions");
    assert_eq!(disabled(&["test.TWO".to_owned()], false), ["test.two"], "--disable-extension matches the id ignoring case");
    assert_eq!(disabled(&["test.builtin".to_owned()], false), ["test.builtin"], "--disable-extension names a built-in extension too");
    let _ = std::fs::remove_dir_all(&dir);
}
