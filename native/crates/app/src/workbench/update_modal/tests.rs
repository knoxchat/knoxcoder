use std::path::PathBuf;

use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::update::{DisablementReason, Update};
use crate::workbench::update::tests::workbench;

const TAG: &str = "https://api.github.com/repos/knoxchat/knoxcoder/releases/tags/v9.3.4";

fn update() -> Update {
    Update {
        version: "52e691f".into(),
        product_version: "9.3.4".into(),
        timestamp: 1,
        url: "https://github.com/knoxchat/knoxcoder/releases/download/v9.3.4/KnoxCoder-9.3.4-darwin-arm64.zip".into(),
        sha256hash: "ab".repeat(32),
    }
}

fn idle(error: Option<&str>, not_available: bool) -> State {
    State::Idle { error: error.map(Into::into), not_available }
}

fn available() -> State {
    State::AvailableForDownload { update: update() }
}

fn downloading(downloaded_bytes: u64) -> State {
    State::Downloading { update: update(), explicit: true, downloaded_bytes, total_bytes: Some(4 * 1024 * 1024), started_at: std::time::Instant::now() }
}

fn change(workbench: &Entity<Workbench>, state: &State, cx: &mut VisualTestContext) {
    workbench.update_in(cx, |workbench, window, cx| workbench.update_state_changed(state, window, cx));
    cx.run_until_parked();
}

fn shown(workbench: &Entity<Workbench>, cx: &mut VisualTestContext) -> Option<(Kind, Option<Button>)> {
    workbench.read_with(cx, |workbench, _| workbench.update_modals.shown.as_ref().map(|modal| (modal.kind, modal.focused)))
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

// The next tests are updateModalState.test.ts's.
#[test]
fn a_check_and_its_result_have_their_kinds() {
    assert_eq!(Kind::of(&State::CheckingForUpdates { explicit: true }), Some(Kind::Checking));
    assert_eq!(Kind::of(&available()), Some(Kind::Available));
    assert_eq!(Kind::of(&idle(Some("The server sent an invalid response."), false)), Some(Kind::Error));
    assert_eq!(Kind::of(&idle(None, true)), Some(Kind::UpToDate));
    assert_eq!(Kind::of(&idle(None, false)), None);
    assert_eq!(Kind::of(&State::Disabled(DisablementReason::NotBuilt)), None);
}

#[test]
fn a_check_the_user_asked_for_opens_the_window_at_once() {
    assert!(should_open(&State::CheckingForUpdates { explicit: true }, true, None, &HashSet::new()));
    assert!(!should_open(&State::CheckingForUpdates { explicit: false }, true, None, &HashSet::new()));
}

#[test]
fn a_version_that_waits_opens_the_window_unless_it_was_skipped_or_put_off() {
    assert!(should_open(&available(), true, None, &HashSet::new()));
    assert!(!should_open(&available(), true, Some("9.3.4"), &HashSet::new()));
    assert!(should_open(&available(), true, Some("9.3.3"), &HashSet::new()), "another version was skipped");
    assert!(!should_open(&available(), true, None, &HashSet::from(["9.3.4".to_owned()])));
    assert!(!should_open(&available(), false, None, &HashSet::new()));
    assert!(!should_open(&downloading(0), true, None, &HashSet::new()));
}

#[test]
fn an_error_alone_opens_nothing_but_the_open_window_tells_it() {
    assert!(!should_open(&idle(Some("invalid response"), false), true, None, &HashSet::new()));
    assert!(handles_idle_result(true, &idle(Some("invalid response"), false)));
    assert!(handles_idle_result(true, &idle(None, true)));
    assert!(!handles_idle_result(false, &idle(Some("invalid response"), false)));
    assert!(!handles_idle_result(true, &idle(None, false)));
}

#[gpui::test]
fn the_window_shows_the_notes_the_size_and_the_way_to_the_restart(cx: &mut TestAppContext) {
    github_release::test_answers::set(TAG, r##"{ "body": "# KnoxCoder 9.3.4\n\n- Faster start, also of a window that opens a folder with very many files in it and a long list of `changed` ones\n\nSee [the site](https://example.com)." }"##);
    github_release::test_answers::set(&update().url, "HTTP/2 200\r\ncontent-length: 4194304\r\n\r\n");
    let (workbench, cx) = workbench(cx);
    change(&workbench, &available(), cx);
    assert_eq!(shown(&workbench, cx), Some((Kind::Available, Some(Button::Primary))));
    workbench.read_with(cx, |workbench, _| {
        let modal = workbench.update_modals.shown.as_ref().unwrap();
        assert_eq!((modal.version.as_str(), modal.package_size), ("9.3.4", Some(4194304)));
        let Some((_, Notes::Loaded(blocks))) = &modal.notes else { panic!("the notes are there") };
        assert!(crate::markdown::plain_text(blocks).contains("Faster start"));
        let buttons: Vec<Button> = workbench.update_modal_buttons().into_iter().map(|(button, _)| button).collect();
        assert_eq!(buttons, [Button::Close, Button::ViewRelease, Button::Skip, Button::Later, Button::Primary]);
    });
    workbench.read_with(cx, |workbench, _| assert_eq!(workbench.update_modals.shown.as_ref().unwrap().scroll.max_offset().x, px(0.), "a long line of a list wraps"));
    let modal = cx.debug_bounds("update-modal").expect("drawn");
    assert_eq!(modal.size.width, px(480.));
    assert_eq!(cx.debug_bounds("update-modal-notes").unwrap().size.height, px(220.));
    assert!(cx.debug_bounds("update-modal-progress").is_none());

    click("update-modal-primary", cx);
    change(&workbench, &downloading(1024 * 1024), cx);
    assert_eq!(shown(&workbench, cx), Some((Kind::Busy, None)));
    assert!(cx.debug_bounds("update-modal-progress").is_some());
    assert!(cx.debug_bounds("update-modal-skip").is_none());
    cx.simulate_keystrokes("tab");
    change(&workbench, &downloading(2 * 1024 * 1024), cx);
    assert_eq!(shown(&workbench, cx), Some((Kind::Busy, Some(Button::Close))), "the progress does not take the focus");

    // Ready: the first button was pressed, so the restart starts without another question.
    let service = cx.update(|_, cx| crate::update::service(cx));
    let ready = State::Ready { update: update(), app: PathBuf::from("/tmp/knox-fixture/KnoxCoder.app") };
    let restarting = workbench.update_in(cx, |workbench, window, cx| {
        service.update(cx, |service, cx| service.set_state_for_tests(ready.clone(), cx));
        workbench.update_state_changed(&ready, window, cx);
        service.read(cx).state().type_name()
    });
    assert_eq!(restarting, "restarting");
}

#[gpui::test]
fn later_holds_until_the_next_start_and_skip_for_good(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx);
    workbench.update(cx, |workbench, _| workbench.register_update_modal_commands());
    change(&workbench, &available(), cx);
    click("update-modal-later", cx);
    assert_eq!(shown(&workbench, cx), None);
    change(&workbench, &available(), cx);
    assert_eq!(shown(&workbench, cx), None, "put off");
    let show = |workbench: &Entity<Workbench>, cx: &mut VisualTestContext| {
        workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(SHOW_UPDATE_MODAL, Vec::new(), window, cx)));
        cx.run_until_parked();
    };
    show(&workbench, cx);
    assert_eq!(shown(&workbench, cx), Some((Kind::Available, Some(Button::Primary))), "the command shows it anyway");
    click("update-modal-skip", cx);
    workbench.update(cx, |workbench, _| {
        workbench.update_modals.dismissed.clear();
        assert_eq!(workbench.application_storage.lock().unwrap().get(SKIPPED_VERSION_KEY), Some("9.3.4"));
    });
    change(&workbench, &available(), cx);
    assert_eq!(shown(&workbench, cx), None, "skipped");
    show(&workbench, cx);
    assert!(shown(&workbench, cx).is_some());
}

#[gpui::test]
fn an_asked_check_keeps_its_result_in_the_window(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx);
    change(&workbench, &State::CheckingForUpdates { explicit: false }, cx);
    assert_eq!(shown(&workbench, cx), None);
    change(&workbench, &State::CheckingForUpdates { explicit: true }, cx);
    assert_eq!(shown(&workbench, cx), Some((Kind::Checking, None)));
    assert!(cx.debug_bounds("update-modal-view-release").is_none());
    change(&workbench, &idle(None, true), cx);
    assert_eq!(shown(&workbench, cx), Some((Kind::UpToDate, Some(Button::Primary))));
    assert!(!cx.has_pending_prompt(), "the message box does not say it again");
    assert!(cx.debug_bounds("update-modal-later").is_none());
    cx.simulate_keystrokes("enter");
    assert_eq!(shown(&workbench, cx), None);

    change(&workbench, &State::CheckingForUpdates { explicit: true }, cx);
    change(&workbench, &idle(Some("no route"), false), cx);
    assert_eq!(shown(&workbench, cx), Some((Kind::Error, Some(Button::Primary))));
    workbench.read_with(cx, |workbench, _| assert!(!workbench.update_title_bar_entry_visible(), "nor does the title bar"));
    cx.simulate_keystrokes("escape");
    assert_eq!(shown(&workbench, cx), None);
}

#[gpui::test]
fn the_keyboard_stays_in_the_window(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx);
    change(&workbench, &available(), cx);
    let focused = |cx: &mut VisualTestContext| shown(&workbench, cx).unwrap().1.unwrap();
    let mut order = Vec::new();
    for _ in 0..5 {
        cx.simulate_keystrokes("tab");
        order.push(focused(cx));
    }
    assert_eq!(order, [Button::Close, Button::ViewRelease, Button::Skip, Button::Later, Button::Primary]);
    cx.simulate_keystrokes("shift-tab");
    assert_eq!(focused(cx), Button::Later);
    cx.simulate_keystrokes("f1");
    workbench.read_with(cx, |workbench, _| assert!(workbench.quick_inputs.current().is_none(), "no other key gets through"));
    cx.simulate_keystrokes("space");
    assert_eq!(shown(&workbench, cx), None);
}

#[gpui::test]
fn without_the_setting_the_message_box_says_the_result(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx);
    workbench.update(cx, |workbench, _| {
        assert_eq!(workbench.setting("update.showModal"), json!(true), "on by default");
        workbench.update_setting("update.showModal", json!(false));
    });
    change(&workbench, &available(), cx);
    change(&workbench, &State::CheckingForUpdates { explicit: true }, cx);
    assert_eq!(shown(&workbench, cx), None);
    workbench.update(cx, |workbench, _| {
        workbench.update_state = idle(None, true);
        assert!(!workbench.update_modal_handles_idle_result());
    });
}

#[gpui::test]
fn a_link_of_the_notes_never_runs_a_command(cx: &mut TestAppContext) {
    let (workbench, cx) = workbench(cx);
    workbench.update_in(cx, |workbench, window, cx| {
        change_nothing(workbench, "command:workbench.action.showCommands", window, cx);
        change_nothing(workbench, "file:///etc/hosts", window, cx);
    });

    fn change_nothing(workbench: &mut Workbench, link: &str, window: &mut Window, cx: &mut Context<Workbench>) {
        open_notes_link(workbench, link, window, cx);
        assert!(workbench.quick_inputs.current().is_none() && workbench.editors.active().is_none(), "{link}");
    }
}

/// Every text of the window is in the packs the product ships and in the Chinese texts, with the same places for
/// arguments.
#[test]
fn the_texts_exist_in_each_language() {
    let source = include_str!("../update_modal.rs");
    let texts = regex::Regex::new(r#"text(?:_with)?\(\s*"((?:updateModal\.|showUpdateModal)[\w.]*)",\s*"((?:[^"\\]|\\.)*)""#).unwrap();
    let english: Vec<(&str, &str)> = texts.captures_iter(source).map(|found| (found.get(1).unwrap().as_str(), found.get(2).unwrap().as_str())).collect();
    assert!(english.len() > 25);
    let arguments = |text: &str| (0..3).filter(|index| text.contains(&format!("{{{index}}}"))).collect::<Vec<_>>();
    let module = "vs/workbench/contrib/update/browser/updateModal";
    let chinese: Value = serde_json::from_str(include_str!("../../nls/own-texts.json")).unwrap();
    for (key, text) in &english {
        let translated = chinese["zh-cn"][format!("{module}#{key}")].as_str().unwrap_or_else(|| panic!("{key} in Chinese"));
        assert_eq!(arguments(translated), arguments(text), "{key}");
    }
    for language in ["nb", "vi", "id"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../../extensions/builtin/language-pack-{language}/translations/main.i18n.json"));
        let pack: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for (key, text) in &english {
            let translated = pack["contents"][module][key].as_str().unwrap_or_else(|| panic!("{key} in {language}"));
            assert_eq!(arguments(translated), arguments(text), "{key} in {language}");
        }
    }
}
