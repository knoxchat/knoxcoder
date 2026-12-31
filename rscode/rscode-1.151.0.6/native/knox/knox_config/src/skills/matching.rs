// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which skills to name in a turn (K-074). Words that a message shares with a name and a description decide; the model loads the
//! text of a skill itself, so a hint only has names and one line each.

use super::Skill;
use crate::agent_profile::WorkspaceKind;
use knox_types::AgentProfile;
use knox_util::js;
use std::cmp::Ordering;
use std::collections::HashSet;

/// Skills in one hint.
const MAX_HINTS: usize = 3;
const MIN_SCORE: f64 = 0.18;
const DESCRIPTION_LENGTH: usize = 120;

const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "to", "of", "in", "on", "for", "with", "is", "are", "be", "this", "that", "it", "as", "at", "by", "from", "use", "using",
    "please", "help", "me", "my", "your",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkillMatch<'a> {
    pub skill: &'a Skill,
    /// 0 to 1.
    pub score: f64,
}

fn tokenize(text: &str) -> Vec<String> {
    let lower = text.to_lowercase();
    let tokens = lower.split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || "_./+-".contains(c)));
    tokens.filter(|token| token.len() >= 2 && !STOP_WORDS.contains(token)).map(str::to_string).collect()
}

fn score(message: &[String], skill: &Skill) -> f64 {
    let name = tokenize(&skill.name.replace(['-', '_'], " "));
    let words: HashSet<String> = name.iter().cloned().chain(tokenize(&skill.description)).collect();
    if message.is_empty() || words.is_empty() {
        return 0.0;
    }
    // `refactoring` is about `refactor`.
    let is_similar = |token: &str| words.iter().any(|word| word.len() >= 4 && token.len() >= 4 && (word.contains(token) || token.contains(word.as_str())));
    let hit = |token: &String| f64::from(u8::from(words.contains(token))) + if is_similar(token) { 0.5 } else { 0.0 };
    let hits: f64 = message.iter().map(hit).sum();
    let boost = if message.iter().any(|token| name.contains(token)) { 0.25 } else { 0.0 };
    (hits / message.len() as f64 + boost).min(1.0)
}

/// The skills that fit a message with at least `min_score`, best first.
pub fn rank<'a>(message: &str, skills: impl IntoIterator<Item = &'a Skill>, min_score: f64) -> Vec<SkillMatch<'a>> {
    let message = tokenize(message);
    if message.is_empty() {
        return Vec::new();
    }
    let scored = skills.into_iter().map(|skill| SkillMatch { skill, score: score(&message, skill) });
    let mut matches: Vec<SkillMatch> = scored.filter(|found| found.score >= min_score).collect();
    matches.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(Ordering::Equal));
    matches.truncate(MAX_HINTS);
    matches
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TurnInput<'a> {
    pub message: &'a str,
    /// Open files, relative to the workspace.
    pub active: &'a [String],
    /// The skill Jev picked.
    pub picked: Option<&'a str>,
    pub profile: Option<AgentProfile>,
    pub workspace: Option<WorkspaceKind>,
}

/// The skills of a turn: those for the open files, then the one Jev picked, then those that fit the message; at most three.
/// Kernel, QEMU and Cargo work also gets the skill for its build.
pub fn select_for_turn<'a>(skills: impl IntoIterator<Item = &'a Skill>, input: TurnInput) -> Vec<SkillMatch<'a>> {
    let skills: Vec<&Skill> = skills.into_iter().collect();
    let by_name = |name: &str| skills.iter().copied().find(|skill| skill.name == name);
    let scoped = skills.iter().copied().filter(|skill| !skill.globs.is_empty() && skill.applies_to(input.active));
    let scoped = scoped.map(|skill| SkillMatch { skill, score: 1.0 });
    let picked = input.picked.and_then(by_name).map(|skill| SkillMatch { skill, score: 0.9 });
    let mut selected: Vec<SkillMatch> = Vec::new();
    for found in scoped.chain(picked).chain(rank(input.message, skills.iter().copied(), MIN_SCORE)) {
        if selected.len() < MAX_HINTS && !selected.iter().any(|other| other.skill.name == found.skill.name) {
            selected.push(found);
        }
    }
    let build_skill = if input.profile == Some(AgentProfile::Systems) || input.workspace.is_some_and(WorkspaceKind::is_systems) {
        by_name("kbuild")
    } else if input.profile == Some(AgentProfile::Rust) || input.workspace == Some(WorkspaceKind::Cargo) {
        by_name("rust")
    } else {
        None
    };
    if let Some(skill) = build_skill.filter(|skill| !selected.iter().any(|other| other.skill.name == skill.name)) {
        selected.insert(0, SkillMatch { skill, score: 1.0 });
    }
    selected
}

fn one_line(description: &str) -> String {
    let line = description.split('\n').map(js::trim).find(|line| !line.is_empty()).unwrap_or_default();
    if js::len(line) <= DESCRIPTION_LENGTH { line.into() } else { format!("{}…", js::truncate(line, DESCRIPTION_LENGTH - 1)) }
}

/// Tells the model which skills look useful. Empty without any.
pub fn matched_hint(matches: &[SkillMatch]) -> String {
    if matches.is_empty() {
        return String::new();
    }
    let lines = matches.iter().take(MAX_HINTS + 1).map(|found| format!("\n- `{}`: {}", found.skill.name, one_line(&found.skill.description)));
    let head = "## Suggested Skills\nThese skills look relevant. Load full instructions with builtin_skill when needed:";
    lines.fold(head.to_string(), |hint, line| hint + &line)
}

/// The hint when Jev picked one skill.
pub fn picked_hint(skill: &Skill) -> String {
    let name = &skill.name;
    format!("<skill_relevance>\nRelevant to the current request: {name}. Ignore this if it does not fit what the user actually asked for.\n</skill_relevance>")
}

/// The hint when Jev found that no skill fits, so that the model does not guess.
pub fn no_skill_hint() -> &'static str {
    "<skill_relevance>\nNo skill in the roster appears relevant to this request.\n</skill_relevance>"
}
