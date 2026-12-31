// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finishes reverts that a crash cut short (`revertRecovery.ts`, ORG-163), at the start of a run and before anything lands. The files decide
//! ([`settle`]); then the rows that are missing are written.

use super::revert::{RevertCause, RevertJournal, Settlement, settle};
use super::{linked, undo_epic};
use crate::department::{Department, LOG, NewMemo, Office, Site};
use crate::types::*;
use anyhow::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It is on the tree, with its rows.
    Finished,
    /// Nothing of it was on the tree.
    NotStarted,
    /// A person must look at it.
    Left,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevertRecovery {
    pub repo: Option<String>,
    /// `None` when the journal could not be read.
    pub ticket_id: Option<String>,
    pub outcome: Outcome,
    pub reason: String,
}

impl Department {
    /// Settles every interrupted revert in every repo (`recoverReverts`). It goes on to its end when nobody waits for it.
    pub async fn recover_reverts(&self) -> Result<Vec<RevertRecovery>> {
        let department = self.clone();
        tokio::spawn(async move { recover(&department).await }).await?
    }
}

async fn recover(department: &Department) -> Result<Vec<RevertRecovery>> {
    let mut found = Vec::new();
    for site in department.sites() {
        if !RevertJournal::exists(&site.store, site.repo) {
            continue;
        }
        let _tree = site.lock_tree().await;
        let Some(recovery) = recover_site(&site).await? else { continue };
        let of = recovery.ticket_id.as_ref().map(|ticket| format!(" of {ticket}")).unwrap_or_default();
        LOG.info(format_args!("interrupted revert{of}: {:?} ({})", recovery.outcome, recovery.reason));
        if recovery.outcome != Outcome::Finished
            && let Err(error) = tell_ceo(department, &recovery)
        {
            LOG.warn(format_args!("no memo about the interrupted revert: {error:#}"));
        }
        found.push(recovery);
    }
    Ok(found)
}

async fn recover_site(site: &Site<'_>) -> Result<Option<RevertRecovery>> {
    let repo = site.repo.map(str::to_string);
    let clear = || RevertJournal::clear(&site.store, site.repo);
    // Settled while this waited for the lock.
    if !RevertJournal::exists(&site.store, site.repo) {
        return Ok(None);
    }
    let Some(journal) = RevertJournal::read(&site.store, site.repo) else {
        clear()?;
        let reason = "the revert journal could not be read; check the tree against the workspace checkpoints".into();
        return Ok(Some(RevertRecovery { repo, ticket_id: None, outcome: Outcome::Left, reason }));
    };
    let (checkpoint, ticket) = (&journal.checkpoint_id, &journal.ticket_id);
    let says = |outcome, reason: String| Ok(Some(RevertRecovery { repo: repo.clone(), ticket_id: Some(ticket.clone()), outcome, reason }));
    // With a row of it, the revert was on the tree, and what the files have now is the business of the user.
    let reason = if has_rows(site, &journal)? {
        "the records were completed".to_string()
    } else {
        match settle(site, &journal).await? {
            // The journal stays, and the next run tries again.
            Settlement::WriteFailed(why) => {
                return says(Outcome::Left, format!("could not write the rest of the revert ({why}); checkpoint {checkpoint} is the tree before it"));
            }
            Settlement::Foreign { paths, written } => {
                clear()?;
                let written = if written.is_empty() { String::new() } else { format!("; already reverted: {}", written.join(", ")) };
                let paths = paths.join(", ");
                return says(
                    Outcome::Left,
                    format!("{paths} changed since; nothing was touched. Checkpoint {checkpoint} is the tree before the revert{written}"),
                );
            }
            Settlement::NotStarted => {
                clear()?;
                let still = match &journal.cause {
                    RevertCause::Oncall { incident_id, .. } => format!("{incident_id} stays open and {ticket} is still on the tree"),
                    RevertCause::Epic { epic_id, .. } => format!("{epic_id} is still on the tree"),
                    RevertCause::Linked { culprit, .. } => format!("{ticket} is still on the tree without {culprit}, which it was to land with"),
                };
                return says(Outcome::NotStarted, format!("no file was reverted; {still}"));
            }
            Settlement::Reverted { completed } if completed.is_empty() => "every file was already reverted".into(),
            Settlement::Reverted { completed } => format!("wrote the rest: {}", completed.join(", ")),
        }
    };
    match (&journal.cause, &site.on_call) {
        (RevertCause::Linked { .. }, _) => linked::finish(site, &journal)?,
        (RevertCause::Epic { .. }, _) => undo_epic::record(site, &journal)?,
        (RevertCause::Oncall { .. }, Some(on_call)) => on_call.finish_revert(site, &journal).await?,
        (RevertCause::Oncall { incident_id, .. }, None) => {
            return says(Outcome::Left, format!("{reason}, but nobody is on call to complete {incident_id}"));
        }
    }
    clear()?;
    says(Outcome::Finished, reason)
}

fn has_rows(site: &Site, journal: &RevertJournal) -> Result<bool> {
    let is_about = |ticket: &String| {
        let is_in_epic = |landings: &[super::revert::LandingRef]| landings.iter().any(|landing| landing.ticket_id == *ticket);
        *ticket == journal.ticket_id || matches!(&journal.cause, RevertCause::Epic { landings, .. } if is_in_epic(landings))
    };
    let incidents = site.store.all::<Incident>()?;
    Ok(incidents
        .iter()
        .any(|incident| incident.revert_checkpoint_id.as_ref() == Some(&journal.checkpoint_id) && incident.culprit.as_ref().is_some_and(is_about)))
}

fn tell_ceo(office: &Office, recovery: &RevertRecovery) -> Result<()> {
    let from = office.first_of(&[OrgRole::Sre, OrgRole::HeadOfEngineering]).map_or("head-of-engineering", |seat| seat.id());
    let ticket = recovery.ticket_id.as_deref();
    let place = recovery.repo.as_ref().map(|repo| format!(" in {repo}")).unwrap_or_default();
    let subject = format!("Interrupted revert{}", ticket.map(|ticket| format!(": {ticket}")).unwrap_or_default());
    let body = format!("Knox stopped while reverting {}{place}: {}.", ticket.unwrap_or("a landing"), recovery.reason);
    let links: Vec<String> = recovery.ticket_id.iter().cloned().collect();
    office.send(NewMemo { from, to: CEO_SEAT_ID, subject, body, links: &links }, "interrupted revert")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landing::journal::JournalFile;
    use crate::landing::revert::{LandingRef, OnCall, OnCallResult, RedTreeReport, RedTreeSource};
    use crate::testing::{TestDepartment, put_reviewed};
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use std::sync::atomic::Ordering;

    fn journal(cause: RevertCause) -> RevertJournal {
        let file =
            |path: &str, before: &str, after: &str| JournalFile { path: path.into(), before: Some(before.into()), after: Some(after.into()), binary: None };
        let files = vec![file("a", "a1", "a0"), file("b", "b1", "b0")];
        RevertJournal { version: 1, checkpoint_id: "cp-9".into(), at: 1, ticket_id: "KX-1".into(), cr_id: "CR-1".into(), cause, files }
    }

    fn on_call() -> RevertCause {
        let report = RedTreeReport { trigger: "npm test".into(), source: RedTreeSource::UserBuild, output: None, oracle: None, after_ticket: None };
        RevertCause::Oncall { incident_id: "IN-4".into(), report, probes: 2 }
    }

    struct Sre(Mutex<Vec<String>>);

    #[async_trait]
    impl OnCall for Sre {
        async fn respond(&self, _site: &Site<'_>, _report: RedTreeReport) -> Result<OnCallResult> {
            anyhow::bail!("not here")
        }

        async fn finish_revert(&self, _site: &Site<'_>, journal: &RevertJournal) -> Result<()> {
            self.0.lock().push(journal.ticket_id.clone());
            Ok(())
        }
    }

    /// A Department with a landed ticket and an open journal, whose files are these now.
    fn interrupted(cause: RevertCause, a: &str, b: &str) -> TestDepartment {
        let world = TestDepartment::new();
        put_reviewed(&world, 1, TicketState::Landed, &["a", "b"]);
        world.tree.set("a", Some(a));
        world.tree.set("b", Some(b));
        journal(cause).write(&world.store, None).unwrap();
        world
    }

    async fn recover_one(world: &TestDepartment) -> (Outcome, String, bool) {
        let mut found = world.recover_reverts().await.unwrap();
        assert_eq!(found.len(), 1);
        let RevertRecovery { outcome, reason, .. } = found.remove(0);
        (outcome, reason, RevertJournal::exists(&world.store, None))
    }

    fn memo_count(world: &TestDepartment) -> usize {
        world.store.all::<Memo>().unwrap().into_iter().filter(|memo| memo.subject.starts_with("Interrupted revert")).count()
    }

    #[tokio::test]
    async fn the_files_decide_how_an_interrupted_revert_ends() {
        let epic = || RevertCause::Epic { epic_id: "EP-1".into(), landings: vec![LandingRef { cr_id: "CR-1".into(), ticket_id: "KX-1".into() }] };
        let linked = || RevertCause::Linked { ids: vec!["KX-1".into()], culprit: "KX-2".into(), reason: "r".into() };
        let foreign = "b changed since; nothing was touched. Checkpoint cp-9 is the tree before the revert; already reverted: a";
        for (cause, a, b, outcome, reason) in [
            (epic(), "a0", "b0", Outcome::Finished, "every file was already reverted"),
            (epic(), "a0", "b1", Outcome::Finished, "wrote the rest: b"),
            (linked(), "a1", "b0", Outcome::Finished, "wrote the rest: a"),
            (epic(), "a1", "b1", Outcome::NotStarted, "no file was reverted; EP-1 is still on the tree"),
            (linked(), "a1", "b1", Outcome::NotStarted, "no file was reverted; KX-1 is still on the tree without KX-2, which it was to land with"),
            (on_call(), "a1", "b1", Outcome::NotStarted, "no file was reverted; IN-4 stays open and KX-1 is still on the tree"),
            (epic(), "a0", "mine", Outcome::Left, foreign),
        ] {
            let world = interrupted(cause, a, b);
            assert_eq!(recover_one(&world).await, (outcome, reason.to_string(), false));
            let is_done = outcome == Outcome::Finished;
            let expected = if is_done { ["a0", "b0"] } else { [a, b] };
            assert_eq!(["a", "b"].map(|path| world.tree.get(path).unwrap()), expected);
            let state = world.ticket("KX-1").unwrap().state;
            assert_eq!((state, memo_count(&world)), if is_done { (TicketState::Cancelled, 0) } else { (TicketState::Landed, 1) });
            assert_eq!(world.recover_reverts().await.unwrap(), []);
        }
    }

    #[tokio::test]
    async fn a_revert_that_cannot_be_settled_now_is_tried_again() {
        let mut world = interrupted(on_call(), "a0", "b1");
        world.tree.is_full.store(true, Ordering::Relaxed);
        let reason = "could not write the rest of the revert (disk full); checkpoint cp-9 is the tree before it";
        assert_eq!(recover_one(&world).await, (Outcome::Left, reason.into(), true));
        world.tree.is_full.store(false, Ordering::Relaxed);
        let reason = "wrote the rest: b, but nobody is on call to complete IN-4";
        assert_eq!(recover_one(&world).await, (Outcome::Left, reason.into(), true));
        let sre = Arc::new(Sre(Mutex::default()));
        world.department.on_call = Some(sre.clone());
        assert_eq!(recover_one(&world).await, (Outcome::Finished, "every file was already reverted".into(), false));
        assert_eq!(*sre.0.lock(), ["KX-1"]);
    }

    #[tokio::test]
    async fn a_journal_that_cannot_be_read_is_reported() {
        let world = interrupted(on_call(), "a0", "b1");
        std::fs::write(world.store.dir().join("revert-journal.json"), "{").unwrap();
        let (outcome, reason, is_there) = recover_one(&world).await;
        assert!(outcome == Outcome::Left && reason.starts_with("the revert journal could not be read") && !is_there);
        assert_eq!((world.tree.get("b").as_deref(), memo_count(&world)), (Some("b1"), 1));
    }
}
