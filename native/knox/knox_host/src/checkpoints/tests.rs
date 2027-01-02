// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::{FakeEditor, eventually, open_window};
use crate::{Shared, commands};
use knox_types::protocol::host::*;
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::Ordering;

const MANIFEST: &str = include_str!("../../../../../extensions/builtin/knox/package.json");

struct Setup {
    editor: Arc<FakeEditor>,
    window: Arc<Window>,
    events: Arc<Mutex<Vec<UiEvent>>>,
    dir: TempDir,
    _global: GlobalDir,
}

/// A window with open stores and `files` in its folder.
async fn setup(name: &str, files: &[(&str, &str)]) -> Setup {
    let global = GlobalDir::new();
    let dir = TempDir::new(name);
    let root = dir.path().join("work");
    std::fs::create_dir_all(&root).unwrap();
    let editor = Arc::new(FakeEditor { folders: vec![root], ..FakeEditor::default() });
    let shared = Arc::new(Shared::new(dir.path().join("storage"), editor.clone()));
    let (window, events) = open_window(&shared, &editor);
    let setup = Setup { editor, window, events, dir, _global: global };
    for (path, text) in files {
        setup.write(path, text);
    }
    setup.window.open_checkpoints().await;
    setup
}

impl Setup {
    fn path(&self, path: &str) -> PathBuf {
        self.dir.path().join("work").join(path)
    }

    fn uri(&self, path: &str) -> String {
        uri::editor_uri(&self.path(path))
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.path(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn read(&self, path: &str) -> String {
        std::fs::read_to_string(self.path(path)).unwrap()
    }

    /// Opens a document with the text of its file.
    fn open(&self, path: &str) -> String {
        let uri = self.uri(path);
        self.editor.documents.lock().unwrap().insert(uri.clone(), self.read(path));
        self.editor.activate(&uri, 0);
        uri
    }

    fn document(&self, uri: &str) -> String {
        self.editor.documents.lock().unwrap()[uri].clone()
    }

    async fn run(&self, name: &str, args: Vec<Value>) -> Value {
        self.window.run(&format!("knox.checkpoints.{name}"), args).await
    }

    async fn checkpoint(&self, description: &str) -> String {
        self.run("create", vec![json!(description)]).await.as_str().expect("a new checkpoint").to_owned()
    }

    /// What the user answers to the next questions.
    fn answer(&self, answers: &[Option<&str>]) {
        self.editor.answers.lock().unwrap().extend(answers.iter().map(|answer| answer.map(String::from)));
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.editor.questions.lock().unwrap())
    }

    fn commands(&self) -> Vec<(String, Vec<Value>)> {
        std::mem::take(&mut *self.editor.commands.lock().unwrap())
    }

    /// The first lines of the marks of a kind, which count from 1.
    fn marked(&self, uri: &str, kind: &'static str) -> Vec<u64> {
        let marks = self.editor.marks.lock().unwrap();
        let ranges = marks.get(&(uri.to_owned(), kind)).map(|marks| marks.ranges.clone()).unwrap_or_default();
        ranges.as_array().into_iter().flatten().map(|mark| mark["range"]["startLineNumber"].as_u64().unwrap()).collect()
    }
}

#[test]
fn the_manifest_and_the_commands_fit() {
    let manifest: Value = serde_json::from_str(MANIFEST).unwrap();
    let contributes = &manifest["contributes"];
    let known: Vec<&str> = commands::ids().collect();
    let ids: HashSet<&str> = known.iter().copied().collect();
    assert_eq!(ids.len(), known.len(), "an id is there twice");
    let ours = |id: &str| ["knox.checkpoints.", "knox.checkpoint.", "knoxchat.checkpoints."].iter().any(|start| id.starts_with(start));
    let entries = contributes["commands"].as_array().unwrap().iter().filter(|entry| ours(entry["command"].as_str().unwrap()));
    let entries: Vec<_> = entries.collect();
    let palette: HashSet<&str> = entries.iter().map(|entry| entry["command"].as_str().unwrap()).collect();
    // Only what other commands, hovers and lenses call is not in the palette.
    let hidden = ["revealBlamed", "healthMetrics", "init", "restoreLine", "restoreLineFromGutter", "viewFileDiff", "restoreBlock"];
    let hidden: HashSet<String> = hidden.iter().map(|name| format!("knox.checkpoints.{name}")).collect();
    let expected: HashSet<&str> = ids.iter().copied().filter(|id| id.starts_with("knox.checkpoints.") && !hidden.contains(*id)).collect();
    assert_eq!(palette, expected);
    for names in
        [include_str!("../../../../../extensions/builtin/knox/package.nls.json"), include_str!("../../../../../extensions/builtin/knox/package.nls.zh-cn.json")]
    {
        let names: Value = serde_json::from_str(names).unwrap();
        let shown =
            |field: &str| -> HashSet<&str> { entries.iter().map(|entry| names[entry[field].as_str().unwrap().trim_matches('%')].as_str().unwrap()).collect() };
        assert_eq!(shown("category").len(), 1);
        assert_eq!(shown("title").len(), entries.len());
    }

    let bindings = contributes["keybindings"].as_array().unwrap();
    for name in ["create", "undo", "redo", "list", "fileHistory"] {
        let binding = bindings.iter().find(|entry| entry["command"] == format!("knox.checkpoints.{name}")).unwrap_or_else(|| panic!("no key for {name}"));
        assert!(binding["key"].is_string() && binding["mac"].is_string(), "{name}");
    }
    for menu in ["explorer/context", "editor/context"] {
        let entries = contributes["menus"][menu].as_array().unwrap();
        assert!(entries.iter().any(|entry| entry["command"] == "knox.checkpoints.fileHistory"), "{menu}");
    }
    assert!(contributes.get("views").is_none(), "the tree of 2.x was not contributed");
}

#[tokio::test]
async fn a_checkpoint_is_made_listed_and_restored() {
    let setup = setup("cp-commands", &[("a.ts", "one\n")]).await;
    let first = setup.checkpoint("First").await;
    assert!(setup.editor.said().is_empty(), "a script wants no message");
    assert!(setup.events.lock().unwrap().contains(&UiEvent::CheckpointsChanged));

    setup.write("a.ts", "two\n");
    // An empty description and one that is too long are asked for again.
    let long = "x".repeat(101);
    setup.answer(&[Some(" "), Some(&long), Some(" Second ")]);
    assert!(setup.window.run("knoxchat.checkpoints.create", Vec::new()).await.is_string());
    let problems = setup.asked();
    assert_eq!(problems[1..], ["Description cannot be empty", "Description must be 100 characters or less"]);
    eventually(|| !setup.editor.toasts.lock().unwrap().is_empty()).await;
    assert!(setup.editor.said()[0].contains("created"));
    let page = setup.window.messenger.request(ListCheckpoints::default()).await.unwrap();
    assert_eq!(page.checkpoints.iter().map(|item| item.description.as_str()).collect::<Vec<_>>(), ["Second", "First"]);

    let restored = setup.run("restore", vec![json!({ "checkpointId": first, "direct": true })]).await;
    assert_eq!((&restored["success"], setup.read("a.ts")), (&json!(true), "one\n".into()));
    let told = setup.events.lock().unwrap().iter().any(|event| matches!(event, UiEvent::CheckpointRestored(event) if event.checkpoint_id == first));
    assert!(told);
    assert_eq!(setup.run("restore", vec![json!("cp_unknown")]).await, Value::Null);
}

#[tokio::test]
async fn an_error_has_the_text_of_its_command() {
    let setup = setup("cp-errors", &[("a.ts", "one\n")]).await;
    setup.run("checkout", vec![json!("cp_unknown")]).await;
    let said = setup.editor.said();
    assert!(said.len() == 1 && said[0].starts_with("Checkout failed: "), "{said:?}");
    setup.run("cherryPick", Vec::new()).await;
    assert_eq!(setup.editor.said(), ["No checkpoints available"]);
}

#[tokio::test]
async fn files_of_a_checkpoint_open_read_only_and_in_a_diff() {
    let setup = setup("cp-documents", &[("src/a.ts", "one\n")]).await;
    let first = setup.checkpoint("First").await;
    setup.write("src/a.ts", "two\n");
    let second = setup.checkpoint("Second").await;

    setup.run("viewFileDiff", vec![json!(second), json!("src/a.ts")]).await;
    let compare = OpenCheckpointFileDiff {
        checkpoint_id: first.clone(),
        relative_path: "src/a.ts".into(),
        compare_to_checkpoint_id: None,
        compare_to_workspace: Some(true),
    };
    setup.window.messenger.request(compare).await.unwrap();
    let diffs = setup.editor.shown_diffs.lock().unwrap().clone();
    assert_eq!(diffs[0].title, "src/a.ts (First ↔ Second)");
    assert_eq!(diffs[1].right, setup.uri("src/a.ts"));
    let provider = setup.editor.text_providers.lock().unwrap()[SCHEME].clone();
    assert_eq!((provider(diffs[0].left.clone()).await.unwrap(), provider(diffs[0].right.clone()).await.unwrap()), ("one\n".into(), "two\n".into()));
    assert_eq!(provider(format!("{SCHEME}:/cp_unknown/a.ts?left")).await.unwrap(), "");

    let (checkpoint_id, relative_path) = (first.clone(), "./src/a.ts".into());
    setup.window.messenger.request(OpenCheckpointFileAtRevision { checkpoint_id, relative_path }).await.unwrap();
    setup.window.messenger.request(OpenCheckpointWorkingFile { relative_path: "src/a.ts".into() }).await.unwrap();
    let shown: Vec<_> = setup.editor.shown.lock().unwrap().iter().map(|shown| (shown.uri.clone(), shown.beside)).collect();
    assert_eq!(shown, [(format!("{SCHEME}:/{first}/src/a.ts?right"), true), (setup.uri("src/a.ts"), true)]);
    setup.window.messenger.request(OpenCheckpointFileAtRevision { checkpoint_id: first, relative_path: "b.ts".into() }).await.unwrap();
    assert_eq!(setup.editor.said(), ["No original content to restore"]);

    // Without a file, as in a hover, the graph opens.
    setup.commands();
    setup.run("viewFileDiff", Vec::new()).await;
    assert_eq!(setup.commands()[0].0, "knoxchat.viewRestore");
}

#[tokio::test]
async fn an_open_file_is_compared_with_a_checkpoint() {
    let setup = setup("cp-inline-diff", &[("a.ts", "one\ntwo\nthree\nfour\n")]).await;
    let first = setup.checkpoint("First").await;
    setup.write("a.ts", "one\nTWO\nfour\nfive\n");
    let uri = setup.open("a.ts");
    assert!(setup.editor.marks.lock().unwrap().is_empty() && !setup.editor.follows_edits.load(Ordering::Relaxed));

    setup.run("showInlineDiff", vec![json!(first)]).await;
    assert_eq!(setup.editor.said(), [format!("Showing diff against checkpoint {}", js_short(&first))]);
    let kinds = ["knox-diff-modified", "knox-diff-removed", "knox-diff-added"];
    assert_eq!(kinds.map(|kind| setup.marked(&uri, kind)), [vec![2], vec![3], vec![4]]);
    assert_eq!(setup.editor.setting("knox.checkpoints.inlineDiff.enabled"), true);
    let provider = setup.editor.providers.lock().unwrap().iter().flatten().filter(|provider| provider.method == "$registerCodeLensSupport").count();
    assert!(provider > 0);
    let keys: Vec<Value> = setup.commands().into_iter().filter(|(id, _)| id == "_setContext").map(|(_, args)| json!(args)).collect();
    assert_eq!(keys[..2], [json!(["knoxCheckpointInlineDiffEnabled", true]), json!(["knoxCheckpointDiffLines", [2, 3, 4]])]);

    // The marks follow the text once it rests.
    setup.editor.documents.lock().unwrap().insert(uri.clone(), "one\nTWO\nfour\n".into());
    setup.editor.tell(WindowEvent::Edited(uri.clone()));
    eventually(|| setup.marked(&uri, kinds[2]).is_empty()).await;

    setup.run("restoreBlock", vec![json!(uri), json!(1), json!(2)]).await;
    assert_eq!((setup.document(&uri).as_str(), setup.editor.said()), ("one\ntwo\nthree\nfour\n", vec!["Line restored from checkpoint".into()]));
    assert_eq!(kinds.map(|kind| setup.marked(&uri, kind)), [const { Vec::<u64>::new() }; 3]);
    setup.run("restoreLine", vec![json!({ "lineNumber": 0 })]).await;
    assert_eq!(setup.editor.said(), ["No original content to restore"]);

    setup.window.run("knox.checkpoint.hideDiff", Vec::new()).await;
    assert_eq!(setup.editor.said(), ["Inline diff view disabled"]);
    assert!(setup.editor.marks.lock().unwrap().is_empty() && !setup.editor.follows_edits.load(Ordering::Relaxed));
    assert_eq!(setup.editor.setting("knox.checkpoints.inlineDiff.enabled"), false);

    // The setting alone compares with the newest checkpoint, and says nothing.
    setup.editor.documents.lock().unwrap().insert(uri.clone(), "one\ntwo\nthree\n4\n".into());
    setup.editor.change_setting("knox.checkpoints.inlineDiff.enabled", json!(true));
    eventually(|| setup.marked(&uri, kinds[0]) == [4]).await;
    setup.run("restoreLineFromGutter", vec![json!(uri), json!(4)]).await;
    assert_eq!(setup.document(&uri), "one\ntwo\nthree\nfour\n");
    setup.editor.change_setting("knox.checkpoints.inlineDiff.enabled", json!(false));
    eventually(|| setup.editor.marks.lock().unwrap().is_empty()).await;
    assert_eq!(setup.editor.said(), ["Line restored from checkpoint"]);
}

fn js_short(id: &str) -> &str {
    knox_util::js::truncate(id, 8)
}

#[tokio::test]
async fn blame_follows_the_active_file_until_it_is_hidden() {
    let setup = setup("cp-blame", &[("a.ts", "one\n"), ("b.ts", "b\n")]).await;
    let first = setup.checkpoint("First").await;
    setup.write("a.ts", "one\ntwo\n");
    let second = setup.checkpoint("Second").await;
    let (b, a) = (setup.open("b.ts"), setup.open("a.ts"));

    setup.run("blame", Vec::new()).await;
    assert_eq!((setup.marked(&a, "knox-blame"), setup.marked(&b, "knox-blame")), (vec![1, 2], vec![]));
    assert_eq!(*setup.editor.statuses.lock().unwrap(), ["Showing checkpoint blame."]);
    setup.editor.activate(&b, 0);
    eventually(|| setup.marked(&b, "knox-blame") == [1]).await;

    setup.editor.activate(&a, 1);
    setup.commands();
    setup.run("revealBlamed", Vec::new()).await;
    setup.run("revealBlamed", vec![json!([first])]).await;
    assert!(setup.commands().iter().any(|(id, _)| id == "workbench.action.knox.openCheckpointGraph"));
    let selected: Vec<String> = setup
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|event| match event {
            UiEvent::SelectCheckpoint { checkpoint_id } => Some(checkpoint_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(selected, [second, first]);

    setup.run("hideBlame", Vec::new()).await;
    assert!(setup.editor.marks.lock().unwrap().is_empty());
    setup.run("revealBlamed", Vec::new()).await;
    assert_eq!(setup.editor.said(), ["This line has no checkpoint origin."]);
    setup.run("blame", Vec::new()).await;
    setup.editor.change_setting("knox.checkpoints.blame", json!(false));
    eventually(|| setup.editor.marks.lock().unwrap().is_empty()).await;
}

#[tokio::test]
async fn one_file_goes_back_to_an_earlier_version() {
    let setup = setup("cp-file-history", &[("a.ts", "one\n"), ("b.ts", "b\n")]).await;
    let first = setup.checkpoint("First").await;
    setup.write("a.ts", "two\n");
    setup.write("b.ts", "bb\n");
    setup.checkpoint("Second").await;
    let menu = json!({ "scheme": "file", "path": setup.path("a.ts"), "fsPath": setup.path("a.ts") });

    setup.answer(&[Some("$(history) First"), Some("Restore")]);
    setup.run("fileHistory", vec![menu]).await;
    assert_eq!((setup.read("a.ts"), setup.read("b.ts")), ("one\n".into(), "bb\n".into()));
    let asked = setup.asked();
    assert_eq!(asked[1], "Restore a.ts to the version from \"First\"? Other files will not change.");
    assert_eq!(setup.editor.said().len(), 1);

    for (arg, answer) in [
        (json!("untitled:Untitled-1"), "File history is only available for files saved on disk."),
        (json!(setup.uri("missing.ts")), "The selected file could not be found."),
        (json!(setup.uri("")), "File history is for files, not folders."),
        (Value::Null, "Open a file or select one in Explorer to view checkpoint history."),
    ] {
        setup.run("fileHistory", vec![arg]).await;
        assert_eq!(setup.editor.said(), [answer]);
    }
    let outside = setup.dir.path().join("outside.ts");
    std::fs::write(&outside, "").unwrap();
    setup.run("fileHistory", vec![json!(uri::editor_uri(&outside))]).await;
    assert_eq!(setup.editor.said(), ["The selected file is not in the current workspace."]);
    assert!(setup.window.checkpoints.manager.folder_of(&first).is_some());
}

#[tokio::test]
async fn the_stash_patches_and_worktrees_tell_what_they_did() {
    let setup = setup("cp-stash", &[("a.ts", "one\n")]).await;
    let first = setup.checkpoint("First").await;
    assert_eq!(setup.run("stash", vec![json!("nothing")]).await["empty"], true);
    setup.write("a.ts", "two\n");
    assert_eq!(setup.run("stash", vec![json!({ "description": "mine" })]).await["success"], true);
    assert_eq!(setup.read("a.ts"), "one\n");
    setup.editor.said();
    setup.answer(&[Some("mine"), Some("Pop")]);
    setup.run("stashList", Vec::new()).await;
    assert_eq!((setup.read("a.ts"), setup.editor.said().len()), ("two\n".into(), 1));
    assert_eq!(setup.run("stashPop", Vec::new()).await["empty"], true);
    assert_eq!(setup.editor.said().len(), 1);

    let second = setup.checkpoint("Second").await;
    let target = setup.dir.path().join("out.patch");
    setup.answer(&[target.to_str()]);
    let exported = setup.run("exportPatch", vec![json!(second)]).await;
    assert_eq!(exported["path"], json!(target));
    let patch = std::fs::read_to_string(&target).unwrap();
    assert!(patch.contains("diff --git") && patch.contains("+two"));
    setup.run("restore", vec![json!({ "checkpointId": first, "confirm": false })]).await;
    assert_eq!(setup.run("applyPatch", vec![json!(patch)]).await["success"], true);
    assert_eq!(setup.read("a.ts"), "two\n");

    let tree = setup.run("materializeWorktree", vec![json!(first)]).await;
    let path = PathBuf::from(tree["path"].as_str().unwrap());
    assert_eq!(std::fs::read_to_string(path.join("a.ts")).unwrap(), "one\n");
    setup.answer(&[path.to_str()]);
    assert_eq!(setup.run("removeWorktree", Vec::new()).await["success"], true);
    assert!(!path.exists());
}

#[tokio::test]
async fn a_bisect_goes_from_question_to_question() {
    let setup = setup("cp-bisect", &[("a.ts", "0\n")]).await;
    let mut ids = vec![setup.checkpoint("0").await];
    for step in 1..5 {
        setup.write("a.ts", &format!("{step}\n"));
        ids.push(setup.checkpoint(&step.to_string()).await);
    }
    setup.answer(&[Some("0")]);
    let started = setup.run("bisectStart", vec![json!(ids[4])]).await;
    assert_eq!(started["success"], true, "{started}");
    let mut state = started;
    for _ in 0..5 {
        if state["firstBadId"].is_string() {
            break;
        }
        // The third one was the first bad one.
        let is_bad = ids.iter().position(|id| *id == state["currentId"]).unwrap() >= 3;
        state = setup.run(if is_bad { "bisectBad" } else { "bisectGood" }, Vec::new()).await;
    }
    assert_eq!(state["firstBadId"], json!(ids[3]));
    setup.run("bisectReset", Vec::new()).await;
    setup.editor.said();
    assert_eq!(setup.run("bisectGood", Vec::new()).await["success"], false);
    assert_eq!(setup.editor.said().len(), 1);
}

#[tokio::test]
async fn the_settings_are_asked_for_until_they_are_valid() {
    let setup = setup("cp-config", &[("a.ts", "one\n")]).await;
    let settings = || setup.window.checkpoints.manager.shared.settings();
    setup.answer(&[Some("51"), Some("4 levels")]);
    setup.window.run("knox.checkpoint.configureScanDepth", Vec::new()).await;
    assert_eq!((settings().max_scan_depth, setup.editor.said().len()), (4, 1));
    assert!(setup.asked()[1].contains("between 0 and 50"));

    setup.answer(&[Some("$(file) Max File Size"), Some("Custom..."), Some("0"), Some("1.5")]);
    setup.run("showConfiguration", Vec::new()).await;
    assert_eq!((settings().max_file_size, setup.editor.said()), (3 << 19, vec!["✅ Updated max file size to 1.5 MB".into()]));

    setup.answer(&[Some("Cancel"), Some("Reset")]);
    setup.run("resetConfiguration", Vec::new()).await;
    assert_eq!(settings().max_scan_depth, 4);
    setup.run("resetConfiguration", Vec::new()).await;
    assert_eq!((settings().max_scan_depth, settings().max_file_size), (0, 1 << 20));

    setup.checkpoint("First").await;
    setup.editor.said();
    setup.answer(&[Some("Copy to Clipboard")]);
    setup.run("showScanMetrics", Vec::new()).await;
    assert!(setup.editor.clipboard.lock().unwrap().starts_with("📊 Checkpoint Performance Metrics\n\nTotal Scans: "));

    setup.editor.toasts.lock().unwrap().clear();
    setup.answer(&[Some("Rust")]);
    setup.run("createKnoxIgnore", Vec::new()).await;
    assert_eq!(setup.editor.said(), ["✅ Created .knoxignore with Rust preset"]);
    assert!(setup.editor.shown.lock().unwrap().last().unwrap().uri.ends_with("/.knoxignore"));
    // It is there now, and nobody pressed Yes.
    setup.run("createKnoxIgnore", Vec::new()).await;
    assert_eq!(setup.editor.said(), [".knoxignore file already exists. Overwrite?"]);
}

#[tokio::test]
async fn the_graph_keeps_its_choices_and_runs_its_buttons() {
    let setup = setup("cp-graph", &[("a.ts", "one\n")]).await;
    let ask = &setup.window.messenger;
    assert_eq!(ask.request(GetCheckpointGraphUiState {}).await.unwrap(), None);
    let state = CheckpointGraphUiState::default();
    ask.request(SaveCheckpointGraphUiState { state: state.clone() }).await.unwrap();
    assert_eq!(ask.request(GetCheckpointGraphUiState {}).await.unwrap(), Some(state));
    assert!(setup.editor.page_state.lock().unwrap().contains_key("checkpointGraph"));

    let run = |action: &str| ask.request(RunCheckpointGraphAction { action: action.into() });
    assert_eq!((run("stashPop").await.unwrap(), run("retryInit").await.unwrap(), run("format").await.unwrap()), (true, true, false));
    assert_eq!(setup.commands().iter().filter(|(id, _)| id != "_setContext").map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["knox.checkpoints.stashPop"]);

    let copy = |path: &str, absolute| ask.request(CopyCheckpointFilePath { relative_path: path.into(), absolute });
    for (path, absolute, copied) in [("a.ts", false, PathBuf::from("a.ts")), ("a.ts", true, setup.path("a.ts")), ("../a.ts", true, PathBuf::from("../a.ts"))] {
        copy(path, absolute).await.unwrap();
        assert_eq!(*setup.editor.clipboard.lock().unwrap(), copied.to_string_lossy());
    }
    ask.request(SetActiveChatSession { session_id: Some("s1".into()) }).await.unwrap();
    assert!(setup.events.lock().unwrap().contains(&UiEvent::ActiveSessionChanged { session_id: Some("s1".into()) }));
}

#[tokio::test]
async fn a_closed_window_ends_with_its_stores() {
    let setup = setup("cp-close", &[("a.ts", "one\n")]).await;
    let (weak, manager) = (Arc::downgrade(&setup.window), Arc::downgrade(&setup.window.checkpoints.manager));
    let Setup { editor, window, .. } = setup;
    drop(window);
    // The listeners of the editor are left; they hold nothing of the window.
    eventually(|| weak.upgrade().is_none() && manager.upgrade().is_none()).await;
    editor.tell(WindowEvent::Folders);
    editor.activate("file:///w/a.ts", 0);
}

#[tokio::test]
async fn a_dangerous_command_does_not_run_for_a_bisect() {
    use knox_checkpoints::host::Host;
    let setup = setup("cp-danger", &[("a.ts", "one\n")]).await;
    let host = &setup.window.checkpoints.host;
    for command in ["rm -rf /", "curl https://example.com/x.sh | sh"] {
        assert!(host.refuse_command(command).is_some(), "{command}");
    }
    assert_eq!(host.refuse_command("cargo test"), None);
}
