// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What `tools::recorded` does not compare with 2.x: turns that end, and what 2.x did wrong.

use super::*;
use crate::context::CallOptions;
use crate::testing::{Workshop, run};
use knox_types::{AgentPolicy, CancellationToken, PolicyAction, PolicyRule, ToolCallError, ToolCallErrorCode};
use serde_json::Value;

/// Eight commits; the fifth is the first bad one, and `first` a tag of the first.
async fn repository() -> Workshop {
    let workshop = Workshop::new().await;
    for number in 1..=8 {
        workshop.write("STATUS", if number < 5 { "GOOD\n" } else { "BAD\n" });
        workshop.write("n.txt", &format!("{number}\n"));
        if number == 1 { workshop.init_git() } else { workshop.commit(&format!("c{number}")) }
    }
    workshop.git(&["tag", "first", "HEAD~7"]);
    workshop
}

async fn call(args: Value, cx: &ToolContext) -> ContextItem {
    run(&GitBisect, args, cx).await.unwrap().remove(0)
}

fn is_bisecting(workshop: &Workshop) -> bool {
    workshop.dir().join(".git/BISECT_LOG").exists()
}

#[tokio::test]
async fn the_first_bad_commit_is_found() {
    let workshop = repository().await;
    let cx = workshop.context();
    let (head, bad) = (workshop.git(&["rev-parse", "HEAD"]), workshop.git(&["rev-parse", "HEAD~3"]));
    // Without a bad one it is HEAD; 2.x gave git the good one as the bad one.
    let started = call(json!({"action": "start", "good": "first"}), &cx).await;
    assert_eq!(started.description, "started");
    assert!(started.content.starts_with(&format!("git bisect start {} {}", quoted("HEAD"), quoted("first"))), "{}", started.content);
    let status = call(json!({"action": "status"}), &cx).await;
    assert!(status.description == "status" && status.content.contains("git bisect start") && is_bisecting(&workshop), "{}", status.content);

    let found = call(json!({"action": "run", "command": "git grep -q GOOD -- STATUS"}), &cx).await;
    assert_eq!(found.description, format!("first bad {bad}"));
    assert!(found.content.contains("Run action=reset before other git work."));
    assert_eq!(call(json!({"action": "reset"}), &cx).await.description, "reset");
    assert_eq!((workshop.git(&["rev-parse", "HEAD"]), workshop.git(&["branch", "--show-current"])), (head, "main".into()));
}

#[tokio::test]
async fn a_revision_that_is_none_starts_nothing() {
    let workshop = repository().await;
    let cx = workshop.context();
    let failed = call(json!({"action": "start", "bad": "HEAD", "good": "nothing"}), &cx).await;
    assert_eq!(failed.description, "start failed");
    assert!(failed.content.contains("nothing") && !is_bisecting(&workshop), "{}", failed.content);
    for args in [json!({"action": "start", "bad": "--term-new=x"}), json!({"action": "good", "rev": "--help"})] {
        assert!(run(&GitBisect, args, &cx).await.unwrap_err().to_string().contains("starts with a dash"));
    }
}

/// 2.x asked neither the policy nor noticed `--force` after a space.
#[tokio::test]
async fn the_oracle_is_checked() {
    let workshop = repository().await;
    let rule = PolicyRule { pattern: "*echo forbidden*".into(), action: PolicyAction::Deny };
    let options = CallOptions { policy: Some(AgentPolicy { commands: Some(vec![rule]), ..AgentPolicy::default() }), ..CallOptions::default() };
    let cx = ToolContext { options: Arc::new(options), ..workshop.context() };
    call(json!({"action": "start", "bad": "HEAD", "good": "first"}), &cx).await;
    let before = workshop.git(&["rev-parse", "HEAD"]);
    let error = run(&GitBisect, json!({"action": "run", "command": "echo forbidden"}), &cx).await.unwrap_err();
    assert_eq!(error.downcast_ref::<ToolCallError>().unwrap().code, ToolCallErrorCode::PermissionDenied);
    for command in ["echo --force", "git push origin", "GIT PUSH"] {
        assert_eq!(call(json!({"action": "run", "command": command}), &cx).await.description, "refused", "{command}");
    }
    assert_eq!(workshop.git(&["rev-parse", "HEAD"]), before);
}

#[tokio::test]
async fn a_stopped_turn_leaves_the_bisection() {
    let workshop = repository().await;
    let cx = workshop.context();
    call(json!({"action": "start", "bad": "HEAD", "good": "first"}), &cx).await;
    assert!(is_bisecting(&workshop));
    let cancel = CancellationToken::new();
    cancel.cancel();
    let stopped = call(json!({"action": "good"}), &ToolContext { cancel, ..cx.clone() }).await;
    assert_eq!((stopped.description.as_str(), stopped.content.as_str()), ("reset on abort", "Aborted. Ran git bisect reset."));
    assert!(!is_bisecting(&workshop));
}

/// The pipeline drops a call when the turn ends or its time is over.
#[cfg(unix)]
#[tokio::test]
async fn a_dropped_run_leaves_the_bisection() {
    let workshop = repository().await;
    let cx = workshop.context();
    call(json!({"action": "start", "bad": "HEAD", "good": "first"}), &cx).await;
    let marks = workshop.dir().with_file_name("marks");
    let oracle = format!("echo started >> '{0}'; sleep 1; echo finished >> '{0}'", marks.display());
    let marked = || std::fs::read_to_string(&marks).unwrap_or_default();
    let started = async {
        let patience = knox_util::testing::Patience::default();
        while marked().is_empty() {
            patience.wait().await;
        }
    };
    tokio::select! {
        _ = run(&GitBisect, json!({"action": "run", "command": oracle}), &cx) => panic!("the oracle takes longer"),
        () = started => {}
    }
    for _ in 0..200 {
        if !is_bisecting(&workshop) {
            break;
        }
        sleep(Duration::from_millis(10)).await;
    }
    assert!(!is_bisecting(&workshop));
    sleep(Duration::from_millis(1100)).await;
    assert_eq!((marked().as_str(), workshop.git(&["branch", "--show-current"]).as_str()), ("started\n", "main"));
}
