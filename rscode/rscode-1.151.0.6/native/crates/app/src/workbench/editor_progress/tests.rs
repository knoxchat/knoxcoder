use std::time::Duration;

use gpui::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;

use super::*;
use crate::workbench::goto_symbol::tests::{answer, link, open, run};

fn bar_shown(workbench: &Entity<Workbench>, cx: &mut VisualTestContext) -> bool {
    workbench.update(cx, |workbench, cx| workbench.editor_progress_bar(cx).is_some())
}

/// goToCommands.ts `showWhile(promise, 250)`: the bar shows once the definitions take 250ms and goes with them.
#[gpui::test]
fn go_to_definition_shows_the_bar_after_its_delay_until_the_links_arrive(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = open(cx, "progress", "foo\nbar foo\n");
    run(&workbench, cx, "cursorDown");
    run(&workbench, cx, "editor.action.revealDefinition");
    assert!(!bar_shown(&workbench, cx), "not before its delay");
    cx.executor().advance_clock(Duration::from_millis(250));
    cx.run_until_parked();
    assert!(bar_shown(&workbench, cx));
    answer(&receiver, "$provideDefinition", json!([link(&dir, 1, 1, 4)]), cx);
    assert!(!bar_shown(&workbench, cx));
}

/// progressIndicator.ts 1.148.0: only the latest reporter hides the bar, showing the infinite bar again while it
/// shows keeps it, and a dropped `showWhile` task ends its runner.
#[gpui::test]
fn only_the_latest_reporter_hides_the_bar(cx: &mut TestAppContext) {
    let (workbench, cx, _receiver, _dir) = open(cx, "progress-latest", "foo\n");
    let first = workbench.update(cx, |workbench, cx| workbench.show_editor_progress(Duration::ZERO, cx).unwrap());
    let second = workbench.update(cx, |workbench, cx| workbench.show_editor_progress(Duration::from_secs(5), cx).unwrap());
    assert!(bar_shown(&workbench, cx), "a shown infinite bar keeps showing");
    workbench.update(cx, |workbench, cx| workbench.editor_progress_done(first, cx));
    assert!(bar_shown(&workbench, cx), "the replaced reporter does not hide it");
    workbench.update(cx, |workbench, cx| workbench.editor_progress_done(second, cx));
    assert!(!bar_shown(&workbench, cx));

    let task = workbench.update(cx, |workbench, cx| {
        let pending = cx.spawn(async move |_, _| futures::future::pending::<()>().await);
        workbench.show_editor_progress_while(pending, Duration::ZERO, cx)
    });
    cx.run_until_parked();
    assert!(bar_shown(&workbench, cx));
    drop(task);
    cx.run_until_parked();
    assert!(!bar_shown(&workbench, cx));
}

/// `GroupModelChangeKind.EDITOR_ACTIVE`: another active editor in the group hides the bar.
#[gpui::test]
fn another_active_editor_hides_the_bar(cx: &mut TestAppContext) {
    let (workbench, cx, _receiver, dir) = open(cx, "progress-editor", "foo\n");
    std::fs::write(dir.join("b.txt"), "b").unwrap();
    workbench.update(cx, |workbench, cx| workbench.show_editor_progress(Duration::ZERO, cx).unwrap());
    workbench.update_in(cx, |workbench, window, cx| workbench.open_file(dir.join("b.txt"), true, window, cx));
    cx.run_until_parked();
    assert!(!bar_shown(&workbench, cx));
}
