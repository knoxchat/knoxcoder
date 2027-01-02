// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;

#[test]
fn the_title_bar_has_memory_checkpoints_history_and_settings_in_that_order() {
    let menus = menus();
    let ids: Vec<_> = menus.iter().map(|item| match &item.entry { crate::menus::Entry::Command { id, .. } => id.as_str(), _ => "" }).collect();
    assert_eq!(ids, ["openMemory", "openCheckpointGraph", "openHistory", "openSettings"].map(|name| format!("workbench.action.knox.titlebar.{name}")));
    assert!(menus.iter().all(|item| item.menu == MenuId::TitleBar && item.group == "0_leading"));
    assert_eq!(command_icons().count(), 4);
}

#[test]
fn every_page_draws_an_icon_it_has() {
    for info in &PAGES {
        assert!(icon_svg(info.icon).is_some_and(|svg| svg.starts_with(b"<")) || crate::codicons::is_registered(info.icon), "{}", info.icon);
    }
}

#[test]
fn the_chat_language_follows_the_choice_then_the_display_language() {
    assert_eq!(resolve_language(Some("en"), "zh-cn"), "en");
    assert_eq!(resolve_language(Some("zh"), "en"), "zh");
    assert_eq!(resolve_language(None, "zh-TW"), "zh");
    assert_eq!(resolve_language(Some("fr"), "fr"), "en");
}

#[test]
fn the_workbench_names_knox_in_chinese_too() {
    let own: Value = serde_json::from_str(include_str!("../../nls/own-texts.json")).unwrap();
    let pages = PAGES.iter().map(|info| info.path);
    let buttons = PAGES.iter().filter_map(|info| info.command);
    let commands = PALETTE_COMMANDS.iter().map(|(id, ..)| *id);
    let missing: Vec<&str> = pages.chain(buttons).chain(commands).chain([SWITCH_LANGUAGE, "dark"]).filter(|key| !own["zh-cn"][format!("knox#{key}")].is_string()).collect();
    assert_eq!(missing, [""; 0]);
}

struct Fixture {
    dir: PathBuf,
    workbench: gpui::Entity<Workbench>,
    editor: Arc<dyn knox_host::Editor>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A window with Knox started in it, and the editor as Knox sees it.
fn open<'a>(name: &str, cx: &'a mut gpui::TestAppContext) -> (Fixture, &'a mut gpui::VisualTestContext) {
    open_folder(name, None, cx)
}

/// The same with a folder of the fixture's as the workspace, and with the settings of Knox.
fn open_folder<'a>(name: &str, folder: Option<&str>, cx: &'a mut gpui::TestAppContext) -> (Fixture, &'a mut gpui::VisualTestContext) {
    open_with(name, folder, true, cx)
}

/// The same, where Knox starts with the window or waits for the test.
fn open_with<'a>(name: &str, folder: Option<&str>, starts: bool, cx: &'a mut gpui::TestAppContext) -> (Fixture, &'a mut gpui::VisualTestContext) {
    // Knox works on its own threads.
    cx.executor().allow_parking();
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("knox-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(folder.unwrap_or_default())).unwrap();
    let workspace = folder.map(|folder| config::workspace::Workspace::folder(dir.join(folder)));
    let settings = match &workspace {
        Some(workspace) => {
            let manifest: Value = serde_json::from_str(include_str!("../../../../../../extensions/builtin/knox/package.json")).unwrap();
            let registry = config::registry::Registry::with_extensions(&[("vscode.knox", &manifest)]);
            Arc::new(std::sync::Mutex::new(config::service::Settings::load(registry, dir.join("User"), Some(workspace.clone()))))
        }
        None => {
            // macOS asks with dialogs of its own, which a test cannot answer.
            std::fs::create_dir_all(dir.join("User")).unwrap();
            std::fs::write(dir.join("User/settings.json"), r#"{ "window.dialogStyle": "custom" }"#).unwrap();
            Arc::new(std::sync::Mutex::new(config::service::Settings::load(config::registry::Registry::with_extensions(&[]), dir.join("User"), None)))
        }
    };
    let host = crate::host_sync::HostSync::new(std::sync::mpsc::channel().0);
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, workspace, crate::languages::Languages::new(&[]), settings, host, cx));
    let editor = workbench.update_in(cx, |workbench, window, cx| {
        if starts {
            workbench.start_knox(&dir, window, cx);
        }
        let (editor, jobs) = editor::WorkbenchEditor::new(workbench, dir.clone());
        workbench.serve_knox(jobs, window, cx);
        editor
    });
    cx.update(|window, _| window.activate_window());
    let fixture = Fixture { dir, workbench, editor: Arc::new(editor) };
    fixture.settle(cx);
    (fixture, cx)
}

impl Fixture {
    /// Knox asks from another thread; here from the test's background executor.
    fn ask<T: Send + 'static, F: Future<Output = anyhow::Result<T>> + Send + 'static>(&self, cx: &mut gpui::VisualTestContext, ask: impl FnOnce(Arc<dyn knox_host::Editor>) -> F) -> T {
        self.ask_while(cx, ask, |_| {})
    }

    /// The same for a question that `user` answers.
    fn ask_while<T: Send + 'static, F: Future<Output = anyhow::Result<T>> + Send + 'static>(
        &self,
        cx: &mut gpui::VisualTestContext,
        ask: impl FnOnce(Arc<dyn knox_host::Editor>) -> F,
        user: impl FnOnce(&mut gpui::VisualTestContext),
    ) -> T {
        let answer = cx.background_executor.spawn(ask(self.editor.clone()));
        cx.run_until_parked();
        user(cx);
        cx.run_until_parked();
        futures::FutureExt::now_or_never(answer).expect("the window answers").unwrap()
    }

    /// The window has done all jobs that Knox has for it so far. `run_until_parked` alone can return before: while a thread
    /// of Knox is waking the window, a job of the test wakes nobody, and is done a little later.
    fn settle(&self, cx: &mut gpui::VisualTestContext) {
        cx.run_until_parked();
        let (done, is_done) = std::sync::mpsc::channel();
        self.workbench.read_with(cx, |workbench, _| {
            workbench.knox.do_later(move |_, _, _| {
                let _ = done.send(());
            });
        });
        for _ in 0..2000 {
            cx.run_until_parked();
            // Without Knox there is no queue, and `done` is gone.
            if is_done.try_recv() != Err(std::sync::mpsc::TryRecvError::Empty) {
                return cx.run_until_parked();
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the window does not do the jobs of Knox");
    }

    /// Waits for what also depends on Knox's own threads, up to two seconds.
    fn comes_true(&self, cx: &mut gpui::VisualTestContext, is_true: impl Fn(&Self, &mut gpui::VisualTestContext) -> bool) -> bool {
        (0..200).any(|_| {
            cx.executor().advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
            is_true(self, cx) || {
                std::thread::sleep(std::time::Duration::from_millis(10));
                false
            }
        })
    }

    fn run(&self, cx: &mut gpui::VisualTestContext, command: &str) {
        self.workbench.update_in(cx, |workbench, window, cx| drop(workbench.execute_command(command, Vec::new(), window, cx)));
    }

    fn file(&self, name: &str, text: &str) -> String {
        let path = self.dir.join(name);
        std::fs::write(&path, text).unwrap();
        knox_util::uri::editor_uri(&path)
    }
}

#[gpui::test]
fn the_chat_opens_at_the_start_and_keeps_the_secondary_side_bar(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("pinned", cx);
    let containers = |part, cx: &mut gpui::VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| workbench.part_tabs(part).iter().map(|tab| tab.id).collect::<Vec<_>>());
    assert!(fixture.workbench.read_with(cx, |workbench, _| workbench.is_part_visible(Part::AuxiliaryBar)));
    assert_eq!(containers(Part::AuxiliaryBar, cx), [KNOX_CONTAINER]);
    let in_panel = containers(Part::Panel, cx);
    fixture.workbench.update_in(cx, |workbench, window, cx| {
        workbench.move_view_container(KNOX_CONTAINER, Part::Panel, window, cx);
        workbench.move_view_container(in_panel[0], Part::AuxiliaryBar, window, cx);
    });
    assert_eq!((containers(Part::AuxiliaryBar, cx), containers(Part::Panel, cx)), (vec![KNOX_CONTAINER], in_panel));
}

#[gpui::test]
fn every_contributed_command_has_a_handler(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("commands", cx);
    let manifest: Value = serde_json::from_str(include_str!("../../../../../../extensions/builtin/knox/package.json")).unwrap();
    let commands = manifest["contributes"]["commands"].as_array().unwrap().iter().map(|command| command["command"].as_str().unwrap());
    let is_handled = |id: &str, cx: &mut gpui::VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| workbench.commands.get(id).is_some());
    let missing: Vec<&str> = commands.filter(|id| !is_handled(id, cx)).collect();
    assert_eq!(missing, Vec::<&str>::new());
}

#[gpui::test]
fn a_command_of_knox_runs_and_tells_what_went_wrong(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("run", cx);
    fixture.run(cx, "knoxchat.selectFilesAsContext");
    let shown = |cx: &mut gpui::VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| !workbench.notifications.model.items.is_empty());
    for _ in 0..200 {
        cx.run_until_parked();
        if shown(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("nothing was said");
}

#[gpui::test]
fn knox_opens_edits_and_saves_files_in_the_window(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("files", cx);
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hear = heard.clone();
    fixture.editor.on_did_change_active_file(Arc::new(move |uri| hear.lock().unwrap().push(uri)));
    let (a, b) = (fixture.file("a.txt", "one\ntwo\n"), fixture.file("b b.txt", "b"));
    let show = |uri: &String, selection| knox_host::editor::ShowDocument { uri: uri.clone(), first_group: true, preview: Some(false), selection, ..Default::default() };

    let (uri, other) = (show(&a, None), show(&b, None));
    fixture.ask(cx, |editor| async move { editor.show_document(uri).await });
    fixture.ask(cx, |editor| async move { editor.show_document(other).await });
    assert_eq!(*heard.lock().unwrap(), [a.clone(), b.clone()]);
    let tabs = fixture.ask(cx, |editor| async move { editor.tabs().await });
    assert_eq!(tabs[0].iter().map(|tab| tab.uri.clone()).collect::<Vec<_>>(), [a.clone(), b]);

    let line = knox_types::Position { line: 1, character: 0 };
    let lines = show(&a, Some(knox_types::Range { start: line, end: line }));
    fixture.ask(cx, |editor| async move { editor.show_document(lines).await });
    let active = fixture.ask(cx, |editor| async move { editor.active_file().await }).unwrap();
    assert_eq!((active.path, active.contents.as_str(), active.cursor_line, active.is_untitled), (a.clone(), "one\ntwo\n", Some(2), false));

    let uri = a.clone();
    assert!(fixture.ask(cx, |editor| async move { editor.write_document(&uri, "one\n2\n").await }));
    assert_eq!(std::fs::read_to_string(fixture.dir.join("a.txt")).unwrap(), "one\n2\n");
    let uri = a.clone();
    assert_eq!(fixture.ask(cx, |editor| async move { editor.document_text(&uri).await }).as_deref(), Some("one\n2\n"));
    // Deleted outside, and then written again as the tab still shows it.
    std::fs::remove_file(fixture.dir.join("a.txt")).unwrap();
    let uri = a.clone();
    assert!(fixture.ask(cx, |editor| async move { editor.write_document(&uri, "one\n2\n").await }));
    assert_eq!(std::fs::read_to_string(fixture.dir.join("a.txt")).unwrap(), "one\n2\n");
    let closed = fixture.file("closed.txt", "c");
    assert!(!fixture.ask(cx, |editor| async move { editor.write_document(&closed, "d").await }));

    // A Knox page is no text editor.
    fixture.workbench.update_in(cx, |workbench, window, cx| workbench.open_knox_page(Page::Memory, window, cx));
    assert_eq!(fixture.ask(cx, |editor| async move { editor.active_file().await }), None);
}

#[gpui::test]
fn a_text_without_a_file_is_read_only_and_keeps_its_tab(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("virtual", cx);
    for text in ["first", "second"] {
        fixture.ask(cx, |editor| async move { editor.show_virtual_document("Prompt", text).await });
    }
    let active = fixture.ask(cx, |editor| async move { editor.active_file().await }).unwrap();
    assert_eq!((active.path.as_str(), active.contents.as_str()), ("knoxchat:Prompt", "second"));
    fixture.workbench.read_with(cx, |workbench, _| {
        assert_eq!(workbench.editors.editors.len(), 1);
        assert!(workbench.readonly(VIRTUAL_SCHEME, Path::new("Prompt")).is_some());
    });
}

#[gpui::test]
fn knox_sets_breakpoints_and_reads_settings(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("breakpoints", cx);
    fixture.file("a.c", "1\n2\n");
    let path = fixture.dir.join("a.c");
    let count = |cx: &mut gpui::VisualTestContext| fixture.workbench.read_with(cx, |workbench, _| workbench.debug.model.breakpoints.len());
    let at = path.clone();
    fixture.ask(cx, |editor| async move { editor.add_breakpoint(&at, 2).await });
    assert_eq!(count(cx), 1);
    let at = path.clone();
    fixture.ask(cx, |editor| async move { editor.remove_breakpoints(&at, 1).await });
    assert_eq!(count(cx), 1);
    fixture.ask(cx, |editor| async move { editor.remove_breakpoints(&path, 2).await });
    assert_eq!(count(cx), 0);
    assert_eq!(fixture.editor.setting("editor.tabSize"), json!(4));
    assert_eq!(fixture.editor.setting("knoxchat.unknown"), Value::Null);
    assert_eq!(fixture.ask(cx, |editor| async move { editor.debug_session().await }), None);
}

#[gpui::test]
fn a_copy_in_an_editor_is_kept_for_the_clipboard_context(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("copy", cx);
    let uri = fixture.file("a.txt", "copied");
    fixture.ask(cx, |editor| async move { editor.show_document(knox_host::editor::ShowDocument { uri, ..Default::default() }).await });
    fixture.workbench.update_in(cx, |workbench, window, cx| {
        for command in ["editor.action.selectAll", "editor.action.clipboardCopyAction"] {
            drop(workbench.execute_command(command, Vec::new(), window, cx));
        }
    });
    let state = fixture.ask(cx, |editor| async move { editor.workspace_state(COPY_BUFFER_KEY).await }).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&state).unwrap()["text"], "copied");
}

mod extension_host;
mod extensions;
mod services;
mod views;
mod window;

mod inline_diffs {
    use super::*;
    use crate::commands::Outcome;
    use knox_host::editor::{DiffEvent, StartDiff};
    use knox_types::{DiffLine, DiffLineType};

    /// Says `=a`, `-a` or `+a` for each line.
    fn lines(text: &str) -> Vec<DiffLine> {
        let kind = |sign: &str| match sign {
            "=" => DiffLineType::Same,
            "-" => DiffLineType::Old,
            _ => DiffLineType::New,
        };
        text.split_whitespace().map(|item| DiffLine { kind: kind(&item[..1]), line: item[1..].to_owned() }).collect()
    }

    struct Open<'a> {
        fixture: Fixture,
        cx: &'a mut gpui::VisualTestContext,
        uri: String,
        events: Arc<std::sync::Mutex<Vec<DiffEvent>>>,
    }

    impl Open<'_> {
        /// Starts a change of the file's `range` and streams `text`.
        fn stream(&mut self, range: Option<std::ops::Range<u32>>, text: &str) -> u64 {
            let request = StartDiff { uri: self.uri.clone(), lines: range, stream_id: Some("s".into()) };
            let id = self.fixture.ask(self.cx, |editor| async move { editor.start_diff(request).await }).expect("the file is open").id;
            assert!(self.push(id, text));
            id
        }

        fn push(&mut self, id: u64, text: &str) -> bool {
            let lines = lines(text);
            self.fixture.ask(self.cx, |editor| async move { editor.push_diff_lines(id, lines).await })
        }

        fn finish(&mut self, id: u64) {
            self.fixture.ask(self.cx, |editor| async move { editor.finish_diff(id).await });
        }

        fn run(&mut self, command: &str, args: Vec<Value>) {
            let outcome = self.fixture.workbench.update_in(self.cx, |workbench, window, cx| workbench.execute_command(command, args, window, cx));
            assert!(matches!(outcome, Outcome::Ready(Ok(_))), "{command}");
            self.cx.run_until_parked();
        }

        fn text(&mut self) -> String {
            let uri = self.uri.clone();
            self.fixture.ask(self.cx, |editor| async move { editor.document_text(&uri).await }).unwrap().replace('\n', " ")
        }

        /// The line and command of each lens that is drawn.
        fn lenses(&mut self) -> Vec<(usize, String)> {
            self.fixture.workbench.read_with(self.cx, |workbench, _| {
                let title = |lens: &Value| lens["title"].as_str().unwrap().to_owned();
                workbench.inline_diff_lenses(workbench.editors.active().unwrap()).iter().map(|(line, lens)| (*line, title(lens))).collect()
            })
        }

        fn context(&mut self, key: &str) -> Value {
            let mut context = KeyContext::default();
            self.fixture.workbench.read_with(self.cx, |workbench, _| workbench.inline_diff_context(&mut context));
            context.get(key).cloned().unwrap_or_default()
        }

        fn statuses(&self) -> Vec<(Option<String>, u32)> {
            let state = |event: &DiffEvent| match event {
                DiffEvent::State(state) => Some((state.status.clone(), state.num_diffs.unwrap())),
                DiffEvent::Settled { .. } => None,
            };
            self.events.lock().unwrap().iter().filter_map(state).collect()
        }

        fn settled(&self) -> Vec<bool> {
            let accepted = |event: &DiffEvent| if let DiffEvent::Settled { accepted, .. } = event { Some(*accepted) } else { None };
            self.events.lock().unwrap().iter().filter_map(accepted).collect()
        }
    }

    fn file<'a>(name: &str, text: &str, cx: &'a mut gpui::TestAppContext) -> Open<'a> {
        let (fixture, cx) = open(name, cx);
        let uri = fixture.file("a.txt", text);
        let shown = knox_host::editor::ShowDocument { uri: uri.clone(), ..Default::default() };
        fixture.ask(cx, |editor| async move { editor.show_document(shown).await });
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hear = events.clone();
        fixture.editor.on_diff_event(Arc::new(move |event| hear.lock().unwrap().push(event)));
        cx.run_until_parked();
        Open { fixture, cx, uri, events }
    }

    #[gpui::test]
    fn a_change_streams_into_the_text_and_accept_keeps_the_new_lines(cx: &mut gpui::TestAppContext) {
        let mut open = file("diff-accept", "a\nb\nc\nd", cx);
        let id = open.stream(None, "=a -b +B +B2");
        assert_eq!(open.text(), "a b B B2 c d");
        assert_eq!((open.context("knoxchat.diffVisible"), open.context("knoxchat.streamingDiff")), (json!(true), json!(true)));
        assert!(open.push(id, "=c -d +D"));
        open.finish(id);
        assert_eq!(open.text(), "a b B B2 c d D");
        assert_eq!(open.context("knoxchat.streamingDiff"), json!(false));
        assert_eq!(open.lenses(), [(1, "Accept".into()), (1, "Reject".into()), (5, "Accept".into()), (5, "Reject".into())]);
        open.run("knoxchat.acceptDiff", Vec::new());
        assert_eq!(open.text(), "a B B2 c D");
        assert_eq!(std::fs::read_to_string(open.fixture.dir.join("a.txt")).unwrap(), "a\nB\nB2\nc\nD");
        assert_eq!(open.context("knoxchat.diffVisible"), json!(false));
        assert_eq!(open.statuses(), [(Some("done".into()), 2), (Some("closed".into()), 0)]);
        assert_eq!(open.settled(), [true]);
        assert!(!open.push(id, "+late"), "the stream hears that nobody wants it");
    }

    #[gpui::test]
    fn a_change_that_failed_leaves_the_text_and_tells_nobody_that_it_was_settled(cx: &mut gpui::TestAppContext) {
        let mut open = file("diff-drop", "a\nb", cx);
        let id = open.stream(None, "-a +A");
        open.fixture.ask(open.cx, |editor| async move { editor.drop_diff(id).await });
        assert_eq!(open.text(), "a b");
        assert_eq!((open.settled(), open.context("knoxchat.diffVisible")), (Vec::new(), json!(false)));
    }

    #[gpui::test]
    fn the_edit_mode_marks_lines_and_ends_the_selection(cx: &mut gpui::TestAppContext) {
        let mut open = file("edit-mark", "a\nbcd\ne", cx);
        let select = knox_types::Range { start: knox_types::Position { line: 1, character: 1 }, end: knox_types::Position { line: 2, character: 0 } };
        let shown = knox_host::editor::ShowDocument { uri: open.uri.clone(), selection: Some(select), ..Default::default() };
        open.fixture.ask(open.cx, |editor| async move { editor.show_document(shown).await });
        let selection = open.fixture.ask(open.cx, |editor| async move { editor.selection().await }).unwrap();
        assert_eq!((selection.uri == open.uri, selection.range), (true, select));

        let uri = open.uri.clone();
        open.fixture.ask(open.cx, |editor| async move { editor.mark_edit(Some((uri, 1..2))).await });
        assert_eq!(open.context("knoxchat.inEditMode"), json!(true));
        let marked = |open: &mut Open| open.fixture.workbench.read_with(open.cx, |workbench, _| {
            let editor = workbench.editors.active().unwrap();
            (0..3).filter(|line| workbench.inline_diff_line(editor, *line, 0.0).is_some()).collect::<Vec<_>>()
        });
        assert_eq!(marked(&mut open), [1]);
        let selection = open.fixture.ask(open.cx, |editor| async move { editor.selection().await }).unwrap();
        assert_eq!((selection.range.start, selection.range.end), (select.start, select.start));

        open.fixture.ask(open.cx, |editor| async move { editor.insert_text("-").await });
        assert_eq!(open.text(), "a b-cd e");
        open.fixture.ask(open.cx, |editor| async move { editor.mark_edit(None).await });
        assert_eq!((marked(&mut open), open.context("knoxchat.inEditMode")), (Vec::new(), json!(false)));

        let uri = open.uri.clone();
        open.fixture.ask(open.cx, |editor| async move { editor.close_document(&uri).await });
        assert!(open.fixture.ask(open.cx, |editor| async move { editor.tabs().await }).iter().flatten().all(|tab| tab.uri != open.uri), "it closed without a question");
        assert_eq!(std::fs::read_to_string(open.fixture.dir.join("a.txt")).unwrap(), "a\nbcd\ne");
    }

    #[gpui::test]
    fn a_list_an_input_and_a_question_answer_knox(cx: &mut gpui::TestAppContext) {
        use knox_host::editor::{Input, Pick, PickItem};
        let (fixture, cx) = open("knox-pick", cx);
        let pick = Pick { title: None, placeholder: "Which?".into(), items: vec![PickItem::new("One"), PickItem::new("Two").description("second")] };
        let answer = fixture.ask_while(cx, |editor| async move { editor.pick(pick).await }, |cx| {
            cx.simulate_input("two");
            fixture.run(cx, "workbench.action.acceptSelectedQuickOpenItem");
        });
        assert_eq!(answer, Some(1));
        let input = || Input { prompt: "Weeks".into(), value: "13".into(), problem: Some("1 to 12".into()), ..Default::default() };
        let answer = fixture.ask_while(cx, |editor| async move { editor.input(input()).await }, |cx| {
            cx.simulate_input("9");
            fixture.run(cx, "workbench.action.acceptSelectedQuickOpenItem");
        });
        assert!(answer.is_some_and(|text| text.ends_with('9')));
        assert_eq!(fixture.ask_while(cx, |editor| async move { editor.input(input()).await }, |cx| fixture.run(cx, "workbench.action.closeQuickOpen")), None);
        for (button, is_yes) in [(0, true), (1, false)] {
            let answer = fixture.ask_while(cx, |editor| async move { editor.confirm("Sure?", "Yes").await }, |cx| {
                fixture.workbench.update(cx, |workbench, cx| workbench.close_custom_dialog(button, cx));
            });
            assert_eq!(answer, is_yes);
        }
        fixture.ask(cx, |editor| async move { editor.copy_text("copied").await });
        assert_eq!(cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("copied"));
    }

    #[gpui::test]
    fn each_block_has_its_own_answer(cx: &mut gpui::TestAppContext) {
        let mut open = file("diff-blocks", "a\nb\nc", cx);
        let id = open.stream(None, "-a +A =b -c");
        open.finish(id);
        let uri = json!(open.uri);
        open.run("knoxchat.rejectVerticalDiffBlock", vec![uri.clone(), json!(0)]);
        assert_eq!(open.text(), "a b c");
        assert_eq!(open.lenses(), [(2, "Accept".into()), (2, "Reject".into())]);
        open.run("knoxchat.acceptVerticalDiffBlock", vec![uri, json!(0)]);
        assert_eq!(open.text(), "a b", "the last line goes with its line break");
        assert_eq!(open.statuses().last(), Some(&(Some("closed".into()), 0)));
        assert_eq!(open.settled(), [true]);
    }

    #[gpui::test]
    fn reject_brings_the_text_back_in_the_middle_of_a_stream(cx: &mut gpui::TestAppContext) {
        let mut open = file("diff-reject", "a\nb\nc\n", cx);
        let id = open.stream(Some(0..2), "-a +x +y");
        assert_eq!(open.text(), "a x y b c ");
        open.run("knoxchat.rejectDiff", Vec::new());
        assert_eq!(open.text(), "a b c ");
        assert!(!open.push(id, "=b"));
        assert_eq!(open.settled(), [false]);
        let pending = open.fixture.ask(open.cx, |editor| async move { editor.pending_diffs().await });
        assert_eq!(pending, []);
    }

    #[gpui::test]
    fn the_lines_follow_what_the_user_types(cx: &mut gpui::TestAppContext) {
        let mut open = file("diff-typing", "a\nb\nc\n", cx);
        let id = open.stream(None, "=a -b +B =c =");
        open.finish(id);
        open.run("cursorTop", Vec::new());
        open.run("type", vec![json!({ "text": "top\n" })]);
        assert_eq!(open.text(), "top a b B c ");
        assert_eq!(open.lenses()[0].0, 2);
        open.run("knoxchat.acceptDiff", Vec::new());
        assert_eq!(open.text(), "top a B c ");
    }

    #[gpui::test]
    fn undo_of_the_whole_change_ends_it(cx: &mut gpui::TestAppContext) {
        let mut open = file("diff-undo", "a\nb", cx);
        let id = open.stream(None, "=a -b +B");
        open.finish(id);
        open.run("undo", Vec::new());
        assert_eq!(open.text(), "a b");
        assert_eq!(open.lenses(), []);
        assert_eq!(open.statuses().last(), Some(&(Some("closed".into()), 0)));
    }

    #[gpui::test]
    fn the_buttons_are_drawn_above_their_block(cx: &mut gpui::TestAppContext) {
        let mut open = file("diff-lenses", "a\nb\nc", cx);
        let id = open.stream(None, "=a -b +B =c");
        open.finish(id);
        open.cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(600.)));
        open.cx.run_until_parked();
        assert!(open.cx.debug_bounds("code-lens .SystemUIFont").is_some(), "drawn without a provider in the file");
        open.run("knoxchat.acceptDiff", Vec::new());
        assert!(open.cx.debug_bounds("code-lens .SystemUIFont").is_none());
    }
}

#[gpui::test]
fn a_link_opens_the_chat_once_the_user_allows_it(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("link", cx);
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hear = asked.clone();
    fixture.workbench.update_in(cx, |workbench, window, cx| {
        workbench.set_part_hidden(Part::AuxiliaryBar, true, cx);
        // The question whether Knox may open the link is answered with yes.
        workbench.skip_dialogs = true;
        workbench.commands.register(IMPORT_SESSION, move |_, args, _, _| {
            hear.lock().unwrap().push(args);
            Outcome::done()
        });
        workbench.open_protocol_url("knoxcoder://vscode.knox/chat", window, cx);
        workbench.open_protocol_url("knoxcoder://vscode.knox/session/import?path=%2Fshare%2Fa%2Bb+c.md", window, cx);
        workbench.open_protocol_url("knoxcoder://vscode.knox/nope", window, cx);
    });
    cx.run_until_parked();
    assert!(fixture.workbench.read_with(cx, |workbench, _| workbench.is_part_visible(Part::AuxiliaryBar)));
    let path = std::path::absolute("/share/a+b c.md").unwrap();
    assert_eq!(*asked.lock().unwrap(), [[json!(path.to_string_lossy())]]);
}

#[gpui::test]
fn the_state_of_2x_is_read_and_kept_beside_the_rest(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("state", cx);
    let storage = fixture.workbench.read_with(cx, |workbench, _| workbench.application_storage.clone());
    storage.lock().unwrap().set("vscode.knox", json!({ "knox.guiLanguage": "zh", "seen": { "tip": 3 } }).to_string());
    assert_eq!(fixture.ask(cx, |editor| async move { editor.global_state("seen").await }), Some(json!({ "tip": 3 })));
    fixture.ask(cx, |editor| async move { editor.set_global_state("seen", None).await });
    fixture.ask(cx, |editor| async move { editor.set_global_state("count", Some(json!(1))).await });
    let state: Value = serde_json::from_str(storage.lock().unwrap().get("vscode.knox").unwrap()).unwrap();
    assert_eq!(state, json!({ "knox.guiLanguage": "zh", "count": 1 }));
}

#[gpui::test]
fn code_lenses_of_knox_are_asked_for_and_drawn_like_an_extensions(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("provider", cx);
    let uri = fixture.file("a.txt", "one\ntwo");
    fixture.ask(cx, |editor| async move { editor.show_document(knox_host::editor::ShowDocument { uri, ..Default::default() }).await });
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    let answer: knox_host::editor::Answer = Arc::new(move |method, args| {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        assert_eq!((method, args[1]["scheme"].as_str()), ("$provideCodeLenses", Some("file")));
        let range = json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 1 });
        Box::pin(async move { Ok(json!({ "cacheId": 1, "lenses": [{ "range": range, "command": { "id": "x", "title": "Ask Knox" } }] })) })
    });
    let provider = knox_host::editor::Provider { method: "$registerCodeLensSupport", args: vec![json!([{ "language": "*", "$serialized": true }]), Value::Null], follows_problems: true, answer };
    let handle = fixture.ask(cx, |editor| async move { editor.add_provider(provider).await });
    let is_drawn = fixture.comes_true(cx, |_, cx| cx.debug_bounds("code-lens .SystemUIFont").is_some());
    assert!(is_drawn, "asked {} times", asked.load(std::sync::atomic::Ordering::SeqCst));

    // A new problem in the document asks again.
    let before = asked.load(std::sync::atomic::Ordering::SeqCst);
    let marker = json!({ "severity": 8, "message": "wrong", "startLineNumber": 1, "startColumn": 1, "endLineNumber": 1, "endColumn": 2 });
    let resource = fixture.workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().uri());
    fixture.workbench.update(cx, |workbench, cx| workbench.change_many_markers("test", &json!([[resource, [marker]]]), cx));
    assert!(fixture.comes_true(cx, |_, _| asked.load(std::sync::atomic::Ordering::SeqCst) > before));
    fixture.workbench.update(cx, |workbench, _| {
        workbench.language_features.retain_native();
        assert!(workbench.language_features.registration(handle).is_some(), "an extension host that stops does not take it along");
    });
    // Knox has a lens of its own at a problem.
    fixture.workbench.update(cx, |workbench, cx| workbench.clear_markers("test", cx));
    fixture.ask(cx, |editor| async move { editor.remove_provider(handle).await });
    cx.executor().advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    let is_offered = fixture.workbench.read_with(cx, |workbench, _| workbench.language_features.registration(handle).is_some());
    assert!(!is_offered);
}

fn knox_extension() -> ScannedExtension {
    exthost::scan::scan_extension(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../extensions/builtin/knox"), true).unwrap()
}

#[gpui::test]
fn a_window_without_knox_shows_nothing_of_it(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open_with("off", None, false, cx);
    let knox = knox_extension();
    fixture.workbench.update_in(cx, |workbench, window, cx| {
        workbench.decide_on_knox(std::slice::from_ref(&knox), &[], true);
        workbench.set_part_hidden(Part::AuxiliaryBar, false, cx);
        workbench.open_knox(&fixture.dir, window, cx);
    });
    for command in [OPEN_CHAT, TOGGLE_CHAT, FIND_IN_CHAT, "workbench.action.knox.openSettings", "workbench.action.knox.titlebar.openMemory"] {
        fixture.run(cx, command);
    }
    cx.run_until_parked();
    fixture.workbench.update_in(cx, |workbench, window, _| {
        assert!(!workbench.knox_has_started());
        assert!(!workbench.is_part_visible(Part::AuxiliaryBar), "the place of the chat is closed");
        assert!(workbench.part_tabs(Part::AuxiliaryBar).iter().all(|tab| tab.id != KNOX_CONTAINER));
        assert_eq!(workbench.editors.editors.len(), 0, "no page opens");
        assert!(workbench.knox_status_entry().is_none());
        let mut context = KeyContext::default();
        workbench.knox_context(window, &mut context);
        assert_eq!(context.get("knoxEnabled"), Some(&json!(false)));
        assert!(menus().iter().all(|item| item.when.as_ref().is_some_and(|when| !when.evaluate(&context))), "no button in the title bar");
        assert!(workbench.knox_waits_for_reload(true) && !workbench.knox_waits_for_reload(false));
    });
}

#[gpui::test]
fn knox_is_there_when_its_extension_runs_or_the_editor_has_none(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open_with("decide", None, false, cx);
    let knox = [knox_extension()];
    let mut decide = |installed: &[ScannedExtension], extensions: &[ScannedExtension], is_trusted| {
        fixture.workbench.update(cx, |workbench, _| {
            workbench.decide_on_knox(installed, extensions, is_trusted);
            workbench.knox.state
        })
    };
    assert_eq!(decide(&knox, &knox, true), State::On);
    assert_eq!(decide(&[], &[], true), State::On);
    assert_eq!(decide(&knox, &[], true), State::Disabled);
    assert_eq!(decide(&knox, &[], false), State::Untrusted);
}

/// The files of a folder that the user has not trusted could name programs for Knox to run.
#[test]
fn knox_does_not_run_in_a_folder_that_is_not_trusted_or_not_on_this_computer() {
    use crate::extension_enablement::{VirtualWorkspaceSupport, virtual_workspace_support};
    let knox = knox_extension();
    assert!(crate::workspace_trust::disabled_when_untrusted(&knox, None, &Value::Null));
    assert!(!crate::workspace_trust::disabled_when_untrusted(&knox, None, &json!({ "vscode.knox": { "supported": true } })));
    assert_eq!(virtual_workspace_support(&knox.id, &knox.description, &Value::Null), VirtualWorkspaceSupport::Unsupported);
}

#[gpui::test]
fn knox_starts_once_the_user_trusts_the_folder(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open_with("trust", None, false, cx);
    let knox = knox_extension();
    let shared = Arc::new(std::sync::Mutex::new(storage::Storage::in_memory()));
    fixture.workbench.update_in(cx, |workbench, window, cx| {
        let startup = crate::workspace_trust::Startup { enabled: true, workspace: None, empty_window_trusted: false, workspace_storage: &mut storage::Storage::in_memory(), user_data: &fixture.dir };
        workbench.workspace_trust = crate::workspace_trust::WorkspaceTrust::new(shared, startup);
        workbench.decide_on_knox(std::slice::from_ref(&knox), &[], workbench.workspace_trust.is_trusted());
        workbench.open_knox(&fixture.dir, window, cx);
        workbench.open_trusted_knox(window, cx);
        assert!(!workbench.knox_has_started() && !workbench.knox_waits_for_reload(true));
        workbench.set_workspace_trust(true, window, cx);
        // The answer of the extension host to `$deltaExtensions`.
        workbench.set_running_extensions(vec![knox.clone()], cx);
        workbench.open_trusted_knox(window, cx);
        assert!(workbench.knox_has_started() && workbench.knox_is_on());
        assert_eq!(workbench.active_container_in(Part::AuxiliaryBar), Some(KNOX_CONTAINER));
        assert!(workbench.is_part_visible(Part::AuxiliaryBar));
    });
}

/// An extension that trust has enabled asks for the exports before the host has answered for all of them.
#[gpui::test]
fn the_exports_are_there_as_soon_as_the_folder_is_trusted(cx: &mut gpui::TestAppContext) {
    use crate::commands::Outcome;
    if extensions::own_home("workbench::knox::tests::the_exports_are_there_as_soon_as_the_folder_is_trusted").is_none() {
        return;
    }
    let (fixture, cx) = open_with("trust-exports", None, false, cx);
    let knox = knox_extension();
    let shared = Arc::new(std::sync::Mutex::new(storage::Storage::in_memory()));
    fixture.workbench.update_in(cx, |workbench, window, cx| {
        let startup = crate::workspace_trust::Startup { enabled: true, workspace: None, empty_window_trusted: false, workspace_storage: &mut storage::Storage::in_memory(), user_data: &fixture.dir };
        workbench.workspace_trust = crate::workspace_trust::WorkspaceTrust::new(shared, startup);
        workbench.extensions_viewlet.builtins = vec![knox.clone()];
        workbench.decide_on_knox(std::slice::from_ref(&knox), &[], false);
        let mut connect = |workbench: &mut Workbench| match workbench.execute_command("_knox.api.connect", Vec::new(), window, cx) {
            Outcome::Ready(Ok(state)) => state["agentMode"].is_boolean(),
            _ => panic!("the window answers at once"),
        };
        assert!(!connect(workbench) && !workbench.knox_has_started());
        workbench.workspace_trust.trust_flag().store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(connect(workbench) && workbench.knox_has_started() && workbench.knox_is_on());
    });
}
