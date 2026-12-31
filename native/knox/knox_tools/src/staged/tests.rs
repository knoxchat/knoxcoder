// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use crate::call::call_builtin;
use crate::testing::{MemoryIde, TestIde, WORKSPACE, context};
use knox_types::Position;
use serde_json::json;

const A: &str = "file:///ws/a.ts";
const B: &str = "file:///ws/b.ts";
const NEW: &str = "file:///ws/new.ts";

fn dirs() -> [String; 1] {
    [WORKSPACE.into()]
}

fn setup<const N: usize>(files: [(&str, &str); N]) -> (Arc<TestIde>, Arc<StagedEdits>, Arc<dyn Ide>) {
    let disk = MemoryIde::with(files);
    let staged = Arc::new(StagedEdits::default());
    let ide = staging_ide(disk.clone(), Arc::clone(&staged));
    (disk, staged, ide)
}

fn summary(staged: &StagedEdits) -> Vec<(String, String, u32, u32)> {
    staged.list().into_iter().map(|file| (file.file_uri, file.kind, file.added, file.removed)).collect()
}

#[tokio::test]
async fn writes_stay_in_memory_and_later_reads_see_them() {
    let (disk, staged, ide) = setup([(A, "one\ntwo\n")]);
    ide.write_file(A, "one\nTWO\nthree\n").await.unwrap();
    ide.write_file(NEW, "hi\n").await.unwrap();
    assert_eq!((disk.0.log(), disk.0.text(A).as_deref()), (vec![], Some("one\ntwo\n")));
    assert_eq!(ide.read_file(A).await.unwrap(), "one\nTWO\nthree\n");
    let line = |line, character| Position { line, character };
    assert_eq!(ide.read_range_in_file(A, Range { start: line(1, 1), end: line(2, 2) }).await.unwrap(), "WO\nth");
    assert!(ide.file_exists(NEW).await.unwrap() && !disk.file_exists(NEW).await.unwrap());
    ide.open_file(NEW).await.unwrap();
    ide.save_file(NEW).await.unwrap();
    assert!(disk.0.log().is_empty(), "there is no file to open yet");

    // A second edit keeps the text of before.
    ide.write_file(A, "one\nTWO\n").await.unwrap();
    assert_eq!(summary(&staged), [(A.into(), "modify".into(), 1, 1), (NEW.into(), "create".into(), 1, 0)]);
    ide.write_file(A, "one\ntwo\n").await.unwrap();
    assert_eq!(summary(&staged), [(NEW.into(), "create".into(), 1, 0)], "the text on disk again");
}

#[tokio::test]
async fn tools_edit_a_staged_file_again() {
    let disk = MemoryIde::with([(A, "alpha\nbeta\n")]);
    let staged = Arc::new(StagedEdits::default());
    let cx = context(disk.clone()).with_staged(Arc::clone(&staged));
    for (old, new) in [("alpha", "ALPHA"), ("beta", "BETA")] {
        call_builtin("builtin_edit_file", &json!({"filepath": "a.ts", "old_string": old, "new_string": new}), &cx).await.unwrap();
    }
    assert_eq!(disk.0.text(A).as_deref(), Some("alpha\nbeta\n"));
    assert_eq!(staged.get(A).unwrap(), StagedFile { before: Some("alpha\nbeta\n".into()), after: Some("ALPHA\nBETA\n".into()) });
}

#[tokio::test]
async fn files_are_applied_together_or_one_by_one() {
    let (disk, staged, ide) = setup([(A, "a\n"), (B, "b\n")]);
    ide.remove_file(B).await.unwrap();
    ide.write_file(A, "A\n").await.unwrap();
    assert!(!ide.file_exists(B).await.unwrap());
    assert_eq!(ide.read_file(B).await.unwrap_err().to_string(), format!("File not found: {B}"));

    assert_eq!(staged.apply(&*disk, Some(&[A.into()]), &dirs()).await.applied, [A]);
    assert_eq!((disk.0.text(A).as_deref(), disk.0.text(B).as_deref(), staged.len()), (Some("A\n"), Some("b\n"), 1));
    assert_eq!(staged.apply(&*disk, None, &dirs()).await.applied, [B]);
    assert_eq!((disk.0.text(B), staged.len()), (None, 0));
}

#[tokio::test]
async fn discarded_files_leave_the_disk_alone_and_failed_ones_stay() {
    let (disk, staged, ide) = setup([(A, "a\n")]);
    ide.write_file(A, "X\n").await.unwrap();
    assert_eq!(staged.discard(Some(&[B.into()])).await, [""; 0]);
    assert_eq!(staged.discard(None).await, [A]);
    assert_eq!((disk.0.text(A).as_deref(), staged.len()), (Some("a\n"), 0));

    ide.write_file(A, "Y\n").await.unwrap();
    disk.0.fail(A, "disk full");
    let result = staged.apply(&*disk, None, &dirs()).await;
    assert_eq!((result.applied.len(), result.failed[0].file_uri.as_str(), result.failed[0].error.as_str()), (0, A, "disk full"));
    assert_eq!(staged.len(), 1);
}

#[tokio::test]
async fn a_file_that_cannot_be_read_is_not_staged() {
    // It exists as a folder, so it has no text.
    let (_, staged, ide) = setup([("file:///ws/folder/x.ts", "")]);
    let error = ide.remove_file("file:///ws/folder").await.unwrap_err();
    assert!(error.to_string().contains("Cannot stage file:///ws/folder") && staged.is_empty(), "{error}");
}

#[test]
fn a_diff_shows_the_lines_around() {
    let before = (0..10).map(|line| format!("l{line}\n")).collect::<String>();
    let diff = |before: Option<&str>, after: Option<&str>| StagedFile { before: before.map(Into::into), after: after.map(Into::into) }.diff_text();
    assert_eq!(diff(Some(&before), Some(&before.replace("l5", "L5"))), "...\n l3\n l4\n-l5\n+L5\n l6\n l7\n...");
    assert_eq!((diff(None, Some("x\n")).as_str(), diff(Some("x\n"), None).as_str()), ("+x", "-x"));
}

#[tokio::test]
async fn commands_say_that_they_do_not_see_staged_edits() {
    let (_, staged, ide) = setup([(A, "a\n")]);
    assert_eq!(staged.disk_notice("builtin_run_terminal_command"), None);
    ide.write_file(A, "b\n").await.unwrap();
    for name in ["builtin_run_terminal_command", "builtin_build", "builtin_debug", "builtin_pty_start", "builtin_pty_send", "builtin_qemu"] {
        let notice = staged.disk_notice(name).unwrap();
        assert!(notice.starts_with(&format!("Note: 1 edit(s) are staged for review and NOT on disk yet ({}).", uri::shown(A))), "{notice}");
    }
    assert_eq!(staged.disk_notice("builtin_read_file"), None);
}

/// A command may have replaced a folder with a link since the edit was staged.
#[cfg(unix)]
#[tokio::test]
async fn a_link_that_leads_out_is_not_followed() {
    use knox_util::testing::TempDir;
    use std::fs;
    use std::os::unix::fs::symlink;
    let base = TempDir::new("staged-links");
    let (ws, outside) = (base.path().join("ws"), base.path().join("outside"));
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::create_dir_all(&outside).unwrap();
    symlink(&outside, ws.join("link-out")).unwrap();
    let uri = |path: &str| format!("file://{}/{path}", ws.display());
    let (escaped, fine) = (uri("link-out/evil.txt"), uri("src/ok.ts"));
    let (disk, staged, ide) = setup([]);
    ide.write_file(&escaped, "x").await.unwrap();
    ide.write_file(&fine, "y").await.unwrap();
    let result = staged.apply(&*disk, None, &[format!("file://{}", ws.display())]).await;
    assert_eq!((result.applied, result.failed[0].file_uri.as_str()), (vec![fine.clone()], escaped.as_str()));
    assert!(result.failed[0].error.contains("outside the workspace"), "{}", result.failed[0].error);
    assert_eq!(disk.0.log(), [format!("write {fine}")]);
    assert!(staged.get(&escaped).is_some());
}
