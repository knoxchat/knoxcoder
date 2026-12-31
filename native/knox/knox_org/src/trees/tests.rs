// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::ports::{CommandRun, FileContents, OrgLander};
#[cfg(unix)]
use crate::ports::{CommandVerifier, OrgVerifier, VerifyPurpose, VerifyTarget, binary_token};
use crate::runner::ShellRunner;
use crate::store::By;
use crate::testing::project::Project;
use crate::testing::{self, store_of, strings};
use knox_tools::testing::{MemoryIde, git_in};
#[cfg(unix)]
use knox_util::crypto;
use std::time::Duration;

const BOTH: [TreeSource; 2] = [TreeSource::Git, TreeSource::Checkpoint];

fn ticket(n: i64) -> Ticket {
    Ticket { title: "Add --verbose flag!".into(), state: TicketState::InProgress, ..testing::ticket(n) }
}

fn texts(files: &[(&str, Option<&str>)]) -> Writes {
    Writes::from(files.iter().map(|(path, text)| (path.to_string(), text.map(str::to_string))).collect::<FileContents>())
}

/// A project with one commit, an edit on top of it, and an installed package.
async fn project() -> Project {
    let project = Project::repo(&[("src/a.ts", "export const a = 1;\n"), (".gitignore", "node_modules/\n"), ("package.json", "{}\n")]).await;
    project.write("src/a.ts", "export const a = 2;\n");
    project.write("node_modules/dep/index.js", "exports.hello = 'hi';\n");
    project
}

fn read(tree: &TicketTree, path: &str) -> Option<String> {
    fs::read_to_string(tree.path.join(path)).ok()
}

fn write(tree: &TicketTree, path: &str, text: impl AsRef<[u8]>) {
    let at = tree.path.join(path);
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    fs::write(at, text).unwrap();
}

fn left_in(trees: &Trees) -> Vec<String> {
    trees.checkouts.names().unwrap()
}

async fn sh(command: &str, tree: &Path) -> String {
    ShellRunner::default().run(command, tree, Duration::from_secs(20)).await.output
}

#[test]
fn names_of_branches() {
    for (title, expected) in [
        ("Add --verbose flag!", "add-verbose-flag"),
        ("日本語", "ticket"),
        ("Crème brûlée", "cre-me-bru-le-e"),
        ("--exec=rm", "exec-rm"),
        ("a very long title that goes on and on and on", "a-very-long-title-that-goes-on-a"),
        ("a very long title that goes on, - and on", "a-very-long-title-that-goes-on-a"),
    ] {
        assert_eq!(slug(title), expected, "{title}");
    }
    assert_eq!(branch_name("KX-12", "Fix: crash on empty input").unwrap(), "knox/kx-12-fix-crash-on-empty-input");
    for id in ["CR-1", "KX-0", "KX-1/../..", "KX-1\n", ""] {
        assert!(branch_name(id, "x").is_err(), "{id}");
    }
}

#[test]
fn a_sparse_checkout_has_the_literal_folders_of_the_scope() {
    for (scope, expected) in [
        (&["src/cli/**", "src/cli/a.ts", "test/cli/*.test.ts"][..], Some(&["src/cli", "test/cli"][..])),
        (&["src/**", "src/cli/**"], Some(&["src"])),
        (&["src/**", "src-gen/**"], Some(&["src", "src-gen"])),
        (&["**/*.ts"], None),
        (&["README.md"], None),
        (&["--stdin/a.ts"], None),
        (&[], None),
    ] {
        assert_eq!(cone_of(&strings(scope)), expected.map(strings), "{scope:?}");
    }
}

#[tokio::test]
async fn the_user_does_not_see_the_files_of_a_checkout() {
    let ide = MemoryIde::with([("file:///trees/kx-1/a.rs", "a\n")]);
    let tree = TicketTree { path: "/trees/kx-1".into(), ..TicketTree::default() };
    let editor = tree.editor(Path::new("/repo"), ide.clone());
    editor.open_file("file:///repo/a.rs").await.unwrap();
    assert_eq!((ide.0.log(), editor.read_file("file:///repo/a.rs").await.unwrap()), (Vec::new(), "a\n".to_string()));
}

#[test]
fn a_path_stays_below_its_tree() {
    for (path, everywhere, on_windows) in [
        ("src/a.ts", true, true),
        (".gitignore", true, true),
        ("-rf", true, true),
        ("a b/ü.ts", true, true),
        ("..a/b", true, true),
        ("", false, false),
        ("/root/x", false, false),
        ("../a", false, false),
        ("a/../../b", false, false),
        ("a//b", false, false),
        ("./a", false, false),
        ("a/", false, false),
        ("C:/a", false, false),
        ("a\\b", false, false),
        ("a\nb", false, false),
        (".git/config", false, false),
        ("sub/.GIT/hooks/x", false, false),
        (".git./config", true, false),
        ("GIT~1/config", true, false),
        ("a.ts:stream", true, false),
    ] {
        assert_eq!([is_tree_path_on(path, false), is_tree_path_on(path, true)], [everywhere, on_windows], "{path:?}");
    }
    assert!(!is_tree_path(&"a".repeat(4_097)));
}

#[tokio::test]
async fn a_checkout_starts_with_the_edits_of_the_user_and_captures_only_the_change() {
    for source in BOTH {
        let project = project().await;
        let trees = project.trees(source);
        let tree = trees.open(&ticket(1)).await.unwrap();
        assert!(!tree.reused);
        assert_eq!((tree.branch.as_str(), tree.path.ends_with("worktrees/kx-1")), ("knox/kx-1-add-verbose-flag", true));
        assert!(tree.path.starts_with(project.global.path()));
        assert_eq!(read(&tree, "src/a.ts").unwrap(), "export const a = 2;\n");
        assert_eq!(trees.capture(&tree).await.unwrap().files, [""; 0]);

        write(&tree, "src/b.ts", "export const b = 1;\n");
        let change = trees.capture(&tree).await.unwrap();
        assert_eq!(change.files, ["src/b.ts"]);
        assert_eq!(serde_json::to_string(&change.diffstat).unwrap(), r#"{"src/b.ts":{"added":1,"removed":0}}"#);
        assert_eq!(change.diff_hash.len(), 64);
        assert_eq!(project.read("src/b.ts"), None);

        // A new process goes on with it.
        let again = project.trees(source).open(&Ticket { title: "Renamed".into(), ..ticket(1) }).await.unwrap();
        assert!(again.reused);
        assert_eq!((&again.base_commit, &again.branch), (&tree.base_commit, &tree.branch));
        assert_eq!(project.trees(source).capture(&again).await.unwrap(), change);

        let store = store_of(&project.root());
        store.put(&Ticket { state: TicketState::Done, ..ticket(1) }, By::new("release")).unwrap();
        store.put(&ticket(2), By::new("release")).unwrap();
        assert_eq!(trees.collect(&store).await.unwrap(), ["KX-1"]);
        assert!(!tree.path.exists() && left_in(&trees).is_empty());
        assert_eq!(project.git(&["branch", "--list", "knox/*"]), "");
        assert_eq!(project.git(&["status", "--porcelain"]), "M src/a.ts");
        assert_eq!(project.git(&["stash", "list"]), "");
    }
}

#[tokio::test]
async fn versions_and_a_rebase_on_a_tree_that_moved() {
    for source in BOTH {
        let project = project().await;
        let trees = project.trees(source);
        let tree = trees.open(&ticket(1)).await.unwrap();
        write(&tree, "src/a.ts", "export const a = 3;\n");
        write(&tree, "src/n.ts", "new\n");
        let versions = trees.versions(&tree, &strings(&["src/a.ts", "src/n.ts", "src/missing.ts"])).await.unwrap();
        let text = |text: &str| Some(text.to_string());
        assert_eq!(versions["src/a.ts"], FileVersion { base: text("export const a = 2;\n"), result: text("export const a = 3;\n"), ..FileVersion::default() });
        assert_eq!(versions["src/n.ts"], FileVersion { result: text("new\n"), ..FileVersion::default() });
        assert_eq!(versions["src/missing.ts"], FileVersion::default());

        project.write("src/other.ts", "landed\n");
        let moved = trees.rebase(&tree, &texts(&[("src/a.ts", Some("export const a = 4;\n"))])).await.unwrap();
        assert_ne!(moved.base_commit, tree.base_commit);
        assert_eq!((read(&moved, "src/other.ts").as_deref(), read(&moved, "src/n.ts")), (Some("landed\n"), None));
        let change = trees.capture(&moved).await.unwrap();
        assert_eq!(change.files, ["src/a.ts"]);
        assert!(change.patch.contains("+export const a = 4;") && change.patch.contains("-export const a = 2;"));
        // The packages of the user are linked again.
        assert_eq!(read(&moved, "node_modules/dep/index.js").as_deref(), Some("exports.hello = 'hi';\n"));
        trees.release("KX-1").await.unwrap();
        trees.release("KX-1").await.unwrap();
        assert_eq!(left_in(&trees), [""; 0]);
        assert_eq!(project.read("node_modules/dep/index.js").as_deref(), Some("exports.hello = 'hi';\n"));
    }
}

#[tokio::test]
async fn a_queue_tree_never_touches_the_files_of_the_user() {
    for source in BOTH {
        let project = project().await;
        let lander = project.lander(source);
        let tree = lander.queue_tree("CR-1/../x").await.unwrap();
        let root = tree.target().root;
        assert_eq!(fs::read_to_string(root.join("src/a.ts")).unwrap(), "export const a = 2;\n");
        tree.write(&texts(&[("src/a.ts", Some("export const a = 9;\n")), ("src/q.ts", Some("q\n"))])).await.unwrap();
        assert_eq!(fs::read_to_string(root.join("src/q.ts")).unwrap(), "q\n");
        assert_eq!(project.read("src/a.ts").unwrap(), "export const a = 2;\n");
        for (path, why) in [("../out.txt", "not a path"), (".git/config", "not a path"), ("node_modules/dep/index.js", "symlink")] {
            let error = tree.write(&texts(&[(path, Some("x"))])).await.unwrap_err();
            assert!(format!("{error:#}").contains(why), "{path}: {error:#}");
        }
        assert_eq!(project.read("node_modules/dep/index.js").as_deref(), Some("exports.hello = 'hi';\n"));
        assert_eq!(tree.target().note, None);
        tree.write(&texts(&[("package.json", Some("{ }\n"))])).await.unwrap();
        assert_eq!(tree.target().note.as_deref(), Some(setup::NO_SETUP));
        tree.dispose().await;
        assert!(!root.exists());

        // One that is dropped goes, too.
        drop(lander.queue_tree("CR-2").await.unwrap());
        let is_gone = async {
            while !left_in(&lander.trees).is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), is_gone).await.unwrap();
    }
}

#[tokio::test]
async fn a_ticket_keeps_the_kind_that_it_began_with() {
    let project = project().await;
    let source = async |source, n| project.trees(source).open(&ticket(n)).await.unwrap().source;
    assert_eq!(source(TreeSource::Git, 1).await, None);
    assert_eq!(source(TreeSource::Checkpoint, 1).await, None);
    assert_eq!(source(TreeSource::Checkpoint, 2).await, Some(TreeSource::Checkpoint));
    assert_eq!(source(TreeSource::Git, 2).await, Some(TreeSource::Checkpoint));
    let trees = project.trees(TreeSource::Git);
    trees.release("KX-1").await.unwrap();
    trees.release("KX-2").await.unwrap();
    assert_eq!(left_in(&trees), [""; 0]);
    assert_eq!(project.git(&["branch", "--list", "knox/*"]), "");
}

/// A crash between the checkout and its sidecar, or a sidecar that somebody has broken.
#[tokio::test]
async fn an_unfinished_checkout_is_made_again() {
    for source in BOTH {
        let project = project().await;
        for sidecar in [None, Some("{"), Some(r#"{"base":"--all"}"#), Some(r#"{"base":"0123456789012345678901234567890123456789"}"#)] {
            let tree = project.trees(source).open(&ticket(1)).await.unwrap();
            write(&tree, "half.txt", "crash");
            let file = Sidecar::file(&tree.path);
            match sidecar {
                None => fs::remove_file(file).unwrap(),
                Some(text) => fs::write(file, text).unwrap(),
            }
            let again = project.trees(source).open(&ticket(1)).await.unwrap();
            assert!(!again.reused && read(&again, "half.txt").is_none(), "{sidecar:?}");
            assert_eq!(read(&again, "src/a.ts").unwrap(), "export const a = 2;\n");
        }
    }
}

#[tokio::test]
async fn the_cleaning_keeps_what_is_used() {
    for (source, dead) in [(TreeSource::Git, "queue-dead-1"), (TreeSource::Checkpoint, "ckqueue-dead-1")] {
        let project = project().await;
        let store = store_of(&project.root());
        store.put(&ticket(1), By::new("product-manager")).unwrap();
        let (trees, lander) = (project.trees(source), project.lander(source));
        let tree = trees.open(&ticket(1)).await.unwrap();
        project.write("later.txt", "x");
        let live = lander.queue_tree("live").await.unwrap();
        let left = trees.checkouts.dir.join(dead);
        if source == TreeSource::Git {
            project.git(&["worktree", "add", "-q", "-b", "knox/queue-dead-1", &left.to_string_lossy(), "HEAD"]);
        } else {
            fs::create_dir(&left).unwrap();
        }
        assert_eq!(trees.collect(&store).await.unwrap(), [""; 0]);
        assert!(!left.exists() && live.target().root.exists());
        assert_eq!(project.git(&["branch", "--list", "knox/queue-dead-*"]), "");
        write(&tree, "n.txt", "n");
        assert_eq!(project.trees(source).capture(&tree).await.unwrap().files, ["n.txt"]);
        live.dispose().await;
    }
}

/// The org folder may be inside a repository, such as one of the home folder.
#[tokio::test]
async fn git_in_a_copy_finds_no_repository_around_it() {
    let project = Project::plain(&[("a.txt", "a\n")]).await;
    git_in(project.global.path(), &["init", "-q"]);
    let tree = project.trees(TreeSource::Checkpoint).open(&ticket(1)).await.unwrap();
    assert!(sh("git rev-parse --show-toplevel", &tree.path).await.contains("not a git repository"));
    let found = knox_tools::worktree::git(&tree.path, &["rev-parse", "--show-toplevel"]).await;
    assert!(!found.ok, "{}", found.stdout);
}

/// No repository, or one without a commit: a copy needs neither.
#[tokio::test]
async fn a_copy_needs_no_repository() {
    let project = Project::plain(&[("a.txt", "a\n")]).await;
    let error = project.trees(TreeSource::Git).open(&ticket(1)).await.unwrap_err();
    assert!(format!("{error:#}").starts_with("ticket KX-1: "));
    for n in 1..=2 {
        let trees = project.trees(TreeSource::Checkpoint);
        let tree = trees.open(&ticket(n)).await.unwrap();
        write(&tree, "b.txt", "b\n");
        assert_eq!(trees.capture(&tree).await.unwrap().files, ["b.txt"]);
        assert_eq!((project.root().join(".git").exists(), read(&tree, "a.txt").as_deref()), (n == 2, Some("a\n")));
        git_in(&project.root(), &["init", "-q"]);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn bytes_modes_and_deletions_are_exact() {
    use std::os::unix::fs::PermissionsExt;
    let (image, next, latin) = (&b"\x89P\0\x01\xff\xfe"[..], &b"\x89P\0\x02\xff\xfd"[..], &b"caf\xe9\n"[..]);
    for source in BOTH {
        let project = Project::repo(&[("run.sh", "#!/bin/sh\n"), ("gone.txt", "g\n"), ("tool", "t\n")]).await;
        project.write("i.png", image);
        project.write("latin.txt", latin);
        set_executable(&project.root().join("tool"), true).unwrap();
        let trees = project.trees(source);
        let tree = trees.open(&ticket(1)).await.unwrap();
        write(&tree, "i.png", next);
        write(&tree, "latin.txt", "café\n");
        fs::remove_file(tree.path.join("gone.txt")).unwrap();
        set_executable(&tree.path.join("run.sh"), true).unwrap();
        set_executable(&tree.path.join("tool"), false).unwrap();
        let change = trees.capture(&tree).await.unwrap();
        assert_eq!(change.files, ["gone.txt", "i.png", "latin.txt", "run.sh", "tool"], "{source:?}");

        let token = |bytes: &[u8]| Some(binary_token(&crypto::sha256_hex(bytes)));
        let versions = trees.versions(&tree, &change.files).await.unwrap();
        let expected = FileVersion {
            base: token(image),
            result: token(next),
            is_binary: true,
            base_bytes: Some(image.into()),
            bytes: Some(next.into()),
            ..FileVersion::default()
        };
        assert_eq!(versions["i.png"], expected);
        assert_eq!(versions["latin.txt"].base, token(latin));
        assert_eq!(versions["latin.txt"].bytes.as_deref(), Some("café\n".as_bytes()));
        assert_eq!(
            [&versions["run.sh"], &versions["tool"], &versions["i.png"], &versions["gone.txt"]].map(FileVersion::new_mode),
            [Some(true), Some(false), None, None]
        );
        assert_eq!(versions["gone.txt"], FileVersion { base: Some("g\n".into()), ..FileVersion::default() });

        // The same change again on a new start.
        let moved = trees.rebase(&tree, &Writes::from(&versions)).await.unwrap();
        assert_eq!(trees.capture(&moved).await.unwrap().diff_hash, change.diff_hash);
        assert_eq!(fs::metadata(moved.path.join("run.sh")).unwrap().permissions().mode() & 0o111, 0o111);
        // A hash is no content: the rebase fails, and the next start has the tree of the user.
        assert!(trees.rebase(&moved, &texts(&[("i.png", token(next).as_deref())])).await.is_err());
        let again = trees.open(&ticket(1)).await.unwrap();
        assert_eq!(fs::read(again.path.join("latin.txt")).unwrap(), latin);
    }
}

/// What the pipeline would follow or lose is an error, and not a change without it.
#[cfg(unix)]
#[tokio::test]
async fn links_and_odd_names_are_no_change() {
    use std::os::unix::fs::symlink;
    for source in BOTH {
        let project = project().await;
        fs::write(project.outside().join("secret"), "s").unwrap();
        let trees = project.trees(source);
        let tree = trees.open(&ticket(1)).await.unwrap();
        symlink(project.outside().join("secret"), tree.path.join("link")).unwrap();
        assert!(format!("{:#}", trees.capture(&tree).await.unwrap_err()).contains("link"), "{source:?}");
        assert!(trees.versions(&tree, &strings(&["link"])).await.is_err());
        fs::remove_file(tree.path.join("link")).unwrap();
        // A folder that is a link now leads the rest of the path somewhere else.
        fs::rename(tree.path.join("src"), tree.path.join("moved")).unwrap();
        symlink(project.root().join("src"), tree.path.join("src")).unwrap();
        assert!(trees.versions(&tree, &strings(&["src/a.ts"])).await.is_err());
        fs::remove_file(tree.path.join("src")).unwrap();
        fs::rename(tree.path.join("moved"), tree.path.join("src")).unwrap();
        assert_eq!(trees.capture(&tree).await.unwrap().files, [""; 0]);
        write(&tree, "bad\nname", "x");
        assert!(trees.capture(&tree).await.is_err(), "{source:?}");
    }
}

fn empty_repository(at: &Path) {
    fs::create_dir_all(at).unwrap();
    git_in(at, &["init", "-q"]);
    git_in(at, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "x"]);
}

#[tokio::test]
async fn a_repository_in_a_worktree_is_no_change() {
    let project = project().await;
    let trees = project.trees(TreeSource::Git);
    let tree = trees.open(&ticket(1)).await.unwrap();
    let inner = tree.path.join("vendor");
    empty_repository(&inner);
    let error = trees.capture(&tree).await.unwrap_err();
    assert!(format!("{error:#}").contains("vendor is a repository of its own"), "{error:#}");
    let moved = trees.rebase(&tree, &Writes::default()).await.unwrap();
    assert!(!inner.exists());
    assert_eq!(trees.capture(&moved).await.unwrap().files, [""; 0]);
}

/// A submodule of the user with work in it does not stop the Department.
#[tokio::test]
async fn a_changed_submodule_of_the_user_is_left_alone() {
    let project = project().await;
    let origin = project.outside().join("origin");
    empty_repository(&origin);
    project.git(&["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", &origin.to_string_lossy(), "sub"]);
    project.git(&["commit", "-qm", "sub"]);
    project.write("sub/mine.txt", "mine");
    for (n, source) in [(1, TreeSource::Git), (2, TreeSource::Checkpoint)] {
        let trees = project.trees(source);
        let tree = trees.open(&ticket(n)).await.unwrap();
        write(&tree, "src/b.ts", "b\n");
        assert_eq!(trees.capture(&tree).await.unwrap().files, ["src/b.ts"], "{source:?}");
    }
    assert_eq!(project.read("sub/mine.txt").as_deref(), Some("mine"));
}

/// The settings and hooks of the user are for the work of the user.
#[cfg(unix)]
#[tokio::test]
async fn the_settings_and_hooks_of_the_user_change_nothing() {
    let project = project().await;
    let ran = project.outside().join("ran");
    for name in ["post-checkout", "pre-commit", "post-commit", "reference-transaction"] {
        project.write(&format!(".git/hooks/{name}"), format!("#!/bin/sh\necho {name} >> '{}'\n", ran.display()));
        set_executable(&project.root().join(".git/hooks").join(name), true).unwrap();
    }
    for (key, value) in [("diff.noprefix", "true"), ("color.ui", "always"), ("diff.external", "false"), ("commit.gpgsign", "true"), ("core.autocrlf", "true")] {
        project.git(&["config", key, value]);
    }
    let config = project.read(".git/config");
    let _ = fs::remove_file(&ran);
    let trees = project.trees(TreeSource::Git);
    let tree = trees.open(&ticket(1)).await.unwrap();
    write(&tree, "src/a.ts", "export const a = 3;\n");
    let change = trees.capture(&tree).await.unwrap();
    assert_eq!(serde_json::to_string(&change.diffstat).unwrap(), r#"{"src/a.ts":{"added":1,"removed":1}}"#);
    let moved = trees.rebase(&tree, &texts(&[("src/b.ts", Some("b\n"))])).await.unwrap();
    assert_eq!(trees.capture(&moved).await.unwrap().files, ["src/b.ts"]);
    trees.release("KX-1").await.unwrap();
    assert_eq!(fs::read_to_string(&ran).ok(), None);
    assert_eq!(project.read(".git/config"), config);
    assert_eq!(project.git(&["rev-list", "--count", "HEAD"]), "1");
}

#[tokio::test]
async fn a_large_change_and_other_names_are_captured() {
    let project = project().await;
    let large = format!("{}\n", "x".repeat(80)).repeat(16_000);
    project.write("test.js", &large);
    let trees = project.trees(TreeSource::Git);
    let tree = trees.open(&ticket(1)).await.unwrap();
    assert_eq!(read(&tree, "test.js").unwrap(), large);
    write(&tree, "src/big.js", &large);
    write(&tree, "src/naïve.js", "1\n");
    let change = trees.capture(&tree).await.unwrap();
    assert_eq!(change.files, ["src/big.js", "src/naïve.js"]);
    assert_eq!(change.diffstat.keys().collect::<Vec<_>>(), ["src/big.js", "src/naïve.js"]);
    assert!(change.patch.len() > 1_000_000);
}

#[tokio::test]
async fn work_that_the_engineer_committed_is_still_the_change() {
    let project = project().await;
    let trees = project.trees(TreeSource::Git);
    let tree = trees.open(&ticket(1)).await.unwrap();
    write(&tree, "src/a.ts", "committed\n");
    git_in(&tree.path, &["commit", "-qam", "wip"]);
    let change = trees.capture(&tree).await.unwrap();
    assert_eq!(change.files, ["src/a.ts"]);
    let trees = project.trees(TreeSource::Git);
    let again = trees.open(&ticket(1)).await.unwrap();
    assert!(again.reused);
    assert_eq!(trees.capture(&again).await.unwrap().diff_hash, change.diff_hash);
}

#[cfg(unix)]
#[tokio::test]
async fn a_checkout_runs_with_the_packages_of_the_user() {
    use std::os::unix::fs::symlink;
    for source in BOTH {
        let project = project().await;
        project.write("packages/lib/package.json", "{}\n");
        project.write("packages/lib/i.js", "old\n");
        project.git(&["add", "-A"]);
        project.git(&["commit", "-qm", "lib"]);
        symlink("../packages/lib", project.root().join("node_modules/lib")).unwrap();
        project.write("node_modules/@scope/pkg/i.js", "scoped\n");
        project.write("node_modules/.cache/x", "private\n");
        project.write("node_modules/tool/run", "#!/bin/sh\necho tool\n");
        set_executable(&project.root().join("node_modules/tool/run"), true).unwrap();
        fs::create_dir(project.root().join("node_modules/.bin")).unwrap();
        symlink("../tool/run", project.root().join("node_modules/.bin/tool")).unwrap();

        let trees = project.trees(source);
        let tree = trees.open(&ticket(1)).await.unwrap();
        write(&tree, "packages/lib/i.js", "new\n");
        assert_eq!(sh("cat node_modules/lib/i.js node_modules/@scope/pkg/i.js; node_modules/.bin/tool", &tree.path).await, "new\nscoped\ntool\n");
        assert!(!tree.path.join("node_modules/.cache").exists());
        assert_eq!(tree.linked, ["node_modules"]);
        assert_eq!(trees.capture(&tree).await.unwrap().files, ["packages/lib/i.js"]);

        // What a package manager does to the folder stays in the checkout.
        fs::remove_dir_all(tree.path.join("node_modules")).unwrap();
        let moved = trees.rebase(&tree, &Writes::default()).await.unwrap();
        assert_eq!(read(&moved, "node_modules/lib/i.js").as_deref(), Some("old\n"));
        trees.release("KX-1").await.unwrap();
        for (path, text) in [("dep/index.js", "exports.hello = 'hi';\n"), ("lib/i.js", "old\n"), ("@scope/pkg/i.js", "scoped\n")] {
            assert_eq!(project.read(&format!("node_modules/{path}")).as_deref(), Some(text));
        }
    }
}

/// A seat can put a link in the place of a folder that is unlinked later.
#[cfg(unix)]
#[tokio::test]
async fn unlinking_never_goes_through_a_link() {
    use std::os::unix::fs::symlink;
    for source in BOTH {
        let project = project().await;
        project.write("packages/app/package.json", "{}\n");
        project.git(&["add", "-A"]);
        project.git(&["commit", "-qm", "app"]);
        project.write("packages/app/node_modules/real/index.js", "r\n");
        symlink("real", project.root().join("packages/app/node_modules/alias")).unwrap();
        let trees = project.trees(source);
        let tree = trees.open(&ticket(1)).await.unwrap();
        assert_eq!(tree.linked, ["node_modules", "packages/app/node_modules"]);
        fs::rename(tree.path.join("packages"), tree.path.join("moved")).unwrap();
        symlink(project.root().join("packages"), tree.path.join("packages")).unwrap();
        trees.release("KX-1").await.unwrap();
        assert_eq!(project.read("packages/app/node_modules/alias/index.js").as_deref(), Some("r\n"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn listed_paths_are_linked_and_the_setup_command_runs() {
    for source in BOTH {
        let project = project().await;
        project.write(".git/info/exclude", "data\n");
        project.write("data/x.txt", "x");
        project.write("../secret/key", "k");
        let link = strings(&["data", "src", "../secret", ".git", "none"]);
        let setup = TreeSetup { trees: Some(source), setup: Some("echo g > gen.txt".into()), link, link_dependencies: Some(false) };
        let trees = project.trees_with(setup.clone());
        let tree = trees.open(&ticket(1)).await.unwrap();
        assert_eq!((read(&tree, "data/x.txt").as_deref(), read(&tree, "gen.txt").as_deref()), (Some("x"), Some("g\n")));
        assert!(!tree.path.join("node_modules").exists());
        let problem = |path| format!("could not link {path}: it is not in the workspace");
        assert_eq!(tree.warning, Some([problem("../secret"), problem(".git")].join("\n")));
        assert_eq!(tree.linked, ["data"]);
        assert!(fs::symlink_metadata(tree.path.join("src")).unwrap().is_dir());
        trees.release("KX-1").await.unwrap();
        assert_eq!(project.read("data/x.txt").as_deref(), Some("x"));

        let failing = TreeSetup { setup: Some("exit 3".into()), link: Vec::new(), ..setup };
        let tree = project.trees_with(failing).open(&ticket(2)).await.unwrap();
        let verifier = CommandVerifier { command: Some("exit 1".into()), ..CommandVerifier::new(Arc::new(ShellRunner::default())) };
        let target = VerifyTarget { root: tree.path.clone(), purpose: VerifyPurpose::Worktree, note: tree.warning.clone() };
        assert!(verifier.verify(&target).await.unwrap().output.contains("setup command failed (exit 3)"));
    }
}

/// Writes down what it is asked to run, and runs nothing.
#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

#[async_trait]
impl CommandRunner for Recorder {
    async fn run(&self, command: &str, _cwd: &Path, _timeout: Duration) -> CommandRun {
        self.0.lock().push(command.into());
        CommandRun { exit_code: Some(0), ..CommandRun::default() }
    }
}

/// Contract I-4: the policy of the tools holds for the settings of the repository, too.
#[tokio::test]
async fn a_setup_command_that_the_policy_refuses_never_reaches_the_runner() {
    let project = project().await;
    let runner = Arc::new(Recorder::default());
    for (n, command, is_refused) in [(1, "rm -rf no-such-folder", true), (2, "echo ready", false)] {
        let setup = TreeSetup { setup: Some(command.into()), ..TreeSetup::default() };
        let tree = Trees::new(TreeOptions { runner: runner.clone(), ..project.options(setup) }).open(&ticket(n)).await.unwrap();
        let says_so = tree.warning.is_some_and(|warning| warning.starts_with("setup command refused by policy: "));
        assert_eq!(says_so, is_refused, "{command}");
    }
    assert_eq!(*runner.0.lock(), ["echo ready"]);
}

#[test]
fn files_that_say_which_packages_there_are() {
    for (path, expected) in [
        ("a/package-lock.json", true),
        ("Gemfile", true),
        ("bun.lockb", true),
        ("requirements-dev.txt", true),
        ("src/package.ts", false),
        ("package.json.md", false),
    ] {
        assert_eq!(setup::touches_manifest([path].into_iter()), expected, "{path}");
    }
}

/// Only the folders of the scope are there, and what is missing is not a deletion.
#[tokio::test]
async fn a_large_repository_has_only_the_folders_of_the_scope() {
    for source in BOTH {
        let project = Project::repo(&[("src/a.ts", "a\n"), ("docs/b.md", "b\n"), ("top.txt", "t\n"), ("docs/deep/c.md", "c\n")]).await;
        project.write("docs/b.md", "edited\n");
        project.write("docs/new.md", "new\n");
        let trees = Trees::new(TreeOptions { sparse_above: 3, ..project.options(TreeSetup { trees: Some(source), ..TreeSetup::default() }) });
        let tree = trees.open(&ticket(1)).await.unwrap();
        let there = ["src/a.ts", "top.txt", "docs/b.md", "docs/deep/c.md"].map(|path| tree.path.join(path).exists());
        assert_eq!(there, [true, true, false, false], "{source:?}");
        write(&tree, "src/a.ts", "a2\n");
        assert_eq!(trees.capture(&tree).await.unwrap().files, ["src/a.ts"], "{source:?}");
        let moved = trees.rebase(&tree, &texts(&[("src/n.ts", Some("n\n"))])).await.unwrap();
        assert_eq!(trees.capture(&moved).await.unwrap().files, ["src/n.ts"], "{source:?}");
        assert_eq!(read(&moved, "docs/deep/c.md"), None);
    }
}

/// Two callers at once get one checkout, also when a third has given up.
#[tokio::test]
async fn a_checkout_is_made_once() {
    for source in BOTH {
        let project = project().await;
        let trees = project.trees(source);
        let ticket = ticket(1);
        for wait in [0, 1, 5, 20] {
            let _ = tokio::time::timeout(Duration::from_millis(wait), trees.open(&ticket)).await;
            let (one, two) = tokio::join!(trees.open(&ticket), trees.open(&ticket));
            let (one, two) = (one.unwrap(), two.unwrap());
            assert_eq!((two.reused, &one.base_commit), (true, &two.base_commit));
            assert_eq!(trees.capture(&one).await.unwrap().files, [""; 0]);
            let _ = tokio::time::timeout(Duration::from_millis(wait), trees.release(&ticket.id)).await;
        }
    }
}

/// Another version may open the same folder.
#[tokio::test]
async fn the_sidecar_is_that_of_2x() {
    let project = project().await;
    let git = project.trees(TreeSource::Git).open(&ticket(1)).await.unwrap();
    let copy = project.trees(TreeSource::Checkpoint).open(&ticket(2)).await.unwrap();
    let sidecar = |tree: &TicketTree| fs::read_to_string(Sidecar::file(&tree.path)).unwrap();
    assert_eq!(sidecar(&git), format!(r#"{{"base":"{}","linked":["node_modules"]}}"#, git.base_commit));
    assert_eq!(
        sidecar(&copy),
        format!(r#"{{"source":"checkpoint","base":"{}","branch":"knox/kx-2-add-verbose-flag","linked":["node_modules"]}}"#, copy.base_commit)
    );
}
