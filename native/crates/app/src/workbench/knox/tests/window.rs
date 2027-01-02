// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the checkpoints, the tips and the start-up notices of Knox do in the window.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui::{TestAppContext, VisualTestContext};
use knox_host::editor::{Marks, Pick, PickItem, ShowDiff, ShowDocument, Sign, StatusItem, WindowEvent};
use knox_types::{Position, Range, ToastType};

use super::*;
use crate::workbench::knox::editor::uri_text;

const URI_SCHEME: &str = knox_host::checkpoints::SCHEME;

impl Fixture {
    /// Runs the window until `is_true`: something comes from another thread.
    pub(super) fn wait(&self, cx: &mut VisualTestContext, what: &str, is_true: impl Fn(&Workbench) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            cx.run_until_parked();
            if self.workbench.read_with(cx, |workbench, _| is_true(workbench)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let shown = self.workbench.read_with(cx, |workbench, _| {
            let said: Vec<String> = workbench.notifications.model.items.iter().map(|item| item.message.raw.clone()).collect();
            let marks: Vec<String> = workbench.editors.all_editors().map(|editor| format!("{}: {:?}", uri_text(editor), editor.text_decorations.iter().map(|decoration| (decoration.key.as_str(), decoration.start.line)).collect::<Vec<_>>())).collect();
            format!("said {said:?}, marks {marks:?}")
        });
        panic!("waited for {what}: {shown}");
    }

    fn show(&self, cx: &mut VisualTestContext, uri: &str) {
        let request = ShowDocument { uri: uri.to_owned(), preview: Some(false), ..ShowDocument::default() };
        self.ask(cx, |editor| async move { editor.show_document(request).await });
    }

    /// Sets a setting and lets those hear of it who follow it.
    fn set(&self, cx: &mut VisualTestContext, key: &'static str, value: Value) {
        self.workbench.update(cx, |workbench, _| {
            let mut settings = workbench.settings.lock().unwrap();
            settings.configuration.local_user.set_value(key, value);
            settings.configuration.layers_changed();
        });
        for (_, listener) in self.workbench.read_with(cx, |workbench, _| workbench.knox.setting_listeners.lock().unwrap().iter().filter(|(of, _)| *of == key).cloned().collect::<Vec<_>>()) {
            listener();
        }
        cx.run_until_parked();
    }

    /// The result of a command of Knox.
    fn command(&self, cx: &mut VisualTestContext, command: &str, args: Vec<Value>) -> Value {
        let crate::commands::Outcome::Pending(mut answer) = self.workbench.update_in(cx, |workbench, window, cx| workbench.execute_command(command, args, window, cx)) else { panic!("{command} is not of Knox") };
        for _ in 0..1000 {
            cx.run_until_parked();
            if let Some(result) = answer.try_recv().unwrap() {
                return result.unwrap();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("{command} did not end");
    }

    fn text(&self, cx: &mut VisualTestContext, uri: &str) -> String {
        let uri = uri.to_owned();
        self.ask(cx, |editor| async move { editor.document_text(&uri).await }).unwrap()
    }
}

fn range(from: (u32, u32), to: (u32, u32)) -> Range {
    let position = |(line, character)| Position { line, character };
    Range { start: position(from), end: position(to) }
}

fn marks(kind: &'static str, lines: &[u32], sign: Option<Sign>) -> Marks {
    let ranges = lines.iter().map(|line| json!({ "range": { "startLineNumber": line + 1, "startColumn": 1, "endLineNumber": line + 1, "endColumn": 1 }, "hoverMessage": { "value": "why" } })).collect();
    Marks { kind, style: json!({ "isWholeLine": true, "backgroundColor": "#ff000020" }), sign, ranges }
}

/// The lines that have a mark of the kind, for each editor of the file.
fn marked(workbench: &Workbench, kind: &str) -> Vec<Vec<usize>> {
    let lines = |editor: &OpenEditor| editor.text_decorations.iter().filter(|decoration| decoration.key == kind).map(|decoration| decoration.start.line).collect();
    workbench.editors.all_editors().map(lines).collect()
}

#[gpui::test]
fn marks_stand_beside_the_text_with_their_sign_until_they_are_cleared(cx: &mut TestAppContext) {
    let (fixture, cx) = open("marks", cx);
    let (uri, other) = (fixture.file("a.txt", "one\ntwo\nthree\n"), fixture.file("b.txt", "one\ntwo\n"));
    fixture.show(cx, &uri);
    let sign = Sign { color: 0x4caf50, across: 5., down: 5. };
    let (at, closed) = (uri.clone(), other.clone());
    fixture.ask(cx, |editor| async move {
        editor.mark(&closed, vec![marks("knox-test-a", &[0], None)]).await?;
        editor.mark(&at, vec![marks("knox-test-a", &[1, 2], Some(sign)), marks("knox-test-b", &[0], None)]).await
    });
    fixture.workbench.read_with(cx, |workbench, _| {
        assert_eq!((marked(workbench, "knox-test-a"), marked(workbench, "knox-test-b")), (vec![vec![1, 2]], vec![vec![0]]));
    });
    let signs = |cx: &mut VisualTestContext| ["knox-sign-0", "knox-sign-1", "knox-sign-2"].map(|selector| cx.debug_bounds(selector).is_some());
    fixture.workbench.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(signs(cx), [false, true, true]);

    // The next ones take the place of the last ones of their kind only.
    let at = uri.clone();
    fixture.ask(cx, |editor| async move { editor.mark(&at, vec![marks("knox-test-a", &[0], Some(sign))]).await });
    fixture.workbench.read_with(cx, |workbench, _| {
        assert_eq!((marked(workbench, "knox-test-a"), marked(workbench, "knox-test-b")), (vec![vec![0]], vec![vec![0]]));
    });
    fixture.ask(cx, |editor| async move { editor.clear_marks(&["knox-test-a"]).await });
    fixture.workbench.read_with(cx, |workbench, _| {
        assert_eq!((marked(workbench, "knox-test-a"), marked(workbench, "knox-test-b")), (vec![vec![]], vec![vec![0]]));
        assert!(!workbench.editors.decoration_types.contains_key("knox-test-a") && workbench.knox.signs.is_empty());
    });
    cx.run_until_parked();
    assert_eq!(signs(cx), [false; 3]);
}

#[gpui::test]
fn an_edit_of_the_checkpoints_is_one_step_back(cx: &mut TestAppContext) {
    let (fixture, cx) = open("edit", cx);
    let (uri, closed) = (fixture.file("a.txt", "a😀b\ntwo\nthree"), fixture.file("closed.txt", "c"));
    fixture.show(cx, &uri);
    let edit = |cx: &mut VisualTestContext, uri: &str, edits: Vec<(Range, String)>| {
        let uri = uri.to_owned();
        fixture.ask(cx, |editor| async move { editor.edit_document(&uri, edits).await })
    };
    // Its positions count UTF-16, and a range may end behind the last line.
    assert!(edit(cx, &uri, vec![(range((0, 3), (0, 4)), "B".into()), (range((2, 0), (3, 0)), "3\n4".into())]));
    assert_eq!(fixture.text(cx, &uri), "a😀B\ntwo\n3\n4");
    let unsaved = fixture.ask(cx, |editor| async move { editor.unsaved_documents().await });
    assert_eq!(unsaved, std::slice::from_ref(&uri));
    fixture.run(cx, "undo");
    cx.run_until_parked();
    assert_eq!(fixture.text(cx, &uri), "a😀b\ntwo\nthree");
    assert!(!edit(cx, &closed, vec![(range((0, 0), (0, 0)), "x".into())]));
    assert_eq!(fixture.ask(cx, |editor| async move { editor.visible_documents().await }), [uri]);
}

#[gpui::test]
fn files_of_a_checkpoint_open_read_only_and_side_by_side(cx: &mut TestAppContext) {
    let (fixture, cx) = open("revisions", cx);
    fixture.editor.add_text_provider(URI_SCHEME, Arc::new(|uri| Box::pin(async move { Ok(format!("text of {}", uri.rsplit('?').next().unwrap_or_default())) })));
    let uri = |side: &str| format!("{URI_SCHEME}:/a.txt?{side}");
    let texts = |workbench: &Workbench| workbench.editors.all_editors().map(|editor| editor.document().lines.join("\n")).collect::<Vec<_>>();
    let open_now = |cx: &mut VisualTestContext, ask: futures::future::BoxFuture<'static, anyhow::Result<()>>| cx.background_executor.spawn(ask).detach();

    let editor = fixture.editor.clone();
    let request = ShowDocument { uri: uri("one"), beside: true, preview: Some(true), ..ShowDocument::default() };
    open_now(cx, Box::pin(async move { editor.show_document(request).await }));
    fixture.wait(cx, "the file at the checkpoint", |workbench| texts(workbench) == ["text of one"]);
    fixture.workbench.read_with(cx, |workbench, _| assert!(workbench.readonly(URI_SCHEME, Path::new("/a.txt")).is_some()));
    let at = uri("one");
    assert!(!fixture.ask(cx, |editor| async move { editor.edit_document(&at, vec![(range((0, 0), (0, 0)), "x".into())]).await }));

    let editor = fixture.editor.clone();
    let diff = ShowDiff { left: uri("left"), right: uri("right"), title: "a.txt (then ↔ now)".into() };
    open_now(cx, Box::pin(async move { editor.show_diff(diff).await }));
    fixture.wait(cx, "the diff", |workbench| workbench.editors.active().is_some_and(|editor| editor.document().lines[..] == ["text of right"]));
    fixture.workbench.read_with(cx, |workbench, _| {
        let titles: Vec<&str> = workbench.editors.diffs.values().filter_map(|diff| diff.label.as_deref()).collect();
        assert_eq!(titles, ["a.txt (then ↔ now)"]);
        assert_eq!(workbench.groups_in_grid_order().len(), 3, "each beside the one before");
    });
}

/// The engine, the commands and the window together.
#[gpui::test]
fn a_checkpoint_of_the_folder_is_compared_with_the_text_and_restored(cx: &mut TestAppContext) {
    // Not the stores of the user.
    let _global = knox_util::testing::GlobalDir::new();
    let (fixture, cx) = open_folder("checkpoint", Some("work"), cx);
    let uri = fixture.file("work/a.txt", "one\ntwo\nthree\n");
    let window = fixture.workbench.read_with(cx, |workbench, _| workbench.knox.window.clone().unwrap());
    let opening = knox_host::runtime().spawn(async move { window.open_checkpoints().await });
    fixture.wait(cx, "the stores", |_| opening.is_finished());
    fixture.workbench.update(cx, |workbench, cx| workbench.start_file_watcher(cx));
    let is_watched = || fixture.editor.is_watched(&fixture.dir.join("work"));
    fixture.wait(cx, "the watcher", |_| is_watched());

    let first = fixture.command(cx, "knox.checkpoints.create", vec![json!("First")]);
    assert!(first.is_string(), "{first}");
    fixture.show(cx, &uri);
    let at = uri.clone();
    assert!(fixture.ask(cx, |editor| async move { editor.edit_document(&at, vec![(range((1, 0), (1, 3)), "TWO".into())]).await }));
    fixture.command(cx, "knox.checkpoints.showInlineDiff", vec![first.clone()]);
    assert_eq!(fixture.editor.setting("knox.checkpoints.inlineDiff.enabled"), true);
    fixture.wait(cx, "the marks", |workbench| marked(workbench, "knox-diff-modified") == [[1]]);
    assert!(cx.debug_bounds("knox-sign-1").is_some());
    // The marks follow the text.
    let at = uri.clone();
    assert!(fixture.ask(cx, |editor| async move { editor.edit_document(&at, vec![(range((0, 0), (0, 3)), "ONE".into())]).await }));
    fixture.wait(cx, "more marks", |workbench| marked(workbench, "knox-diff-modified") == [[0, 1]]);

    fixture.command(cx, "knox.checkpoints.restoreBlock", vec![json!(uri), json!(0), json!(1)]);
    assert_eq!(fixture.text(cx, &uri), "one\ntwo\nthree\n");
    fixture.wait(cx, "no marks", |workbench| marked(workbench, "knox-diff-modified") == [[0; 0]]);
    fixture.command(cx, "knox.checkpoints.blame", Vec::new());
    fixture.wait(cx, "the blame", |workbench| marked(workbench, "knox-blame") == [[0]]);

    // What another program writes is in the next checkpoint, and goes with the restore of the first.
    std::fs::write(fixture.dir.join("work/b.txt"), "new\n").unwrap();
    // There is nothing new until the watcher tells of it.
    let is_new = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        fixture.command(cx, "knox.checkpoints.create", vec![json!("Second")]).is_string()
    });
    assert!(is_new);
    let restored = fixture.command(cx, "knox.checkpoints.restore", vec![json!({ "checkpointId": first, "direct": true })]);
    assert_eq!((&restored["success"], fixture.dir.join("work/b.txt").exists()), (&json!(true), false));
}

#[gpui::test]
fn knox_hears_what_other_programs_write(cx: &mut TestAppContext) {
    let (fixture, cx) = open_folder("watch", Some("work"), cx);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let hear = heard.clone();
    fixture.editor.on_window_event(Arc::new(move |event| {
        if let WindowEvent::Files(changes) = event {
            hear.lock().unwrap().extend(changes.clone());
        }
    }));
    let folder = fixture.dir.join("work");
    assert!(!fixture.editor.is_watched(&folder));
    fixture.workbench.update(cx, |workbench, cx| workbench.start_file_watcher(cx));
    fixture.wait(cx, "the watcher", |_| fixture.editor.is_watched(&folder));
    fixture.file("work/new.txt", "new");
    let created = (folder.join("new.txt"), knox_host::editor::ChangeType::Created);
    fixture.wait(cx, "the new file", |_| heard.lock().unwrap().contains(&created));
}

/// CPG-23: the command opens the page, and only one of it.
#[gpui::test]
fn the_view_of_the_checkpoints_is_the_graph(cx: &mut TestAppContext) {
    let (fixture, cx) = open("graph", cx);
    for _ in 0..2 {
        fixture.run(cx, "knox.checkpoints.view");
        fixture.wait(cx, "the graph", |workbench| workbench.editors.active().and_then(Page::of) == Some(Page::CheckpointGraph));
        fixture.workbench.read_with(cx, |workbench, _| assert_eq!((workbench.editors.editors.len(), workbench.quick_inputs.current().is_none()), (1, true)));
    }
}

#[gpui::test]
fn knox_hears_of_folders_saved_edited_and_closed_documents(cx: &mut TestAppContext) {
    let (fixture, cx) = open("events", cx);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let hear = heard.clone();
    fixture.editor.on_window_event(Arc::new(move |event| hear.lock().unwrap().push(event.clone())));
    let uri = fixture.file("a.txt", "one\n");
    // As the user opens it. A document that an extension or Knox opened stays for three minutes without an editor.
    fixture.workbench.update_in(cx, |workbench, window, cx| workbench.open_file(fixture.dir.join("a.txt"), true, window, cx));
    let edit = |cx: &mut VisualTestContext, text: &'static str| {
        let uri = uri.clone();
        assert!(fixture.ask(cx, |editor| async move { editor.edit_document(&uri, vec![(range((0, 0), (0, 0)), text.into())]).await }));
    };
    edit(cx, "a");
    assert_eq!(*heard.lock().unwrap(), [], "nobody follows the edits");
    fixture.editor.follow_edits(true);
    edit(cx, "b");
    fixture.editor.follow_edits(false);
    edit(cx, "c");
    fixture.run(cx, "workbench.action.files.save");
    fixture.wait(cx, "the save", |workbench| workbench.editors.all_editors().all(|editor| !editor.is_dirty()));
    fixture.workbench.update(cx, |workbench, _| workbench.knox_folders_changed());
    assert_eq!(*heard.lock().unwrap(), [WindowEvent::Edited(uri.clone()), WindowEvent::Saved(uri.clone()), WindowEvent::Folders]);
    heard.lock().unwrap().clear();
    fixture.run(cx, "workbench.action.closeActiveEditor");
    fixture.wait(cx, "the closed document", |_| *heard.lock().unwrap() == [WindowEvent::Closed(uri.clone())]);
}

#[gpui::test]
fn a_text_that_an_edit_puts_in_is_heard_and_a_key_is_not(cx: &mut TestAppContext) {
    let (fixture, cx) = open("inserted", cx);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let hear = heard.clone();
    fixture.editor.on_did_insert_text(Arc::new(move |document, text| hear.lock().unwrap().push((document.to_owned(), text.to_owned()))));
    let uri = fixture.file("a.txt", "one\ntwo\n");
    fixture.show(cx, &uri);
    for texts in [vec!["a"], vec!["let x", " = 1;"], vec![""]] {
        let (uri, edits) = (uri.clone(), texts.into_iter().zip(0..).map(|(text, line)| (range((line, 0), (line, 1)), text.to_owned())).collect());
        assert!(fixture.ask(cx, |editor| async move { editor.edit_document(&uri, edits).await }));
    }
    let heard = heard.lock().unwrap();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!(heard[0].0, uri);
    // The changes of one edit come from the last to the first, as in VS Code.
    assert_eq!(heard[0].1, " = 1;let x");
}

#[gpui::test]
fn a_setting_of_the_workspace_is_not_one_of_the_user(cx: &mut TestAppContext) {
    let (fixture, cx) = open_folder("workspace-setting", Some("work"), cx);
    const KEY: &str = "knoxchat.memoryBrain.workspaceEnabled";
    fixture.ask(cx, |editor| async move { editor.set_workspace_setting(KEY, Some(json!(false))).await });
    let read = |path: &str| serde_json::from_str::<Value>(&std::fs::read_to_string(fixture.dir.join(path)).unwrap_or_else(|_| "{}".into())).unwrap();
    assert_eq!((read("work/.vscode/settings.json"), read("User/settings.json")), (json!({ KEY: false }), json!({})));
    assert_eq!((fixture.editor.setting(KEY), fixture.editor.has_workspace_value(KEY)), (json!(false), true));
    fixture.ask(cx, |editor| async move { editor.set_workspace_setting(KEY, None).await });
    assert!(!fixture.editor.has_workspace_value(KEY));
    assert_eq!((read("work/.vscode/settings.json"), fixture.editor.setting(KEY)), (json!({}), json!(true)));
}

#[gpui::test]
fn a_window_waits_for_what_the_agent_still_stores(cx: &mut TestAppContext) {
    let (fixture, cx) = open("end", cx);
    let core = fixture.workbench.read_with(cx, |workbench, _| workbench.knox.window.as_ref().unwrap().core().cloned()).expect("the window has an agent");
    let stored = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let store = stored.clone();
    drop(core.spawn_to_end(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        store.store(true, std::sync::atomic::Ordering::SeqCst);
    }));
    let ended = fixture.workbench.update(cx, |workbench, _| workbench.end_knox_views());
    knox_host::runtime().block_on(ended);
    assert!(stored.load(std::sync::atomic::Ordering::SeqCst));
}

#[gpui::test]
fn settings_and_the_state_of_pages_are_kept(cx: &mut TestAppContext) {
    let (fixture, cx) = open("state", cx);
    for value in [json!({ "tab": 1 }), json!([2])] {
        fixture.ask(cx, |editor| async move { editor.set_page_state("graph", value).await });
    }
    fixture.ask(cx, |editor| async move { editor.set_page_state("other", json!(true)).await });
    let state = |cx: &mut VisualTestContext, key: &'static str| fixture.ask(cx, |editor| async move { editor.page_state(key).await });
    assert_eq!([state(cx, "graph"), state(cx, "other"), state(cx, "none")], [Some(json!([2])), Some(json!(true)), None]);
    assert!(!fixture.ask(cx, |editor| async move { editor.has_extension("knoxchat.knoxchat").await }));
}

#[gpui::test]
fn a_question_has_a_button_to_call_it_off(cx: &mut TestAppContext) {
    let (fixture, cx) = open("question", cx);
    let ask = |buttons: &[&str]| {
        let buttons: Vec<String> = buttons.iter().map(|button| (*button).to_owned()).collect();
        move |editor: Arc<dyn knox_host::Editor>| async move { editor.ask(ToastType::Warning, "Restore?", &buttons).await }
    };
    let workbench = fixture.workbench.clone();
    let press = |button: &'static str| {
        let workbench = workbench.clone();
        move |cx: &mut VisualTestContext| {
            workbench.update(cx, |workbench, cx| {
                let buttons = &workbench.dialogs.first().expect("it asks").dialog.buttons;
                let index = buttons.iter().rposition(|shown| shown.label == button).expect("the button is there");
                workbench.close_custom_dialog(index, cx);
            });
        }
    };
    assert_eq!(fixture.ask_while(cx, ask(&["Restore", "Preview"]), press("Preview")), Some(1));
    assert_eq!(fixture.ask_while(cx, ask(&["Restore"]), press("Cancel")), None);
    // Its own Cancel is a button like the others.
    assert_eq!(fixture.ask_while(cx, ask(&["Restore", "Cancel"]), press("Cancel")), Some(1));
}

#[gpui::test]
fn only_a_message_with_buttons_waits_for_the_user(cx: &mut TestAppContext) {
    let (fixture, cx) = open("message", cx);
    assert_eq!(fixture.ask(cx, |editor| async move { editor.notify(ToastType::Info, "Done", &[]).await }), None);
    let workbench = fixture.workbench.clone();
    let press = |cx: &mut VisualTestContext| {
        workbench.update(cx, |workbench, _| {
            let key = workbench.notifications.model.items.iter().find(|item| item.message.raw == "Again?").expect("it shows").key;
            workbench.notifications.replies.remove(&key).expect("it waits").send(Ok(json!(0))).unwrap();
        });
    };
    let pressed = fixture.ask_while(cx, |editor| async move { editor.notify(ToastType::Info, "Again?", &["Retry".into()]).await }, press);
    assert_eq!(pressed.as_deref(), Some("Retry"));
}

#[gpui::test]
fn several_items_are_picked_with_some_checked_before(cx: &mut TestAppContext) {
    let (fixture, cx) = open("many", cx);
    let item = |label: &str| PickItem { label: label.into(), ..PickItem::default() };
    let pick = Pick { items: ["a", "b", "c"].map(item).into(), ..Pick::default() };
    let picked = fixture.ask_while(cx, |editor| async move { editor.pick_many(pick, &[0, 2]).await }, |cx| fixture.run(cx, "quickInput.accept"));
    assert_eq!(picked, Some(vec![0, 2]));
    let pick = Pick { items: vec![item("a")], ..Pick::default() };
    assert_eq!(fixture.ask_while(cx, |editor| async move { editor.pick_many(pick, &[0]).await }, |cx| fixture.run(cx, "workbench.action.closeQuickOpen")), None);
}

#[gpui::test]
fn the_progress_shows_until_it_is_dropped_and_can_be_cancelled(cx: &mut TestAppContext) {
    let (fixture, cx) = open("progress", cx);
    let progress = fixture.editor.progress("Creating a checkpoint");
    progress.report(40., "Scanning");
    cx.run_until_parked();
    let shown = |cx: &mut VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| workbench.notifications.model.items.iter().map(|item| item.message.raw.clone()).collect::<Vec<_>>());
    assert_eq!(shown(cx), ["Creating a checkpoint: Scanning"]);
    drop(progress);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(5));
    cx.run_until_parked();
    assert_eq!(shown(cx), Vec::<String>::new());

    let progress = fixture.editor.progress("Restoring");
    cx.run_until_parked();
    assert!(!progress.is_cancelled());
    // The button of the notification.
    fixture.workbench.update(cx, |workbench, _| {
        let key = workbench.notifications.model.items[0].key;
        workbench.notifications.replies.remove(&key).expect("it has a button").send(Ok(json!(0))).unwrap();
    });
    cx.run_until_parked();
    assert!(progress.is_cancelled());
}

#[gpui::test]
fn output_goes_to_channels_of_the_window(cx: &mut TestAppContext) {
    let (fixture, cx) = open("output", cx);
    for line in ["first", "second"] {
        fixture.editor.append_output("Knox Judgments", line.into());
    }
    cx.run_until_parked();
    let file = fixture.workbench.read_with(cx, |workbench, _| workbench.output.channel("knox.Knox Judgments").expect("the channel is there").file.clone());
    assert_eq!(std::fs::read_to_string(file).unwrap().lines().collect::<Vec<_>>(), ["first", "second"]);
    fixture.ask(cx, |editor| async move { editor.show_output("Knox Judgments").await });
    fixture.workbench.read_with(cx, |workbench, _| assert_eq!(workbench.output.active.as_deref(), Some("knox.Knox Judgments")));
}

#[gpui::test]
fn the_judgments_have_an_entry_in_the_status_bar(cx: &mut TestAppContext) {
    let (fixture, cx) = open("judgments", cx);
    let item = |text: &str| StatusItem { text: text.into(), tooltip: "Judgments".into(), command: "knoxchat.showJevLog" };
    let texts = |cx: &mut VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| workbench.status_entries.iter().filter(|entry| entry.entry_id == "knox.jev").map(|entry| entry.text.clone()).collect::<Vec<_>>());
    for (shown, expected) in [(Some(item("1")), vec!["1"]), (Some(item("2")), vec!["2"]), (None, vec![])] {
        fixture.editor.set_judgments_item(shown);
        cx.run_until_parked();
        assert_eq!(texts(cx), expected);
    }
}

/// The texts of the tips in the active editor.
fn tips(workbench: &Workbench, kind: &str) -> usize {
    workbench.editors.active().map_or(0, |editor| editor.text_decorations.iter().filter(|decoration| decoration.key == kind).count())
}

#[gpui::test]
fn the_tip_comes_when_a_selection_rests_and_goes_with_it(cx: &mut TestAppContext) {
    let (fixture, cx) = open("tips", cx);
    let uri = fixture.file("a.txt", "one\ntwo\n");
    fixture.show(cx, &uri);
    let shown = |cx: &mut VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| tips(workbench, "knox-tip"));
    let rest = |cx: &mut VisualTestContext, time: Duration| {
        cx.run_until_parked();
        cx.executor().advance_clock(time);
        cx.run_until_parked();
    };
    fixture.run(cx, "editor.action.selectAll");
    rest(cx, knox_host::tips::DELAY);
    assert_eq!(shown(cx), 0, "the setting is off");

    fixture.run(cx, "cursorTop");
    fixture.set(cx, knox_host::tips::SETTING, json!(true));
    fixture.run(cx, "editor.action.selectAll");
    rest(cx, knox_host::tips::DELAY / 2);
    assert_eq!(shown(cx), 0);
    rest(cx, knox_host::tips::DELAY / 2);
    assert_eq!(shown(cx), 5, "a frame and four texts");
    fixture.run(cx, "cursorTop");
    rest(cx, Duration::ZERO);
    assert_eq!(shown(cx), 0);

    // A selection that is gone before it rested has no tip.
    fixture.run(cx, "editor.action.selectAll");
    rest(cx, knox_host::tips::DELAY / 2);
    fixture.run(cx, "cursorTop");
    rest(cx, knox_host::tips::DELAY * 2);
    assert_eq!(shown(cx), 0);
    fixture.run(cx, "editor.action.selectAll");
    rest(cx, knox_host::tips::DELAY);
    fixture.set(cx, knox_host::tips::SETTING, json!(false));
    assert_eq!(shown(cx), 0);
}

#[gpui::test]
fn an_empty_file_has_a_tip_until_it_has_text(cx: &mut TestAppContext) {
    let (fixture, cx) = open("empty", cx);
    let (empty, full) = (fixture.file("empty.txt", ""), fixture.file("full.txt", "text"));
    fixture.set(cx, knox_host::tips::SETTING, json!(true));
    let shown = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        fixture.workbench.read_with(cx, |workbench, _| tips(workbench, "knox-tip-empty"))
    };
    fixture.show(cx, &full);
    assert_eq!(shown(cx), 0);
    fixture.show(cx, &empty);
    assert_eq!(shown(cx), 1);
    let at = empty.clone();
    fixture.ask(cx, |editor| async move { editor.edit_document(&at, vec![(range((0, 0), (0, 0)), "x".into())]).await });
    assert_eq!(shown(cx), 0);
    fixture.run(cx, "undo");
    assert_eq!(shown(cx), 1);
}

/// How long the window needs for the marks of a large document, with `--ignored --nocapture`.
#[gpui::test]
#[ignore = "a measurement"]
fn time_of_marks(cx: &mut TestAppContext) {
    let (fixture, cx) = open("time", cx);
    let text: String = (0..50_000).map(|line| format!("let value_{line} = {line};\n")).collect();
    let uri = fixture.file("large.rs", &text);
    fixture.show(cx, &uri);
    for count in [0, 100, 5_000, 50_000] {
        let lines: Vec<u32> = (0..count).map(|index| index * (50_000 / count.max(1))).collect();
        let start = std::time::Instant::now();
        let read = vec![checkpoints::ReadMarks::new(marks("knox-time", &lines, Some(Sign { color: 0x4caf50, across: 5., down: 5. })))];
        let parsed = start.elapsed();
        let shown = fixture.workbench.update(cx, |workbench, cx| {
            let start = std::time::Instant::now();
            workbench.mark_for_knox(&uri, read, cx);
            start.elapsed()
        });
        eprintln!("{count} marks: read on Knox's thread in {parsed:?}, taken by the window in {shown:?}");
        for name in ["frame", "edit and frame"] {
            let start = std::time::Instant::now();
            fixture.workbench.update_in(cx, |workbench, window, cx| {
                if name != "frame" {
                    drop(workbench.execute_command("type", vec![json!({ "text": "x" })], window, cx));
                }
                cx.notify();
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            eprintln!("  {name}: {:?}", start.elapsed());
        }
    }
}
