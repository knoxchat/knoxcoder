// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! ORG-195, on real files with both kinds of trees.

use super::*;
use crate::landing::recovery::Outcome;
use crate::ports::VerifyTarget;
use crate::queue::Land;
use crate::testing::project::{Project, at_work, mortal};
use crate::testing::{PM, UserTree, epic, queue_ticket, ticket};
use std::fs;
use std::sync::Arc;
use std::sync::atomic::Ordering;

const FILE: &str = "src/a.js";
const BASE: &str = "1\n2\n3\n4\n5\n6\n7\n8\n";
const BOTH: &str = "ONE\n2\n3\nFOUR\n5\n6\n7\n8\n";

async fn land(department: &Department, n: i64, files: &[(&str, &str)]) -> Land {
    let ticket = Ticket { epic_id: Some("EP-1".into()), ..ticket(n) };
    queue_ticket(department, ticket, |tree| files.iter().for_each(|(path, text)| fs::write(tree.path.join(path), text).unwrap())).await;
    department.site(None).unwrap().land(&format!("KX-{n}")).await.unwrap()
}

/// Two landings of one epic, in one file and a new one.
async fn land_two(department: &Department) {
    department.store.put(&epic(1), PM).unwrap();
    assert!(land(department, 1, &[(FILE, "ONE\n2\n3\n4\n5\n6\n7\n8\n")]).await.is_landed());
    assert!(land(department, 2, &[(FILE, BOTH), ("src/new.js", "new\n")]).await.is_landed());
}

async fn project(source: TreeSource) -> (Project, Department) {
    let project = Project::repo(&[(FILE, BASE)]).await;
    let department = at_work(&project, source, Arc::new(project.lander(source)));
    land_two(&department).await;
    (project, department)
}

fn states(department: &Department) -> Vec<TicketState> {
    department.store.all::<Ticket>().unwrap().into_iter().map(|ticket| ticket.state).collect()
}

#[tokio::test]
async fn every_landing_goes_and_later_edits_stay() {
    for source in [TreeSource::Git, TreeSource::Checkpoint] {
        let (project, department) = project(source).await;
        project.write(FILE, BOTH.replace('8', "MINE"));
        let undone = department.undo_epic("EP-1").await.unwrap();
        assert_eq!((undone.problem.as_deref(), undone.reverted.as_slice()), (None, ["KX-1".to_string(), "KX-2".into()].as_slice()));
        assert_eq!((project.read(FILE).unwrap(), project.read("src/new.js")), (BASE.replace('8', "MINE"), None));
        assert_eq!(states(&department), [TicketState::Cancelled; 2]);
        assert_eq!(department.store.get::<Epic>("EP-1").unwrap().unwrap().state, EpicState::Cancelled);
        let incidents: Vec<Incident> = department.store.all().unwrap();
        let mut rows: Vec<_> =
            incidents.iter().map(|incident| (incident.culprit.as_deref().unwrap(), incident.state, incident.revert_checkpoint_id.as_ref())).collect();
        rows.sort_by_key(|row| row.0);
        let checkpoint = undone.checkpoints.first();
        assert_eq!(rows, [("KX-1", IncidentState::Resolved, checkpoint), ("KX-2", IncidentState::Resolved, checkpoint)]);
        let records = department.site(None).unwrap().landings().all();
        assert!(records.iter().all(|record| record.work.as_ref().unwrap().status == LandingStatus::Reverted));
        assert!(!RevertJournal::exists(&department.store, None));
        assert_eq!(department.undo_epic("EP-1").await.unwrap(), UndoneEpic::stopped("EP-1 has nothing on the tree"));
        assert_eq!(department.undo_epic("EP-9").await.unwrap(), UndoneEpic::stopped("no epic EP-9"));
    }
}

#[tokio::test]
async fn it_stops_with_nothing_changed() {
    let (project, mut department) = project(TreeSource::Checkpoint).await;
    let stops = async |department: &Department| {
        let undone = department.undo_epic("EP-1").await.unwrap();
        assert!(undone.reverted.is_empty() && undone.checkpoints.is_empty());
        undone.problem.unwrap()
    };
    let mine = BOTH.replace("FOUR", "hand edit");
    project.write(FILE, &mine);
    assert_eq!(stops(&department).await, "cannot undo src/a.js: CR-2: src/a.js: conflicting edits near line 4. Nothing was changed.");
    assert_eq!(project.read(FILE).unwrap(), mine);
    project.write(FILE, BOTH);
    let green = department.primary.verifier.clone();
    let red = UserTree::default();
    *red.check.lock() = Some(Box::new(|_, target: &VerifyTarget| Some(target.root.join("src/new.js").exists())));
    department.primary.verifier = Arc::new(red);
    assert_eq!(stops(&department).await, "the tree without EP-1 is red; nothing was changed.\n1 failing");
    department.primary.verifier = green;
    let busy = Ticket { epic_id: Some("EP-1".into()), state: TicketState::InReview, ..ticket(3) };
    department.store.put(&busy, PM).unwrap();
    assert_eq!(stops(&department).await, "KX-3 is still in work; cancel or finish first");
    department.store.put(&Ticket { state: TicketState::Cancelled, ..busy }, PM).unwrap();
    // The record of a landing is gone.
    let records = department.site(None).unwrap().landings().dir().to_path_buf();
    let first = fs::read_dir(&records).unwrap().map(|entry| entry.unwrap().path()).find(|path| path.ends_with("1-CR-1.json")).unwrap();
    fs::remove_file(first).unwrap();
    assert_eq!(stops(&department).await, "no landing record for KX-1 any more; restore a checkpoint by hand. Nothing was changed.");
    assert_eq!((project.read(FILE).unwrap().as_str(), project.read("src/new.js").as_deref()), (BOTH, Some("new\n")));
    assert!(department.store.all::<Incident>().unwrap().is_empty());
}

/// ORG-163: wherever the process dies, the next run has all of the epic on the tree, or none of it with every row.
#[tokio::test]
async fn it_dies_at_every_step() {
    let (mut kept, mut undone) = (0, 0);
    for at in 1.. {
        let project = Project::plain(&[(FILE, BASE)]).await;
        let (department, death) = mortal(&project, TreeSource::Checkpoint, false);
        land_two(&department).await;
        death.0.store(at, Ordering::Relaxed);
        let result = department.undo_epic("EP-1").await;
        let is_dead = death.0.load(Ordering::Relaxed) == 0;
        assert_eq!(result.is_err(), is_dead, "step {at}: {result:?}");
        department.store.close();

        let department = at_work(&project, TreeSource::Checkpoint, Arc::new(project.lander(TreeSource::Checkpoint)));
        let recovered = department.recover_reverts().await.unwrap();
        assert!(recovered.iter().all(|recovery| recovery.outcome != Outcome::Left), "step {at}: {recovered:?}");
        assert!(!RevertJournal::exists(&department.store, None));
        let count = department.store.all::<Incident>().unwrap().len();
        let epic = department.store.get::<Epic>("EP-1").unwrap().unwrap().state;
        if project.read(FILE).unwrap() == BOTH {
            assert_eq!((project.read("src/new.js").as_deref(), count, epic), (Some("new\n"), 0, EpicState::Open), "step {at}");
            assert_eq!(states(&department), [TicketState::Landed; 2]);
            kept += 1;
        } else {
            assert_eq!((project.read(FILE).as_deref(), project.read("src/new.js")), (Some(BASE), None), "step {at}");
            assert_eq!((states(&department), count, epic), (vec![TicketState::Cancelled; 2], 2, EpicState::Cancelled), "step {at}");
            undone += 1;
        }
        department.store.close();
        if !is_dead {
            break;
        }
    }
    assert!(kept > 5 && undone > 5, "{kept} {undone}");
}
