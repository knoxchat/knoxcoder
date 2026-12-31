use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use config::workspace::Workspace;
use exthost::scan::scan_extension;
use gpui::{Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px};
use storage::Storage;

use super::super::layout::Part;
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;
use crate::workbench::Workbench;

pub(in crate::workbench) struct Stores {
    pub(in crate::workbench) profile: Arc<Mutex<Storage>>,
    pub(in crate::workbench) workspace: Arc<Mutex<Storage>>,
}

pub(in crate::workbench) fn open<'a>(folder: Option<PathBuf>, stores: &Stores, cx: &'a mut TestAppContext) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let theme = load_theme(&[scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap()], "Dark Modern").unwrap();
    let (profile, workspace) = (stores.profile.clone(), stores.workspace.clone());
    let (workbench, cx) = cx.add_window_view(|_, cx| {
        let mut workbench = Workbench::new(theme, app_root, folder.map(Workspace::folder), Languages::new(&[]), crate::default_settings(), HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.load_keybindings(crate::keybindings::default_keybindings(&[]), std::env::temp_dir().join("code-gpui-part-grid-keybindings.json"));
        workbench.restore_profile_state(profile.clone(), profile);
        workbench.restore_workspace_state(workspace);
        workbench
    });
    cx.run_until_parked();
    (workbench, cx)
}

pub(in crate::workbench) fn stores() -> Stores {
    Stores { profile: Arc::new(Mutex::new(Storage::in_memory())), workspace: Arc::new(Mutex::new(Storage::in_memory())) }
}

fn side_bar_visible(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> bool {
    workbench.read_with(cx, |workbench, _| workbench.is_part_visible(Part::SideBar))
}

#[gpui::test]
fn the_side_bar_is_hidden_in_an_empty_window_and_cmd_b_toggles_it_for_the_next_open(cx: &mut TestAppContext) {
    let stores = stores();
    let (workbench, window_cx) = open(None, &stores, cx);
    assert!(!side_bar_visible(&workbench, window_cx));
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-b"));
    assert!(side_bar_visible(&workbench, window_cx));
    assert_eq!(stores.workspace.lock().unwrap().get("workbench.sideBar.hidden"), Some("false"));
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-b"));
    assert!(!side_bar_visible(&workbench, window_cx));
    // layoutActions.ts: Close Primary Side Bar is enabled only while the side bar shows.
    let context = workbench.update_in(window_cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(context["sideBarVisible"], false);
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-b"));
    drop(workbench);
    window_cx.update(|window, _| window.remove_window());

    let (reopened, window_cx) = open(None, &stores, cx);
    assert!(side_bar_visible(&reopened, window_cx));
}

#[gpui::test]
fn cmd_j_shows_the_panel_under_the_editor_and_maximize_hides_the_editor_until_the_panel_closes(cx: &mut TestAppContext) {
    let stores = stores();
    // The Output view, as the default Terminal view would start a shell the test scheduler cannot track.
    stores.workspace.lock().unwrap().set("workbench.panelpart.activepanelid", super::super::output_view::OUTPUT_VIEW_ID.to_string());
    let (workbench, window_cx) = open(None, &stores, cx);
    let column = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let grid = workbench.part_grid.grid.as_ref().unwrap();
            let height = |part| grid.part_bounds(part).map_or(0., |bounds| bounds[3]);
            vec![height(Part::Editor), height(Part::Panel)]
        })
    };
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-j"));
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Panel)));
    assert_eq!(stores.workspace.lock().unwrap().get("workbench.panel.hidden"), Some("false"));
    // layout.ts: the panel takes a third of the window's height, 768 / 3 in the test window.
    let [editor, panel] = column(window_cx)[..] else { panic!() };
    assert!(editor > 0. && panel > 0.);

    window_cx.update(|window, cx| workbench.update(cx, |workbench, cx| workbench.execute_command("workbench.action.toggleMaximizedPanel", Vec::new(), window, cx)));
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_panel_maximized()));
    assert_eq!(column(window_cx)[0], 0.);
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-j"));
    assert!(!workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Panel) || workbench.is_panel_maximized()));
    assert_eq!(column(window_cx)[0], editor + panel);

    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("alt-secondary-b"));
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::AuxiliaryBar)));
    let context = workbench.update_in(window_cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!((context["auxiliaryBarVisible"].clone(), context["panelVisible"].clone()), (true.into(), false.into()));
}

/// gridview.ts `updateSplitviewEdgeSnappingEnablement`: the title bar sits above the grid's middle section and the
/// status bar below it, so the panel's sash stays at the edge where the editor snapped or the panel hid, and the mouse
/// drags them back. The press at the bottom is the sash's, not the status bar's.
#[gpui::test]
fn the_panel_sash_drags_back_a_snapped_editor_and_a_hidden_panel(cx: &mut TestAppContext) {
    let stores = stores();
    stores.workspace.lock().unwrap().set("workbench.panelpart.activepanelid", super::super::output_view::OUTPUT_VIEW_ID.to_string());
    let (workbench, window_cx) = open(None, &stores, cx);
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-j"));
    let grid = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let grid = workbench.part_grid.grid.as_ref().unwrap();
            (grid.part_bounds(Part::Editor), grid.dimensions()[1])
        })
    };
    let drag = |from: gpui::Point<gpui::Pixels>, to: gpui::Point<gpui::Pixels>, cx: &mut VisualTestContext| {
        cx.simulate_mouse_move(from, None, Modifiers::none());
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    };
    let (Some([x, _, width, height]), _) = grid(window_cx) else { panic!("the editor shows") };
    let x = x + width / 2.;
    // The sash fills the 4px gap after the editor, below the 35px title bar; up to the title bar snaps the editor.
    drag(point(px(x), px(35. + height + 2.)), point(px(x), px(40.)), window_cx);
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_panel_maximized()));
    drag(point(px(x), px(35. + 2.)), point(px(x), px(335.)), window_cx);
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Editor) && !workbench.is_panel_maximized()));

    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-j"));
    assert!(!workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Panel)));
    let (_, section) = grid(window_cx);
    // In the editor card's outer gap, 4px above the status bar.
    drag(point(px(x), px(35. + section - 2.)), point(px(x), px(35. + section - 202.)), window_cx);
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Panel)));
    assert!(!workbench.update_in(window_cx, |workbench, window, _| workbench.status_bar_focus.is_focused(window)));
}

#[gpui::test]
fn dragging_the_side_bar_sash_resizes_it_stores_the_size_and_past_half_its_minimum_hides_it(cx: &mut TestAppContext) {
    let stores = stores();
    let dir = std::env::temp_dir().join(format!("code-gpui-part-grid-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    let side_bar_width = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.part_grid.grid.as_ref().unwrap().part_bounds(Part::SideBar).map_or(0., |bounds| bounds[2]));
    let width = side_bar_width(window_cx);
    // The sash fills the 4px gap after the side bar, below the 35px title bar.
    let sash = point(px(48. + width + 2.), px(300.));
    window_cx.simulate_mouse_move(sash, None, Modifiers::none());
    window_cx.simulate_mouse_down(sash, MouseButton::Left, Modifiers::none());
    window_cx.simulate_mouse_move(sash + point(px(40.), px(0.)), MouseButton::Left, Modifiers::none());
    window_cx.simulate_mouse_up(sash + point(px(40.), px(0.)), MouseButton::Left, Modifiers::none());
    assert_eq!(side_bar_width(window_cx), width + 40.);
    assert_eq!(stores.profile.lock().unwrap().get("workbench.sideBar.size"), Some((width + 40.).to_string().as_str()));

    let sash = sash + point(px(40.), px(0.));
    window_cx.simulate_mouse_down(sash, MouseButton::Left, Modifiers::none());
    window_cx.simulate_mouse_move(sash - point(px(width + 40. - 80.), px(0.)), MouseButton::Left, Modifiers::none());
    window_cx.simulate_mouse_up(sash - point(px(width + 40. - 80.), px(0.)), MouseButton::Left, Modifiers::none());
    assert!(!side_bar_visible(&workbench, window_cx));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn explorer_pane_headers_toggle_with_the_mouse_and_keys_and_their_state_is_restored(cx: &mut TestAppContext) {
    let stores = stores();
    let dir = std::env::temp_dir().join(format!("code-gpui-view-panes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let collapsed = |stores: &Stores, id: &str| {
        let state: serde_json::Value = serde_json::from_str(stores.workspace.lock().unwrap().get("workbench.explorer.views.state").unwrap()).unwrap();
        state[id]["collapsed"].as_bool().unwrap()
    };
    let (_, window_cx) = open(Some(dir.clone()), &stores, cx);
    // The folder's header is the first pane, under the 35pt title bar, the card's border and the 32pt view title.
    window_cx.simulate_click(point(px(150.), px(35. + 1. + 32. + 14.)), Modifiers::none());
    assert!(collapsed(&stores, "workbench.explorer.fileView"));
    window_cx.simulate_keystrokes("down right");
    assert!(!collapsed(&stores, "outline"));
    assert!(collapsed(&stores, "timeline"));
    // gpui clicks a focused element when the activation key is released.
    for key in ["space", "enter"] {
        window_cx.simulate_keystrokes(key);
        window_cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse(key).unwrap() });
    }
    assert!(!collapsed(&stores, "outline"));
    window_cx.simulate_keystrokes("space");
    window_cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("space").unwrap() });
    assert!(collapsed(&stores, "outline"));
    window_cx.update(|window, _| window.remove_window());

    let (_, window_cx) = open(Some(dir.clone()), &stores, cx);
    window_cx.simulate_click(point(px(150.), px(35. + 1. + 32. + 14.)), Modifiers::none());
    assert!(!collapsed(&stores, "workbench.explorer.fileView"));
    assert!(collapsed(&stores, "outline"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn the_panel_moves_and_aligns_and_comes_back_where_it_was(cx: &mut TestAppContext) {
    use super::super::layout::{Alignment, Position};
    let stores = stores();
    stores.workspace.lock().unwrap().set("workbench.panelpart.activepanelid", super::super::output_view::OUTPUT_VIEW_ID.to_string());
    let (workbench, window_cx) = open(None, &stores, cx);
    let run = |command: &str, cx: &mut VisualTestContext| cx.update(|window, cx| workbench.update(cx, |workbench, cx| workbench.execute_command(command, Vec::new(), window, cx)));
    let bounds = |part: Part, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.part_grid.grid.as_ref().unwrap().part_bounds(part));

    run("workbench.action.positionPanelRight", window_cx);
    window_cx.run_until_parked();
    let editor = bounds(Part::Editor, window_cx).unwrap();
    let panel = bounds(Part::Panel, window_cx).unwrap();
    assert_eq!(panel[0], editor[0] + editor[2]);
    assert_eq!(panel[3], editor[3]);
    assert_eq!(stores.workspace.lock().unwrap().get("workbench.panel.position"), Some("1"));
    let context = workbench.update_in(window_cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(context["panelPosition"], "right");

    // Aligning moves a side panel back to the bottom; only a centered panel maximizes.
    run("workbench.action.alignPanelJustify", window_cx);
    window_cx.run_until_parked();
    assert_eq!(stores.workspace.lock().unwrap().get("workbench.panel.position"), Some("2"));
    assert_eq!(stores.profile.lock().unwrap().get("workbench.panel.alignment"), Some("justify"));
    // Under the empty window's hidden side bar, from the activity bar to the window's edge.
    assert_eq!(bounds(Part::Panel, window_cx).unwrap()[0], 48.);
    run("workbench.action.toggleMaximizedPanel", window_cx);
    assert!(workbench.read_with(window_cx, |workbench, _| !workbench.is_panel_maximized() && workbench.is_part_visible(Part::Editor)));

    run("workbench.action.positionPanelLeft", window_cx);
    window_cx.run_until_parked();
    run("workbench.action.positionPanelTop", window_cx);
    window_cx.run_until_parked();
    run("workbench.action.alignPanelJustify", window_cx);
    window_cx.run_until_parked();
    assert_eq!(bounds(Part::Panel, window_cx).unwrap()[..2], [48., 0.]);
    run("workbench.action.positionPanelLeft", window_cx);
    window_cx.run_until_parked();
    run("workbench.action.toggleMaximizedPanel", window_cx);
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_panel_maximized()));
    assert_eq!(stores.workspace.lock().unwrap().get("workbench.panel.wasLastMaximized"), Some("true"));
    window_cx.update(|window, _| window.remove_window());

    let (reopened, window_cx) = open(None, &stores, cx);
    let arrangement = reopened.read_with(window_cx, |workbench, _| workbench.arrangement());
    assert_eq!((arrangement.panel, arrangement.alignment), (Position::Left, Alignment::Justify));
    assert!(reopened.read_with(window_cx, |workbench, _| workbench.is_panel_maximized()));
}

#[gpui::test]
fn zen_mode_hides_the_parts_and_puts_back_the_ones_it_hid(cx: &mut TestAppContext) {
    let stores = stores();
    let dir = std::env::temp_dir().join(format!("code-gpui-zen-mode-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    let shown = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.is_part_visible(Part::SideBar), workbench.is_part_visible(Part::ActivityBar), workbench.is_status_bar_visible()));
    assert_eq!(shown(window_cx), (true, true, true));
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k z"));
    assert_eq!(shown(window_cx), (false, false, false));
    let context = workbench.update_in(window_cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!((context["inZenMode"].clone(), context["isCenteredLayout"].clone()), (true.into(), true.into()));
    assert_eq!(stores.workspace.lock().unwrap().get("workbench.zenMode.active"), Some("true"));
    window_cx.update(|window, _| window.remove_window());

    // zenMode.restore: the next window opens in zen mode, and leaving it shows the side bar again.
    let (reopened, window_cx) = open(Some(dir.clone()), &stores, cx);
    assert!(reopened.read_with(window_cx, |workbench, _| workbench.zen_mode.active && !workbench.is_part_visible(Part::SideBar)));
    window_cx.simulate_keystrokes("escape escape");
    assert!(reopened.read_with(window_cx, |workbench, _| !workbench.zen_mode.active && workbench.is_part_visible(Part::SideBar) && workbench.is_status_bar_visible()));
    assert!(!reopened.read_with(window_cx, |workbench, _| workbench.is_main_editor_centered()));

    // The first escape reaches a focused text editor first, the chord still completes.
    std::fs::write(dir.join("notes.txt"), "text\n").unwrap();
    reopened.update_in(window_cx, |workbench, window, cx| workbench.open_file(dir.join("notes.txt"), true, window, cx));
    window_cx.run_until_parked();
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-k z"));
    assert!(reopened.read_with(window_cx, |workbench, _| workbench.zen_mode.active));
    window_cx.simulate_keystrokes("escape escape");
    assert!(reopened.read_with(window_cx, |workbench, _| !workbench.zen_mode.active));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn maximizing_the_secondary_side_bar_hides_the_other_parts_and_restore_brings_them_back(cx: &mut TestAppContext) {
    let stores = stores();
    let dir = std::env::temp_dir().join(format!("code-gpui-auxiliary-maximized-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("alt-secondary-b"));
    let shown = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| [Part::SideBar, Part::Editor, Part::Panel, Part::AuxiliaryBar].map(|part| workbench.is_part_visible(part)));
    let width = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.part_grid.grid.as_ref().unwrap().part_bounds(Part::AuxiliaryBar).unwrap()[2]);
    assert_eq!(shown(window_cx), [true, true, false, true]);
    let before = width(window_cx);
    let run = |command: &str, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));

    run("workbench.action.toggleMaximizedAuxiliaryBar", window_cx);
    assert_eq!(shown(window_cx), [false, false, false, true]);
    let rest = workbench.read_with(window_cx, |workbench, _| {
        let grid = workbench.part_grid.grid.as_ref().unwrap();
        grid.dimensions()[0] - grid.part_bounds(Part::ActivityBar).unwrap()[2]
    });
    assert_eq!(width(window_cx), rest);
    let context = workbench.update_in(window_cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(context["auxiliaryBarMaximized"], true);

    // Showing another part leaves the maximized state first (layout.ts `setSideBarHidden`).
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("secondary-b"));
    assert_eq!(shown(window_cx), [true, true, false, true]);
    assert!((width(window_cx) - before).abs() < 1., "{} {before}", width(window_cx));

    run("workbench.action.maximizeAuxiliaryBar", window_cx);
    run("workbench.action.closeAuxiliaryBar", window_cx);
    assert_eq!(shown(window_cx), [true, true, false, false]);
    assert!(!workbench.read_with(window_cx, |workbench, _| workbench.is_auxiliary_bar_maximized()));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// layout.ts `showEditorIfHidden`: an editor opened under a maximized secondary side bar or panel brings the editor
/// area back.
#[gpui::test]
fn opening_an_editor_restores_a_maximized_part(cx: &mut TestAppContext) {
    let stores = stores();
    stores.workspace.lock().unwrap().set("workbench.panelpart.activepanelid", super::super::output_view::OUTPUT_VIEW_ID.to_string());
    let dir = std::env::temp_dir().join(format!("code-gpui-maximized-open-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    std::fs::write(dir.join("b.txt"), "b").unwrap();
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    let run = |command: &str, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
    let open_file = |name: &str, cx: &mut VisualTestContext| workbench.update_in(cx, |workbench, window, cx| workbench.open_file_in_active_group("file", dir.join(name), true, window, cx));

    open_file("a.txt", window_cx);
    run("workbench.action.toggleMaximizedAuxiliaryBar", window_cx);
    assert!(!workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Editor)));
    open_file("b.txt", window_cx);
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Editor) && !workbench.is_auxiliary_bar_maximized()));

    run("workbench.action.toggleMaximizedPanel", window_cx);
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_panel_maximized()));
    open_file("a.txt", window_cx);
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Editor) && !workbench.is_panel_maximized()));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn a_panel_view_dropped_on_the_secondary_side_bar_opens_there_and_stays_there(cx: &mut TestAppContext) {
    use super::super::output_view::OUTPUT_VIEW_ID;
    let stores = stores();
    stores.workspace.lock().unwrap().set("workbench.panelpart.activepanelid", OUTPUT_VIEW_ID.to_string());
    let (workbench, window_cx) = open(None, &stores, cx);
    workbench.update_in(window_cx, |workbench, window, cx| workbench.move_view_container(OUTPUT_VIEW_ID, Part::AuxiliaryBar, window, cx));
    window_cx.run_until_parked();
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::AuxiliaryBar) && workbench.panel_view_visible(OUTPUT_VIEW_ID)));
    let tabs = |part: Part, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.part_tabs(part).iter().map(|view| view.id).collect::<Vec<_>>());
    assert_eq!(tabs(Part::AuxiliaryBar, window_cx), ["workbench.view.extension.knoxchat", OUTPUT_VIEW_ID]);
    assert!(!tabs(Part::Panel, window_cx).contains(&OUTPUT_VIEW_ID));
    let stored = |stores: &Stores| serde_json::from_str::<serde_json::Value>(stores.profile.lock().unwrap().get("views.customizations").unwrap()).unwrap();
    assert_eq!(stored(&stores), serde_json::json!({ "viewContainerLocations": { OUTPUT_VIEW_ID: 2 }, "viewLocations": {}, "viewContainerBadgeEnablementStates": {} }));
    // viewPane.ts `shouldShowFilterInHeader`: the secondary side bar is narrower than 600px.
    assert!(!workbench.read_with(window_cx, |workbench, _| workbench.view_filter_in_header(OUTPUT_VIEW_ID)));

    workbench.update_in(window_cx, |workbench, window, cx| workbench.move_view_container(OUTPUT_VIEW_ID, Part::Panel, window, cx));
    window_cx.run_until_parked();
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Panel) && workbench.panel_view_visible(OUTPUT_VIEW_ID)));
    assert_eq!(stored(&stores), serde_json::json!({ "viewContainerLocations": {}, "viewLocations": {}, "viewContainerBadgeEnablementStates": {} }));
}

/// extensionsViewlet.ts: the Extensions search box's `inputBoxFocus` is the widget's own context key, set wherever its
/// container is; `activeViewlet` and `sideBarFocus` stay the side bar's.
#[gpui::test]
fn the_extensions_search_box_keys_apply_in_the_panel(cx: &mut TestAppContext) {
    use super::super::extensions_view::VIEWLET_ID;
    let stores = stores();
    let (workbench, window_cx) = open(None, &stores, cx);
    workbench.update_in(window_cx, |workbench, window, cx| workbench.move_view_container(VIEWLET_ID, Part::Panel, window, cx));
    window_cx.run_until_parked();
    workbench.update_in(window_cx, |workbench, window, cx| window.focus(&workbench.extensions_viewlet.search_focus.clone(), cx));
    window_cx.run_until_parked();
    let context = workbench.update_in(window_cx, |workbench, window, _| workbench.key_context(window));
    assert_eq!(context.get("inputBoxFocus"), Some(&serde_json::json!(true)));
    assert_eq!(context.get("activeViewlet"), None);
}

/// progressService.ts `showOnActivityBar`: the badge after the 300 ms delay, kept 300 ms once shown.
#[gpui::test]
fn progress_at_a_view_container_badges_its_activity_bar_item(cx: &mut TestAppContext) {
    use super::super::activity::Badge;
    use std::time::Duration;
    let stores = stores();
    let (workbench, window_cx) = open(None, &stores, cx);
    let badges = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.container_badges("workbench.view.explorer"));
    workbench.update_in(window_cx, |workbench, window, cx| drop(workbench.start_progress(&[serde_json::json!(7), serde_json::json!({ "location": 1 })], window, cx)));
    window_cx.executor().advance_clock(Duration::from_millis(299));
    assert!(!badges(window_cx).contains(&Badge::Progress));
    window_cx.executor().advance_clock(Duration::from_millis(1));
    assert!(badges(window_cx).contains(&Badge::Progress));
    workbench.update_in(window_cx, |workbench, window, cx| drop(workbench.end_progress(&[serde_json::json!(7)], window, cx)));
    window_cx.executor().advance_clock(Duration::from_millis(100));
    assert!(badges(window_cx).contains(&Badge::Progress));
    window_cx.executor().advance_clock(Duration::from_millis(200));
    assert!(!badges(window_cx).contains(&Badge::Progress));
}

/// compositeBarActions.ts `CompositeBarActionViewItem` click: Source Control, Run and Debug and Extensions open their views.
#[gpui::test]
fn the_source_control_run_and_debug_and_extensions_items_open_their_views(cx: &mut TestAppContext) {
    use crate::workbench::search_view::SideBarView;
    let dir = std::env::temp_dir().join(format!("code-gpui-activity-clicks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (workbench, window_cx) = open(Some(dir.clone()), &stores(), cx);
    for (container, view) in [("workbench.view.scm", SideBarView::Scm), ("workbench.view.debug", SideBarView::Debug), ("workbench.view.extensions", SideBarView::Extensions)] {
        window_cx.run_until_parked();
        let center = window_cx.debug_bounds(container).unwrap_or_else(|| panic!("the {container} item")).center();
        window_cx.simulate_click(center, Modifiers::none());
        assert!(workbench.read_with(window_cx, |workbench, _| workbench.side_bar_view == view), "{container} opens its view");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

/// scm/browser/activity.ts `SCMActiveRepositoryController` count badge and extensionsViewlet.ts `StatusUpdater`: the
/// Source Control item counts the changes, the Extensions item the extensions that need a restart.
#[gpui::test]
fn the_source_control_and_extensions_items_badge_their_counts(cx: &mut TestAppContext) {
    use super::super::activity::Badge;
    use serde_json::{Value, json};
    let (workbench, window_cx) = open(None, &stores(), cx);
    let badges = |container: &'static str, cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.container_badges(container));
    assert!(!badges("workbench.view.scm", window_cx).iter().any(|badge| matches!(badge, Badge::Number(1..))));
    assert!(!badges("workbench.view.extensions", window_cx).iter().any(|badge| matches!(badge, Badge::Number(1..))));

    let input = json!({ "scheme": "vscode-scm", "path": "git/scm0/input" });
    let register = [json!(0), Value::Null, json!("git"), json!("Git"), json!({ "scheme": "file", "path": "/w" }), Value::Null, input];
    workbench.update_in(window_cx, |workbench, window, cx| {
        drop(workbench.handle_scm_request("$registerSourceControl", &register, window, cx));
        drop(workbench.handle_scm_request("$updateSourceControl", &[json!(0), json!({ "count": 3 })], window, cx));
        let location = std::path::PathBuf::from("/pub.a");
        workbench.extensions_viewlet.installed = vec![exthost::scan::ScannedExtension { id: "pub.a".into(), location, description: json!({ "name": "a", "isBuiltin": false }).into() }];
    });
    assert!(badges("workbench.view.scm", window_cx).contains(&Badge::Number(3)));
    assert!(badges("workbench.view.extensions", window_cx).contains(&Badge::Number(1)));
}

/// testingExplorerView.ts `renderActivityBadge`: the Testing item spins while a run is live, then counts the newest
/// result's failed tests.
#[gpui::test]
fn the_testing_item_spins_during_a_run_then_counts_failures(cx: &mut TestAppContext) {
    use super::super::activity::Badge;
    use crate::testing::{ResultState, TestResult};
    use serde_json::json;
    let (workbench, window_cx) = open(None, &stores(), cx);
    let badges = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.container_badges("workbench.view.testing"));
    assert!(badges(window_cx).is_empty());
    workbench.update(window_cx, |workbench, _| {
        let mut result = TestResult::new("r1".into(), json!({}));
        result.add_task(&json!({ "id": "t", "name": "task", "ctrlId": "c" }));
        for (id, state) in [("a", ResultState::Failed), ("b", ResultState::Errored), ("c", ResultState::Passed)] {
            result.add_chain(&[json!({ "extId": id, "label": id })]);
            result.update_state(id, "t", state, None);
        }
        workbench.testing.results.insert(0, result);
    });
    assert_eq!(badges(window_cx), [Badge::Icon("loading~spin")]);
    workbench.update(window_cx, |workbench, _| workbench.testing.results[0].mark_complete(1));
    assert_eq!(badges(window_cx), [Badge::Number(2)]);
}

/// progressService.ts `withCompositeProgress`: the Explorer's progress bar along its title's bottom after
/// `options.delay`, infinite until an increment makes it worked of 100, gone at the end; a view location's progress
/// is the view's own bar.
#[gpui::test]
fn progress_at_a_view_container_shows_its_progress_bar_under_the_title(cx: &mut TestAppContext) {
    use std::time::Duration;
    let stores = stores();
    let dir = std::env::temp_dir().join(format!("code-gpui-composite-progress-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (workbench, window_cx) = open(Some(dir), &stores, cx);
    let bar = |window_cx: &mut VisualTestContext| {
        window_cx.run_until_parked();
        window_cx.debug_bounds("scoped-progress-bar")
    };
    workbench.update_in(window_cx, |workbench, window, cx| drop(workbench.start_progress(&[serde_json::json!(7), serde_json::json!({ "location": 1, "delay": 200 })], window, cx)));
    assert!(bar(window_cx).is_none(), "hidden until the delay passes");
    window_cx.executor().advance_clock(Duration::from_millis(200));
    let shown = bar(window_cx).expect("shown after the delay");
    assert_eq!(f32::from(shown.size.height), 2.);
    assert!(window_cx.debug_bounds("scoped-progress-worked").is_none(), "infinite before an increment");
    workbench.update_in(window_cx, |workbench, window, cx| drop(workbench.report_progress(&[serde_json::json!(7), serde_json::json!({ "increment": 25 })], window, cx)));
    let worked = bar(window_cx).and_then(|_| window_cx.debug_bounds("scoped-progress-worked")).expect("discrete after an increment");
    assert_eq!(f32::from(worked.size.width), f32::from(shown.size.width) / 4.);
    workbench.update_in(window_cx, |workbench, window, cx| drop(workbench.end_progress(&[serde_json::json!(7)], window, cx)));
    assert!(bar(window_cx).is_none(), "done hides the bar at once");
    workbench.update_in(window_cx, |workbench, window, cx| drop(workbench.start_progress(&[serde_json::json!(8), serde_json::json!({ "location": "outline" })], window, cx)));
    workbench.read_with(window_cx, |workbench, _| {
        assert!(workbench.scoped_progress_bar("outline").is_some());
        assert!(workbench.scoped_progress_bar("workbench.view.explorer").is_none());
    });
}

/// layoutActions.ts `CustomizeLayoutAction`: the sections with their icons, eye buttons and checks; a pick runs its
/// command and the items follow; Restore Defaults puts the side bar left and the quick input on top; a second run
/// hides the picker.
#[gpui::test]
fn customize_layout_shows_the_layout_live_and_restores_the_defaults(cx: &mut TestAppContext) {
    use crate::main_thread_quick_open::Owner;
    use crate::quick_input::{Entry, Event};
    let dir = std::env::temp_dir().join(format!("code-gpui-customize-layout-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let stores = stores();
    stores.workspace.lock().unwrap().set("workbench.panelpart.activepanelid", super::super::output_view::OUTPUT_VIEW_ID.to_string());
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    workbench.update(window_cx, |workbench, _| *workbench.settings.lock().unwrap() = settings);
    let run = |command: &'static str, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
        cx.run_until_parked();
    };
    let picker = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.quick_inputs.find_id(|owner| matches!(owner, Owner::CustomizeLayout(_))));
    let rows = |cx: &mut VisualTestContext| {
        workbench.read_with(cx, |workbench, _| {
            let id = workbench.quick_inputs.find_id(|owner| matches!(owner, Owner::CustomizeLayout(_))).unwrap();
            let input = workbench.quick_inputs.get(id).unwrap();
            let rows: Vec<String> = input
                .items()
                .iter()
                .map(|entry| match entry {
                    Entry::Separator(label) => format!("-{}", label.clone().unwrap_or_default()),
                    Entry::Item(item) => format!("{}{}", item.label, item.buttons.iter().map(|button| format!(" [{}]", button.codicon.clone().unwrap_or_default())).collect::<String>()),
                    Entry::Header(_) => unreachable!(),
                })
                .collect();
            (rows, input.active_handles())
        })
    };
    let event = |event: Event, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| {
            let id = workbench.quick_inputs.find_id(|owner| matches!(owner, Owner::CustomizeLayout(_))).unwrap();
            if let Event::Accept(_) = event {
                workbench.quick_inputs.get_mut(id).unwrap().set_selected_items(&[12]);
            }
            workbench.customize_layout_event(id, event, window, cx);
        });
        cx.run_until_parked();
    };

    run("workbench.action.customizeLayout", window_cx);
    let (shown, _) = rows(window_cx);
    assert_eq!(shown[..15], [
        "-Visibility",
        "$(layout-activitybar-left) Activity Bar [eye]",
        "$(layout-sidebar-left) Primary Side Bar [eye]",
        "$(layout-sidebar-right) Secondary Side Bar [eye-closed]",
        "$(layout-panel) Panel [eye-closed]",
        "$(layout-statusbar) Status Bar [eye]",
        "-Primary Side Bar Position",
        "$(layout-sidebar-left) Left $(check)",
        "$(layout-sidebar-right) Right",
        "-Panel Alignment",
        "$(layout-panel-left) Left",
        "$(layout-panel-right) Right",
        "$(layout-panel-center) Center $(check)",
        "$(layout-panel-justify) Justify",
        "-Quick Input Position",
    ]);
    assert_eq!(shown[15..17], ["$(arrow-up) Top $(check)", "$(circle) Center"]);
    assert_eq!(shown[shown.len() - 4..], ["-Modes", "$(screen-full) Full Screen", "$(target) Zen Mode", "$(layout-centered) Centered Layout"]);

    // The Panel row's eye button shows the panel; the row follows.
    event(Event::TriggerItemButton(3, 0, None), window_cx);
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::Panel)));
    assert_eq!(rows(window_cx).0[4], "$(layout-panel) Panel [eye]");
    // Accepting Center moves the quick input to the center snap line and keeps that row active.
    event(Event::Accept(false), window_cx);
    let (shown, active) = rows(window_cx);
    assert_eq!((shown[15..17].to_vec(), active), (vec!["$(arrow-up) Top".to_owned(), "$(circle) Center $(check)".to_owned()], vec![12]));
    run("workbench.action.moveSideBarRight", window_cx);
    assert_eq!(rows(window_cx).0[1], "$(layout-activitybar-right) Activity Bar [eye]");

    event(Event::TriggerButton(0, None), window_cx);
    assert_eq!(workbench.read_with(window_cx, |workbench, _| workbench.setting("workbench.sideBar.location")), "left");
    assert_eq!(rows(window_cx).0[15..17], ["$(arrow-up) Top $(check)", "$(circle) Center"]);
    run("workbench.action.customizeLayout", window_cx);
    assert_eq!(picker(window_cx), None);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// sidebarPart.ts `toggleActivityBarVisibility`: hiding remembers the location, showing restores it.
#[gpui::test]
fn toggling_the_activity_bar_restores_its_location(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!("code-gpui-activity-bar-toggle-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("User")).unwrap();
    let (workbench, window_cx) = open(Some(dir.clone()), &stores(), cx);
    let settings = config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None);
    workbench.update(window_cx, |workbench, _| *workbench.settings.lock().unwrap() = settings);
    let mut locations = Vec::new();
    for command in ["workbench.action.activityBarLocation.top", "workbench.action.toggleActivityBarVisibility", "workbench.action.toggleActivityBarVisibility"] {
        workbench.update_in(window_cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
        locations.push(workbench.read_with(window_cx, |workbench, _| workbench.setting("workbench.activityBar.location")));
    }
    assert_eq!(locations, ["top", "hidden", "top"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// layout.ts `isSecondarySideBarVisible` behind `SecondarySideBarVisibleContext` (browser/contextkeys.ts): View >
/// Appearance > Secondary Side Bar is checked while the auxiliary bar shows, as its `toggled` reads that key.
#[gpui::test]
fn the_appearance_menu_checks_secondary_side_bar_while_the_auxiliary_bar_shows(cx: &mut TestAppContext) {
    let stores = stores();
    let (workbench, window_cx) = open(None, &stores, cx);
    let checked = |cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, _| {
            let context = workbench.key_context(window);
            let actions = crate::menus::menu_actions(&workbench.menus, crate::menus::MenuId::MenubarAppearanceMenu, &context);
            actions.into_iter().find_map(|action| match action {
                crate::menus::MenuAction::Command { id, checked, .. } if id == "workbench.action.toggleAuxiliaryBar" => Some(checked),
                _ => None,
            })
        })
    };
    assert_eq!(checked(window_cx), Some(false));
    window_cx.simulate_keystrokes(&crate::keybindings::primary_keys("alt-secondary-b"));
    assert!(workbench.read_with(window_cx, |workbench, _| workbench.is_part_visible(Part::AuxiliaryBar)));
    assert_eq!(checked(window_cx), Some(true));
}
