// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use std::collections::HashMap;

use gpui::{Pixels, ScrollDelta, ScrollEvent, TestAppContext, point, px, size};
use knox_util::i18n::Language;
use knox_view::org::OrgTab;
use serde_json::{Value, json};

use super::{actions, assert_named, board, change, of_role, open, open_with, press};
use crate::testing::Stage;

/// ORG-041.
#[gpui::test]
fn the_board_has_a_lane_for_each_team(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let card = stage.nodes().into_iter().find(|node| node.label.starts_with("KX-1")).expect("the card");
    assert_eq!(card.role, "Button");
    for part in ["engineer-1", "80%", "1 of 2"] {
        assert!(card.label.contains(part), "{part} in {}", card.label);
    }
    let lists = of_role(&mut stage, "List");
    assert_eq!(lists.len(), 18, "nine columns for the team, nine for tickets without one");
    let inside = lists.iter().find(|list| list.bounds.contains(&card.bounds.center())).expect("its column");
    assert_eq!(inside.label, "Core, Review, 1 tickets");
    assert_eq!(of_role(&mut stage, "Image")[0].label, "Oracle passed");
    let docs = stage.nodes().into_iter().find(|node| node.label.starts_with("KX-2")).expect("the card without a team");
    assert!(docs.bounds.top() > card.bounds.bottom() && docs.bounds.left() < card.bounds.left());
    assert!(of_role(&mut stage, "MultilineTextInput").is_empty(), "the page has no composer");
}

#[gpui::test]
fn the_epic_filter_shows_when_there_is_a_choice(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    assert!(!stage.shows("All epics"));
    let mut two = board();
    two["epics"] = json!([{ "id": "EP-1", "title": "Flag", "state": "open" }, { "id": "EP-2", "title": "Net", "state": "open" }]);
    change(&mut stage, two);
    assert_eq!(of_role(&mut stage, "ComboBox")[0].value, "All epics");
    press(&mut stage, "ComboBox", "Epic");
    stage.click("EP-2 Net");
    assert_eq!(stage.state(|state| state.org.epic.clone()).as_deref(), Some("EP-2"));
    assert!(!stage.nodes().iter().any(|node| node.label.starts_with("KX-1")));
}

/// ORG-041.
#[gpui::test]
fn without_a_board_the_page_says_why(cx: &mut TestAppContext) {
    let mut stage = open_with(cx, json!({ "enabled": false, "ok": false }));
    assert!(stage.shows("The Department is off") && of_role(&mut stage, "Tab").is_empty());
    change(&mut stage, json!({ "enabled": true, "ok": false, "error": "org.yaml: no lead" }));
    let alert = of_role(&mut stage, "Alert").remove(0);
    assert_eq!(alert.label, "org.yaml: no lead");
    stage.host.forget_sent();
    stage.click("Retry");
    assert_eq!(stage.host.sent("org/board").len(), 1);
    change(&mut stage, json!({ "enabled": true, "ok": true }));
    assert!(stage.shows("No tickets yet"));
}

/// ORG-160.
#[gpui::test]
fn work_that_stopped_goes_on(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply("org/action", json!({ "ok": false, "error": "Nothing is waiting to continue." }));
    stage.click("Continue work");
    assert_eq!(actions(&stage), [json!({ "action": "continue" })]);
    let alerts = of_role(&mut stage, "Alert");
    assert!(alerts[0].label.contains("Nothing is waiting to continue."), "{alerts:?}");

    let shows = |stage: &mut Stage, change_board: &dyn Fn(&mut Value)| {
        let mut other = board();
        change_board(&mut other);
        change(stage, other);
        stage.shows("Continue work")
    };
    assert!(!shows(&mut stage, &|board| board["paused"] = json!(true)), "Resume is the way on");
    assert!(stage.shows("Resume"));
    assert!(!shows(&mut stage, &|board| board["epics"][0]["state"] = json!("done")), "no open epic and no ready ticket");
    let ready = |board: &mut Value| {
        board["epics"] = json!([]);
        (board["cards"][1]["state"], board["cards"][1]["column"]) = (json!("ready"), json!("ready"));
    };
    assert!(shows(&mut stage, &ready), "a ready ticket outside an epic");
}

/// ORG-042.
#[gpui::test]
fn the_chart_names_what_each_seat_does(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.click("Org chart");
    let seats = of_role(&mut stage, "ListItem");
    let engineer = seats.iter().find(|seat| seat.label.contains("engineer-1")).expect("the seat");
    assert!(engineer.label.contains("KX-1"), "{}", engineer.label);
    assert!(stage.shows("2 seats, 1 working"));
    stage.click("Open KX-1");
    assert_eq!(stage.state(|state| state.org.selected.clone()).as_deref(), Some("KX-1"));
}

/// ORG-047.
#[gpui::test]
fn the_ledger_has_totals_and_tables(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let group =
        |key: &str| json!({ "key": key, "tokensIn": 1000, "tokensOut": 500, "costUsd": 0.25, "wallMs": 60_000, "steps": 9, "sessions": 3, "redOracles": 1 });
    let recent =
        json!({ "id": "LG-1", "seat": "qa", "ticketId": "KX-7", "model": "m", "tokensIn": 100, "tokensOut": 50, "wallMs": 1000, "steps": 3, "oracle": "pass" });
    stage.host.reply(
        "org/ledger",
        json!({ "total": group("total"), "byEpic": [group("EP-1")], "bySeat": [group("engineer-1")], "byModel": [group("m")], "recent": [recent] }),
    );
    stage.click("Ledger");
    stage.settle();
    assert!(stage.shows("$0.25"));
    assert_eq!(of_role(&mut stage, "Table").iter().map(|table| table.label.clone()).collect::<Vec<_>>(), ["By epic", "By seat", "By model"]);
    let heads: Vec<_> = of_role(&mut stage, "RowHeader").into_iter().map(|head| head.label).collect();
    assert_eq!(heads, ["EP-1", "engineer-1", "m"]);
    assert_eq!(of_role(&mut stage, "ColumnHeader").len(), 24);
    assert!(stage.shows("Open KX-7"));
}

/// ORG-048, K-102.
#[gpui::test]
fn the_tabs_work_with_the_keyboard_and_all_has_a_name(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let tabs = of_role(&mut stage, "Tab");
    assert_eq!(tabs.iter().map(|tab| tab.label.clone()).collect::<Vec<_>>(), ["Board", "Org chart", "Inbox, 1 items need you", "Ledger"]);
    assert_eq!(of_role(&mut stage, "TabPanel").len(), 1);
    stage.controller.open_org_artifact("KX-1");
    stage.settle();
    for tab in OrgTab::ALL {
        stage.controller.set_org_tab(tab);
        stage.settle();
        assert_named(&mut stage, &format!("{tab:?}"));
    }
    stage.controller.set_org_tab(OrgTab::Board);
    stage.draw();
    stage.tab_to(|node| node.role == "Tab");
    stage.press("right");
    assert_eq!((stage.state(|state| state.org.tab), stage.focused().expect("a tab").label.as_str()), (OrgTab::Chart, "Org chart"));
    stage.press("end right");
    assert_eq!(stage.state(|state| state.org.tab), OrgTab::Board, "after the last one comes the first one");
    stage.press("tab");
    assert_ne!(stage.focused().map(|node| node.role).as_deref(), Some("Tab"), "one of the tabs is on the way of the keyboard");
}

/// ORG-048.
#[gpui::test]
fn the_page_speaks_chinese(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.update(|state| state.language = Language::Chinese);
    assert_eq!(of_role(&mut stage, "Tab")[0].label, "看板");
}

/// Tickets that are done stay on the board, so there are many. Their cards are not equally high.
fn many() -> Value {
    let mut many = board();
    let card = |id: usize| json!({ "id": format!("KX-{id}"), "title": "Done with it ".repeat(id % 5 + 1), "state": "done", "column": "done", "priority": "P2", "risk": "L0", "team": "core" });
    many["cards"] = (0..2000).map(card).collect();
    many
}

fn scroll(stage: &mut Stage, lines: f32) {
    let delta = ScrollDelta::Pixels(point(px(0.), px(lines)));
    stage.cx.simulate_event(ScrollEvent { position: point(px(900.), px(500.)), delta, ..ScrollEvent::default() });
    stage.draw();
}

#[gpui::test]
fn many_cards_scroll_to_the_last_one(cx: &mut TestAppContext) {
    let mut stage = open_with(cx, many());
    for _ in 0..3 {
        scroll(&mut stage, -10_000_000.);
    }
    let cards: Vec<_> = of_role(&mut stage, "Button").into_iter().filter(|node| node.label.starts_with("KX-")).collect();
    let last = cards.last().expect("a card");
    assert!(last.label.starts_with("KX-1999") && last.bounds.bottom() < px(900.) && last.bounds.bottom() > px(850.), "{last:?}");
    // The first one is always there.
    for pair in cards[1..].windows(2) {
        assert_eq!(pair[1].bounds.top() - pair[0].bounds.bottom(), px(6.), "{pair:?}");
    }
    // What is in view stays in its place when the heights of the cards above become known.
    let places = |stage: &mut Stage| -> HashMap<String, Pixels> {
        let cards = of_role(stage, "Button").into_iter().filter(|node| node.label.starts_with("KX-") && node.bounds.top() > px(150.));
        cards.map(|node| (node.label, node.bounds.top())).collect()
    };
    let mut before = places(&mut stage);
    for _ in 0..10 {
        scroll(&mut stage, 100.);
        let now = places(&mut stage);
        let moved: Vec<_> = now.iter().filter_map(|(card, top)| Some(*top - *before.get(card)?)).collect();
        assert!(moved.len() > 3 && moved.iter().all(|by| (*by - px(100.)).abs() < px(1.)), "{moved:?}");
        before = now;
    }
}

#[gpui::test]
fn only_cards_near_the_view_are_drawn(cx: &mut TestAppContext) {
    let mut stage = open_with(cx, many());
    let count = |stage: &mut Stage| of_role(stage, "Button").iter().filter(|node| node.label.starts_with("KX-")).count();
    let drawn = count(&mut stage);
    assert!((5..60).contains(&drawn), "{drawn} cards");
    // The keyboard goes on to the cards below, which come into view.
    stage.tab_to(|node| node.label.starts_with("KX-40"));
    let card = stage.focused().expect("a card");
    assert!(card.bounds.top() > px(0.) && card.bounds.bottom() < px(900.), "{card:?}");
    assert!(count(&mut stage) < 60);
}

/// Two columns that are both longer than the view.
#[gpui::test]
fn the_keyboard_stays_in_the_order_of_the_board(cx: &mut TestAppContext) {
    let mut two = many();
    for card in two["cards"].as_array_mut().into_iter().flatten().take(100) {
        (card["state"], card["column"]) = (json!("ready"), json!("ready"));
    }
    let mut stage = open_with(cx, two);
    let at = |stage: &mut Stage| {
        let card = stage.focused().expect("a card");
        (card.label.split(':').next().unwrap_or_default().to_owned(), card.bounds.top() > px(0.) && card.bounds.bottom() < px(900.))
    };
    stage.tab_to(|node| node.label.starts_with("KX-3:"));
    scroll(&mut stage, -9_000.);
    stage.draw();
    assert_eq!(at(&mut stage), ("KX-3".into(), false), "it keeps the keyboard out of view");
    stage.press("tab");
    assert_eq!(at(&mut stage), ("KX-4".into(), true));
    // The last card of a column is far below the first one of the next.
    stage.tab_to(|node| node.label.starts_with("KX-100:"));
    assert_eq!(at(&mut stage), ("KX-100".into(), true));
    stage.view.update_in(stage.cx, |_, window, cx| crate::widgets::tab(true, window, cx));
    stage.draw();
    assert_eq!(at(&mut stage), ("KX-99".into(), true));
}

#[gpui::test]
fn the_keyboard_brings_a_column_at_the_side_into_view(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.cx.simulate_resize(size(px(400.), px(800.)));
    stage.draw();
    let left = |stage: &mut Stage| stage.nodes().into_iter().find(|node| node.label.starts_with("KX-1")).expect("the card").bounds.left();
    assert!(left(&mut stage) > px(400.));
    stage.tab_to(|node| node.label.starts_with("KX-1"));
    let card = stage.focused().expect("the card");
    assert!(card.bounds.left() >= px(0.) && card.bounds.right() <= px(400.), "{card:?}");
}
