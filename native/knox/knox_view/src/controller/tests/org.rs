// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department and its settings (`knoxGuiOrg.test.ts`).

use knox_types::protocol::org::{OrgBoardColumn, OrgCeoAction, OrgUpdate};
use knox_util::i18n::Language;

use super::*;
use crate::org::board::BoardStatus;
use crate::org::detail::{Detail, Rounds, Ticket};
use crate::org::inbox::Press;
use crate::org::settings::*;
use crate::org::{Look, OrgTab};
use crate::state::SettingsTab;

fn board() -> Value {
    json!({
        "enabled": true, "ok": true, "preset": "standard",
        "teams": [{ "id": "core", "name": "Core", "lead": "tech-lead" }],
        "cards": [
            { "id": "KX-1", "title": "Add --verbose flag", "state": "in_review", "column": "in_review", "priority": "P1", "risk": "L1", "estimate": 2, "assignee": "engineer-1",
              "team": "core", "epicId": "EP-1", "budget": { "usedTokens": 8_000, "allowanceTokens": 10_000 }, "oracle": "pass", "acMet": 1, "acTotal": 2 },
            { "id": "KX-2", "title": "Docs", "state": "blocked", "column": "triaged", "priority": "P3", "risk": "L0", "acTotal": 1, "flag": "blocked" },
        ],
        "seats": [
            { "id": "head-of-engineering", "role": "head-of-engineering", "tier": "top" },
            { "id": "engineer-1", "role": "engineer", "team": "core", "tier": "mid", "status": "working", "ticketId": "KX-1" },
        ],
        "epics": [{ "id": "EP-1", "title": "Flag", "state": "open", "tickets": 2 }],
        "inbox": [{ "id": "DR-1", "kind": "decision", "title": "Which flag name?", "from": "engineering-manager",
                    "options": [{ "id": "a", "label": "--verbose" }, { "id": "b", "label": "-v" }], "recommendation": "a", "blocking": ["KX-2"] }],
        "seq": 7,
    })
}

fn artifact(id: &str) -> Value {
    json!({ "kind": "ticket", "ticket": { "id": id, "title": id, "state": "landed" }, "ceoTransitions": ["cancelled"] })
}

async fn department() -> (Arc<Window>, Arc<Controller>) {
    let window = Window::new("file:///w");
    window.reply("org/board", board());
    window.reply_with("org/artifact", |_, request| Ok(artifact(request["id"].as_str().unwrap())));
    let view = window.open(Some(Route::Department)).await;
    (window, view)
}

/// The actions so far.
fn actions(window: &Window) -> Vec<Value> {
    window.sent("org/action").into_iter().map(|mut request| request["action"].take()).collect()
}

fn detail(view: &Controller) -> Option<Arc<Detail>> {
    view.store.read(|state| state.org.detail.clone())
}

fn ticket(detail: &Detail) -> &Ticket {
    let Detail::Ticket(ticket) = detail else { panic!("{detail:?} is no ticket") };
    ticket
}

/// ORG-041.
#[tokio::test(start_paused = true)]
async fn the_board_has_a_lane_for_each_team() {
    let (window, view) = department().await;
    view.store.read(|state| {
        let board = state.org.board.as_ref().unwrap();
        let lanes: Vec<_> = state.org.lanes.iter().map(|lane| (lane.team.as_deref(), lane.count)).collect();
        assert_eq!((state.route, state.org.is_loading, lanes), (Route::Department, false, vec![(Some("Core"), 1), (None, 1)]));
        assert_eq!((state.org.lanes[0].cards(OrgBoardColumn::InReview), state.org.lanes[1].cards(OrgBoardColumn::Triaged)), (&[0][..], &[1][..]));
        assert_eq!((board.cards[0].budget.percent, board.inbox_count()), (Some(80), 1));
    });
    view.filter_org_epic(Some("EP-1"));
    assert_eq!(view.store.read(|state| state.org.lanes.iter().map(|lane| lane.count).collect::<Vec<_>>()), [1]);
    view.filter_org_epic(Some(""));
    assert_eq!(view.store.read(|state| (state.org.epic.clone(), state.org.lanes.len())), (None, 2));

    window.reply("org/board", json!({ "enabled": false, "ok": false }));
    view.load_org_board().await;
    assert_eq!(view.store.read(|state| state.org.board.as_ref().unwrap().status.clone()), BoardStatus::Off);
    window.reply_with("org/board", |_, _| anyhow::bail!("no database"));
    view.load_org_board().await;
    assert_eq!(view.store.read(|state| state.org.board.as_ref().unwrap().status.clone()), BoardStatus::Failed("no database".into()));
}

/// ORG-160, ORG-043: the core refuses with a reason, and the page never acts by itself (contract I-2).
#[tokio::test(start_paused = true)]
async fn a_refused_action_says_why() {
    let (window, view) = department().await;
    window.reply("org/action", json!({ "ok": false, "error": "Nothing is waiting to continue." }));
    view.press_org_button(Press::Act(OrgCeoAction::Continue));
    settle().await;
    assert_eq!(actions(&window), [json!({ "action": "continue" })]);
    let shown = || view.store.read(|state| (state.org.is_busy, state.org.action_error.clone()));
    assert_eq!(shown(), (false, Some("Nothing is waiting to continue.".into())));
    window.reply("org/action", json!({ "ok": false }));
    assert!(!view.run_org_action(OrgCeoAction::Continue).await);
    assert_eq!(shown().1.as_deref(), Some("refused"));
    window.reply("org/action", json!({ "ok": true }));
    assert!(view.run_org_action(OrgCeoAction::Continue).await);
    assert_eq!(shown(), (false, None));
    // The answer counts, but nothing came of it.
    let error = "DR-2 was answered, but its effect was not applied: the tag v0.5.0 exists already";
    window.reply("org/action", json!({ "ok": true, "error": error }));
    assert!(view.run_org_action(OrgCeoAction::Continue).await);
    assert_eq!(shown(), (false, Some(error.into())));
}

/// ORG-043.
#[tokio::test(start_paused = true)]
async fn an_answer_is_sent_once() {
    let (window, view) = department().await;
    window.reply("org/action", json!({ "ok": true, "changed": ["DR-1"] }));
    window.forget_sent();
    let press = view.store.read(|state| state.org.board.as_ref().unwrap().inbox[0].buttons[1].press.clone());
    view.press_org_button(press.clone());
    view.press_org_button(press);
    settle().await;
    assert_eq!(actions(&window), [json!({ "action": "answerDecision", "id": "DR-1", "optionId": "b", "text": null })]);
    assert_eq!(window.sent("org/board").len(), 1, "the board loads again");
}

/// ORG-044.
#[tokio::test(start_paused = true)]
async fn the_ticket_that_was_opened_last_shows() {
    let (window, view) = department().await;
    window.reply_with("org/artifact", |window, request| {
        // The first one answers after the second one.
        if request["id"] == "KX-1" {
            let views = locked(&window.views).clone();
            views[0].store.update(|state| state.org.select(Some("KX-2".into())));
        }
        Ok(artifact(request["id"].as_str().unwrap()))
    });
    view.open_org_artifact("KX-1");
    assert_eq!(view.store.read(|state| state.org.detail_message()), crate::text::Text::key("orgLoading"));
    settle().await;
    assert_eq!(detail(&view), None, "KX-2 is open");

    view.open_org_artifact("KX-3");
    settle().await;
    view.open_org_artifact("KX-2");
    assert_eq!(detail(&view), None, "no buttons of KX-3 below the id of KX-2");
    settle().await;
    assert_eq!(ticket(&detail(&view).unwrap()).id, "KX-2");
    window.reply("org/action", json!({ "ok": true }));
    window.reply_with("org/artifact", |_, _| anyhow::bail!("busy"));
    let accept = ticket(&detail(&view).unwrap()).moves[0].press.clone();
    view.press_org_button(accept);
    settle().await;
    assert_eq!(actions(&window), [json!({ "action": "accept", "ticketId": "KX-2" })]);
    assert!(detail(&view).is_some(), "the last state stays when the new one cannot be loaded");

    view.close_org_artifact();
    assert_eq!(view.store.read(|state| (state.org.selected.clone(), state.org.detail.is_some())), (None, false));
    view.open_org_artifact("KX-9");
    settle().await;
    assert_eq!(view.store.read(|state| state.org.detail_message()), crate::text::Text::key("orgNotFound"));
}

/// ORG-194.
#[tokio::test(start_paused = true)]
async fn two_rounds_show_side_by_side() {
    let (window, view) = department().await;
    window.reply("org/ticketDiff", json!({ "diff": "+second\n" }));
    view.open_org_artifact("KX-1");
    settle().await;
    view.show_org_rounds("KX-1", Rounds { from: 0, to: 1 });
    view.show_org_rounds("KX-1", Rounds { from: 1, to: 2 });
    let shown = || view.store.read(|state| state.org.round_diff.as_ref().map(|diff| (diff.title().show(Language::English), diff.body.show(Language::English))));
    assert_eq!(shown(), Some(("Round 1 to 2".into(), "Loading…".into())));
    settle().await;
    let asked = |from: u32, to: u32| json!({ "ticketId": "KX-1", "from": from, "to": to });
    assert_eq!(window.sent("org/ticketDiff"), [asked(0, 1), asked(1, 2)]);
    assert_eq!(shown(), Some(("Round 1 to 2".into(), "+second\n".into())));
    window.reply_with("org/ticketDiff", |_, _| anyhow::bail!("the round is gone"));
    view.show_org_rounds("KX-1", Rounds { from: 0, to: 2 });
    settle().await;
    assert_eq!(shown().unwrap().1, "the round is gone");
    view.close_org_artifact();
    assert_eq!(shown(), None);
}

#[tokio::test(start_paused = true)]
async fn files_of_a_patch_open_and_close() {
    let (window, view) = department().await;
    let patch = |files: usize| (0..files).map(|file| format!("diff --git a/{file}.rs b/{file}.rs\n+x\n")).collect::<String>();
    window.reply_with("org/artifact", move |_, request| {
        let mut artifact = artifact("KX-1");
        artifact["changeRequest"] = json!({ "id": "CR-1", "patch": patch(if request["id"] == "KX-1" { 3 } else { 4 }) });
        Ok(artifact)
    });
    let open = || {
        let detail = detail(&view).unwrap();
        let change = ticket(&detail).change.as_ref().unwrap();
        view.store.read(|state| change.files.as_ref().unwrap().iter().map(|file| state.org.is_file_open(change, file)).collect::<Vec<_>>())
    };
    view.open_org_artifact("KX-1");
    settle().await;
    view.toggle_org_file("1.rs");
    assert_eq!(open(), [true, false, true]);
    view.refresh_org().await;
    assert_eq!(open(), [true, false, true]);
    view.open_org_artifact("KX-2");
    settle().await;
    assert_eq!(open(), [false; 4], "many files start closed");
}

/// ORG-047.
#[tokio::test(start_paused = true)]
async fn the_ledger_loads_with_its_tab() {
    let (window, view) = department().await;
    window.reply("org/ledger", json!({ "total": { "key": "total", "costUsd": 0.25, "sessions": 3 } }));
    view.set_org_tab(OrgTab::Ledger);
    settle().await;
    assert_eq!(view.store.read(|state| state.org.ledger.as_ref().unwrap().totals[1].1.clone()), "$0.25");
    window.send(&UiEvent::OrgUpdate(OrgUpdate::default()));
    settle().await;
    assert_eq!((window.sent("org/ledger").len(), window.sent("org/board").len()), (2, 2), "an update loads what shows");
    window.reply_with("org/ledger", |_, _| anyhow::bail!("no database"));
    view.refresh_org().await;
    assert!(view.store.read(|state| state.org.ledger.as_ref().unwrap().is_empty));
}

/// ORG-045.
#[tokio::test(start_paused = true)]
async fn tickets_in_the_chat_open_the_department() {
    let (window, department) = department().await;
    let chat = window.chat().await;
    chat.open_department_ticket("KX-1");
    settle().await;
    assert_eq!(*locked(&window.commands), [("workbench.action.knox.openDepartment".to_string(), vec![json!("KX-1")])]);
    assert_eq!(chat.store.read(|state| state.org.selected.clone()), None);
    department.open_department_ticket("KX-1");
    settle().await;
    assert_eq!((department.store.read(|state| state.org.selected.clone()).as_deref(), window.commands().len()), (Some("KX-1"), 1));

    chat.toggle_department_mode();
    assert!(chat.store.read(|state| state.org.department_mode));
    window.reply("org/board", json!({ "enabled": false }));
    window.send(&UiEvent::OrgUpdate(OrgUpdate::default()));
    settle().await;
    assert!(!chat.store.read(|state| state.org.department_mode), "the composer does not offer it any more");
}

fn config() -> Value {
    json!({
        "workspace": "/w",
        "file": { "path": ".knoxcoder/org/org.yaml", "uri": "file:///w/.knoxcoder/org/org.yaml", "exists": true, "hash": "h1" },
        "preset": "standard",
        "headcount": { "seatsInFlight": 3, "worktrees": 6, "background": 2 }, "headcountCaps": { "seatsInFlight": 8, "worktrees": 32, "background": 2 },
        "epicTokens": 2_000_000,
        "worktree": { "link": [".venv"], "linkDependencies": true },
        "riskyPaths": ["src/billing/**"], "builtinRiskyPaths": [".github/**"],
        "dependencies": { "builtinAllow": ["MIT"], "builtinDeny": ["AGPL-*"], "auditCargo": true },
        "models": { "low": [], "mid": ["gone"], "top": [], "pins": {} },
        "teamsFromFile": true, "teams": [{ "id": "core", "name": "Core", "lead": "tech-lead", "owns": ["**"] }],
        "seats": [{ "id": "tech-lead", "charter": "tech-lead", "team": "core" }, { "id": "engineer", "charter": "engineer", "team": "core", "count": 2 }],
        "charters": [
            { "name": "engineer", "description": "Builds", "role": "engineer", "tier": "mid", "authority": ["code.write"], "origin": "builtin", "uri": "file:///x/engineer.md", "seats": ["engineer-1", "engineer-2"] },
            { "name": "tech-lead", "description": "Reviews", "role": "tech-lead", "tier": "top", "readonly": true, "authority": ["pr.approve"], "origin": "workspace", "candidate": true,
              "uri": "file:///w/tech-lead.md", "seats": ["tech-lead"] },
        ],
        "paths": { "rolesDir": ".knoxcoder/org/roles", "globalRolesDir": "/g/org/roles", "adrDir": ".knoxcoder/org/adr", "stateDir": "/g/org/p" },
    })
}

fn host(enabled: bool) -> Value {
    json!({ "enabled": enabled, "preset": "auto", "gitHosted": false, "recipeReplay": false, "verifyCommand": "npm test" })
}

/// Settings with the page of the Department open.
async fn settings(change: impl FnOnce(&mut Value)) -> (Arc<Window>, Arc<Controller>) {
    let window = Window::new("file:///w");
    let mut answer = config();
    change(&mut answer);
    window.reply("org/config", answer);
    window.reply("org/board", board());
    window.reply("knox/orgSettings", host(true));
    let rate = |k: u32, n: u32| json!({ "k": k, "n": n });
    let score =
        json!({ "seat": "engineer-1", "tickets": 2, "firstPass": rate(1, 2), "redOracle": rate(0, 0), "reopen": rate(0, 2), "bounces": 1, "tokens": 1_000 });
    let items = json!([{ "id": "i1", "title": "First", "milestone": "M1", "state": "planned" }, { "id": "i2", "title": "Next", "epicId": "EP-1", "state": "in_progress" }]);
    window.reply("org/insights", json!({ "scorecards": [score], "roadmap": { "id": "RM-1", "goal": "Ship it", "spentTokens": 5, "items": items } }));
    let view = window.open(Some(Route::Config)).await;
    view.set_settings_tab(SettingsTab::Department);
    settle().await;
    (window, view)
}

fn page(view: &Controller) -> (Vec<(BannerKind, String)>, Vec<Card>) {
    match view.store.read(State::org_settings_page) {
        Page::Ready { banners, cards } => (banners.into_iter().map(|(kind, text)| (kind, text.show(Language::English))).collect(), cards),
        page => panic!("{page:?}"),
    }
}

/// All rows that show, those in open items too.
fn rows(view: &Controller) -> Vec<Row> {
    fn collect(rows: Vec<Row>, all: &mut Vec<Row>) {
        for mut row in rows {
            let inner = if let Row::Item(item) = &mut row { std::mem::take(&mut item.rows) } else { Vec::new() };
            all.push(row);
            collect(inner, all);
        }
    }
    let mut all = Vec::new();
    page(view).1.into_iter().for_each(|card| collect(card.rows, &mut all));
    all
}

fn field(view: &Controller, field: Field) -> FieldRow {
    let fields = rows(view).into_iter().flat_map(|row| match row {
        Row::Field(row) => vec![row],
        Row::Adder(rows, _) => rows,
        _ => Vec::new(),
    });
    fields.into_iter().find(|row| row.field == field).unwrap_or_else(|| panic!("{field:?} does not show"))
}

fn button(view: &Controller, action: &Action) -> Option<Button> {
    let buttons = rows(view).into_iter().flat_map(|row| match row {
        Row::Field(row) => row.button.into_iter().collect(),
        Row::Note { button, .. } => button.into_iter().collect(),
        Row::Buttons(buttons) => buttons,
        Row::Adder(_, button) => vec![button],
        _ => Vec::new(),
    });
    buttons.into_iter().find(|button| button.action == *action)
}

/// The edits of org.yaml so far.
fn edits(window: &Window) -> Vec<Value> {
    window.sent("org/configSet").into_iter().map(|mut edit| edit["ops"].take()).collect()
}

fn set(path: Value, value: Value) -> Value {
    json!({ "op": "set", "path": path, "value": value })
}

fn unset(path: Value) -> Value {
    json!({ "op": "unset", "path": path })
}

/// ORG-170.
#[tokio::test(start_paused = true)]
async fn the_settings_have_every_section() {
    let (_, view) = settings(|_| {}).await;
    let (banners, cards) = page(&view);
    use CardId::*;
    let all = [General, Actions, Limits, Checkouts, Risk, Models, Teams, Seats, Roles, Roadmap, Scorecards, Files];
    assert_eq!((banners, cards.iter().map(|card| card.id).collect::<Vec<_>>()), (vec![], all.to_vec()));
    crate::text::assert_translated(all.map(CardId::title_key).into_iter().chain(cards.iter().filter_map(|card| card.hint_key)).chain(SCORE_COLUMNS));
    let rows = rows(&view);
    assert!(rows.contains(&Row::Note { text: "Ship it".into(), button: None, error: None }));
    assert!(rows.contains(&Row::Score(["engineer-1", "2", "1/2 (50%)", "—", "0/2 (0%)", "1", "0", "1.0k"].map(Into::into))));
    assert!(
        rows.contains(&Row::Step(["First", "M1", "planned"].map(Into::into))) && rows.contains(&Row::Step(["Next", "", "EP-1 · in progress"].map(Into::into)))
    );
    // Every text of the page has a translation: one without shows its key.
    let items =
        [Item::BuiltinRiskyPaths, Item::RoleModels, Item::Team(0), Item::Seat(0), Item::Seat(1), Item::Role("engineer".into()), Item::Role("tech-lead".into())];
    items.iter().for_each(|item| view.toggle_org_item(item));
    let shown = format!("{:?}", view.store.read(State::org_settings_page));
    let keys: Vec<&str> =
        regex::Regex::new(r"\borg[A-Z][\w-]+").unwrap().find_iter(&shown).map(|key| crate::TEXTS.key(key.as_str()).expect(key.as_str())).collect();
    assert!(keys.len() > 100, "{}", keys.len());
}

/// ORG-170.
#[tokio::test(start_paused = true)]
async fn the_department_is_turned_on_in_the_host() {
    let (window, view) = settings(|_| {}).await;
    let is_enabled = |command| button(&view, &Action::Run(command)).unwrap().is_enabled;
    assert!(is_enabled(Command::SetGoal));
    window.reply("knox/orgSettingsSet", host(false));
    window.reply("knox/orgSettings", host(false));
    view.toggle_org_setting(Field::Enabled);
    assert_eq!(field(&view, Field::Enabled).control, Control::Switch(false), "it shows at once");
    settle().await;
    assert_eq!(window.sent("knox/orgSettingsSet")[0]["enabled"], json!(false));
    assert_eq!([Command::SetGoal, Command::StandDown, Command::ImportBundle, Command::OpenDepartment].map(is_enabled), [false, false, true, true]);
    assert_eq!(page(&view).1[1].hint_key, Some("orgSetActionsOff"));

    window.reply_with("knox/orgSettingsSet", |_, _| anyhow::bail!("settings.json is read-only"));
    view.toggle_org_setting(Field::Enabled);
    settle().await;
    assert_eq!(field(&view, Field::Enabled).control, Control::Switch(false), "it goes back");
    assert_eq!(page(&view).0, [(BannerKind::Error, "settings.json is read-only".into())]);
}

/// ORG-170.
#[tokio::test(start_paused = true)]
async fn actions_are_commands_and_pause_is_not() {
    let (window, view) = settings(|_| {}).await;
    window.reply("org/action", json!({ "ok": true }));
    use Command::*;
    for command in [OpenDepartment, SetGoal, BuildFromPrd, Continue, StandDown, ExportBundle, ImportBundle] {
        view.press_org_setting(Action::Run(command));
        settle().await;
    }
    let ids = [
        "workbench.action.knox.openDepartment",
        "knox.org.setGoal",
        "knox.org.buildFromPrd",
        "knox.org.continue",
        "knox.org.standDown",
        "knox.team.export",
        "knox.team.import",
    ];
    assert_eq!(window.commands(), ids);
    view.press_org_setting(Action::Pause);
    settle().await;
    assert_eq!(actions(&window), [json!({ "action": "pause", "epicId": null })]);
    window.reply("org/action", json!({ "ok": false, "error": "no epic" }));
    view.press_org_setting(Action::Pause);
    settle().await;
    assert!(page(&view).0[0].1.contains("no epic"));
}

/// ORG-170.
#[tokio::test(start_paused = true)]
async fn edits_run_one_after_another() {
    let (window, view) = settings(|_| {}).await;
    window.reply_with("org/configSet", |window, _| {
        let mut config = config();
        config["file"]["hash"] = json!(format!("h{}", window.sent("org/configSet").len() + 1));
        Ok(json!({ "ok": true, "config": config }))
    });
    view.type_org_setting(Field::SeatsInFlight, "4");
    view.enter_org_setting(Field::SeatsInFlight);
    // The keyboard leaves after Enter.
    view.leave_org_setting(Field::SeatsInFlight);
    view.remove_org_entry(Field::RiskyPaths, 0);
    view.type_org_setting(Field::RiskyPaths, " src/auth/** ");
    view.leave_org_setting(Field::RiskyPaths);
    view.enter_org_setting(Field::RiskyPaths);
    settle().await;
    let edit = |hash: &str, op: Value| json!({ "hash": hash, "ops": [op] });
    assert_eq!(
        window.sent("org/configSet"),
        [
            edit("h1", set(json!(["headcount", "seatsInFlight"]), json!(4))),
            edit("h2", unset(json!(["riskyPaths", 0]))),
            edit("h3", json!({ "op": "add", "path": ["riskyPaths"], "value": "src/auth/**" })),
        ]
    );
    assert_eq!(view.store.read(|state| state.org.settings.text(Field::RiskyPaths)), "");
    view.type_org_setting(Field::RiskyPaths, "  ");
    view.enter_org_setting(Field::RiskyPaths);
    settle().await;
    assert_eq!(edits(&window).len(), 3, "nothing to add");
}

/// ORG-170.
#[tokio::test(start_paused = true)]
async fn a_refused_edit_keeps_what_was_typed() {
    let (window, view) = settings(|_| {}).await;
    window.reply("org/configSet", json!({ "ok": false, "error": "headcount: too many" }));
    view.type_org_setting(Field::SeatsInFlight, "99");
    view.leave_org_setting(Field::SeatsInFlight);
    settle().await;
    let row = field(&view, Field::SeatsInFlight);
    assert_eq!(row.error, Some("headcount: too many".into()));
    assert_eq!(row.control, Control::Input { text: "99".into(), placeholder: None, is_numeric: true });
    assert_eq!(page(&view).0, [], "the reason shows once");
    view.leave_org_setting(Field::SeatsInFlight);
    settle().await;
    assert_eq!(edits(&window).len(), 2, "it can be tried again");

    view.toggle_org_item(&Item::Seat(0));
    view.choose_org_setting(Field::Seat(0, SeatField::Tier), "top");
    settle().await;
    assert!(field(&view, Field::Seat(0, SeatField::Tier)).error.is_some());
    view.toggle_org_item(&Item::Seat(0));
    assert_eq!(page(&view).0, [(BannerKind::Error, "headcount: too many".into())], "at the top when its field does not show");

    view.type_org_setting(Field::Worktrees, "many");
    view.leave_org_setting(Field::Worktrees);
    view.type_org_setting(Field::EpicTokens, "");
    view.leave_org_setting(Field::EpicTokens);
    view.type_org_setting(Field::Setup, "npm run code");
    settle().await;
    assert_eq!(edits(&window)[3..], [json!([set(json!(["headcount", "worktrees"]), json!("many"))]), json!([unset(json!(["budget", "epicTokens"]))])]);
    assert_eq!(view.store.read(|state| state.org.settings.text(Field::Setup)), "npm run code", "not saved, and not lost");
    view.type_org_setting(Field::Setup, " ");
    view.leave_org_setting(Field::Setup);
    assert_eq!(view.store.read(|state| state.org.settings.text(Field::Setup)), "", "the saved text again");
}

/// ORG-170.
#[tokio::test(start_paused = true)]
async fn rows_are_edited_and_a_removal_takes_two_clicks() {
    let (window, view) = settings(|_| {}).await;
    window.reply("org/configSet", json!({ "ok": true, "config": config() }));
    view.toggle_org_item(&Item::Seat(1));
    view.choose_org_setting(Field::Seat(1, SeatField::Holder), "human");
    view.choose_org_setting(Field::Seat(1, SeatField::Holder), "agent");
    view.toggle_org_setting(Field::Seat(1, SeatField::OnDemand));
    view.type_org_setting(Field::Seat(1, SeatField::Count), "3");
    settle().await;
    let remove = Action::Remove(Rows::Seats, 1);
    view.press_org_setting(remove.clone());
    settle().await;
    let seat = |field: &str| json!(["seats", 1, field]);
    let before =
        [json!([set(seat("holder"), json!("human"))]), json!([unset(seat("holder")), unset(seat("slaHours"))]), json!([set(seat("onDemand"), json!(true))])];
    assert_eq!(edits(&window), before);
    assert_eq!(button(&view, &remove).unwrap().look, Look::Danger);
    view.press_org_setting(remove);
    settle().await;
    assert_eq!(edits(&window)[3..], [json!([unset(json!(["seats", 1]))])]);
    // The next seat has this place now, and starts closed and without the count of the other one.
    assert_eq!(view.store.read(|state| (state.org.settings.text(Field::Seat(1, SeatField::Count)), state.org.settings.open.len())), ("2".into(), 0));

    view.toggle_org_item(&Item::Team(0));
    let Control::Select { choices, value, .. } = field(&view, Field::Team(0, TeamField::Lead)).control else { panic!() };
    assert_eq!((choices.iter().map(|choice| choice.value.as_str()).collect::<Vec<_>>(), value.as_str()), (vec!["", "tech-lead"], "tech-lead"));
    view.press_org_setting(Action::Reset(Rows::Teams));
    view.press_org_setting(Action::Remove(Rows::Teams, 0));
    view.press_org_setting(Action::Reset(Rows::Teams));
    settle().await;
    assert_eq!(edits(&window).len(), 4, "another button takes the first click back");
    assert_eq!(button(&view, &Action::Reset(Rows::Seats)), None, "they are those of the preset");
}

#[tokio::test(start_paused = true)]
async fn rows_are_added() {
    let (window, view) = settings(|_| {}).await;
    window.reply("org/configSet", json!({ "ok": true, "config": config() }));
    view.press_org_setting(Action::Add(Rows::Teams));
    view.choose_org_setting(Field::NewSeat(SeatField::Team), "core");
    view.press_org_setting(Action::Add(Rows::Seats));
    settle().await;
    assert_eq!(edits(&window).len(), 0, "a team needs an id, and a seat a role");
    view.type_org_setting(Field::NewTeam(TeamField::Id), " web ");
    view.enter_org_setting(Field::NewTeam(TeamField::Id));
    view.choose_org_setting(Field::NewSeat(SeatField::Charter), "engineer");
    view.press_org_setting(Action::Add(Rows::Seats));
    settle().await;
    let add = |path: &str, value: Value| json!([{ "op": "add", "path": [path], "value": value }]);
    assert_eq!(
        edits(&window),
        [add("teams", json!({ "id": "web", "name": "web", "owns": [] })), add("seats", json!({ "charter": "engineer", "team": "core" }))]
    );
    assert_eq!(view.store.read(|state| state.org.settings.text(Field::NewSeat(SeatField::Charter))), "");
}

#[tokio::test(start_paused = true)]
async fn models_that_are_not_set_up_are_marked() {
    let (window, view) = settings(|_| {}).await;
    let entry = |view: &Controller| match field(view, Field::TierModels("mid")).control {
        Control::List { entries, adder } => (entries[0].1.is_some(), *adder),
        control => panic!("{control:?}"),
    };
    assert!(!entry(&view).0, "nothing is known of the models yet");
    view.use_config(json!({ "models": [{ "title": "Fast", "provider": "ollama", "model": "fast" }] }));
    let (is_marked, adder) = entry(&view);
    let Control::Select { choices, is_enabled, .. } = adder else { panic!() };
    assert_eq!((is_marked, choices.len(), is_enabled), (true, 2, true));
    window.reply("org/configSet", json!({ "ok": true, "config": config() }));
    view.choose_org_setting(Field::TierModels("mid"), "Fast");
    view.choose_org_setting(Field::RoleModel("qa"), "Fast");
    view.choose_org_setting(Field::RoleModel("qa"), "");
    settle().await;
    let pin = json!(["models", "pins", "qa"]);
    let expected = [json!([{ "op": "add", "path": ["models", "mid"], "value": "Fast" }]), json!([set(pin.clone(), json!("Fast"))]), json!([unset(pin)])];
    assert_eq!(edits(&window), expected);
}

/// ORG-170.
#[tokio::test(start_paused = true)]
async fn a_role_is_copied_to_the_workspace_first() {
    let (window, view) = settings(|_| {}).await;
    window.reply("org/charterCustomize", json!({ "ok": true, "uri": "file:///w/engineer.md", "config": config() }));
    for role in ["engineer", "tech-lead"] {
        view.toggle_org_item(&Item::Role(role.into()));
    }
    let customize = |role: &str| Action::CustomizeRole(role.into());
    assert_eq!(button(&view, &customize("tech-lead")), None, "it is there");
    assert!(button(&view, &Action::OpenFile("file:///w/tech-lead.md".into())).is_some());
    assert!(button(&view, &customize("engineer")).is_some());
    view.press_org_setting(customize("engineer"));
    settle().await;
    assert_eq!(window.sent("org/charterCustomize"), [json!({ "name": "engineer" })]);
    window.reply("org/charterCustomize", json!({ "ok": false, "error": "it exists" }));
    view.press_org_setting(customize("engineer"));
    settle().await;
    assert_eq!(page(&view).0, [(BannerKind::Error, "it exists".into())]);
}

/// ORG-170.
#[tokio::test(start_paused = true)]
async fn the_export_says_where_the_file_is() {
    let (window, view) = settings(|_| {}).await;
    window.reply("org/auditExport", json!({ "Ok": { "path": "/g/export.json", "events": 12 } }));
    view.press_org_setting(Action::ExportAudit);
    settle().await;
    let (kind, notice) = page(&view).0.remove(0);
    assert!(kind == BannerKind::Notice && notice.contains("/g/export.json") && notice.contains("12"), "{notice}");
    window.reply("org/auditExport", json!({ "Err": "the disk is full" }));
    view.choose_org_setting(Field::AuditRange, "7");
    view.press_org_setting(Action::ExportAudit);
    settle().await;
    let sent = window.sent("org/auditExport");
    assert_eq!((&sent[0]["from"], sent[1]["from"].is_i64()), (&Value::Null, true));
    assert_eq!(page(&view).0, [(BannerKind::Error, "the disk is full".into())]);
}

/// ORG-170.
#[tokio::test(start_paused = true)]
async fn problems_of_the_file_and_the_folder_show() {
    let (_, broken) = settings(|config| (config["errors"], config["problem"]) = (json!(["seats: no release seat"]), json!("not a git repository"))).await;
    let banners = page(&broken).0;
    assert_eq!(banners[0], (BannerKind::Warning, "not a git repository".into()));
    assert!(banners[1].0 == BannerKind::Error && banners[1].1.ends_with("\nseats: no release seat"), "{banners:?}");
    let (_, none) = settings(|config| config["workspace"] = Value::Null).await;
    let (banners, cards) = page(&none);
    assert_eq!((banners.len(), banners[0].0, cards.iter().any(|card| card.id == CardId::Seats)), (1, BannerKind::Warning, false));
    field(&none, Field::Enabled);
}

#[tokio::test(start_paused = true)]
async fn a_preset_of_the_file_counts_before_the_setting() {
    let (window, view) = settings(|config| config["filePreset"] = json!("rust")).await;
    window.reply("org/configSet", json!({ "ok": true, "config": config() }));
    assert!(matches!(field(&view, Field::Preset).control, Control::Select { is_enabled: false, .. }));
    view.press_org_setting(Action::UnpinPreset);
    settle().await;
    assert_eq!(edits(&window), [json!([unset(json!(["preset"]))])]);
    assert!(matches!(field(&view, Field::Preset).control, Control::Select { is_enabled: true, .. }));
}

#[tokio::test(start_paused = true)]
async fn the_file_can_be_created() {
    let (window, view) = settings(|config| config["file"]["exists"] = json!(false)).await;
    window.reply("org/configSet", json!({ "ok": true, "config": config() }));
    assert!(button(&view, &Action::CreateFile).is_some());
    view.press_org_setting(Action::CreateFile);
    settle().await;
    assert_eq!((edits(&window), button(&view, &Action::CreateFile)), (vec![json!([])], None));
}

/// Updates come every few seconds while the Department works.
#[tokio::test(start_paused = true)]
async fn an_update_draws_only_what_changed() {
    let (window, view) = settings(|_| {}).await;
    let update = async || {
        window.forget_sent();
        let changes = view.store.changes();
        window.send(&UiEvent::OrgUpdate(OrgUpdate::default()));
        settle().await;
        (changes.has_changed().unwrap(), window.sent("org/config").len())
    };
    assert_eq!(update().await, (false, 0));
    let mut other = board();
    other["paused"] = json!(true);
    window.reply("org/board", other);
    assert_eq!(update().await, (true, 0));
    assert!(button(&view, &Action::Resume).is_some());
    window.reply("knox/orgSettings", host(false));
    assert_eq!(update().await, (true, 1), "a setting was changed elsewhere");
    window.reply_with("org/board", |_, _| anyhow::bail!("busy"));
    assert_eq!(update().await, (false, 0));
}

#[tokio::test(start_paused = true)]
async fn the_settings_say_when_they_cannot_be_loaded() {
    let window = Window::new("file:///w");
    let view = window.open(Some(Route::Config)).await;
    assert_eq!(view.store.read(State::org_settings_page), Page::Empty);
    view.set_settings_tab(SettingsTab::Department);
    settle().await;
    assert_eq!(view.store.read(State::org_settings_page), Page::Failed(crate::text::Text::key("orgSetLoadFailed")));
}
