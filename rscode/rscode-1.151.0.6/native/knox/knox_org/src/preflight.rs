// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Whether the Department can work in a folder at all (`preflight.ts`, ORG-153). The check that the untouched tree is green belongs to the
//! running half, because it needs a tree and a command.

use crate::TEXTS;
use knox_util::git;
use std::fs;
use std::path::{Path, PathBuf};

/// Why git worktrees do not work here (`repoProblem`): the folder must be the root of a repository with a commit.
pub async fn repo_problem(root: &Path) -> Option<String> {
    let folder = root.display();
    let Some(top) = git::root(root).await else { return Some(TEXTS.t_with("org.notGit", &[("root", &folder)])) };
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    if real(&top) != real(root) {
        return Some(TEXTS.t_with("org.insideGit", &[("root", &folder), ("top", &top.display())]));
    }
    git::head(root).await.is_none().then(|| TEXTS.t_with("org.noCommit", &[("root", &folder)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;
    use std::process::Command;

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
}
