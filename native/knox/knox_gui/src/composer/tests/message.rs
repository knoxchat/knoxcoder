// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;

const TARGET: Target = Target::EditedMessage;

fn chat(cx: &mut TestAppContext) -> Stage {
    let mut stage = open(cx);
    stage.update(|state| {
        state.chat.session_id = "s".into();
        state.chat.history.set(vec![user("u1", "the first question"), reply("a1", "an answer"), user("u2", "the second question"), reply("a2", "another")]);
    });
    stage
}

fn edited(stage: &Stage) -> (Option<usize>, String) {
    stage.state(|state| (state.chat.editing_user, state.composer.edited_doc.to_text()))
}

#[gpui::test]
fn a_click_on_a_sent_message_opens_its_editor(cx: &mut TestAppContext) {
    let mut stage = chat(cx);
    assert_eq!(count(&mut stage, "Send message (⏎)"), 1);
    stage.click("the first question");
    assert_eq!(edited(&stage), (Some(0), "the first question".into()));
    assert!(has_focus(&mut stage, TARGET));
    assert_eq!(count(&mut stage, "Send message (⏎)"), 2, "it has a bar of its own");
    stage.cx.simulate_input("?");
    stage.settle();
    assert_eq!(edited(&stage).1, "the first question?", "the caret was at the end");
    assert_eq!(draft(&stage), "", "the composer has nothing of it");
    // Going elsewhere closes it and keeps what was typed.
    stage.click("the second question");
    assert_eq!(edited(&stage), (Some(2), "the second question".into()));
    assert!(stage.shows("the first question?"));
    stage.click("the first question?");
    assert_eq!(edited(&stage), (Some(0), "the first question?".into()));
    stage.press("enter");
    let history = stage.state(|state| state.chat.history.iter().map(|item| item.content.clone()).collect::<Vec<_>>());
    assert_eq!(history[0], "the first question?");
    assert!(!history.contains(&"the second question".into()) && edited(&stage).0.is_none(), "what came after it goes");
}

#[gpui::test]
fn a_file_in_a_sent_message_opens_the_file(cx: &mut TestAppContext) {
    let mut stage = chat(cx);
    let mut sent = user("u1", "");
    sent.input_doc = Some(Doc(vec![Block::Paragraph { content: vec![file("a_file_with_a_long_name.ts")] }]));
    stage.update(|state| state.chat.history.set(vec![sent, reply("a1", "an answer")]));
    let message = stage.nodes().into_iter().find(|node| node.role == "Button" && node.label.contains("a_file_with")).expect("the message");
    stage.click_at(message.bounds.origin + gpui::point(px(40.), message.bounds.size.height / 2.));
    assert_eq!(edited(&stage).0, None);
    stage.click_at(message.bounds.origin + gpui::point(message.bounds.size.width - px(10.), message.bounds.size.height / 2.));
    assert_eq!(edited(&stage).0, Some(0), "beside the name");
}

#[gpui::test]
fn typing_in_a_sent_message_opens_no_list(cx: &mut TestAppContext) {
    let mut stage = chat(cx);
    stage.click("the first question");
    stage.cx.simulate_input(" @");
    stage.settle();
    assert!(stage.state(|state| state.composer.picker.is_none()));
    let buttons: Vec<_> = stage.nodes().into_iter().filter(|node| node.label == "Add context").collect();
    stage.click_at(buttons[0].bounds.center());
    assert_eq!(stage.state(|state| state.composer.picker.as_ref().map(|picker| picker.target)), Some(TARGET));
    assert!(has_focus(&mut stage, TARGET), "the keyboard stays in the text");
    stage.click("Problems");
    assert!(edited(&stage).1.contains("@Problems"));
    // Leaving closes the list of the message as well.
    stage.click_at(buttons[0].bounds.center());
    let place = field(&mut stage, Target::Composer, |field, _, _| field.caret_bounds()).expect("a caret").center();
    stage.click_at(place);
    assert!(stage.state(|state| state.composer.picker.is_none() && state.chat.editing_user.is_none()));
}

#[gpui::test]
fn a_drag_over_a_sent_message_selects_its_text(cx: &mut TestAppContext) {
    let mut stage = chat(cx);
    let place = stage.find("the first question").bounds;
    let none = gpui::Modifiers::default();
    let (from, to) = (place.origin + gpui::point(px(8.), px(16.)), place.origin + gpui::point(px(60.), px(16.)));
    stage.cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
    stage.cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
    stage.cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
    stage.settle();
    assert_eq!(edited(&stage).0, None);
    let view = stage.view.clone();
    assert!(stage.cx.update(|_, cx| view.read(cx).selection.text()).is_some_and(|text| "the first question".contains(&text)));
}

#[gpui::test]
fn the_message_of_edit_mode_is_where_the_next_one_is_written(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let code = json!({ "filepath": "file:///tmp/knox-fixture/a.ts" });
    stage.update(|state| {
        state.chat.mode = ChatMode::Edit;
        state.chat.history.set(vec![user("u1", "edit me")]);
        state.edit.code = vec![serde_json::from_value(code).expect("code")];
        state.composer.focused = false;
    });
    assert!(!stage.shows("Message composer"), "the composer is gone");
    assert!(stage.shows("Edit Code (1 items)") && stage.shows("Exit Edit") && stage.shows("Send message"));
    assert!(!has_focus(&mut stage, TARGET), "it does not take the keyboard by itself");
    stage.click("edit me");
    assert!(has_focus(&mut stage, TARGET));
    stage.press(&main("main-a"));
    stage.cx.simulate_input("#");
    stage.settle();
    assert_eq!(stage.state(|state| state.composer.picker.as_ref().map(|picker| picker.kind)), Some(knox_view::state::PickerKind::CodeToEdit));
    stage.press("escape");
    stage.press("escape");
    assert_eq!(stage.state(|state| state.chat.mode), ChatMode::Agent);
}

#[gpui::test]
fn a_sent_message_shows_its_images_and_code(cx: &mut TestAppContext) {
    let mut stage = open(cx);
    let first = code("/tmp/knox-fixture/a.ts", "const a = 1;", Some(LineRange { start: 0, end: 1 }));
    let second = code("/tmp/knox-fixture/b.ts", "const b = 2;", None);
    let mut message = user("u1", "");
    message.images = vec![RED.into()];
    message.input_doc = Some(Doc(vec![first, second, Block::Paragraph { content: vec![Inline::text("see "), file("c.ts")] }]));
    stage.update(|state| state.chat.history.set(vec![message]));
    assert!(stage.shows("a.ts (1-2)") && !stage.shows("const a = 1;") && stage.shows("const b = 2;"));
    assert!(stage.shows("Historical image 1") && stage.shows("@c.ts"));
    stage.click("Historical image 1");
    assert!(stage.nodes().iter().any(|node| node.role == "Dialog"));
    stage.press("escape");
    assert!(!stage.nodes().iter().any(|node| node.role == "Dialog"));
}

#[gpui::test]
fn the_icon_of_a_file_stays_with_its_name(cx: &mut TestAppContext) {
    let stage = chat(cx);
    let text = format!("whether {}@name", crate::rich_text::PICTURE_SPACE);
    let run = gpui::TextRun { len: text.len(), ..crate::rich_text::plain(gpui::font("test"), gpui::Rgba::default()) };
    let start = text.find(crate::rich_text::PICTURE_SPACE).expect("the space");
    let (lines, letter) = stage.cx.update(|window, _| {
        let shape = |text: &str, width| {
            crate::text_lines::TextLines::shape(text.to_owned().into(), 10., 20., &[gpui::TextRun { len: text.len(), ..run.clone() }], width, window)
        };
        let letter = shape("a", None).width();
        (shape(&text, Some(letter * 11.)), letter)
    });
    let at = |offset: usize| lines.position_of(crate::text_lines::Place { offset, ends_row: false });
    assert!(letter > px(0.) && lines.rows == 2);
    assert_eq!((at(start).x, at(start).y), (px(0.), px(20.)), "the line breaks before the icon");
}
