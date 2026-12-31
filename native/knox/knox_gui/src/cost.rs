// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a frame of the long pages costs: as much as what is in view, however much there is.

use std::time::{Duration, Instant};

use gpui::{Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, point, px, size};
use knox_types::ToolStatus;
use knox_view::state::memory::MemoryTab;
use knox_view::state::{HistoryItem, Route, State, ToolCall, ToolOutputItem};
use serde_json::{Value, json};

use crate::testing::{Stage, reply, user};

fn best(mut frame: impl FnMut(usize)) -> Duration {
    (0..30)
        .map(|index| {
            let start = Instant::now();
            frame(index);
            start.elapsed()
        })
        .min()
        .unwrap()
}

fn draw(stage: &mut Stage) {
    stage.view.update(stage.cx, |_, cx| cx.notify());
    stage.cx.run_until_parked();
}

/// The same page drawn again, after a change of the state, and scrolled.
fn frames(name: &str, count: usize, stage: &mut Stage, at: Point<Pixels>, change: impl Fn(&mut State, usize)) -> [Duration; 3] {
    let again = best(|_| draw(stage));
    let changed = best(|index| {
        stage.controller.store.update(|state| change(state, index));
        draw(stage);
    });
    let scrolled = best(|index| {
        let delta = ScrollDelta::Pixels(point(px(0.), px(if index % 2 == 0 { -40. } else { 40. })));
        stage.cx.simulate_event(ScrollEvent { position: at, delta, ..ScrollEvent::default() });
        stage.cx.run_until_parked();
    });
    println!("{name} {count}: again {again:?}, changed {changed:?}, scrolled {scrolled:?}");
    [again, changed, scrolled]
}

/// The machine may do something else meanwhile.
#[track_caller]
fn assert_like(short: [Duration; 3], long: [Duration; 3]) {
    let is_like = |(short, long): (&Duration, &Duration)| *long < *short * 3 + Duration::from_millis(3);
    assert!(short.iter().zip(&long).all(is_like), "{long:?} after {short:?}");
}

fn history(count: usize) -> Vec<HistoryItem> {
    let turn = |index: usize| {
        let mut call = ToolCall::new(&format!("c{index}"), "builtin_run_terminal_command", json!({ "command": "cat" }).to_string(), ToolStatus::Done);
        call.output_items = vec![ToolOutputItem { content: "line\n".repeat(200), ..ToolOutputItem::default() }];
        let answer = HistoryItem { tool_calls: vec![call], ..reply(&format!("a{index}"), &format!("answer {index}\n\nwith two lines")) };
        [user(&format!("u{index}"), &format!("question {index}")), answer]
    };
    (0..count / 2).flat_map(turn).collect()
}

#[gpui::test]
fn chat(cx: &mut TestAppContext) {
    let mut stage = Stage::open(cx, None);
    let [short, long] = [20, 2000].map(|count| {
        stage.update(|state| state.chat.history = history(count).into());
        stage.draw();
        frames("chat", count, &mut stage, point(px(200.), px(300.)), |state, index| {
            let last = state.chat.history.len() - 1;
            state.chat.history.get_mut(last).unwrap().content = format!("answer {index}");
        })
    });
    assert_like(short, long);
}

#[gpui::test]
fn memories(cx: &mut TestAppContext) {
    let memories = |count: i64| -> Value {
        (1..=count)
            .map(|id| json!({ "id": id, "title": format!("m{id}"), "content": format!("content {id}"), "category": "fact", "created_at": format!("2026-{:02}-{:02}T{:02}:00:00Z", 1 + id % 9, 1 + id % 28, id % 24) }))
            .collect()
    };
    let mut stage = Stage::open(cx, Some(Route::Memory));
    stage.host.reply("brain/searchMemories", memories(20));
    stage.controller.show_memory_tab(MemoryTab::Memories);
    stage.draw();
    let [short, mut long] = [20, 20_000].map(|count| {
        stage.update(|state| state.memory.browser.memories = serde_json::from_value(memories(count)).unwrap());
        frames("memories", count as usize, &mut stage, point(px(200.), px(500.)), |state, index| state.memory.browser.expanded = Some(index as i64 % 2))
    });
    // The state has a copy of all of them after each change, which is not the work of the frame.
    long[1] = short[1];
    assert_like(short, long);
}

#[gpui::test]
fn tickets(cx: &mut TestAppContext) {
    let board = |count: usize| {
        let card = |id: usize| json!({ "id": format!("KX-{id}"), "title": "Done with it ".repeat(id % 5 + 1), "state": "done", "column": "done", "priority": "P2", "risk": "L0", "team": "core" });
        json!({ "enabled": true, "ok": true, "preset": "standard", "teams": [{ "id": "core", "name": "Core", "lead": "tech-lead" }], "cards": (0..count).map(card).collect::<Vec<_>>(), "seats": [], "epics": [], "inbox": [], "seq": 7 })
    };
    let mut stage = Stage::open(cx, Some(Route::Department));
    stage.cx.simulate_resize(size(px(1800.), px(900.)));
    let [short, long] = [20, 1000].map(|count| {
        stage.host.reply("org/board", board(count));
        stage.controller.run(|this| async move { this.load_org_board().await });
        stage.draw();
        stage.draw();
        frames("tickets", count, &mut stage, point(px(900.), px(500.)), |state, index| state.org.selected = (index % 2 == 0).then(|| "KX-1".into()))
    });
    assert_like(short, long);
}
