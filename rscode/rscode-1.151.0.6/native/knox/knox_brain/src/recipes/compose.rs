// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! P4.6: a larger request that two or three recipes cover together (`compose.ts`).
//!
//! They run one after the other, each with its own checkpoint and check, and a failure stops the rest. Only verified
//! recipes without slots take part, whose files do not overlap, and the user sees the plan first.

use super::matcher::Match;
use super::{Recipe, Status, StepKind};
use serde::Serialize;

pub const MAX_CHILDREN: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Child {
    pub id: String,
    pub title: String,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Plan {
    pub recipes: Vec<Child>,
    pub why: String,
}

fn written(recipe: &Recipe) -> Vec<String> {
    recipe.steps.iter().filter(|step| step.kind == StepKind::WriteFile).filter_map(|step| step.file()).map(str::to_owned).collect()
}

/// Takes the matches in their order, as long as their files do not overlap.
pub fn plan(matches: &[Match]) -> Option<Plan> {
    let mut recipes: Vec<Child> = Vec::new();
    for Match { recipe, .. } in matches.iter().filter(|it| it.replayable && it.recipe.status == Status::Verified && it.recipe.slots.is_empty()) {
        let paths = written(recipe);
        if !paths.is_empty() && recipes.len() < MAX_CHILDREN && recipes.iter().all(|child| child.paths.iter().all(|path| !paths.contains(path))) {
            recipes.push(Child { id: recipe.id.clone(), title: recipe.title.clone(), paths });
        }
    }
    let why = format!("{} disjoint recipes cover this request", recipes.len());
    (recipes.len() > 1).then_some(Plan { recipes, why })
}

/// The plan as the user reads it.
pub fn preview(plan: &Plan) -> String {
    let children = plan.recipes.iter().enumerate().map(|(at, child)| format!("{}. {} ({})\n", at + 1, child.title, child.paths.join(", ")));
    let children: String = children.collect();
    format!("Will run {} recipes in sequence:\n{children}Each has its own checkpoint and check. A failure stops the rest.", plan.recipes.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::matcher::Reason;
    use crate::recipes::tests::{recipe, write};
    use crate::recipes::{Slot, Step};

    fn found(title: &str, steps: Vec<Step>) -> Match {
        let recipe = Recipe { id: title.into(), title: title.into(), steps, ..recipe(title) };
        Match { recipe, score: 0.95, reason: Reason::FingerprintSimilar, why: "similar".into(), similarity: 0.9, fusion: 0.0, overlap: 0.0, replayable: true }
    }

    #[test]
    fn two_recipes_with_other_files_run_in_sequence() {
        let button = found("Create Button", vec![write("src/Button.tsx", "h1")]);
        let test = found("Add Button test", vec![write("src/Button.test.tsx", "h2")]);
        let made = plan(&[button.clone(), test]).unwrap();
        assert_eq!(made.why, "2 disjoint recipes cover this request");
        assert_eq!(
            preview(&made),
            "Will run 2 recipes in sequence:\n1. Create Button (src/Button.tsx)\n2. Add Button test (src/Button.test.tsx)\n\
             Each has its own checkpoint and check. A failure stops the rest."
        );
        let more = |n: usize| found(&n.to_string(), vec![write(&format!("{n}.ts"), "h")]);
        assert_eq!(plan(&[button, more(1), more(2), more(3)]).unwrap().recipes.len(), MAX_CHILDREN);
    }

    #[test]
    fn nothing_is_composed_from_these() {
        let button = found("Create Button", vec![write("src/Button.tsx", "h1")]);
        let overlap = found("Edit Button", vec![write("src/Button.tsx", "h2"), write("src/Button.css", "h3")]);
        let card = || found("Create Card", vec![write("src/Card.tsx", "h4")]);
        let mut slotted = card();
        slotted.recipe.slots.push(Slot { name: "componentName".into(), ..Slot::default() });
        let mut candidate = card();
        candidate.recipe.status = Status::Candidate;
        let suggested = Match { replayable: false, ..card() };
        let command = found("run tests", vec![Step::command("npm test")]);
        assert!(plan(&[button.clone(), card()]).is_some());
        for others in [vec![], vec![overlap], vec![slotted], vec![suggested], vec![command, candidate]] {
            assert_eq!(plan(&[vec![button.clone()], others].concat()), None);
        }
    }
}
