// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! ORG-181: the lander takes a checkpoint that covers its write, and undoes only that write.

use super::*;
use crate::ports::FileContents;
use crate::testing::project::Project;
use crate::testing::strings;
use crate::types::TreeSource;
use knox_tools::testing::TestCheckpoints;
use serde_json::json;

fn file(path: &str, before: Option<&str>, after: Option<&str>) -> WrittenFile {
    let text = |text: Option<&str>| text.map(str::to_string);
    WrittenFile { path: path.into(), before: text(before), after: text(after), binary: false }
}

fn paths(files: &[WrittenFile]) -> Vec<String> {
    files.iter().map(|file| file.path.clone()).collect()
}

#[cfg(unix)]
fn token(bytes: &[u8]) -> String {
    binary_token(&crypto::sha256_hex(bytes))
}

async fn project(files: &[(&str, &str)]) -> (Project, EditorLander) {
    let project = Project::plain(files).await;
    let lander = project.lander(TreeSource::Checkpoint);
    (project, lander)
}

#[tokio::test]
async fn a_restore_undoes_what_the_write_put_there_whole_or_torn() {
    let (project, lander) = project(&[("a.txt", "a0"), ("b.txt", "b0"), ("c.txt", "c0"), ("other.txt", "o0")]).await;
    let files = [
        file("a.txt", Some("a0"), Some("a1")),
        file("b.txt", Some("b0"), Some("b1 long")),
        file("c.txt", Some("c0"), Some("c1")),
        file("dir/new.txt", None, Some("n1")),
    ];
    let checkpoint = lander.checkpoint("land", &paths(&files), &[]).await.unwrap();
    // The disk was full after half of the second file.
    for (path, text) in [("a.txt", "a1"), ("b.txt", "b1 l"), ("dir/new.txt", "n1"), ("other.txt", "user edit")] {
        project.write(path, text);
    }
    assert_eq!(lander.restore(&checkpoint, &files).await, Ok(()));
    let now = ["a.txt", "b.txt", "c.txt", "dir/new.txt", "other.txt"].map(|path| project.read(path));
    assert_eq!(now, [Some("a0"), Some("b0"), Some("c0"), None, Some("user edit")].map(|text| text.map(str::to_string)));
}

#[tokio::test]
async fn a_file_that_the_user_changed_since_stays() {
    let (project, lander) = project(&[("a.txt", "a0"), ("b.txt", "b0")]).await;
    let files = [file("a.txt", Some("a0"), Some("a1")), file("b.txt", Some("b0"), Some("b1"))];
    let checkpoint = lander.checkpoint("land", &paths(&files), &[]).await.unwrap();
    project.write("a.txt", "a1");
    project.write("b.txt", "mine");
    assert_eq!(lander.restore(&checkpoint, &files).await, Err(NotWritten("changed since and left alone: b.txt".into())));
    assert_eq!([project.read("a.txt").unwrap(), project.read("b.txt").unwrap()], ["a0", "mine"]);
    // A checkpoint that is gone undoes nothing, and says so.
    project.write("a.txt", "a1");
    let error = lander.restore("cp-none", &files).await.unwrap_err();
    assert!(error.0.starts_with("changed since and left alone: b.txt; *: cp-none"), "{error}");
}

#[tokio::test]
async fn the_reason_for_no_checkpoint_is_said() {
    let (project, lander) = project(&[("a", "")]).await;
    let asked = Arc::new(TestCheckpoints::default());
    asked.answers.lock().unwrap().extend([json!({"problem": "storage is full"}), json!({})]);
    *project.editor.0.checkpoints.lock() = Some(asked.clone());
    let take = async || lander.checkpoint("land", &strings(&["a", "a", "b"]), &strings(&["ticket:KX-1"])).await.unwrap_err().0;
    assert_eq!(take().await, "storage is full");
    assert_eq!(take().await, "could not take a workspace checkpoint");
    assert_eq!(take().await, "could not take a workspace checkpoint (not prepared)");
    let request = json!([{"root": project.root(), "description": "land", "tags": ["org", "ticket:KX-1"], "paths": ["a", "b"]}]);
    assert_eq!(asked.calls.lock().unwrap()[0], format!("create_landing {request}"));
    *project.editor.0.checkpoints.lock() = None;
    assert_eq!(take().await, "this editor cannot take landing checkpoints");
}

/// What the user has typed counts, saved or not.
#[tokio::test]
async fn the_text_of_an_open_document_is_read_written_and_restored() {
    let (project, lander) = project(&[("a.txt", "saved"), ("b.txt", "\u{feff}marked"), ("book.ipynb", "{\"cells\": []}")]).await;
    project.edit("a.txt", "typed");
    project.edit("b.txt", "marked and typed");
    project.edit("book.ipynb", "print(1)");
    project.edit("new.txt", "not on the disk");
    for (path, text) in [("a.txt", "typed"), ("b.txt", "\u{feff}marked and typed"), ("book.ipynb", "{\"cells\": []}"), ("new.txt", "not on the disk")] {
        assert_eq!(lander.read(path).await.unwrap().as_deref(), Some(text), "{path}");
    }
    assert_eq!(lander.read("none.txt").await.unwrap(), None);

    let files = [file("a.txt", Some("typed"), Some("typed\nlanded")), file("b.txt", Some("\u{feff}marked and typed"), Some("\u{feff}landed"))];
    let checkpoint = lander.checkpoint("land", &paths(&files), &[]).await.unwrap();
    let texts: FileContents = files.iter().map(|file| (file.path.clone(), file.after.clone())).collect();
    lander.write(&texts.into()).await.unwrap();
    let open = |path: &str| project.editor.0.open.lock().get(&project.root().join(path)).cloned();
    assert_eq!((project.read("a.txt").as_deref(), open("a.txt").as_deref()), (Some("typed\nlanded"), Some("typed\nlanded")));
    // The editor has the text without its mark.
    assert_eq!((open("b.txt").as_deref(), project.read("b.txt").as_deref()), (Some("landed"), Some("\u{feff}landed")));

    // The checkpoint knows only the texts on the disk.
    assert_eq!(lander.restore(&checkpoint, &files).await, Ok(()));
    assert_eq!((open("a.txt").as_deref(), open("b.txt").as_deref()), (Some("typed"), Some("marked and typed")));
    assert_eq!(lander.read("b.txt").await.unwrap().as_deref(), Some("\u{feff}marked and typed"));
}

#[cfg(unix)]
#[tokio::test]
async fn bytes_and_modes_are_exact() {
    use std::os::unix::fs::PermissionsExt;
    let (project, lander) = project(&[("tool", "old"), ("gone.txt", "g"), ("plain", "p")]).await;
    let at = |path: &str| project.root().join(path);
    let mode = |path: &str| fs::metadata(at(path)).unwrap().permissions().mode() & 0o777;
    for (path, mode) in [("tool", 0o775), ("plain", 0o666)] {
        fs::set_permissions(at(path), fs::Permissions::from_mode(mode)).unwrap();
    }
    let files = [
        WrittenFile { after: Some(token(&[0, 1])), before: Some(token(b"old")), binary: true, ..file("tool", None, None) },
        file("gone.txt", Some("g"), None),
        file("plain", Some("p"), Some("q")),
        WrittenFile { after: Some(token(b"\xff")), binary: true, ..file("deep/new.bin", None, None) },
    ];
    let checkpoint = lander.checkpoint("land", &paths(&files), &[]).await.unwrap();
    let writes = Writes {
        texts: [("gone.txt".to_string(), None), ("plain".to_string(), Some("q".to_string()))].into(),
        bytes: [("tool".to_string(), Some(vec![0, 1])), ("deep/new.bin".to_string(), Some(vec![0xff]))].into(),
        modes: [("tool".to_string(), false), ("deep/new.bin".to_string(), true)].into(),
    };
    lander.write(&writes).await.unwrap();
    assert_eq!((fs::read(at("tool")).unwrap(), mode("tool")), (vec![0, 1], 0o664));
    assert_eq!((mode("plain"), mode("deep/new.bin") & 0o111), (0o666, 0o111));
    assert_eq!(lander.read("gone.txt").await.unwrap(), None);
    assert_eq!(lander.read("tool").await.unwrap(), Some(token(&[0, 1])));

    assert_eq!(lander.restore(&checkpoint, &files).await, Ok(()));
    assert_eq!((project.read("tool").as_deref(), mode("tool")), (Some("old"), 0o775));
    assert_eq!((project.read("gone.txt").as_deref(), at("deep").exists()), (Some("g"), false));
}

/// What cannot be read is not absent: a landing would replace it.
#[cfg(unix)]
#[tokio::test]
async fn nothing_is_read_or_written_through_a_link_or_outside() {
    use std::os::unix::fs::symlink;
    let (project, lander) = project(&[("src/a.txt", "a")]).await;
    let outside = project.outside().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("x"), "x").unwrap();
    symlink(&outside, project.root().join("dir")).unwrap();
    symlink(outside.join("x"), project.root().join("file")).unwrap();
    symlink(outside.join("none"), project.root().join("dangling")).unwrap();
    for path in ["dir/x", "file", "dangling", "../outside/x", ".git/config", "src", "a\nb"] {
        assert!(lander.read(path).await.is_err(), "{path:?}");
        let texts = FileContents::from([(path.to_string(), Some("landed".to_string()))]);
        assert!(lander.write(&texts.into()).await.is_err(), "{path:?}");
        assert!(lander.checkpoint("land", &strings(&[path]), &[]).await.is_err() || path.contains(['\n', '.']), "{path:?}");
    }
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert_eq!((project.read("dir/x").as_deref(), project.read("src/a.txt").as_deref()), (Some("x"), Some("a")));
}

/// A process that died while it wrote.
#[tokio::test]
async fn cleaning_removes_only_what_a_write_left() {
    let (project, lander) = project(&[("src/a.txt", "a"), ("src/a.txt.tmp", "mine")]).await;
    project.write(&format!("src/a.txt.4711.{}.tmp", crypto::uuid()), "half");
    lander.clean(&strings(&["src/a.txt", "none/b.txt", "../x"])).await;
    let left: Vec<String> = project.files().into_iter().map(|(path, _)| path).collect();
    assert_eq!(left, ["src/a.txt", "src/a.txt.tmp"]);
}
