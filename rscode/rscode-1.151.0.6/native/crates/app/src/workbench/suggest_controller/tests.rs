use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use config::registry::Registry;
use config::service::Settings;
use exthost::scan::scan_extension;
use gpui::{TestAppContext, VisualTestContext};

use super::*;
use crate::editor::{pattern_words, word_definition};
use crate::host_sync::HostSync;
use crate::languages::Languages;
use crate::theme::load_theme;

#[test]
fn quick_suggestions_read_bools_and_kinds() {
    assert!(quick_suggestions_all_off(&json!(false)));
    assert!(quick_suggestions_all_on(&json!(true)));
    let default = json!({ "other": "on", "comments": "off", "strings": "off" });
    assert!(!quick_suggestions_all_off(&default) && !quick_suggestions_all_on(&default));
    assert_eq!(quick_suggestions_value(&default, "strings"), "off");
    // `validate`: a string applies to every kind, a missing kind takes its default.
    assert_eq!(quick_suggestions_value(&json!("offWhenInlineCompletions"), "comments"), "offWhenInlineCompletions");
    assert_eq!(quick_suggestions_value(&json!({ "comments": "on" }), "other"), "offWhenInlineCompletions");
    assert_eq!(quick_suggestions_value(&json!({ "comments": "on" }), "strings"), "off");
}

#[test]
fn line_words_split_at_the_word_definition() {
    let words = |pattern: &onig::Regex, line: &str| pattern_words(pattern, line).into_iter().map(|word| line.chars().skip(word.start).take(word.len()).collect::<String>()).collect::<Vec<_>>();
    let languages = Languages::new(&[]);
    assert_eq!(words(word_definition(&languages, "plaintext"), "foo.bar(baz, 12)"), ["foo", "bar", "baz", "12"]);
    // `_wordenize` stops at the first empty match.
    assert_eq!(words(&onig::Regex::new("[a-z]*").unwrap(), "ab cd"), ["ab"]);
}

/// suggest.ts `provideSuggestionItems`: a group is asked only once every group before it came back empty, so the words
/// are read when the language's own provider answered nothing, and never when it answered.
#[gpui::test]
fn the_words_are_read_only_after_the_language_provider_answered_nothing(cx: &mut TestAppContext) {
    let (workbench, cx, receiver, dir) = crate::workbench::goto_symbol::tests::open(cx, "lazy-words", "one\n");
    std::fs::write(dir.join("b.txt"), "two\n").unwrap();
    workbench.update_in(cx, |workbench, window, cx| {
        workbench.language_features.register("$registerCompletionsProvider", vec![json!(5), json!([{ "language": "plaintext" }]), json!([]), json!(false)]);
        workbench.open_file(dir.join("b.txt"), true, window, cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
    });
    run(&workbench, cx, "cursorBottom");
    run(&workbench, cx, "editor.action.triggerSuggest");
    workbench.update(cx, |workbench, _| workbench.editors.model_mut("file", &dir.join("b.txt")).unwrap().execute_edits(vec![(Position::new(1, 0), Position::new(1, 0), "three".into(), true)], None, EditReason::Unknown("test")));
    crate::workbench::goto_symbol::tests::answer(&receiver, "$provideCompletionItems", json!({ "b": [] }), cx);
    assert_eq!(shown(&workbench, cx), ["one", "three", "two"], "the words as they are when the provider answers");
    run(&workbench, cx, "hideSuggestWidget");
    run(&workbench, cx, "editor.action.triggerSuggest");
    let at = json!({ "startLineNumber": 2, "startColumn": 1, "endLineNumber": 2, "endColumn": 1 });
    let own = json!({ "a": at, "b": [{ "a": "own", "b": crate::suggest::KIND_TEXT, "h": "own", "j": at }] });
    crate::workbench::goto_symbol::tests::answer(&receiver, "$provideCompletionItems", own, cx);
    assert_eq!(shown(&workbench, cx), ["own"]);
}

/// editorWebWorker.ts `$textualSuggest`: `isNaN(Number(word))` keeps `NaN` and `inf` and drops what JavaScript counts.
#[test]
fn textual_suggest_gives_each_word_once_without_the_leading_word_and_the_numbers() {
    let texts = ["foo NaN inf foo 12 .5 0xFF 0b1 0xyz Infinity".to_owned(), "caf\u{e9} foo\nbar 1e3 1e".to_owned()];
    assert_eq!(textual_suggest(&texts, Some("bar"), |line| pattern_word_bytes(&DEFAULT_WORD_REGEXP, line)), ["foo", "NaN", "inf", "0xyz", "caf\u{e9}", "1e"]);
}

/// The automaton gives the words Oniguruma gives for the word pattern of every built-in language, and leaves the
/// patterns that mean something else to it.
#[test]
fn the_word_automaton_finds_what_the_word_pattern_finds() {
    let root = Path::new(env!("VSCODE_SRC"));
    let languages = Languages::new(&exthost::scan::scan_builtin_extensions(&root.join("extensions")).unwrap());
    let text = std::fs::read_to_string(root.join("src/vs/base/common/strings.ts")).unwrap() + "\n.5 -1.5e3 #a.b $c <d>e</d> \u{105}\u{17c} 'x-y' \u{6f22}\u{5b57} _z_ f\u{301}g 1.5a\u{200c}b 1.5\u{200d} 2.5\u{b2}\u{b9}\u{bd}c";
    let mut automata = 0;
    for language in ["plaintext", "typescript", "javascript", "cpp", "xml", "php", "handlebars", "latex", "prompt", "css"] {
        let (source, flags) = crate::editor::word_definition_source(&languages, language);
        let Some(automaton) = word_automaton(source, flags) else {
            assert_eq!(language, "css", "its lookahead has no automaton");
            continue;
        };
        automata += 1;
        for line in text.lines() {
            let words = pattern_word_bytes(word_definition(&languages, language), line);
            assert_eq!(automaton_words(&automaton, line), words, "{language}: {line}");
        }
    }
    assert_eq!(automata, 9);
    assert!(word_automaton("[a-z]+", "i").is_none() && word_automaton("[a--z]+", "").is_none());
    assert_eq!(automaton_words(&word_automaton("[a-z]*", "").unwrap(), "ab cd"), [0..2], "`exec` stops at an empty match");
}

/// A folder with `a.txt` holding `text`, open and focused at its end.
fn open<'a>(cx: &'a mut TestAppContext, text: &str) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext) {
    let app_root = Path::new(env!("VSCODE_SRC")).to_path_buf();
    let themes = scan_extension(&app_root.join("extensions/theme-defaults"), true).unwrap();
    let theme = load_theme(&[themes], "Dark Modern").unwrap();
    static OPENED: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!("code-gpui-suggest-{}-{}", std::process::id(), OPENED.fetch_add(1, Ordering::Relaxed)));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), text).unwrap();
    let workspace = config::workspace::Workspace::folder(dir.clone());
    let settings = Arc::new(Mutex::new(Settings::load(Registry::with_extensions(&[]), dir.join("User"), Some(workspace.clone()))));
    let (workbench, cx) = cx.add_window_view(|window, cx| {
        let mut workbench = Workbench::new(theme, app_root.clone(), Some(workspace), Languages::new(&[]), settings, HostSync::new(std::sync::mpsc::channel().0), cx);
        workbench.watch_editor_focus(window, cx);
        workbench.open_file(dir.join("a.txt"), true, window, cx);
        window.focus(&workbench.editor_focus, cx);
        workbench
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    run(&workbench, cx, "cursorBottom");
    (workbench, cx)
}

fn run(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, command: &str) {
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command(command, vec![], window, cx));
    cx.run_until_parked();
}

fn type_text(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, text: &str) {
    workbench.update_in(cx, |workbench, window, cx| _ = workbench.execute_command("type", vec![json!({ "text": text })], window, cx));
    cx.executor().advance_clock(Duration::from_millis(20));
    cx.run_until_parked();
}

fn shown(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Vec<String> {
    workbench.read_with(cx, |workbench, _| match workbench.suggest_widget_visible() {
        true => workbench.suggest.session.as_ref().and_then(|session| session.model.as_ref()).map(|model| model.filtered().iter().map(|item| item.label.clone()).collect()).unwrap_or_default(),
        false => Vec::new(),
    })
}

fn text(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> String {
    workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().lines.join("\n"))
}

/// suggestModel.ts `_onCursorChange` sees every cursor change: typing over a line the gutter selected suggests.
#[gpui::test]
fn typing_over_a_line_the_gutter_selected_suggests(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "foo fob bar\nbaz\nqux\n");
    workbench.update(cx, |workbench, cx| workbench.gutter_line_select(1, gpui::Modifiers::none(), false, true, cx));
    type_text(&workbench, cx, "f");
    assert_eq!(shown(&workbench, cx), ["fob", "foo"]);
}

/// Typing a word start shows the other words of the document (the word based provider) and filters as it goes.
#[gpui::test]
fn typing_shows_the_document_words_and_filters_them(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "foo fob bar\n");
    type_text(&workbench, cx, "f");
    assert_eq!(shown(&workbench, cx), ["fob", "foo"]);
    type_text(&workbench, cx, "oo");
    assert_eq!(shown(&workbench, cx), ["foo"]);
    run(&workbench, cx, "hideSuggestWidget");
    assert!(shown(&workbench, cx).is_empty());
}

/// editorWorkerService.ts `WordBasedCompletionItemProvider` reads the words of `modelService.getModels()`: a file of
/// the same language shown only in another group gives its words.
#[gpui::test]
fn word_suggestions_take_the_words_of_a_file_in_another_group(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "fable\n");
    crate::workbench::editor_groups::tests::move_active_editor_to_another_group(&workbench, cx);
    workbench.update_in(cx, |workbench, window, cx| window.focus(&workbench.editor_focus, cx));
    type_text(&workbench, cx, "f");
    run(&workbench, cx, "editor.action.triggerSuggest");
    cx.executor().advance_clock(Duration::from_millis(20));
    cx.run_until_parked();
    assert_eq!(shown(&workbench, cx), ["fable"]);
}

/// selectNextSuggestion moves the focus; acceptSelectedSuggestion replaces the typed word with the item.
#[gpui::test]
fn accepting_replaces_the_typed_prefix(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "foo fob bar\n");
    type_text(&workbench, cx, "f");
    run(&workbench, cx, "selectNextSuggestion");
    run(&workbench, cx, "acceptSelectedSuggestion");
    assert_eq!(text(&workbench, cx), "foo fob bar\nfoo");
    assert!(shown(&workbench, cx).is_empty());
}

fn insert_snippet(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, template: &str) {
    workbench.update(cx, |workbench, cx| {
        let head = workbench.editors.active().unwrap().selection().head;
        let snippets = [(head, head, template, false)];
        workbench.insert_snippets(SnippetInsert { snippets: &snippets, clipboard: None, undo_stop_before: true, undo_stop_after: true, reason: "snippet" }, cx);
    });
    cx.run_until_parked();
}

fn in_snippet(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> bool {
    workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().snippet_session.is_some())
}

/// snippetController2.test.ts: typing replaces the placeholder, Tab goes to the next one, the final tab stop ends
/// the session.
#[gpui::test]
fn tab_moves_through_the_placeholders_and_the_final_one_ends_the_session(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "");
    insert_snippet(&workbench, cx, "f(${1:x}, ${2:y})$0;");
    assert!(in_snippet(&workbench, cx));
    type_text(&workbench, cx, "ab");
    run(&workbench, cx, "jumpToNextSnippetPlaceholder");
    type_text(&workbench, cx, "c");
    assert_eq!(text(&workbench, cx), "f(ab, c);");
    run(&workbench, cx, "jumpToPrevSnippetPlaceholder");
    let selection = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selection());
    assert_eq!((selection.start().column, selection.end().column), (2, 4));
    run(&workbench, cx, "jumpToNextSnippetPlaceholder");
    run(&workbench, cx, "jumpToNextSnippetPlaceholder");
    assert!(!in_snippet(&workbench, cx));
    let head = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selection().head);
    assert_eq!(head.column, 8);
}

/// Escape (`leaveSnippet`) ends the session; a choice placeholder shows its options in the suggest widget.
#[gpui::test]
fn a_choice_shows_its_options_and_escape_leaves(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "");
    insert_snippet(&workbench, cx, "${1|one,two|} $2");
    assert_eq!(shown(&workbench, cx), ["one", "two"]);
    run(&workbench, cx, "selectNextSuggestion");
    run(&workbench, cx, "acceptSelectedSuggestion");
    assert_eq!(text(&workbench, cx), "two ");
    assert!(in_snippet(&workbench, cx));
    run(&workbench, cx, "leaveSnippet");
    assert!(!in_snippet(&workbench, cx));
}

/// A manual trigger with no word shows every word; a cursor move off the line ends the session.
#[gpui::test]
fn a_manual_trigger_lists_every_word_and_a_move_off_the_line_cancels(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "foo bar\n");
    run(&workbench, cx, "editor.action.triggerSuggest");
    assert_eq!(shown(&workbench, cx), ["bar", "foo"]);
    run(&workbench, cx, "cursorUp");
    assert!(shown(&workbench, cx).is_empty());
}

/// snippetsService.ts: a user `plaintext.json` snippet shows beside the words and inserts as a snippet.
#[gpui::test]
fn user_snippets_show_and_insert_as_snippets(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "");
    let folder = workbench.read_with(cx, |workbench, _| workbench.settings.lock().unwrap().user_home().join("snippets"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("plaintext.json"), r#"{ "Greet": { "prefix": "hello", "body": "hello ${1:name}", "description": "Say hello" } }"#).unwrap();
    type_text(&workbench, cx, "he");
    assert_eq!(shown(&workbench, cx), ["hello"]);
    run(&workbench, cx, "acceptSelectedSuggestion");
    assert_eq!(text(&workbench, cx), "hello name");
    assert!(in_snippet(&workbench, cx));
}

/// A suspended watch can return Ok and report ENOSPC only through on_error.
#[gpui::test]
fn snippet_folders_refresh_after_a_watch_limit_and_cache_again_after_recovery(cx: &mut TestAppContext) {
    use crate::workbench::snippet_completions::SNIPPET_READS;
    let (workbench, cx) = open(cx, "");
    workbench.update(cx, |workbench, _| {
        let folder = workbench.settings.lock().unwrap().user_home().join("snippets");
        std::fs::create_dir_all(&folder).unwrap();
        let reports = Arc::new(AtomicUsize::new(0));
        let count = reports.clone();
        workbench.watch_errors = Arc::new(move |error| {
            assert!(files::watcher::is_watch_limit(error));
            count.fetch_add(1, Ordering::Relaxed);
        });
        workbench.watch_snippet_folders_without_events();
        workbench.refresh_snippet_files();
        workbench.report_snippet_watch_limit(&folder);
        assert_eq!(reports.load(Ordering::Relaxed), 1);
        let path = folder.join("plaintext.json");
        std::fs::write(&path, r#"{ "Greet": { "prefix": "hello", "body": "hello" } }"#).unwrap();
        let before = SNIPPET_READS.with(std::cell::Cell::get);
        assert!(workbench.snippet_files().iter().any(|(file, _, _)| file == &path));
        workbench.refresh_snippet_files();
        assert_eq!(SNIPPET_READS.with(std::cell::Cell::get), before + 1);
    });
}

/// snippetsService.ts `_initFolderSnippets`: with the watcher the snippet folders are read once, typing and moving the
/// cursor read none, and a change the watcher reports in a snippet folder reads them again.
#[gpui::test]
fn snippet_folders_are_read_again_only_when_the_watcher_reports_a_change(cx: &mut TestAppContext) {
    use crate::workbench::snippet_completions::SNIPPET_READS;
    use files::watcher::{Change, ChangeType};
    let (workbench, cx) = open(cx, "");
    let folder = workbench.read_with(cx, |workbench, _| workbench.settings.lock().unwrap().user_home().join("snippets"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("plaintext.json"), r#"{ "Greet": { "prefix": "hello", "body": "hello" } }"#).unwrap();
    workbench.update(cx, |workbench, _| workbench.watch_snippet_folders_without_events());
    let reads = || SNIPPET_READS.with(std::cell::Cell::get);
    let before = reads();
    type_text(&workbench, cx, "he");
    assert_eq!(shown(&workbench, cx), ["hello"]);
    assert_eq!(reads(), before + 1);
    for command in ["hideSuggestWidget", "cursorLeft", "cursorRight", "editor.action.triggerSuggest"] {
        run(&workbench, cx, command);
        cx.executor().advance_clock(Duration::from_millis(300));
        cx.run_until_parked();
    }
    type_text(&workbench, cx, "l");
    assert_eq!(reads(), before + 1);
    run(&workbench, cx, "hideSuggestWidget");
    std::fs::write(folder.join("plaintext.json"), r#"{ "Greet": { "prefix": "hello", "body": "hello" }, "Help": { "prefix": "help", "body": "help" } }"#).unwrap();
    let elsewhere = folder.parent().unwrap().join("settings.json");
    workbench.update(cx, |workbench, _| workbench.snippet_folders_changed(&[Change { path: elsewhere, kind: ChangeType::Updated }]));
    assert_eq!(reads(), before + 1);
    workbench.update(cx, |workbench, _| workbench.snippet_folders_changed(&[Change { path: folder.join("plaintext.json"), kind: ChangeType::Updated }]));
    assert_eq!(reads(), before + 2);
    run(&workbench, cx, "editor.action.triggerSuggest");
    assert_eq!(shown(&workbench, cx), ["hello", "help"]);
    assert_eq!(reads(), before + 2);
}

/// suggest.ts `_executeCompletionItemProvider` asks the snippet support beside the providers and sorts the items as
/// `SnippetSortOrder.Bottom`: sort text, then label, snippets last.
#[gpui::test]
fn execute_completion_item_provider_adds_the_snippets_last(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "zebra apple he");
    let folder = workbench.read_with(cx, |workbench, _| workbench.settings.lock().unwrap().user_home().join("snippets"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("plaintext.json"), r#"{ "Greet": { "prefix": "hello", "body": "hello ${1:name}" } }"#).unwrap();
    let uri = workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().document().uri());
    let outcome = workbench.update_in(cx, |workbench, window, cx| workbench.execute_command("_executeCompletionItemProvider", vec![uri, json!({ "lineNumber": 1, "column": 15 })], window, cx));
    cx.run_until_parked();
    let crate::commands::Outcome::Pending(mut result) = outcome else { panic!("the providers answer later") };
    let list = result.try_recv().unwrap().unwrap().unwrap();
    let labels: Vec<&str> = list["suggestions"].as_array().unwrap().iter().map(|item| item["label"].as_str().or(item["label"]["label"].as_str()).unwrap()).collect();
    assert_eq!(labels, ["apple", "zebra", "hello"]);
}

/// suggestMemory.ts `LRUMemory`: with `editor.suggestSelection: recentlyUsed` the item accepted last is focused the
/// next time it is among the top-scored ones, and the memory is stored in the workspace's storage.
#[gpui::test]
fn recently_used_focuses_the_last_accepted_item(cx: &mut TestAppContext) {
    let (workbench, cx) = open(cx, "foo fob bar\n");
    workbench.update(cx, |workbench, _| _ = workbench.settings.lock().unwrap().update_value("editor.suggestSelection", Some(&json!("recentlyUsed")), config::service::Target::User, None, &[]).unwrap());
    let focused = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.suggest.widget.focused);
    type_text(&workbench, cx, "f");
    assert_eq!((shown(&workbench, cx), focused(cx)), (vec!["fob".to_owned(), "foo".to_owned()], Some(0)));
    run(&workbench, cx, "selectNextSuggestion");
    run(&workbench, cx, "acceptSelectedSuggestion");
    type_text(&workbench, cx, " f");
    assert_eq!((shown(&workbench, cx), focused(cx)), (vec!["fob".to_owned(), "foo".to_owned()], Some(1)));
    cx.executor().advance_clock(Duration::from_millis(500));
    cx.run_until_parked();
    let stored = workbench.read_with(cx, |workbench, _| workbench.workspace_storage.lock().unwrap().get("suggest/memories/recentlyUsed").map(str::to_owned));
    assert_eq!(serde_json::from_str::<Value>(&stored.unwrap()).unwrap()[0][0], "plaintext/foo");
}

/// Shows the details of the first item with `detail` and `documentation`, and returns the list and the details.
fn show_details(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext, detail: &str, documentation: &str) -> (gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>) {
    workbench.update(cx, |workbench, _| {
        let model = workbench.suggest.session.as_mut().and_then(|session| session.model.as_mut()).unwrap();
        let item = model.item_mut(0).unwrap();
        item.detail = Some(detail.to_owned());
        item.documentation = if documentation.is_empty() { Value::Null } else { json!(documentation) };
        workbench.suggest.widget.details = true;
        workbench.suggest.widget.focused = Some(0);
    });
    drawn_details(cx)
}

/// Two frames: the first measures the details, the second places them (the test platform runs no `on_next_frame`).
fn drawn_details(cx: &mut VisualTestContext) -> (gpui::Bounds<gpui::Pixels>, gpui::Bounds<gpui::Pixels>) {
    for _ in 0..2 {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
    }
    (cx.debug_bounds("suggest-widget").expect("the widget draws"), cx.debug_bounds("suggest-details").expect("the details draw"))
}

/// SuggestDetailsOverlay: the east sash widens the details east of a list below the line; the size holds while the
/// session lasts (`_userSize`) and is forgotten when the widget hides (`hide(sessionEnded)`).
#[gpui::test]
fn the_details_east_sash_resizes_them_for_the_session(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton};
    let (workbench, cx) = open(cx, "foo fob\n");
    cx.simulate_resize(gpui::size(gpui::px(1600.), gpui::px(700.)));
    type_text(&workbench, cx, "f");
    let (_, details) = show_details(&workbench, cx, "a detail", "");
    assert_eq!(f32::from(details.size.width), 330.);
    let sash = cx.debug_bounds("suggest-details-sash-e").expect("the east sash draws").center();
    let target = gpui::point(sash.x + gpui::px(50.), sash.y);
    cx.simulate_mouse_move(sash, None, Modifiers::none());
    let hovered = |cx: &mut VisualTestContext| workbench.read_with(cx, |workbench, _| workbench.suggest.widget.hovered_sash);
    assert_eq!(hovered(cx), None);
    cx.executor().advance_clock(Duration::from_millis(300));
    cx.run_until_parked();
    assert_eq!(hovered(cx), Some(("details", 1)), "sash.hoverBorder after workbench.sash.hoverDelay");
    cx.simulate_mouse_down(sash, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(target, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    assert_eq!(f32::from(drawn_details(cx).1.size.width), 380.);
    run(&workbench, cx, "selectNextSuggestion");
    run(&workbench, cx, "selectPrevSuggestion");
    assert_eq!(f32::from(drawn_details(cx).1.size.width), 380.);
    run(&workbench, cx, "hideSuggestWidget");
    type_text(&workbench, cx, " f");
    let (_, details) = show_details(&workbench, cx, "a detail", "");
    assert_eq!(f32::from(details.size.width), 330.);
}

/// suggestWidget.ts: the south sash resizes the list below the line, the height is persisted for the profile and
/// used on the next show, the untouched width keeps its default; Reset Suggest Widget Size forgets it.
#[gpui::test]
fn the_south_sash_resizes_and_persists_the_height(cx: &mut TestAppContext) {
    use gpui::{Modifiers, MouseButton};
    let words: Vec<String> = ('a'..='t').map(|c| format!("f{c}")).collect();
    let (workbench, cx) = open(cx, &format!("{}\n", words.join(" ")));
    workbench.update(cx, |workbench, _| workbench.pin_editor_font());
    let line_height = crate::editor::LINE_HEIGHT;
    let height = |cx: &mut VisualTestContext| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        f32::from(cx.debug_bounds("suggest-widget").expect("the widget draws").size.height)
    };
    type_text(&workbench, cx, "f");
    assert_eq!(height(cx), 12. * line_height + 2.);
    let sash = cx.debug_bounds("suggest-sash-s").expect("the south sash draws").center();
    let target = gpui::point(sash.x, sash.y - gpui::px(3. * line_height));
    cx.simulate_mouse_down(sash, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(target, Some(MouseButton::Left), Modifiers::none());
    cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::none());
    assert_eq!(height(cx), 9. * line_height + 2.);
    let stored = workbench.read_with(cx, |workbench, _| workbench.profile_storage.lock().unwrap().get("suggestWidget.size/vs.editor.ICodeEditor/false").map(str::to_owned));
    assert_eq!(serde_json::from_str::<Value>(&stored.unwrap()).unwrap(), json!({ "width": 430., "height": 9. * line_height }));
    run(&workbench, cx, "hideSuggestWidget");
    type_text(&workbench, cx, " f");
    assert_eq!(height(cx), 9. * line_height + 2.);
    run(&workbench, cx, "hideSuggestWidget");
    run(&workbench, cx, "editor.action.resetSuggestSize");
    type_text(&workbench, cx, " f");
    assert_eq!(height(cx), 12. * line_height + 2.);
}

/// suggestController.test.ts "resolve additionalTextEdits async when needed": `a.txt` holding `text` with the cursor
/// at `cursor`, one completion provider that resolves, and its `let` item inserting `hello` accepted.
fn accept_unresolved<'a>(cx: &'a mut TestAppContext, name: &str, text: &str, cursor: Position) -> (gpui::Entity<Workbench>, &'a mut VisualTestContext, std::sync::mpsc::Receiver<crate::host_sync::HostMessage>) {
    let (workbench, cx, receiver, _) = crate::workbench::goto_symbol::tests::open(cx, name, text);
    workbench.update(cx, |workbench, _| {
        workbench.language_features.register("$registerCompletionsProvider", vec![json!(5), json!("*"), json!([]), json!(true)]);
        workbench.editors.active_mut().unwrap().set_selections(vec![crate::editor::Selection::caret(cursor)]);
    });
    run(&workbench, cx, "editor.action.triggerSuggest");
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    let (line, column) = (cursor.line + 1, cursor.column + 1);
    let at = json!({ "startLineNumber": line, "startColumn": column, "endLineNumber": line, "endColumn": column });
    for message in receiver.try_iter().filter(|message| message.method == "$provideCompletionItems") {
        let list = json!({ "a": at, "b": [{ "a": "let", "b": crate::suggest::KIND_TEXT, "h": "hello", "j": at, "x": [1, 0] }], "x": 1 });
        _ = message.reply.expect("a call").send(Ok(list));
    }
    cx.run_until_parked();
    assert_eq!(shown(&workbench, cx), ["let"]);
    run(&workbench, cx, "acceptSelectedSuggestion");
    (workbench, cx, receiver)
}

/// Answers every `$resolveCompletionItem` call with `I came late` inserted at `at`.
fn resolve_late(receiver: &std::sync::mpsc::Receiver<crate::host_sync::HostMessage>, at: Position, cx: &mut VisualTestContext) {
    let (line, column) = (at.line + 1, at.column + 1);
    let edit = json!({ "text": "I came late", "range": { "startLineNumber": line, "startColumn": column, "endLineNumber": line, "endColumn": column } });
    for message in receiver.try_iter().filter(|message| message.method == "$resolveCompletionItem") {
        _ = message.reply.expect("a call").send(Ok(json!({ "a": "let", "h": "hello", "l": [edit] })));
    }
    cx.run_until_parked();
}

fn head(workbench: &gpui::Entity<Workbench>, cx: &mut VisualTestContext) -> Position {
    workbench.read_with(cx, |workbench, _| workbench.editors.active().unwrap().selection().head)
}

#[gpui::test]
fn resolve_additional_text_edits_async_when_needed(cx: &mut TestAppContext) {
    let (workbench, cx, receiver) = accept_unresolved(cx, "suggest-async", "hello\nhallo", Position::new(1, 5));
    assert_eq!(text(&workbench, cx), "hello\nhallohello");
    resolve_late(&receiver, Position::new(0, 0), cx);
    assert_eq!(text(&workbench, cx), "I came latehello\nhallohello");
    run(&workbench, cx, "undo");
    assert_eq!(text(&workbench, cx), "hello\nhallo");
}

#[gpui::test]
fn resolve_additional_text_edits_async_when_needed_typing(cx: &mut TestAppContext) {
    let (workbench, cx, receiver) = accept_unresolved(cx, "suggest-async-typing", "hello\nhallo", Position::new(1, 5));
    assert_eq!(head(&workbench, cx), Position::new(1, 10));
    type_text(&workbench, cx, "TYPING");
    assert_eq!(text(&workbench, cx), "hello\nhallohelloTYPING");
    resolve_late(&receiver, Position::new(0, 0), cx);
    assert_eq!(text(&workbench, cx), "I came latehello\nhallohelloTYPING");
    assert_eq!(head(&workbench, cx), Position::new(1, 16));
}

/// The late edit starts after the insert: dropped.
#[gpui::test]
fn resolve_additional_text_edits_async_when_needed_simple_conflict(cx: &mut TestAppContext) {
    let (workbench, cx, receiver) = accept_unresolved(cx, "suggest-async-simple-conflict", "", Position::new(0, 0));
    assert_eq!(text(&workbench, cx), "hello");
    resolve_late(&receiver, Position::new(0, 5), cx);
    assert_eq!(text(&workbench, cx), "hello");
}

/// The late edit starts after where the user typed: dropped.
#[gpui::test]
fn resolve_additional_text_edits_async_when_needed_conflict(cx: &mut TestAppContext) {
    let (workbench, cx, receiver) = accept_unresolved(cx, "suggest-async-conflict", "hello\nhallo", Position::new(1, 5));
    assert_eq!(text(&workbench, cx), "hello\nhallohello");
    workbench.update(cx, |workbench, _| workbench.editors.active_mut().unwrap().set_selections(vec![crate::editor::Selection::caret(Position::new(0, 0))]));
    type_text(&workbench, cx, "TYPING");
    assert_eq!(text(&workbench, cx), "TYPINGhello\nhallohello");
    resolve_late(&receiver, Position::new(0, 1), cx);
    assert_eq!(text(&workbench, cx), "TYPINGhello\nhallohello");
    assert_eq!(head(&workbench, cx), Position::new(0, 6));
}

/// suggestWidget.ts `this._list` and suggestWidgetDetails.ts `_body` sit in ScrollableElements: the pointer over
/// them shows their scrollbars and the wheel scrolls them.
#[gpui::test]
fn the_list_and_the_details_scroll_with_scrollbars(cx: &mut TestAppContext) {
    use crate::workbench::list_scroll::ListId;
    use gpui::{Modifiers, ScrollDelta, ScrollEvent, point, px};
    let words: Vec<String> = (0..40).map(|index| format!("word{index:02}")).collect();
    let (workbench, cx) = open(cx, &format!("{}\n", words.join(" ")));
    workbench.update(cx, |workbench, _| workbench.pin_editor_font());
    run(&workbench, cx, "editor.action.triggerSuggest");
    assert_eq!(shown(&workbench, cx).len(), 40);
    // A list that opens under the pointer: the first move over it is a mouseover.
    let center = workbench.read_with(cx, |workbench, _| workbench.list_scroller(ListId::Suggest).bounds().center());
    run(&workbench, cx, "hideSuggestWidget");
    cx.simulate_mouse_move(center, None, Modifiers::none());
    run(&workbench, cx, "editor.action.triggerSuggest");
    cx.simulate_mouse_move(center + point(px(1.), px(0.)), None, Modifiers::none());
    assert_eq!(workbench.read_with(cx, |workbench, _| workbench.list_hover(ListId::Suggest).map(|(over, _)| over)), Some(true));
    let long = (0..60).map(|line| format!("line {line}")).collect::<Vec<_>>().join("\n\n");
    show_details(&workbench, cx, "detail", &long);
    let wheel = |list: ListId, cx: &mut VisualTestContext| {
        let bounds = workbench.read_with(cx, |workbench, _| workbench.list_scroller(list).bounds());
        cx.simulate_mouse_move(bounds.center(), None, Modifiers::none());
        assert_eq!(workbench.read_with(cx, |workbench, _| workbench.list_hover(list).map(|(over, _)| over)), Some(true), "{list:?}");
        cx.simulate_event(ScrollEvent { position: bounds.center(), delta: ScrollDelta::Lines(point(0., -1.)), ..Default::default() });
        cx.run_until_parked();
        workbench.read_with(cx, |workbench, _| workbench.list_scroller(list).position().y)
    };
    assert_eq!(wheel(ListId::Scrollable("suggest-details-body"), cx), 50.);
    assert_eq!(wheel(ListId::Suggest, cx), (50. / crate::editor::LINE_HEIGHT).round() * crate::editor::LINE_HEIGHT);
}

/// A completion provider of the reopenOnDelete cases: its handle, trigger characters, labels and `incomplete`.
struct TestProvider {
    handle: u64,
    trigger_characters: &'static [&'static str],
    labels: &'static [&'static str],
    incomplete: bool,
}

/// suggestModel.test.ts `mentionSupport`: `abc` and `index` for the word at the cursor, triggered by `@`, incomplete.
const MENTIONS: TestProvider = TestProvider { handle: 20, trigger_characters: &["@"], labels: &["abc", "index"], incomplete: true };

/// suggestModel.test.ts `recordSuggestions`: types the keys into an empty editor with the settings and records after
/// each key the suggestions that show, or that they are closed.
fn record_suggestions(cx: &mut TestAppContext, name: &str, providers: &[TestProvider], settings: &[(&str, Value)], keys: &[&str]) -> Vec<String> {
    let (workbench, cx, receiver, _) = crate::workbench::goto_symbol::tests::open(cx, name, "");
    workbench.update(cx, |workbench, _| {
        for provider in providers {
            workbench.language_features.register("$registerCompletionsProvider", vec![json!(provider.handle), json!("*"), json!(provider.trigger_characters), json!(false)]);
        }
        for (key, value) in settings {
            workbench.update_setting(key, value.clone());
        }
    });
    // `_currentSelection` starts at the editor's selection; a cursor command in the empty file moves nothing.
    workbench.update(cx, |workbench, cx| workbench.suggest_editor_changed(false, "keyboard", cx));
    let mut transcript = Vec::new();
    for key in keys {
        match *key {
            "Backspace" => run(&workbench, cx, "deleteLeft"),
            "Left" => run(&workbench, cx, "cursorLeft"),
            "Right" => run(&workbench, cx, "cursorRight"),
            "Escape" => run(&workbench, cx, "hideSuggestWidget"),
            "TurnOffReopenOnDelete" => {
                workbench.update(cx, |workbench, _| workbench.update_setting("editor.suggest.reopenOnDelete", json!(false)));
                continue;
            }
            key => type_text(&workbench, cx, key),
        }
        answer_completions(&workbench, &receiver, providers, cx);
        let shown = shown(&workbench, cx);
        let text = text(&workbench, cx);
        transcript.push(match shown.is_empty() {
            true => format!("{text}: closed"),
            false => format!("{text}: {}", shown.join(", ")),
        });
    }
    transcript
}

/// Answers the `$provideCompletionItems` calls with the provider's labels over the word at the cursor, until none comes.
fn answer_completions(workbench: &gpui::Entity<Workbench>, receiver: &std::sync::mpsc::Receiver<crate::host_sync::HostMessage>, providers: &[TestProvider], cx: &mut VisualTestContext) {
    loop {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        let messages: Vec<_> = receiver.try_iter().filter(|message| message.method == "$provideCompletionItems").collect();
        if messages.is_empty() {
            return;
        }
        let (head, word) = workbench.read_with(cx, |workbench, _| {
            let editor = workbench.editors.active().unwrap();
            let head = editor.selection().head.column;
            (head, editor.document().word_at(&workbench.languages, 0, head).filter(|word| word.start < head).map_or(head, |word| word.start))
        });
        let at = |column: usize| json!({ "startLineNumber": 1, "startColumn": column + 1, "endLineNumber": 1, "endColumn": head + 1 });
        for message in messages {
            let provider = providers.iter().find(|provider| json!(provider.handle) == message.args[0]).expect("a test provider");
            let items: Vec<Value> = provider.labels.iter().map(|label| json!({ "a": label, "b": crate::suggest::KIND_TEXT, "h": label, "j": at(word) })).collect();
            _ = message.reply.expect("a call").send(Ok(json!({ "a": at(head), "b": items, "c": provider.incomplete })));
        }
        cx.run_until_parked();
    }
}

/// suggestModel.test.ts "reopenOnDelete brings back suggestions on Backspace".
#[gpui::test]
fn reopen_on_delete_brings_back_suggestions_on_backspace(cx: &mut TestAppContext) {
    let trigger = |reopen: bool| vec![("editor.quickSuggestions", json!(false)), ("editor.suggest.reopenOnDelete", json!(reopen))];
    let quick = |reopen: bool| vec![("editor.quickSuggestions", json!(true)), ("editor.quickSuggestionsDelay", json!(0)), ("editor.suggest.reopenOnDelete", json!(reopen))];
    let trigger_keys = ["@", "i", "q", "Backspace", "Backspace"];
    assert_eq!(record_suggestions(cx, "reopen-trigger-off", &[MENTIONS], &trigger(false), &trigger_keys), ["@: abc, index", "@i: index", "@iq: closed", "@i: closed", "@: closed"]);
    assert_eq!(record_suggestions(cx, "reopen-quick-off", &[MENTIONS], &quick(false), &["i", "q", "Backspace"]), ["i: index", "iq: closed", "i: closed"]);
    // Backspace after nothing matched does what it does while suggestions show, and Backspace back to the trigger
    // character retriggers it rather than closing suggestions.
    assert_eq!(record_suggestions(cx, "reopen-trigger-on", &[MENTIONS], &trigger(true), &trigger_keys), ["@: abc, index", "@i: index", "@iq: closed", "@i: index", "@: abc, index"]);
    assert_eq!(record_suggestions(cx, "reopen-quick-on", &[MENTIONS], &quick(true), &["i", "q", "Backspace"]), ["i: index", "iq: closed", "i: index"]);
}

/// suggestModel.test.ts "reopenOnDelete does not bring back suggestions after Escape, cursor keys, typing past the
/// text, or turning it off".
#[gpui::test]
fn reopen_on_delete_does_not_bring_back_suggestions_after_escape_cursor_keys_typing_past_or_turning_it_off(cx: &mut TestAppContext) {
    let settings = [("editor.quickSuggestions", json!(false)), ("editor.suggest.reopenOnDelete", json!(true))];
    let mut record = |name: &str, keys: &[&str]| record_suggestions(cx, name, &[MENTIONS], &settings, keys);
    assert_eq!(record("reopen-escape", &["@", "i", "Escape", "Backspace"]), ["@: abc, index", "@i: index", "@i: closed", "@: closed"]);
    assert_eq!(record("reopen-cursor-keys", &["@", "i", "q", "Left", "Right", "Backspace"]), ["@: abc, index", "@i: index", "@iq: closed", "@iq: closed", "@iq: closed", "@i: closed"]);
    assert_eq!(record("reopen-typed-past", &["@", "q", " ", "a", "b", "Backspace"]), ["@: abc, index", "@q: closed", "@q : closed", "@q a: closed", "@q ab: closed", "@q a: closed"]);
    assert_eq!(record("reopen-cursor-key-back", &["@", "i", "Left"]), ["@: abc, index", "@i: index", "@i: closed"]);
    assert_eq!(record("reopen-turned-off", &["@", "i", "q", "TurnOffReopenOnDelete", "Backspace"]), ["@: abc, index", "@i: index", "@iq: closed", "@i: closed"]);
}

/// suggestModel.test.ts "reopenOnDelete brings back only suggestions that showed, from the providers that they came
/// from": trigger characters with nothing to suggest, and a provider of words without trigger characters.
#[gpui::test]
fn reopen_on_delete_brings_back_only_suggestions_that_showed_from_their_providers(cx: &mut TestAppContext) {
    const NOTHING: TestProvider = TestProvider { handle: 21, trigger_characters: &[" ", "."], labels: &[], incomplete: false };
    const WORDS: TestProvider = TestProvider { handle: 22, trigger_characters: &[], labels: &["these", "item"], incomplete: false };
    let settings = [("editor.quickSuggestions", json!(false)), ("editor.suggest.reopenOnDelete", json!(true))];
    let mut record = |name: &str, keys: &[&str]| record_suggestions(cx, name, &[NOTHING, WORDS, MENTIONS], &settings, keys);
    let typed = ["t: closed", "te: closed", "tex: closed", "text: closed"];
    assert_eq!(record("reopen-space", &["t", "e", "x", "t", " ", "Backspace", "Backspace", "Backspace"]), [&typed[..], &["text : closed", "text: closed", "tex: closed", "te: closed"]].concat());
    assert_eq!(record("reopen-period", &["t", "e", "x", "t", ".", "Backspace", "Backspace", "Backspace"]), [&typed[..], &["text.: closed", "text: closed", "tex: closed", "te: closed"]].concat());
    // The first Backspace finds nothing either, and the word provider never joins the mentions.
    assert_eq!(record("reopen-typo", &["@", "i", "q", "x", "Backspace", "Backspace"]), ["@: abc, index", "@i: index", "@iq: closed", "@iqx: closed", "@iq: closed", "@i: index"]);
}

/// suggestModel.test.ts "reopenOnDelete brings back suggestions that another trigger character added to".
#[gpui::test]
fn reopen_on_delete_brings_back_suggestions_another_trigger_character_added_to(cx: &mut TestAppContext) {
    const MEMBERS: TestProvider = TestProvider { handle: 23, trigger_characters: &["@"], labels: &["foo.bar"], incomplete: false };
    const PROPERTIES: TestProvider = TestProvider { handle: 24, trigger_characters: &["."], labels: &["bar"], incomplete: false };
    let settings = [("editor.quickSuggestions", json!(false)), ("editor.suggest.reopenOnDelete", json!(true))];
    assert_eq!(
        record_suggestions(cx, "reopen-added", &[MEMBERS, PROPERTIES], &settings, &["@", "f", ".", "b", "q", "Backspace"]),
        ["@: foo.bar", "@f: foo.bar", "@f.: foo.bar, bar", "@f.b: foo.bar, bar", "@f.bq: closed", "@f.b: bar, foo.bar"]
    );
}
