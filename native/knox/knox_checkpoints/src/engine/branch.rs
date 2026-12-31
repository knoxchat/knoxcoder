// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Lines of checkpoints (CP-24): how the index saves them, which checkpoints lead to one, and where a new one goes
//! (`branchLogic.ts`, `branches.ts`).

use super::State;
use crate::id;
use crate::model::{Branch, Checkpoint, Detached};
use crate::time::Time;
use indexmap::IndexMap;
use knox_util::js;
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

pub const MAIN: &str = "main";

/// The oldest first.
pub fn by_creation(a: &Checkpoint, b: &Checkpoint) -> Ordering {
    a.created.cmp(&b.created).then_with(|| js::locale_compare(&a.id, &b.id))
}

/// The branches of an index file, without those that make no sense.
pub fn parse_all(value: Option<&Value>) -> Vec<Branch> {
    value.and_then(Value::as_array).into_iter().flatten().filter_map(|branch| parse(branch.as_object()?)).collect()
}

fn text<'a>(object: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    object.get(key)?.as_str().filter(|text| !js::trim(text).is_empty())
}

fn parse(object: &Map<String, Value>) -> Option<Branch> {
    let created_at = match object.get("createdAt") {
        Some(Value::String(date)) => Time::parse(date)?,
        Some(Value::Number(ms)) => Time(ms.as_f64()? as i64),
        _ => Time::now(),
    };
    Some(Branch {
        id: text(object, "id")?.into(),
        name: js::trim(text(object, "name")?).into(),
        head_checkpoint_id: text(object, "headCheckpointId")?.into(),
        base_checkpoint_id: text(object, "baseCheckpointId")?.into(),
        parent_branch_id: text(object, "parentBranchId").map(String::from),
        created_at,
        description: object.get("description").and_then(Value::as_str).map(String::from),
    })
}

pub fn parse_detached(value: Option<&Value>) -> Option<Detached> {
    let object = value?.as_object()?;
    let trimmed = |key: &str| text(object, key).map(|text| js::trim(text).to_owned());
    Some(Detached { checkpoint_id: trimmed("checkpointId")?, previous_branch_id: trimmed("previousBranchId") })
}

/// `main`, or whatever line has no parent.
pub fn default_branch(branches: &[Branch]) -> Option<&Branch> {
    let root = |branch: &&Branch| branch.parent_branch_id.is_none();
    branches.iter().find(|branch| branch.name == MAIN && root(branch)).or_else(|| branches.iter().find(root)).or_else(|| branches.first())
}

/// The branches that a history names, for an index that was lost. Their names are lost with it.
pub fn from_history(history: &[Checkpoint]) -> Vec<Branch> {
    let mut lines: IndexMap<&str, Vec<&Checkpoint>> = IndexMap::new();
    for checkpoint in history {
        if let Some(branch) = checkpoint.branch_id.as_deref().filter(|id| !id.is_empty()) {
            lines.entry(branch).or_default().push(checkpoint);
        }
    }
    let branch = |(id, mut line): (&str, Vec<&Checkpoint>)| {
        line.sort_by(|a, b| by_creation(a, b));
        let (oldest, newest) = (line.first()?, line.last()?);
        Some(Branch {
            id: id.into(),
            name: id.into(),
            head_checkpoint_id: newest.id.clone(),
            base_checkpoint_id: oldest.parent_checkpoint_id.as_ref().unwrap_or(&oldest.id).clone(),
            created_at: oldest.created,
            ..Branch::default()
        })
    };
    lines.into_iter().filter_map(branch).collect()
}

/// Every checkpoint without a parent made up to `target`, the oldest first. 2.x took the others too, so that the changes of
/// a branch or of an imported line got into an old line.
fn chronological_up_to<'a>(history: &'a [Checkpoint], target: &str) -> Option<Vec<&'a Checkpoint>> {
    let mut sorted: Vec<&Checkpoint> = history.iter().filter(|checkpoint| parent(checkpoint).is_none()).collect();
    sorted.sort_by(|a, b| by_creation(a, b));
    let at = sorted.iter().position(|checkpoint| checkpoint.id == target)?;
    sorted.truncate(at + 1);
    Some(sorted)
}

fn parent(checkpoint: &Checkpoint) -> Option<&str> {
    checkpoint.parent_checkpoint_id.as_deref().filter(|id| !id.is_empty())
}

/// The checkpoints whose changes give the state at `target`, the oldest first. It follows the parents, so that a line does
/// not get the later changes of another one. Checkpoints from before branches have no parent: all older ones of them count.
pub fn lineage<'a>(history: &'a [Checkpoint], target: &str) -> Option<Vec<&'a Checkpoint>> {
    let by_id: HashMap<&str, &Checkpoint> = history.iter().map(|checkpoint| (checkpoint.id.as_str(), checkpoint)).collect();
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut next = Some(*by_id.get(target)?);
    while let Some(checkpoint) = next.filter(|checkpoint| seen.insert(checkpoint.id.as_str())) {
        chain.push(checkpoint);
        next = parent(checkpoint).and_then(|id| by_id.get(id).copied());
    }
    let root = *chain.last()?;
    if parent(root).is_none() {
        chain.pop();
        chain.extend(chronological_up_to(history, &root.id)?.into_iter().rev());
    }
    chain.reverse();
    Some(chain)
}

/// Every checkpoint that led to `target`, itself too, also through the other parents of merges.
pub fn ancestors<'a>(history: &'a [Checkpoint], target: &str) -> HashSet<&'a str> {
    let (mut found, mut open) = (HashSet::new(), vec![target.to_owned()]);
    while let Some(next) = open.pop() {
        for checkpoint in lineage(history, &next).into_iter().flatten().rev() {
            if !found.insert(checkpoint.id.as_str()) {
                break;
            }
            open.extend(checkpoint.parent_checkpoint_ids.iter().flatten().filter(|id| !found.contains(id.as_str())).cloned());
        }
    }
    found
}

/// The checkpoint that `target` was measured against.
pub fn predecessor<'a>(history: &'a [Checkpoint], target: &Checkpoint) -> Option<&'a Checkpoint> {
    match parent(target) {
        Some(id) => history.iter().find(|checkpoint| checkpoint.id == id),
        None => history.iter().filter(|other| parent(other).is_none() && by_creation(other, target).is_lt()).max_by(|a, b| by_creation(a, b)),
    }
}

/// The checkpoints that come right after `target` in some [`lineage`]. They need its changes when it is deleted.
pub fn successors<'a>(history: &'a [Checkpoint], target: &Checkpoint) -> Vec<&'a Checkpoint> {
    let mut next: Vec<&Checkpoint> = history.iter().filter(|checkpoint| parent(checkpoint) == Some(&target.id)).collect();
    if parent(target).is_none() {
        let after = history.iter().filter(|other| parent(other).is_none() && by_creation(target, other).is_lt());
        next.extend(after.min_by(|a, b| by_creation(a, b)));
    }
    next
}

impl State {
    /// The position of the default branch, which is made when there is none. `new` is a checkpoint for a store without any.
    pub(super) fn ensure_default(&mut self, new: &str, own: impl Fn(&Checkpoint) -> bool) -> usize {
        let default = default_branch(&self.branches).map(|branch| branch.id.clone());
        let at = default.and_then(|id| self.branches.iter().position(|branch| branch.id == id)).unwrap_or_else(|| {
            let mut history = self.history.iter().filter(|checkpoint| own(checkpoint));
            let oldest = history.next();
            let latest = history.last().or(oldest);
            self.branches.push(Branch {
                id: id::new_branch_id(),
                name: MAIN.into(),
                head_checkpoint_id: latest.map_or(new, |latest| &latest.id).into(),
                base_checkpoint_id: oldest.map_or(new, |oldest| &oldest.id).into(),
                created_at: oldest.map_or_else(Time::now, |oldest| oldest.created),
                description: Some("Default checkpoint line".into()),
                ..Branch::default()
            });
            self.branches.len() - 1
        });
        self.active_branch.get_or_insert_with(|| self.branches[at].id.clone());
        at
    }

    pub fn branch(&self, id: &str) -> Option<&Branch> {
        self.branches.iter().find(|branch| branch.id == id)
    }

    /// The branch that new checkpoints go to, unless a checkpoint is checked out (`getActiveBranch`).
    pub fn active(&self) -> Option<&Branch> {
        self.active_branch.as_deref().and_then(|id| self.branch(id)).or_else(|| default_branch(&self.branches))
    }

    /// Gives a new checkpoint its parent and branch, and moves the head to it. `own` are the checkpoints of the folder.
    pub fn bind(&mut self, checkpoint: &mut Checkpoint, own: impl Fn(&Checkpoint) -> bool) {
        if let Some(detached) = &mut self.detached {
            let parent = std::mem::replace(&mut detached.checkpoint_id, checkpoint.id.clone());
            if !parent.is_empty() && parent != checkpoint.id {
                checkpoint.parent_checkpoint_id = Some(parent);
            }
            return;
        }
        let active = self.active_branch.as_ref().and_then(|id| self.branches.iter().position(|branch| branch.id == *id));
        let at = active.unwrap_or_else(|| self.ensure_default(&checkpoint.id, &own));
        let branch = &mut self.branches[at];
        let history = || self.history.iter().filter(|checkpoint| own(checkpoint));
        let head = history().find(|checkpoint| checkpoint.id == branch.head_checkpoint_id);
        let previous = head.or_else(|| history().max_by_key(|checkpoint| checkpoint.created));
        checkpoint.parent_checkpoint_id = previous.filter(|previous| previous.id != checkpoint.id).map(|previous| previous.id.clone());
        checkpoint.branch_id = Some(branch.id.clone());
        branch.head_checkpoint_id.clone_from(&checkpoint.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn checkpoint(id: &str, day: i64, parent: Option<&str>, branch: Option<&str>) -> Checkpoint {
        Checkpoint {
            id: id.into(),
            created: Time(day * 86_400_000),
            parent_checkpoint_id: parent.map(String::from),
            branch_id: branch.map(String::from),
            ..Checkpoint::default()
        }
    }

    fn line(history: &[Checkpoint], id: &str) -> Option<Vec<String>> {
        lineage(history, id).map(|line| line.into_iter().map(|checkpoint| checkpoint.id.clone()).collect())
    }

    #[test]
    fn damaged_branches_are_left_out() {
        let saved = json!([
            {"id": "br_one", "name": " main ", "headCheckpointId": "cp_a", "baseCheckpointId": "cp_a", "createdAt": "2026-08-17T00:00:00.000Z"},
            {"id": "br_two", "name": "x", "headCheckpointId": "cp_a", "baseCheckpointId": "cp_a", "createdAt": "someday"},
            {"id": "nope"},
            null,
        ]);
        let branches = parse_all(Some(&saved));
        assert_eq!(branches.iter().map(|branch| (branch.id.as_str(), branch.name.as_str())).collect::<Vec<_>>(), [("br_one", MAIN)]);
        assert_eq!(parse_all(None), []);
        assert_eq!(parse_detached(Some(&json!({"checkpointId": " cp_a ", "previousBranchId": ""}))).unwrap().checkpoint_id, "cp_a");
        assert_eq!(parse_detached(Some(&json!({"checkpointId": " "}))), None);
    }

    #[test]
    fn without_parents_everything_older_counts() {
        let history = [checkpoint("cp_1", 1, None, None), checkpoint("cp_3", 3, None, None), checkpoint("cp_2", 2, None, None)];
        assert_eq!(line(&history, "cp_2").unwrap(), ["cp_1", "cp_2"]);
        assert_eq!(line(&history, "missing"), None);
    }

    #[test]
    fn a_line_does_not_see_another_branch() {
        let history = [
            checkpoint("cp_1", 1, None, None),
            checkpoint("cp_2", 2, Some("cp_1"), Some("br_main")),
            checkpoint("cp_feat", 3, Some("cp_2"), Some("br_feat")),
            checkpoint("cp_main2", 4, Some("cp_2"), Some("br_main")),
        ];
        assert_eq!(line(&history, "cp_feat").unwrap(), ["cp_1", "cp_2", "cp_feat"]);
        assert_eq!(line(&history, "cp_main2").unwrap(), ["cp_1", "cp_2", "cp_main2"]);
        // After the one in the middle was deleted.
        let history = [checkpoint("cp_1", 1, None, None), checkpoint("cp_3", 3, Some("cp_1"), None)];
        assert_eq!(line(&history, "cp_3").unwrap(), ["cp_1", "cp_3"]);
        let lost = from_history(&[checkpoint("cp_2", 2, Some("cp_1"), Some("br_x")), checkpoint("cp_3", 3, Some("cp_2"), Some("br_x"))]);
        assert_eq!((lost[0].name.as_str(), lost[0].head_checkpoint_id.as_str(), lost[0].base_checkpoint_id.as_str()), ("br_x", "cp_3", "cp_1"));
    }

    #[test]
    fn a_new_checkpoint_goes_on_the_active_line() {
        let mut state = State { history: vec![checkpoint("cp_old", 1, None, None)], ..State::default() };
        let mut first = checkpoint("cp_1", 2, None, None);
        state.bind(&mut first, |_| true);
        assert_eq!(first.parent_checkpoint_id.as_deref(), Some("cp_old"));
        let main = &state.branches[0];
        assert_eq!((main.name.as_str(), main.base_checkpoint_id.as_str(), main.head_checkpoint_id.as_str()), (MAIN, "cp_old", "cp_1"));
        assert_eq!((state.active_branch.as_deref(), first.branch_id.as_deref()), (Some(main.id.as_str()), Some(main.id.as_str())));

        state.history.push(first);
        state.detached = Some(Detached { checkpoint_id: "cp_old".into(), previous_branch_id: None });
        let mut apart = checkpoint("cp_2", 3, None, None);
        state.bind(&mut apart, |_| true);
        assert_eq!((apart.parent_checkpoint_id.as_deref(), apart.branch_id), (Some("cp_old"), None));
        assert_eq!(state.detached.unwrap().checkpoint_id, "cp_2");
        assert_eq!(state.branches[0].head_checkpoint_id, "cp_1");
    }
}
