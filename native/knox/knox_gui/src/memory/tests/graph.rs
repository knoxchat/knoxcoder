// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext, point, px};
use knox_view::state::memory::MemoryTab;
use serde_json::{Value, json};

use super::{choose, labels, open};
use crate::testing::Stage;

fn entity(id: i64, name: &str, kind: &str) -> Value {
    json!({ "id": id, "name": name, "entity_type": kind, "mention_count": 2 })
}

fn graph(cx: &mut TestAppContext) -> Stage {
    let (auth, jwt) = (entity(1, "Auth", "concept"), entity(2, "JWT", "file"));
    let edges = json!([
        { "id": 10, "source_entity_id": 1, "target_entity_id": 2, "relationship": "uses", "weight": 1.0 },
        // Its other end is not there.
        { "id": 11, "source_entity_id": 2, "target_entity_id": 9, "relationship": "calls", "weight": 1.0 },
    ]);
    let explored = json!({ "result": { "center": auth, "entities": [auth, jwt], "edges": edges, "depth_reached": 1, "entity_depths": { "1": 0, "2": 1 } } });
    let replies = [
        (
            "brain/graphStats",
            json!({ "total_entities": 3, "total_edges": 2, "entity_types": { "concept": 2, "file": 1 }, "max_entities": 5000, "max_depth": 3 }),
        ),
        ("brain/listEntities", json!({ "entities": [auth, jwt], "total": 3 })),
        ("brain/exploreGraph", explored),
    ];
    let mut stage = open(cx, MemoryTab::Graph, replies);
    stage.cx.simulate_resize(gpui::size(px(400.), px(1400.)));
    stage.settle();
    stage
}

fn explore(cx: &mut TestAppContext) -> Stage {
    let mut stage = graph(cx);
    let place = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label == "Explore").expect("a button").bounds.center();
    stage.click_at(place);
    stage
}

/// The nodes of the drawing, which are round. The chips have the same names.
fn node(stage: &mut Stage, name: &str) -> gpui::Bounds<gpui::Pixels> {
    let is_node = |node: &&crate::testing::Node| node.role == "Button" && node.label == name && node.bounds.size.width == node.bounds.size.height;
    stage.nodes().iter().find(is_node).unwrap_or_else(|| panic!("no node {name}")).bounds
}

/// M-05 and the graph of KN-376.
#[gpui::test]
fn entities_are_filtered_and_explored(cx: &mut TestAppContext) {
    let mut stage = explore(cx);
    assert!(stage.shows("Exploring: Auth") && stage.shows("(depth 1)"));
    let relations = labels(&mut stage, "ListItem");
    assert_eq!(relations.iter().filter(|label| label.starts_with("d1 ")).collect::<Vec<_>>(), ["d1 Auth uses JWT"]);
    assert!(!stage.shows("calls"));
    for legend in ["concept (2)", "file (1)"] {
        assert!(stage.nodes().iter().any(|node| node.label == legend && node.is_on == Some(false)), "{legend}");
    }
    choose(&mut stage, "All Types", "file (1)");
    assert_eq!(stage.host.sent("brain/listEntities").pop().expect("a request")["entityType"], json!("file"));
    assert!(stage.nodes().iter().any(|node| node.label == "file (1)" && node.is_on == Some(true)));
    stage.update(|state| state.memory.graph.is_loading = true);
    assert!(stage.nodes().iter().any(|node| node.role == "Status"));
    stage.update(|state| (state.memory.graph.is_loading, state.memory.graph.error) = (false, Some("boom".into())));
    assert!(stage.nodes().iter().any(|node| node.role == "Alert" && node.label.contains("boom")));
    stage.click("Retry");
    assert!(stage.state(|state| state.memory.graph.error.is_none()));
    stage.click("Close");
    assert!(stage.state(|state| state.memory.graph.explored.is_none()));
}

/// The arrow keys go around the drawing, and Enter goes to the surroundings of a node.
#[gpui::test]
fn the_keyboard_walks_through_the_drawing(cx: &mut TestAppContext) {
    let mut stage = explore(cx);
    let drawing = stage.nodes().into_iter().find(|node| node.label.starts_with("Drawing of Auth")).expect("the drawing");
    assert!(drawing.label.contains("its 1 related"));
    let middle = node(&mut stage, "JWT").center();
    let focus = |stage: &mut Stage, name: &'static str| stage.tab_to(move |node| node.label == name && node.bounds.size.width == node.bounds.size.height);
    // The entity itself is a mark only: its surroundings are shown already.
    focus(&mut stage, "Auth");
    stage.press("right");
    assert_eq!(stage.focused().expect("a node").label, "JWT");
    stage.press("+");
    assert!(node(&mut stage, "JWT").center().y < middle.y, "it moves away from the middle");
    stage.press("0");
    assert_eq!(node(&mut stage, "JWT").center(), middle);
    stage.press("end");
    stage.host.forget_sent();
    stage.press("enter");
    assert_eq!(stage.host.sent("brain/exploreGraph").pop().expect("a request")["entityId"], json!(2));
}

/// The mouse moves the drawing; the wheel zooms with Ctrl, and else scrolls the page.
#[gpui::test]
fn the_mouse_moves_the_drawing(cx: &mut TestAppContext) {
    let mut stage = explore(cx);
    let before = node(&mut stage, "JWT").center();
    let drawing = stage.nodes().into_iter().find(|node| node.label.starts_with("Drawing of Auth")).expect("the drawing").bounds;
    let from = drawing.origin + point(px(30.), px(200.));
    stage.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    stage.cx.simulate_mouse_move(from + point(px(20.), px(-10.)), MouseButton::Left, Modifiers::default());
    stage.cx.simulate_mouse_up(from + point(px(20.), px(-10.)), MouseButton::Left, Modifiers::default());
    stage.settle();
    assert_eq!(node(&mut stage, "JWT").center(), before + point(px(20.), px(-10.)));
    stage.click("Show all");
    assert_eq!(node(&mut stage, "JWT").center(), before);
    let wheel = |stage: &mut Stage, modifiers: Modifiers| {
        let delta = ScrollDelta::Pixels(point(px(0.), px(40.)));
        stage.cx.simulate_event(ScrollEvent { position: drawing.center(), delta, modifiers, ..Default::default() });
        stage.settle();
    };
    wheel(&mut stage, Modifiers::default());
    assert_eq!(node(&mut stage, "JWT").center(), before);
    wheel(&mut stage, Modifiers::control());
    assert!(node(&mut stage, "JWT").center().y < before.y);
}
