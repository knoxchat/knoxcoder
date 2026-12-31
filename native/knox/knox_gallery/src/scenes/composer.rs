// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The composer in its states, and what is around the chat.

use knox_types::{ChatRole, ToolStatus};
use knox_view::State;
use knox_view::context_meter::ContextUsage;
use knox_view::input::doc::{Block, CodeBlock, Inline, ItemKind, LineRange, Mention};
use knox_view::input::{Doc, SuggestItem};
use knox_view::state::sessions::{SessionTab, Tabs};
use knox_view::state::{ChatMode, Image, Picker, PickerKind, Target};
use knox_view::testing::{calling, item, reply, user};
use serde_json::json;

use super::Scene;

pub const SCENES: &[Scene] = &[
    Scene { name: "composer", route: None, set: chat, draw: None },
    Scene { name: "composer-empty", route: None, set: models, draw: None },
    Scene { name: "composer-full", route: None, set: full, draw: None },
    Scene { name: "composer-busy", route: None, set: busy, draw: None },
    Scene { name: "composer-picker", route: None, set: picker, draw: None },
    Scene { name: "composer-commands", route: None, set: commands, draw: None },
    Scene { name: "composer-edit", route: None, set: edit, draw: None },
    Scene { name: "composer-add-file", route: None, set: add_file, draw: None },
    Scene { name: "composer-edit-sent", route: None, set: edit_sent, draw: None },
    Scene { name: "composer-message", route: None, set: message, draw: None },
    Scene { name: "composer-dock", route: None, set: dock, draw: None },
    Scene { name: "frame", route: None, set: frame, draw: None },
    Scene { name: "milestone", route: None, set: milestone, draw: None },
];

const PICTURE: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAABgAAAAYCAIAAABvFaqvAAAEL0lEQVR42g3MIaJtAABAwb8cURS1p9FoNBqNRqORDo1Go9FoNBqNJoqif2cB80/gE3gFHoFb4BTYBVaBWWAU6AVagVqgFMgFUoFYIBTwBVwBW8AU0AVUgb9/Ip/IK/KI3CKnyC6yiswio0gv0orUIqVILpKKxCKhiC/iitgipoguooq/SOKTeCUeiVvilNglVolZYpToJVqJWqKUyCVSiVgilPAlXAlbwpTQJVTpF8l8Mq/MI3PLnDK7zCozy4wyvUwrU8uUMrlMKhPLhDK+jCtjy5gyuowq/yKFT+FVeBRuhVNhV1gVZoVRoVdoFWqFUiFXSBVihVDBV3AVbAVTQVdQlV+k8Wm8Go/GrXFq7BqrxqwxavQarUatUWrkGqlGrBFq+Bquhq1haugaqvaLDD6D1+AxuA1Og91gNZgNRoPeoDWoDUqD3CA1iA1CA9/ANbANTAPdQDV+kcVn8Vo8FrfFabFbrBazxWjRW7QWtUVpkVukFrFFaOFbuBa2hWmhW6jWL3L4HF6Hx+F2OB12h9VhdhgdeofWoXYoHXKH1CF2CB18B9fBdjAddAfV+UUen8fr8XjcHqfH7rF6zB6jR+/RetQepUfukXrEHqGH7+F62B6mh+6her8o4At4A56AO+AM2APWgDlgDOgD2oA6oAzIA9KAOCAM8APcADvADNAD1OAXRXwRb8QTcUecEXvEGjFHjBF9RBtRR5QReUQaEUeEEX6EG2FHmBF6hBr9ooQv4U14Eu6EM2FPWBPmhDGhT2gT6oQyIU9IE+KEMMFPcBPsBDNBT1CTX5TxZbwZT8adcWbsGWvGnDFm9BltRp1RZuQZaUacEWb4GW6GnWFm6Blq9osKvoK34Cm4C86CvWAtmAvGgr6gLagLyoK8IC2IC8ICv8AtsAvMAr1ALX5RxVfxVjwVd8VZsVesFXPFWNFXtBV1RVmRV6QVcUVY4Ve4FXaFWaFXqNUvavga3oan4W44G/aGtWFuGBv6hrahbigb8oa0IW4IG/wGt8FuMBv0BrX5RR1fx9vxdNwdZ8fesXbMHWNH39F21B1lR96RdsQdYYff4XbYHWaH3qF2v2jgG3gHnoF74BzYB9aBeWAc6AfagXqgHMgH0oF4IBzwB9wBe8Ac0AfU4RdNfBPvxDNxT5wT+8Q6MU+ME/1EO1FPlBP5RDoRT4QT/oQ7YU+YE/qEOv2ihW/hXXgW7oVzYV9YF+aFcaFfaBfqhXIhX0gX4oVwwV9wF+wFc0FfUJdftPFtvBvPxr1xbuwb68a8MW70G+1GvVFu5BvpRrwRbvgb7oa9YW7oG+r2iw6+g/fgObgPzoP9YD2YD8aD/qA9qA/Kg/wgPYgPwgP/wD2wD8wD/UA9ftHFd/FePBf3xXmxX6wX88V40V+0F/VFeZFfpBfxRXjhX7gX9oV5oV+oF3//AcwC6W6l4yn+AAAAAElFTkSuQmCC";

fn models(state: &mut State) {
    let model = |title: &str| serde_json::from_value(json!({ "title": title, "provider": "knoxchat", "model": title })).expect("a model");
    state.models.models = vec![model("Fixture: Large Model 5"), model("Fixture: Small")];
    state.models.reasoning_efforts = vec!["low".into(), "high".into()];
    state.models.reasoning_effort = Some("high".into());
    (state.models.images_supported, state.models.web_search_supported, state.models.tools_supported) = (true, true, true);
    state.composer.focused = true;
}

fn file(name: &str) -> Inline {
    let uri = format!("file:///tmp/knox-fixture/src/{name}");
    Inline::Mention(Mention { id: uri.clone(), label: name.into(), item_type: Some(ItemKind::File), query: Some(uri), ..Mention::default() })
}

fn code(path: &str, code: &str, range: Option<LineRange>) -> Block {
    Block::CodeBlock(CodeBlock { language: Some("rust".into()), filepath: Some(path.into()), code: code.into(), range, ..CodeBlock::default() })
}

fn chips() -> Block {
    let slash = Inline::Slash { id: "/review".into(), label: "/review".into(), description: None };
    Block::Paragraph {
        content: vec![
            slash,
            Inline::text(" what "),
            file("main.rs"),
            Inline::text(" does with an empty list, and whether "),
            file("a_long_name_of_a_module.rs"),
            Inline::text(" needs it."),
        ],
    }
}

fn chat(state: &mut State) {
    models(state);
    let mut second = user("u2", "");
    second.input_doc =
        Some(Doc(vec![code("/tmp/knox-fixture/src/main.rs", "fn main() {\n    println!(\"hello\");\n}", Some(LineRange { start: 2, end: 4 })), chips()]));
    second.images = vec![PICTURE.into()];
    state.chat.history.set(vec![
        user("u1", "How does the list work?"),
        reply("a1", "It keeps the rows that show."),
        second,
        reply("a2", "Nothing is drawn then."),
    ]);
    state.chat.context_usage = Some(ContextUsage { session_id: String::new(), used: 130_000, limit: 200_000, estimated: false });
}

fn full(state: &mut State) {
    chat(state);
    let first = code("/tmp/knox-fixture/src/lib.rs", "pub mod list;", None);
    let second = code("/tmp/knox-fixture/src/list.rs", "pub fn rows(count: usize) -> usize {\n    count.max(1)\n}", Some(LineRange { start: 0, end: 2 }));
    let doc = Doc(vec![first, second, chips(), Block::Paragraph { content: vec![Inline::text("Second line")] }]);
    let caret = doc.end();
    state.composer.set_doc(Target::Composer, doc, Some(caret));
    state.composer.images = ["a.png", "b.png"].map(|name| Image { name: name.into(), url: PICTURE.into() }).into();
    let context = json!([{ "name": "main.rs", "description": "src/main.rs", "content": "" }, { "name": "Docs", "description": "A page", "content": "", "url": "https://example.com" }]);
    state.composer.context_items = serde_json::from_value(context).unwrap_or_default();
}

fn busy(state: &mut State) {
    models(state);
    let mut call = calling(&[("t1", "builtin_run_terminal_command", "{\"command\":\"cargo test\"}")]);
    call.tool_calls[0].status = ToolStatus::Generated;
    call.tool_calls[0].awaiting_approval = true;
    state.chat.history.set(vec![user("u1", "Run the tests"), call]);
    state.chat.is_streaming = true;
    let queue = json!([{ "id": "q1", "sessionId": state.chat.session_id, "text": "Then fix what fails, one test at a time, and say what was wrong" }, { "id": "q2", "sessionId": state.chat.session_id, "text": "", "images": [PICTURE] }]);
    state.chat.queue = serde_json::from_value(queue).unwrap_or_default();
}

fn row(id: &str, label: &str, description: &str, kind: ItemKind) -> SuggestItem {
    SuggestItem {
        id: id.into(),
        label: label.into(),
        description: Some(description.into()),
        kind: Some(kind),
        query: Some(id.into()),
        ..SuggestItem::default()
    }
}

fn picker(state: &mut State) {
    chat(state);
    let doc = Doc::from_text("Look at @ma");
    let caret = doc.end();
    state.composer.set_doc(Target::Composer, doc, Some(caret));
    let mut items: Vec<_> = ["main.rs", "map.rs", "macros.rs", "a_very_long_name_of_a_file_that_has_no_room_here.rs"]
        .map(|name| row(&format!("file:///tmp/knox-fixture/src/{name}"), name, &format!("src/{name}"), ItemKind::File))
        .into();
    items.push(row("problems", "Problems", "What the editor found", ItemKind::ContextProvider));
    items.push(row("terminal", "Terminal", "The last command", ItemKind::ContextProvider));
    state.composer.picker = Some(Picker {
        kind: PickerKind::Mention,
        target: Target::Composer,
        query: "ma".into(),
        items,
        selected: 1,
        submenu: None,
        loading: false,
        query_item: None,
    });
}

fn commands(state: &mut State) {
    models(state);
    let doc = Doc::from_text("/");
    let caret = doc.end();
    state.composer.set_doc(Target::Composer, doc, Some(caret));
    let items = [("commit", "Write a commit message"), ("review", "Review the changes"), ("test", "Write tests")];
    let items = items.map(|(name, text)| row(&format!("/{name}"), &format!("/{name}"), text, ItemKind::SlashCommand)).into();
    state.composer.picker = Some(Picker {
        kind: PickerKind::Slash,
        target: Target::Composer,
        query: String::new(),
        items,
        selected: 0,
        submenu: None,
        loading: false,
        query_item: None,
    });
}

fn edit(state: &mut State) {
    models(state);
    state.chat.mode = ChatMode::Edit;
    let part = |start: u32, end: u32| json!({ "start": { "line": start, "character": 0 }, "end": { "line": end, "character": 0 } });
    let entries = json!([
        { "filepath": "file:///tmp/knox-fixture/src/main.rs", "contents": "fn main() {}", "range": part(2, 8) },
        { "filepath": "file:///tmp/knox-fixture/src/list.rs", "contents": "", "range": part(4, 4) },
        { "filepath": "file:///tmp/knox-fixture/src/lib.rs", "contents": "pub mod list;" },
    ]);
    state.edit.code = serde_json::from_value(entries).unwrap_or_default();
}

fn add_file(state: &mut State) {
    edit(state);
    state.composer.add_file_open = true;
    state.composer.add_file_hits =
        ["map.rs", "macros.rs"].map(|name| row(&format!("file:///tmp/knox-fixture/src/{name}"), name, &format!("src/{name}"), ItemKind::File)).into();
}

fn edit_sent(state: &mut State) {
    edit(state);
    state.edit.code.truncate(1);
    state.chat.history.set(vec![user("u1", "Print the arguments instead"), item("a1", ChatRole::Assistant, "Done.")]);
    let done = json!([{ "streamId": "d", "status": "done", "numDiffs": 2, "filepath": "file:///tmp/knox-fixture/src/main.rs" }]);
    state.chat.apply_states = serde_json::from_value(done).unwrap_or_default();
}

fn message(state: &mut State) {
    chat(state);
    state.composer.focused = false;
    let sent = knox_view::transcript::user_doc(state.chat.history.get(2).expect("a message"));
    let caret = sent.end();
    state.composer.set_doc(Target::EditedMessage, sent, Some(caret));
    state.composer.historical_images = vec![PICTURE.into()];
    state.chat.editing_user = Some(2);
}

fn dock(state: &mut State) {
    chat(state);
    state.composer.set_doc(Target::Composer, Doc::from_text("a draft"), None);
    state.composer.focused = false;
    state.panels.composer_collapsed = true;
    state.chat.is_streaming = true;
}

fn frame(state: &mut State) {
    chat(state);
    state.settings.show_session_tabs = true;
    let tab = |id: &str, title: &str| SessionTab { id: id.into(), title: title.into(), session_id: Some(id.into()) };
    state.sessions.tabs = Tabs {
        tabs: vec![tab("a", "How the list works"), tab("b", "A chat with a long title"), tab("c", "Tests"), tab("d", "More")],
        active: "a".into(),
        ..Tabs::default()
    };
    state.chat.session_id = "a".into();
    state.settings.errors = serde_json::from_value(json!([{ "fatal": true, "message": "no such model" }])).unwrap_or_default();
}

fn milestone(state: &mut State) {
    chat(state);
    state.chat.milestone_open = true;
}
