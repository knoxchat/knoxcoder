use gpui::{TestAppContext, VisualTestContext};

use super::super::super::layout::{Part, Position};
use super::super::super::output_view::OUTPUT_VIEW_ID;
use super::super::super::part_navigation::FocusPart;
use super::super::tests::{Stores, open, stores};
use super::{PartLayout, PartsLayoutState};
use crate::workbench::Workbench;

fn part(visible: bool, size: f32, maximized: bool) -> PartLayout {
    PartLayout { visible, size, maximized, view_container: None }
}

/// The state without its view containers, as upstream's tests stub the pane composite service.
fn layout_state(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> PartsLayoutState {
    let mut state = workbench.read_with(cx, |workbench, _| workbench.parts_layout_state()).expect("the grid is laid out");
    for part in [&mut state.side_bar, &mut state.panel, &mut state.auxiliary_bar] {
        part.view_container = None;
    }
    state
}

fn apply(workbench: &gpui::Entity<Workbench>, state: &PartsLayoutState, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| workbench.apply_parts_layout_state(state, window, cx));
}

fn bounds(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<(Part, [f32; 4])> {
    workbench.read_with(cx, |workbench, _| workbench.part_grid.grid.as_ref().unwrap().bounds())
}

/// A folder window with the Output view as the panel's, as the default Terminal view would start a shell the test
/// scheduler cannot track.
fn folder_stores(name: &str) -> (Stores, std::path::PathBuf) {
    let stores = stores();
    stores.workspace.lock().unwrap().set("workbench.panelpart.activepanelid", OUTPUT_VIEW_ID.to_string());
    let dir = std::env::temp_dir().join(format!("code-gpui-parts-layout-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    (stores, dir)
}

#[gpui::test]
fn applies_an_arrangement_of_the_parts_at_once_as_the_window_starts_with_it_without_moving_the_focus(cx: &mut TestAppContext) {
    let (stores, dir) = folder_stores("at-once");
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    workbench.update_in(window_cx, |workbench, window, cx| drop(workbench.execute_command("workbench.explorer.fileView.focus", Vec::new(), window, cx)));
    let state = PartsLayoutState { side_bar: part(true, 280., false), panel: part(true, 320., false), panel_position: Position::Right, auxiliary_bar: part(true, 300., false) };

    apply(&workbench, &state, window_cx);
    window_cx.run_until_parked();
    let applied = (layout_state(&workbench, window_cx), bounds(&workbench, window_cx), workbench.update_in(window_cx, |workbench, window, cx| workbench.focused_part(window, cx)));
    drop(workbench);
    window_cx.update(|window, _| window.remove_window());
    let (started, started_cx) = open(Some(dir.clone()), &stores, cx);

    assert_eq!(applied, (state, bounds(&started, started_cx), Some(FocusPart::SideBar)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn a_maximized_secondary_side_bar_hides_the_other_parts_and_restoring_it_shows_them_as_the_state_arranges_them(cx: &mut TestAppContext) {
    let (stores, dir) = folder_stores("auxiliary-maximized");
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    let state = PartsLayoutState { side_bar: part(true, 280., false), panel: part(true, 250., false), panel_position: Position::Bottom, auxiliary_bar: part(true, 300., true) };
    let visible = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| [Part::SideBar, Part::Editor, Part::Panel, Part::AuxiliaryBar].map(|part| workbench.is_part_visible(part)));

    apply(&workbench, &state, window_cx);
    let maximized = (visible(window_cx), layout_state(&workbench, window_cx));
    workbench.update(window_cx, |workbench, cx| workbench.set_auxiliary_bar_maximized(false, cx));
    let restored = (visible(window_cx), layout_state(&workbench, window_cx));

    let restored_state = PartsLayoutState { auxiliary_bar: part(true, 300., false), ..state.clone() };
    assert_eq!((maximized, restored), (([false, false, false, true], state), ([true, true, true, true], restored_state)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn a_maximized_panel_hides_the_editor_area_and_restoring_it_gives_the_panel_its_size(cx: &mut TestAppContext) {
    let (stores, dir) = folder_stores("panel-maximized");
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    let state = PartsLayoutState { side_bar: part(true, 280., false), panel: part(true, 250., true), panel_position: Position::Bottom, auxiliary_bar: part(false, 300., false) };
    let read = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| (workbench.is_panel_maximized(), workbench.is_part_visible(Part::Editor)));

    apply(&workbench, &state, window_cx);
    let maximized = (read(window_cx), layout_state(&workbench, window_cx));
    workbench.update(window_cx, |workbench, cx| workbench.toggle_maximized_panel(cx));
    let restored = (read(window_cx), layout_state(&workbench, window_cx));

    let restored_state = PartsLayoutState { panel: part(true, 250., false), ..state.clone() };
    assert_eq!((maximized, restored), (((true, false), state), ((false, true), restored_state)));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn restoring_a_maximized_panel_on_the_right_takes_its_room_back_from_the_panel_not_from_the_side_bars(cx: &mut TestAppContext) {
    let (stores, dir) = folder_stores("panel-right");
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    let state = PartsLayoutState { side_bar: part(true, 280., false), panel: part(true, 320., true), panel_position: Position::Right, auxiliary_bar: part(true, 300., false) };

    apply(&workbench, &state, window_cx);
    workbench.update(window_cx, |workbench, cx| workbench.toggle_maximized_panel(cx));

    assert_eq!(layout_state(&workbench, window_cx), PartsLayoutState { panel: part(true, 320., false), ..state });
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn a_state_that_applies_before_the_grid_exists_changes_nothing(cx: &mut TestAppContext) {
    let (stores, dir) = folder_stores("before-grid");
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    let mut state = layout_state(&workbench, window_cx);
    state.panel = part(true, 250., true);
    let stored = |stores: &Stores| ["workbench.panel.hidden", "workbench.panel.wasLastMaximized"].map(|key| stores.workspace.lock().unwrap().get(key).map(str::to_owned));
    let before = stored(&stores);

    workbench.update_in(window_cx, |workbench, window, cx| {
        workbench.reset_part_grid();
        workbench.apply_parts_layout_state(&state, window, cx);
    });

    assert_eq!(stored(&stores), before);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[gpui::test]
fn describes_the_view_container_that_each_part_shows_or_that_it_showed_last_while_it_shows_none(cx: &mut TestAppContext) {
    let (stores, dir) = folder_stores("view-containers");
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    let state = workbench.read_with(window_cx, |workbench, _| workbench.parts_layout_state()).unwrap();

    assert_eq!([state.side_bar.view_container, state.panel.view_container], [Some("workbench.view.explorer".to_owned()), Some(OUTPUT_VIEW_ID.to_owned())]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// The side bar that shows Explorer opens Search, the state's, and the focus stays in the editor.
#[gpui::test]
fn a_part_that_shows_another_view_container_opens_the_one_of_the_state_without_focus(cx: &mut TestAppContext) {
    let (stores, dir) = folder_stores("open-view-container");
    let (workbench, window_cx) = open(Some(dir.clone()), &stores, cx);
    workbench.update_in(window_cx, |workbench, window, cx| window.focus(&workbench.editor_focus.clone(), cx));
    let mut state = workbench.read_with(window_cx, |workbench, _| workbench.parts_layout_state()).unwrap();
    state.side_bar.view_container = Some("workbench.view.search".into());

    apply(&workbench, &state, window_cx);
    let (shown, focused) = workbench.update_in(window_cx, |workbench, window, cx| (workbench.side_bar_active_container(), workbench.focused_part(window, cx)));

    assert_eq!((shown, focused), (Some("workbench.view.search"), Some(FocusPart::Editor)));
    std::fs::remove_dir_all(&dir).unwrap();
}
