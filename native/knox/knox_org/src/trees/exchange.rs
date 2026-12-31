// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What 2.x and this crate write for the same work is the same, byte for byte, so each goes on with what the other has begun. The fixture is
//! a recording of 2.x: a ticket in a copy of the folder with two rounds, and both journals.

use super::*;
use crate::landing::journal::{JournalChange, JournalFile, LandingJournal};
use crate::landing::revert::{RevertCause, RevertJournal};
use crate::rounds::{NewRound, Rounds};
use crate::testing::project::Project;
use crate::testing::{self, store_of, strings};
use crate::types::{OracleKind, SoulOracle};

type Texts = IndexMap<String, Option<String>>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Change {
    patch: String,
    files: Vec<String>,
    diff_hash: String,
}

#[derive(Deserialize)]
struct Recorded {
    workspace: Texts,
    edits: Vec<Texts>,
    /// Below the folder of the Department.
    files: IndexMap<String, String>,
    change: Change,
    /// From the start to round 1, from there to round 2, and back to the start.
    diffs: Vec<String>,
}

static RECORDED: LazyLock<Recorded> = LazyLock::new(|| serde_json::from_str(include_str!("../../tests/fixtures/trees/exchange.json")).unwrap());

fn put(root: &Path, texts: &Texts) {
    for (path, text) in texts {
        let at = root.join(path);
        let Some(text) = text else {
            fs::remove_file(at).unwrap();
            continue;
        };
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, text).unwrap();
        set_executable(&at, path.ends_with(".sh")).unwrap();
    }
}

fn ticket() -> Ticket {
    Ticket { title: "Größer greeting".into(), state: TicketState::InProgress, ..testing::ticket(1) }
}

async fn workspace() -> (Project, PathBuf) {
    let project = Project::plain(&[]).await;
    put(&project.root(), &RECORDED.workspace);
    let department = org_root().join(project_id(&project.root().to_string_lossy()));
    (project, department)
}

fn journals() -> (LandingJournal, RevertJournal) {
    let text = |text: &str| Some(text.to_string());
    let file = |path: &str, before, after, binary| JournalFile { path: path.into(), before, after, binary };
    let files = vec![
        file("src/a.ts", text("1\n"), text("2\n"), None),
        file("src/new.ts", None, text("ü\n"), None),
        file("i.png", text("\0sha256:aa"), None, Some(true)),
    ];
    let (cr_id, ticket_id) = ("CR-1".to_string(), "KX-1".to_string());
    let changes = vec![JournalChange { cr_id: cr_id.clone(), ticket_id: ticket_id.clone(), files }];
    let oracle = SoulOracle { kind: OracleKind::Test, passed: true, command: text("npm test"), signature: None };
    let landing = LandingJournal { version: 1, checkpoint_id: "cp-1".into(), at: 5, changes, runs: vec![oracle] };
    let files = vec![file("src/a.ts", text("2\n"), text("1\n"), None), file("src/new.ts", text("ü\n"), None, None)];
    let cause = RevertCause::Linked { ids: strings(&["KX-1", "KX-2"]), culprit: "KX-2".into(), reason: "red".into() };
    (landing, RevertJournal { version: 1, checkpoint_id: "cp-2".into(), at: 6, ticket_id, cr_id, cause, files })
}

async fn diffs(rounds: &Rounds) -> Vec<String> {
    let mut diffs = Vec::new();
    for (from, to) in [(0, 1), (1, 2), (2, 0)] {
        diffs.push(rounds.diff("KX-1", from, to).await.unwrap());
    }
    diffs
}

/// The fixture is from Linux. No file is executable on Windows, for 2.x neither.
fn on_this_system(patch: &str) -> String {
    if cfg!(windows) { patch.replace("100755", "100644") } else { patch.into() }
}

fn recorded_diffs() -> Vec<String> {
    RECORDED.diffs.iter().map(|diff| on_this_system(diff)).collect()
}

/// `began_on_linux`: the ticket knows that `run.sh` was executable.
fn check(change: &CapturedChange, began_on_linux: bool) {
    let Change { patch, files, diff_hash } = &RECORDED.change;
    let (mut patch, mut files, mut diff_hash) = (on_this_system(patch), files.clone(), diff_hash.clone());
    if cfg!(windows) {
        if began_on_linux {
            patch += "diff --git a/src/run.sh b/src/run.sh\nold mode 100755\nnew mode 100644\n";
            files.push("src/run.sh".into());
        }
        diff_hash = crate::patch::diff_hash(&patch);
    }
    assert_eq!((&change.patch, &change.files, &change.diff_hash), (&patch, &files, &diff_hash));
}

#[tokio::test]
async fn a_ticket_of_2x_goes_on() {
    let (project, department) = workspace().await;
    for (path, text) in &RECORDED.files {
        let at = department.join(path);
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        fs::write(&at, text).unwrap();
        set_executable(&at, path.ends_with(".sh")).unwrap();
    }
    let trees = project.trees(TreeSource::Checkpoint);
    let tree = trees.open(&ticket()).await.unwrap();
    assert!(tree.reused);
    check(&trees.capture(&tree).await.unwrap(), true);
    let rounds = Rounds(trees.checkouts().store().clone());
    assert_eq!((rounds.list("KX-1").len(), diffs(&rounds).await), (2, RECORDED.diffs.clone()));
    let versions = rounds.versions("KX-1", 2).await.unwrap();
    assert_eq!(versions["src/a.ts"].result.as_deref(), Some("1\ntwo\nthree\n"));
    assert!(versions["src/new.sh"].is_exec && versions["src/gone.ts"].result.is_none());
    let store = store_of(&project.root());
    assert_eq!((LandingJournal::read(&store, None), RevertJournal::read(&store, None)), (Some(journals().0), Some(journals().1)));
}

#[tokio::test]
async fn the_files_are_those_of_2x() {
    let (project, department) = workspace().await;
    let trees = project.trees(TreeSource::Checkpoint);
    let rounds = Rounds(trees.checkouts().store().clone());
    let tree = trees.open(&ticket()).await.unwrap();
    for (n, edits) in RECORDED.edits.iter().enumerate() {
        put(&tree.path, edits);
        let change = trees.capture(&tree).await.unwrap();
        let versions = trees.versions(&tree, &change.files).await.unwrap();
        let round = NewRound {
            ticket_id: "KX-1".into(),
            change_id: "CR-1".into(),
            seat: "engineer-1".into(),
            base: tree.base_commit.clone(),
            oracle: Some(SoulOracle { kind: OracleKind::Test, passed: n == 1, command: Some("npm test".into()), signature: None }),
            attempt: (n == 1).then_some(2),
            at: 1_800_000_000_000 + n as i64,
        };
        assert!(rounds.save(round, &change, versions).await.is_some());
    }
    check(&trees.capture(&tree).await.unwrap(), false);
    assert_eq!(diffs(&rounds).await, recorded_diffs());
    let store = store_of(&project.root());
    journals().0.write(&store, None).unwrap();
    journals().1.write(&store, None).unwrap();
    // On Windows no manifest says that a file is executable, so its name is another one too.
    let is_same = |text: &str| cfg!(unix) || !text.contains("\"exec\"") && !text.contains("\"base\"");
    for (path, text) in RECORDED.files.iter().filter(|(_, text)| is_same(text)) {
        assert_eq!(fs::read_to_string(department.join(path)).ok().as_ref(), Some(text), "{path}");
    }
    for dir in ["lanes", "manifests"] {
        let count = |dir: &Path| fs::read_dir(dir).unwrap().count();
        assert_eq!(count(&department.join("trees").join(dir)), 1);
    }
}
