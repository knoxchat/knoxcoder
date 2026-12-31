// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Change requests and their patches (`stages/common.ts`): what the stages of a ticket share.

use crate::department::{LOG, Office, Site};
use crate::patch::diff_hash;
use crate::rounds::NewRound;
use crate::session::Section;
use crate::store::{By, OrgStore};
use crate::trees::TicketTree;
use crate::types::*;
use crate::workflow::current_change_request;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::atomic;
use std::cmp::Reverse;
use std::fs;
use std::path::PathBuf;

/// The change of a checkout against its base.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CapturedChange {
    pub patch: String,
    pub files: Vec<String>,
    pub diffstat: IndexMap<String, Diffstat>,
    /// Of the patch, also of an empty one.
    pub diff_hash: String,
}

/// A new head of a ticket.
#[derive(Clone, Debug)]
pub struct NewHead<'a> {
    pub ticket: &'a Ticket,
    pub author: &'a str,
    pub tree: &'a TicketTree,
    pub change: &'a CapturedChange,
    pub oracle: Option<SoulOracle>,
    /// Who the log names.
    pub actor: &'a str,
    /// The recipe that this is a replay of (ORG-187).
    pub recipe_id: Option<String>,
    /// ORG-196.
    pub attempt: Option<i64>,
}

struct HeadPlace {
    id: String,
    existing: Option<ChangeRequest>,
    attempt: Option<i64>,
}

/// `<org dir>/patches/CR-n-<hash>.patch`.
pub fn patch_path(store: &OrgStore, change_request: &str, diff_hash: &str) -> PathBuf {
    store.dir().join("patches").join(format!("{change_request}-{}.patch", diff_hash.get(..12).unwrap_or(diff_hash)))
}

impl ChangeRequest {
    /// The patch, if the file still has the head that this is about (contract I-5).
    pub fn read_patch(&self) -> Option<String> {
        let path = self.patch_path.as_ref()?;
        match fs::read_to_string(path) {
            Ok(patch) => Some(patch).filter(|patch| diff_hash(patch) == self.head_diff_hash),
            Err(error) => {
                LOG.warn(format_args!("the patch of {} cannot be read: {error}", self.id));
                None
            }
        }
    }
}

impl Office {
    /// Where a new head goes: the open change request of its author, or a new one.
    fn place_of(&self, head: &NewHead) -> Result<HeadPlace> {
        let existing = current_change_request(&self.store, &head.ticket.id)?
            .filter(|existing| existing.state != ChangeRequestState::Landed && existing.author == head.author);
        let id = match &existing {
            Some(existing) => existing.id.clone(),
            None => self.store.next_id(RowKind::ChangeRequest)?,
        };
        let attempt = head.attempt.or(existing.as_ref().and_then(|existing| existing.attempt)).filter(|attempt| *attempt != 0);
        Ok(HeadPlace { id, existing, attempt })
    }

    /// The oracles of an earlier head are dropped, so an old green run never covers new code (I-5).
    fn write_head(&self, place: HeadPlace, head: NewHead, round: Option<i64>) -> Result<ChangeRequest> {
        let HeadPlace { id, existing, attempt } = place;
        let now = self.store.now();
        let hash = &head.change.diff_hash;
        let same = existing.as_ref().filter(|existing| existing.head_diff_hash == *hash);
        let patch_path = patch_path(&self.store, &id, hash);
        if let Some(dir) = patch_path.parent() {
            fs::create_dir_all(dir)?;
        }
        atomic::write_with_mode(&patch_path, &head.change.patch, Some(0o600))?;
        let mut oracles = same.map(|same| same.oracles.clone()).unwrap_or_default();
        oracles.extend(head.oracle);
        oracles.drain(..oracles.len().saturating_sub(20));
        let change = ChangeRequest {
            schema_version: SCHEMA_VERSION,
            ticket_id: head.ticket.id.clone(),
            author: head.author.into(),
            branch: head.tree.branch.clone(),
            worktree: head.tree.path.to_string_lossy().into_owned(),
            base_commit: head.tree.base_commit.clone(),
            source: head.tree.source.filter(|source| *source == TreeSource::Checkpoint),
            head_diff_hash: hash.clone(),
            diffstat: head.change.files.iter().map(|file| (file.clone(), head.change.diffstat.get(file).cloned().unwrap_or_default())).collect(),
            patch_path: Some(patch_path.to_string_lossy().into_owned()),
            oracles,
            // A later head is the work of the engineer, not of the recipe.
            recipe_id: head.recipe_id.or(same.and_then(|same| same.recipe_id.clone())),
            round,
            attempt,
            state: ChangeRequestState::Open,
            created_at: existing.as_ref().map_or(now, |existing| existing.created_at),
            updated_at: now,
            id,
        };
        let reason = if same.is_some() { "re-verified head".into() } else { format!("new head {}", hash.get(..12).unwrap_or(hash)) };
        self.store.put(&change, By::because(head.actor, &reason))
    }

    pub fn set_change_state(&self, change: &ChangeRequest, state: ChangeRequestState, actor: &str) -> Result<ChangeRequest> {
        let next = ChangeRequest { state, updated_at: self.store.now().max(change.updated_at), ..change.clone() };
        self.store.put(&next, By::because(actor, &format!("change request {state}")))
    }

    pub fn latest_handoff(&self, ticket: &str) -> Result<Option<Handoff>> {
        let handoffs = self.store.all::<Handoff>()?;
        Ok(handoffs.into_iter().filter(|handoff| handoff.ticket_id == ticket).min_by_key(|handoff| Reverse(handoff.created_at)))
    }

    /// The approved decisions about the ticket or its epic.
    pub fn linked_rfcs(&self, ticket: &Ticket) -> Result<Vec<Rfc>> {
        let is_linked = |rfc: &Rfc| rfc.ticket_id.as_ref() == Some(&ticket.id) || (ticket.epic_id.is_some() && rfc.epic_id == ticket.epic_id);
        Ok(self.store.all::<Rfc>()?.into_iter().filter(|rfc| rfc.state == RfcState::Approved && is_linked(rfc)).collect())
    }

    /// The newest review that asked for changes, of any head.
    pub fn last_refusal(&self, change: &ChangeRequest) -> Result<Option<Review>> {
        let reviews = self.store.all::<Review>()?.into_iter();
        let refusals = reviews.filter(|review| review.change_request_id == change.id && review.verdict == ReviewVerdict::RequestChanges);
        Ok(refusals.max_by(|a, b| a.created_at.cmp(&b.created_at).then_with(|| compare_ids(&a.id, &b.id))))
    }

    /// Writes the oracle of a session into its row of the ledger.
    pub fn set_ledger_oracle(&self, ledger: Option<&str>, oracle: Option<&SoulOracle>) -> Result<()> {
        let Some(row) = ledger.map(|id| self.store.get::<LedgerEntry>(id)).transpose()?.flatten() else { return Ok(()) };
        let oracle = match oracle {
            Some(oracle) if oracle.passed => LedgerOracle::Pass,
            Some(_) => LedgerOracle::Fail,
            None => LedgerOracle::Unverified,
        };
        self.store.put(&LedgerEntry { oracle: Some(oracle), ..row.clone() }, By::because(&row.seat, "oracle"))?;
        Ok(())
    }
}

impl Site<'_> {
    /// Writes a new head into the change request of the ticket, or opens one, and keeps its files as a round (`upsertChangeRequest`).
    pub async fn put_head(&self, head: NewHead<'_>) -> Result<ChangeRequest> {
        let place = self.place_of(&head)?;
        let round = self.keep_round(&head, &place).await;
        self.write_head(place, head, round)
    }

    /// ORG-193: a round that cannot be kept is only missing.
    async fn keep_round(&self, head: &NewHead<'_>, place: &HeadPlace) -> Option<i64> {
        let (rounds, ticket_id) = (self.rounds.as_ref()?, &head.ticket.id);
        let versions = self.ports.trees.versions(head.tree, &head.change.files).await;
        let versions = versions.inspect_err(|error| LOG.warn(format_args!("{ticket_id}: round not kept ({error:#})"))).ok()?;
        let round = NewRound {
            ticket_id: ticket_id.clone(),
            change_id: place.id.clone(),
            seat: head.actor.into(),
            base: head.tree.base_commit.clone(),
            oracle: head.oracle.clone(),
            attempt: place.attempt,
            at: self.store.now(),
        };
        rounds.save(round, head.change, versions).await.map(|round| round.n)
    }
}

impl Review {
    /// The findings, for the next session of the author.
    pub fn section(&self) -> Section {
        let line = |finding: &Finding| {
            let line = finding.line.map(|line| format!(":{line}")).unwrap_or_default();
            format!("- [{}] {}{line} {}", finding.severity, finding.file, finding.message)
        };
        let body = self.findings.iter().map(line).collect::<Vec<_>>().join("\n");
        Section::new(format!("Review {} by {}: {}", self.id, self.reviewer, self.verdict), body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rounds::Rounds;
    use crate::testing::{PM, TestDepartment, ticket};
    use crate::trees::TicketTrees;
    use crate::trees::store::TreeStore;
    use std::sync::Arc;

    fn change(patch: &str) -> CapturedChange {
        let diffstat = IndexMap::from([("src/a.ts".into(), Diffstat { added: 1, removed: 0 })]);
        CapturedChange { patch: patch.into(), files: vec!["src/a.ts".into(), "src/b.ts".into()], diffstat, diff_hash: diff_hash(patch) }
    }

    /// Contract I-5: a verdict and an oracle are about one head.
    #[tokio::test]
    async fn a_new_head_starts_without_the_oracles_of_the_old_one() {
        let mut office = TestDepartment::new();
        let store = office.store.clone();
        office.department.rounds = Some(Rounds(Arc::new(TreeStore::new(store.dir().join("trees"), None))));
        let ticket = store.put(&ticket(1), PM).unwrap();
        let tree = office.trees.open(&ticket).await.unwrap();
        let put = async |patch: &str, recipe: Option<&str>, attempt| {
            let head = NewHead {
                ticket: &ticket,
                author: "engineer-1",
                tree: &tree,
                change: &change(patch),
                oracle: Some(SoulOracle { kind: OracleKind::Test, passed: true, command: None, signature: None }),
                actor: "engineer-1",
                recipe_id: recipe.map(str::to_string),
                attempt,
            };
            office.site(None).unwrap().put_head(head).await.unwrap()
        };
        let first = put("one", Some("r1"), Some(2)).await;
        assert_eq!((first.id.as_str(), first.oracles.len(), first.round, first.diffstat["src/b.ts"].added), ("CR-1", 1, Some(1), 0));
        assert_eq!(first.read_patch().as_deref(), Some("one"));
        let again = put("one", None, None).await;
        assert_eq!((again.oracles.len(), again.recipe_id.as_deref(), again.attempt, again.round), (2, Some("r1"), Some(2), Some(1)));
        let second = put("two", None, None).await;
        assert_eq!((second.id.as_str(), second.oracles.len(), &second.recipe_id, second.created_at), ("CR-1", 1, &None, first.created_at));
        // A round that cannot be kept is only missing.
        assert_eq!(second.round, Some(2));
        office.trees.release("KX-1").await.unwrap();
        assert_eq!(put("no checkout", None, None).await.round, None);
        let second = put("two", None, None).await;
        fs::write(second.patch_path.as_ref().unwrap(), "other").unwrap();
        assert_eq!(second.read_patch(), None);
        office.set_change_state(&second, ChangeRequestState::Landed, "release").unwrap();
        assert_eq!(put("three", None, None).await.id, "CR-2");
        assert_eq!(store.history(RowKind::ChangeRequest, "CR-1").unwrap().len(), 6);
    }
}
