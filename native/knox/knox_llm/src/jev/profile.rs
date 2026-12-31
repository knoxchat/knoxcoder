// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The agent profile for the setting `auto` (`core/jev/profileConfirm.ts`). The files of the workspace decide, and Jev is asked
//! where they do not: a kernel tree with a `Cargo.toml` can be worked on as either, and a turn can be Rust work anywhere.

use super::answer::Answers;
use super::questions::questions;
use super::turn::DIFFICULT;
use super::{Jev, LOG, Purpose};
use anyhow::Result;
use knox_config::agent_profile::{WorkspaceHints, resolve};
use knox_types::{AgentProfile, CancellationToken};
use knox_util::js;
use serde_json::{Value, json};

const CONFIDENCE_FLOOR: f64 = 0.55;
const OVERRIDE_CONFIDENCE: f64 = 0.7;

/// The profile without Jev.
pub(super) fn own_profile(hints: WorkspaceHints) -> AgentProfile {
    resolve(Some(AgentProfile::Auto), hints)
}

pub(super) fn leaves_a_doubt(hints: WorkspaceHints) -> bool {
    hints.disagree() || own_profile(hints) == AgentProfile::Default
}

pub(super) fn state(hints: WorkspaceHints) -> Value {
    json!({ "systems": hints.systems, "cargo": hints.cargo })
}

/// `composeAutoProfile`: the profile after Jev answered `profile` and `difficulty`.
pub(super) fn judged_profile(hints: WorkspaceHints, answers: &Answers) -> AgentProfile {
    let own = own_profile(hints);
    let (choice, confidence) = match answers.choice("profile") {
        Some(("rust", confidence)) => (AgentProfile::Rust, confidence),
        Some(("systems", confidence)) => (AgentProfile::Systems, confidence),
        _ => return own,
    };
    let difficult = || answers.score("difficulty").is_some_and(|(score, _)| score >= DIFFICULT);
    let convinced = confidence >= OVERRIDE_CONFIDENCE || hints.disagree() || (own == AgentProfile::Default && difficult());
    if confidence >= CONFIDENCE_FLOOR && convinced { choice } else { own }
}

impl Jev {
    /// The profile for a run that starts without a judged turn.
    pub async fn confirm_auto_profile(&self, hints: WorkspaceHints, user_message: &str, cancel: &CancellationToken) -> Result<AgentProfile> {
        let runtime = self.runtime();
        if !runtime.can_ask() || !leaves_a_doubt(hints) {
            return Ok(own_profile(hints));
        }
        let asked = json!({ "user_message": js::truncate(user_message, 8_000), "workspace_hints": state(hints) });
        let answers = self.ask(&runtime, Purpose::Unspecified, &asked, questions(&["profile", "difficulty"]), None, cancel).await;
        let Some(answers) = runtime.lenient("auto profile", answers)? else {
            return Ok(own_profile(hints));
        };
        let confirmed = judged_profile(hints, &answers);
        LOG.info(format!("auto profile heuristic={:?} confirmed={confirmed:?} answer={:?}", own_profile(hints), answers.choice("profile")));
        Ok(confirmed)
    }
}
