// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! ORG-146 with a bare repository as the remote and a script as `gh`.

use super::*;
use crate::board::{DecisionEffects, apply_ceo_action};
use crate::department::Department;
use crate::patch::diff_hash;
use crate::testing::project::{Project, at_work};
use crate::testing::{PM, change, ticket};
use async_trait::async_trait;
use knox_tools::testing::git_in;
use knox_types::protocol::org::OrgCeoAction;
use std::fs;
use std::sync::Arc;

const BRANCH: &str = "knox/kx-1-greet-loudly";
const URL: &str = "https://github.example/o/r/pull/7";

fn patch_to(text: &str) -> String {
    format!("diff --git a/src/hello.txt b/src/hello.txt\n--- a/src/hello.txt\n+++ b/src/hello.txt\n@@ -1 +1 @@\n-hello\n+{text}\n")
}

struct Host {
    project: Project,
    department: Department,
    gh: GitHost,
}

struct Mirror(GitHost);

#[async_trait]
impl DecisionEffects for Mirror {
    async fn apply(&self, office: &Office, effect: &DecisionEffect, _: &DecisionRequest) -> Option<Result<EffectOutcome>> {
        Some(mirror(office, effect, self.0.clone()).await)
    }
}

impl Host {
    /// A clone of a remote with one commit, and a note that the user has not committed.
    async fn new() -> Self {
        let project = Project::repo(&[("src/hello.txt", "hello\n")]).await;
        let remote = project.outside().join("remote.git");
        git_in(project.outside(), &["init", "-q", "--bare", "-b", "main", &remote.to_string_lossy()]);
        project.git(&["remote", "add", "origin", &remote.to_string_lossy()]);
        project.git(&["push", "-q", "origin", "main"]);
        project.git(&["remote", "set-head", "origin", "main"]);
        project.write("src/local-only.txt", "my notes\n");
        let gh = project.outside().join("gh");
        let script = format!(
            "#!/bin/sh\ncd \"$(dirname \"$0\")\"\nfor arg; do printf '%s\\001' \"$arg\"; done >> calls\nprintf '\\002' >> calls\n\
             case \"$2\" in\n  view) if [ -e fail-view ] || ! [ -e created ]; then echo 'no pull requests found' >&2; exit 1; fi; echo {URL};;\n  \
             create) if [ -e refuse ]; then echo 'not logged in' >&2; exit 1; fi; touch created; echo {URL};;\nesac\n"
        );
        fs::write(&gh, script).unwrap();
        // Windows starts no scripts, but the `git` there brings a shell: `git pr view` is then `gh pr view`.
        project.git(&["config", "alias.pr", &format!("!sh '{}' pr", gh.to_string_lossy().replace('\\', "/"))]);
        let department = at_work(&project, TreeSource::Git, Arc::new(project.lander(TreeSource::Git)));
        let ticket = Ticket { title: "Greet loudly".into(), description: "Say hello louder.".into(), state: TicketState::Queued, ..ticket(1) };
        department.store.put(&ticket, PM).unwrap();
        let gh = GitHost { is_enabled: true, workspace: Some(project.root()), gh: "git".into() };
        Self { project, department, gh }
    }

    fn change(&self, n: i64, patch: &str, edit: impl FnOnce(&mut ChangeRequest)) {
        let file = self.project.outside().join(format!("{}.patch", diff_hash(patch)));
        fs::write(&file, patch).unwrap();
        let mut change = ChangeRequest {
            branch: BRANCH.into(),
            head_diff_hash: diff_hash(patch),
            diffstat: [("src/hello.txt".to_string(), Diffstat { added: 1, removed: 1 })].into_iter().collect(),
            patch_path: Some(file.to_string_lossy().into_owned()),
            state: ChangeRequestState::Approved,
            ..change(n, "KX-1")
        };
        if let Some(old) = self.department.store.get::<ChangeRequest>(&change.id).unwrap() {
            change.updated_at = old.updated_at + 1;
        }
        edit(&mut change);
        self.department.store.put(&change, PM).unwrap();
    }

    fn propose(&self) -> Vec<DecisionRequest> {
        propose(&self.department, &Target::default()).unwrap()
    }

    async fn answer(&self, decision: &DecisionRequest, option: &str) -> Option<String> {
        let action = OrgCeoAction::AnswerDecision { id: decision.id.clone(), option_id: Some(option.into()), text: None };
        let error = apply_ceo_action(&self.department, &Mirror(self.gh.clone()), action).await.error;
        error.map(|error| error.split_once("not applied: ").unwrap().1.to_string())
    }

    /// Asks about the only new head, and says yes.
    async fn approve(&self) -> Option<String> {
        let asked = self.propose();
        assert_eq!(asked.len(), 1);
        self.answer(&asked[0], "approve").await
    }

    /// What was given to `gh`.
    fn calls(&self) -> Vec<Vec<String>> {
        let calls = fs::read_to_string(self.project.outside().join("calls")).unwrap_or_default();
        calls.split_terminator('\u{2}').map(|call| call.split_terminator('\u{1}').map(str::to_string).collect()).collect()
    }

    fn remote(&self, args: &[&str]) -> String {
        git_in(&self.project.outside().join("remote.git"), args).trim().to_string()
    }

    fn pushed(&self) -> bool {
        !self.remote(&["branch", "--list", BRANCH]).is_empty()
    }
}

#[tokio::test]
async fn a_yes_pushes_the_patch_and_opens_the_pull_request() {
    let host = Host::new().await;
    let store = &host.department.store;
    host.change(1, &patch_to("HELLO"), |_| {});
    let finding = Finding { file: "src/hello.txt".into(), line: Some(1), severity: Severity::Nit, message: "loud".into() };
    let review = Review {
        schema_version: SCHEMA_VERSION,
        id: "RV-1".into(),
        change_request_id: "CR-1".into(),
        diff_hash: diff_hash(&patch_to("HELLO")),
        reviewer: "tech-lead".into(),
        verdict: ReviewVerdict::Approve,
        findings: vec![finding],
        created_at: 2,
    };
    store.put(&review, PM).unwrap();
    let [decision] = &host.propose()[..] else { panic!() };
    let effect = decision.effect.as_ref().unwrap();
    let data = |name: &str| effect.data.as_ref().unwrap()[name].clone();
    assert_eq!((effect.target.as_str(), data("head"), data("remote"), data("base")), ("CR-1", diff_hash(&patch_to("HELLO")), "origin".into(), String::new()));
    assert!(host.propose().is_empty() && !host.pushed());
    let before = host.project.git(&["status", "--porcelain"]);

    assert_eq!(host.answer(decision, "approve").await, None);
    assert_eq!(host.remote(&["show", &format!("{BRANCH}:src/hello.txt")]), "HELLO");
    assert_eq!(host.remote(&["ls-tree", "-r", "--name-only", BRANCH]), "src/hello.txt");
    assert_eq!(host.remote(&["log", "-1", "--format=%s", BRANCH]), "KX-1: Greet loudly");
    assert_eq!(host.remote(&["rev-parse", &format!("{BRANCH}^")]), host.remote(&["rev-parse", "main"]));
    let calls = host.calls();
    assert_eq!(calls.iter().map(|call| call[..2].join(" ")).collect::<Vec<_>>(), ["pr view", "pr create", "pr comment"]);
    assert!(
        calls[1].contains(&"KX-1: Greet loudly".to_string()) && calls[1].last().unwrap().starts_with("Say hello louder.\n\n**Acceptance**\n- [ ] it works\n")
    );
    assert!(calls[2].last().unwrap().contains("**tech-lead**: approve\n- nit `src/hello.txt:1`: loud"));
    assert_eq!(pull_request_url(&host.department, "CR-1").unwrap().as_deref(), Some(URL));
    // The user's tree is as it was, and the checkout is gone.
    assert_eq!(host.project.git(&["status", "--porcelain"]), before);
    assert_eq!(host.project.git(&["worktree", "list"]).lines().count(), 1);
    assert_eq!(host.project.git(&["branch"]).trim(), "* main");

    // A new head is a new question, for the same branch and pull request.
    host.change(1, &patch_to("HELLO!"), |_| {});
    assert_eq!(host.approve().await, None);
    assert_eq!(host.remote(&["show", &format!("{BRANCH}:src/hello.txt")]), "HELLO!");
    assert_eq!(host.calls().iter().filter(|call| call[1] == "create").count(), 1);
}

#[tokio::test]
async fn the_commits_of_a_reviewer_are_not_lost() {
    let host = Host::new().await;
    host.change(1, &patch_to("HELLO"), |_| {});
    assert_eq!(host.approve().await, None);
    let clone = host.project.outside().join("reviewer");
    git_in(host.project.outside(), &["clone", "-q", "-b", BRANCH, "remote.git", "reviewer"]);
    fs::write(clone.join("src/hello.txt"), "Hello, all\n").unwrap();
    git_in(&clone, &["-c", "user.name=r", "-c", "user.email=r@example.com", "commit", "-q", "-am", "Suggest a name"]);
    git_in(&clone, &["push", "-q"]);
    // The editor of the user fetches now and then.
    host.project.git(&["fetch", "-q"]);
    host.change(1, &patch_to("HELLO!"), |_| {});
    let problem = format!("{BRANCH} has commits of others on origin; nothing was pushed");
    assert_eq!(host.approve().await, Some(problem));
    assert_eq!(host.remote(&["show", &format!("{BRANCH}:src/hello.txt")]), "Hello, all");
}

#[tokio::test]
async fn nothing_is_pushed_without_a_yes_that_still_holds() {
    let mut host = Host::new().await;
    host.change(1, &patch_to("HELLO"), |_| {});
    let asked = host.propose().remove(0);
    assert_eq!(host.answer(&asked, "decline").await, None);
    assert!(host.propose().is_empty());

    host.change(1, &patch_to("HELLO!"), |_| {});
    host.gh.is_enabled = false;
    assert_eq!(host.approve().await.unwrap(), "git-hosted mode is off (knoxchat.org.gitHosted); nothing was pushed");
    host.gh.is_enabled = true;

    host.change(1, &patch_to("HI"), |_| {});
    let asked = host.propose().remove(0);
    host.change(1, &patch_to("HEY"), |_| {});
    assert_eq!(host.answer(&asked, "approve").await.unwrap(), "CR-1 has a new head since you were asked; a new decision will ask about it");

    let asked = host.propose().remove(0);
    host.change(1, &patch_to("HEY"), |change| change.state = ChangeRequestState::Bounced);
    assert_eq!(host.answer(&asked, "approve").await.unwrap(), "CR-1 is bounced; only reviewed changes are mirrored");

    host.change(2, &patch_to(&format!("token = \"ghp_{}\"", "a".repeat(36))), |_| {});
    assert_eq!(host.approve().await.unwrap(), "CR-2 patch contains what looks like a secret; not pushed");
    // What the patch says counts, and not only the row.
    host.change(3, &patch_to("X").replace("src/hello.txt", ".knoxcoder/org/org.yaml"), |_| {});
    assert_eq!(host.approve().await.unwrap(), "CR-3 touches .knoxcoder/ or .git/; it is never pushed");
    host.change(4, &patch_to("X").replace("-hello", "-bye"), |_| {});
    let problem = host.approve().await.unwrap();
    assert!(
        problem.starts_with("CR-4 does not apply on origin/main (it may build on uncommitted local work; commit that first): git apply failed: "),
        "{problem}"
    );
    host.change(5, "Binary files a/x.png and b/x.png differ\n", |change| change.source = Some(TreeSource::Checkpoint));
    assert_eq!(host.approve().await.unwrap(), "CR-5 changes a binary file; commit it yourself, it is not mirrored");

    host.change(6, &patch_to("X"), |change| change.diffstat = [(".git/config".to_string(), Diffstat::default())].into_iter().collect());
    host.change(7, &patch_to("X"), |change| change.branch = "main".into());
    host.change(8, &patch_to("X"), |change| change.branch = "knox/--upload-pack=x/../y".into());
    host.change(9, &patch_to("X"), |change| change.state = ChangeRequestState::Open);
    assert!(host.propose().is_empty());
    for target in [("--upload-pack=x", ""), ("origin", "a..b")] {
        assert!(propose(&host.department, &Target { remote: target.0.into(), base: target.1.into() }).unwrap().is_empty());
    }
    assert!(!host.pushed() && host.calls().is_empty());
    assert_eq!(host.project.git(&["worktree", "list"]).lines().count(), 1);
}

#[tokio::test]
async fn a_push_without_a_pull_request_is_said() {
    let host = Host::new().await;
    fs::write(host.project.outside().join("refuse"), "").unwrap();
    host.change(1, &patch_to("HELLO"), |_| {});
    let problem = host.approve().await.unwrap();
    assert!(problem.starts_with(&format!("pushed {BRANCH} (")) && problem.ends_with("), but gh pr create failed: not logged in"), "{problem}");
    assert_eq!((host.pushed(), pull_request_url(&host.department, "CR-1").unwrap()), (true, None));
    // The next head goes on from there.
    fs::remove_file(host.project.outside().join("refuse")).unwrap();
    host.change(1, &patch_to("HELLO!"), |_| {});
    assert_eq!(host.approve().await, None);
    assert_eq!(host.remote(&["show", &format!("{BRANCH}:src/hello.txt")]), "HELLO!");
}
