// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! ORG-061, ORG-062: the queue with real rules. The tickets are put straight into `queued`, with a change that is approved and tested.

use super::*;
use crate::landing::journal::{LandingJournal, recover};
use crate::landing::revert::{OnCall, OnCallOutcome, RedTreeReport, RevertJournal};
use crate::ports::binary_token;
use crate::testing::project::{Project, at_work, mortal, seen};
use crate::testing::{PM, TestDepartment, queue_ticket, ticket};
use crate::trees::TicketTrees;
use async_trait::async_trait;
use futures::future::join_all;
#[cfg(unix)]
use knox_config::hooks::Hooks;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;

const BASE: &str = "line1\nline2\nline3\nline4\nline5\nline6\nline7\nline8\n";
const SHARED: &str = "src/shared.ts";

fn world(batch_size: usize) -> TestDepartment {
    let mut world = TestDepartment::new();
    world.department.queue.batch_size = batch_size;
    world.tree.set("package.json", Some("{}\n"));
    world.tree.set(SHARED, Some(BASE));
    world
}

impl TestDepartment {
    fn stats(&self) -> QueueStats {
        self.site(None).unwrap().queue_stats()
    }

    fn change(&self, id: &str) -> ChangeRequest {
        self.store.get(id).unwrap().unwrap()
    }

    fn checkpoint_count(&self) -> usize {
        self.tree.checkpoints.lock().len()
    }
}

fn outcomes(lands: &[Land]) -> Vec<LandOutcome> {
    lands.iter().map(|land| land.outcome).collect()
}

fn reason(land: &Land) -> &str {
    land.reason.as_deref().unwrap_or_default()
}

use LandOutcome::*;

#[tokio::test]
async fn two_edits_of_one_file_land_one_after_the_other() {
    let world = world(1);
    let edit = |from: &str, to: &str| BASE.replace(from, to);
    world.queued(ticket(1), &[(SHARED, &edit("line1", "LINE1"))]).await;
    world.queued(ticket(2), &[(SHARED, &edit("line8", "LINE8"))]).await;
    let lands = world.land_all(&[1, 2]).await;
    assert_eq!(outcomes(&lands), [Landed, Landed]);
    assert_eq!((lands[0].rebased.len(), lands[1].rebased.as_slice()), (0, [SHARED.to_string()].as_slice()));
    assert_eq!(world.tree.get(SHARED).unwrap(), BASE.replace("line1", "LINE1").replace("line8", "LINE8"));
    assert_eq!(*world.tree.verifies.lock(), [(VerifyPurpose::Integrated, Some(true)); 2]);
    assert!(world.tree.has_no_copies());
    assert_eq!((world.checkpoint_count(), world.stats().history), (2, vec!["KX-1".to_string(), "KX-2".into()]));
    assert_eq!((world.change("CR-2").oracles.len(), world.change("CR-2").state), (2, ChangeRequestState::Landed));
    let events = world.store.history(RowKind::Ticket, "KX-2").unwrap();
    let reasons: Vec<&str> = events[1..].iter().filter_map(|event| event.reason.as_deref()).collect();
    assert_eq!(reasons, ["checkpoint cp-2", "CR-2 landed at checkpoint cp-2 (rebased src/shared.ts)"]);
}

#[tokio::test]
async fn the_priority_goes_before_the_arrival() {
    let world = world(1);
    for (n, priority) in [(1, Priority::P2), (2, Priority::P3), (3, Priority::P0)] {
        world.queued(Ticket { priority, ..ticket(n) }, &[(&format!("src/{n}.ts"), "x\n")]).await;
    }
    world.land_all(&[1, 2, 3]).await;
    assert_eq!(world.stats().history, ["KX-3", "KX-1", "KX-2"]);
}

#[tokio::test]
async fn a_conflict_goes_back_to_the_author_with_both_sides() {
    let world = world(4);
    world.queued(ticket(1), &[(SHARED, &BASE.replace("line4", "MINE")), ("src/new.ts", "n\n")]).await;
    world.tree.set(SHARED, Some(&BASE.replace("line4", "THEIRS")));
    let land = world.land_one().await;
    assert_eq!((land.outcome, land.ticket.state), (Bounced, TicketState::InProgress));
    assert_eq!(reason(&land), "conflict with changes that landed on the tree: src/shared.ts");
    let output = land.output.unwrap();
    assert!(output.contains("+MINE") && output.contains("+THEIRS"), "{output}");
    // The author starts from what is on the tree, and keeps the rest of the change.
    assert_eq!(*world.trees.rebases.lock(), ["KX-1"]);
    assert!(world.trees.get("KX-1", SHARED).unwrap().contains("THEIRS"));
    assert_eq!(world.trees.get("KX-1", "src/new.ts").as_deref(), Some("n\n"));
    assert_eq!((world.tree.verdicts().len(), world.checkpoint_count()), (0, 0));
    assert_eq!(world.change("CR-1").state, ChangeRequestState::Bounced);
}

#[tokio::test]
async fn a_tree_that_moves_during_the_landing_is_integrated_again() {
    let world = world(4);
    *world.tree.on_verify.lock() = Some(Box::new(|tree, n| {
        if n == 1 {
            tree.set(SHARED, Some(&BASE.replace("line8", "USER8")));
        }
    }));
    world.queued(ticket(1), &[(SHARED, &BASE.replace("line1", "LINE1"))]).await;
    let land = world.land_one().await;
    assert_eq!((land.outcome, land.rebased), (Landed, vec![SHARED.to_string()]));
    assert_eq!(world.tree.get(SHARED).unwrap(), BASE.replace("line1", "LINE1").replace("line8", "USER8"));
    assert_eq!((world.tree.verdicts(), world.checkpoint_count(), world.trees.rebases.lock().len()), (vec![Some(true); 2], 1, 0));
}

#[tokio::test]
async fn a_tree_that_never_rests_is_given_up_at_last() {
    let world = world(4);
    *world.tree.on_verify.lock() = Some(Box::new(|tree, n| tree.set(SHARED, Some(&format!("{BASE}{n}\n")))));
    world.queued(ticket(1), &[(SHARED, &BASE.replace("line1", "LINE1"))]).await;
    let land = world.land_one().await;
    assert_eq!((land.outcome, reason(&land)), (Bounced, "src/shared.ts kept changing on the tree while landing; re-queue after review"));
    assert_eq!((world.tree.verdicts().len(), world.checkpoint_count()), (4, 0));
}

#[tokio::test]
async fn only_the_approved_head_lands() {
    let world = world(4);
    world.queued(ticket(1), &[("src/a.ts", "a\n")]).await;
    world.queued(ticket(2), &[("src/b.ts", "b\n")]).await;
    world.trees.set("KX-1", "src/sneaky.ts", Some("x\n"));
    // ORG-102: the patch was edited after the approval.
    let path = world.change("CR-2").patch_path.unwrap();
    fs::write(&path, fs::read_to_string(&path).unwrap() + "+injected\n").unwrap();
    let lands = world.land_all(&[1, 2]).await;
    assert_eq!(outcomes(&lands), [Bounced, NotStarted]);
    assert_eq!(reason(&lands[0]), "the ticket worktree no longer matches the approved head of CR-1; re-submit it for review");
    assert_eq!(reason(&lands[1]), "CR-2 patch is missing or does not match the approved hash");
    assert_eq!((world.tree.files.lock().len(), world.checkpoint_count()), (2, 0));
    assert_eq!(world.ticket("KX-2").unwrap().state, TicketState::Queued);
}

#[tokio::test]
async fn a_batch_lands_with_one_verification() {
    let world = world(4);
    for n in 1..=3 {
        world.queued(ticket(n), &[(&format!("src/f{n}.ts"), &format!("{n}\n"))]).await;
    }
    let lands = world.land_all(&[1, 2, 3]).await;
    assert_eq!(outcomes(&lands), [Landed; 3]);
    assert_eq!(lands[0].batch, ["KX-1", "KX-2", "KX-3"]);
    let stats = world.stats();
    assert_eq!((stats.verifies, stats.bisect_probes, stats.landed_batches), (1, 0, vec![3]));
    let checkpoints = world.tree.checkpoints.lock().clone();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].description, "Knox Department: land CR-1, CR-2, CR-3 (KX-1, KX-2, KX-3)");
    assert_eq!(checkpoints[0].tags, ["ticket:KX-1", "cr:CR-1", "ticket:KX-2", "cr:CR-2", "ticket:KX-3", "cr:CR-3"]);
    assert_eq!([1, 2, 3].map(|n| world.tree.get(&format!("src/f{n}.ts")).unwrap()), ["1\n", "2\n", "3\n"]);
    let last = world.store.history(RowKind::Ticket, "KX-2").unwrap().pop().unwrap();
    assert_eq!(last.reason.as_deref(), Some("CR-2 landed at checkpoint cp-1 in batch KX-1, KX-2, KX-3"));
    // ORG-183: each has its record, and what it owes is done.
    let records = world.site(None).unwrap().landings().all();
    let done = records.iter().map(|record| record.work.as_ref().unwrap().steps.indexed);
    assert_eq!(done.collect::<Vec<_>>(), [Some(true); 3]);
    assert!(LandingJournal::read(&world.store, None).is_none());
}

#[tokio::test]
async fn a_red_batch_is_bisected() {
    let world = world(4);
    world.tree.is_red_with("src/bad.ts");
    for (n, path) in [(1, "src/f1.ts"), (2, "src/f2.ts"), (3, "src/bad.ts"), (4, "src/f4.ts")] {
        world.queued(ticket(n), &[(path, &format!("{n}\n"))]).await;
    }
    let lands = world.land_all(&[1, 2, 3, 4]).await;
    assert_eq!(outcomes(&lands), [Landed, Landed, Bounced, Landed]);
    assert_eq!((reason(&lands[2]), lands[2].output.as_deref()), ("the integrated tree is red (on top of KX-1, KX-2)", Some("1 failing")));
    // All four, the first two, the first three; then KX-4 alone.
    assert_eq!(world.tree.verdicts(), [false, true, false, true].map(Some));
    let stats = world.stats();
    assert_eq!((stats.verifies, stats.bisect_probes, stats.landed_batches), (4, 2, vec![2, 1]));
    assert_eq!((lands[0].batch.len(), lands[3].batch.as_slice()), (2, ["KX-4".to_string()].as_slice()));
    assert_eq!((world.tree.get("src/bad.ts"), world.tree.get("src/f4.ts").as_deref()), (None, Some("4\n")));
    // The culprit starts from the tree with the others on it, and only its own file is its change.
    assert_eq!((world.trees.rebases.lock().clone(), world.trees.get("KX-3", "src/f1.ts").as_deref()), (vec!["KX-3".to_string()], Some("1\n")));
    let tree = world.trees.open(&world.ticket("KX-3").unwrap()).await.unwrap();
    assert_eq!(world.trees.capture(&tree).await.unwrap().files, ["src/bad.ts"]);
    assert_eq!(stats.history, ["KX-1", "KX-2", "KX-3", "KX-4"]);
}

#[tokio::test]
async fn a_conflict_inside_a_batch_waits_for_the_first_to_land() {
    let world = world(4);
    world.queued(ticket(1), &[(SHARED, &BASE.replace("line4", "FIRST"))]).await;
    world.queued(ticket(2), &[(SHARED, &BASE.replace("line4", "SECOND"))]).await;
    let lands = world.land_all(&[1, 2]).await;
    assert_eq!((outcomes(&lands), lands[0].batch.len()), (vec![Landed, Bounced], 1));
    assert!(reason(&lands[1]).starts_with("conflict with changes") && world.tree.get(SHARED).unwrap().contains("FIRST"));
}

#[tokio::test]
async fn a_ticket_behind_culprits_is_tried_alone_at_last() {
    let world = world(4);
    world.tree.is_red_with("src/bad.ts");
    world.queued(ticket(1), &[("src/bad.ts", "boom\n")]).await;
    world.queued(ticket(2), &[("src/f2.ts", "2\n")]).await;
    let lands = world.land_all(&[1, 2]).await;
    assert_eq!((outcomes(&lands), reason(&lands[0])), (vec![Bounced, Landed], "the integrated tree is red"));
    let queue = Queue::default();
    let entry = |n: u64, retries| Entry {
        department: world.department.clone(),
        repo: None,
        lander: world.tree.clone(),
        ticket_id: format!("KX-{n}"),
        rank: (Priority::P2, n),
        retries,
        is_risky: false,
        answer: oneshot::channel().0,
    };
    // Those that nobody waits for are not picked at all.
    queue.0.lock().entries = vec![entry(1, 0)];
    assert!(queue.pick().is_none());
    let (mut waiting, mut picked) = (Vec::new(), Vec::new());
    for (n, retries) in [(3, 0), (1, 2), (2, 0)] {
        let (answer, waits) = oneshot::channel();
        waiting.push(waits);
        queue.0.lock().entries.push(Entry { answer, ..entry(n, retries) });
    }
    while let Some(batch) = queue.pick() {
        picked.push(batch.into_iter().map(|entry| entry.ticket_id).collect::<Vec<_>>());
    }
    assert_eq!(picked, [vec!["KX-1".to_string()], vec!["KX-2".into(), "KX-3".into()]]);
}

/// ORG-104.
#[cfg(unix)]
#[tokio::test]
async fn a_hook_can_stop_a_landing() {
    let mut world = world(4);
    let hooks = Arc::new(Hooks::parse(&json!({"PreLand": [{"command": "echo 'license scan failed' >&2; exit 2"}]}), None));
    world.department.hooks = Some(Arc::new(move || Box::pin(std::future::ready(Some(hooks.clone())))));
    world.queued(ticket(1), &[("src/a.ts", "a\n")]).await;
    let land = world.land_one().await;
    assert_eq!(land.outcome, Bounced);
    assert!(reason(&land).starts_with("PreLand hook denied the land: license scan failed ("), "{}", reason(&land));
    assert_eq!((world.tree.verdicts().len(), world.tree.get("src/a.ts")), (0, None));
}

/// ORG-102: even when it is approved and in the scope.
#[tokio::test]
async fn what_steers_the_agents_never_lands() {
    let world = world(4);
    let anywhere = Ticket { scope: vec!["**".into()], ..ticket(1) };
    world.queued(anywhere, &[("src/a.ts", "a\n"), (".knoxcoder/org/org.yaml", "version: 1\n")]).await;
    let land = world.land_one().await;
    assert_eq!((land.outcome, reason(&land)), (Bounced, "CR-1 changes .knoxcoder/org/org.yaml, which only the CEO may change; remove it from the change"));
    assert_eq!((world.tree.files.lock().len(), world.tree.verdicts().len()), (2, 0));
}

struct Sre(Mutex<Vec<RedTreeReport>>);

#[async_trait]
impl OnCall for Sre {
    async fn respond(&self, site: &Site<'_>, report: RedTreeReport) -> Result<OnCallResult> {
        // The rows of the landing are there, and its journal is gone.
        assert!(LandingJournal::read(&site.store, site.repo).is_none() && site.landings().all().len() == 1);
        self.0.lock().push(report);
        Ok(OnCallResult { incident: None, outcome: OnCallOutcome::Inconclusive, culprit: None, fix_ticket: None, probes: 1, reason: None })
    }

    async fn finish_revert(&self, _site: &Site<'_>, _journal: &RevertJournal) -> Result<()> {
        Ok(())
    }
}

/// ORG-113: a change of L3 lands alone, after all tests, and the tree of the user is verified afterwards.
#[tokio::test]
async fn a_risky_change_gets_every_check() {
    let mut world = world(4);
    let sre = Arc::new(Sre(Mutex::default()));
    world.department.on_call = Some(sre.clone());
    let risky = |n| Ticket { risk: RiskLevel::L3, ..ticket(n) };
    world.queued(risky(1), &[("src/a.ts", "a\n")]).await;
    let is_user = |target: &VerifyTarget| target.root.ends_with("user");
    for (check, expected) in [
        (
            Box::new(|_: &_, target: &VerifyTarget| (target.purpose != VerifyPurpose::Tests).then_some(true)) as Box<_>,
            "1 passing\n\nCanary (full tests): not verified. no answer",
        ),
        (
            Box::new(|_: &_, target: &VerifyTarget| Some(target.purpose != VerifyPurpose::Tests)) as Box<dyn Fn(&_, &VerifyTarget) -> _ + Send + Sync>,
            "Canary (full tests) red:\n1 failing",
        ),
    ] {
        *world.tree.check.lock() = Some(check);
        let land = world.land_one().await;
        assert_eq!((land.outcome, land.output.as_deref()), (Bounced, Some(expected)), "{land:?}");
        world.store.put(&Ticket { state: TicketState::Queued, ..land.ticket }, PM).unwrap();
        world.store.put(&ChangeRequest { state: ChangeRequestState::Open, ..world.change("CR-1") }, PM).unwrap();
    }
    *world.tree.check.lock() = Some(Box::new(move |_, target| Some(!is_user(target))));
    let land = world.land_one().await;
    assert_eq!((land.outcome, land.oracles.iter().map(|oracle| oracle.passed).collect::<Vec<_>>()), (Landed, vec![true, true, false]), "{land:?}");
    assert_eq!(land.incident.unwrap().outcome, OnCallOutcome::Inconclusive);
    assert_eq!(sre.0.lock()[0].trigger, "the user's tree is red after landing KX-1 (npm test)");
    let record = world.site(None).unwrap().landings().all().remove(0);
    assert_eq!(record.post_land.map(|check| check.passed), Some(false));
    let stats = world.stats();
    assert_eq!((stats.canaries, stats.post_land_verifies), (3, 1));
}

/// ORG-163, and a landing that the rules refuse.
#[tokio::test]
async fn nothing_lands_over_work_that_is_not_settled() {
    let world = world(4);
    world.queued(ticket(1), &[("src/a.ts", "a\n")]).await;
    let journal = json!({"version": 1, "checkpointId": "cp-0", "at": 1, "ticketId": "KX-9", "crId": "CR-9", "files": [],
        "cause": {"kind": "linked", "ids": [], "culprit": "KX-9", "reason": "r"}});
    serde_json::from_value::<RevertJournal>(journal).unwrap().write(&world.store, None).unwrap();
    let land = world.land_one().await;
    assert_eq!((land.outcome, reason(&land)), (NotStarted, "an interrupted revert is not settled yet; not landing over it"));
    RevertJournal::clear(&world.store, None).unwrap();
    world.store.remove(RowKind::Review, "RV-1", PM).unwrap();
    let land = world.land_one().await;
    assert_eq!((land.outcome, world.checkpoint_count(), world.ticket("KX-1").unwrap().state), (NotStarted, 0, TicketState::Queued), "{land:?}");
}

#[tokio::test]
async fn a_full_disk_leaves_the_tree_as_it_was() {
    let world = world(4);
    world.queued(ticket(1), &[("src/a.ts", "a\n")]).await;
    world.tree.is_full.store(true, Ordering::Relaxed);
    let land = world.land_one().await;
    assert_eq!((land.outcome, land.checkpoint_id.as_deref()), (Bounced, Some("cp-1")));
    assert_eq!(reason(&land), "could not write the change to the tree (disk full); restored checkpoint cp-1");
    assert_eq!((world.tree.files.lock().len(), world.tree.restores.lock().len()), (2, 1));
    assert!(LandingJournal::read(&world.store, None).is_none());
}

// On real files

const PNG: [u8; 6] = [0x89, 0x50, 0, 1, 0xff, 0xfe];
const NEXT: [u8; 6] = [0x89, 0x50, 0, 2, 0xff, 0xfd];

/// ORG-189: what text cannot carry.
#[tokio::test]
async fn bytes_modes_additions_and_deletions_land_exactly() {
    let project = Project::plain(&[("src/greet.js", "hi\n"), ("run.sh", "#!/bin/sh\n")]).await;
    project.write("i.png", PNG);
    project.write("gone.bin", PNG);
    let department = at_work(&project, TreeSource::Checkpoint, Arc::new(project.lander(TreeSource::Checkpoint)));
    let edit = |tree: &TicketTree| {
        fs::write(tree.path.join("i.png"), NEXT).unwrap();
        fs::remove_file(tree.path.join("gone.bin")).unwrap();
        fs::write(tree.path.join("new.bin"), PNG).unwrap();
        fs::write(tree.path.join("src/greet.js"), "hi\nmore\n").unwrap();
        #[cfg(unix)]
        fs::set_permissions(tree.path.join("run.sh"), std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    };
    queue_ticket(&department, ticket(1), edit).await;
    project.write("user.txt", "mine");
    let land = department.site(None).unwrap().land("KX-1").await.unwrap();
    assert_eq!(land.outcome, Landed, "{land:?}");
    let expected: [(&str, &[u8]); 5] =
        [("i.png", &NEXT), ("new.bin", &PNG), ("run.sh", b"#!/bin/sh\n"), ("src/greet.js", b"hi\nmore\n"), ("user.txt", b"mine")];
    assert_eq!(project.files(), expected.map(|(path, bytes)| (path.to_string(), bytes.to_vec())));
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(project.root().join("run.sh")).unwrap().permissions()) & 0o777, 0o755);
}

#[tokio::test]
async fn a_binary_file_that_the_user_changed_is_theirs() {
    let project = Project::plain(&[]).await;
    project.write("i.png", PNG);
    let department = at_work(&project, TreeSource::Checkpoint, Arc::new(project.lander(TreeSource::Checkpoint)));
    queue_ticket(&department, ticket(1), |tree| fs::write(tree.path.join("i.png"), NEXT).unwrap()).await;
    // As text that is not UTF-8, it reads like the old one.
    let mine = [0x89, 0x50, 0, 1, 0xfc, 0xfe];
    assert_eq!(String::from_utf8_lossy(&mine), String::from_utf8_lossy(&PNG));
    project.write("i.png", mine);
    let site = department.site(None).unwrap();
    let land = site.land("KX-1").await.unwrap();
    assert_eq!((land.outcome, land.conflicts[0].path.as_str()), (Bounced, "i.png"));
    assert_eq!(project.files(), [("i.png".to_string(), mine.to_vec())]);
    // The author goes on with the bytes of the user.
    let tree = site.ports.trees.open(&department.ticket("KX-1").unwrap()).await.unwrap();
    assert_eq!(fs::read(tree.path.join("i.png")).unwrap(), mine);
}

/// Contract I-5: wherever the process dies, the next start finds or makes a tree with all of a landing or with nothing of it, and the rows
/// say the same.
async fn dies_at_every_step(edits: &[fn(&Path)], paths: &[&str], after: &[Option<String>], is_full: bool) {
    let (mut whole, mut nothing) = (0, 0);
    for at in 1.. {
        let project = Project::plain(&[("a.txt", "a\n"), ("b.txt", "b\n"), ("open.txt", "saved\n"), ("gone.txt", "g\n")]).await;
        project.write("i.png", PNG);
        project.edit("open.txt", "saved\nnot saved\n");
        let before = seen(&project, paths).await;
        let (department, death) = mortal(&project, TreeSource::Checkpoint, is_full);
        for (n, edit) in (1..).zip(edits) {
            queue_ticket(&department, ticket(n), |tree| edit(&tree.path)).await;
        }
        let ids: Vec<String> = (1..=edits.len()).map(|n| format!("KX-{n}")).collect();
        death.0.store(at, Ordering::Relaxed);
        let site = department.site(None).unwrap();
        let lands = join_all(ids.iter().map(|id| site.land(id))).await;
        let is_dead = death.0.load(Ordering::Relaxed) == 0;
        assert_eq!(lands.iter().any(Result::is_err), is_dead, "step {at}: {lands:?}");
        department.store.close();
        // Its recovery dies, too.
        let (department, death) = mortal(&project, TreeSource::Checkpoint, false);
        death.0.store(at % 7 + 1, Ordering::Relaxed);
        let store = department.store.clone();
        tokio::spawn(async move { recover(&department).await }).await.ok();
        store.close();

        let department = at_work(&project, TreeSource::Checkpoint, Arc::new(project.lander(TreeSource::Checkpoint)));
        let recovered = recover(&department).await.unwrap();
        let now = seen(&project, paths).await;
        let is_landed = now == after;
        assert!(is_landed || now == before, "step {at}: {now:?} after {recovered:?}");
        assert!(LandingJournal::read(&department.store, None).is_none());
        assert_eq!(department.site(None).unwrap().landings().all().len(), if is_landed { ids.len() } else { 0 }, "step {at}");
        for id in &ids {
            let (ticket, change) = (department.ticket(id).unwrap(), current_change_request(&department.store, id).unwrap().unwrap());
            let expected: &[_] = match is_landed {
                true => &[(TicketState::Landed, ChangeRequestState::Landed)],
                // It died before the change went back, or in between.
                false => &[(TicketState::Queued, ChangeRequestState::Open), (TicketState::InProgress, ChangeRequestState::Bounced)],
            };
            assert!(expected.contains(&(ticket.state, change.state)), "step {at}: {id} {} {}", ticket.state, change.state);
        }
        // Nothing lies around.
        let names: Vec<String> = project.files().into_iter().map(|(path, _)| path).collect();
        assert!(names.iter().all(|name| paths.contains(&name.as_str())), "step {at}: {names:?}");
        if !is_dead {
            assert_eq!(is_landed, !is_full);
            break;
        }
        if is_landed {
            whole += 1
        } else {
            nothing += 1
        }
        // What is still approved lands the next time.
        let site = department.site(None).unwrap();
        for id in &ids {
            if !is_full && department.ticket(id).unwrap().state == TicketState::Queued {
                assert_eq!(site.land(id).await.unwrap().outcome, Landed, "step {at}");
            }
        }
        department.store.close();
    }
    assert!(nothing > 5 && (is_full || whole > 2), "{whole} {nothing}");
}

const PATHS: [&str; 6] = ["a.txt", "b.txt", "gone.txt", "i.png", "new.txt", "open.txt"];

fn texts(texts: [Option<&str>; 6]) -> Vec<Option<String>> {
    texts.into_iter().map(|text| text.map(str::to_string)).collect()
}

fn write(root: &Path, files: &[(&str, &[u8])]) {
    files.iter().for_each(|(path, bytes)| fs::write(root.join(path), bytes).unwrap());
}

#[tokio::test]
async fn a_batch_lands_whole_or_not_at_all() {
    let edits: [fn(&Path); 2] = [
        |root| write(root, &[("a.txt", b"a1\n"), ("open.txt", b"new\nsaved\nnot saved\n")]),
        |root| {
            write(root, &[("b.txt", b"b2\n"), ("new.txt", b"n2\n")]);
            fs::remove_file(root.join("gone.txt")).unwrap();
        },
    ];
    let image = binary_token(&knox_util::crypto::sha256_hex(PNG));
    let after = texts([Some("a1\n"), Some("b2\n"), None, Some(&image), Some("n2\n"), Some("new\nsaved\nnot saved\n")]);
    dies_at_every_step(&edits, &PATHS, &after, false).await;
    dies_at_every_step(&edits, &PATHS, &after, true).await;
}

#[tokio::test]
async fn a_binary_change_lands_whole_or_not_at_all() {
    let edits: [fn(&Path); 1] = [|root| {
        write(root, &[("a.txt", b"a1\n"), ("i.png", &NEXT), ("new.txt", &PNG)]);
        fs::remove_file(root.join("gone.txt")).unwrap();
    }];
    let [old, new] = [PNG, NEXT].map(|bytes| binary_token(&knox_util::crypto::sha256_hex(bytes)));
    let after = texts([Some("a1\n"), Some("b\n"), None, Some(&new), Some(&old), Some("saved\nnot saved\n")]);
    dies_at_every_step(&edits, &PATHS, &after, false).await;
    dies_at_every_step(&edits, &PATHS, &after, true).await;
}
