// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Slots (NEW-03): the attribute of a thing that a fact gives the value of.
//!
//! "This repo uses npm" and "We moved to pnpm" share almost no words, so by word overlap both stayed valid and the model
//! was shown two package managers. A fact with a slot ("project / package manager") that has one value at a time replaces
//! the old value, however little text they share. A slot comes from the model that extracted the fact, or from the rules
//! below for attributes every codebase has exactly one of.

use crate::types::{SemanticCategory, SlotInput};
use knox_util::js;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub subject: String,
    pub attribute: String,
    /// The attribute has one value at a time.
    pub single: bool,
}

impl From<SlotInput> for Slot {
    fn from(slot: SlotInput) -> Self {
        Self { subject: slot.subject, attribute: slot.attribute, single: slot.single.unwrap_or(true) }
    }
}

impl From<Slot> for SlotInput {
    fn from(slot: Slot) -> Self {
        Self { subject: slot.subject, attribute: slot.attribute, single: Some(slot.single) }
    }
}

fn normalized(text: &str) -> String {
    static OTHER: LazyLock<Regex> = LazyLock::new(|| js::regex(r"[^\p{L}\p{N}]+"));
    OTHER.replace_all(&text.to_lowercase(), " ").trim().to_owned()
}

impl Slot {
    /// `project/package manager`, the `slot_key` column; `None` when the slot is not usable.
    pub fn key(&self) -> Option<String> {
        let (subject, attribute) = (normalized(&self.subject), normalized(&self.attribute));
        let usable = |part: &str| !part.is_empty() && js::len(part) <= 60;
        (usable(&subject) && usable(&attribute)).then(|| format!("{subject}/{attribute}"))
    }

    /// A slot as a model wrote it.
    pub fn from_json(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key)?.as_str().map(str::to_owned);
        let slot = Self { subject: text("subject")?, attribute: text("attribute")?, single: value.get("single") != Some(&Value::Bool(false)) };
        slot.key().is_some().then_some(slot)
    }
}

/// A choice was stated: "use X", "switched to X", "prefer X".
const CHOOSE: &str = r"(?:use[sd]?|using|prefer(?:s|red)?|switch(?:ed|ing)?\s+to|mov(?:e|ed|ing)\s+to|migrat\w+\s+to|standardi[sz]ed?\s+on|adopt(?:ed|s)?|is|are|run(?:s|ning)?\s+on|with|only|not)";

struct Rule {
    subject: &'static str,
    attribute: &'static str,
    /// The memory names the attribute, or states a choice among its well-known values.
    patterns: Vec<Regex>,
}

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let rule = |subject, attribute, named: &str, values: &str| {
        let mut patterns = vec![js::regex(&format!("(?i){named}"))];
        if !values.is_empty() {
            patterns.push(js::regex(&format!(r"(?i)\b{CHOOSE}\s+(?:the\s+)?(?:{values})\b|\b(?:{values})\s+(?:only|not|instead|over|is|for)\b")));
        }
        Rule { subject, attribute, patterns }
    };
    vec![
        rule("project", "package manager", r"\bpackage manager\b", r"pnpm|npm|yarn(?:\s+berry)?|bun"),
        rule("project", "test framework", r"\btest(?:ing)?\s+(?:framework|runner)\b", r"vitest|jest|mocha|pytest|unittest|rspec|junit|playwright\s+test"),
        rule("project", "formatter", r"\b(?:code\s+)?formatter\b", "prettier|biome|black|rustfmt|gofmt"),
        rule("project", "linter", r"\blinter\b", "eslint|oxlint|ruff|flake8|clippy|pylint"),
        rule("project", "orm", r"\borm\b|\bquery layer\b", "prisma|drizzle|typeorm|sequelize|knex|sqlalchemy|diesel"),
        rule("project", "default branch", r"\bdefault branch\b", ""),
        rule("project", "node version", r"\bnode(?:\.js)?\s+(?:version\s+)?v?\d{2}\b", ""),
        rule("project", "python version", r"\bpython\s+(?:version\s+)?3\.\d{1,2}\b", ""),
        rule("project", "indent style", r"\bindent(?:ation|s|ed)?\b.*\b(?:tabs?|spaces?)\b|\b(?:tabs?|spaces?)\b.*\bindent", ""),
        rule("project", "quote style", r"\b(?:single|double)\s+quotes?\b", ""),
        rule(
            "user",
            "reply language",
            r"\b(?:reply|respond|answer|write)\s+(?:to me\s+)?in\s+(?:english|chinese|mandarin|spanish|german|french|japanese)\b|回复请?用|用中文回答",
            "",
        ),
    ]
});

/// The slot of a well-known attribute when the memory states a choice for it. Narrow on purpose: without a slot the old
/// rule by word overlap stays in force, while a wrong one would close a fact that still holds.
pub fn detect(category: SemanticCategory, title: &str, content: &str) -> Option<Slot> {
    // These say how things are done. A changelog fact about npm is not a choice of package manager.
    use SemanticCategory::{Decision, Preference, ProjectContext, Workflow};
    if !matches!(category, Preference | Decision | Workflow | ProjectContext) {
        return None;
    }
    let text = format!("{title}\n{content}");
    let rule = RULES.iter().find(|rule| rule.patterns.iter().any(|pattern| pattern.is_match(&text)))?;
    Some(Slot { subject: rule.subject.into(), attribute: rule.attribute.into(), single: true })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn well_known_attributes_are_named_when_a_choice_is_stated() {
        use SemanticCategory::{Decision, ErrorFix, Fact, Preference};
        for (category, title, content, key) in [
            (Decision, "Package manager", "This repository uses npm.", Some("project/package manager")),
            (Preference, "Tooling", "We moved to pnpm last sprint.", Some("project/package manager")),
            (Preference, "yarn not npm here", "always yarn add", Some("project/package manager")),
            (Decision, "Tests", "Unit tests use vitest.", Some("project/test framework")),
            (Preference, "Style", "Indent with tabs.", Some("project/indent style")),
            (Preference, "Language", "Please reply in Chinese.", Some("user/reply language")),
            (Preference, "语言", "回复用中文", Some("user/reply language")),
            // Only mentions a tool, or is of another category.
            (Fact, "Audit", "npm audit found three issues in the lockfile.", None),
            (Decision, "Cache", "Product listings are cached in Redis for 60 seconds.", None),
            (ErrorFix, "Install failure", "The fix was to use pnpm install --frozen-lockfile.", None),
        ] {
            assert_eq!(detect(category, title, content).and_then(|slot| slot.key()).as_deref(), key, "{title}");
        }
    }

    #[test]
    fn a_slot_of_a_model() {
        let slot = |value| Slot::from_json(&value);
        assert_eq!(slot(json!({"subject": "User", "attribute": "City of residence", "single": true})).unwrap().key().unwrap(), "user/city of residence");
        assert_eq!(slot(json!({"subject": "", "attribute": "x"})), None);
        assert_eq!(slot(json!("project/package manager")), None);
        assert!(!slot(json!({"subject": "project", "attribute": "libraries", "single": false})).unwrap().single);
        assert_eq!(slot(json!({"subject": "a".repeat(61), "attribute": "x"})), None);
    }
}
