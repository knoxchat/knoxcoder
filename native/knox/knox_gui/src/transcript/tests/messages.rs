// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Replies, thoughts and code, and what stands around the messages.

use knox_types::protocol::events::Hold;
use knox_types::protocol::turn::{PlannedRecipe, RecipeDecision, RecipeFilePrompt, RecipePlan, RecipeRef, RecipeSlotPrompt};
use knox_types::{ChatRole, ModelDescription, PermissionMode};
use knox_view::state::recipes::{RecipeSource, TurnRecipe};
use knox_view::state::{AttachedContext, Overlay};
use knox_view::stream_error::StreamError;
use serde_json::json;

use super::*;
use crate::testing::item;

/// A picture of one pixel.
const PIXEL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

#[gpui::test]
fn a_reply_that_has_not_begun(cx: &mut TestAppContext) {
    let mut stage = chat(cx, vec![user("u", "hi"), reply("a", "")]);
    stage.update(|state| (state.chat.is_streaming, state.models.thinking_placeholder) = (true, true));
    let status = |stage: &mut Stage| nodes(stage).into_iter().filter(|node| node.role == "Status").map(|node| node.label).collect::<Vec<_>>();
    assert_eq!(status(&mut stage), ["Thinking"]);
    assert!(!stage.shows("Copy"), "there is nothing to copy");
    // The thoughts are closed as soon as a tool is called.
    let steps = lines("step", 16);
    let write = call("t", "builtin_edit_file", json!({ "filepath": "src/main.rs" }), ToolStatus::Generating, "");
    let thinking = HistoryItem { thinking: Some(steps), thinking_active: true, ..with("a", "", vec![write]) };
    show(&mut stage, vec![user("u", "hi"), thinking]);
    assert!(status(&mut stage).is_empty());
    assert_eq!(stage.find("Thinking").role, "Button");
    assert!(!stage.shows("step 1"));
    assert!(stage.shows("Edit File"));
}

#[gpui::test]
fn thoughts_open_and_grow(cx: &mut TestAppContext) {
    let thinking = |text: &str| HistoryItem { thinking: Some(text.into()), thinking_active: true, thinking_collapsed: Some(false), ..reply("a", "") };
    let mut stage = chat(cx, vec![user("u", "go"), thinking("plan\n```ts\nconst x = 1;\n```")]);
    stage.update(|state| state.chat.is_streaming = true);
    assert!(stage.shows("plan") && stage.shows("const x = 1;"));
    assert!(named(&mut stage, "Button").contains(&"Insert".into()), "code in thoughts has its buttons");
    show(&mut stage, vec![user("u", "go"), thinking("plan, then more")]);
    assert!(stage.shows("plan, then more"));
    // The body stays at its end while it grows, until the user goes up in it.
    show(&mut stage, vec![user("u", "go"), thinking(&paragraphs("step", 30))]);
    stage.draw();
    let head = stage.find("Thinking").bounds;
    let last = place(&mut stage, "step 29");
    assert!(last.bottom() - head.bottom() < px(100.), "{last:?} below {head:?}");
    let position = point(px(200.), head.bottom() + px(30.));
    stage.cx.simulate_event(ScrollEvent { position, delta: ScrollDelta::Pixels(point(px(0.), px(60.))), ..ScrollEvent::default() });
    stage.draw();
    let seen = place(&mut stage, "step 20");
    assert!(seen.top() > last.top() - px(29. * 30.));
    show(&mut stage, vec![user("u", "go"), thinking(&paragraphs("step", 40))]);
    assert_eq!(place(&mut stage, "step 20").top(), seen.top());
    // Enter and Space close it.
    press(&mut stage, "Button", "Thinking");
    assert!(!stage.shows("step 20"));
    stage.press("enter");
    assert!(stage.shows("step 20"));
    stage.press("space");
    assert!(!stage.shows("step 20"));
}

#[gpui::test]
fn thoughts_say_how_long_they_took(cx: &mut TestAppContext) {
    let done = HistoryItem { thinking: Some("plan".into()), thinking_start_at: Some(1000), thinking_end_at: Some(5200), ..reply("a", "done") };
    let hidden = HistoryItem { redacted_thinking: Some("x".into()), ..item("h", ChatRole::Thinking, "") };
    let mut stage = chat(cx, vec![user("u", "go"), hidden.clone(), HistoryItem { id: "h2".into(), ..hidden }, done]);
    let buttons = named(&mut stage, "Button");
    assert!(buttons.iter().any(|label| label.starts_with("Thinking (4")), "{buttons:?}");
    assert_eq!(buttons.iter().filter(|label| *label == "Hidden Thinking").count(), 1, "thoughts that follow each other are named once");
    assert!(!stage.shows("plan"));
}

#[gpui::test]
fn a_reply_is_shown_without_the_markup_of_tools(cx: &mut TestAppContext) {
    let mut stage = chat(cx, vec![user("u", "go"), reply("a", "hello\n< | DSML |  calls>\nsecret")]);
    stage.update(|state| state.chat.is_streaming = true);
    assert!(stage.shows("hello") && !stage.shows("DSML") && !stage.shows("secret"));
    stream(&mut stage, "para one\n\npara **two");
    assert!(stage.shows("para two"), "bold text that is not closed yet");
    stream(&mut stage, "| col |\n| --- |\n| val");
    assert!(stage.shows("val") && !stage.shows("|"));
    // Without Markdown the source shows.
    stage.update(|state| state.settings.render_markdown = false);
    stream(&mut stage, "para **two**");
    assert!(stage.shows("para **two**"));
    let thoughts = |id: &str| HistoryItem { thinking: Some("a **plan**".into()), thinking_collapsed: Some(false), ..reply(id, "done") };
    let message = HistoryItem { thinking_collapsed: Some(false), ..item("t", ChatRole::Thinking, "an **idea**") };
    stage.update(move |state| state.chat.history.set(vec![user("u", "go"), thoughts("a"), user("u2", "more"), message, reply("b", "done")]));
    assert!(stage.shows("a **plan**") && stage.shows("an **idea**"));
}

/// Also when the reply is drawn as Markdown.
#[gpui::test]
fn pictures_open_large(cx: &mut TestAppContext) {
    let drawn = HistoryItem { images: vec![PIXEL.into(), "https://example.com/a.png".into()], ..reply("a", "here") };
    let mut stage = chat(cx, vec![user("u", "draw"), drawn]);
    assert!(stage.shows("Historical image 1") && !stage.shows("Historical image 2"), "nothing is loaded from the web");
    press(&mut stage, "Button", "Historical image 1");
    assert_eq!(named(&mut stage, "Dialog"), ["Historical image 1"]);
    stage.press("escape");
    assert!(named(&mut stage, "Dialog").is_empty());
}

#[gpui::test]
fn the_same_reply_shows_once(cx: &mut TestAppContext) {
    let read = call("t1", "builtin_read_file", json!({}), ToolStatus::Done, "");
    let again = HistoryItem { thinking: Some("why again".into()), thinking_collapsed: Some(false), ..with("a2", "same reply", vec![read]) };
    let mut stage = chat(cx, vec![user("u", "hi"), reply("a1", "same reply"), again, reply("a3", "same reply")]);
    assert_eq!(stage.nodes().iter().filter(|node| node.value == "same reply").count(), 1);
    assert!(stage.shows("why again") && stage.shows("Used Read File"));
}

#[gpui::test]
fn the_buttons_of_a_reply(cx: &mut TestAppContext) {
    let done = |id: &str, text: &str, checkpoint: &str| HistoryItem { checkpoint_id: Some(checkpoint.into()), ..reply(id, text) };
    let history = vec![user("u", "go"), done("a", "done", "cp12345678"), user("u2", "more"), done("b", "again", "cpabcdef00")];
    let mut stage = chat(cx, history);
    press(&mut stage, "Button", "Copy");
    assert_eq!(*stage.host.copied.lock().unwrap(), ["done"]);
    assert_eq!(stage.nodes().iter().filter(|node| node.label == "Copied").count(), 1);
    press(&mut stage, "Button", "Restore #cp123456 (Shift: files and memory)");
    assert_eq!(stage.host.sent("previewRestore").len(), 1);
    stage.update(|state| state.checkpoints.restoring = Some("cp12345678".into()));
    assert!(stage.find("Restoring").is_disabled);
    assert!(!stage.find("Restore #cpabcdef (Shift: files and memory)").is_disabled, "the others are free");
    press(&mut stage, "Button", "Delete");
    assert!(!stage.shows("done"));
    // While the reply streams there is nothing to press.
    show(&mut stage, vec![user("u", "go"), reply("a", "half")]);
    stage.update(|state| state.chat.is_streaming = true);
    assert!(!named(&mut stage, "Button").contains(&"Copy".into()));
}

#[gpui::test]
fn the_buttons_of_code(cx: &mut TestAppContext) {
    let mut stage = chat(cx, vec![user("u", "go"), reply("a", "```diff\n+ const name = 1;\n```")]);
    stage.host.copied.lock().unwrap().clear();
    press(&mut stage, "Button", "Apply");
    assert!(stage.host.sent("applyToFile")[0]["text"].as_str().unwrap().contains("const name = 1"));
    press(&mut stage, "Button", "Insert");
    assert!(stage.host.sent("insertAtCursor")[0]["text"].as_str().unwrap().contains("const name = 1"));
    press(&mut stage, "Button", "Copy");
    assert!(stage.host.copied.lock().unwrap()[0].contains("const name = 1"));

    show(&mut stage, vec![user("u", "go"), reply("a", "```ts src/app.ts (3-4)\nexport const x = 1;\n```\n\n```bash\nls\n```")]);
    press(&mut stage, "Button", "Apply");
    let apply = &stage.host.sent("applyToFile")[1];
    assert_eq!((&apply["filepath"], &apply["streamId"]), (&json!("src/app.ts"), &json!("a:fence:0")));
    press(&mut stage, "Button", "src/app.ts");
    assert!(named(&mut stage, "Button").contains(&"Run in Terminal".into()));
}

#[gpui::test]
fn what_becomes_of_applied_code(cx: &mut TestAppContext) {
    use knox_types::protocol::events::ApplyState;
    let mut stage = chat(cx, vec![user("u", "go"), reply("a", "```ts src/app.ts\nconst x = 1;\n```")]);
    let apply = |stage: &mut Stage, status: &str, diffs: u32| {
        let state = ApplyState { stream_id: "a:fence:0".into(), status: Some(status.into()), num_diffs: Some(diffs), ..ApplyState::default() };
        stage.update(|own| own.chat.apply_states = vec![state]);
    };
    apply(&mut stage, "streaming", 0);
    assert!(!named(&mut stage, "Button").contains(&"Apply".into()));
    apply(&mut stage, "done", 3);
    let buttons = named(&mut stage, "Button");
    let of = |name: &str| buttons.iter().find(|label| label.starts_with(name)).cloned().unwrap_or_else(|| panic!("{buttons:?}"));
    press(&mut stage, "Button", &of("Accept All"));
    assert_eq!(stage.host.sent("acceptDiff"), [json!({ "filepath": "src/app.ts", "streamId": "a:fence:0" })]);
    press(&mut stage, "Button", &of("Reject All"));
    assert_eq!(stage.host.sent("rejectDiff").len(), 1);
    // A block that was rejected can be applied again, and then says so.
    apply(&mut stage, "closed", 0);
    assert!(stage.shows("Apply"));
    press(&mut stage, "Button", "Apply");
    apply(&mut stage, "closed", 0);
    assert!(!named(&mut stage, "Button").contains(&"Apply".into()), "it says Applied for a while");
}

#[gpui::test]
fn what_stands_below_a_reply(cx: &mut TestAppContext) {
    let held = HistoryItem { hold: Some(Hold::Oracle { errors: 2 }), ..reply("a", "nearly") };
    let mut stage = chat(cx, vec![user("u", "go"), held]);
    assert!(stage.shows("Oracle still red (2)"));
    // The loop stopped a call that did the same again.
    let mut stuck = call("t", "builtin_read_file", json!({}), ToolStatus::Errored, "again");
    stuck.output_items[0].description = Some("doom-loop".into());
    show(&mut stage, vec![user("u", "go"), with("a", "", vec![stuck])]);
    assert!(stage.shows("Repeated identical or failing tool calls"));
    press(&mut stage, "Button", "Change strategy");
    assert_eq!(stage.state(|state| state.chat.history.iter().filter(|item| item.role == ChatRole::User).count()), 2);
}

#[gpui::test]
fn the_context_of_a_question(cx: &mut TestAppContext) {
    let context = |name: &str, hidden| AttachedContext { name: name.into(), content: "the text".into(), hidden, ..AttachedContext::default() };
    let question = HistoryItem { context_items: vec![context("a.ts", false), context("secret", true)], ..user("u", "why") };
    let mut stage = chat(cx, vec![question, reply("a", "so")]);
    let buttons = named(&mut stage, "Button");
    let head = buttons.iter().find(|label| label.contains('1') && label.to_lowercase().contains("context")).unwrap_or_else(|| panic!("{buttons:?}")).clone();
    assert!(!stage.shows("a.ts"));
    press(&mut stage, "Button", &head);
    assert!(stage.shows("a.ts") && !stage.shows("secret"));
}

#[gpui::test]
fn the_notices(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| {
        state.chat.permission_mode = PermissionMode::FullAuto;
        (state.chat.is_loading, state.chat.is_large) = (true, true);
        state.chat.permission_notice_dismissed = false;
        state.chat.memory_notice_dismissed = true;
        state.models.models.clear();
    });
    assert!(named(&mut stage, "Status").iter().any(|label| label.contains("Loading")));
    assert!(stage.shows("This chat is very large"));
    press(&mut stage, "Button", "Hide");
    assert!(!stage.shows("This chat is very large"));
    let count = |stage: &mut Stage| named(stage, "Status").len();
    let before = count(&mut stage);
    press(&mut stage, "Button", "Switch to Edits");
    assert_eq!(stage.state(|state| state.chat.permission_mode), PermissionMode::AcceptEdits);
    assert_eq!(count(&mut stage), before - 1);
    press(&mut stage, "Button", "Add Model");
    assert!(!stage.host.commands().is_empty() || stage.state(|state| state.overlay.is_some() || state.route != knox_view::state::Route::Chat));
}

#[gpui::test]
fn an_error_can_be_closed_and_tried_again(cx: &mut TestAppContext) {
    let broken = HistoryItem { error: Some("overloaded".into()), ..reply("a", "half") };
    let mut stage = chat(cx, vec![user("u", "go"), broken]);
    assert_eq!(named(&mut stage, "Alert").len(), 1);
    assert!(stage.shows("overloaded") && !stage.shows("half"));
    press(&mut stage, "Button", "Collapse");
    assert!(!stage.shows("overloaded") && stage.shows("half"), "the reply stays without the error");

    let fail = |state: &mut knox_view::State| {
        state.models.models = ["One", "Two"].map(|title| ModelDescription { title: title.into(), ..ModelDescription::default() }).into();
        state.chat.stream_error = Some(StreamError::in_chat("429 Too many requests", state));
    };
    stage.update(fail);
    assert_eq!(named(&mut stage, "Dialog").len(), 1);
    assert!(stage.shows("Too many requests"));
    press(&mut stage, "Button", "Copy diagnostic");
    assert!(stage.host.copied.lock().unwrap().last().unwrap().contains("Too many requests"));
    press(&mut stage, "Button", "Switch model");
    assert_eq!(stage.state(|state| (state.overlay, state.chat.stream_error.is_some())), (Some(Overlay::Models), false));
    stage.update(fail);
    press(&mut stage, "Button", "Retry");
    assert!(!stage.shows("Too many requests"));
}

fn recipe(change: impl FnOnce(&mut RecipeDecision)) -> TurnRecipe {
    let used = RecipeRef { id: "r1".into(), title: "Create Button".into(), uses: 1, ..RecipeRef::default() };
    let mut decision = RecipeDecision { mode: "adapt".into(), recipe: Some(used), preview: Some("1 file(s), +1 -0".into()), ..RecipeDecision::default() };
    change(&mut decision);
    let mut recipe = TurnRecipe::new(decision, RecipeSource::Turn);
    recipe.awaiting_choice = true;
    recipe
}

#[gpui::test]
fn a_recipe_asks_before_it_writes(cx: &mut TestAppContext) {
    let mut stage = chat(cx, vec![user("u", "add a button")]);
    let file = |path: &str, extra| RecipeFilePrompt { path: path.into(), action: "create".into(), extra };
    let step = |id: &str, title: &str| PlannedRecipe { id: id.into(), title: title.into(), ..PlannedRecipe::default() };
    stage.update(|state| {
        state.recipes.current = Some(recipe(|decision| {
            decision.files = Some(vec![file("src/Button.tsx", None), file("src/Extra.ts", Some(true))]);
            decision.compose = Some(RecipePlan { recipes: vec![step("r1", "Create Button"), step("r2", "Add test")], ..RecipePlan::default() });
            decision.slots = Some(vec![RecipeSlotPrompt { name: "label".into(), ..RecipeSlotPrompt::default() }]);
        }));
    });
    assert!(named(&mut stage, "Group").iter().any(|label| label.contains("2 recipes")));
    let files: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "CheckBox").map(|node| (node.label, node.is_on)).collect();
    assert_eq!(files, [("src/Button.tsx".into(), Some(true)), ("src/Extra.ts (new, needs approval)".into(), Some(false))]);
    press(&mut stage, "CheckBox", "src/Extra.ts (new, needs approval)");
    assert_eq!(stage.state(|state| state.recipes.current.as_ref().unwrap().included.len()), 2);
    assert!(stage.find("Apply").is_disabled, "a value is missing");
    press(&mut stage, "TextInput", "label");
    stage.cx.simulate_input("Save");
    stage.draw();
    assert!(!stage.find("Apply").is_disabled);

    // Nothing is said of a turn without a recipe.
    stage.update(|state| {
        let decision = RecipeDecision { mode: "generate".into(), ..RecipeDecision::default() };
        state.recipes.current = Some(TurnRecipe::new(decision, RecipeSource::Turn));
    });
    assert!(!stage.shows("ecipe"));
}

/// Nothing can be pressed or typed into without one.
#[gpui::test]
fn everything_has_a_name(cx: &mut TestAppContext) {
    let mut waiting = call("c1", "builtin_run_terminal_command", json!({ "command": "make test" }), ToolStatus::Generated, "");
    waiting.awaiting_approval = true;
    let read = call("c2", "builtin_read_file", json!({ "filepath": "a.ts" }), ToolStatus::Done, "text");
    let code = "```ts a.ts\nx\n```\n\n```sh\nls\n```\n\n[link](https://example.com)";
    let done =
        HistoryItem { checkpoint_id: Some("cp".into()), thinking: Some("so".into()), images: vec![PIXEL.into()], ..with("a", code, vec![waiting, read]) };
    let mut stage = chat(cx, vec![user("u", "run tests"), done]);
    stage.update(|state| {
        state.chat.find.open = true;
        state.recipes.current = Some(recipe(|_| {}));
    });
    stage.draw();
    let nodes = stage.nodes();
    let roles = ["Button", "CheckBox", "RadioButton", "TextInput", "Link", "Group", "Search", "Log", "Alert", "Dialog", "Image"];
    let unnamed: Vec<_> = nodes.iter().filter(|node| roles.contains(&node.role.as_str()) && node.label.is_empty()).collect();
    assert!(unnamed.is_empty(), "{unnamed:?}");
    assert!(nodes.iter().filter(|node| node.role == "Button").count() > 12);
}
