// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Whether the Department can land anything in a folder (`preflight.ts`, ORG-153), before a run spends tokens. There must be a tree for
//! tickets, and the verify command must be green on a copy of the tree as it is: the same copy, links, setup and command as at every gate.

use crate::TEXTS;
use crate::department::RepoPorts;
use anyhow::Result;
use knox_util::{git, js, paths};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Preflight {
    Ready,
    /// The command fails on the tree as it is. A request that repairs this can be started, if the CEO says so.
    Red(String),
    /// Nothing could ever land here.
    Impossible(String),
}

/// The end of an output, for a message.
fn tail(output: &str) -> String {
    let lines: Vec<&str> = js::trim(output).split('\n').collect();
    lines[lines.len().saturating_sub(12)..].join("\n")
}

/// Checks one repo (`runPreflight`). `config` is what else decides about the result, such as the command and the setup of the trees: a tree
/// that was green with the same is not verified again.
pub async fn check(ports: &RepoPorts, config: &str) -> Result<Preflight> {
    static GREEN: LazyLock<Mutex<HashMap<(PathBuf, String), String>>> = LazyLock::new(Default::default);
    let fingerprint = match ports.trees.fingerprint().await {
        Ok(fingerprint) => fingerprint,
        Err(problem) => return Ok(Preflight::Impossible(problem)),
    };
    let key = (ports.lander.target().root, config.to_string());
    if fingerprint.is_some() && GREEN.lock().get(&key) == fingerprint.as_ref() {
        return Ok(Preflight::Ready);
    }
    let tree = ports.lander.queue_tree("preflight").await?;
    let verified = ports.verifier.verify(&tree.target()).await;
    tree.dispose().await;
    let verified = verified?;
    let (command, output) = (verified.command.unwrap_or_default(), tail(&verified.output));
    let text = |key: &str| TEXTS.t_with(key, &[("command", &command), ("output", &output)]);
    Ok(match verified.oracle {
        None if command.is_empty() => Preflight::Impossible(text("org.noVerifyCommand")),
        None => Preflight::Impossible(text("org.verifyDidNotRun")),
        Some(oracle) if !oracle.passed => Preflight::Red(text("org.redBefore")),
        Some(_) => {
            GREEN.lock().extend(fingerprint.map(|fingerprint| (key, fingerprint)));
            Preflight::Ready
        }
    })
}

/// Why git worktrees do not work here (`repoProblem`): the folder must be the root of a repository with a commit.
pub async fn repo_problem(root: &Path) -> Option<String> {
    let folder = root.display();
    let Some(top) = git::root(root).await else { return Some(TEXTS.t_with("org.notGit", &[("root", &folder)])) };
    let real = |path: &Path| paths::real(path).unwrap_or_else(|_| PathBuf::from(path));
    if real(&top) != real(root) {
        return Some(TEXTS.t_with("org.insideGit", &[("root", &folder), ("top", &top.display())]));
    }
    git::head(root).await.is_none().then(|| TEXTS.t_with("org.noCommit", &[("root", &folder)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::TreeSetup;
    use crate::testing::project::Project;
    use crate::testing::{TestDepartment, UserTree};
    use crate::types::TreeSource;
    use knox_util::testing::TempDir;
    use std::fs;
    use std::process::Command;
    use std::sync::Arc;

    #[tokio::test]
    async fn a_folder_must_be_the_root_of_a_repository_with_a_commit() {
        let dir = TempDir::new("preflight");
        let git = |args: &[&str]| {
            let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
            assert!(Command::new("git").args(identity).args(args).current_dir(dir.path()).output().unwrap().status.success());
        };
        assert!(repo_problem(dir.path()).await.unwrap().contains("is not a git repository"));
        git(&["init", "-q"]);
        assert!(repo_problem(dir.path()).await.unwrap().contains("has no commit yet"));
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        assert_eq!(repo_problem(dir.path()).await, None);
        let inner = dir.path().join("inner");
        fs::create_dir(&inner).unwrap();
        assert!(repo_problem(&inner).await.unwrap().contains("is inside the git repository"));
    }

    #[tokio::test]
    async fn the_untouched_tree_must_be_green() {
        let world = TestDepartment::new();
        let run = async |config: &str| check(&world.primary, config).await.unwrap();
        let says = |verdict: Option<bool>| *world.tree.check.lock() = Some(Box::new(move |_, _| verdict));
        says(None);
        let Preflight::Impossible(reason) = run("").await else { panic!() };
        assert!(reason.contains("`npm test` did not run in a fresh checkout") && reason.ends_with("\nno answer"), "{reason}");
        says(Some(false));
        let Preflight::Red(reason) = run("").await else { panic!() };
        assert!(reason.starts_with("`npm test` already fails in a fresh checkout") && reason.ends_with("\n1 failing"), "{reason}");
        says(Some(true));
        assert_eq!((run("").await, world.tree.verdicts().len()), (Preflight::Ready, 3));
        // The same tree is not verified twice, but another one is, and with another command.
        assert_eq!((run("").await, world.tree.verdicts().len()), (Preflight::Ready, 3));
        assert_eq!((run("other").await, world.tree.verdicts().len()), (Preflight::Ready, 4));
        world.tree.set("a", Some("b"));
        assert_eq!((run("").await, world.tree.verdicts().len()), (Preflight::Ready, 5));
        assert!(world.tree.has_no_copies());
    }

    #[tokio::test]
    async fn the_fingerprint_moves_with_every_file() {
        for source in [TreeSource::Git, TreeSource::Checkpoint] {
            let project = Project::repo(&[("a.txt", "a\n"), (".gitignore", "out/\n")]).await;
            let trees: Arc<dyn crate::trees::TicketTrees> = Arc::new(project.trees(source));
            let now = async || trees.fingerprint().await.unwrap().unwrap();
            let first = now().await;
            project.write("out/x", "ignored");
            assert_eq!(now().await, first);
            project.write("a.txt", "b\n");
            let second = now().await;
            project.write("new.txt", "1");
            let third = now().await;
            project.write("new.txt", "22");
            let all = [first, second, third, now().await];
            assert!((1..all.len()).all(|n| !all[..n].contains(&all[n])), "{source:?} {all:?}");
        }
        let project = Project::plain(&[("a.txt", "a")]).await;
        let ports = |source| RepoPorts {
            lander: Arc::new(project.lander(source)),
            verifier: Arc::new(UserTree::default()),
            trees: Arc::new(project.trees_with(TreeSetup { trees: Some(source), ..TreeSetup::default() })),
            workspace_dir: None,
        };
        assert_eq!(check(&ports(TreeSource::Checkpoint), "").await.unwrap(), Preflight::Ready);
        let Preflight::Impossible(problem) = check(&ports(TreeSource::Git), "").await.unwrap() else { panic!() };
        assert!(problem.contains("is not a git repository"));
    }
}
