// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! ORG-141 and ORG-163: a linked pair in two repos. KX-1 is in the primary repo, KX-2 in `web`.

use super::*;
use crate::landing::recovery::Outcome;
use crate::queue::PostLandVerify;
use crate::testing::{MemoryTrees, PM, TestDepartment, UserTree, epic, queue_ticket, strings, ticket};
use std::sync::atomic::Ordering;

struct Pair {
    world: TestDepartment,
    web: Arc<UserTree>,
    web_trees: Arc<MemoryTrees>,
}

fn linked(n: i64, to: &str, repo: Option<&str>) -> Ticket {
    Ticket { linked: Some(strings(&[to])), repo: repo.map(str::to_string), epic_id: Some("EP-1".into()), estimate: Some(2), ..ticket(n) }
}

impl Pair {
    /// Both are queued; the first adds a file to `src/api.ts`, the second edits `src/client.ts`.
    async fn new() -> Self {
        let mut world = TestDepartment::new();
        let (web, web_trees) = world.add_repo("web");
        world.store.put(&epic(1), PM).unwrap();
        world.tree.set("src/api.ts", Some("stub\n"));
        web.set("src/client.ts", Some("old\n"));
        let pair = Self { world, web, web_trees };
        pair.world.queued(linked(1, "KX-2", None), &[("src/api.ts", "greet\n")]).await;
        let client = |_: &_| pair.web_trees.set("KX-2", "src/client.ts", Some("greeting\n"));
        queue_ticket(&pair.world, linked(2, "KX-1", Some("web")), client).await;
        pair
    }

    fn state(&self, id: &str) -> TicketState {
        self.world.ticket(id).unwrap().state
    }

    fn files(&self) -> [String; 2] {
        [self.world.tree.get("src/api.ts").unwrap(), self.web.get("src/client.ts").unwrap()]
    }

    /// The user edits the client between the check of the pair and its landing.
    fn edit_client_after_the_check(&self) {
        *self.web.on_verify.lock() = Some(Box::new(|web, _| web.set("src/client.ts", Some("mine\n"))));
    }

    fn incidents(&self) -> Vec<Incident> {
        self.world.store.all().unwrap()
    }
}

#[tokio::test]
async fn a_pair_lands_together() {
    let pair = Pair::new().await;
    let store = &pair.world.store;
    // It waits for a partner that is not ready.
    let partner = pair.world.ticket("KX-2").unwrap();
    store.put(&Ticket { state: TicketState::Qa, ..partner.clone() }, PM).unwrap();
    assert_eq!(pair.world.land_linked("KX-1").await.unwrap(), LinkedLand::Waiting(strings(&["KX-2"])));
    store.put(&partner, PM).unwrap();
    // Both lanes arrive.
    let (first, second) = tokio::join!(pair.world.land_linked("KX-1"), pair.world.land_linked("KX-2"));
    let LinkedLand::Landed { members, lands } = first.unwrap() else { panic!() };
    assert_eq!((members, lands.len()), (strings(&["KX-1", "KX-2"]), 2));
    assert_eq!(second.unwrap(), LinkedLand::Landed { members: strings(&["KX-2"]), lands: IndexMap::new() });
    assert_eq!(pair.files(), ["greet\n", "greeting\n"]);
    let history = |repo| pair.world.site(repo).unwrap().queue_stats().history;
    assert_eq!((history(None), history(Some("web"))), (strings(&["KX-1"]), strings(&["KX-2"])));
    assert_eq!(*pair.world.tree.queue_trees.lock(), ["linked-KX-1", "CR-1"]);
    store.put(&ticket(5), PM).unwrap();
    assert_eq!(pair.world.land_linked("KX-5").await.unwrap(), LinkedLand::NotLinked);
}

#[tokio::test]
async fn nothing_lands_unless_all_of_them_are_green() {
    for (is_red, expected) in
        [(true, "web is red with it: 1 failing"), (false, "does not apply on web (conflict: src/client.ts: conflicting edits near line 1)")]
    {
        let pair = Pair::new().await;
        if is_red {
            *pair.web.check.lock() = Some(Box::new(|_, _| Some(false)))
        } else {
            pair.web.set("src/client.ts", Some("mine\n"))
        }
        let LinkedLand::Bounced { culprit, reason, reverted, incident_id, .. } = pair.world.land_linked("KX-2").await.unwrap() else { panic!() };
        assert_eq!((culprit.as_str(), reason.as_str(), reverted.len(), incident_id), ("KX-2", expected, 0, None));
        assert_eq!((pair.state("KX-1"), pair.state("KX-2")), (TicketState::Queued, TicketState::InProgress));
        assert_eq!(pair.files()[0], "stub\n");
        let reason = pair.world.store.history(RowKind::Ticket, "KX-2").unwrap().pop().unwrap().reason.unwrap();
        assert_eq!(reason, format!("linked landing pre-check (KX-1 + KX-2): {expected}"));
    }
    let pair = Pair::new().await;
    let change: ChangeRequest = pair.world.store.get("CR-2").unwrap().unwrap();
    std::fs::remove_file(change.patch_path.unwrap()).unwrap();
    let LinkedLand::Bounced { reason, .. } = pair.world.land_linked("KX-1").await.unwrap() else { panic!() };
    assert_eq!((reason.as_str(), pair.files()[0].as_str()), ("patch missing", "stub\n"));
}

#[tokio::test]
async fn a_half_that_landed_is_taken_back_and_done_again() {
    let pair = Pair::new().await;
    pair.edit_client_after_the_check();
    let LinkedLand::Bounced { culprit, reason, reverted, incident_id, .. } = pair.world.land_linked("KX-1").await.unwrap() else { panic!() };
    assert_eq!((culprit.as_str(), reverted, incident_id.as_deref()), ("KX-2", strings(&["KX-1"]), Some("IN-1")));
    assert_eq!(reason, "conflict with changes that landed on the tree: src/client.ts");
    assert_eq!(pair.files(), ["stub\n", "mine\n"]);
    let incident = pair.incidents().remove(0);
    assert_eq!((incident.state, incident.suspects, incident.culprit.as_deref()), (IncidentState::Mitigated, strings(&["KX-1", "KX-2"]), Some("KX-1")));
    assert_eq!(incident.revert_checkpoint_id.as_deref(), Some("cp-2"));
    assert_eq!(incident.timeline[0].summary, "KX-1 (primary): reverted at checkpoint cp-2");
    assert_eq!(pair.state("KX-1"), TicketState::Cancelled);
    // Its work is a new ticket, in its place.
    let redo = pair.world.store.all::<Ticket>().unwrap().into_iter().find(|ticket| ticket.title.starts_with("Redo")).unwrap();
    assert_eq!((redo.title.as_str(), redo.linked.as_ref()), ("Redo: Ticket 1", Some(&strings(&["KX-2"]))));
    assert_eq!(redo.state, TicketState::Ready);
    assert_eq!(pair.world.ticket("KX-2").unwrap().linked, Some(vec![redo.id.clone()]));
    let record = pair.world.site(None).unwrap().landings().all().remove(0);
    assert_eq!(record.work.unwrap().status, crate::landing::LandingStatus::Reverted);
    assert!(!RevertJournal::exists(&pair.world.store, None));
    // Its partner waits for it.
    let partner = pair.world.ticket("KX-2").unwrap();
    pair.world.store.put(&Ticket { state: TicketState::Queued, ..partner }, PM).unwrap();
    assert_eq!(pair.world.land_linked("KX-2").await.unwrap(), LinkedLand::Waiting(vec![redo.id.clone()]));

    // The process died before the journal was deleted: no row is written twice.
    let journal = RevertJournal {
        version: 1,
        checkpoint_id: "cp-2".into(),
        at: 1,
        ticket_id: "KX-1".into(),
        cr_id: record.cr_id,
        cause: RevertCause::Linked { ids: strings(&["KX-1", "KX-2"]), culprit: "KX-2".into(), reason },
        files: Vec::new(),
    };
    journal.write(&pair.world.store, None).unwrap();
    let count = || (pair.incidents().len(), pair.world.store.all::<Ticket>().unwrap().len());
    let before = count();
    let recovered = pair.world.recover_reverts().await.unwrap();
    assert_eq!((recovered.len(), recovered[0].outcome, recovered[0].reason.as_str()), (1, Outcome::Finished, "the records were completed"));
    assert_eq!((count(), RevertJournal::exists(&pair.world.store, None)), (before, false));
}

#[tokio::test]
async fn what_cannot_be_taken_back_is_said() {
    for (is_full, problem) in
        [(true, "could not write the revert (disk full); restored checkpoint cp-2"), (false, "cannot undo: CR-1: src/api.ts: conflicting edits near line 1")]
    {
        let mut pair = Pair::new().await;
        pair.world.department.queue.post_land_verify = PostLandVerify::Always;
        pair.edit_client_after_the_check();
        // After the check of the pair and that of the queue comes the one of the landing.
        *pair.world.tree.on_verify.lock() = Some(Box::new(move |tree, n| match n {
            3 if is_full => tree.is_full.store(true, Ordering::Relaxed),
            3 => tree.set("src/api.ts", Some("mine\n")),
            _ => {}
        }));
        let LinkedLand::Bounced { reverted, incident_id, .. } = pair.world.land_linked("KX-1").await.unwrap() else { panic!() };
        assert_eq!((reverted.len(), incident_id.as_deref()), (0, Some("IN-1")));
        let incident = pair.incidents().remove(0);
        assert_eq!((incident.state, incident.revert_checkpoint_id), (IncidentState::Open, None));
        assert_eq!(incident.timeline[0].summary, format!("KX-1 (primary): not reverted: {problem}"));
        assert_eq!(pair.files()[0], if is_full { "greet\n" } else { "mine\n" });
        assert_eq!((pair.state("KX-1"), RevertJournal::exists(&pair.world.store, None)), (TicketState::Landed, false));
    }
}
