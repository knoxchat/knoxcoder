// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Memory page shows and does. The host's replies are made up.

mod browser;
mod graph;
mod overview;
mod recipes;
mod sessions;
mod settings;

use gpui::TestAppContext;
use knox_view::state::Route;
use knox_view::state::memory::MemoryTab;
use serde_json::Value;

use crate::testing::{SELECT_ALL, Stage};

/// The page with this tab, whose content the host answers.
fn open(cx: &mut TestAppContext, tab: MemoryTab, replies: impl IntoIterator<Item = (&'static str, Value)>) -> Stage {
    let mut stage = Stage::open(cx, Some(Route::Memory));
    replies.into_iter().for_each(|(name, reply)| stage.host.reply(name, reply));
    show(&mut stage, tab);
    stage
}

fn show(stage: &mut Stage, tab: MemoryTab) {
    stage.controller.show_memory_tab(tab);
    stage.draw();
}

/// The labels of everything with this role.
fn labels(stage: &mut Stage, role: &str) -> Vec<String> {
    stage.nodes().into_iter().filter(|node| node.role == role).map(|node| node.label).collect()
}

/// The last button with this label: that of a dialog comes after those of the page.
fn click_last(stage: &mut Stage, label: &str) {
    let place = stage.nodes().into_iter().rfind(|node| node.role == "Button" && node.label == label).unwrap_or_else(|| panic!("no button {label}"));
    stage.click_at(place.bounds.center());
}

/// Empties the field with this label, and types into it.
fn type_into(stage: &mut Stage, label: &str, text: &str) {
    let field = stage.nodes().into_iter().find(|node| node.role.contains("TextInput") && node.label == label).unwrap_or_else(|| panic!("no field {label}"));
    stage.click_at(field.bounds.center());
    stage.press(SELECT_ALL);
    stage.press("backspace");
    stage.cx.simulate_input(text);
    stage.settle();
}

fn choose(stage: &mut Stage, select: &str, option: &str) {
    stage.click(select);
    let place =
        stage.nodes().into_iter().find(|node| node.role.starts_with("MenuItem") && node.label == option).unwrap_or_else(|| panic!("no option {option}"));
    stage.click_at(place.bounds.center());
}
