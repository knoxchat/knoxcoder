// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-15: when a candidate becomes a verified recipe (`promotion.ts`). Its check passed, and the user accepted the diff or
//! the same request succeeded twice. A candidate is never replayed.

use super::{Recipe, Status, store};
use crate::store::Db;
use anyhow::Result;

/// Captures of one request that passed, without an approval of the user.
const MIN_SUCCESSES: i64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    UserAccepted,
    RepeatSuccess,
    NotCandidate,
    NoOracle,
    AwaitingEvidence,
}

impl Decision {
    pub fn promotes(self) -> bool {
        matches!(self, Self::UserAccepted | Self::RepeatSuccess)
    }
}

pub fn decide(recipe: &Recipe, successes: i64) -> Decision {
    if recipe.status != Status::Candidate {
        Decision::NotCandidate
    } else if recipe.oracle.is_none() {
        Decision::NoOracle
    } else if recipe.user_accepted_at.is_some() {
        Decision::UserAccepted
    } else if successes >= MIN_SUCCESSES {
        Decision::RepeatSuccess
    } else {
        Decision::AwaitingEvidence
    }
}

/// Makes the recipe verified when it has the evidence. It may be asked again at any time.
pub fn promote_if_eligible(db: &Db, id: &str) -> Result<(Recipe, Decision)> {
    let recipe = store::must_get(db, id)?;
    let decision = decide(&recipe, store::count_successes(db, &recipe)?);
    let recipe = if decision.promotes() { store::transition(db, id, Status::Verified)? } else { recipe };
    Ok((recipe, decision))
}

/// The user accepted the diff behind the recipe.
pub fn accept(db: &Db, id: &str, at_ms: i64) -> Result<(Recipe, Decision)> {
    store::record_user_accept(db, id, at_ms)?;
    promote_if_eligible(db, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::write;
    use crate::recipes::{NewRecipe, Oracle, OracleKind};
    use crate::testing::TestBrain;

    fn oracle() -> Oracle {
        Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None }
    }

    /// A candidate of a request; the blob makes it a work of its own.
    fn add(db: &Db, project_id: &str, blob: &str) -> String {
        let new = NewRecipe {
            project_id: project_id.into(),
            intent_fingerprint: "create button".into(),
            steps: vec![write("src/Button.tsx", blob)],
            oracle: Some(oracle()),
            ..NewRecipe::default()
        };
        store::create(db, &new).unwrap().0.id
    }

    #[test]
    fn a_check_and_an_approval_or_a_repeat() {
        let accepted = Some("x".to_owned());
        let of = |status, has_oracle: bool, user_accepted_at: &Option<String>, successes| {
            decide(&Recipe { status, oracle: has_oracle.then(oracle), user_accepted_at: user_accepted_at.clone(), ..Recipe::default() }, successes)
        };
        for status in [Status::Verified, Status::Quarantined, Status::Retired] {
            assert_eq!(of(status, true, &accepted, 5), Decision::NotCandidate);
        }
        assert_eq!(of(Status::Candidate, false, &accepted, 9), Decision::NoOracle);
        assert_eq!(of(Status::Candidate, true, &None, 1), Decision::AwaitingEvidence);
        assert_eq!(of(Status::Candidate, true, &accepted, 1), Decision::UserAccepted);
        assert_eq!(of(Status::Candidate, true, &None, 2), Decision::RepeatSuccess);
    }

    #[test]
    fn an_approval_promotes_once() {
        let brain = TestBrain::new();
        let db = brain.db();
        let id = add(&db, "p1", "aaa");
        assert_eq!(promote_if_eligible(&db, &id).unwrap().1, Decision::AwaitingEvidence);
        let (recipe, decision) = accept(&db, &id, 0).unwrap();
        assert_eq!((recipe.status, decision, recipe.user_accepted_at.as_deref()), (Status::Verified, Decision::UserAccepted, Some("1970-01-01T00:00:00.000Z")));
        let (recipe, decision) = promote_if_eligible(&db, &id).unwrap();
        assert_eq!((recipe.status, decision), (Status::Verified, Decision::NotCandidate));
    }

    #[test]
    fn the_same_work_twice_promotes() {
        let brain = TestBrain::new();
        let db = brain.db();
        let id = add(&db, "p1", "aaa");
        store::record_capture(&db, &id, &oracle()).unwrap();
        let (recipe, decision) = promote_if_eligible(&db, &id).unwrap();
        assert_eq!((recipe.status, recipe.capture_count, decision), (Status::Verified, 2, Decision::RepeatSuccess));
    }

    #[test]
    fn other_work_for_the_same_request_counts_in_its_project() {
        let brain = TestBrain::new();
        let db = brain.db();
        let first = add(&db, "p1", "aaa");
        add(&db, "p1", "bbb");
        assert!(promote_if_eligible(&db, &first).unwrap().1.promotes());
        let other = add(&db, "p2", "ccc");
        assert!(!promote_if_eligible(&db, &other).unwrap().1.promotes());
    }

    #[test]
    fn what_was_put_away_is_no_evidence() {
        let brain = TestBrain::new();
        let db = brain.db();
        let (first, second) = (add(&db, "p1", "aaa"), add(&db, "p1", "bbb"));
        for status in [Status::Quarantined, Status::Retired] {
            store::transition(&db, &second, status).unwrap();
            assert!(!promote_if_eligible(&db, &first).unwrap().1.promotes(), "{status}");
        }
    }

    #[test]
    fn an_approval_without_a_check_waits() {
        let brain = TestBrain::new();
        let db = brain.db();
        let new = NewRecipe { project_id: "p1".into(), intent_fingerprint: "x".into(), steps: vec![write("a", "b")], ..NewRecipe::default() };
        let id = store::create(&db, &new).unwrap().0.id;
        let (recipe, decision) = accept(&db, &id, 0).unwrap();
        assert_eq!((recipe.status, decision), (Status::Candidate, Decision::NoOracle));
    }

    #[test]
    fn a_quarantined_recipe_stays_away() {
        let brain = TestBrain::new();
        let db = brain.db();
        let id = add(&db, "p1", "aaa");
        store::transition(&db, &id, Status::Quarantined).unwrap();
        assert!(store::record_capture(&db, &id, &oracle()).is_err() && accept(&db, &id, 0).is_err());
        let (recipe, decision) = promote_if_eligible(&db, &id).unwrap();
        assert_eq!((recipe.status, decision), (Status::Quarantined, Decision::NotCandidate));
    }
}
