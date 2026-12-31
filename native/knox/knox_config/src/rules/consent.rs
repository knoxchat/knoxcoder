// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The `always` rules that come with a project, and what the user said about them.
//!
//! Whoever wrote a project wrote its `AGENTS.md`, so a line `- always: command: *` in it is a wish and no permission. It counts when the
//! user agreed to exactly this rule of this file in this project ([`super::load`]). Until then it is as good as absent, and also after
//! that it only answers a question: see `apply_project_rules` of [`crate::policy`].
//!
//! In Edits, the question of a call that such a rule would have let through names the rule, so that the user can agree to it there. In
//! Auto nobody hears of these rules, because they would change nothing.
//!
//! The answers are in `~/.knoxcoder/project-rules.json`, never in the project. Each rule has a hash of its own, so a rule that is new or
//! changed has no answer yet, and one that is removed takes nothing from the others.

use super::{RuleFile, relative_path};
use crate::policy::{PolicyBlocks, classify_pattern};
use anyhow::{Context, Result};
use knox_types::{AgentPolicy, PolicyRule};
use knox_util::log::Logger;
use knox_util::{atomic, crypto, js, lock, paths, uri};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::LazyLock;

const LOG: Logger = Logger("Project rules");

const MAX_PATTERN: usize = 160;
const MAX_NAME: usize = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    KeepAsking,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowRule {
    /// Relative to the project.
    pub file: String,
    /// As written, without `always:`.
    pub pattern: String,
    /// `None`: the user was not asked yet.
    pub answer: Option<Answer>,
}

impl AllowRule {
    fn hash(&self) -> String {
        crypto::sha256_hex(format!("{}\0{}", self.file, self.pattern))
    }

    /// `AGENTS.md: always: command: *`, for people.
    pub fn line(&self) -> String {
        format!("{}: always: {}", visible(&self.file, MAX_NAME), visible(&self.pattern, MAX_PATTERN))
    }
}

/// The `always` rules in the files of one workspace folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectRules {
    /// The URI of the folder.
    pub folder: String,
    pub rules: Vec<AllowRule>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Answers {
    allow: BTreeSet<String>,
    keep_asking: BTreeSet<String>,
}

/// The rules as a policy that can only answer questions.
fn policy_of<'a>(rules: impl IntoIterator<Item = &'a AllowRule>) -> AgentPolicy {
    let always = rules.into_iter().map(|rule| rule.pattern.clone()).collect();
    let policy = PolicyBlocks { always, ..PolicyBlocks::default() }.to_policy();
    let patterns = |rules: Option<Vec<PolicyRule>>| rules.map(|rules| rules.into_iter().map(|rule| rule.pattern).collect());
    AgentPolicy { project_paths: patterns(policy.paths), project_commands: patterns(policy.commands), ..AgentPolicy::default() }
}

fn store() -> PathBuf {
    paths::global().join("project-rules.json")
}

/// The answers by the URI of the project. A file that cannot be understood has none, so the user is asked again.
fn read() -> Result<BTreeMap<String, Answers>> {
    let file = store();
    let text = match std::fs::read(&file) {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error).with_context(|| format!("Could not read {}", file.display())),
    };
    Ok(serde_json::from_slice(&text).unwrap_or_else(|error| {
        LOG.warn(format_args!("{} is damaged, so no rule of a project counts: {error}", file.display()));
        BTreeMap::new()
    }))
}

/// The rules of each workspace folder that has some, with the answers of the user.
pub fn of_projects(files: &[RuleFile], workspace_dirs: &[String]) -> Vec<ProjectRules> {
    let mut projects: Vec<ProjectRules> = Vec::new();
    for file in files.iter().filter(|file| !file.wants_to_allow.is_empty()) {
        // The innermost folder when one workspace folder holds another.
        let is_in = |folder: &&str| file.file.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'));
        let Some(folder) = workspace_dirs.iter().map(|dir| dir.trim_end_matches('/')).filter(is_in).max_by_key(|dir| dir.len()) else {
            LOG.warn(format_args!("The rules of {} are of no project and do not count", file.file));
            continue;
        };
        let at = projects.iter().position(|project| project.folder == folder).unwrap_or_else(|| {
            projects.push(ProjectRules { folder: folder.into(), rules: Vec::new() });
            projects.len() - 1
        });
        let name = relative_path(&file.file, &[folder.to_string()]);
        for pattern in file.wants_to_allow.iter().map(|pattern| js::trim(pattern)).filter(|pattern| !pattern.is_empty()) {
            let rule = AllowRule { file: name.clone(), pattern: pattern.into(), answer: None };
            if !projects[at].rules.contains(&rule) {
                projects[at].rules.push(rule);
            }
        }
    }
    if projects.is_empty() {
        return projects;
    }
    let answers = read().unwrap_or_else(|error| {
        LOG.warn(format_args!("No rule of a project counts: {error:#}"));
        BTreeMap::new()
    });
    for project in &mut projects {
        let Some(answers) = answers.get(&project.folder) else { continue };
        for rule in &mut project.rules {
            let hash = rule.hash();
            rule.answer = if answers.keep_asking.contains(&hash) { Some(Answer::KeepAsking) } else { answers.allow.contains(&hash).then_some(Answer::Allow) };
        }
    }
    projects
}

impl ProjectRules {
    /// The rules that have no answer yet.
    pub fn unanswered(&self) -> Option<Self> {
        let rules: Vec<AllowRule> = self.rules.iter().filter(|rule| rule.answer.is_none()).cloned().collect();
        (!rules.is_empty()).then(|| Self { folder: self.folder.clone(), rules })
    }

    /// The rule without an answer that would let a call through, when `allows` says so for a policy with it: a narrow one before a wide one.
    pub fn open_rule_for(&self, allows: impl Fn(&AgentPolicy) -> bool) -> Option<AllowRule> {
        let mut rules = self.unanswered()?.rules;
        rules.sort_by_cached_key(|rule| Reverse(classify_pattern(&rule.pattern).1.replace(['*', '?'], "").len()));
        // A hostile file can have any number of them, so each step halves them.
        while rules.len() > 1 {
            let rest = rules.split_off(rules.len() / 2);
            if !allows(&policy_of(&rules)) {
                rules = rest;
            }
        }
        rules.pop().filter(|rule| allows(&policy_of(std::slice::from_ref(rule))))
    }

    /// What the user agreed to.
    pub(super) fn agreed(&self) -> AgentPolicy {
        policy_of(self.rules.iter().filter(|rule| rule.answer == Some(Answer::Allow)))
    }

    /// The name of the project, for people.
    pub fn name(&self) -> String {
        visible(&uri::basename(&self.folder), MAX_NAME)
    }

    /// Remembers what the user said about all of these rules.
    pub fn save(&self, answer: Answer) -> Result<()> {
        let file = store();
        lock::with_file_lock_sync(&file.with_extension("json.lock"), lock::Options::default(), || {
            let mut all = read()?;
            let answers = all.entry(self.folder.clone()).or_default();
            for hash in self.rules.iter().map(AllowRule::hash) {
                let (chosen, other) = match answer {
                    Answer::Allow => (&mut answers.allow, &mut answers.keep_asking),
                    Answer::KeepAsking => (&mut answers.keep_asking, &mut answers.allow),
                };
                other.remove(&hash);
                chosen.insert(hash);
            }
            atomic::write(&file, serde_json::to_string_pretty(&all)?).with_context(|| format!("Could not write {}", file.display()))
        })?
    }
}

/// A text of the project in one line that hides nothing: what cannot be seen shows as `<U+202E>`, and what is left out of the middle is
/// counted.
fn visible(text: &str, max: usize) -> String {
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{C}\p{Default_Ignorable_Code_Point}\s\x{2800}--\x20]").expect("a constant"));
    let shown = HIDDEN.replace_all(text, |found: &regex::Captures| found[0].chars().map(|c| format!("<U+{:04X}>", u32::from(c))).collect::<String>());
    let shown: Vec<char> = shown.chars().collect();
    if shown.len() <= max {
        return shown.into_iter().collect();
    }
    let end = max / 3;
    let start = max - end;
    let part = |chars: &[char]| chars.iter().collect::<String>();
    format!("{} …({})… {}", part(&shown[..start]), shown.len() - max, part(&shown[shown.len() - end..]))
}

#[cfg(test)]
mod tests;
