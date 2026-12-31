// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The built-in kinds of child agents (`profiles.ts`): their tools, their limits and what they are told.

use knox_config::tool_names;
use knox_types::Tool;
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Profile {
    #[default]
    Explore,
    General,
    Review,
    RustReview,
    RustBorrowck,
    RustArchitect,
}

const ABSOLUTE_CAP: u32 = 40;
const SYSTEMS_ABSOLUTE_CAP: u32 = 200;

/// A child starts no other child, and nobody is there to answer its questions (I-3 of the Department's contract).
const BLOCKED_TOOLS: [&str; 2] = [tool_names::TASK, tool_names::ASK_USER];

const EVERY_CHILD: &str = "You are a child agent. Complete only the assigned task. \
    Return a concise summary the parent agent can use. Do not greet the user. \
    Prefer tools over guessing. Do not spawn further subagents.";

impl Profile {
    /// `None`: no profile has this name.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "explore" => Self::Explore,
            "general" => Self::General,
            "review" => Self::Review,
            "rust-review" => Self::RustReview,
            "rust-borrowck" => Self::RustBorrowck,
            "rust-architect" => Self::RustArchitect,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Explore => "explore",
            Self::General => "general",
            Self::Review => "review",
            Self::RustReview => "rust-review",
            Self::RustBorrowck => "rust-borrowck",
            Self::RustArchitect => "rust-architect",
        }
    }

    pub fn is_readonly(self) -> bool {
        !matches!(self, Self::General | Self::RustArchitect)
    }

    /// Rounds of tools: as many as asked for, up to a cap. Systems work, such as on a kernel, needs more (HL-37).
    pub fn max_steps(self, asked: Option<&Value>, systems: bool) -> u32 {
        let asked = asked.and_then(Value::as_f64).filter(|steps| *steps > 0.0);
        let cap = if systems { SYSTEMS_ABSOLUTE_CAP } else { ABSOLUTE_CAP };
        match (asked, self, systems) {
            (Some(steps), ..) => (steps as u32).min(cap),
            (None, Self::General, true) => 80,
            (None, _, true) => 40,
            (None, Self::General, false) => 20,
            (None, Self::RustArchitect, false) => 16,
            (None, _, false) => 12,
        }
    }

    /// Whether a child of this kind may have the tool. One that only reads may recall memories; the tool does not let it store any.
    pub fn allows(self, tool: &Tool) -> bool {
        !BLOCKED_TOOLS.contains(&tool.name()) && (!self.is_readonly() || tool.readonly || tool.name() == tool_names::MEMORY)
    }

    pub fn system_prompt(self) -> String {
        let own = match self {
            Self::Explore => {
                "Profile: explore (read-only). Answer codebase questions. Do not edit files or run mutating commands. \
                 You may recall or search memory; do not store or delete memories."
            }
            Self::Review => {
                "Profile: review (read-only). Focus on diffs, risks, and concrete findings. Do not edit files. \
                 You may recall or search memory; do not store or delete memories."
            }
            Self::RustReview => {
                "Profile: rust-review (read-only, adversarial). Hunt unwrap/expect, unjustified .clone()/Arc/Mutex/RefCell, missing #[must_use], \
                 non-Send futures, missing // SAFETY:, test weakening, public API docs/examples, semver, and traits/generics with one impl. \
                 Do not edit files."
            }
            Self::RustBorrowck => {
                "Profile: rust-borrowck (read-only). Restate the ownership graph. Remedy menu only: split borrows, index access, std::mem::take, \
                 pass &mut down, restructure, arena/slotmap — not sprinkle clone. Point at rustc --explain / the Nomicon; do not dump The Book. \
                 Do not edit files."
            }
            Self::RustArchitect => {
                "Profile: rust-architect. No implementation until a short ADR via builtin_plan (or a markdown ADR path the user already uses): \
                 data layout, ownership topology, error type, module boundaries. Stay scoped to the design."
            }
            Self::General => "Profile: general. You may use write tools for this unit of work. Stay scoped to the prompt.",
        };
        format!("{EVERY_CHILD} {own}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Offer, basic_tools};
    use serde::Deserialize;

    const ALL: [Profile; 6] = [Profile::Explore, Profile::General, Profile::Review, Profile::RustReview, Profile::RustBorrowck, Profile::RustArchitect];

    #[derive(Deserialize)]
    struct Row {
        name: String,
        prompt: String,
        /// Steps for what was asked for, without and with a systems workspace.
        steps: Vec<(Value, u32, u32)>,
        tools: Vec<String>,
    }

    /// Prompts, limits and tools are those of 2.x.
    #[test]
    fn profiles_are_those_of_2x() {
        let rows: Vec<Row> = serde_json::from_str(include_str!("../../fixtures/profiles.json")).unwrap();
        let offered = Offer { systems: true, ..Offer::default() }.select(basic_tools());
        assert_eq!(rows.iter().map(|row| row.name.as_str()).collect::<Vec<_>>(), ALL.map(Profile::name));
        for (row, profile) in rows.into_iter().zip(ALL) {
            assert_eq!((Profile::parse(&row.name), profile.system_prompt()), (Some(profile), row.prompt));
            for (asked, steps, systems) in row.steps {
                let asked = Some(&asked);
                assert_eq!((profile.max_steps(asked, false), profile.max_steps(asked, true)), (steps, systems), "{} {asked:?}", row.name);
            }
            let tools: Vec<_> = offered.iter().filter(|tool| profile.allows(tool)).map(|tool| tool.name()).collect();
            assert_eq!(tools, row.tools, "{}", row.name);
        }
        assert_eq!(Profile::parse("nope"), None);
    }

    /// I-3 and I-4: no child starts children, and one that reads has no tool that writes.
    #[test]
    fn a_profile_does_not_widen() {
        for profile in ALL {
            for tool in crate::registry::all().map(|tool| tool.definition()).filter(|tool| profile.allows(tool)) {
                assert!(tool.name() != tool_names::TASK && tool.name() != tool_names::ASK_USER);
                assert!(!profile.is_readonly() || tool.readonly || tool.name() == tool_names::MEMORY, "{} may not have {}", profile.name(), tool.name());
            }
        }
    }
}
