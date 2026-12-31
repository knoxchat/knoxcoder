// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::TestAppContext;
use knox_view::state::memory::MemoryTab;
use serde_json::{Value, json};

use super::{open, type_into};

fn sessions() -> Value {
    json!([
        { "id": "s1", "title": "Ship", "message_count": 3, "updated_at": "2026-09-26T00:00:00.000Z" },
        { "id": "s2", "title": "Other", "message_count": 1 },
    ])
}

/// M-04: the buttons of a session are there while its history loads, and an error is told.
#[gpui::test]
fn a_session_that_does_not_load(cx: &mut TestAppContext) {
    let mut stage = open(cx, MemoryTab::Sessions, [("brain/listSessions", sessions())]);
    assert!(stage.shows("Sessions (2)") && stage.shows("Select a session to view its history"));
    type_into(&mut stage, "Search sessions by title or summary…", "ship");
    assert!(stage.shows("Sessions (1)") && !stage.shows("Other"));
    stage.click("Ship");
    assert_eq!(stage.host.sent("brain/getSessionHistory").len(), 1);
    assert!(stage.nodes().iter().any(|node| node.role == "Alert"));
    assert!(stage.shows("Use as context") && stage.shows("Delete session"));
    stage.update(|state| state.memory.sessions.is_loading_history = true);
    assert!(stage.nodes().iter().any(|node| node.role == "Status"));
}

#[gpui::test]
fn a_session_shows_what_was_said(cx: &mut TestAppContext) {
    let history = json!({
        "episodic": [{ "id": 1, "role": "user", "content": "hi there" }], "semantic": [{ "id": 7, "title": "auth cookie", "content": "use httpOnly", "category": "insight" }],
        "topics": [{ "topic": "auth" }], "token_estimate": 12, "message_count": 1,
    });
    let replies =
        [("brain/listSessions", sessions()), ("brain/getSessionHistory", history), ("brain/useSessionAsContext", json!({ "ok": true, "context": "" }))];
    let mut stage = open(cx, MemoryTab::Sessions, replies);
    stage.tab_to(|node| node.label == "Ship");
    stage.press("enter");
    for text in ["hi there", "auth cookie", "use httpOnly", "auth", "Messages: 1"] {
        assert!(stage.shows(text), "{text}");
    }
    stage.click("Use as context");
    assert_eq!(stage.host.sent("brain/useSessionAsContext").len(), 1);
}

/// A match opens its session.
#[gpui::test]
fn what_was_said_is_searched(cx: &mut TestAppContext) {
    let mut stage = open(cx, MemoryTab::Sessions, [("brain/listSessions", sessions())]);
    let found = json!({ "result": { "episodic": [{ "id": 3, "session_id": "s2", "role": "user", "content": "keep the token" }], "semantic": [], "sessions_searched": 2, "total_matches": 1 } });
    stage.host.reply("brain/searchBacklogs", found);
    type_into(&mut stage, "Search sessions by title or summary…", "token");
    stage.wait(1000);
    let place = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("keep the token")).expect("a match").bounds.center();
    stage.click_at(place);
    assert_eq!(stage.state(|state| state.memory.sessions.selected.clone()).as_deref(), Some("s2"));
}
