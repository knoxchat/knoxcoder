// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! ORG-170.

use gpui::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, TestAppContext, point, px, size};
use knox_view::State;
use knox_view::org::settings::{Item, Page, Row};
use knox_view::state::{Route, SettingsTab};
use serde_json::{Value, json};

use super::{assert_named, board, of_role, press};
use crate::icons::Icon;
use crate::testing::{Node, SELECT_ALL, Stage};

fn config() -> Value {
    json!({
        "workspace": "/tmp/knox-fixture",
        "file": { "path": ".knoxcoder/org/org.yaml", "uri": "file:///tmp/knox-fixture/.knoxcoder/org/org.yaml", "exists": true, "hash": "h1" },
        "preset": "standard",
        "headcount": { "seatsInFlight": 3, "worktrees": 6, "background": 2 }, "headcountCaps": { "seatsInFlight": 8, "worktrees": 32, "background": 2 },
        "epicTokens": 2_000_000,
        "worktree": { "link": [".venv"], "linkDependencies": true },
        "riskyPaths": ["src/billing/**"], "builtinRiskyPaths": [".github/**"],
        "dependencies": { "builtinAllow": ["MIT"], "builtinDeny": ["AGPL-*"], "auditCargo": true },
        "teamsFromFile": true, "teams": [{ "id": "core", "name": "Core", "lead": "tech-lead", "owns": ["**"] }],
        "seats": [{ "id": "tech-lead", "charter": "tech-lead", "team": "core" }, { "id": "engineer", "charter": "engineer", "team": "core", "count": 2 }],
        "charters": [
            { "name": "engineer", "description": "Builds", "role": "engineer", "tier": "mid", "authority": ["code.write"], "origin": "builtin", "uri": "file:///x/engineer.md", "seats": ["engineer-1", "engineer-2"] },
            { "name": "tech-lead", "description": "Reviews", "role": "tech-lead", "tier": "top", "readonly": true, "authority": ["pr.approve"], "origin": "workspace", "candidate": true,
              "uri": "file:///tmp/knox-fixture/tech-lead.md", "seats": ["tech-lead"] },
        ],
        "paths": { "rolesDir": ".knoxcoder/org/roles", "globalRolesDir": "/g/org/roles", "adrDir": ".knoxcoder/org/adr", "stateDir": "/g/org/p" },
    })
}

fn host(is_enabled: bool) -> Value {
    json!({ "enabled": is_enabled, "preset": "auto", "gitHosted": false, "recipeReplay": false, "verifyCommand": "npm test" })
}

/// The page, in a window that is high enough for all of it.
fn open_with(cx: &mut TestAppContext, is_enabled: bool, change: impl FnOnce(&mut Value)) -> Stage {
    let mut stage = Stage::open(cx, Some(Route::Config));
    let mut answer = config();
    change(&mut answer);
    stage.host.reply("org/config", answer);
    let mut board = board();
    board["enabled"] = json!(is_enabled);
    stage.host.reply("org/board", board);
    stage.host.reply("knox/orgSettings", host(is_enabled));
    let rate = |k: u32, n: u32| json!({ "k": k, "n": n });
    let score =
        json!({ "seat": "engineer-1", "tickets": 2, "firstPass": rate(1, 2), "redOracle": rate(0, 0), "reopen": rate(0, 2), "bounces": 1, "tokens": 1_000 });
    let items = json!([{ "id": "i1", "title": "First", "milestone": "M1", "state": "planned" }]);
    stage.host.reply("org/insights", json!({ "scorecards": [score], "roadmap": { "id": "RM-1", "goal": "Ship it", "spentTokens": 5, "items": items } }));
    stage.cx.simulate_resize(size(px(1000.), px(6000.)));
    stage.controller.set_settings_tab(SettingsTab::Department);
    stage.wait(50);
    stage.draw();
    stage
}

fn open(cx: &mut TestAppContext) -> Stage {
    open_with(cx, true, |_| {})
}

fn field(stage: &mut Stage, name: &str) -> Node {
    stage.nodes().into_iter().find(|node| node.role.contains("Input") && node.label == name).unwrap_or_else(|| panic!("no field {name}"))
}

/// Writes this in the place of what is in the field.
fn write(stage: &mut Stage, name: &str, text: &str) {
    let place = field(stage, name).bounds.center();
    stage.click_at(place);
    stage.press(SELECT_ALL);
    stage.cx.simulate_input(text);
    stage.settle();
}

fn edits(stage: &Stage) -> Vec<Value> {
    stage.host.sent("org/configSet")
}

#[gpui::test]
fn the_page_shows_every_section(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let tabs: Vec<_> = of_role(&mut stage, "Tab").into_iter().map(|tab| tab.label).collect();
    assert_eq!(tabs[tabs.len() - 2..], ["Rules", "Department"]);
    let sections: Vec<_> = of_role(&mut stage, "Region").into_iter().map(|section| section.label).skip(1).collect();
    let all = [
        "Department",
        "Status and actions",
        "Limits",
        "Checkouts",
        "Risk and dependencies",
        "Models",
        "Teams",
        "Seats",
        "Roles",
        "Roadmap",
        "Scorecards",
        "Files",
    ];
    assert_eq!(sections, all);
    assert!(stage.shows("Ship it") && stage.shows("1/2 (50%)"));
    assert_named(&mut stage, "the settings");
}

/// A name without a picture would leave a hole.
#[gpui::test]
fn every_icon_of_a_button_exists(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    for item in [Item::Team(0), Item::Seat(0), Item::Role("engineer".into())] {
        stage.controller.toggle_org_item(&item);
    }
    stage.draw();
    fn icons(rows: &[Row]) -> Vec<&'static str> {
        let of = |row: &Row| match row {
            Row::Item(item) => icons(&item.rows),
            Row::Buttons(buttons) => buttons.iter().filter_map(|button| button.icon).collect(),
            Row::Field(field) => field.button.iter().filter_map(|button| button.icon).collect(),
            Row::Note { button, .. } => button.iter().filter_map(|button| button.icon).collect(),
            Row::Adder(_, button) => button.icon.into_iter().collect(),
            _ => Vec::new(),
        };
        rows.iter().flat_map(of).collect()
    }
    let Page::Ready { cards, .. } = stage.state(State::org_settings_page) else { panic!("no page") };
    let names: Vec<_> = cards.iter().flat_map(|card| icons(&card.rows)).collect();
    assert!(names.len() > 4, "{names:?}");
    names.into_iter().for_each(|name| assert!(Icon::lucide(name).is_some(), "{name}"));
}

#[gpui::test]
fn the_switch_turns_the_department_on(cx: &mut TestAppContext) {
    let mut stage = open_with(cx, false, |_| {});
    assert!(stage.find("Set goal…").is_disabled && !stage.find("Import team bundle…").is_disabled);
    stage.host.reply("knox/orgSettingsSet", host(true));
    stage.host.reply("knox/orgSettings", host(true));
    stage.host.reply("org/board", board());
    assert_eq!(of_role(&mut stage, "Switch")[0].is_on, Some(false));
    press(&mut stage, "Switch", "Enable the Department (experimental)");
    stage.wait(50);
    assert_eq!(stage.host.sent("knox/orgSettingsSet"), [json!({ "enabled": true })]);
    assert_eq!((of_role(&mut stage, "Switch")[0].is_on, stage.find("Set goal…").is_disabled), (Some(true), false));
}

#[gpui::test]
fn actions_run_the_commands_of_the_palette(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply("org/action", json!({ "ok": true }));
    for name in ["Open Department", "Set goal…", "Build from PRD…", "Continue work", "Stand down…", "Export team bundle…", "Import team bundle…"] {
        stage.click(name);
    }
    let commands = [
        "workbench.action.knox.openDepartment",
        "knox.org.setGoal",
        "knox.org.buildFromPrd",
        "knox.org.continue",
        "knox.org.standDown",
        "knox.team.export",
        "knox.team.import",
    ];
    assert_eq!(stage.host.commands(), commands);
    stage.click("Pause department");
    assert_eq!(super::actions(&stage), [json!({ "action": "pause", "epicId": null })]);
}

#[gpui::test]
fn edits_carry_the_hash_of_the_file(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let hash = std::sync::atomic::AtomicU32::new(1);
    stage.host.reply_with("org/configSet", move |_, _| {
        let mut next = config();
        next["file"]["hash"] = json!(format!("h{}", hash.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1));
        Ok(json!({ "ok": true, "config": next }))
    });
    write(&mut stage, "Seats working at once", "4");
    assert!(edits(&stage).is_empty(), "nothing is saved while the user types");
    stage.press("enter");
    stage.click("Remove src/billing/**");
    write(&mut stage, "Risky paths", "src/auth/**");
    stage.click("Add to Risky paths");
    stage.wait(50);
    let expected = [
        json!({ "hash": "h1", "ops": [{ "op": "set", "path": ["headcount", "seatsInFlight"], "value": 4 }] }),
        json!({ "hash": "h2", "ops": [{ "op": "unset", "path": ["riskyPaths", 0] }] }),
        json!({ "hash": "h3", "ops": [{ "op": "add", "path": ["riskyPaths"], "value": "src/auth/**" }] }),
    ];
    assert_eq!(edits(&stage), expected);
    assert_eq!(field(&mut stage, "Risky paths").value, "");
}

#[gpui::test]
fn a_refused_edit_says_why_and_keeps_the_text(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply("org/configSet", json!({ "ok": false, "error": "headcount: too many" }));
    write(&mut stage, "Seats working at once", "99");
    stage.press("enter");
    stage.wait(50);
    let alerts = of_role(&mut stage, "Alert");
    assert_eq!(alerts.iter().map(|alert| alert.label.as_str()).collect::<Vec<_>>(), ["headcount: too many"]);
    let field = field(&mut stage, "Seats working at once");
    assert_eq!(field.value, "99");
    let gap = alerts[0].bounds.top() - field.bounds.bottom();
    assert!(gap >= px(0.) && gap < px(30.), "below its field: {gap:?}");
}

/// The reason of a refused edit moves what is below it, and the click would miss its button.
#[gpui::test]
fn a_field_that_loses_the_keyboard_to_a_click_is_saved_after_it(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    write(&mut stage, "Setup command", "npm run code");
    stage.draw();
    assert_eq!((field(&mut stage, "Setup command").value.as_str(), edits(&stage).len()), ("npm run code", 0));
    stage.host.forget_sent();
    let place = stage.find("Refresh").bounds.center();
    stage.cx.simulate_mouse_down(place, MouseButton::Left, Modifiers::default());
    stage.settle();
    assert!(edits(&stage).is_empty(), "the button is still down");
    stage.cx.simulate_mouse_up(place, MouseButton::Left, Modifiers::default());
    stage.settle();
    assert_eq!(edits(&stage).len(), 1);
    assert!(!stage.host.sent("org/config").is_empty(), "and the button was pressed");
}

#[gpui::test]
fn a_field_that_loses_the_keyboard_to_tab_is_saved(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    write(&mut stage, "Setup command", "npm run code");
    stage.press("tab");
    assert_eq!(edits(&stage)[0]["ops"][0]["value"], "npm run code");
}

#[gpui::test]
fn a_seat_is_edited_in_its_row_and_removed_with_two_clicks(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply("org/configSet", json!({ "ok": true, "config": config() }));
    press(&mut stage, "Button", "engineer-1");
    assert_eq!(of_role(&mut stage, "ComboBox").into_iter().find(|node| node.label == "Held by").map(|node| node.value).as_deref(), Some("Knox"));
    press(&mut stage, "ComboBox", "Held by");
    stage.click("A person");
    stage.wait(50);
    stage.click("Remove seat");
    stage.wait(50);
    assert_eq!(edits(&stage).len(), 1, "it asks first");
    stage.click("Click again to remove");
    stage.wait(50);
    let sent: Vec<_> = edits(&stage).into_iter().map(|mut edit| edit["ops"][0].take()).collect();
    assert_eq!(sent, [json!({ "op": "set", "path": ["seats", 1, "holder"], "value": "human" }), json!({ "op": "unset", "path": ["seats", 1] })]);
}

#[gpui::test]
fn a_role_opens_its_file_or_is_copied_first(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply("org/charterCustomize", json!({ "ok": true, "uri": "file:///tmp/knox-fixture/engineer.md", "config": config() }));
    let toggle = |stage: &mut Stage, name: &str| {
        let roles = of_role(stage, "Region").into_iter().find(|section| section.label == "Roles").expect("the roles").bounds;
        let head = stage
            .nodes()
            .into_iter()
            .find(|node| node.role == "Button" && node.label.starts_with(name) && roles.contains(&node.bounds.center()))
            .expect("the role");
        stage.click_at(head.bounds.center());
    };
    toggle(&mut stage, "tech-lead");
    assert!(stage.shows("Open file") && !stage.shows("Customize here"));
    toggle(&mut stage, "engineer");
    stage.click("Customize here");
    stage.wait(50);
    assert_eq!(stage.host.sent("org/charterCustomize"), [json!({ "name": "engineer" })]);
}

/// The page is long, and in a browser the keyboard scrolls it.
#[gpui::test]
fn the_keyboard_brings_a_setting_into_view(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.cx.simulate_resize(size(px(1000.), px(600.)));
    stage.draw();
    stage.tab_to(|node| node.label == "Remove src/billing/**");
    let button = stage.focused().expect("the button").bounds;
    assert!(button.top() > px(0.) && button.bottom() < px(600.), "{button:?}");
    // The user can scroll away from it.
    let delta = ScrollDelta::Pixels(point(px(0.), px(-900.)));
    stage.cx.simulate_event(ScrollEvent { position: point(px(600.), px(300.)), delta, ..ScrollEvent::default() });
    stage.draw();
    stage.draw();
    assert!(stage.focused().expect("the button").bounds.bottom() < button.top() - px(500.));
}

#[gpui::test]
fn problems_show_above_the_settings(cx: &mut TestAppContext) {
    let mut stage = open_with(cx, true, |config| (config["errors"], config["problem"]) = (json!(["seats: no release seat"]), json!("not a git repository")));
    assert!(stage.shows("seats: no release seat") && stage.shows("not a git repository"));
}

#[gpui::test]
fn without_a_folder_only_the_settings_of_the_host_show(cx: &mut TestAppContext) {
    let mut stage = open_with(cx, true, |config| config["workspace"] = json!(null));
    let sections: Vec<_> = of_role(&mut stage, "Region").into_iter().map(|section| section.label).collect();
    assert!(sections.contains(&"Department".to_owned()) && !sections.contains(&"Seats".to_owned()), "{sections:?}");
}

#[gpui::test]
fn the_export_says_where_the_file_is(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply("org/auditExport", json!({ "Ok": { "path": "/g/export.json", "events": 12 } }));
    stage.click("Export");
    stage.wait(50);
    assert_eq!(stage.host.sent("org/auditExport").len(), 1);
    assert!(of_role(&mut stage, "Status").iter().any(|status| status.label.contains("/g/export.json")));
}
