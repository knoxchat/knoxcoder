// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The composer in a window.

mod frame;
mod message;

use gpui::{ClipboardEntry, ClipboardItem, ClipboardString, Image, ImageFormat, TestAppContext, px, size};
use knox_types::{ChatRole, PermissionMode, ToolStatus};
use knox_util::clock;
use knox_view::input::Doc;
use knox_view::input::doc::{Block, CodeBlock, Inline, ItemKind, LineRange, Mention};
use knox_view::state::{ChatMode, Overlay, Route, Target};
use serde_json::json;

use crate::field::TextField;
use crate::testing::{Stage, calling, item, reply, user};

/// A red PNG of one pixel.
const RED: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8DwHwAFBQIAX8jx0gAAAABJRU5ErkJggg==";

fn open(cx: &mut TestAppContext) -> Stage {
    let mut stage = Stage::open(cx, None);
    stage.update(|state| state.composer.focused = true);
    stage
}

fn draft(stage: &Stage) -> String {
    stage.state(|state| state.composer.doc.to_text())
}

/// Something about the field of the composer.
fn field<T>(stage: &mut Stage, target: Target, read: impl FnOnce(&mut TextField, &mut gpui::Window, &mut gpui::Context<TextField>) -> T) -> T {
    let view = stage.view.clone();
    let read = stage.cx.update(|window, cx| {
        let field = view.read(cx).composer.editor(target).expect("an editor").field.clone();
        field.update(cx, |field, cx| read(field, window, cx))
    });
    stage.settle();
    read
}

fn has_focus(stage: &mut Stage, target: Target) -> bool {
    let view = stage.view.clone();
    stage.cx.update(|window, cx| view.read(cx).composer.editor(target).is_some_and(|editor| editor.has_focus(window, cx)))
}

/// Text and chips as the field shows them.
fn shown(stage: &mut Stage) -> String {
    field(stage, Target::Composer, |field, _, _| field.text().to_owned())
}

fn main(keys: &str) -> String {
    keys.replace("main", if cfg!(target_os = "macos") { "cmd" } else { "ctrl" })
}

fn put(stage: &mut Stage, doc: Doc) {
    stage.update(|state| {
        let caret = doc.end();
        state.composer.set_doc(Target::Composer, doc, Some(caret));
    });
}

fn file(label: &str) -> Inline {
    let uri = format!("file:///tmp/knox-fixture/{label}");
    Inline::Mention(Mention { id: uri.clone(), label: label.into(), item_type: Some(ItemKind::File), query: Some(uri), ..Mention::default() })
}

fn code(path: &str, code: &str, range: Option<LineRange>) -> Block {
    Block::CodeBlock(CodeBlock { language: Some("typescript".into()), filepath: Some(path.into()), code: code.into(), range, ..CodeBlock::default() })
}

fn count(stage: &mut Stage, label: &str) -> usize {
    stage.nodes().iter().filter(|node| node.label == label).count()
}

#[gpui::test]
fn enter_sends_and_shift_enter_breaks_the_line(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    assert!(has_focus(&mut stage, Target::Composer) && stage.shows("Ask anything"));
    stage.cx.simulate_input("one");
    stage.press("shift-enter");
    stage.cx.simulate_input("two");
    stage.settle();
    assert_eq!(draft(&stage), "one\ntwo");
    stage.press("enter");
    assert_eq!(draft(&stage), "");
    assert_eq!(stage.state(|state| state.chat.history.get(0).map(|item| item.content.clone())), Some("one\ntwo".into()));
    assert_eq!(shown(&mut stage), "", "the field is empty as well");
    assert!(has_focus(&mut stage, Target::Composer));
}

#[gpui::test]
fn enter_that_ends_a_composition_does_not_send(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    field(&mut stage, Target::Composer, |field, window, cx| gpui::EntityInputHandler::replace_and_mark_text_in_range(field, None, "wenhua", None, window, cx));
    assert_eq!(draft(&stage), "", "what is composed is not in the message");
    // What the controller puts in meanwhile does not break it.
    stage.update(|state| state.chat.title = "other".into());
    assert_eq!(shown(&mut stage), "wenhua");
    stage.press(&main("main-f"));
    assert!(stage.state(|state| !state.chat.find.open), "the keys of the view wait as well");
    field(&mut stage, Target::Composer, |field, window, cx| gpui::EntityInputHandler::replace_text_in_range(field, None, "文化", window, cx));
    assert_eq!(draft(&stage), "文化");
    stage.press("enter");
    assert!(stage.state(|state| state.chat.history.is_empty()), "this Enter came with the end of the composition");
    field(&mut stage, Target::Composer, |field, _, _| field.composed_at = Some(clock::now_ms() - 10_000));
    stage.press("enter");
    assert_eq!(stage.state(|state| state.chat.history.get(0).map(|item| item.content.clone())), Some("文化".into()));
}

#[gpui::test]
fn a_message_waits_while_a_turn_runs(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.update(|state| {
        state.chat.history.set(vec![user("u", "hi"), item("a", ChatRole::Assistant, "hello")]);
        state.chat.is_streaming = true;
    });
    assert!(stage.shows("Cancel current generation") && count(&mut stage, "Send message (⏎)") == 0);
    stage.cx.simulate_input("next");
    stage.press("enter");
    assert_eq!(stage.state(|state| state.chat.queue.iter().map(|message| message.text.clone()).collect::<Vec<_>>()), ["next"]);
    assert!(stage.shows("Queued messages") && stage.find("next").role == "ListItem");
    stage.click("Remove from queue");
    assert!(stage.state(|state| state.chat.queue.is_empty()) && !stage.shows("Queued messages"));
    stage.host.reply("abort", json!(null));
    stage.host.reply("tools/cancel", json!(null));
    stage.press(&main("main-backspace"));
    assert!(!stage.state(|state| state.chat.is_streaming) && stage.shows("Send"));
}

#[gpui::test]
fn stop_follows_the_turn_and_not_only_the_stream(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let turn = |is_streaming: bool, thinks: bool| {
        move |state: &mut knox_view::State| {
            let mut answer = reply("a", "");
            answer.thinking_active = thinks;
            state.chat.history.set(vec![user("u", "hi"), answer]);
            state.chat.is_streaming = is_streaming;
        }
    };
    let stop = if cfg!(target_os = "macos") { "Cancel current generation (Cmd+⌫)" } else { "Cancel current generation (Ctrl+Backspace)" };
    for (is_streaming, thinks, is_active) in [(false, false, false), (true, false, true), (false, true, true), (false, false, false)] {
        stage.update(turn(is_streaming, thinks));
        assert_eq!(count(&mut stage, stop), usize::from(is_active));
    }
    stage.click("Hide panel");
    assert_eq!(count(&mut stage, stop), 0);
    stage.update(turn(false, true));
    assert_eq!(count(&mut stage, stop), 1, "also while the composer is hidden");
    stage.host.reply("abort", json!(null));
    stage.host.reply("tools/cancel", json!(null));
    let mut running = calling(&[("t1", "builtin_run_terminal_command", "{}")]);
    running.tool_calls[0].status = ToolStatus::Calling;
    stage.update(|state| {
        state.chat.history.set(vec![user("u", "hi"), running]);
        state.chat.is_streaming = true;
    });
    stage.click(stop);
    assert!(!stage.state(|state| state.chat.is_streaming) && !stage.host.sent("abort").is_empty() && !stage.host.sent("tools/cancel").is_empty());
}

#[gpui::test]
fn what_the_controller_puts_in_is_one_step_of_undo(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.update(|state| state.chat.session_id = "s".into());
    stage.cx.simulate_input("draft");
    stage.settle();
    put(&mut stage, Doc::from_text("recalled text"));
    assert_eq!(shown(&mut stage), "recalled text");
    stage.press(&main("main-z"));
    assert_eq!((draft(&stage), shown(&mut stage)), ("draft".into(), "draft".into()));
    stage.press(&main("main-shift-z"));
    assert_eq!(draft(&stage), "recalled text");
    // The commands of the editor reach the field as well.
    let view = stage.view.clone();
    let run = |stage: &mut Stage, command: &str| {
        let is_done = stage.cx.update(|window, cx| view.update(cx, |view, cx| view.run_command(command, window, cx)));
        stage.settle();
        is_done
    };
    assert!(run(&mut stage, "undo"));
    assert_eq!(draft(&stage), "draft");
    assert!(run(&mut stage, "redo"));
    assert_eq!(draft(&stage), "recalled text");
    assert!(run(&mut stage, "editor.action.selectAll"));
    assert_eq!(field(&mut stage, Target::Composer, |field, _, _| field.selected_text()), Some("recalled text".into()));
    // Another session has a message of its own, and undo does not bring the old one there.
    stage.update(|state| {
        state.chat.reset("other".into());
        state.composer.set_doc(Target::Composer, Doc::from_text("its own"), None);
    });
    stage.press(&main("main-z"));
    assert_eq!(draft(&stage), "its own");
}

#[gpui::test]
fn the_arrows_recall_only_at_the_ends_of_the_text(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    for text in ["first", "second"] {
        stage.cx.simulate_input(text);
        stage.press("enter");
        stage.update(|state| state.chat.is_streaming = false);
    }
    stage.cx.simulate_input("draft");
    stage.press("up");
    assert_eq!(draft(&stage), "draft", "the caret is at the end, so it goes to the start");
    stage.press("home");
    stage.press("up");
    assert_eq!(draft(&stage), "second");
    stage.press("up");
    assert_eq!(draft(&stage), "first", "the caret is at the start after going back");
    stage.press("end");
    stage.press("down");
    stage.press("down");
    assert_eq!(draft(&stage), "draft", "and at the end after going forward");
}

#[gpui::test]
fn mentions_are_picked_with_the_keyboard_and_the_mouse(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.click("Add context");
    assert_eq!(draft(&stage), "@");
    let rows = stage.nodes().into_iter().filter(|node| node.role == "ListBoxOption").count();
    assert!(rows > 2, "the providers are offered");
    let selected = |stage: &Stage| stage.state(|state| state.composer.picker.as_ref().map(|picker| picker.selected));
    let start = selected(&stage).expect("a list");
    stage.press("down");
    stage.press("down");
    stage.press("up");
    assert_eq!(selected(&stage), Some(start + 1));
    let window = stage.nodes();
    let list: Vec<_> = window.iter().filter(|node| node.role == "ListBoxOption" && node.bounds.size.height > px(0.)).collect();
    assert!(list.iter().all(|row| row.bounds.left() >= px(0.) && row.bounds.right() <= px(400.)));
    stage.click("Problems");
    assert_eq!(selected(&stage), None);
    assert!(has_focus(&mut stage, Target::Composer) && draft(&stage).starts_with("@Problems"));
    stage.press(&main("main-a"));
    stage.cx.simulate_input("/com");
    stage.settle();
    assert!(selected(&stage).is_some());
    stage.press("enter");
    assert!(draft(&stage).contains("/commit") && stage.state(|state| state.chat.history.is_empty()), "Enter took the row and sent nothing");
    stage.cx.simulate_input("@");
    stage.settle();
    assert!(selected(&stage).is_some());
    stage.press("escape");
    assert_eq!(selected(&stage), None);
    assert!(stage.state(|state| state.chat.history.is_empty()));
}

/// Presses keys that arrive before the next frame.
fn press_at_once(stage: &mut Stage, keys: &'static str) {
    let keys: Vec<_> = keys.split_whitespace().map(|key| gpui::Keystroke::parse(key).expect("a key")).collect();
    stage.cx.update(|window, cx| {
        for key in keys {
            window.dispatch_keystroke(key, cx);
        }
    });
    stage.settle();
}

#[gpui::test]
fn typing_goes_on_before_the_next_frame(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.cx.simulate_input("/commit");
    stage.settle();
    press_at_once(&mut stage, "space n o w");
    assert_eq!(draft(&stage), "/commit now");
    assert_eq!(stage.state(|state| state.composer.doc.slash().map(str::to_owned)).as_deref(), Some("commit"), "the command is still one");

    stage.press(&main("main-a"));
    stage.press("backspace");
    stage.cx.simulate_input("first");
    stage.settle();
    press_at_once(&mut stage, "enter n e x t");
    let sent = stage.state(|state| state.chat.history.get(0).map(|item| item.content.clone()));
    assert_eq!((sent.as_deref(), draft(&stage).as_str()), (Some("first"), "next"));
    assert_eq!(shown(&mut stage), "next");
}

#[gpui::test]
fn a_chip_is_one_letter_that_opens_and_goes(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let line = vec![Inline::text("see "), file("a.ts"), Inline::text(" end")];
    let command = Inline::Slash { id: "/commit".into(), label: "/commit".into(), description: Some("Commit it".into()) };
    put(&mut stage, Doc(vec![Block::Paragraph { content: line }, Block::Paragraph { content: vec![command] }]));
    let place = stage.nodes().into_iter().find(|node| node.role == "Link").expect("the chip");
    assert!(place.label.starts_with("Open in editor: ") && place.label.ends_with("a.ts"), "{}", place.label);
    assert!(stage.shows("/commit"));
    stage.click_at(place.bounds.origin + gpui::point(px(20.), px(4.)));
    assert!(has_focus(&mut stage, Target::Composer) && draft(&stage).contains("a.ts"));
    stage.cx.simulate_mouse_move(place.bounds.center(), None, gpui::Modifiers::default());
    stage.settle();
    stage.click("Remove mention");
    assert_eq!(draft(&stage), "see  end\n/commit");
    stage.press(&main("main-z"));
    assert!(draft(&stage).contains("a.ts"), "a chip that was removed comes back");
    // Deleting takes the whole of it.
    stage.press(&main("main-end"));
    stage.press("backspace");
    assert!(!draft(&stage).contains("commit"));
}

#[gpui::test]
fn code_shows_as_cards_of_which_the_newest_is_open(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let first = code("/tmp/knox-fixture/a.ts", "const a = 1;", Some(LineRange { start: 0, end: 1 }));
    let second = code("/tmp/knox-fixture/b.ts", "const b = 2;", None);
    put(&mut stage, Doc(vec![first.clone(), second.clone(), Block::Paragraph { content: Vec::new() }]));
    assert!(stage.shows("a.ts (1-2)") && !stage.shows("const a = 1;") && stage.shows("const b = 2;"));
    stage.click("Expand");
    assert!(stage.shows("const a = 1;"));
    stage.click("a.ts (1-2)");
    assert!(stage.shows("const a = 1;"), "the name does not close it");
    stage.cx.simulate_input("typed");
    stage.settle();
    assert_eq!(stage.state(|state| state.composer.doc.0[..2].to_vec()), [first, second.clone()]);
    stage.click("Delete");
    assert_eq!(stage.state(|state| state.composer.doc.0[0].clone()), second);
    stage.press(&main("main-z"));
    assert!(stage.shows("a.ts (1-2)"), "taking a card away can be undone");
}

#[gpui::test]
fn images_are_pasted_shown_and_removed(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let png = {
        use base64::Engine;
        base64::engine::general_purpose::STANDARD.decode(RED.split_once(',').expect("data").1).expect("base64")
    };
    let paste = |stage: &mut Stage, entries: Vec<ClipboardEntry>| {
        stage.cx.write_to_clipboard(ClipboardItem { entries });
        stage.press(&main("main-v"));
        for _ in 0..20 {
            stage.settle();
        }
    };
    let image = || ClipboardEntry::Image(Image::from_bytes(ImageFormat::Png, png.clone()));
    let text = || ClipboardEntry::String(ClipboardString::new("pasted".into()));
    let images = |stage: &Stage| stage.state(|state| state.composer.images.len());
    assert!(!stage.shows("Attach image"));
    paste(&mut stage, vec![text(), image()]);
    assert_eq!((draft(&stage), images(&stage)), ("pasted".into(), 0), "the model takes no images, but the text is not lost");
    stage.update(|state| state.models.images_supported = true);
    assert!(stage.shows("Attach image"));
    paste(&mut stage, vec![image()]);
    assert_eq!((draft(&stage), images(&stage)), ("pasted".into(), 1));
    let thumb = stage.find("Uploaded image 1");
    let text = field(&mut stage, Target::Composer, |field, _, _| field.caret_bounds()).expect("a caret");
    assert!(thumb.bounds.bottom() <= text.top(), "it is above the text");
    stage.click("Uploaded image 1");
    assert!(stage.find("Uploaded image 1").bounds.size.width >= px(36.) && stage.nodes().iter().any(|node| node.role == "Dialog"));
    stage.press("escape");
    assert!(!stage.nodes().iter().any(|node| node.role == "Dialog"));
    stage.click("Delete image");
    assert_eq!(images(&stage), 0);
}

#[gpui::test]
fn the_composer_folds_and_keeps_the_draft(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.cx.simulate_input("keep me");
    stage.settle();
    stage.click("Hide panel");
    assert!(stage.state(|state| state.panels.composer_collapsed && !state.composer.focused));
    assert!(!stage.shows("Hide panel") && stage.shows("Show panel · Draft kept"));
    stage.press(&main("main-f"));
    assert!(stage.state(|state| state.chat.find.open), "the keys of the view still work");
    stage.click("Show panel · Draft kept");
    assert!(!stage.state(|state| state.panels.composer_collapsed) && has_focus(&mut stage, Target::Composer));
    stage.cx.simulate_input("!");
    stage.settle();
    assert_eq!(draft(&stage), "keep me!");
    // Whatever has something to do in it shows it again.
    stage.click("Hide panel");
    stage.update(|state| state.composer.focused = true);
    assert!(!stage.state(|state| state.panels.composer_collapsed) && has_focus(&mut stage, Target::Composer));
    stage.click("Hide panel");
    stage.update(|state| state.overlay = Some(Overlay::Rules));
    assert!(!stage.state(|state| state.panels.composer_collapsed) && !has_focus(&mut stage, Target::Composer));
}

#[gpui::test]
fn a_narrow_view_leaves_buttons_out(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.update(|state| {
        state.models.images_supported = true;
        state.chat.mode = ChatMode::Edit;
    });
    let buttons = ["Attach image", "Add context", "Remember", "New Chat"];
    assert!(buttons.iter().all(|name| stage.shows(name)) && stage.shows("Exit Edit"));
    stage.cx.simulate_resize(size(px(300.), px(600.)));
    stage.settle();
    assert!(buttons.iter().all(|name| stage.shows(name)) && !stage.shows("Exit Edit"));
    stage.cx.simulate_resize(size(px(240.), px(600.)));
    stage.settle();
    assert!(!buttons.iter().any(|name| stage.shows(name)));
    assert!(stage.nodes().iter().filter(|node| node.role == "Button" && node.label != "Skip to composer").all(|node| node.bounds.right() <= px(240.)));
}

#[gpui::test]
fn the_menu_of_the_agent_changes_its_mode(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.update(|state| state.chat.permission_mode = PermissionMode::FullAuto);
    stage.click("Auto");
    stage.click("Edits");
    assert_eq!(stage.state(|state| state.chat.permission_mode), PermissionMode::AcceptEdits);
    stage.click("Edits");
    let plan = stage.find("Plan");
    assert_eq!(plan.is_on, Some(false));
    stage.click("Plan");
    assert!(stage.state(|state| state.chat.plan_mode));
    stage.press("shift-tab");
    assert_eq!(stage.state(|state| state.chat.permission_mode), PermissionMode::FullAuto);
    stage.update(|state| state.chat.is_streaming = true);
    assert!(stage.find("Auto").is_disabled);
    stage.press("shift-tab");
    assert_eq!(stage.state(|state| state.chat.permission_mode), PermissionMode::FullAuto, "not while a turn runs");
}

#[gpui::test]
fn models_and_efforts_are_chosen(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.click("Models: Select Model");
    assert!(stage.nodes().iter().all(|node| node.role != "ListBoxOption"), "without a model it opens the settings");
    let commands = stage.host.commands.lock().expect("commands").clone();
    assert!(commands.iter().any(|(command, _)| command == knox_view::chrome::OPEN_SETTINGS_COMMAND));
    let model = |title: &str, key: Option<&str>| {
        serde_json::from_value(json!({ "title": title, "provider": "knoxchat", "model": title, "apiKey": key, "underlyingProviderName": "knoxchat" }))
            .expect("a model")
    };
    stage.update(|state| {
        state.models.models = vec![model("Fixture One", None), model("Fixture Two", None), model("Without Key", Some(""))];
    });
    stage.click("Models: Fixture One");
    assert!(stage.find("Without Key").is_disabled);
    stage.click("Without Key");
    stage.click("Fixture Two");
    assert_eq!(stage.state(|state| state.models.selected_model().map(|model| model.title.clone())), Some("Fixture Two".into()));
    stage.press(&main("main-'"));
    assert_eq!(stage.state(|state| state.models.selected_model().map(|model| model.title.clone())), Some("Without Key".into()));
    stage.update(|state| {
        state.models.reasoning_efforts = vec!["minimal".into(), "high".into()];
        state.models.reasoning_effort = Some("minimal".into());
    });
    let effort = stage.nodes().into_iter().find(|node| node.label.ends_with(": Minimal")).expect("the efforts");
    stage.click_at(effort.bounds.center());
    stage.click("High");
    assert_eq!(stage.state(|state| state.models.reasoning_effort.clone()), Some("high".into()));
}

#[gpui::test]
fn code_to_edit(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let entry = |path: &str, lines: Option<(u32, u32)>| {
        let range = lines.map(|(start, end)| json!({ "start": { "line": start, "character": 0 }, "end": { "line": end, "character": 0 } }));
        serde_json::from_value::<serde_json::Value>(json!({ "filepath": path, "contents": "const x = 1;", "range": range })).expect("code")
    };
    let entries = [
        entry("file:///tmp/knox-fixture/src/a.ts", Some((0, 3))),
        entry("file:///tmp/knox-fixture/src/b.ts", Some((4, 4))),
        entry("file:///tmp/knox-fixture/src/c.ts", None),
    ];
    let code: Vec<knox_view::state::CodeToEdit> = entries.into_iter().map(|entry| serde_json::from_value(entry).expect("code")).collect();
    stage.update(|state| state.edit.code = code.clone());
    assert!(stage.shows("a.ts") && !stage.shows("Edit Code"), "chips only, because this is not Edit mode");
    stage.update(|state| state.chat.mode = ChatMode::Edit);
    assert!(stage.shows("Edit Code (3 items)") && stage.shows("a.ts (1 - 4)") && stage.shows("b.ts - Inserting at line 5") && stage.shows("c.ts"));
    assert!(!stage.shows("const x = 1;"));
    stage.click("Show");
    assert!(stage.shows("const x = 1;"));
    stage.click("Delete");
    assert!(stage.state(|state| state.edit.code.len() == 2) && !stage.shows("const x = 1;"));

    let found = |names: &[&str]| {
        let row = |name: &&str| json!({ "id": format!("file:///tmp/knox-fixture/{name}"), "title": name, "description": "src" });
        json!(names.iter().map(row).collect::<Vec<_>>())
    };
    stage.host.reply_with("context/searchFiles", move |_, request| Ok(found(if request["query"] == "zz" { &[] } else { &["d.ts", "e.ts"] })));
    stage.host.reply("context/getContextItems", json!([{ "name": "e.ts", "description": "", "content": "export {}" }]));
    stage.click("Add File to Edit");
    assert!(stage.state(|state| state.composer.add_file_open) && stage.shows("Enter the search file...") && stage.shows("d.ts"));
    stage.cx.simulate_input("zz");
    stage.settle();
    assert!(stage.shows("No results") && !stage.shows("d.ts"));
    stage.press("backspace");
    stage.press("backspace");
    stage.press("down");
    stage.press("enter");
    let files = |stage: &Stage| stage.state(|state| state.edit.code.iter().map(|code| code.filepath.clone()).collect::<Vec<_>>());
    assert_eq!(files(&stage).last().map(String::as_str), Some("file:///tmp/knox-fixture/e.ts"));
    let hits: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "ListBoxOption").map(|node| node.label).collect();
    assert_eq!(hits, ["d.ts"], "the list stays for more, without what was added");
    stage.press("escape");
    assert!(!stage.state(|state| state.composer.add_file_open) && !stage.shows("Enter the search file..."));
}

#[gpui::test]
fn diffs_that_wait_are_accepted_below_the_composer(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply("acceptDiff", json!(null));
    stage.host.reply("rejectDiff", json!(null));
    let state = json!({ "streamId": "diff-1", "status": "done", "numDiffs": 1, "filepath": "file:///tmp/knox-fixture/a.ts" });
    let code =
        json!({ "filepath": "file:///tmp/knox-fixture/a.ts", "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 1, "character": 0 } } });
    stage.update(|own| {
        own.chat.mode = ChatMode::Edit;
        own.edit.code = vec![serde_json::from_value(code).expect("code")];
        own.chat.apply_states = vec![serde_json::from_value(state).expect("a state")];
    });
    assert!(stage.shows("Accept (") && stage.shows("Reject ("));
    stage.press(&main("main-shift-enter"));
    assert_eq!(stage.host.sent("acceptDiff").len(), 1);
}

#[gpui::test]
fn escape_closes_one_thing_at_a_time(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.cx.simulate_input("@");
    stage.settle();
    stage.update(|state| {
        state.chat.milestone_open = true;
        state.chat.find.open = true;
        state.composer.add_file_open = true;
    });
    let open =
        |stage: &Stage| stage.state(|state| (state.chat.milestone_open, state.chat.find.open, state.composer.picker.is_some(), state.composer.add_file_open));
    assert!(stage.shows("You've sent 300 messages"));
    let mut left = vec![open(&stage)];
    for _ in 0..4 {
        stage.press("escape");
        left.push(open(&stage));
    }
    assert_eq!(left.last(), Some(&(false, false, false, false)));
    left.dedup();
    assert_eq!(left.len(), 5, "each press closed one: {left:?}");
    assert_eq!(stage.state(|state| state.route), Route::Chat);
}

#[gpui::test]
fn a_list_in_the_list_and_a_question(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    stage.host.reply_with("context/loadSubmenuItems", |_, request| match request["title"].as_str() {
        Some("recipe") => Ok(json!([{ "id": "r1", "title": "Add lint script", "description": "once" }])),
        _ => anyhow::bail!("nothing"),
    });
    let picker = |stage: &Stage| stage.state(|state| state.composer.picker.as_ref().map(|picker| (picker.submenu.is_some(), picker.query_item.is_some())));
    stage.click("Add context");
    stage.click("Recipe");
    assert_eq!(picker(&stage), Some((true, false)));
    assert!(stage.shows("Add lint script") && has_focus(&mut stage, Target::Composer));
    stage.click("Back");
    assert_eq!(picker(&stage), Some((false, false)));
    stage.click("Project Memory");
    assert_eq!(picker(&stage), Some((false, true)));
    assert!(!has_focus(&mut stage, Target::Composer), "the question is typed in a field of its own");
    stage.cx.simulate_input("auth flow");
    stage.press("escape");
    assert_eq!(picker(&stage), Some((false, false)), "back to the list");
    stage.click("Project Memory");
    assert!(stage.shows("Project Memory"), "the title says what the question is for");
    stage.click("Back");
    assert_eq!(picker(&stage), Some((false, false)));
    stage.click("Project Memory");
    stage.cx.simulate_input("auth flow");
    stage.press("enter");
    assert_eq!(picker(&stage), None);
    assert!(draft(&stage).contains("Project Memory: auth flow"), "{}", draft(&stage));
    assert!(has_focus(&mut stage, Target::Composer));
}
