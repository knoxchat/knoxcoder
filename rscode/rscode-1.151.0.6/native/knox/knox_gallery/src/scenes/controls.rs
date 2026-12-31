// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The controls, Markdown and code.

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, ParentElement, Styled, Window, div, px};
use knox_gui::code::{Code, draw_code};
use knox_gui::icons::Icon;
use knox_gui::markdown::{Markdown, draw_markdown};
use knox_gui::rich_text::Keys;
use knox_gui::ui::Ui;
use knox_gui::view::KnoxView;
use knox_gui::widgets::{Button, ButtonKind, badge, chevron, column, dialog, keys, link, number_field, progress, row, select, spinner, switch};
use knox_view::state::Route;

use super::Scene;

pub const SCENES: &[Scene] = &[
    Scene { name: "controls", route: Some(Route::Stats), set: |_| {}, draw: Some(controls) },
    Scene { name: "dialog", route: Some(Route::Stats), set: |_| {}, draw: Some(sample_dialog) },
    Scene { name: "markdown", route: Some(Route::Stats), set: |_| {}, draw: Some(markdown) },
    Scene { name: "code", route: Some(Route::Stats), set: |_| {}, draw: Some(code) },
];

fn controls(ui: &Ui, _: &mut Window, _: &mut Context<KnoxView>) -> AnyElement {
    let buttons = row(8.)
        .child(Button::new(ui, "a").icon(Icon::Clock, 14.).title("History"))
        .child(Button::new(ui, "b").icon(Icon::Trash2, 14.).label("Delete"))
        .child(Button::new(ui, "c").label("Selected").selected(true))
        .child(Button::new(ui, "d").label("Disabled").disabled(true))
        .child(chevron(ui, "e", true))
        .child(chevron(ui, "f", false));
    let forms = row(8.)
        .child(Button::new(ui, "a").kind(ButtonKind::Filled).label("Save"))
        .child(Button::new(ui, "b").kind(ButtonKind::Outlined).label("Cancel"))
        .child(Button::new(ui, "c").kind(ButtonKind::Danger).label("Delete"));
    let switches = row(8.)
        .child(switch(ui, "a", "A", true, 12.))
        .child(switch(ui, "b", "B", false, 12.))
        .child(switch(ui, "c", "C", true, 16.))
        .child(switch(ui, "d", "D", false, 16.));
    let small = row(8.)
        .child(badge(ui, "3 new", ui.accent()))
        .child(badge(ui, "failed", ui.error()))
        .child(keys(ui, "Ctrl L"))
        .child(spinner(ui, "s", 16.))
        .child(link(ui, "l", "A link"));
    let choices = vec![(1, "The first".into()), (2, "The second".into())];
    column(14.)
        .p(px(16.))
        .child(buttons)
        .child(forms.id("forms"))
        .child(switches)
        .child(small)
        .child(number_field(ui, "n", "Number", 12., (0., 100.), |_, _, _| {}).suffix("days"))
        .child(select(ui, "select", "Choice", choices, &2, |_, _, _| {}))
        .child(progress(ui, 0.4, 6.))
        .into_any_element()
}

fn sample_dialog(ui: &Ui, _: &mut Window, _: &mut Context<KnoxView>) -> AnyElement {
    dialog(ui, "sample", |_, _| {})
        .title("Delete this session?")
        .child("The session and its messages are removed from this computer.")
        .button(Button::new(ui, "no").kind(ButtonKind::Outlined).label("Cancel"))
        .button(Button::new(ui, "yes").kind(ButtonKind::Danger).label("Delete"))
        .into_any_element()
}

const TEXT: &str = "# A reply\n\nThe loop is in `run_loop`, see [the docs](https://example.com). **It stops** when the *model* has no more ~~questions~~ calls:\n\n1. It asks the model.\n2. It runs the tools\n   - first those that read\n   - then those that write\n3. It stops.\n\n## Tasks\n\n- [x] Read the code\n- [ ] Change it\n\n> A turn has at most one question to the user.\n\n| Tool | Asks | Time |\n|---|:-:|--:|\n| read_file | no | 3 ms |\n| run_terminal_command | yes | 2.4 s |\n| edit_file | yes | 12 ms |\n\n```rust\npub fn main() {\n    let count = 3; // three\n    println!(\"{count}\");\n}\n```\n\n---\n\nThat is all of it.";

fn markdown(ui: &Ui, _: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
    div().p(px(12.)).child(draw_markdown(ui, &mut Keys::of_row(0), &Markdown::new("sample", TEXT, ui.size()), cx)).into_any_element()
}

const PATCH: &str = "*** Begin Patch\n*** Update File: src/main.rs\n@@ fn main\n fn main() {\n-    let count = 2;\n+    let count = 3; // three\n+    let name = \"a longer line that does not fit into the width of the view, so it scrolls\";\n }";
const SOURCE: &str = "use std::io;\n\npub fn main() {\n    let count = 3; // three\n    println!(\"{count}\");\n}\n\nfn a() {}\nfn b() {}\nfn c() {}\nfn d() {}\nfn e() {}\nfn f() {}\nfn g() {}";

fn code(ui: &Ui, _: &mut Window, cx: &mut Context<KnoxView>) -> AnyElement {
    let mut keys = Keys::of_row(0);
    let base = Code { key: "a", language: "rust", code: SOURCE, first_line: 41, ..Code::default() };
    column(16.)
        .p(px(12.))
        .child(draw_code(ui, &mut keys, &base, cx))
        .child(draw_code(ui, &mut keys, &Code { key: "b", language: "diff", code: PATCH, first_line: 0, ..base }, cx))
        .child(draw_code(ui, &mut keys, &Code { key: "c", is_generating: true, ..base }, cx))
        .into_any_element()
}
