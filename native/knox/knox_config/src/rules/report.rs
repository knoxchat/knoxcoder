// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What instructions a turn has and what they cost (K-027).

use super::consent::{AllowRule, Answer, ProjectRules};
use super::{RuleFile, RuleSource};
use crate::skills::Skill;
use knox_util::js;

/// A larger file is likely to crowd out the task.
pub const FILE_WARN_TOKENS: usize = 2_000;
/// What is always there should be trimmed above this.
pub const TOTAL_WARN_TOKENS: usize = 6_000;

fn estimate_tokens(text: &str) -> usize {
    js::len(text).div_ceil(4)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Rule,
    Skill {
        /// Tokens when the model loads the skill.
        body_tokens: usize,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Loaded,
    /// No open file fits its globs.
    ScopedOut,
    Empty,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    /// The file name of a rule, or the name of a skill.
    pub name: String,
    pub path: String,
    pub source: &'static str,
    /// Tokens in every turn: the text of a rule, or the line that names a skill.
    pub tokens: usize,
    pub scope: Vec<String>,
    pub state: State,
}

impl Entry {
    fn rule(rule: &RuleFile, active: &[String]) -> Self {
        let state = match () {
            () if rule.content.is_empty() => State::Empty,
            () if rule.applies_to(active) => State::Loaded,
            () => State::ScopedOut,
        };
        let path = rule.file.replace('\\', "/");
        Self {
            kind: Kind::Rule,
            name: path.trim_end_matches('/').rsplit('/').next().unwrap_or(&path).into(),
            path: rule.file.clone(),
            source: match rule.source {
                RuleSource::Global => "global",
                RuleSource::Workspace => "workspace",
                RuleSource::Folder => "folder",
            },
            tokens: estimate_tokens(&rule.content),
            scope: rule.apply_to.clone(),
            state,
        }
    }

    fn skill(skill: &Skill, active: &[String]) -> Self {
        let path = skill.location.display().to_string();
        let listed = format!("<skill><name>{}</name><description>{}</description><location>{path}</location></skill>", skill.name, skill.description);
        Self {
            kind: Kind::Skill { body_tokens: estimate_tokens(&skill.content) },
            name: skill.name.clone(),
            source: skill_source(&path),
            path,
            tokens: estimate_tokens(&listed),
            scope: skill.globs.clone(),
            state: if skill.applies_to(active) { State::Loaded } else { State::ScopedOut },
        }
    }

    /// Tokens of the text itself.
    fn size(&self) -> usize {
        if let Kind::Skill { body_tokens } = self.kind { body_tokens } else { self.tokens }
    }

    pub fn is_oversized(&self) -> bool {
        self.size() > FILE_WARN_TOKENS
    }

    fn line(&self) -> String {
        let state = match self.state {
            State::Loaded => "loaded",
            State::ScopedOut => "skipped (scoped out)",
            State::Empty => "skipped (empty)",
        };
        let scope = if self.scope.is_empty() { String::new() } else { format!(", scope {}", self.scope.join(" ")) };
        let cost = match self.kind {
            Kind::Rule => format!("~{} tok", self.tokens),
            Kind::Skill { body_tokens } => format!("~{} tok listed, ~{body_tokens} on load", self.tokens),
        };
        format!("- **{}** [{}] {state}, {cost}{scope}\n  `{}`", self.name, self.source, self.path)
    }
}

fn skill_source(location: &str) -> &'static str {
    let path = location.replace('\\', "/");
    if path.contains("/skills/bundled/") {
        "bundled"
    } else if path.contains("/.knoxcoder/skills/") {
        "user"
    } else if ["/.claude/", "/.agents/", "/.opencode/"].iter().any(|folder| path.contains(folder)) {
        "external"
    } else {
        "project"
    }
}

/// A text as code in Markdown, whatever is in it.
fn code(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or_default();
    let fence = "`".repeat(longest + 1);
    format!("{fence} {text} {fence}")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub entries: Vec<Entry>,
    /// Tokens of all that is in every turn.
    pub loaded_tokens: usize,
    pub warnings: Vec<String>,
    /// The `always` rules of the projects, with what the user said about them.
    pub project_rules: Vec<ProjectRules>,
}

impl Report {
    /// `rules` in the order in which they are loaded.
    pub fn new(rules: &[RuleFile], skills: &[Skill], active: &[String]) -> Self {
        let rules = rules.iter().map(|rule| Entry::rule(rule, active));
        let entries: Vec<Entry> = rules.chain(skills.iter().map(|skill| Entry::skill(skill, active))).collect();
        let loaded_tokens = entries.iter().filter(|entry| entry.state == State::Loaded).map(|entry| entry.tokens).sum();
        let too_large = entries.iter().filter(|entry| entry.is_oversized()).map(|entry| {
            let advice = if entry.kind == Kind::Rule { "Trim it or scope it with `applyTo`." } else { "Move detail into files the skill links to." };
            format!("{} is large (~{} tokens, limit {FILE_WARN_TOKENS}). {advice}", entry.name, entry.size())
        });
        let total = (loaded_tokens > TOTAL_WARN_TOKENS)
            .then(|| format!("Always-on instructions total ~{loaded_tokens} tokens (limit {TOTAL_WARN_TOKENS}). Scope or trim some of them."));
        let warnings = too_large.chain(total).collect();
        Self { entries, loaded_tokens, warnings, project_rules: Vec::new() }
    }

    /// Markdown for `/instructions`.
    pub fn to_markdown(&self) -> String {
        let (rules, skills): (Vec<&Entry>, Vec<&Entry>) = self.entries.iter().partition(|entry| entry.kind == Kind::Rule);
        let list = |entries: &[&Entry], none: &str| {
            if entries.is_empty() { none.to_string() } else { entries.iter().map(|entry| entry.line()).collect::<Vec<_>>().join("\n") }
        };
        let mut lines = vec![
            "## Instructions for this turn".to_string(),
            format!("Always-on cost: ~{} tokens.", self.loaded_tokens),
            String::new(),
            format!("### Rules ({}, in load order; later overrides earlier)", rules.len()),
            list(&rules, "None found."),
            String::new(),
            format!("### Skills ({})", skills.len()),
            list(&skills, "None loaded."),
        ];
        let asked: Vec<&AllowRule> = self.project_rules.iter().flat_map(|project| &project.rules).collect();
        if !asked.is_empty() {
            let about = "They count only if you agreed to them. Change that with the command `Knox: Review Allow Rules of This Project`.";
            lines.extend([String::new(), format!("### Allow rules of the project ({})", asked.len()), about.into()]);
            lines.extend(asked.into_iter().map(|rule| {
                let state = match rule.answer {
                    Some(Answer::Allow) => "allowed",
                    Some(Answer::KeepAsking) => "keep asking",
                    None => "not answered",
                };
                format!("- {state}: {}", code(&rule.line()))
            }));
        }
        if !self.warnings.is_empty() {
            lines.extend([String::new(), "### Warnings".into()]);
            lines.extend(self.warnings.iter().map(|warning| format!("- {warning}")));
        }
        lines.join("\n")
    }
}
