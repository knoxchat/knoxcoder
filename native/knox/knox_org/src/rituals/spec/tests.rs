// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::charter::CharterSet;
use crate::crew::Workspace;
use crate::org_files::OrgFiles;
use crate::session::{SeatRequest, SeatRunner, SeatSession, Stopped};
use crate::testing::replay::Replay;
use crate::testing::{strings, ticket};
use async_trait::async_trait;
use knox_types::CancellationToken;
use knox_util::testing::TempDir;
use std::sync::Arc;

const PRD: &str = "# Greeter

A tiny greeting library for the CLI.

## Requirements
- R1: `greet(name)` returns \"Hello, <name>!\"
- shout(name) returns the greeting in upper case

## Interfaces
- src/greet.ts: export function greet(name: string): string

## Non-goals
- translations

## Success criteria
- the test suite passes
";

#[test]
fn a_prd_has_numbered_requirements() {
    let prd = Prd::parse(PRD).unwrap();
    let expected = Prd {
        title: "Greeter".into(),
        requirements: strings(&["`greet(name)` returns \"Hello, <name>!\"", "shout(name) returns the greeting in upper case"]),
        interfaces: strings(&["src/greet.ts: export function greet(name: string): string"]),
        non_goals: strings(&["translations"]),
        success: strings(&["the test suite passes"]),
    };
    assert_eq!(prd, expected);
    let with =
        |title: &str, description: &str, scope: &str| Ticket { title: title.into(), description: description.into(), scope: strings(&[scope]), ..ticket(1) };
    let greet = with("R1 greet", "R10 is not R1x", "src/greet.ts");
    assert_eq!(prd.cited_by(&greet), [0]);
    for (ticket, touches) in [(greet, true), (with("x", "R1", "src/shout.ts"), false), (with("x", "", "src/**"), true), (with("use greet", "", "a"), true)] {
        assert_eq!(prd.is_touched_by(&ticket), touches, "{ticket:?}");
    }
    for (text, problem) in [("no title", "a PRD starts with a `# Title` heading"), ("# T\n\n## Notes\n- x", "no requirements found")] {
        assert!(Prd::parse(text).unwrap_err().to_string().starts_with(problem));
    }
    let fenced = Prd::parse("# T\r\n## Features\r\n1. [x] a\r\n## API requirements\r\n- `fn b()` c\r\n```rust\r\n  struct D;\r\n\r\n```\r\n").unwrap();
    assert_eq!((fenced.requirements, fenced.interfaces), (strings(&["a"]), strings(&["fn b() c", "struct D;"])));
}

/// ORG-147: from the PRD over a design, its contract, tickets, tests and docs to a release.
#[tokio::test]
async fn prds_of_the_evaluation() {
    for (name, plans, line) in [
        ("spec_whole", 1, "2/2 requirements done, 0 without a ticket."),
        ("spec_shared", 1, "2/2 requirements done, 0 without a ticket."),
        ("spec_missed", 2, "- R2 shout(name) returns the greeting in upper case — NO TICKET"),
    ] {
        println!("{name}");
        let mut replay = Replay::new(name);
        let folder = TempDir::new("org-spec");
        if name == "spec_whole" {
            std::fs::write(folder.path().join("package.json"), "{\"name\":\"greeter\",\"version\":\"0.1.0\"}\n").unwrap();
            let files = OrgFiles::new(folder.path().to_path_buf());
            replay.crew.workspace = Some(Workspace { dir: folder.path().to_path_buf(), files, charters: CharterSet::builtin() });
        }
        assert_eq!(replay.message(), PRD);
        let built = replay.run_spec(PRD, &Prd::parse(PRD).unwrap(), &RunOptions::default()).await.unwrap();
        assert_eq!((built.plans.len(), built.trace.contracts.len(), built.trace.release.is_some()), (plans, 1, name == "spec_whole"), "{:?}", built.trace);
        assert!(built.memo.body.contains(line), "{}", built.memo.body);
        replay.check();
    }
}

/// The user stops the run while an engineer works.
struct Stopping {
    seats: Arc<dyn SeatRunner>,
    cancel: CancellationToken,
}

#[async_trait]
impl SeatRunner for Stopping {
    async fn run(&self, request: SeatRequest) -> Result<SeatSession> {
        if request.tree.is_some() {
            self.cancel.cancel();
            return Err(Stopped.into());
        }
        self.seats.run(request).await
    }
}

#[tokio::test]
async fn a_stopped_run_still_says_how_far_it_came() {
    let mut replay = Replay::new("spec_shared");
    replay.crew.seats = Arc::new(Stopping { seats: Arc::clone(&replay.crew.seats), cancel: replay.crew.cancel.clone() });
    let error = replay.run_spec(PRD, &Prd::parse(PRD).unwrap(), &RunOptions::default()).await.unwrap_err();
    assert!(error.is::<Stopped>(), "{error:#}");
    let memos: Vec<Memo> = replay.store.all().unwrap();
    let spec = memos.iter().find(|memo| memo.subject.starts_with("Spec: ")).expect("the memo");
    assert!(spec.body.contains("0/2 requirements done, 0 without a ticket."), "{}", spec.body);
}
