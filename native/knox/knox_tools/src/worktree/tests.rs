// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
#[cfg(unix)]
use crate::layer::{IdeLayer, Layered};
use crate::testing::{Workshop, git_in, run};
use crate::tools::{git as git_tools, terminal};
#[cfg(unix)]
use async_trait::async_trait;
#[cfg(unix)]
use knox_types::*;
use serde_json::json;
#[cfg(unix)]
use std::time::Duration;

fn tree(workspace: &str, path: &str) -> Worktree {
    Worktree::at(Path::new(workspace), Path::new(path), "s", "knox/agent-s")
}

/// The folder has the name that 2.x gave it, or the tree of a session would be made twice.
#[test]
fn names_of_folder_and_branch() {
    assert_eq!(default_branch("abc-def-12"), "knox/agent-abcdef12");
    assert_eq!(default_branch("--"), "knox/agent-session");
    let path = default_path(Path::new("/tmp/knox-fixture/repo"), "session-worktree-1");
    assert_eq!(path, std::env::temp_dir().join("knox-worktrees/00e4fb9251ea/26a9fe691656"));
    let path = default_path(Path::new(r"c:\Users\knox\proj"), "s1");
    assert_eq!(path, std::env::temp_dir().join("knox-worktrees/b4707b419d03/e8bc163c82ee"));
}

#[cfg(unix)]
#[test]
fn paths_of_the_workspace_are_moved() {
    let tree = tree("/repo", "/tmp/wt");
    for (given, mapped) in [
        ("file:///repo/src/a.ts", "file:///tmp/wt/src/a.ts"),
        ("file:///repo", "file:///tmp/wt"),
        ("file:///repo/%5Bid%5D/a%20b.ts", "file:///tmp/wt/%5Bid%5D/a%20b.ts"),
        ("src/a.ts", "/tmp/wt/src/a.ts"),
        ("/repo/src/a.ts", "/tmp/wt/src/a.ts"),
        ("/repo", "/tmp/wt"),
        ("file:///tmp/wt/src/a.ts", "file:///tmp/wt/src/a.ts"),
        ("/tmp/wt/src/a.ts", "/tmp/wt/src/a.ts"),
        ("file:///elsewhere/x.ts", "file:///elsewhere/x.ts"),
        ("file:///repository/x.ts", "file:///repository/x.ts"),
        ("untitled:Untitled-1", "/tmp/wt/untitled:Untitled-1"),
        ("vscode-remote://host/repo/a.ts", "vscode-remote://host/repo/a.ts"),
        ("", ""),
        // 2.x moved the first two out of the worktree.
        ("file:///repo/../x.ts", "file:///x.ts"),
        ("/repo/src/../../x.ts", "/x.ts"),
        ("../wt/a.ts", "/tmp/wt/a.ts"),
        ("../x.ts", "/tmp/x.ts"),
    ] {
        assert_eq!(tree.map(given), mapped, "{given}");
    }
}

/// The same files under the names that Windows gives them. What a tool cannot name plainly is never written.
#[cfg(windows)]
#[test]
fn paths_of_the_workspace_are_moved_on_windows() {
    let tree = tree(r"c:\repo", r"C:\Temp\wt");
    let same = |a: &str, b: &str| uri::to_path(a) == uri::to_path(b);
    for given in
        ["src/a.ts", r"src\a.ts", r"C:\repo\src\a.ts", r"C:/REPO/src/a.ts", r"\repo\src\a.ts", "file:///c%3A/repo/src/a.ts", "file:///C:/repo/src/a.ts"]
    {
        let mapped = tree.map(given);
        assert!(same(&mapped, r"C:\Temp\wt\src\a.ts"), "{given}: {mapped}");
        assert!(same(&tree.map(&mapped), &mapped) && tree.to_write(given).is_ok(), "{given}");
    }
    for given in [r"..\x.ts", r"C:\repository\x.ts", "C:x.ts", r"\\?\C:\repo\a.ts", r"C:\repo.\a.ts", r"D:\x.ts", r"\\host\share\x.ts"] {
        assert!(tree.to_write(given).is_err(), "{given}: {}", tree.map(given));
    }
}

/// A worktree in the folder of the repository is not moved into itself.
#[cfg(unix)]
#[test]
fn a_worktree_may_be_in_the_workspace() {
    let tree = tree("/repo", "/repo/.trees/kx-1");
    assert_eq!(tree.map("file:///repo/.trees/kx-1/a.ts"), "file:///repo/.trees/kx-1/a.ts");
    assert_eq!(tree.map("/repo/a.ts"), "/repo/.trees/kx-1/a.ts");
}

#[test]
fn results_of_a_build_are_not_applied() {
    for (path, is_output) in [("vmlinux", true), ("drivers/foo.ko", true), (r"drivers\foo.o", true), ("mm/filemap.c", false), ("docs/vmlinux.md", false)] {
        assert_eq!(is_build_output(path), is_output, "{path}");
    }
}

#[test]
fn only_paths_in_both_trees_are_applied() {
    let workshop = knox_util::testing::TempDir::new("safe-to-apply");
    let [workspace, tree, outside] = ["ws", "wt", "outside"].map(|name| workshop.path().join(name));
    for folder in [&workspace, &tree, &outside] {
        std::fs::create_dir(folder).unwrap();
    }
    std::fs::write(outside.join("secret"), "x").unwrap();
    std::fs::write(tree.join("ok.ts"), "x").unwrap();
    for (path, is_safe) in [
        ("ok.ts", true),
        ("new/dir/file.ts", true),
        ("a..b.ts", true),
        ("../outside/secret", false),
        ("a/../../x", false),
        (r"a\..\x", false),
        ("/etc/passwd", false),
        ("", false),
        ("a\0b", false),
    ] {
        assert_eq!(is_safe_to_apply(path, &workspace, &tree), is_safe, "{path:?}");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("secret"), tree.join("leak")).unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("outlink")).unwrap();
        assert!(!is_safe_to_apply("leak", &workspace, &tree));
        assert!(!is_safe_to_apply("outlink/file", &workspace, &tree));
    }
}

#[test]
fn the_state_of_2x_is_read() {
    let saved = json!({
        "enabled": true, "sessionId": "s", "workspaceUri": "file:///repo", "worktreePath": "/tmp/wt", "worktreeUri": "file:///tmp/wt",
        "branch": "knox/agent-s", "createdAt": 1, "sparsePaths": ["mm"],
    });
    let read: Worktree = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!(read.sparse_paths.as_deref(), Some(&["mm".to_string()][..]));
    assert_eq!(serde_json::to_value(read).unwrap(), saved);
}

/// A repository with a worktree of its own folder, so that tests at the same time do not share one.
async fn enter(workshop: &Workshop) -> Worktree {
    let options = EnterOptions { path: Some(workshop.dir().with_file_name("tree")), ..EnterOptions::default() };
    Worktree::enter(&workshop.ide(), "session-1", None, options).await.unwrap()
}

async fn repository() -> Workshop {
    let workshop = Workshop::new().await;
    workshop.write("readme.md", "hello\n");
    workshop.write("old.txt", "old\n");
    workshop.init_git();
    workshop
}

#[tokio::test]
async fn work_is_isolated_applied_and_discarded() {
    let workshop = repository().await;
    let tree = enter(&workshop).await;
    assert_eq!((tree.branch.as_str(), tree.warning.as_deref()), ("knox/agent-session1", None));
    let at = |path: &str| tree.path().join(path);
    assert_eq!(std::fs::read_to_string(at("readme.md")).unwrap(), "hello\n");

    // The tools name files of the workspace.
    let ide = tree.ide(Arc::new(workshop.ide()));
    assert_eq!(ide.workspace_dirs().await.unwrap(), [tree.worktree_uri.clone()]);
    ide.write_file(&uri::from_path(&workshop.dir().join("readme.md")), "isolated\n").await.unwrap();
    ide.write_file("lib/deep/new.txt", "new\n").await.unwrap();
    ide.remove_file("old.txt").await.unwrap();
    std::fs::write(at("image.png"), b"\x89PNG\xff\xfe").unwrap();
    std::fs::write(at("driver.o"), "object").unwrap();
    assert_eq!((workshop.read("readme.md").unwrap().as_str(), workshop.read("old.txt").is_some()), ("hello\n", true));
    assert_eq!(std::fs::read_to_string(at("readme.md")).unwrap(), "isolated\n");
    // What the agent commits is a change too: 2.x lost it.
    git_in(tree.path(), &["add", "readme.md"]);
    git_in(tree.path(), &["commit", "-q", "-m", "by the agent"]);

    let mut changed = tree.changed_files().await;
    changed.sort();
    assert_eq!(changed, ["driver.o", "image.png", "lib/deep/new.txt", "old.txt", "readme.md"]);
    let answer = status(Some(&tree)).await.state.unwrap();
    assert_eq!((answer.enabled, answer.files.len(), answer.path), (true, 5, Some(tree.worktree_path.clone())));
    assert_eq!(status(None).await.state, Some(WorktreeState::default()));

    let mut applied = tree.apply(&workshop.ide()).await.unwrap();
    applied.sort();
    assert_eq!(applied, ["image.png", "lib/deep/new.txt", "old.txt", "readme.md"]);
    assert_eq!(workshop.read("readme.md").unwrap(), "isolated\n");
    assert_eq!(workshop.read("lib/deep/new.txt").unwrap(), "new\n");
    assert_eq!(std::fs::read(workshop.dir().join("image.png")).unwrap(), b"\x89PNG\xff\xfe");
    assert!(workshop.read("old.txt").is_none() && !workshop.dir().join("driver.o").exists());

    tree.discard().await.unwrap();
    assert!(!tree.path().exists());
    assert_eq!(workshop.git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(workshop.git(&["branch", "--list", "knox/*"]), "");
}

#[cfg(unix)]
#[tokio::test]
async fn links_and_programs() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let workshop = repository().await;
    let tree = enter(&workshop).await;
    let outside = workshop.dir().with_file_name("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret"), "secret").unwrap();
    symlink(outside.join("secret"), tree.path().join("leak")).unwrap();
    symlink(&outside, tree.path().join("out")).unwrap();
    std::fs::write(tree.path().join("run.sh"), "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(tree.path().join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let ide = tree.ide(Arc::new(workshop.ide()));
    let other = uri::from_path(&outside.join("x"));
    for path in [&*other, "out/x", "../outside/x", "/etc/knox-test"] {
        let error = ide.write_file(path, "x").await.unwrap_err().to_string();
        assert!(error.starts_with("Refusing to write") && error.ends_with("outside the worktree of this agent."), "{path}: {error}");
        assert!(ide.remove_file(path).await.is_err() && ide.save_file(path).await.is_err(), "{path}");
    }
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 1);

    assert_eq!(tree.apply(&workshop.ide()).await.unwrap(), ["run.sh"]);
    assert_eq!(std::fs::metadata(workshop.dir().join("run.sh")).unwrap().permissions().mode() & 0o111, 0o111);
    assert!(workshop.read("leak").is_none());
    tree.discard().await.unwrap();
    assert!(outside.join("secret").exists());
}

/// Git would delete what is behind it.
#[cfg(windows)]
#[tokio::test]
async fn the_folder_behind_a_junction_stays() {
    let workshop = repository().await;
    let tree = enter(&workshop).await;
    let outside = workshop.dir().with_file_name("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("index.js"), "x").unwrap();
    knox_util::testing::junction(&outside, &tree.path().join("linked"));
    tree.discard().await.unwrap();
    assert!(!tree.path().exists() && outside.join("index.js").exists());
    assert_eq!(workshop.git(&["worktree", "list"]).lines().count(), 1);
}

#[tokio::test]
async fn an_open_worktree_is_kept() {
    let workshop = repository().await;
    let first = enter(&workshop).await;
    let second = Worktree::enter(&workshop.ide(), "other", Some(first.clone()), EnterOptions::default()).await.unwrap();
    assert_eq!(second, first);
}

/// A window that was killed leaves its folder, and maybe not even that.
#[tokio::test]
async fn leftovers_make_room() {
    let workshop = repository().await;
    let first = enter(&workshop).await;
    std::fs::write(first.path().join("left.txt"), "x").unwrap();
    let second = enter(&workshop).await;
    assert!(!second.path().join("left.txt").exists());
    std::fs::remove_dir_all(second.path()).unwrap();
    let third = enter(&workshop).await;
    assert!(third.path().join("readme.md").exists());
    assert_eq!(workshop.git(&["worktree", "list"]).lines().count(), 2);
}

#[tokio::test]
async fn only_some_folders_are_checked_out() {
    let workshop = repository().await;
    workshop.write("mm/file.c", "mm\n");
    workshop.write("fs/file.c", "fs\n");
    workshop.commit("more");
    let path = Some(workshop.dir().with_file_name("tree"));
    let options = EnterOptions { sparse_paths: vec![" mm ".into(), String::new()], path: path.clone(), ..EnterOptions::default() };
    let tree = Worktree::enter(&workshop.ide(), "sparse", None, options).await.unwrap();
    assert_eq!(tree.sparse_paths.as_deref(), Some(&["mm".to_string()][..]));
    assert_eq!(std::fs::read_to_string(tree.path().join("mm/file.c")).unwrap(), "mm\n");
    assert!(!tree.path().join("fs").exists());
    assert_eq!(tree.changed_files().await, [""; 0]);
    tree.discard().await.unwrap();

    let options = EnterOptions { sparse_paths: vec!["--stdin".into()], path, ..EnterOptions::default() };
    assert!(Worktree::enter(&workshop.ide(), "sparse", None, options).await.unwrap_err().to_string().contains("starts with a dash"));
}

#[cfg(unix)]
async fn until(what: &str, is_done: impl Fn() -> bool) {
    for _ in 0..200 {
        if is_done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("not in time: {what}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_session_that_ends_early_leaves_nothing() {
    let workshop = repository().await;
    // Git runs it when the files are checked out.
    workshop.write(".git/hooks/post-checkout", "#!/bin/sh\ntouch \"$PWD/../started\"\nsleep 30\n");
    let (path, started) = (workshop.dir().with_file_name("tree"), workshop.dir().with_file_name("started"));
    let ide = workshop.ide();
    let options = EnterOptions { path: Some(path.clone()), ..EnterOptions::default() };
    tokio::select! {
        _ = Worktree::enter(&ide, "early", None, options) => panic!("the hook takes longer"),
        () = until("the checkout", || started.exists()) => {}
    }
    until("the folder is removed", || !path.exists()).await;
    until("the branch is removed", || workshop.git(&["branch", "--list", "knox/*"]).is_empty()).await;
    assert_eq!(workshop.git(&["worktree", "list"]).lines().count(), 1);
}

#[tokio::test]
async fn errors_of_git_are_told() {
    let workshop = Workshop::new().await;
    let options = || EnterOptions { path: Some(workshop.dir().with_file_name("tree")), ..EnterOptions::default() };
    let error = Worktree::enter(&workshop.ide(), "s", None, options()).await.unwrap_err();
    assert!(error.to_string().contains("not a git repository"), "{error}");
    // The state comes from a file, and removing this folder would remove the workspace.
    let wrong = Worktree::at(&workshop.dir(), workshop.dir().parent().unwrap(), "s", "main");
    assert!(wrong.discard().await.unwrap_err().to_string().contains("the workspace is in it"));
    assert!(workshop.dir().exists());
}

/// The programs of the tools run in the worktree, and git tells its state.
#[tokio::test]
async fn tools_run_in_the_worktree() {
    let workshop = repository().await;
    let tree = enter(&workshop).await;
    let cx = tree.context(&workshop.context());
    let command = if cfg!(windows) { "cd & echo x>> readme.md" } else { "pwd; echo x >> readme.md" };
    let output = run(&terminal::RunTerminalCommand, json!({ "command": command }), &cx).await.unwrap();
    assert!(output[0].content.contains(&tree.worktree_path), "{}", output[0].content);
    assert_eq!(workshop.read("readme.md").unwrap(), "hello\n");
    let status = run(&git_tools::GitStatus, json!({}), &cx).await.unwrap();
    assert!(status[0].content.ends_with("## knox/agent-session1\n M readme.md"), "{}", status[0].content);
    let diff = run(&git_tools::GitDiff, json!({"path": "readme.md"}), &cx).await.unwrap();
    assert!(diff[0].content.contains("+x"), "{}", diff[0].content);
    assert_eq!(cx.ide.branch(&uri::from_path(&workshop.dir())).await.unwrap(), "knox/agent-session1");
    assert_eq!(cx.ide.git_changed_files().await.unwrap().len(), 1);
    assert_eq!(cx.ide.diff(true).await.unwrap().len(), 1);
}

/// An editor whose language server and open files are those of the workspace.
#[cfg(unix)]
struct UsersEditor(Arc<dyn Ide>, Mutex<Vec<String>>);

#[cfg(unix)]
#[async_trait]
impl IdeLayer for UsersEditor {
    fn inner(&self) -> &Arc<dyn Ide> {
        &self.0
    }
    async fn current_file(&self) -> Result<Option<CurrentFile>> {
        Ok(Some(CurrentFile { is_untitled: false, path: "file:///repo/a.rs".into(), contents: "of the user".into(), cursor_line: Some(3) }))
    }
    async fn open_files(&self) -> Result<Vec<String>> {
        Ok(vec!["file:///repo/a.rs".into(), "file:///elsewhere/b.rs".into()])
    }
    async fn goto_definition(&self, location: Location) -> Result<Vec<RangeInFile>> {
        self.1.lock().await.push(location.filepath);
        Ok(["file:///repo/b.rs", "file:///cargo/lib.rs"].map(|filepath| RangeInFile { filepath: filepath.into(), range: Range::default() }).into())
    }
    async fn document_symbols(&self, filepath: &str) -> Result<Vec<LspSymbol>> {
        self.1.lock().await.push(filepath.into());
        let symbol = |filepath: &str, children| LspSymbol { filepath: Some(filepath.into()), children, ..LspSymbol::default() };
        Ok(vec![symbol("file:///repo/a.rs", Some(vec![symbol("file:///repo/a.rs", None)]))])
    }
    async fn problems(&self, uri: Option<&str>) -> Result<Vec<Problem>> {
        self.1.lock().await.push(uri.unwrap_or("all").into());
        let problem = |filepath: &str| Problem { filepath: filepath.into(), range: Range::default(), message: String::new(), severity: None };
        Ok(vec![problem("file:///repo/a.rs"), problem("file:///wt/a.rs")])
    }
    async fn debug_control(&self, request: DebugControlRequest) -> Result<DebugControlResult> {
        let DebugControlRequest { program, cwd, .. } = request;
        Ok(DebugControlResult { ok: true, content: format!("{program:?} in {cwd:?}"), ..DebugControlResult::default() })
    }
}

#[cfg(unix)]
#[tokio::test]
async fn answers_of_the_editor_are_about_the_worktree() {
    let disk: Arc<dyn Ide> = Arc::new(knox_util::fs_ide::FileSystemIde::new("file:///repo"));
    let users = Arc::new(Layered(UsersEditor(disk, Mutex::default())));
    let ide = tree("/repo", "/wt").ide(users.clone());
    let at = |filepath: &str| Location { filepath: filepath.into(), position: Position::default() };
    let found = ide.goto_definition(at("file:///repo/a.rs")).await.unwrap();
    assert_eq!(found.iter().map(|found| &*found.filepath).collect::<Vec<_>>(), ["file:///wt/b.rs", "file:///cargo/lib.rs"]);
    let symbols = ide.document_symbols("a.rs").await.unwrap();
    assert_eq!(symbols[0].children.as_ref().unwrap()[0].filepath.as_deref(), Some("file:///wt/a.rs"));
    assert_eq!(ide.problems(None).await.unwrap().len(), 1);
    assert_eq!(ide.open_files().await.unwrap(), ["file:///wt/a.rs", "file:///elsewhere/b.rs"]);
    // There is no such file in the worktree, so it is the one of the user.
    assert_eq!(ide.current_file().await.unwrap().unwrap().path, "file:///repo/a.rs");
    assert_eq!(*users.0.1.lock().await, ["file:///wt/a.rs", "/wt/a.rs", "all"]);

    let folder = knox_util::testing::TempDir::new("debugged");
    std::fs::write(folder.path().join("app"), "").unwrap();
    let place = folder.path().to_str().unwrap();
    let ide = tree("/repo", place).ide(users);
    for (program, started) in [("/repo/target/app", format!("{place}/target/app")), ("app", format!("{place}/app")), ("python3", "python3".into())] {
        let launch = DebugControlRequest { op: "launch".into(), program: Some(program.into()), ..DebugControlRequest::default() };
        assert_eq!(ide.debug_control(launch).await.unwrap().content, format!("{:?} in {:?}", Some(started), Some(place)));
    }
    assert!(ide.checkpoints().is_none());
}
