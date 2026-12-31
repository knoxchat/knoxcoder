// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A verified recipe in the checkout of a ticket that asks for exactly the same (`replayTicket.ts`, ORG-187), before an engineer starts.
//! What follows is as always: review, QA, security and the queue.
//!
//! It is tried once, on a fresh ticket. A file that changed since, a red check, a path that the ticket or its assignee may not write, a
//! command or a slot ends it: the checkout is as before, and the engineer starts from the playbook.

use crate::changes::CapturedChange;
use crate::department::{LOG, Site};
use crate::memory::query_of;
use crate::ownership::path_matches;
use crate::policy::{SeatPolicy, TicketScope, is_protected_path};
use crate::ports::{VerifyPurpose, VerifyResult, Writes};
use crate::trees::{FileVersions, TicketTree};
use crate::types::Ticket;
use anyhow::{Context, Result};
use knox_brain::recipes::matcher::{Match, Reason};
use knox_brain::recipes::replay::{Drift, drift, refusal};
use knox_brain::recipes::{Recipe, StepKind};
use knox_brain::store::outcomes::ReplayOutcome;
use knox_config::policy::command::dangerous_command;
use knox_util::crypto::sha256_hex;
use std::collections::HashSet;

#[derive(Clone, Debug, PartialEq)]
pub enum Replay {
    /// The change is in the checkout, and it is green.
    Applied { recipe_id: String, change: CapturedChange, verify: VerifyResult },
    /// Why nothing was written.
    Skipped(String),
    /// It did not hold and is taken back. The engineer goes on in `tree`.
    Discarded { reason: String, tree: TicketTree },
}

/// Why a recipe is not for this ticket.
pub fn problem_of(recipe: &Recipe, reason: Reason, ticket: &Ticket) -> Option<String> {
    let plain = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    // The fingerprint takes one name for another, and the bytes are written as they are.
    if reason != Reason::FingerprintExact || plain(&query_of(ticket)) != plain(&recipe.intent_text) {
        return Some("not an exact match".into());
    }
    if let Some(refused) = refusal(recipe, &dangerous_command) {
        return Some(refused);
    }
    if !recipe.slots.is_empty() {
        return Some("the recipe has slots to fill".into());
    }
    if recipe.steps.iter().any(|step| step.kind == StepKind::Command) {
        return Some("the recipe runs commands".into());
    }
    let is_outside = |path: &&str| is_protected_path(path) || !ticket.scope.iter().any(|glob| path_matches(path, glob));
    recipe.steps.iter().filter_map(|step| step.file()).find(is_outside).map(|path| format!("{path} is outside the ticket's scope"))
}

impl Site<'_> {
    /// Writes a recipe into the checkout of a ticket and verifies it (`replayInTicketTree`).
    pub async fn replay(&self, ticket: &Ticket, tree: &TicketTree, matched: &Match) -> Result<Replay> {
        let recipe = &matched.recipe;
        let skipped = |why: String| Ok(Replay::Skipped(why));
        if let Some(problem) = problem_of(recipe, matched.reason, ticket) {
            return skipped(problem);
        }
        if let Err(problem) = self.assignee_may(ticket, tree, recipe)? {
            return skipped(problem);
        }
        let trees = &self.ports.trees;
        if !trees.capture(tree).await?.files.is_empty() {
            return skipped("the ticket tree already has changes".into());
        }
        let paths: Vec<String> = recipe.steps.iter().filter_map(|step| step.file()).map(str::to_string).collect();
        let before = trees.versions(tree, &paths).await?;
        let writes = match self.writes_of(recipe, &before).await? {
            Ok(writes) => writes,
            Err(problem) => return skipped(problem),
        };
        if let Err(error) = trees.write(tree, &writes).await {
            return self.discard(tree, &before, format!("could not write it ({error:#})")).await;
        }
        let change = trees.capture(tree).await?;
        if change.files.is_empty() {
            return skipped("its result is already on the tree".into());
        }
        let verify = match self.ports.verifier.verify(&tree.target(VerifyPurpose::Worktree)).await {
            Ok(verify) => verify,
            Err(error) => {
                self.discard(tree, &before, String::new()).await?;
                return Err(error);
            }
        };
        let Some(oracle) = &verify.oracle else { return self.discard(tree, &before, "it could not be verified".into()).await };
        let outcome = if oracle.passed { ReplayOutcome::Ok } else { ReplayOutcome::FailedVerify };
        if let Some(Err(error)) = self.recipes.as_ref().map(|recipes| recipes.record_replay(&recipe.id, outcome)) {
            LOG.warn(format_args!("{}: the replay of {} is not counted: {error:#}", ticket.id, recipe.id));
        }
        if !oracle.passed {
            return self.discard(tree, &before, "the check is red with it".into()).await;
        }
        Ok(Replay::Applied { recipe_id: recipe.id.clone(), change, verify })
    }

    /// The rules for the edits of the assignee.
    fn assignee_may(&self, ticket: &Ticket, tree: &TicketTree, recipe: &Recipe) -> Result<Result<(), String>> {
        let assignee = ticket.assignee.as_deref().with_context(|| format!("{} has no assignee", ticket.id))?;
        let roots = [tree.path.to_string_lossy().into_owned()];
        let policy = SeatPolicy {
            charter: &self.chart.staffed_seat(assignee)?.charter,
            ticket: Some(TicketScope { id: &ticket.id, kind: ticket.kind, scope: &ticket.scope }),
            roots: &roots,
            home: None,
            readonly_tools: &HashSet::new(),
        };
        Ok(recipe.steps.iter().filter_map(|step| step.file()).try_for_each(|path| policy.check_write(&format!("{}/{path}", roots[0]))))
    }

    /// The files of a recipe, or why it does not fit the checkout.
    async fn writes_of(&self, recipe: &Recipe, before: &FileVersions) -> Result<Result<Writes, String>> {
        let (mut writes, mut drifted) = (Writes::default(), Vec::new());
        for step in &recipe.steps {
            let Some(path) = step.file() else { continue };
            let current = before.get(path).and_then(|version| version.contents()).map(sha256_hex);
            if drift(step, step.blob_hash.as_deref(), current.as_deref()) == Drift::Drifted {
                drifted.push(path);
            }
            let bytes = match (step.kind, &self.recipes, &step.blob_hash) {
                (StepKind::DeleteFile, ..) => None,
                (_, Some(recipes), Some(hash)) => match recipes.read_blob(hash).await?.filter(|bytes| sha256_hex(bytes) == *hash) {
                    Some(bytes) => Some(bytes),
                    None => return Ok(Err(format!("the bytes of {path} are no longer kept"))),
                },
                _ => return Ok(Err(format!("the bytes of {path} are no longer kept"))),
            };
            writes.bytes.insert(path.into(), bytes);
        }
        Ok(if drifted.is_empty() { Ok(writes) } else { Err(format!("changed since it was captured: {}", drifted.join(", "))) })
    }

    /// The checkout as it was, or a new one when that does not work.
    async fn discard(&self, tree: &TicketTree, before: &FileVersions, reason: String) -> Result<Replay> {
        let trees = &self.ports.trees;
        let mut back = Writes::default();
        back.bytes.extend(before.iter().map(|(path, version)| (path.clone(), version.contents().map(<[u8]>::to_vec))));
        let is_clean = match trees.write(tree, &back).await {
            Ok(()) => trees.capture(tree).await?.files.is_empty(),
            Err(error) => {
                LOG.warn(format_args!("{}: the checkout starts again: {error:#}", tree.ticket_id));
                false
            }
        };
        let tree = if is_clean { tree.clone() } else { trees.rebase(tree, &Writes::default()).await? };
        Ok(Replay::Discarded { reason, tree })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landing::RecipeUse;
    use crate::recipes::{Captured, OrgRecipes, RecipeCapture};
    use crate::testing::{TestDepartment, UserTree, strings, ticket};
    use async_trait::async_trait;
    use knox_brain::recipes::{Oracle, OracleKind, Status, Step};
    use parking_lot::Mutex;
    use std::collections::HashMap;
    use std::sync::Arc;

    #[derive(Default)]
    struct Blobs {
        kept: Mutex<HashMap<String, Vec<u8>>>,
        replays: Mutex<Vec<ReplayOutcome>>,
    }

    #[async_trait]
    impl OrgRecipes for Blobs {
        fn find(&self, _message: &str, _paths: &[String]) -> Result<Option<Match>> {
            Ok(None)
        }

        fn get(&self, _id: &str) -> Result<Option<Recipe>> {
            Ok(None)
        }

        async fn capture(&self, _landing: &RecipeCapture<'_>) -> Result<Captured> {
            Ok(Captured::Skipped("not here".into()))
        }

        fn undo(&self, _recipe: &RecipeUse) -> Result<()> {
            Ok(())
        }

        async fn read_blob(&self, hash: &str) -> Result<Option<Vec<u8>>> {
            Ok(self.kept.lock().get(hash).cloned())
        }

        fn record_replay(&self, _recipe_id: &str, outcome: ReplayOutcome) -> Result<()> {
            self.replays.lock().push(outcome);
            Ok(())
        }
    }

    struct Kitchen {
        world: TestDepartment,
        blobs: Arc<Blobs>,
        ticket: Ticket,
        matched: Match,
    }

    impl Kitchen {
        /// A recipe that writes `src/new.ts`, edits `src/a.ts` and deletes `src/old.ts`, and a ticket that asks for it.
        fn new() -> Self {
            let mut world = TestDepartment::new();
            world.tree.set("src/a.ts", Some("a1\n"));
            world.tree.set("src/old.ts", Some("old\n"));
            let blobs = Arc::new(Blobs::default());
            blobs.kept.lock().extend(["new\n", "a2\n"].map(|text| (sha256_hex(text), text.as_bytes().to_vec())));
            world.department.recipes = Some(blobs.clone());
            let hash = |text: &str| Some(sha256_hex(text));
            let step = |kind, path: &str, base_blob_hash, blob_hash| Step { kind, path: Some(path.into()), base_blob_hash, blob_hash, ..Step::default() };
            let ticket = Ticket { title: "Add the greeter".into(), assignee: Some("engineer-1".into()), ..ticket(1) };
            let recipe = Recipe {
                id: "r1".into(),
                status: Status::Verified,
                intent_text: format!("  {}\n", query_of(&ticket).to_uppercase()),
                oracle: Some(Oracle { kind: OracleKind::Test, passed_at: "2026-01-01".into(), command: Some("npm test".into()) }),
                steps: vec![
                    step(StepKind::WriteFile, "src/new.ts", None, hash("new\n")),
                    step(StepKind::WriteFile, "src/a.ts", hash("a1\n"), hash("a2\n")),
                    step(StepKind::DeleteFile, "src/old.ts", hash("old\n"), None),
                ],
                ..Recipe::default()
            };
            let matched = Match {
                recipe,
                score: 1.0,
                reason: Reason::FingerprintExact,
                why: String::new(),
                similarity: 1.0,
                fusion: 0.0,
                overlap: 0.0,
                replayable: true,
            };
            Self { world, blobs, ticket, matched }
        }

        fn user(&self) -> &UserTree {
            &self.world.tree
        }

        async fn replay(&self) -> Replay {
            let site = self.world.site(None).unwrap();
            let tree = site.ports.trees.open(&self.ticket).await.unwrap();
            site.replay(&self.ticket, &tree, &self.matched).await.unwrap()
        }

        fn files(&self) -> [Option<String>; 3] {
            ["src/new.ts", "src/a.ts", "src/old.ts"].map(|path| self.world.trees.get("KX-1", path))
        }

        fn is_untouched(&self) -> bool {
            self.files() == [None, Some("a1\n".into()), Some("old\n".into())]
        }
    }

    #[tokio::test]
    async fn the_verified_bytes_are_the_change_of_the_ticket() {
        let kitchen = Kitchen::new();
        let replay = kitchen.replay().await;
        let Replay::Applied { recipe_id, change, verify } = replay else { panic!("{replay:?}") };
        assert_eq!((recipe_id.as_str(), change.files, verify.oracle.unwrap().passed), ("r1", strings(&["src/a.ts", "src/new.ts", "src/old.ts"]), true));
        assert_eq!(kitchen.files(), [Some("new\n".into()), Some("a2\n".into()), None]);
        // Only the checkout has it.
        assert_eq!((kitchen.user().get("src/new.ts"), kitchen.user().get("src/a.ts").as_deref()), (None, Some("a1\n")));
        assert_eq!(*kitchen.blobs.replays.lock(), [ReplayOutcome::Ok]);
        assert_eq!(*kitchen.user().verifies.lock(), [(VerifyPurpose::Worktree, Some(true))]);
        assert_eq!(kitchen.replay().await, Replay::Skipped("the ticket tree already has changes".into()));
    }

    #[tokio::test]
    async fn anything_else_is_left_to_the_engineer() {
        type Change = fn(&mut Kitchen);
        let cases: &[(&str, Change)] = &[
            ("not an exact match", |kitchen| kitchen.ticket.title = "Add the farewell".into()),
            ("not an exact match", |kitchen| kitchen.matched.reason = Reason::FingerprintSimilar),
            ("recipe is candidate, not verified", |kitchen| kitchen.matched.recipe.status = Status::Candidate),
            ("the recipe runs commands", |kitchen| kitchen.matched.recipe.steps.push(Step::command("npm test"))),
            ("the recipe has slots to fill", |kitchen| kitchen.matched.recipe.slots = vec![Default::default()]),
            ("src/new.ts is outside the ticket's scope", |kitchen| kitchen.ticket.scope = strings(&["lib/**"])),
            ("unsafe path in recipe: ../x", |kitchen| kitchen.matched.recipe.steps[0].path = Some("../x".into())),
            ("the bytes of src/new.ts are no longer kept", |kitchen| kitchen.blobs.kept.lock().clear()),
            ("the bytes of src/a.ts are no longer kept", |kitchen| drop(kitchen.blobs.kept.lock().insert(sha256_hex("a2\n"), b"other".to_vec()))),
            ("changed since it was captured: src/new.ts, src/old.ts", |kitchen| {
                kitchen.user().set("src/new.ts", Some("mine\n"));
                kitchen.user().set("src/old.ts", Some("mine\n"));
            }),
            ("its result is already on the tree", |kitchen| {
                kitchen.user().set("src/new.ts", Some("new\n"));
                kitchen.user().set("src/a.ts", Some("a2\n"));
                kitchen.user().set("src/old.ts", None);
            }),
        ];
        for (reason, change) in cases {
            let mut kitchen = Kitchen::new();
            change(&mut kitchen);
            assert_eq!(kitchen.replay().await, Replay::Skipped(reason.to_string()));
            assert!(kitchen.blobs.replays.lock().is_empty() && kitchen.user().verifies.lock().is_empty());
        }
        // The seat has limits of its own.
        let mut kitchen = Kitchen::new();
        kitchen.ticket.assignee = Some("qa".into());
        let Replay::Skipped(reason) = kitchen.replay().await else { panic!() };
        assert!(reason.contains("src/new.ts") || reason.contains("may not write"), "{reason}");
        assert!(kitchen.is_untouched());
    }

    #[tokio::test]
    async fn what_does_not_hold_is_taken_back() {
        for (verdict, reason, counted) in [(Some(false), "the check is red with it", 1), (None, "it could not be verified", 0)] {
            let kitchen = Kitchen::new();
            *kitchen.user().check.lock() = Some(Box::new(move |_, _| verdict));
            let Replay::Discarded { reason: said, tree } = kitchen.replay().await else { panic!() };
            assert_eq!((said.as_str(), tree.ticket_id.as_str(), kitchen.blobs.replays.lock().len()), (reason, "KX-1", counted));
            assert!(kitchen.is_untouched() && kitchen.world.trees.rebases.lock().is_empty());
        }
    }
}
