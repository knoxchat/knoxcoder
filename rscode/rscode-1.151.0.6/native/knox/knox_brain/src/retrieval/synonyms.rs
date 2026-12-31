// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Words that mean the same in a codebase (IMP-12, REL-16), by a written list.
//!
//! Only whole words match, one group per query, at most three additions, and never for a follow-up. The words of a group can
//! stand in for each other (FIX-26); that a question and a note use different words for a subject is learned from use
//! (NEW-12), not listed here.

use std::collections::HashSet;

const GROUPS: [&[&str]; 21] = [
    &["auth", "authentication", "login", "signin", "sign-in"],
    &["config", "configuration", "settings", "preferences"],
    &["bug", "defect", "issue"],
    &["test", "tests", "testing", "spec", "specs"],
    &["refactor", "cleanup", "restructure", "reorganize"],
    &["endpoint", "route", "handler"],
    &["db", "database"],
    &["postgres", "postgresql", "pg"],
    &["ui", "frontend", "gui"],
    &["deploy", "deployment", "release", "rollout"],
    &["fix", "patch", "repair"],
    &["performance", "perf", "latency", "speed"],
    &["a11y", "accessibility", "accessible"],
    &["dependency", "dependencies", "deps"],
    &["repo", "repository"],
    &["env", "environment"],
    &["docs", "documentation"],
    &["ci", "pipeline"],
    &["k8s", "kubernetes"],
    &["js", "javascript"],
    &["ts", "typescript"],
];
const ADDITIONS_MAX: usize = 3;

/// The other words of the groups that have `term` (`synonymsOf`).
pub fn of(term: &str) -> Vec<&'static str> {
    let term = term.to_lowercase();
    GROUPS.iter().filter(|group| group.contains(&term.as_str())).flat_map(|group| group.iter().copied()).filter(|other| *other != term).collect()
}

/// Words to search for beside those of `query` (`getSynonymAdditions`). Every term of the list is one word, so the first
/// group with a word of the query is the only one.
pub fn additions(query: &str) -> Vec<&'static str> {
    let lower = query.to_lowercase();
    let words: HashSet<&str> = lower.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')).filter(|word| word.len() > 2).collect();
    let Some(group) = GROUPS.iter().find(|group| group.iter().any(|term| words.contains(term))) else { return Vec::new() };
    group.iter().copied().filter(|term| !lower.contains(term)).take(ADDITIONS_MAX).collect()
}

/// `query` with the additions behind it (`expandQuerySynonyms`).
pub fn expand(query: &str) -> String {
    let mut words = vec![query];
    words.extend(additions(query));
    words.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// REL-16, FIX-26.
    #[test]
    fn words_of_one_group_are_added() {
        for (query, has, has_not) in [
            ("config", &["settings"][..], &[][..]),
            ("deploy", &["release"], &[]),
            ("deployed things", &[], &["release"]),
            ("released", &[], &["deploy"]),
            ("fix authentication bug", &["login"], &["error"]),
            ("accessible name for the dialog", &["a11y"], &[]),
            ("bump the k8s manifests", &["kubernetes"], &[]),
            ("create a settings card with a toggle", &[], &["design-system"]),
            ("open settings", &["configuration", "preferences"], &["design-system"]),
            ("how should login and token refresh work", &[], &["design-system", "components", "storybook"]),
        ] {
            let additions = additions(query);
            assert!(has.iter().all(|word| additions.contains(word)) && !has_not.iter().any(|word| additions.contains(word)), "{query}: {additions:?}");
            assert!(additions.len() <= ADDITIONS_MAX);
        }
        for query in ["calculate the invoice total with tax", "build an icon-only close button for the dialog", ""] {
            assert!(additions(query).is_empty(), "{query}");
            assert_eq!(expand(query), query);
        }
        assert_eq!(expand("open settings"), "open settings config configuration preferences");
        assert_eq!(of("DB"), ["database"]);
        assert!(of("zebra").is_empty());
    }
}
