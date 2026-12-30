use std::path::Path;
use std::sync::{Arc, Mutex};

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::TestAppContext;

use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;
use crate::workbench::layout::Part;
use crate::workbench::search_view::SideBarView;
use crate::workbench::terminal_view::TERMINAL_VIEW_ID;
use crate::workbench::view_containers::ContainerIcon;
use crate::workbench::view_panes::{OUTLINE_VIEW, PaneContainer, TIMELINE_VIEW};

#[gpui::test]
fn focus_view_commands_open_the_explorer_pane_and_focus_it(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-focus-view-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = config::workspace::Workspace::folder(dir.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    cx.update(|window, cx| {
        window.activate_window();
        drop(window.draw(cx));
    });
    cx.run_until_parked();

    for view in [TIMELINE_VIEW, OUTLINE_VIEW] {
        workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command(&format!("{view}.focus"), vec![], window, cx));
        cx.run_until_parked();
        workbench.update_in(cx, |workbench, window, _| {
            assert!(workbench.view_pane_expanded(PaneContainer::Explorer, view), "{view} expanded");
            if view == TIMELINE_VIEW {
                assert!(workbench.timeline.focus.is_focused(window), "{view} focused");
            } else {
                assert!(workbench.timeline.focus.is_focused(window), "no editor: the outline shows a message and its hidden tree takes no focus");
            }
        });
    }

    let reference: serde_json::Value = serde_json::from_str(include_str!("../../command_palette/reference-commands.json")).unwrap();
    let built_in = ["workbench.explorer.fileView.focus", "workbench.view.search.focus", "workbench.scm.focus", "workbench.view.testing.focus", "workbench.views.extensions.installed.focus", "workbench.action.problems.focus"];
    workbench.read_with(cx, |workbench, _| {
        for id in built_in {
            assert!(reference["commandPalette"].as_array().unwrap().iter().any(|item| item["id"] == id), "{id} is a reference command");
            assert!(workbench.commands.get(id).is_some(), "{id} registered");
        }
    });
}

/// paneCompositeBar.ts shows every side bar container in the activity bar wherever it sits: with
/// `workbench.activityBar.location` `top`, an extension's `viewsContainers.activitybar` entry appears in the side bar's
/// header from startup and after an install, titled from package.nls.json, and its tab opens the container.
#[gpui::test]
fn the_top_activity_bar_shows_contributed_containers(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/activity-bar-containers");
    let containers = scan_extension(&fixtures.join("vscode-containers"), false).unwrap();
    let todo_tree = scan_extension(&fixtures.join("todo-tree"), false).unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-top-activity-bar-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = config::workspace::Workspace::folder(dir.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.update_setting("workbench.activityBar.location", serde_json::json!("top"));
        workbench.set_tree_views(std::slice::from_ref(&containers), cx);
        workbench
    });
    let containers_id = "workbench.view.extension.containersView";
    let todo_tree_id = "workbench.view.extension.todo-tree-container";
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("workbench.view.explorer").is_some(), "the top activity bar shows the built-in containers");
    assert!(cx.debug_bounds(containers_id).is_some(), "a container of an extension scanned at startup shows");
    assert!(cx.debug_bounds(todo_tree_id).is_none());

    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(vec![containers, todo_tree], cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds(todo_tree_id).is_some(), "a container of an extension installed at runtime shows");
    workbench.read_with(cx, |workbench, _| {
        let titles: Vec<_> = workbench.activity_bar_containers().into_iter().filter(|(id, _)| id.starts_with("workbench.view.extension.")).collect();
        assert_eq!(titles, [(containers_id, "Containers"), (todo_tree_id, "TODOs")]);
    });

    // paneCompositeBar.ts draws an extension's icon file as a 16px mask centered in its action label, as a codicon.
    let codicon = cx.debug_bounds("codicon-explorer-view-icon").unwrap();
    let explorer = cx.debug_bounds("workbench.view.explorer").unwrap();
    let icon = cx.debug_bounds("uri-icon-workbench.view.extension.containersView").unwrap();
    let tab = cx.debug_bounds(containers_id).unwrap();
    assert_eq!((icon.origin - tab.origin, icon.size), (codicon.origin - explorer.origin, codicon.size));

    let tab = tab.center();
    cx.simulate_click(tab, gpui::Modifiers::none());
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.side_bar_view, crate::workbench::search_view::SideBarView::Contributed(containers_id)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// viewsExtensionPoint.ts registers an activity bar container's views in a `ViewPaneContainer`: each is a pane with a
/// header, `"visibility": "collapsed"` starts it collapsed, its collapsed state goes to workspace storage, and a view
/// moved into the container joins the panes.
#[gpui::test]
fn a_contributed_container_draws_its_views_as_panes(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/activity-bar-containers");
    let containers = scan_extension(&fixtures.join("vscode-containers"), false).unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-contributed-panes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let workspace = config::workspace::Workspace::folder(dir.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_tree_views(std::slice::from_ref(&containers), cx);
        workbench
    });
    let containers_id = "workbench.view.extension.containersView";
    let container = PaneContainer::Contributed(containers_id);
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command(containers_id, vec![], window, cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.run_until_parked();
    let networks = "vscode-containers.views.networks";
    workbench.read_with(cx, |workbench, _| {
        let ids = workbench.panes(container).view.as_ref().expect("laid out").ids().to_vec();
        assert_eq!(ids, ["vscode-containers.views.containers", "vscode-containers.views.images", "vscode-containers.views.registries", networks, "vscode-containers.views.volumes", "vscode-containers.views.dockerContexts", "vscode-containers.views.help"]);
        assert!(workbench.view_pane_expanded(container, "vscode-containers.views.images"));
        assert!(!workbench.view_pane_expanded(container, networks), "\"visibility\": \"collapsed\"");
    });

    let header = cx.debug_bounds("pane-header-vscode-containers.views.networks").expect("each view has a pane header").center();
    cx.simulate_click(header, gpui::Modifiers::none());
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.view_pane_expanded(container, networks), "a header click expands the pane");
        let stored: serde_json::Value = serde_json::from_str(&workbench.workspace_storage.lock().unwrap().get("workbench.view.extension.containersView.state").expect("stored")).unwrap();
        assert_eq!(stored[networks]["collapsed"], false);
    });

    workbench.update(cx, |workbench, cx| workbench.move_view_to_container(OUTLINE_VIEW, containers_id, cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.read_with(cx, |workbench, _| assert!(workbench.panes(container).view.as_ref().unwrap().ids().contains(&OUTLINE_VIEW), "a moved view joins the container's panes"));
    assert!(cx.debug_bounds("pane-header-outline").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// viewContainerModel.ts: a view's descriptor `collapsed` holds in any container, so a `"visibility": "collapsed"` view
/// of a container moved to the panel starts as a collapsed pane there too.
#[gpui::test]
fn a_collapsed_view_stays_collapsed_in_the_panel(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/activity-bar-containers");
    let containers = scan_extension(&fixtures.join("vscode-containers"), false).unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_tree_views(std::slice::from_ref(&containers), cx);
        workbench
    });
    let containers_id = "workbench.view.extension.containersView";
    workbench.update_in(cx, |workbench, window, cx| {
        _ = workbench.execute_command(&format!("moveViewContainerTo{}", crate::workbench::view_locations::location_code(crate::workbench::layout::Part::Panel)), vec![serde_json::json!(containers_id)], window, cx);
        workbench.open_panel_view(containers_id, cx);
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    let container = crate::workbench::view_locations::pane_container(containers_id);
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.view_pane_expanded(container, "vscode-containers.views.images"));
        assert!(!workbench.view_pane_expanded(container, "vscode-containers.views.networks"), "\"visibility\": \"collapsed\"");
    });
    // paneviewlet.css `.pane.horizontal:not(.expanded) > .pane-header > .icon`: only the collapsed strip draws the icon.
    assert!(cx.debug_bounds("pane-icon-vscode-containers.views.networks").is_some());
    assert!(cx.debug_bounds("pane-icon-vscode-containers.views.images").is_none());
}

/// viewDescriptorService.ts `moveViewsWithoutSaving`: a view moved into a side bar container comes in expanded
/// (`ViewVisibilityState.Expand`); a workspace without a stored state for it there, `views.customizations` being per
/// profile, starts it with its descriptor's `collapsed` (viewContainerModel.ts `add`).
#[gpui::test]
fn a_moved_collapsed_view_keeps_its_descriptor_collapsed_in_another_workspace(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/activity-bar-containers");
    let containers = scan_extension(&fixtures.join("vscode-containers"), false).unwrap();
    let networks = "vscode-containers.views.networks";
    let explorer = PaneContainer::Explorer;
    let build = |profile_storage: Option<Arc<Mutex<storage::Storage>>>, cx: &mut gpui::Context<Workbench>| {
        let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        if let Some(profile_storage) = profile_storage {
            workbench.profile_storage = profile_storage;
        }
        workbench.set_tree_views(std::slice::from_ref(&containers), cx);
        workbench
    };

    let (workbench, window) = cx.add_window_view(|_, cx| build(None, cx));
    workbench.update(window, |workbench, cx| {
        workbench.move_view_to_container(networks, crate::workbench::view_locations::EXPLORER_CONTAINER, cx);
        workbench.layout_view_panes(700., cx);
        assert!(workbench.view_pane_expanded(explorer, networks), "a moved view comes in expanded");
    });

    let profile_storage = workbench.read_with(window, |workbench, _| workbench.profile_storage.clone());
    let (workbench, window) = cx.add_window_view(|_, cx| build(Some(profile_storage), cx));
    workbench.update(window, |workbench, cx| {
        workbench.layout_view_panes(700., cx);
        assert!(workbench.panes(explorer).view.as_ref().expect("laid out").ids().contains(&networks));
        assert!(!workbench.view_pane_expanded(explorer, networks), "\"visibility\": \"collapsed\"");
    });
}

/// testing.contribution.ts: Testing is a `ViewPaneContainer` whose Test Explorer, shown once a controller registers,
/// comes first (order -999), with the views extensions contribute to `test` as panes after it. A contributed view alone
/// shows the container and merges into it, titled "Testing" as in the reference.
#[gpui::test]
fn testing_draws_contributed_views_as_panes_after_the_test_explorer(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-testing-panes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let extension_dir = dir.join("extension");
    std::fs::create_dir_all(&extension_dir).unwrap();
    let manifest = serde_json::json!({ "name": "test-views", "publisher": "port", "version": "0.0.1", "engines": { "vscode": "*" }, "contributes": { "views": { "test": [{ "id": "port.testView", "name": "Test Sample" }] } } });
    std::fs::write(extension_dir.join("package.json"), manifest.to_string()).unwrap();
    let extension = scan_extension(&extension_dir, false).unwrap();
    let workspace = config::workspace::Workspace::folder(dir.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_tree_views(std::slice::from_ref(&extension), cx);
        workbench
    });
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("workbench.view.testing", vec![], window, cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    cx.run_until_parked();
    let container = PaneContainer::Contributed(crate::workbench::view_locations::TESTING_CONTAINER);
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.panes(container).view.as_ref().expect("laid out").ids(), ["port.testView"]);
        assert!(workbench.activity_bar_containers().contains(&("workbench.view.testing", "Testing")), "a contributed view shows Testing");
    });
    assert!(cx.debug_bounds("pane-header-port.testView").is_none(), "a single view merges into the container");

    workbench.update(cx, |workbench, cx| {
        workbench.testing.controllers.insert("port".into(), crate::workbench::testing_service::Controller { label: "Port".into(), capabilities: 0 });
        cx.notify();
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.read_with(cx, |workbench, _| {
        let ids = workbench.panes(container).view.as_ref().expect("laid out").ids().to_vec();
        assert_eq!(ids, [crate::workbench::testing_view::TESTING_VIEW, "port.testView"]);
    });
    assert!(cx.debug_bounds("pane-header-workbench.view.testing").is_some(), "the Test Explorer has a pane header beside another view");
    assert!(cx.debug_bounds("pane-header-port.testView").is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// viewsService.ts `registerOpenViewContainerAction`: an extension's side bar container is "View: Show <title>" in the
/// Command Palette while one of its views is active (`viewContainer.<id>.enabled`).
#[gpui::test]
fn an_extension_container_is_shown_from_the_command_palette(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/contributed-panes");
    let extension = scan_extension(&fixture, false).unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_tree_views(std::slice::from_ref(&extension), cx);
        workbench.set_tree_views(std::slice::from_ref(&extension), cx);
        workbench
    });
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.showCommands", Vec::new(), window, cx)));
    cx.run_until_parked();
    let labels = workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().unwrap().rows.iter().map(|row| row.item.label.clone()).collect::<Vec<_>>());
    // set_tree_views runs twice, as after an install: the entry is not doubled.
    assert_eq!(labels.iter().filter(|label| *label == "View: Show Port Panes").count(), 1, "{labels:?}");
    // viewsService.ts `registerFocusViewAction`, categorized by the view's container.
    for label in ["Port Panes: Focus on First View", "Port Panel: Focus on Panel First View", "Testing: Focus on Test Sample View"] {
        assert_eq!(labels.iter().filter(|shown| *shown == label).count(), 1, "{label}: {labels:?}");
    }

    // views.ts `registerViewContainer` gives the container an open command, so its item menu opens with Configure Keybinding.
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.closeQuickOpen", Vec::new(), window, cx)));
    workbench.update_in(cx, |workbench, window, cx| workbench.show_composite_context_menu("workbench.view.extension.portPanes", Part::SideBar, gpui::Bounds::default(), window, cx));
    workbench.read_with(cx, |workbench, _| {
        let menu = workbench.context_menu.as_ref().expect("a context menu shows");
        let crate::menus::MenuAction::Command { id, title, .. } = &menu.levels[0].actions[0] else { panic!("a command first") };
        assert_eq!((title.as_str(), id.as_str()), ("Configure Keybinding", "configureKeybinding/workbench.view.extension.portPanes"));
    });
}

/// compositeBar.ts `CompositeDragAndDrop.drop` opens a container dropped on the panel focused (`openComposite(id, true)`):
/// a contributed one on its first view, outlined over its message (treeView.ts `updateContentAreas`), Extensions on
/// its search box.
#[gpui::test]
fn a_container_dropped_on_the_panel_opens_focused(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/contributed-panes");
    let extension = scan_extension(&fixture, false).unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_tree_views(std::slice::from_ref(&extension), cx);
        workbench
    });
    cx.update(|window, cx| {
        window.activate_window();
        drop(window.draw(cx));
    });
    workbench.update_in(cx, |workbench, window, cx| workbench.drop_composite("workbench.view.extension.portPanes", Part::Panel, None, window, cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.update_in(cx, |workbench, window, _| assert!(workbench.tree_views.focus["portPanes.first"].is_focused(window)));
    assert!(cx.debug_bounds("tree-view-outline-portPanes.first").is_some());
    assert!(cx.debug_bounds("tree-view-outline-portPanes.second").is_none());

    workbench.update_in(cx, |workbench, window, cx| workbench.drop_composite(crate::workbench::extensions_view::VIEWLET_ID, Part::Panel, None, window, cx));
    workbench.update_in(cx, |workbench, window, _| assert!(workbench.extensions_viewlet.search_focus.is_focused(window)));
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("pane-header-workbench.views.extensions.installed").is_some());
}

/// viewsExtensionPoint.ts `viewsContainers.panel`: the container is a panel tab, not an activity bar item, its views
/// draw as panes under the container's "...", and viewsService.ts `OpenViewContainerAction` "View: Toggle <title>"
/// opens it, then closes it from inside the panel.
#[gpui::test]
fn an_extension_panel_container_is_a_panel_tab(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/contributed-panes");
    let extension = scan_extension(&fixture, false).unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_tree_views(std::slice::from_ref(&extension), cx);
        workbench
    });
    let container = "workbench.view.extension.portPanel";
    workbench.read_with(cx, |workbench, _| {
        let tab = workbench.part_tabs(Part::Panel).into_iter().find(|tab| tab.id == container).expect("a panel tab");
        assert_eq!((tab.title, tab.view), ("Port Panel", "portPanel.first"));
        assert!(workbench.activity_bar_containers().iter().all(|(id, _)| *id != container));
        assert_eq!(workbench.container_location(container), Part::Panel);
    });

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.showCommands", Vec::new(), window, cx)));
    cx.run_until_parked();
    let labels = workbench.read_with(cx, |workbench, _| workbench.quick_inputs.current().unwrap().rows.iter().map(|row| row.item.label.clone()).collect::<Vec<_>>());
    assert!(labels.iter().any(|label| label == "View: Toggle Port Panel"), "{labels:?}");
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command("workbench.action.closeQuickOpen", Vec::new(), window, cx)));

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(container, Vec::new(), window, cx)));
    cx.update(|window, cx| {
        window.activate_window();
        drop(window.draw(cx));
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.active_panel_id(), Some(container));
        assert!(workbench.is_view_visible("portPanel.first") && workbench.is_view_visible("portPanel.second"));
        assert!(workbench.tree_view_body_visible("portPanel.first"));
    });
    workbench.update(cx, |workbench, cx| {
        let more = workbench.action_bar_focus(container, "more", cx);
        assert!(workbench.drawn_action_bar_items(container).contains(&more), "the container's \"...\" draws in the panel title");
    });

    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(container, Vec::new(), window, cx)));
    workbench.read_with(cx, |workbench, _| assert!(!workbench.is_part_visible(Part::Panel)));
}

/// viewsExtensionPoint.ts registers a secondarySidebar container even when its only view is a webview.
#[gpui::test]
fn an_extension_secondary_sidebar_command_opens_its_webview(cx: &mut TestAppContext) {
    use serde_json::json;

    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let description = json!({ "contributes": {
        "viewsContainers": { "secondarySidebar": [{ "id": "tools", "title": "Tools", "icon": "$(tools)" }] },
        "views": { "tools": [{ "type": "webview", "id": "tools.preview", "name": "Preview" }] }
    } });
    let extension = exthost::scan::ScannedExtension { id: "test.tools".into(), location: "/ext".into(), description: description.into() };
    let (sender, receiver) = std::sync::mpsc::channel();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root, None, Languages::new(&[]), crate::default_settings(), HostSync::new(sender), cx);
        workbench.set_tree_views(&[extension], cx);
        workbench
    });
    let id = "workbench.view.extension.tools";
    workbench.update_in(cx, |workbench, window, cx| {
        assert!(workbench.commands.get(id).is_some());
        workbench.set_part_hidden(Part::AuxiliaryBar, true, cx);
        let args = [json!({ "id": "test.tools" }), json!("tools.preview"), json!({})];
        drop(workbench.handle_webview_views_request("$registerWebviewViewProvider", &args, window, cx));
    });
    run(&workbench, cx, id);
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.active_container_in(Part::AuxiliaryBar), Some(id));
        assert!(workbench.is_view_visible("tools.preview"));
        assert!(workbench.containers_in(Part::AuxiliaryBar).contains(&id));
        assert!(!workbench.containers_in(Part::SideBar).contains(&id));
    });
    let resolve = receiver.try_iter().find(|message| message.method == "$resolveWebviewView" && message.args[1] == "tools.preview").expect("the webview resolves");
    workbench.update_in(cx, |workbench, window, cx| {
        // Stand in for the webview page's did-focus event in the test window.
        window.blur(cx);
        workbench.webview_panel_mut(resolve.args[0].as_str().unwrap()).unwrap().focused = true;
        assert_eq!(workbench.focused_part(window, cx), Some(crate::workbench::part_navigation::FocusPart::AuxiliaryBar));
    });
    run(&workbench, cx, id);
    workbench.update_in(cx, |workbench, window, _| {
        assert!(workbench.is_part_visible(Part::AuxiliaryBar));
        assert!(workbench.editor_focus.is_focused(window));
    });
}

/// A window with the contributed-panes fixture's containers (`portPanes` in the side bar, `portPanel` in the panel) and
/// the vscode-containers fixture's (`containersView`), drawn once.
fn removable_containers(cx: &mut TestAppContext) -> (gpui::Entity<Workbench>, &mut gpui::VisualTestContext, exthost::scan::ScannedExtension) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions");
    let panes = scan_extension(&fixtures.join("contributed-panes"), false).unwrap();
    let containers = scan_extension(&fixtures.join("activity-bar-containers/vscode-containers"), false).unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_running_extensions(vec![panes, containers.clone()], cx);
        workbench
    });
    cx.update(|window, cx| {
        window.activate_window();
        drop(window.draw(cx));
    });
    (workbench, cx, containers)
}

fn run(workbench: &gpui::Entity<Workbench>, cx: &mut gpui::VisualTestContext, command: &str) {
    workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
    cx.update(|window, cx| drop(window.draw(cx)));
}

/// viewDescriptorService.ts `getViewContainerLocation`: a container an extension declares for the panel and the user
/// moved to the side bar (`viewContainerLocations`) is laid out and drawn there. The side bar laid out only the
/// containers declared for it, so drawing the moved one aborted the app at start (`panes`: "a container is laid out
/// before use").
#[gpui::test]
fn a_panel_container_moved_to_the_side_bar_draws_its_panes_there(cx: &mut TestAppContext) {
    let (workbench, cx, _) = removable_containers(cx);
    workbench.update(cx, |workbench, cx| {
        let mut customizations = std::rc::Rc::unwrap_or_clone(workbench.view_customizations());
        customizations["viewContainerLocations"]["workbench.view.extension.portPanel"] = serde_json::json!(0);
        workbench.save_view_customizations(&customizations);
        workbench.side_bar_view = SideBarView::Contributed("workbench.view.extension.portPanel");
        workbench.set_part_hidden(Part::SideBar, false, cx);
        cx.notify();
    });
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.container_location("workbench.view.extension.portPanel"), Part::SideBar);
        assert!(workbench.panes_laid_out(PaneContainer::Contributed("workbench.view.extension.portPanel")));
    });
    assert!(cx.debug_bounds("pane-header-portPanel.first").is_some());
    assert!(cx.debug_bounds("pane-header-portPanel.second").is_some());
}

/// paneCompositePart.ts `registry.onDidDeregister`: an extension's container that goes while the side bar and the
/// panel show it (the extension disabled or uninstalled) leaves each part on its default container, Explorer and
/// Terminal, and viewsService.ts `onDidDeregisterViewContainer` disposes its open command and its views' focus commands.
#[gpui::test]
fn a_shown_container_whose_extension_goes_leaves_its_part_on_the_default(cx: &mut TestAppContext) {
    let (workbench, cx, containers) = removable_containers(cx);
    run(&workbench, cx, "workbench.view.extension.portPanel");
    run(&workbench, cx, "workbench.view.extension.portPanes");
    assert!(cx.debug_bounds("pane-header-portPanes.first").is_some());
    assert!(cx.debug_bounds("pane-header-portPanel.first").is_some());
    assert!(cx.debug_bounds("pane-header-outline").is_none());

    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(vec![containers], cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("pane-header-portPanes.first").is_none());
    assert!(cx.debug_bounds("pane-header-portPanel.first").is_none());
    assert!(cx.debug_bounds("pane-header-outline").is_some(), "the side bar draws the Explorer");
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.side_bar_view, SideBarView::Explorer);
        assert_eq!(workbench.active_panel_id(), Some(TERMINAL_VIEW_ID), "the panel draws Terminal");
        assert_eq!(workbench.workspace_storage.lock().unwrap().get("workbench.panelpart.activepanelid"), Some(TERMINAL_VIEW_ID));
        for command in ["workbench.view.extension.portPanes", "workbench.view.extension.portPanel", "portPanes.first.focus", "portPanel.first.focus"] {
            assert!(workbench.commands.get(command).is_none(), "{command}");
        }
        assert!(workbench.commands.get("workbench.view.extension.containersView").is_some(), "a container that stays keeps its command");
    });
    run(&workbench, cx, "workbench.view.extension.portPanes");
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.side_bar_view, SideBarView::Explorer));
}

/// A container that goes while the side bar is hidden does not show it; when the side bar shows again it opens the
/// default container, as layout.ts `openViewContainer` falls back from the last active one that is gone. Another
/// container active in the side bar stays.
#[gpui::test]
fn a_hidden_or_inactive_container_whose_extension_goes_leaves_the_side_bar_as_it_is(cx: &mut TestAppContext) {
    let (workbench, cx, containers) = removable_containers(cx);
    run(&workbench, cx, "workbench.view.extension.portPanes");
    run(&workbench, cx, "workbench.action.toggleSidebarVisibility");
    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(vec![containers.clone()], cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.read_with(cx, |workbench, _| assert!(!workbench.is_part_visible(Part::SideBar)));
    run(&workbench, cx, "workbench.action.toggleSidebarVisibility");
    assert!(cx.debug_bounds("pane-header-outline").is_some(), "the side bar draws the Explorer");

    run(&workbench, cx, "workbench.view.extension.containersView");
    run(&workbench, cx, "workbench.view.search");
    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(Vec::new(), cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.side_bar_view, SideBarView::Search));
}

/// With the Explorer moved to the panel the side bar's default is not in it, so the side bar opens its first container
/// left (`activeContainers[0]`). In the secondary side bar, which has no default container in the port, the first
/// container left opens, and the part hides when none is left.
#[gpui::test]
fn a_part_without_its_default_opens_its_first_container_and_hides_when_none_is_left(cx: &mut TestAppContext) {
    let (workbench, cx, containers) = removable_containers(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.move_view_container("workbench.view.explorer", Part::Panel, window, cx);
        workbench.move_view_container("workbench.view.extension.containersView", Part::AuxiliaryBar, window, cx);
        workbench.move_view_container("workbench.view.extension.portPanel", Part::AuxiliaryBar, window, cx);
    });
    run(&workbench, cx, "workbench.view.extension.portPanes");
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.side_bar_view, SideBarView::Contributed("workbench.view.extension.portPanes"));
        assert_eq!(workbench.active_container_in(Part::AuxiliaryBar), Some("workbench.view.extension.portPanel"));
        assert!(workbench.is_part_visible(Part::AuxiliaryBar));
    });
    let first = workbench.read_with(cx, |workbench, _| workbench.activity_bar_containers()[0].0);
    assert_eq!(first, "workbench.view.search");

    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(vec![containers], cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.side_bar_view, SideBarView::Search);
        assert!(workbench.is_part_visible(Part::AuxiliaryBar));
        assert_eq!(workbench.active_container_in(Part::AuxiliaryBar), Some("workbench.view.extension.containersView"));
        assert_eq!(workbench.workspace_storage.lock().unwrap().get("workbench.auxiliarybar.activepanelid"), Some("workbench.view.extension.containersView"));
    });

    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(Vec::new(), cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.read_with(cx, |workbench, _| assert!(!workbench.is_part_visible(Part::AuxiliaryBar)));
}

fn assert_hidden_panel_fallback(move_terminal: bool, cx: &mut TestAppContext) {
    let (workbench, cx, containers) = removable_containers(cx);
    if move_terminal {
        workbench.update(cx, |workbench, _| {
            let mut customizations = std::rc::Rc::unwrap_or_clone(workbench.view_customizations());
            customizations["viewContainerLocations"][TERMINAL_VIEW_ID] = serde_json::json!(2);
            workbench.save_view_customizations(&customizations);
        });
    }
    run(&workbench, cx, "workbench.view.extension.portPanel");
    assert!(cx.debug_bounds("pane-header-portPanel.first").is_some());

    run(&workbench, cx, "workbench.action.togglePanel");
    workbench.read_with(cx, |workbench, _| assert!(!workbench.is_part_visible(Part::Panel)));
    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(vec![containers], cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.read_with(cx, |workbench, _| assert!(!workbench.is_part_visible(Part::Panel)));

    run(&workbench, cx, "workbench.action.togglePanel");
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.is_part_visible(Part::Panel));
        assert_eq!(workbench.active_panel_id(), Some(crate::workbench::problems_view::MARKERS_CONTAINER_ID));
    });
}

/// layout.ts `setPanelHidden(false)`: a hidden panel whose last active container has no view left opens the first
/// panel container with views even when Terminal is in the panel.
#[gpui::test]
fn a_hidden_panel_whose_last_container_goes_opens_its_first_visible_container(cx: &mut TestAppContext) {
    assert_hidden_panel_fallback(false, cx);
}

#[gpui::test]
fn a_hidden_panel_without_terminal_opens_its_first_visible_container(cx: &mut TestAppContext) {
    assert_hidden_panel_fallback(true, cx);
}

/// layout.ts `setPanelHidden(false)`: a hidden panel whose stored built-in container has no visible view falls back
/// to the first panel container with views rather than selecting the empty stored view.
#[gpui::test]
fn a_hidden_panel_with_an_empty_stored_view_opens_its_first_visible_container(cx: &mut TestAppContext) {
    let stores = crate::workbench::part_grid::tests::stores();
    stores.workspace.lock().unwrap().set("workbench.panelpart.activepanelid", crate::workbench::testing_view::TEST_RESULTS_VIEW_ID.to_string());
    let (workbench, cx) = crate::workbench::part_grid::tests::open(None, &stores, cx);
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.testing.results.is_empty());
        assert!(!workbench.is_part_visible(Part::Panel));
    });
    run(&workbench, cx, "workbench.action.togglePanel");
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.is_part_visible(Part::Panel));
        assert_eq!(workbench.active_panel_id(), Some(crate::workbench::problems_view::MARKERS_CONTAINER_ID));
    });
}

/// A side bar left with no container hides; shown again it draws Extensions (`leave_moved_side_bar_container`'s
/// fallback), not the container that went.
#[gpui::test]
fn a_side_bar_left_empty_by_a_removed_container_shows_extensions_again(cx: &mut TestAppContext) {
    let (workbench, cx, _) = removable_containers(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        for container in ["workbench.view.explorer", "workbench.view.search", "workbench.view.scm", "workbench.view.debug", crate::workbench::view_locations::TESTING_CONTAINER, crate::workbench::extensions_view::VIEWLET_ID] {
            workbench.move_view_container(container, Part::Panel, window, cx);
        }
    });
    run(&workbench, cx, "workbench.view.extension.portPanes");
    workbench.read_with(cx, |workbench, _| {
        let side_bar: Vec<_> = workbench.activity_bar_containers().into_iter().map(|(id, _)| id).collect();
        assert_eq!(side_bar, ["workbench.view.extension.portPanes", "workbench.view.extension.containersView"]);
    });
    workbench.update(cx, |workbench, cx| workbench.set_running_extensions(Vec::new(), cx));
    cx.update(|window, cx| drop(window.draw(cx)));
    workbench.read_with(cx, |workbench, _| assert!(!workbench.is_part_visible(Part::SideBar)));
    run(&workbench, cx, "workbench.action.toggleSidebarVisibility");
    workbench.read_with(cx, |workbench, _| {
        assert!(workbench.is_part_visible(Part::SideBar));
        assert_eq!(workbench.side_bar_view, SideBarView::Extensions);
    });
    assert!(cx.debug_bounds("pane-header-portPanes.first").is_none());
}

/// viewPaneContainer.test.ts "side bars use the full content height while panel bottom spacing remains unchanged": the
/// side bar's panes fill it below the composite title, in both densities (#351765).
#[gpui::test]
fn side_bar_panes_use_the_full_content_height(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-side-bar-panes-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    for density in ["default", "compact"] {
        workbench.update(cx, |workbench, cx| {
            workbench.settings.lock().unwrap().update_value_derived("window.density.layout", Some(&serde_json::json!(density))).unwrap();
            workbench.layout_view_panes(700., cx);
            // The card's 2px of borders and the 32px composite title.
            assert_eq!(workbench.panes(PaneContainer::Explorer).view.as_ref().expect("laid out").height(), 666., "{density}");
        });
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// rscode#448: paneCompositeBar.ts draws a container's icon file as the CSS mask of its action label, whatever the
/// image format. GPUI's svg element cannot parse a PNG, so the slot stayed blank; a raster icon is drawn as the
/// `<image>` of an SVG, the label's color where the PNG is opaque, the image inlined so that drawing reads no file.
#[test]
fn a_raster_container_icon_is_drawn_as_the_mask_of_its_alpha() {
    let dir = std::env::temp_dir().join(format!("rscode-raster-icon-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The left half opaque, in the color of the issue's Gradle icon, the right half transparent.
    let png = dir.join("icon & co.png");
    image::RgbaImage::from_fn(16, 16, |x, _| image::Rgba(if x < 8 { [0x02, 0x30, 0x3a, 0xff] } else { [0; 4] })).save(&png).unwrap();
    let renderer = gpui::SvgRenderer::new(Arc::new(()));
    assert!(renderer.render_single_frame(&std::fs::read(&png).unwrap(), 1.).is_err(), "the svg element cannot draw a PNG's own bytes");

    let mask = super::raster_icon_svg(&png).expect("a PNG is a raster icon");
    let text = std::str::from_utf8(&mask).unwrap();
    assert!(text.contains(r#"href="data:image/png;base64,"#) && !text.contains("icon & co"), "the image is inlined, not read from its file: {text}");
    std::fs::remove_dir_all(&dir).unwrap();
    let image = renderer.render_single_frame(&mask, 1.).unwrap();
    let size = image.size(0);
    let (width, height) = (size.width.0 as usize, size.height.0 as usize);
    let alpha = |x: usize, y: usize| image.as_bytes(0).unwrap()[(y * width + x) * 4 + 3];
    assert!(alpha(width / 4, height / 2) > 250, "opaque where the PNG is: {}", alpha(width / 4, height / 2));
    assert_eq!(alpha(width * 3 / 4, height / 2), 0, "clear where the PNG is");
    for svg in ["icon.svg", "icon.SVG", "icon"] {
        assert_eq!(super::raster_mime(Path::new(svg)), None, "{svg} is drawn from its file");
    }
    assert_eq!(super::raster_mime(Path::new("icon.PNG")), Some("image/png"));
}

/// rscode#448: a raster icon is read and inlined on the background executor when its container registers, so the
/// activity bar draws it without reading the file (docs/performance.md, rule 1).
#[gpui::test]
fn a_raster_container_icon_is_read_off_the_main_thread_when_it_registers(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("rscode-raster-icon-registers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let extension = dir.join("gradle");
    std::fs::create_dir_all(&extension).unwrap();
    let package = serde_json::json!({
        "name": "gradle", "publisher": "test", "version": "1.0.0", "engines": { "vscode": "^1.105.0" },
        "contributes": {
            "viewsContainers": { "activitybar": [{ "id": "gradleContainerView", "title": "Gradle", "icon": "icon.png" }] },
            "views": { "gradleContainerView": [{ "id": "gradleTasksView", "name": "Gradle Projects" }] }
        }
    });
    std::fs::write(extension.join("package.json"), package.to_string()).unwrap();
    image::RgbaImage::from_fn(16, 16, |_, _| image::Rgba([0, 0, 0, 0xff])).save(extension.join("icon.png")).unwrap();
    let scanned = scan_extension(&extension, false).unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    workbench.update(cx, |workbench, cx| {
        workbench.set_tree_views(std::slice::from_ref(&scanned), cx);
        let icon = &workbench.tree_views.containers[0].icon;
        assert!(matches!(icon, ContainerIcon::Raster(path, None) if *path == extension.join("icon.png")), "not read while registering");
    });
    cx.run_until_parked();
    let expected = super::raster_icon_svg(&extension.join("icon.png")).unwrap();
    workbench.read_with(cx, |workbench, _| match &workbench.tree_views.containers[0].icon {
        ContainerIcon::Raster(_, Some(svg)) => assert_eq!(svg, &expected),
        _ => panic!("the icon's SVG is kept once read"),
    });
    std::fs::remove_dir_all(&dir).unwrap();
}

/// iconExtensionPoint.ts and viewsExtensionPoint.ts: a theme icon in the activity bar can name
/// a glyph from the extension's own font. Reloading extensions must discard that font.
#[gpui::test]
fn a_contributed_container_icon_loads_its_font_and_is_removed_on_reload(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), std::env::temp_dir().join(format!("rscode-font-icon-{}", std::process::id())), None)));
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx));
    let mut extension = scan_extension(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/product-icons"), false).unwrap();
    Arc::make_mut(&mut extension.description)["contributes"] = serde_json::json!({
        "icons": {"sample-logo": {"description": "Logo", "default": {"fontPath": "./codicon.woff2", "fontCharacter": "\\EB05"}}},
        "viewsContainers": {"activitybar": [{"id": "sample", "title": "Sample", "icon": "$(sample-logo)"}]},
        "views": {"sample": [{"id": "sample.view", "name": "Sample"}]}
    });
    workbench.update(cx, |workbench, cx| {
        workbench.set_tree_views(std::slice::from_ref(&extension), cx);
        assert!(workbench.icon_glyph(&["sample-logo"], 24.).is_none());
    });
    cx.run_until_parked();
    cx.update(|window, cx| drop(window.draw(cx)));
    assert!(cx.debug_bounds("codicon-sample-logo").is_some(), "the Activity Bar draws the contributed icon");
    workbench.update(cx, |workbench, cx| {
        let ContainerIcon::Codicon(name) = &workbench.tree_views.containers[0].icon else { panic!("expected a theme icon") };
        assert!(std::str::from_utf8(&workbench.icon_glyph(&[name], 16.).unwrap()).unwrap().contains("<path"));
        let super::IconSvg::Data(Some(svg)) = workbench.container_drag_icon(name) else { panic!("missing drag image") };
        assert!(Arc::ptr_eq(&svg, &workbench.icon_glyph(&[name], 24.).unwrap()));
        workbench.set_tree_views(std::slice::from_ref(&extension), cx);
        assert!(Arc::ptr_eq(&svg, &workbench.icon_glyph(&["sample-logo"], 24.).unwrap()));
        workbench.product_icons = Some(crate::product_icons::ProductIconTheme::load(&[scan_extension(&extension.location, false).unwrap()], "fixture-icons").unwrap());
        let super::IconSvg::Data(Some(explorer)) = workbench.compact_activity_drag_icon("workbench.view.explorer") else { panic!("missing themed Explorer drag image") };
        assert!(Arc::ptr_eq(&explorer, &workbench.icon_glyph(&["explorer-view-icon"], 24.).unwrap()));
        workbench.set_tree_views(&[], cx);
        assert!(workbench.icon_glyph(&["sample-logo"], 24.).is_none());
    });
    cx.run_until_parked();
    workbench.read_with(cx, |workbench, _| assert!(workbench.icon_glyph(&["sample-logo"], 24.).is_none()));
}

#[gpui::test]
fn a_moved_contributed_container_in_side_bar_is_laid_out(cx: &mut TestAppContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../port/fixtures/extensions/contributed-panes");
    let extension = scan_extension(&fixture, false).unwrap();
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), None, Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.set_tree_views(std::slice::from_ref(&extension), cx);
        workbench
    });
    let moved_id = "workbench.view.extension.portPanel";
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.move_view_container(moved_id, Part::SideBar, window, cx);
        workbench.layout_view_panes(700., cx);
        let container = PaneContainer::Contributed(moved_id);
        assert!(workbench.panes_laid_out(container));
        assert!(workbench.panes(container).view.is_some());
        assert!(!workbench.pane_hovered(container, "x"));
    });
}
