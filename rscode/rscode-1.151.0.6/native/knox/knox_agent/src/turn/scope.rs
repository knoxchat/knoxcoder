// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What one turn knows of the project and the editor (`core/context/turnScope.ts`).
//!
//! In 2.x this was state behind an `AsyncLocalStorage`. Here it is a value that the turn owns and passes on: a clone for a subagent
//! starts with what the parent knows, and neither sees what the other changes.

use super::budget::{Block, Kind, fit};
use super::rust_policy;
use knox_llm::messages::construct::Injects;
use knox_tools::context::Turn;
use knox_types::AgentProfile;
use knox_util::js;

#[derive(Clone, Debug, Default)]
pub struct TurnScope {
    /// The card of the codebase, as the prompt shows it. Empty: none.
    pub codebase_card: String,
    /// From [`turn_context`](super::turn_context).
    pub turn_context: String,
    /// The end of the serial console or `dmesg`.
    pub serial: String,
    /// What the tools know of the turn. Its `rust_policy` puts the rules for Rust in the prompt too (RL-19).
    pub tools: Turn,
    /// What Jev decided for the profile `auto`.
    pub confirmed_profile: Option<AgentProfile>,
}

impl TurnScope {
    fn blocks(&self, plan: Option<&str>) -> Vec<Block> {
        let rust = if self.tools.rust_policy { rust_policy::text() } else { String::new() };
        vec![
            Block::new(Kind::Cards, &*self.codebase_card),
            Block::new(Kind::Cards, rust),
            Block::new(Kind::TurnContext, &*self.turn_context),
            Block::new(Kind::Plan, plan.unwrap_or_default()),
            Block::new(Kind::Serial, &*self.serial),
        ]
    }

    /// The system messages of a turn within `cap` tokens, for [`construct_messages`](knox_llm::messages::construct::construct_messages).
    /// `plan` is the text of the session's plan.
    pub fn injects(&self, plan: Option<&str>, cap: usize) -> Injects {
        let (stable, volatile): (Vec<Block>, Vec<Block>) = fit(self.blocks(plan), cap).into_iter().partition(|block| block.kind == Kind::Cards);
        let texts = |blocks: Vec<Block>| blocks.into_iter().map(|block| block.text).collect();
        Injects { stable: texts(stable), volatile: texts(volatile) }
    }

    /// What a subagent is told of the project, each after an empty line. The turn context is about what the user looks at, and is not in
    /// it.
    pub fn for_child(&self) -> String {
        let rust = if self.tools.rust_policy { rust_policy::text() } else { String::new() };
        let parts = [&self.codebase_card, &rust, &self.serial].map(|part| js::trim(part));
        parts.into_iter().filter(|part| !part.is_empty()).map(|part| format!("\n\n{part}")).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::budget::estimate_tokens;

    #[test]
    fn a_child_starts_with_the_scope_of_its_parent() {
        let mut parent = TurnScope { codebase_card: "parent".into(), ..Default::default() };
        let mut child = parent.clone();
        assert_eq!(child.codebase_card, "parent");
        child.codebase_card = "child".into();
        child.tools.rust_policy = true;
        assert_eq!(parent.codebase_card, "parent");
        assert!(!parent.tools.rust_policy);
        parent.codebase_card = "later".into();
        assert_eq!(child.codebase_card, "child");
    }

    #[test]
    fn the_prompt_starts_with_what_stays_the_same() {
        let mut scope =
            TurnScope { codebase_card: "## Codebase Card\nBuild: make".into(), turn_context: "## Turn Context\nActive: a.rs".into(), ..Default::default() };
        scope.tools.rust_policy = true;
        scope.serial = "## Serial / dmesg\npanic".into();
        let injects = scope.injects(Some("## Task Execution Plan\n- 1. Fix"), 12_000);
        assert_eq!(injects.stable, ["## Codebase Card\nBuild: make".to_string(), rust_policy::text()]);
        assert_eq!(injects.volatile, ["## Turn Context\nActive: a.rs", "## Task Execution Plan\n- 1. Fix", "## Serial / dmesg\npanic"]);
        assert_eq!(scope.for_child(), format!("\n\n## Codebase Card\nBuild: make\n\n{}\n\n## Serial / dmesg\npanic", rust_policy::text()));
        assert_eq!(TurnScope::default().for_child(), "");
    }

    #[test]
    fn the_plan_stays_when_the_rest_does_not_fit() {
        let scope = TurnScope {
            codebase_card: format!("## Codebase Card\n{}", "C".repeat(4_000)),
            turn_context: format!("## Turn Context\n{}", "T".repeat(4_000)),
            ..Default::default()
        };
        let injects = scope.injects(Some("## Task Execution Plan\nKeep this plan"), 1_500);
        let texts: Vec<&String> = injects.stable.iter().chain(&injects.volatile).collect();
        assert!(texts.iter().map(|text| estimate_tokens(text)).sum::<usize>() <= 1_500);
        assert!(texts.iter().any(|text| text.contains("Keep this plan")));
    }
}
