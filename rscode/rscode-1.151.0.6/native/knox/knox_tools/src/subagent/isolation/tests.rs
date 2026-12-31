// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::context::Services;
use crate::subagent::Subagents;
use crate::testing::{MemoryIde, TestRepo, TestWorktrees, context};
use knox_types::{AgentPolicy, PolicyAction, PolicyRule};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::Barrier;
use tokio::time::{sleep, timeout};

fn repo_context(repo: &TestRepo) -> (ToolContext, Arc<TestWorktrees>) {
    let worktrees = Arc::new(TestWorktrees::default());
    let subagents = Subagents { worktrees: Some(worktrees.clone()), ..Subagents::default() };
    let services = Arc::new(Services { subagents, ..Services::default() });
    (ToolContext { services, ..context(repo.ide()) }, worktrees)
}

/// A child that writes these files, by their paths in the workspace.
async fn write_files(cx: &ToolContext, label: &str, files: &[(String, &str)]) -> Merge {
    let work = async |child: ToolContext| {
        for (uri, text) in files {
            child.ide.write_file(uri, text).await.unwrap();
        }
    };
    run_in_worktree(cx, label, work, |()| true).await.unwrap().1
}

fn numbered(count: usize) -> String {
    (0..count).map(|line| format!("line {line}\n")).collect()
}

fn assert_nothing_is_left(repo: &TestRepo, worktrees: &TestWorktrees) {
    assert!(worktrees.open.lock().unwrap().is_empty());
    assert_eq!(repo.git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(repo.git(&["branch", "--format=%(refname:short)"]), "main\n");
}

#[tokio::test]
async fn writers_are_merged_and_an_overlap_is_a_conflict() {
    let base = numbered(30);
    let repo = TestRepo::new([("a.txt", &base)]);
    let (cx, worktrees) = repo_context(&repo);
    let file = repo.uri("a.txt");
    // Every worktree is there before a child ends, or a late one would start from what an earlier one merged.
    let started = Barrier::new(3);
    let edit = async |line: usize, text: &'static str| {
        let work = async |child: ToolContext| {
            started.wait().await;
            child.ide.write_file(&file, &base.replace(&format!("line {line}\n"), &format!("{text}\n"))).await.unwrap();
        };
        run_in_worktree(&cx, text, work, |()| true).await.unwrap().1
    };
    let (one, two, three) = tokio::join!(edit(2, "ONE"), edit(25, "TWO"), edit(2, "THREE"));
    let (lost, kept): (Vec<_>, Vec<_>) = [one, two.clone(), three].into_iter().partition(|merge| merge.status == MergeStatus::Conflict);
    assert_eq!((lost.len(), kept.len(), two.status), (1, 2, MergeStatus::Applied));
    let text = repo.read("a.txt").unwrap();
    assert!(text.contains("TWO") && text.contains("ONE") != text.contains("THREE"));

    let patch = lost[0].patch_path.clone().unwrap();
    assert!(fs::read_to_string(&patch).unwrap().starts_with("diff --git a/a.txt"));
    let message = lost[0].to_text();
    assert!(message.starts_with(&format!("Merge: CONFLICT — patch not applied (a.txt). Patch kept at {}. Reason:\nerror: ", patch.display())), "{message}");
    fs::remove_file(patch).unwrap();
    assert_nothing_is_left(&repo, &worktrees);
}

#[tokio::test]
async fn new_deleted_and_unchanged_files() {
    let repo = TestRepo::new([("old.txt", "old\n"), ("sub/keep.txt", "keep\n")]);
    let (cx, worktrees) = repo_context(&repo);
    let merged = write_files(&cx, "new", &[(repo.uri("fresh é.txt"), "x\n"), (repo.uri("sub/deep/b.txt"), "no end")]).await;
    assert_eq!((merged.to_text().as_str(), merged.patch_path.as_ref()), ("Merge: applied to workspace (fresh é.txt, sub/deep/b.txt).", None));
    assert_eq!((repo.read("fresh é.txt").as_deref(), repo.read("sub/deep/b.txt").as_deref()), (Some("x\n"), Some("no end")));

    let work =
        async |child: ToolContext| child.ide.subprocess("git rm -q old.txt && git commit -q -m done -- old.txt; rm -f sub/keep.txt", None).await.unwrap();
    let (_, merged) = run_in_worktree(&cx, "gone", work, |_| true).await.unwrap();
    // As in 2.x, what the child committed itself is not in the change.
    assert_eq!((merged.files, repo.read("sub/keep.txt"), repo.read("old.txt").as_deref()), (vec!["sub/keep.txt".to_string()], None, Some("old\n")));

    assert_eq!(write_files(&cx, "none", &[]).await.to_text(), "Merge: child made no file changes.");
    let (_, merged) = run_in_worktree(&cx, "stopped", async |_| (), |()| false).await.unwrap();
    assert_eq!(merged.to_text(), "Merge: skipped (child did not complete).");
    assert_nothing_is_left(&repo, &worktrees);
}

#[tokio::test]
async fn a_child_sees_what_is_not_committed_and_merges_only_its_own() {
    let repo = TestRepo::new([("a.txt", "one\ntwo\nthree\n"), ("gone.txt", "x\n")]);
    repo.write("a.txt", "ONE\ntwo\nthree\n");
    repo.write("dir/new.txt", "untracked\n");
    let (cx, worktrees) = repo_context(&repo);
    // Edits that wait for the review of the user are part of it too.
    let staged = Arc::new(StagedEdits::default());
    let cx = cx.with_staged(staged.clone());
    cx.ide.write_file(&repo.uri("staged.txt"), "staged\n").await.unwrap();
    cx.ide.remove_file(&repo.uri("gone.txt")).await.unwrap();

    let file = repo.uri("a.txt");
    let work = async |child: ToolContext| {
        assert!(child.staged.is_none());
        let read = async |path: &str| child.ide.read_file(&repo.uri(path)).await.ok();
        let seen = [read("a.txt").await, read("dir/new.txt").await, read("staged.txt").await, read("gone.txt").await];
        child.ide.write_file(&file, "ONE\ntwo\nTHREE\n").await.unwrap();
        seen
    };
    let (seen, merged) = run_in_worktree(&cx, "seed", work, |_| true).await.unwrap();
    assert_eq!(seen, [Some("ONE\ntwo\nthree\n".into()), Some("untracked\n".into()), Some("staged\n".into()), None]);
    assert_eq!((merged.status, merged.files), (MergeStatus::Applied, vec!["a.txt".to_string()]));
    // The merge waits for the review as well.
    assert_eq!(repo.read("a.txt").as_deref(), Some("ONE\ntwo\nthree\n"));
    assert_eq!(staged.get(&file).unwrap().after.as_deref(), Some("ONE\ntwo\nTHREE\n"));
    assert_eq!(staged.len(), 3, "nothing of the worktree is staged");
    assert_nothing_is_left(&repo, &worktrees);
}

#[tokio::test]
async fn a_merge_goes_into_the_text_that_is_not_saved() {
    let base = numbered(20);
    let repo = TestRepo::new([("a.txt", &base)]);
    let (mut cx, _) = repo_context(&repo);
    let file = repo.uri("a.txt");
    // The file is open with a change of the user in its first line.
    let ide = MemoryIde::over(cx.ide.clone(), []);
    ide.0.put(&file, &base.replace("line 0\n", "line 0 (user)\n"));
    let worktrees = OverDisk(TestWorktrees::default(), repo.ide());
    let subagents = Subagents { worktrees: Some(Arc::new(worktrees)), ..Subagents::default() };
    (cx.ide, cx.services) = (ide.clone(), Arc::new(Services { subagents, ..Services::default() }));

    let merged = write_files(&cx, "buf", &[(file.clone(), &base.replace("line 15\n", "CHILD\n"))]).await;
    assert_eq!(merged.status, MergeStatus::Applied, "{merged:?}");
    let text = ide.0.text(&file).unwrap();
    assert!(text.contains("line 0 (user)\n") && text.contains("CHILD\n"));
    assert_eq!(ide.0.log(), [format!("write {file}")]);
    assert_eq!(repo.read("a.txt").unwrap(), base, "the disk was not touched behind the editor's back");
}

/// Worktrees on disk under an editor that has its files in memory.
struct OverDisk(TestWorktrees, Arc<dyn Ide>);

#[async_trait]
impl Worktrees for OverDisk {
    async fn enter(&self, _: &dyn Ide, session: &str) -> Result<Worktree> {
        self.0.enter(&*self.1, session).await
    }
    fn ide(&self, _: Arc<dyn Ide>, worktree: &Worktree) -> Arc<dyn Ide> {
        self.0.ide(self.1.clone(), worktree)
    }
    async fn discard(&self, _: &dyn Ide, worktree: &Worktree) -> Result<()> {
        self.0.discard(&*self.1, worktree).await
    }
}

#[tokio::test]
async fn bytes_modes_and_links_go_through_git() {
    let repo = TestRepo::new([("run.sh", "echo\n"), ("text.txt", "text\n")]);
    let (cx, _) = repo_context(&repo);
    let commands = "printf '\\0\\1' > data.bin && chmod +x run.sh && ln -s text.txt link";
    let work = async |child: ToolContext| child.ide.subprocess(commands, None).await.unwrap();
    let (_, merged) = run_in_worktree(&cx, "bytes", work, |_| true).await.unwrap();
    assert_eq!((merged.status, merged.message), (MergeStatus::Applied, None));
    assert_eq!(fs::read(repo.path().join("data.bin")).unwrap(), [0, 1]);
    assert_eq!(fs::read_link(repo.path().join("link")).unwrap(), Path::new("text.txt"));
    assert_eq!(repo.git(&["diff", "--name-only"]), "run.sh\n");
    for (patch, git) in [("GIT binary patch\n", true), ("+GIT binary patch\n", false), ("old mode 100644\n", true), ("new file mode 100644\n", false)] {
        assert_eq!(needs_git(patch), git, "{patch}");
    }
}

/// A child gets no way around the policy of its parent, also not with a command in its worktree.
#[tokio::test]
async fn the_policy_counts_for_the_merge() {
    let repo = TestRepo::new([("a.txt", "a\n")]);
    let (mut cx, worktrees) = repo_context(&repo);
    // Absolute, so it does not fit the path in the worktree.
    let pattern = format!("{}/secret/**", repo.path().display());
    let policy = AgentPolicy { paths: Some(vec![PolicyRule { pattern, action: PolicyAction::Deny }]), ..AgentPolicy::default() };
    cx.options = Arc::new(CallOptions { policy: Some(policy), ..CallOptions::default() });
    let merged = write_files(&cx, "secret", &[(repo.uri("a.txt"), "b\n"), (repo.uri("secret/key"), "x\n")]).await;
    assert_eq!((merged.status, repo.read("a.txt").as_deref(), repo.read("secret/key")), (MergeStatus::Error, Some("a\n"), None));
    let text = merged.to_text();
    assert!(text.starts_with("Merge: ERROR ") && text.contains("secret/**") && text.contains(" (patch at "), "{text}");
    fs::remove_file(merged.patch_path.unwrap()).unwrap();
    assert_nothing_is_left(&repo, &worktrees);
}

#[tokio::test]
async fn work_that_cannot_be_read_stays() {
    let repo = TestRepo::new([("a.txt", "a\n")]);
    let (cx, worktrees) = repo_context(&repo);
    let work = async |child: ToolContext| child.ide.subprocess("rm .git", None).await.unwrap();
    let (_, merged) = run_in_worktree(&cx, "broken", work, |_| true).await.unwrap();
    let worktree = worktrees.open.lock().unwrap().remove(0);
    let text = merged.to_text();
    assert!(text.starts_with("Merge: ERROR could not capture the worktree change (git add): "), "{text}");
    assert!(text.ends_with(&format!(". The worktree is kept at {}.", worktree.path.display())), "{text}");
    fs::remove_dir_all(worktree.path).unwrap();

    let without = context(repo.ide());
    assert_eq!(run_in_worktree(&without, "", async |_| (), |()| true).await.unwrap_err().to_string(), "git worktrees are not available here");
}

/// `true` as soon as the condition holds.
async fn soon(condition: impl Fn() -> bool) -> bool {
    let wait = async {
        while !condition() {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(20), wait).await.is_ok()
}

#[tokio::test]
async fn a_child_that_is_dropped_leaves_no_worktree() {
    let repo = TestRepo::new([("a.txt", "a\n")]);
    let (cx, worktrees) = repo_context(&repo);
    let reached = Mutex::new(false);
    let work = async |child: ToolContext| {
        child.ide.write_file(&repo.uri("a.txt"), "half").await.unwrap();
        *reached.lock().unwrap() = true;
        std::future::pending::<()>().await;
    };
    {
        let mut child = Box::pin(run_in_worktree(&cx, "dropped", work, |()| true));
        assert!(
            timeout(Duration::from_secs(20), async {
                tokio::select! {
                    _ = &mut child => {}
                    _ = soon(|| *reached.lock().unwrap()) => {}
                }
            })
            .await
            .is_ok()
        );
        assert_eq!(worktrees.open.lock().unwrap().len(), 1);
    }
    assert!(soon(|| worktrees.open.lock().unwrap().is_empty()).await);
    assert_nothing_is_left(&repo, &worktrees);

    // Also when it is dropped while the worktree is made.
    {
        let mut child = Box::pin(run_in_worktree(&cx, "early", async |_| (), |()| true));
        assert!(futures::poll!(&mut child).is_pending());
    }
    sleep(Duration::from_millis(50)).await;
    assert!(soon(|| worktrees.open.lock().unwrap().is_empty() && repo.git(&["worktree", "list"]).lines().count() == 1).await);
    assert_eq!(repo.read("a.txt").as_deref(), Some("a\n"));
}

#[tokio::test]
async fn a_seed_that_fails_is_told() {
    let repo = TestRepo::new([("a.txt", "a\n")]);
    let (cx, _) = repo_context(&repo);
    let worktree = Worktree { workspace: repo.path().into(), path: repo.path().join("nowhere"), branch: String::new() };
    assert_eq!(seed(&*cx.ide, &worktree, None).await.unwrap(), 0, "there is nothing to copy");
    fs::rename(repo.path().join(".git"), repo.path().join("git")).unwrap();
    let error = seed(&*cx.ide, &worktree, None).await.unwrap_err().to_string();
    assert!(error.starts_with("could not read uncommitted edits: "), "{error}");
}
