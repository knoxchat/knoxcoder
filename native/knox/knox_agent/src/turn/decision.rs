// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What to do with a recipe that matches a request, before any model is asked (MC-23, `core/agent/decisionEngine.ts`).
//!
//! The rules go from the safest to the riskiest, and each can only take automation away: a wrong replay is worse than a slow answer.

use knox_brain::recipes::matcher::{MIN_SCORE, Match, REPLAY_THRESHOLD, Reason};
use knox_brain::recipes::preconditions::{Failure, summary};
use knox_brain::recipes::{Scope, Status, StepKind};
use knox_util::js;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The files come from the recipe, without a model.
    Exact,
    /// A model writes only what differs.
    Adapt,
    /// The recipe is an example in the prompt.
    Suggest,
    /// A turn as any other.
    Generate,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Adapt => "adapt",
            Self::Suggest => "suggest",
            Self::Generate => "generate",
        }
    }

    pub fn replays(self) -> bool {
        matches!(self, Self::Exact | Self::Adapt)
    }
}

/// `knoxchat.recipes.autoReplay`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutoReplay {
    #[default]
    Off,
    Ask,
    /// Only what is the same byte for byte runs without a question.
    Exact,
    Adapt,
}

impl AutoReplay {
    /// Anything unknown is off.
    pub fn parse(setting: &str) -> Self {
        match setting {
            "ask" => Self::Ask,
            "exact" => Self::Exact,
            "adapt" => Self::Adapt,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ask => "ask",
            Self::Exact => "exact",
            Self::Adapt => "adapt",
        }
    }

    fn may_adapt(self) -> bool {
        matches!(self, Self::Ask | Self::Adapt)
    }
}

/// The files that a recipe writes, compared with the state it was captured in (MC-36).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Drift {
    #[default]
    None,
    /// They changed, and both changes fit together.
    Mergeable,
    Changed,
}

/// Where the values for the slots of the recipe come from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotState {
    pub unfilled: usize,
    /// Not in the request itself.
    pub guessed: usize,
    /// Different from what the recipe was captured with.
    pub changed: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Input<'a> {
    pub matched: Option<&'a Match>,
    /// The checks that did not hold; `None`: not checked, which refuses a replay.
    pub failures: Option<&'a [Failure]>,
    /// The request is long and has much code in it.
    pub is_hard: bool,
    pub auto_replay: AutoReplay,
    pub slots: SlotState,
    pub drift: Drift,
    /// Reverts that still count.
    pub recent_reverts: i64,
    /// Matches that could be replayed.
    pub replayable: usize,
    /// Recipes that would run one after the other.
    pub composed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub mode: Mode,
    /// For the user and the log.
    pub why: String,
    pub needs_confirmation: bool,
}

impl Decision {
    fn new(mode: Mode, why: impl Into<String>) -> Self {
        Self { mode, why: why.into(), needs_confirmation: false }
    }

    fn suggest(why: impl Into<String>) -> Self {
        Self::new(Mode::Suggest, why)
    }
}

pub fn decide(input: &Input<'_>) -> Decision {
    let Some(found) = input.matched else { return Decision::new(Mode::Generate, "no verified recipe matches this task") };
    let recipe = &found.recipe;
    if recipe.status != Status::Verified {
        return Decision::new(Mode::Generate, format!("recipe is {}, not verified", recipe.status));
    }
    if found.score < MIN_SCORE {
        return Decision::new(Mode::Generate, format!("match score {} is too low", js::number_to_string(found.score)));
    }
    if input.auto_replay == AutoReplay::Off {
        return Decision::suggest("auto-replay is off; using the recipe as a hint");
    }
    if let Some(failures) = input.failures.filter(|failures| !failures.is_empty()) {
        let reasons: Vec<&str> = failures.iter().map(|failure| failure.reason.as_str()).collect();
        return Decision::suggest(if recipe.scope == Scope::Global { format!("global recipe refused ({})", reasons.join("; ")) } else { summary(failures) });
    }
    if !found.replayable || found.score < REPLAY_THRESHOLD {
        let title = if recipe.title.is_empty() { &recipe.intent_fingerprint } else { &recipe.title };
        let overlap = js::round(found.similarity * 100.0);
        return Decision::suggest(format!("similar to \"{title}\", {overlap}% overlap, not reused; using the recipe as a hint"));
    }
    if input.failures.is_none() {
        return Decision::suggest("preconditions were not checked; replay refused");
    }
    if input.recent_reverts > 0 {
        return Decision::suggest(format!("recipe was reverted {}x; never replayed blindly", input.recent_reverts));
    }

    // It may be replayed. Only what is the same byte for byte may run without a question.
    let is_exact = found.reason == Reason::FingerprintExact;
    let SlotState { unfilled, guessed, changed } = input.slots;
    let (mode, mut why, mut asks) = if unfilled > 0 {
        (Mode::Exact, format!("{unfilled} slot{} need values", if unfilled == 1 { "" } else { "s" }), true)
    } else if guessed > 0 {
        (Mode::Exact, "slot values were inferred; confirm before replay".into(), true)
    } else if changed > 0 {
        (Mode::Exact, "verified recipe, slots filled from the request, preconditions pass".into(), true)
    } else if input.drift == Drift::Mergeable {
        (Mode::Exact, "target files changed; a clean merge is available".into(), true)
    } else if input.drift == Drift::Changed {
        if !input.auto_replay.may_adapt() {
            return Decision::suggest("target files changed; adapt is off, using the recipe as a hint");
        }
        (Mode::Adapt, "target files changed since the recipe was captured".into(), true)
    } else if !is_exact {
        if !input.auto_replay.may_adapt() {
            return Decision::suggest("similar intent; adapt is off, using the recipe as a hint");
        }
        (Mode::Adapt, "similar intent; recipe needs a small adaptation".into(), true)
    } else if recipe.slots.is_empty() {
        (Mode::Exact, "verified recipe, same intent, preconditions pass".into(), false)
    } else {
        (Mode::Exact, "verified recipe, slots filled from the request, preconditions pass".into(), false)
    };
    if mode == Mode::Adapt && input.is_hard {
        return Decision::suggest("task is hard; adapting a recipe is too risky, using it as a hint");
    }
    let mut ask_because = |reason: &str| {
        why = format!("{why}; {reason}");
        asks = true;
    };
    if input.composed > 1 {
        ask_because(&format!("{} disjoint recipes will run in sequence", input.composed));
    }
    if input.replayable > 1 {
        ask_because(&format!("{} recipes match", input.replayable));
    }
    if !recipe.steps.is_empty() && recipe.steps.iter().all(|step| step.kind == StepKind::Command) {
        ask_because("command recipe asks before run");
    }
    let why = format!("{why} (used {}x, {} reverts)", recipe.stats.ok, recipe.stats.reverted);
    Decision { mode, why, needs_confirmation: asks || input.auto_replay == AutoReplay::Ask }
}

#[cfg(test)]
mod tests;
