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
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = exthost::scan::scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = crate::theme::load_theme(&[themes], "Dark Modern").unwrap();
    let dir = std::env::temp_dir().join(format!("knox-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let host = crate::host_sync::HostSync::new(std::sync::mpsc::channel().0);
    let (workbench, cx) = cx.add_window_view(|_, cx| Workbench::new(theme, app_root, None, crate::languages::Languages::new(&[]), crate::default_settings(), host, cx));
    let editor = workbench.update_in(cx, |workbench, window, cx| {
        workbench.start_knox(&dir, window, cx);
        let (editor, jobs) = editor::WorkbenchEditor::new(workbench.settings.clone(), dir.clone(), workbench.knox.active_file.clone());
        workbench.serve_knox(jobs, window, cx);
        editor
    });
    cx.run_until_parked();
    (Fixture { dir, workbench, editor: Arc::new(editor) }, cx)
}

impl Fixture {
    /// Knox asks from another thread; here from the test's background executor.
    fn ask<T: Send + 'static, F: Future<Output = anyhow::Result<T>> + Send + 'static>(&self, cx: &mut gpui::VisualTestContext, ask: impl FnOnce(Arc<dyn knox_host::Editor>) -> F) -> T {
        let answer = cx.background_executor.spawn(ask(self.editor.clone()));
        cx.run_until_parked();
        futures::FutureExt::now_or_never(answer).expect("the window answers").unwrap()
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
fn knox_opens_edits_and_saves_files_in_the_window(cx: &mut gpui::TestAppContext) {
    let (fixture, cx) = open("files", cx);
    let heard = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hear = heard.clone();
    fixture.editor.on_did_change_active_file(Arc::new(move |uri| hear.lock().unwrap().push(uri)));
    let (a, b) = (fixture.file("a.txt", "one\ntwo\n"), fixture.file("b b.txt", "b"));
    let show = |uri: &String, selection| knox_host::editor::ShowDocument { uri: uri.clone(), first_group: true, preview: Some(false), selection };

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
