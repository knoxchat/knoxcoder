// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Finds the checkpoint that broke something, by halving (CP-46, `bisect.ts`). Each candidate is written into a worktree,
//! so the workspace stays as it is.

use super::branch::lineage;
use super::pick::name;
use super::{Engine, LOG};
use crate::json;
use crate::store::atomic;
use crate::store::audit::{Action, Event};
use anyhow::Context;
use knox_types::checkpoint::{BisectResult, BisectVerdict, CheckpointOutcome};
use knox_util::{clock, js};
use serde::{Deserialize, Serialize};
use serde_with::skip_serializing_none;
use std::fs;
use std::io::ErrorKind;

const FILENAME: &str = "bisect.json";

/// `CheckpointBisectState`.
#[skip_serializing_none]
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bisect {
    pub bad_id: String,
    pub good_id: Option<String>,
    /// What can still be the first bad one, the oldest first. The last one is known to be bad.
    pub remaining: Vec<String>,
    /// The one to test now, or the result.
    pub current: Option<String>,
    #[serde(default)]
    pub good_ids: Vec<String>,
    #[serde(default)]
    pub bad_ids: Vec<String>,
    #[serde(default)]
    pub skipped_ids: Vec<String>,
    pub worktree_id: Option<String>,
    pub worktree_path: Option<String>,
    pub first_bad_id: Option<String>,
    pub created_at: Option<String>,
}

impl Bisect {
    /// Chooses the next candidate, or names the result when only one is left.
    ///
    /// 2.x asked about the last one again when the others had been skipped, and found nothing when that was skipped too.
    fn settle(&mut self) {
        if self.first_bad_id.is_none() && self.remaining.len() <= 1 {
            self.first_bad_id = self.remaining.pop().or_else(|| self.bad_ids.last().cloned()).or_else(|| Some(self.bad_id.clone()));
        }
        let middle = self.remaining.len().saturating_sub(1) / 2;
        self.current = self.first_bad_id.clone().or_else(|| self.remaining.get(middle).cloned());
    }

    fn apply(&mut self, verdict: BisectVerdict) {
        let Some(current) = self.current.clone() else { return self.settle() };
        let at = self.remaining.iter().position(|id| *id == current);
        match (verdict, at) {
            (BisectVerdict::Good, at) => {
                self.good_ids.push(current);
                self.remaining.drain(..at.map_or(0, |at| at + 1));
            }
            (BisectVerdict::Bad, at) => {
                self.remaining.truncate(at.map_or(0, |at| at + 1));
                self.bad_ids.push(current);
            }
            (BisectVerdict::Skip, at) => {
                self.skipped_ids.push(current);
                if let Some(at) = at {
                    self.remaining.remove(at);
                }
            }
        }
        self.settle();
    }
}

fn failed(message: impl Into<String>) -> BisectResult {
    BisectResult { message: Some(message.into()), ..BisectResult::default() }
}

impl Engine {
    /// The search that runs now.
    pub fn bisect(&self) -> Option<Bisect> {
        let file = self.store.join(FILENAME);
        let state = match fs::read(&file) {
            Err(error) if error.kind() == ErrorKind::NotFound => return None,
            Err(error) => Err(anyhow::Error::from(error)),
            Ok(bytes) => json::parse(&bytes).map_err(anyhow::Error::from),
        };
        state.inspect_err(|error| LOG.warn(format!("Ignoring the unreadable file {}: {error:#}", file.display()))).ok()
    }

    /// The checkpoints that the search still needs.
    pub(super) fn bisect_checkpoints(&self) -> impl Iterator<Item = String> {
        self.bisect().into_iter().flat_map(|state| state.remaining.into_iter().chain([state.bad_id]).chain(state.current).chain(state.good_id))
    }

    pub fn describe_bisect(&self, state: &Bisect) -> BisectResult {
        let message = state.first_bad_id.as_ref().map(|first| {
            let label = self.find(first).map(|checkpoint| name(&checkpoint).to_owned()).filter(|label| !label.is_empty());
            let label = label.map(|label| format!(" ({label})")).unwrap_or_default();
            // The skipped ones after the last good one can be to blame too.
            let history = self.history();
            let line = lineage(&history, first).unwrap_or_default();
            let suspects = line.iter().rev().skip(1).take_while(|checkpoint| state.skipped_ids.contains(&checkpoint.id));
            let suspects: Vec<&str> = suspects.map(|checkpoint| checkpoint.id.as_str()).collect();
            let doubt = if suspects.is_empty() { String::new() } else { format!(", unless it is one of those skipped: {}", suspects.join(", ")) };
            format!("First bad checkpoint is {first}{label}{doubt}")
        });
        BisectResult {
            success: true,
            done: state.first_bad_id.is_some(),
            current_id: state.current.clone(),
            first_bad_id: state.first_bad_id.clone(),
            remaining: u32::try_from(state.remaining.len()).unwrap_or(u32::MAX),
            steps: None,
            message,
        }
    }

    /// Writes the candidate into the worktree, and then saves the search.
    fn check_out_candidate(&self, state: &mut Bisect) -> anyhow::Result<()> {
        if let Some(current) = &state.current {
            let worktree = self.materialize(current, Some(&self.store.join("bisect-worktree")))?;
            if !worktree.success {
                anyhow::bail!(worktree.message.unwrap_or_else(|| format!("Could not materialize {current}")));
            }
            (state.worktree_id, state.worktree_path) = (worktree.worktree_id, worktree.path);
        }
        atomic::write(&self.store.join(FILENAME), format!("{}\n", js::stringify_pretty(state)?).as_bytes())
    }

    /// Searches between a good checkpoint, or else the start of the branch, and a bad one.
    pub fn start_bisect(&self, bad: &str, good: Option<&str>) -> anyhow::Result<BisectResult> {
        let history = self.history();
        let Some(line) = lineage(&history, bad) else { return Ok(failed(format!("No ancestor line for {bad}"))) };
        let ids: Vec<&str> = line.iter().map(|checkpoint| checkpoint.id.as_str()).collect();
        let base = self.state().active().map(|branch| branch.base_checkpoint_id.clone());
        let start = good.or_else(|| base.as_deref().filter(|base| ids.contains(base))).unwrap_or(ids[0]);
        let Some(at) = ids.iter().position(|id| *id == start) else {
            return Ok(failed(format!("Good checkpoint {start} is not an ancestor of {bad}")));
        };
        let remaining: Vec<String> = ids[at + 1..].iter().map(|id| (*id).to_owned()).collect();
        if remaining.is_empty() {
            return Ok(failed("Nothing to bisect between good and bad"));
        }
        let mut state = Bisect {
            bad_id: bad.into(),
            good_id: good.map(String::from),
            remaining,
            current: None,
            good_ids: good.map(String::from).into_iter().collect(),
            bad_ids: vec![bad.into()],
            skipped_ids: Vec::new(),
            worktree_id: None,
            worktree_path: None,
            first_bad_id: None,
            created_at: Some(clock::now_iso()),
        };
        state.settle();
        self.check_out_candidate(&mut state)?;
        self.audit(self.about(&state, "start").detail("remaining", state.remaining.len()));
        self.history_changed();
        Ok(self.describe_bisect(&state))
    }

    fn about(&self, state: &Bisect, step: &str) -> Event {
        let event = Event::success(Action::Bisect).detail("op", step);
        state.current.iter().fold(event, |event, current| event.resource(current))
    }

    /// Takes the answer for the current candidate and goes to the next one.
    pub fn mark_bisect(&self, verdict: BisectVerdict) -> anyhow::Result<BisectResult> {
        let Some(mut state) = self.bisect() else { return Ok(failed("No bisect in progress")) };
        if state.first_bad_id.is_none() {
            state.apply(verdict);
            self.check_out_candidate(&mut state)?;
            let step = match verdict {
                BisectVerdict::Good => "good",
                BisectVerdict::Bad => "bad",
                BisectVerdict::Skip => "skip",
            };
            let event = self.about(&state, step);
            self.audit(state.first_bad_id.iter().fold(event, |event, first| event.detail("firstBadId", first.as_str())));
            self.history_changed();
        }
        Ok(self.describe_bisect(&state))
    }

    /// Ends the search and deletes its worktree.
    pub fn reset_bisect(&self) -> anyhow::Result<CheckpointOutcome> {
        if let Some(id) = self.bisect().and_then(|state| state.worktree_id) {
            self.remove_worktree(&id)?;
        }
        match fs::remove_file(self.store.join(FILENAME)) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error).context("cannot delete the state of the bisect"),
            _ => {}
        }
        self.audit(Event::success(Action::Bisect).detail("op", "reset"));
        self.history_changed();
        Ok(CheckpointOutcome { success: true, message: None })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Workspace;
    use std::path::Path;

    /// Makes `count` checkpoints, the bad ones from `bad` on.
    fn line(count: usize, bad: usize) -> (Workspace, Vec<String>) {
        let ws = Workspace::new(&[]);
        let ids = (0..count)
            .map(|at| {
                ws.write("app.ts", format!("{} {at}\n", if at >= bad { "BAD" } else { "ok" }));
                ws.checkpoint(&format!("n{at}"))
            })
            .collect();
        (ws, ids)
    }

    /// Answers for each candidate until the search is done, and returns the number of steps.
    fn run(ws: &Workspace, skip: &[&String]) -> (BisectResult, usize) {
        let mut steps = 0;
        loop {
            let state = ws.engine.bisect().unwrap();
            if state.first_bad_id.is_some() {
                return (ws.engine.describe_bisect(&state), steps);
            }
            let text = fs::read_to_string(Path::new(&state.worktree_path.unwrap()).join("app.ts")).unwrap();
            let verdict = match state.current {
                Some(current) if skip.contains(&&current) => BisectVerdict::Skip,
                _ if text.contains("BAD") => BisectVerdict::Bad,
                _ => BisectVerdict::Good,
            };
            ws.engine.mark_bisect(verdict).unwrap();
            steps += 1;
        }
    }

    #[test]
    fn the_first_bad_checkpoint_is_found_by_halving() {
        let (ws, ids) = line(8, 4);
        let started = ws.engine.start_bisect(&ids[7], Some(&ids[0])).unwrap();
        assert!(started.success && !started.done && started.current_id.is_some());
        assert!(ws.engine.set_pinned(&ids[7], true).is_ok());
        let (found, steps) = run(&ws, &[]);
        assert_eq!((found.done, found.first_bad_id.as_ref()), (true, Some(&ids[4])));
        assert_eq!(found.message, Some(format!("First bad checkpoint is {} (n4)", ids[4])));
        assert!(steps <= 3);
        assert_eq!(ws.read("app.ts"), "BAD 7\n");
        assert!(ws.engine.reset_bisect().unwrap().success);
        assert!(ws.engine.bisect().is_none() && ws.engine.worktrees().is_empty() && !ws.engine.store.join("bisect-worktree").exists());
        assert_eq!(ws.engine.mark_bisect(BisectVerdict::Good).unwrap().message.as_deref(), Some("No bisect in progress"));
    }

    #[test]
    fn skipped_checkpoints_stay_suspects() {
        let (ws, ids) = line(5, 2);
        ws.engine.start_bisect(&ids[4], None).unwrap();
        let (found, _) = run(&ws, &[&ids[2]]);
        assert_eq!(found.first_bad_id.as_ref(), Some(&ids[3]));
        assert!(found.message.unwrap().ends_with(&format!("unless it is one of those skipped: {}", ids[2])));

        // 2.x found nothing when all were skipped.
        ws.engine.start_bisect(&ids[4], None).unwrap();
        let (found, _) = run(&ws, &ids.iter().collect::<Vec<_>>());
        assert_eq!((found.first_bad_id.as_ref(), ws.engine.worktrees().len()), (Some(&ids[4]), 1));
    }

    #[test]
    fn a_search_needs_a_good_checkpoint_before_the_bad_one() {
        let (ws, ids) = line(3, 1);
        for (bad, good, message) in [
            ("cp_x", None, "No ancestor line for cp_x".to_owned()),
            (&ids[0], Some(ids[2].as_str()), format!("Good checkpoint {} is not an ancestor of {}", ids[2], ids[0])),
            (&ids[1], Some(ids[1].as_str()), "Nothing to bisect between good and bad".into()),
        ] {
            assert_eq!(ws.engine.start_bisect(bad, good).unwrap(), failed(message));
        }
    }
}
