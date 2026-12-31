// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What `tools::recorded` does not compare with 2.x: the state from the editor, and what 2.x did wrong.

use super::*;
use crate::layer::{IdeLayer, Layered};
use crate::testing::{Workshop, context, run};
use knox_util::fs_ide::FileSystemIde;
use std::sync::Arc;
#[cfg(unix)]
use std::time::Duration;

/// An editor that knows the state of the repository, or fails to.
struct Model {
    disk: Arc<dyn Ide>,
    works: bool,
}

#[async_trait]
impl IdeLayer for Model {
    fn inner(&self) -> &Arc<dyn Ide> {
        &self.disk
    }
    async fn git_status_porcelain(&self) -> Result<Option<String>> {
        if self.works { Ok(Some("## main\n M a.ts".into())) } else { bail!("no extension") }
    }
    async fn git_diff_cached(&self, cached: bool) -> Result<Option<Vec<String>>> {
        let diff = if cached { "diff --cached" } else { "diff unstaged" };
        if self.works { Ok(Some(vec![diff.into(), String::new(), "second repository".into()])) } else { bail!("no extension") }
    }
}

async fn repository() -> Workshop {
    let workshop = Workshop::new().await;
    workshop.write("a.ts", "one\n");
    workshop.write("lib/b.ts", "one\n");
    workshop.init_git();
    workshop
}

#[tokio::test]
async fn the_editor_is_asked_first() {
    // Git would fail in this folder.
    let cx = context(Arc::new(Layered(Model { disk: Arc::new(FileSystemIde::new("file:///tmp/knox-fixture/none")), works: true })));
    let status = run(&GitStatus, json!({}), &cx).await.unwrap();
    assert_eq!(status[0].content, "git status --porcelain=v1 -b\n\n## main\n M a.ts");
    let diff = run(&GitDiff, json!({"both": true}), &cx).await.unwrap();
    assert_eq!(
        diff[0].content,
        "git diff (unstaged)\n\ndiff unstaged\nsecond repository\n\n---\n\ngit diff --cached (staged)\n\ndiff --cached\nsecond repository"
    );
}

#[tokio::test]
async fn git_answers_when_the_editor_fails() {
    let workshop = repository().await;
    workshop.write("a.ts", "two\n");
    let cx = context(Arc::new(Layered(Model { disk: Arc::new(workshop.ide()), works: false })));
    assert!(run(&GitStatus, json!({}), &cx).await.unwrap()[0].content.ends_with("## main\n M a.ts"));
    assert!(run(&GitDiff, json!({}), &cx).await.unwrap()[0].content.ends_with("-one\n+two"));
}

/// Paths and revisions went into a shell in 2.x, and git takes a revision with a dash for an option.
#[tokio::test]
async fn arguments_stay_arguments() {
    let workshop = repository().await;
    workshop.write("with space; touch made.ts", "x\n");
    let cx = workshop.context();
    for (tool, args) in [
        (&GitDiff as &dyn BuiltinTool, json!({"path": "a.ts; touch made.ts"})),
        (&GitLog, json!({"path": "$(touch made.ts)"})),
        (&GitLog, json!({"search": "x' ; touch made.ts '"})),
        (&GitBlame, json!({"filepath": "--output=made.ts"})),
        (&GitCommit, json!({"message": "x", "paths": ["`touch made.ts`"]})),
    ] {
        run(tool, args, &cx).await.unwrap();
        assert!(workshop.read("made.ts").is_none());
    }
    let error = run(&GitBlame, json!({"filepath": "a.ts", "rev": "--output=made.ts"}), &cx).await.unwrap_err();
    assert!(error.to_string().contains("starts with a dash"), "{error}");
    let commit = run(&GitCommit, json!({"message": "odd name", "paths": ["with space; touch made.ts"]}), &cx).await.unwrap();
    assert_eq!(commit[0].description, "committed");
    assert_eq!(workshop.git(&["show", "--name-only", "--format=%s"]), "odd name\n\nwith space; touch made.ts");
}

/// `*` stays in its folder, as when the shell read it.
#[tokio::test]
async fn paths_are_patterns_of_a_shell() {
    let workshop = repository().await;
    workshop.write("a.ts", "two\n");
    workshop.write("lib/b.ts", "two\n");
    let cx = workshop.context();
    assert_eq!(run(&GitCommit, json!({"message": "some", "paths": ["*.ts"]}), &cx).await.unwrap()[0].description, "committed");
    assert_eq!(workshop.git(&["status", "--porcelain"]), "M lib/b.ts");
    let diff = run(&GitDiff, json!({"path": "lib"}), &cx).await.unwrap();
    assert!(diff[0].content.contains("lib/b.ts"));
}

#[tokio::test]
async fn a_workspace_is_needed() {
    struct Empty(Arc<dyn Ide>);
    #[async_trait]
    impl IdeLayer for Empty {
        fn inner(&self) -> &Arc<dyn Ide> {
            &self.0
        }
        async fn workspace_dirs(&self) -> Result<Vec<String>> {
            Ok(Vec::new())
        }
    }
    let cx = context(Arc::new(Layered(Empty(Arc::new(FileSystemIde::new("file:///ws"))))));
    for tool in [&GitStatus as &dyn BuiltinTool, &GitDiff, &GitLog] {
        assert_eq!(run(tool, json!({}), &cx).await.unwrap_err().to_string(), "No workspace folder is open; cannot run git.");
    }
}

/// The turn ends while a hook of the user runs.
#[cfg(unix)]
#[tokio::test]
async fn a_dropped_commit_ends_its_hook() {
    let workshop = repository().await;
    workshop.write("a.ts", "two\n");
    workshop.write(".git/hooks/pre-commit", "#!/bin/sh\ntouch started\nsleep 1\ntouch finished\n");
    let cx = workshop.context();
    let started = async {
        let patience = knox_util::testing::Patience::default();
        while workshop.read("started").is_none() {
            patience.wait().await;
        }
    };
    tokio::select! {
        _ = run(&GitCommit, json!({"message": "x", "add_all": true}), &cx) => panic!("the hook takes longer"),
        () = started => {}
    }
    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert!(workshop.read("finished").is_none());
    assert_eq!(workshop.git(&["log", "--format=%s"]), "init");
    assert!(!workshop.dir().join(".git/index.lock").exists());
}
