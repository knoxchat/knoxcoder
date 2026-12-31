// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use gpui::{TestAppContext, px, size};
use knox_view::testing::{reply, user};
use serde_json::json;

use super::{actions, of_role, open, press, ticket};
use crate::testing::Stage;

fn open_card(stage: &mut Stage, id: &str) {
    press(stage, "Button", id);
}

/// ORG-044.
#[gpui::test]
fn a_ticket_shows_its_criteria_its_change_and_its_reviews(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.cx.simulate_resize(size(px(1800.), px(3000.)));
    open_card(&mut stage, "KX-1");
    assert_eq!(of_role(&mut stage, "Complementary").len(), 1);
    for text in [
        "First line\nsecond line",
        "AC-1: prints more",
        "test cli.test.ts: pass",
        "+const verbose = true;",
        "name it verbose",
        "Changes requested",
        "Older head",
        "knox/kx-1-flag",
        "npm test",
        "src/cli/main.test.ts",
        "product-manager",
    ] {
        assert!(stage.shows(text), "{text}");
    }
    let nodes = stage.nodes();
    let marks: Vec<_> =
        nodes.iter().filter(|node| node.role == "Image").map(|node| node.label.as_str()).filter(|label| ["Met", "Open"].contains(label)).collect();
    assert_eq!(marks, ["Met", "Open"]);
    // Only the moves that the core offers.
    assert!(stage.shows("Cancel ticket") && !stage.shows("Move to…"));
    stage.click("Accept as CEO");
    assert_eq!(actions(&stage), [json!({ "action": "accept", "ticketId": "KX-1" })]);
    stage.click("Close");
    assert_eq!(stage.state(|state| state.org.selected.clone()), None);
    assert!(of_role(&mut stage, "Complementary").is_empty());
}

#[gpui::test]
fn escape_closes_the_ticket(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    open_card(&mut stage, "KX-1");
    stage.tab_to(|node| node.label == "Close");
    stage.press("escape");
    assert_eq!(stage.state(|state| state.org.selected.clone()), None);
    stage.press("tab");
    assert!(stage.focused().is_some(), "the keyboard goes on in the page");
    open_card(&mut stage, "KX-1");
    stage.click("Comment to the seat that owns this…");
    stage.press("escape");
    assert_eq!(stage.state(|state| state.org.selected.clone()), None);
}

#[gpui::test]
fn a_file_of_the_patch_folds_away(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.cx.simulate_resize(size(px(1800.), px(3000.)));
    open_card(&mut stage, "KX-1");
    stage.click("src/cli/main.ts +1 -0");
    assert!(!stage.shows("+const verbose = true;") && stage.shows("RV-1"));
}

#[gpui::test]
fn a_comment_goes_to_the_seat_of_the_ticket(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    open_card(&mut stage, "KX-1");
    stage.click("Comment");
    assert!(actions(&stage).is_empty(), "nothing was written");
    stage.click("Comment to the seat that owns this…");
    stage.cx.simulate_input("Use the short name");
    stage.click("Comment");
    assert_eq!(actions(&stage), [json!({ "action": "comment", "id": "KX-1", "body": "Use the short name" })]);
}

/// ORG-194.
#[gpui::test]
fn two_rounds_of_a_ticket_are_compared(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.cx.simulate_resize(size(px(1800.), px(3000.)));
    stage.host.reply_with("org/artifact", |_, _| {
        let mut ticket = ticket("KX-1");
        ticket["history"] = json!({
            "rounds": [
                { "n": 1, "seat": "engineer-1", "files": 1, "passed": false },
                { "n": 2, "seat": "engineer-1", "files": 2, "passed": true, "attempt": 2, "reviews": ["RV-1 approve"] },
            ],
            "landing": { "changeRequestId": "CR-1", "checkpointId": "cp_1", "status": "reverted", "reason": "reverted by INC-1", "cited": 1, "learned": 2, "recipe": "captured" },
        });
        Ok(ticket)
    });
    stage.host.reply("org/ticketDiff", json!({ "diff": "+second\n" }));
    open_card(&mut stage, "KX-1");
    for text in ["Round 1", "Round 2", "RV-1 approve", "Reverted", "reverted by INC-1"] {
        assert!(stage.shows(text), "{text}");
    }
    assert!(!stage.shows("+second"));
    stage.click("Round 1 to 2");
    assert_eq!(stage.host.sent("org/ticketDiff"), [json!({ "ticketId": "KX-1", "from": 1, "to": 2 })]);
    assert!(stage.shows("+second"));
}

#[gpui::test]
fn an_artifact_that_is_no_ticket_shows_its_data(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply("org/artifact", json!({ "kind": "artifact", "artifactKind": "rfc", "id": "RFC-1", "row": { "title": "Plugins" }, "timeline": [{ "seq": 1, "actor": "architect", "op": "put" }] }));
    stage.controller.open_org_artifact("RFC-1");
    stage.settle();
    assert!(stage.shows("\"title\": \"Plugins\"") && stage.shows("architect"));
}

/// Beside a narrow page there is no room for a ticket: it takes the place of the page.
#[gpui::test]
fn a_ticket_covers_a_narrow_page(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    open_card(&mut stage, "KX-1");
    assert_eq!(of_role(&mut stage, "TabPanel").len(), 1);
    stage.cx.simulate_resize(size(px(400.), px(800.)));
    stage.draw();
    assert!(of_role(&mut stage, "TabPanel").is_empty());
    let drawer = of_role(&mut stage, "Complementary").remove(0);
    assert!(drawer.bounds.size.width > px(350.) && drawer.bounds.right() <= px(400.), "{drawer:?}");
    stage.tab_to(|node| node.label == "src/cli/main.ts +1 -0");
    let file = stage.focused().expect("the file");
    assert!(file.bounds.top() > px(0.) && file.bounds.bottom() < px(800.), "the keyboard brought it into view: {file:?}");
}

/// ORG-045: the tickets that a reply names are links to the Department.
#[gpui::test]
fn a_reply_links_to_its_tickets(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.host.reply("org/board", super::board());
    super::load(&mut stage);
    stage.update(|state| state.chat.history = vec![user("u", "go"), reply("a", "Filed KX-1 and KX-2.")].into());
    stage.click("Open KX-1");
    let commands = stage.host.commands.lock().expect("the commands").clone();
    assert_eq!(commands.last(), Some(&("workbench.action.knox.openDepartment".to_owned(), vec![json!("KX-1")])));
}
