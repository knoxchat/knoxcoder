// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::edit::{Edit, whole_lines};
use super::*;
use crate::editor::{ChatState, DiffEvent, Selection};
use crate::testing::{FakeEditor, FakeModel, open_window};
use crate::{Editor, Shared};
use knox_tools::subagent::agents::CustomAgent;
use knox_types::protocol::core::*;
use knox_types::protocol::events::{ApplyState, EditStatus, UiEvent};
use knox_types::protocol::host::{ApplyToFile, InsertAtCursor, OverwriteFile};
use knox_types::protocol::jobs::{BackgroundJob, JobAction, JobKind, JobStatus, JobsResponse};
use knox_types::protocol::org::{OrgActionResult, OrgBoardEpic, OrgBoardSnapshot, OrgCeoAction};
use knox_types::{CurrentFile, Position, RangeInFileWithContents};
use knox_util::testing::{GlobalDir, TempDir};
use knox_util::{links, uri};
use serde_json::json;
use std::collections::{BTreeSet, HashSet};
use std::sync::Mutex;

struct Setup {
    home: GlobalDir,
    dir: TempDir,
    editor: Arc<FakeEditor>,
    window: Arc<Window>,
    events: Arc<Mutex<Vec<UiEvent>>>,
}

fn at(line: u32, character: u32) -> Position {
    Position { line, character }
}

fn range(start: (u32, u32), end: (u32, u32)) -> Range {
    Range { start: at(start.0, start.1), end: at(end.0, end.1) }
}

/// A window whose active file is `file:///w/a.rs` with `text`, of which `selected` is selected.
fn setup(name: &str, text: &str, selected: Range) -> Setup {
    let uri = "file:///w/a.rs".to_owned();
    setup_with(
        name,
        FakeEditor {
            active: Some(CurrentFile { path: uri.clone(), contents: text.into(), ..Default::default() }),
            documents: Mutex::new([(uri.clone(), text.to_owned())].into()),
            selected: Mutex::new(Some(Selection { uri, language: "rust".into(), range: selected })),
            ..Default::default()
        },
    )
}

fn setup_with(name: &str, editor: FakeEditor) -> Setup {
    let (home, dir) = (GlobalDir::new(), TempDir::new(name));
    let editor = Arc::new(FakeEditor { folders: vec![dir.path().to_owned()], ..editor });
    let shared = Arc::new(Shared::new(dir.path().join("storage"), editor.clone()));
    let (window, events) = open_window(&shared, &editor);
    Setup { home, dir, editor, window, events }
}

impl Setup {
    async fn run(&self, id: &str, args: Vec<Value>) -> Vec<UiEvent> {
        self.window.run(id, args).await;
        std::mem::take(&mut self.events.lock().unwrap())
    }

    fn answer(&self, answers: &[Option<&str>]) {
        self.editor.answers.lock().unwrap().extend(answers.iter().map(|answer| answer.map(str::to_owned)));
    }

    fn toasts(&self) -> Vec<String> {
        self.editor.toasts.lock().unwrap().drain(..).map(|(_, message, _)| message).collect()
    }

    /// The documents that were opened.
    fn shown(&self) -> Vec<String> {
        self.editor.shown.lock().unwrap().drain(..).map(|document| document.uri).collect()
    }

    fn commands(&self) -> Vec<String> {
        self.editor.commands.lock().unwrap().drain(..).map(|(id, _)| id).collect()
    }

    fn text(&self) -> String {
        self.editor.documents.lock().unwrap()["file:///w/a.rs"].clone()
    }
}

fn code(contents: &str, range: Range) -> RangeInFileWithContents {
    RangeInFileWithContents { filepath: "file:///w/a.rs".into(), contents: contents.into(), range }
}

#[test]
fn every_command_is_listed_once() {
    let unique: HashSet<_> = ids().collect();
    assert_eq!(unique.len(), ids().count());
}

/// The palette shows a command of the manifest, so it has to do something. The workbench has the ones of pages and changes.
#[test]
fn the_manifest_has_the_commands_of_the_chat_and_the_palette() {
    let manifest: Value = serde_json::from_str(include_str!("../../../../../extensions/builtin/knox/package.json")).unwrap();
    let contributed: BTreeSet<&str> =
        manifest["contributes"]["commands"].as_array().unwrap().iter().map(|command| command["command"].as_str().unwrap()).collect();
    // Commands for lenses, the API for extensions and the docs.
    let internal = [
        "knox.openChat",
        "knox.newSession",
        "knoxchat.defaultQuickAction",
        "knoxchat.focusEditWithoutClear",
        "knoxchat.quickFix",
        "knoxchat.customQuickActionSendToChat",
        "knoxchat.customQuickActionStreamInlineEdit",
        "knoxchat.addModel",
        "knoxchat.sendMainUserInput",
        "knoxchat.sendToTerminal",
        "knoxchat.focusKnoxSessionId",
        "knox.editAssist.run",
        "knoxchat.hideInlineTip",
        "knox.toggleAgentModeCommand",
    ];
    // `checkpoints::tests` compares those of the checkpoints.
    let is_checkpoint = |id: &str| ["knox.checkpoints.", "knox.checkpoint.", "knoxchat.checkpoints."].iter().any(|start| id.starts_with(start));
    let unlisted: Vec<&str> = ids().filter(|id| !contributed.contains(id) && !internal.contains(id) && !is_checkpoint(id)).collect();
    assert_eq!(unlisted, Vec::<&str>::new());
}

/// Settings Sync and the keybindings of the users name them (KN-382, `nativeParity/`).
#[test]
fn the_manifest_keeps_the_ids_of_the_settings_and_the_keys() {
    let manifest: Value = serde_json::from_str(include_str!("../../../../../extensions/builtin/knox/package.json")).unwrap();
    let contributes = &manifest["contributes"];
    let settings = contributes["configuration"]["properties"].as_object().unwrap();
    assert!(settings.keys().all(|id| id.starts_with("knoxchat.") || id.starts_with("knox.checkpoints.")));
    // 71 when KN-382 froze them, and two later ones.
    assert_eq!(settings.len(), 73);
    for id in [
        crate::tips::SETTING,
        "knoxchat.enableInlineCompletions",
        "knoxchat.jev.enabled",
        "knoxchat.memoryBrain.maxBytes",
        "knox.checkpoints.enableAutoCheckpoints",
        "knox.checkpoints.auto.enabled",
        "knox.checkpoints.smart.enableMetrics",
        "knox.checkpoints.inlineDiff.enabled",
    ] {
        assert!(settings.contains_key(id), "{id}");
    }
    assert_eq!(settings["knoxchat.enableInlineCompletions"]["default"], false);

    let named = |list: &str| contributes[list].as_array().unwrap().iter().map(|entry| entry["command"].as_str().unwrap()).collect::<HashSet<_>>();
    let (keys, commands) = (named("keybindings"), named("commands"));
    for id in ["knoxchat.focusKnoxInput", "knoxchat.acceptDiff", "knoxchat.focusEdit", "knox.checkpoints.create", "knox.checkpoints.undo"] {
        assert!(keys.contains(id), "{id}");
    }
    for id in ["knoxchat.newSession", "knoxchat.applyCodeFromChat", "knoxchat.openConfigPage", "knoxchat.focusKnoxInput"] {
        assert!(commands.contains(id), "{id}");
    }
}

#[test]
fn a_range_counts_utf_16_units() {
    let text = "ab😀cd\nsecond\nthird";
    assert_eq!(range_text(text, &range((0, 1), (0, 4))), "b😀");
    assert_eq!(range_text(text, &range((0, 4), (2, 2))), "cd\nsecond\nth");
    assert_eq!(range_text(text, &range((5, 0), (9, 0))), "");
    assert_eq!((whole_lines(&range((1, 3), (3, 0))), whole_lines(&range((1, 0), (1, 0))), whole_lines(&range((1, 0), (2, 1)))), (1..3, 1..2, 1..3));
}

#[tokio::test]
async fn selected_code_goes_to_the_chat_which_hides_when_it_has_the_focus() {
    let setup = setup("add", "fn a() {\n    one();\n}\n", range((1, 4), (2, 1)));
    let selected = UiEvent::HighlightedCode { range: code("    one();\n}", range((1, 4), (2, 1))), prompt: None, should_run: false };
    assert_eq!(setup.run("knoxchat.focusKnoxInput", Vec::new()).await, [UiEvent::FocusInput { clear: true }, selected.clone()]);
    assert_eq!(setup.run("knoxchat.focusKnoxInputWithoutClear", Vec::new()).await, [UiEvent::FocusInput { clear: false }, selected]);
    setup.commands();

    *setup.editor.chat.lock().unwrap() = ChatState { has_focus: true, has_messages: true };
    assert_eq!(setup.run("knoxchat.focusKnoxInput", Vec::new()).await, [UiEvent::FocusInput { clear: true }]);
    assert_eq!(setup.commands(), ["workbench.action.knox.openChat"]);
    assert_eq!(setup.run("knoxchat.focusKnoxInputWithoutClear", Vec::new()).await, []);
    *setup.editor.chat.lock().unwrap() = ChatState { has_focus: true, has_messages: false };
    assert_eq!(setup.run("knoxchat.focusKnoxInput", Vec::new()).await, []);
    assert_eq!(setup.commands(), ["workbench.action.closeAuxiliaryBar"; 2]);
}

#[tokio::test]
async fn a_problem_and_a_quick_action_ask_the_chat() {
    let setup = setup("ask", "one\ntwo\nthree", Range::default());
    let place = range((0, 0), (1, 3));
    let events = setup.run("knoxchat.quickFix", vec![json!(place), json!("unused")]).await;
    let prompt = "Please explain the cause of this error and how to solve it: unused";
    assert_eq!(events, [UiEvent::HighlightedCode { range: code("one\ntwo", place), prompt: Some(prompt.into()), should_run: true }]);
    let events = setup.run("knoxchat.customQuickActionSendToChat", vec![json!("Explain"), json!(place)]).await;
    assert_eq!(events, [UiEvent::HighlightedCode { range: code("one\ntwo", place), prompt: Some("Explain".into()), should_run: true }]);
}

#[tokio::test]
async fn the_edit_mode_takes_whole_lines_a_lens_or_the_stub_at_the_cursor() {
    let text = "fn a() {\n    one();\n}\n\nfn b() {\n    todo!()\n}\n";
    let setup = setup("edit-mode", text, range((0, 3), (2, 0)));
    let events = setup.run("knoxchat.focusEdit", Vec::new()).await;
    assert_eq!(events, [UiEvent::FocusEdit { clear: true }, UiEvent::EditCode(code("fn a() {\n    one();", range((0, 0), (1, 10))))]);
    assert_eq!(*setup.editor.marked.lock().unwrap(), Some(("file:///w/a.rs".into(), 0..2)));

    let events = setup.run("knoxchat.defaultQuickAction", vec![json!({ "range": range((4, 0), (6, 1)) })]).await;
    assert_eq!(events[1], UiEvent::EditCode(code("fn b() {\n    todo!()\n}", range((4, 0), (6, 1)))));

    setup.editor.selected.lock().unwrap().as_mut().unwrap().range = range((5, 6), (5, 6));
    let events = setup.run("knoxchat.focusEdit", Vec::new()).await;
    assert_eq!(events[1], UiEvent::EditCode(code("fn b() {\n    todo!()\n}", range((4, 0), (6, 1)))));

    assert_eq!(setup.run("knoxchat.exitEditMode", Vec::new()).await, [UiEvent::ExitEdit]);
    assert_eq!(*setup.editor.marked.lock().unwrap(), None);
    let events = setup.run("knoxchat.focusEditWithoutClear", Vec::new()).await;
    assert_eq!(events, [UiEvent::FocusEdit { clear: false }, UiEvent::EditCode(code(text, range((0, 0), (7, 0))))]);
}

#[tokio::test]
async fn an_edit_shows_in_the_text_and_the_rest_stays() {
    let setup = setup("stream", "before\nold\nafter\n", Range::default());
    let model = FakeModel::chatting(&["```rust\nnew\n", "more\n```"]);
    let edit = || Edit { uri: "file:///w/a.rs".into(), lines: Some(1..2), prompt: "rename".into(), ..Default::default() };
    let written = setup.window.stream_edit_of(&model, edit()).await.unwrap();
    assert_eq!((written.as_deref(), setup.toasts()), (Some("before\nnew\nmore\nafter\n"), Vec::new()));
    setup.editor.settle_diff("file:///w/a.rs", true).await.unwrap();
    assert_eq!(setup.text(), "before\nnew\nmore\nafter\n");

    // Without an answer the text is as before, the user is told, and the edit mode goes on.
    setup.events.lock().unwrap().clear();
    let failing = FakeModel::chatting(&[]);
    assert_eq!(setup.window.stream_edit_of(&failing, edit()).await.unwrap(), None);
    assert_eq!(setup.text(), "before\nnew\nmore\nafter\n");
    assert_eq!(setup.toasts(), ["Stream diff error: no answer"]);
    assert_eq!(*setup.events.lock().unwrap(), []);
}

#[tokio::test]
async fn code_of_the_chat_goes_into_an_empty_file_and_needs_a_model_for_another() {
    let setup = setup("apply", "", Range::default());
    let request = |text: &str| ApplyToFile { text: text.into(), stream_id: "s".into(), cur_selected_model_title: "Gone".into(), filepath: None };
    let states = || -> Vec<ApplyState> {
        setup.events.lock().unwrap().drain(..).filter_map(|event| if let UiEvent::ApplyState(state) = event { Some(state) } else { None }).collect()
    };
    setup.window.messenger.request(request("fn a() {}")).await.unwrap();
    assert_eq!(setup.text(), "fn a() {}");
    let status: Vec<_> = states().into_iter().map(|state| (state.status.unwrap(), state.filepath)).collect();
    assert_eq!(status, [("streaming".into(), None), ("closed".into(), Some("file:///w/a.rs".into()))]);

    setup.window.messenger.request(request("fn b() {}")).await.unwrap();
    assert_eq!(states().last().unwrap().status.as_deref(), Some("closed"));
    assert_eq!((setup.text().as_str(), setup.toasts().len()), ("fn a() {}", 1));
}

#[tokio::test]
async fn code_of_the_chat_goes_into_the_file_of_the_workspace_that_the_block_names() {
    let setup = setup("apply-path", "", Range::default());
    let folder = setup.dir.path();
    let absolute = folder.join("src/c.rs");
    let in_folder = format!("{}/src/d.rs", folder.file_name().unwrap().to_str().unwrap());
    for (named, file) in [("src/a.rs", "src/a.rs"), ("src/b.rs", "src/b.rs"), (absolute.to_str().unwrap(), "src/c.rs"), (&in_folder, "src/d.rs")] {
        let uri = uri::editor_uri(&folder.join(file));
        setup.editor.documents.lock().unwrap().insert(uri.clone(), String::new());
        let request = ApplyToFile { text: "fn a() {}".into(), stream_id: "s".into(), cur_selected_model_title: "Gone".into(), filepath: Some(named.into()) };
        setup.window.messenger.request(request).await.unwrap();
        let events = std::mem::take(&mut *setup.events.lock().unwrap());
        let Some(UiEvent::ApplyState(state)) = events.last() else { panic!("{events:?}") };
        assert!(uri::equal(state.filepath.as_deref().unwrap(), &uri), "{named}: {state:?}");
        assert_eq!((state.status.as_deref(), setup.toasts()), (Some("closed"), Vec::new()));
        assert_eq!(setup.editor.documents.lock().unwrap()[&uri], "fn a() {}", "{named}");
    }
}

#[tokio::test]
async fn without_a_folder_a_block_with_a_path_goes_nowhere() {
    let setup = setup("apply-nowhere", "", Range::default());
    let editor = Arc::new(FakeEditor::default());
    let (window, events) = open_window(&setup.window.shared, &editor);
    let request = ApplyToFile { text: "x".into(), stream_id: "s".into(), cur_selected_model_title: String::new(), filepath: Some("src/a.rs".into()) };
    window.messenger.request(request).await.unwrap();
    assert_eq!(editor.toasts.lock().unwrap().len(), 1);
    assert!(matches!(events.lock().unwrap().last(), Some(UiEvent::ApplyState(state)) if state.status.as_deref() == Some("closed")));
}

#[tokio::test]
async fn a_written_file_is_taken_back_and_a_new_one_deleted() {
    let setup = setup("undo", "after", Range::default());
    let undo = |filepath: &str, before: Option<&str>| OverwriteFile { filepath: filepath.into(), prev_file_content: before.map(str::to_owned) };
    setup.window.messenger.request(undo("file:///w/a.rs", Some("before"))).await.unwrap();
    assert_eq!(setup.text(), "before");
    let file = setup.dir.path().join("new.rs");
    std::fs::write(&file, "x").unwrap();
    for _ in 0..2 {
        setup.window.messenger.request(undo(file.to_str().unwrap(), None)).await.unwrap();
    }
    assert!(!file.exists() && setup.toasts().is_empty());
    setup.window.messenger.request(InsertAtCursor { text: "x".into() }).await.unwrap();
    assert_eq!(*setup.editor.inserted.lock().unwrap(), ["x"]);
}

#[tokio::test]
async fn a_settled_change_ends_the_edit_mode() {
    let setup = setup("settled", "x", Range::default());
    let listeners = setup.editor.diff_listeners.lock().unwrap().clone();
    listeners.iter().for_each(|listener| listener(DiffEvent::Settled { uri: "file:///w/a.rs".into(), accepted: true }));
    assert_eq!(*setup.events.lock().unwrap(), [UiEvent::EditStatus { status: EditStatus::Done, file_after_edit: None }, UiEvent::ExitEdit]);
}

#[tokio::test]
async fn files_and_the_files_of_a_folder_go_to_the_chat() {
    let setup = setup("files", "", Range::default());
    let folder = setup.dir.path().join("src");
    std::fs::create_dir_all(folder.join("deeper")).unwrap();
    for (name, text) in [("src/a.rs", "a\nb"), ("src/deeper/c.rs", "c"), ("d.rs", "d")] {
        std::fs::write(setup.dir.path().join(name), text).unwrap();
    }
    let selected = json!([uri::editor_uri(&folder), uri::editor_uri(&setup.dir.path().join("d.rs"))]);
    let events = setup.run("knoxchat.selectFilesAsContext", vec![selected[0].clone(), selected]).await;
    let shown = |event: &UiEvent| match event {
        UiEvent::HighlightedCode { range, .. } => (uri::basename(&range.filepath), range.contents.clone(), range.range.end),
        other => panic!("{other:?}"),
    };
    assert_eq!(events.iter().map(shown).collect::<Vec<_>>(), [("a.rs".into(), "a\nb".into(), at(1, 0)), ("d.rs".into(), "d".into(), at(0, 0))]);
    setup.run("knoxchat.selectFilesAsContext", Vec::new()).await;
    assert_eq!(setup.toasts(), ["No files were selected"]);
}

#[tokio::test]
async fn a_link_to_a_transcript_can_be_copied_and_a_file_without_turns_is_refused() {
    let setup = setup("transcript", "", Range::default());
    let file = setup.dir.path().join("chat.md");
    std::fs::write(&file, "nothing here").unwrap();
    setup.answer(&[file.to_str(), file.to_str()]);
    setup.run("knox.session.copyShareLink", Vec::new()).await;
    assert_eq!(*setup.editor.clipboard.lock().unwrap(), links::share(&file));
    assert_eq!(setup.toasts(), ["Knox: copied shareable link for chat.md"]);
    assert_eq!(setup.run("knox.session.importTranscript", Vec::new()).await, []);
    assert!(setup.toasts()[0].starts_with("Knox: no User/Assistant turns found"));
    // A link asks first; nobody pressed Import.
    assert_eq!(setup.run("knox.session.importTranscript", vec![json!(file)]).await, []);
    assert_eq!(setup.toasts(), ["Import Knox transcript from chat.md?"]);
}

#[tokio::test]
async fn a_settings_group_opens_the_settings_of_it() {
    let setup = setup("settings", "", Range::default());
    setup.answer(&[Some("All Knox settings")]);
    setup.run("knox.openSettings", Vec::new()).await;
    let commands = setup.editor.commands.lock().unwrap().clone();
    let (id, args) = &commands[0];
    assert_eq!(id, "workbench.action.openSettings");
    assert!(args[0].as_str().unwrap().starts_with("@id:") && args[0].as_str().unwrap().contains("knoxchat.enableQuickActions"));
}

#[tokio::test]
async fn a_bundle_is_exported_and_imported_elsewhere() {
    let from = setup("bundle-from", "", Range::default());
    let agents = from.dir.path().join(".knoxcoder/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("reviewer.md"), "---\nname: reviewer\n---\nReview.\n").unwrap();
    let bundle = from.dir.path().join("bundle.json");
    from.answer(&[bundle.to_str(), Some("Export unsigned")]);
    from.run("knox.team.export", Vec::new()).await;
    assert_eq!(from.toasts(), ["Exported 1 files"]);

    let to = setup("bundle-to", "", Range::default());
    let copy = to.dir.path().join(".knoxcoder/agents/reviewer.md");
    to.answer(&[bundle.to_str(), None]);
    to.run("knox.team.import", Vec::new()).await;
    assert!(to.toasts().is_empty() && !copy.exists(), "it was refused");
    to.answer(&[bundle.to_str(), Some("Continue"), Some("Dry run (preview only)")]);
    to.run("knox.team.import", Vec::new()).await;
    assert_eq!((to.toasts(), copy.exists()), (vec!["Would write 1 files (0 skipped)".to_owned()], false));
    to.answer(&[bundle.to_str(), Some("Continue"), Some("Import (keep existing files)")]);
    to.run("knox.team.import", Vec::new()).await;
    assert_eq!((to.toasts(), copy.exists()), (vec!["Wrote 1 files (0 skipped)".to_owned()], true));
}

#[tokio::test]
async fn an_agent_is_created_once_and_opened_from_the_list() {
    let setup = setup("agents", "", Range::default());
    setup.run("knox.agents.list", Vec::new()).await;
    assert_eq!(setup.toasts(), ["No custom agents in .knoxcoder/agents (or ~/.knoxcoder/agents). Use Knox: Create Custom Agent."]);

    setup.answer(&[Some("../bad"), Some(" security ")]);
    setup.run("knox.agents.create", Vec::new()).await;
    let file = setup.dir.path().join(".knoxcoder/agents/security.md");
    let text = std::fs::read_to_string(&file).unwrap();
    let agent = CustomAgent::parse(&text, "security.md").unwrap();
    assert_eq!((agent.name.as_str(), agent.readonly, agent.tools.unwrap().len()), ("security", true, 2));
    assert_eq!((setup.toasts(), setup.shown()), (Vec::<String>::new(), vec![uri::editor_uri(&file)]));

    std::fs::write(&file, "---\nname: security\n---\nMine.\n").unwrap();
    setup.answer(&[Some("security")]);
    setup.run("knox.agents.create", Vec::new()).await;
    assert!(setup.toasts()[0].ends_with("security.md already exists") && std::fs::read_to_string(&file).unwrap().contains("Mine."));

    std::fs::create_dir(setup.home.path().join("agents")).unwrap();
    std::fs::write(setup.home.path().join("agents/planner.md"), "---\ndescription: Plans\nreadonly: true\n---\nPlan.\n").unwrap();
    setup.answer(&[Some("planner")]);
    setup.run("knox.agents.list", Vec::new()).await;
    let shown = setup.shown();
    assert!(shown.len() == 1 && uri::equal(&shown[0], &uri::editor_uri(&setup.home.path().join("agents/planner.md"))), "{shown:?}");
}

#[tokio::test]
async fn the_department_is_told_and_a_wrong_number_is_asked_again() {
    let setup = setup("department", "", Range::default());
    let (actions, roadmaps) = (Arc::new(Mutex::new(Vec::new())), Arc::new(Mutex::new(Vec::new())));
    let seen = actions.clone();
    setup.window.messenger.on(move |OrgAction { action }| {
        seen.lock().unwrap().push(action.clone());
        let ok = !matches!(action, OrgCeoAction::StandDown { .. });
        async move { Ok(OrgActionResult { ok, error: None, changed: vec!["KX-1".into(), "EP-1".into()] }) }
    });
    let seen = roadmaps.clone();
    setup.window.messenger.on(move |request: OrgRoadmap| {
        seen.lock().unwrap().push(request);
        async { Ok(Ok("run".into())) }
    });
    let epic = |id: &str, state: &str| OrgBoardEpic { id: id.into(), title: "Search".into(), state: state.into(), ..Default::default() };
    let board = OrgBoardSnapshot { epics: vec![epic("EP-0", "cancelled"), epic("EP-1", "done")], ..Default::default() };
    setup.window.messenger.on(move |_: OrgBoard| {
        let board = board.clone();
        async move { Ok(board) }
    });

    setup.answer(&[Some("Ship search"), Some("99"), Some("4"), Some("many"), Some(" 5000 ")]);
    setup.run("knox.org.setGoal", Vec::new()).await;
    assert_eq!(*roadmaps.lock().unwrap(), [OrgRoadmap { goal: "Ship search".into(), weeks: Some(4), budget_tokens: Some(5000) }]);
    assert!(setup.editor.questions.lock().unwrap().contains(&"1 to 52".to_owned()));

    setup.toasts();
    setup.answer(&[Some("EP-1"), Some("Undo Epic"), None, Some("Stand Down")]);
    setup.run("knox.org.undoEpic", Vec::new()).await;
    assert_eq!(setup.toasts(), ["EP-1 undone: KX-1. Restore the checkpoint to put it back."]);
    setup.run("knox.org.standDown", Vec::new()).await;
    assert_eq!(actions.lock().unwrap().len(), 1, "nobody confirmed");
    setup.run("knox.org.standDown", Vec::new()).await;
    assert_eq!(setup.toasts(), ["Could not stand the Department down"]);
}

/// ORG-147.
#[tokio::test]
async fn a_prd_that_was_never_saved_is_built() {
    let untitled = |text: &str, language: &str| {
        let uri = "untitled:Untitled-1".to_owned();
        let active = CurrentFile { is_untitled: true, path: uri.clone(), contents: text.into(), ..Default::default() };
        let selected = Selection { uri, language: language.into(), range: Range::default() };
        setup_with("prd", FakeEditor { active: Some(active), selected: Mutex::new(Some(selected)), ..Default::default() })
    };
    for (text, language, built) in [("# Search", "markdown", vec!["# Search"]), ("# Search", "plaintext", vec![]), ("", "markdown", vec![])] {
        let setup = untitled(text, language);
        let prds = Arc::new(Mutex::new(Vec::new()));
        let seen = prds.clone();
        setup.window.messenger.on(move |request: OrgSpec| {
            seen.lock().unwrap().push(request.prd);
            async { Ok(Err("It is off".into())) }
        });
        setup.run("knox.org.buildFromPrd", Vec::new()).await;
        assert_eq!(*prds.lock().unwrap(), built, "{language}");
    }
}

#[tokio::test]
async fn a_background_agent_starts_and_is_merged_once_it_is_done() {
    let setup = setup("jobs", "", Range::default());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    setup.window.messenger.on(move |request: AgentJobs| {
        seen.lock().unwrap().push((request.action, request.task, request.job_id));
        // As the core lists them: `knox_core::background` `row`.
        let job = |id: &str, kind, status, detail: &str| BackgroundJob {
            id: id.into(),
            kind,
            status,
            title: "Fix it".into(),
            detail: Some(detail.into()),
            ..Default::default()
        };
        let jobs = vec![
            job("sh1", JobKind::Shell, JobStatus::Exited, "ok"),
            job("bg2", JobKind::Bg, JobStatus::Running, "running"),
            job("bg1", JobKind::Bg, JobStatus::Exited, "done"),
        ];
        async move { Ok(JobsResponse { ok: true, error: None, jobs }) }
    });
    setup.answer(&[Some(" Fix it "), Some("Auto (YOLO, default)"), Some("bg1")]);
    setup.run("knox.bg.start", Vec::new()).await;
    assert!(setup.toasts()[0].starts_with("Background job bg2 is running"));
    setup.run("knox.bg.merge", Vec::new()).await;
    assert_eq!(setup.toasts(), ["Merged bg1"]);
    setup.answer(&[Some("bg1")]);
    setup.run("knox.bg.list", Vec::new()).await;
    assert_eq!(setup.toasts(), ["bg1 done: Fix it"]);
    let asked = asked.lock().unwrap();
    assert_eq!(asked[0], (JobAction::Start, Some("Fix it".into()), None));
    assert_eq!(asked[2], (JobAction::Merge, None, Some("bg1".into())));
}
