// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use gpui::{TestAppContext, px, size};
use knox_types::protocol::oauth::{OAuthErrorKind, OAuthState, OAuthStatus};
use knox_view::models::add::Field;
use knox_view::state::models::{CatalogModel, CatalogProvider};
use knox_view::state::settings::SettingsTab;
use knox_view::state::{Route, State};
use serde_json::{Value, json};

use crate::testing::{Node, Stage};

macro_rules! parse {
    ($($json:tt)*) => { serde_json::from_value(json!($($json)*)).expect("a fixture") };
}

fn model(id: &str, title: &str, category: &str) -> CatalogModel {
    CatalogModel {
        title: title.into(),
        model: id.into(),
        category: Some(category.into()),
        context_length: 200_000,
        supports_tools: true,
        ..CatalogModel::default()
    }
}

fn buttons(stage: &mut Stage, name: &str) -> Vec<Node> {
    stage.nodes().into_iter().filter(|node| node.role == "Button" && node.label == name).collect()
}

fn page(stage: &mut Stage, path: &str) {
    stage.controller.store.update(|state| state.navigate(path, false));
    stage.wait(10);
    stage.draw();
}

#[gpui::test]
fn the_statistics_are_at_the_provider(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    page(&mut stage, "/stats");
    assert!(stage.shows("Token usage and billing are tracked by KnoxStudio"));
    assert!(!stage.nodes().iter().any(|node| node.role.contains("Table")));
    stage.click("Back to Chat");
    assert_eq!(stage.state(|state| state.route), Route::Chat);
}

#[gpui::test]
fn what_stops_knox_comes_first(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| state.route = Route::ConfigError);
    assert!(stage.shows("No configuration errors found."));
    stage.update(|state| state.settings.errors = parse!([{ "fatal": false, "message": "no key" }, { "fatal": true, "message": "not a list" }]));
    let alerts: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "Alert").map(|node| node.label).collect();
    assert_eq!(alerts, ["Fatal Error: not a list", "Warning: no key"]);
}

#[gpui::test]
fn a_model_from_the_list_is_added(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.cx.simulate_resize(size(px(400.), px(2000.)));
    page(&mut stage, "/addModel");
    for provider in ["KnoxStudio", "OpenRouter", "OpenAI", "Anthropic"] {
        assert_eq!(buttons(&mut stage, provider).len(), 1, "{provider}");
    }
    stage.click("Visit our setup overview docs");
    assert_eq!(stage.shell.links.borrow().as_slice(), ["https://knoxos.com/docs"]);
    stage.click("Select specific model");
    assert!(stage.shows("GPT-6.1 Sol") && stage.shows("GPT-6 Luna") && !stage.shows("Autodetect"));
    stage.host.reply("config/addModel", json!("GPT-6 Luna"));
    stage.click("GPT-6 Luna");
    let sent = stage.host.sent("config/addModel");
    assert_eq!((sent.len(), sent[0]["model"]["model"].as_str(), sent[0]["model"]["provider"].as_str()), (1, Some("gpt-6-luna"), Some("openai")));
    assert_eq!(stage.state(|state| state.route), Route::Chat);
}

/// What measures the width of a page is not a part of what it scrolls.
#[gpui::test]
fn a_page_that_fits_does_not_scroll(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    page(&mut stage, "/addModel");
    let end = |stage: &mut Stage, height: f32| {
        stage.resize(900., height);
        stage.draw();
        let link = stage.nodes().into_iter().find(|node| node.label == "Visit our setup overview docs").expect("the link").bounds;
        stage.cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(450.), px(150.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-500.))),
            ..Default::default()
        });
        stage.draw();
        link.top() - stage.nodes().into_iter().find(|node| node.label == "Visit our setup overview docs").expect("the link").bounds.top()
    };
    assert_eq!(end(&mut stage, 900.), px(0.));
    assert!(end(&mut stage, 300.) > px(100.));
}

#[gpui::test]
fn a_key_is_never_shown_and_stays_with_its_provider(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.cx.simulate_resize(size(px(400.), px(2000.)));
    page(&mut stage, "/addModel");
    stage.click("OpenAI");
    assert_eq!(stage.state(|state| (state.route, state.provider_name.clone())), (Route::AddModelProvider, Some("openai".into())));
    assert!(stage.nodes().iter().any(|node| node.label == "GPT-6 Luna" && node.is_disabled), "a model needs a key first");
    let field = stage.nodes().into_iter().find(|node| node.role.contains("TextInput") || node.role.contains("PasswordInput")).expect("a field");
    stage.click_at(field.bounds.center());
    stage.cx.simulate_input("sk-fixture-1234");
    stage.settle();
    assert_eq!(stage.state(|state| state.models.add.draft.get(&Field::ApiKey).cloned()), Some("sk-fixture-1234".into()));
    assert!(!stage.shows("fixture-1234"), "nothing says the key");
    assert!(!stage.nodes().iter().any(|node| node.label == "GPT-6 Luna" && node.is_disabled));

    // The key of one provider must not go to another one.
    stage.click("Add New Model");
    stage.click("Anthropic");
    assert_eq!(stage.state(|state| state.models.add.draft.len()), 0);
    let (sonnet, field) = (
        |node: &Node| node.label == "Claude Sonnet 5.5" && node.is_disabled,
        stage.nodes().into_iter().find(|node| node.role.contains("Input")).expect("a field"),
    );
    assert!(stage.nodes().iter().any(sonnet));
    stage.click_at(field.bounds.center());
    stage.cx.simulate_input("sk-other");
    stage.settle();
    stage.click("Advanced (optional)");
    let context = stage.nodes().into_iter().find(|node| node.role.contains("TextInput") && node.label == "Context Length").expect("a number");
    assert_eq!(context.value, "100000", "what it is without a change");
    stage.host.reply("config/addModel", json!("Claude Sonnet 5.5"));
    let card = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label == "Claude Sonnet 5.5").expect("a card");
    stage.click_at(card.bounds.center());
    let sent = stage.host.sent("config/addModel");
    assert_eq!((sent[0]["model"]["apiKey"].as_str(), sent[0]["model"]["provider"].as_str()), (Some("sk-other"), Some("anthropic")));
    assert_eq!(stage.state(|state| state.models.add.draft.len()), 0, "the key is in the configuration now");
}

fn router(state: &mut State, status: Value) {
    state.models.open_router_oauth = Some(serde_json::from_value(status).expect("a status"));
}

#[gpui::test]
fn signing_in_to_open_router(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Config));
    let models = vec![model("fixture/one", "Fixture One", "Fixture"), model("fixture/two", "Fixture Two", "Fixture")];
    stage.update(|state| {
        state.settings.tab = SettingsTab::Models;
        state.models.knox_chat.models = vec![model("knox/knox-studio", "Knox Studio", "KnoxStudio")];
        state.models.open_router.models = models;
    });
    // One account has nothing to do with the other.
    assert!(stage.shows("Sign in with KnoxStudio") && !stage.shows("Sign in with OpenRouter"));
    stage.click("OpenRouter");
    assert_eq!(stage.state(|state| state.models.add.provider), CatalogProvider::OpenRouter);
    assert!(stage.shows("Sign in with OpenRouter") && !stage.shows("Sign in with KnoxStudio") && stage.shows("Fixture One"));
    assert!(buttons(&mut stage, "Connect")[0].is_disabled);
    stage.click("Sign in with OpenRouter");
    assert_eq!(stage.host.sent("openrouter/oauth/start").len(), 1);

    stage.update(|state| state.models.open_router_oauth = Some(OAuthStatus { state: OAuthState::WaitingForConsent, error: None, account: None }));
    assert_eq!(stage.find("Waiting for browser…").role, "Status");
    stage.click("Cancel");
    assert_eq!(stage.host.sent("openrouter/oauth/cancel").len(), 1);
    stage.update(|state| state.models.open_router_oauth = Some(OAuthStatus { state: OAuthState::Failed, error: Some(OAuthErrorKind::Denied), account: None }));
    assert!(stage.nodes().iter().any(|node| node.role == "Alert" && node.label.contains("denied")));

    stage.update(|state| router(state, json!({ "state": "success", "account": { "label": "KnoxCoder", "keyHash": "deadbeef", "connectedAt": 1 } })));
    assert!(stage.shows("Connected as KnoxCoder"));
    stage.click("Manage key");
    assert_eq!(stage.shell.links.borrow().as_slice(), ["https://openrouter.ai/keys/deadbeef"]);
    stage.host.reply("config/addModel", json!("Fixture One"));
    let connect = buttons(&mut stage, "Connect").remove(0);
    assert!(!connect.is_disabled);
    stage.click_at(connect.bounds.center());
    let sent = stage.host.sent("config/addModel");
    assert_eq!((sent[0]["model"]["provider"].as_str(), sent[0]["model"].get("apiKey")), (Some("openrouter"), None));
    // The page stays, and what is there cannot be added again.
    assert_eq!(
        stage.state(|state| (state.route, state.settings.tab, state.models.add.provider)),
        (Route::Config, SettingsTab::Models, CatalogProvider::OpenRouter)
    );
    assert!(stage.nodes().iter().any(|node| node.role == "ListBoxOption" && node.label.contains("Fixture One") && node.label.contains("Already connected")));
    stage.click("Sign out");
    assert_eq!(stage.host.sent("openrouter/oauth/signOut").len(), 1);
}

#[gpui::test]
fn a_long_catalog_is_searched_and_used_with_the_keyboard(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, Some(Route::Config));
    stage.update(|state| {
        state.settings.tab = SettingsTab::Models;
        state.models.knox_oauth = Some(parse!({ "state": "success", "account": { "userId": 1, "username": "fixture", "tokenId": 1, "connectedAt": 1 } }));
        let mut models: Vec<_> = (0..500).map(|index| model(&format!("fixture/{index}"), &format!("Fixture {index}"), "Fixture")).collect();
        models.push(CatalogModel { category: None, ..model("deep/flash", "Deep Flash", "") });
        models.push(model("deep/large", "Deep Large", "Deep"));
        state.models.knox_chat.models = models;
        state.models.models = parse!([{ "title": "Deep Large", "provider": "knoxchat", "model": "deep/large" }]);
    });
    let rows = |stage: &mut Stage| stage.nodes().into_iter().filter(|node| node.role == "ListBoxOption").collect::<Vec<_>>();
    assert!((3..40).contains(&rows(&mut stage).len()));
    stage.click("Search...");
    stage.cx.simulate_input("deep");
    stage.settle();
    let found: Vec<_> = rows(&mut stage).into_iter().map(|row| row.label).collect();
    assert_eq!(found, ["Deep Large, tools, Already connected", "Deep Flash, tools"]);
    assert!(stage.shows("Other Models"));
    // Enter goes on to the list.
    stage.press("enter down");
    assert_eq!(stage.state(|state| state.models.add.selected.clone()), Some("deep/large".into()));
    stage.press("enter");
    assert!(stage.host.sent("config/addModel").is_empty(), "it is connected");
    stage.host.reply("config/addModel", json!("Deep Flash"));
    stage.press("down enter");
    assert_eq!(stage.host.sent("config/addModel")[0]["model"]["model"], "deep/flash");
    stage.click("deep");
    stage.press("escape");
    assert!(rows(&mut stage).len() > 2, "Escape clears the search");
    stage.cx.simulate_input("nothing like it");
    stage.settle();
    assert!(stage.shows("No matching model IDs found"));
    stage.update(|state| state.models.knox_chat.models.clear());
    assert!(stage.shows("Can not load models"));
}

fn pending(selected: &[bool]) -> Value {
    let file =
        |(index, selected): (usize, &bool)| json!({ "filepath": format!("file:///tmp/knox-fixture/src/{index}.rs"), "numDiffs": 2, "selected": selected });
    selected.iter().enumerate().map(file).collect()
}

#[gpui::test]
fn edits_of_several_files_are_kept_or_rejected(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.host.reply("batch/getPendingFiles", pending(&[false, false, false]));
    stage.view.read_with(stage.cx, |view, _| view.controller().show_page(Route::BatchDiff));
    stage.wait(10);
    stage.draw();
    assert!(stage.shows("3 Files, 6 changes") && stage.shows("0/3 selected"));
    assert_eq!((buttons(&mut stage, "Accept All").len(), buttons(&mut stage, "Reject All").len()), (1, 1));

    let file = |stage: &mut Stage, name: &str| stage.nodes().into_iter().find(|node| node.role == "CheckBox" && node.label.starts_with(name)).expect("a file");
    let place = file(&mut stage, "1.rs").bounds.center();
    stage.click_at(place);
    assert_eq!((file(&mut stage, "1.rs").is_on, stage.shows("1/3 selected")), (Some(true), true));
    stage.press("down space");
    assert_eq!(file(&mut stage, "2.rs").is_on, Some(true), "with the keyboard");
    stage.host.reply("batch/acceptSelected", json!({ "success": true }));
    stage.click("Accept selected");
    let sent = stage.host.sent("batch/acceptSelected");
    assert_eq!(sent[0]["fileUris"], json!(["file:///tmp/knox-fixture/src/1.rs", "file:///tmp/knox-fixture/src/2.rs"]));

    // The commands of the editor never take more than what is selected.
    stage.host.reply("batch/rejectSelected", json!({ "success": true }));
    stage.click("Deselect all");
    stage.view.update(stage.cx, |view, cx| view.settle_selected_files(false, cx));
    stage.settle();
    assert!(stage.host.sent("batch/rejectSelected").is_empty() && stage.host.sent("batch/rejectAll").is_empty());
    stage.click("Select All");
    stage.view.update(stage.cx, |view, cx| view.settle_selected_files(false, cx));
    stage.settle();
    assert_eq!(stage.host.sent("batch/rejectSelected")[0]["fileUris"].as_array().map(Vec::len), Some(3));

    stage.update(|state| state.panels.batch_busy = true);
    assert!(stage.find("Applying…").is_disabled);
    stage.update(|state| state.panels.pending_files.clear());
    assert!(stage.shows("No pending diffs"));
}
