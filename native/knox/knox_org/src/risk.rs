// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The risk of a change by rules (ORG-024), never by a model.
//!
//! | Level | What | What it needs |
//! | --- | --- | --- |
//! | L0 trivial | a typo, a comment, wording in the docs | one turn, as without the Department |
//! | L1 normal | a fix in one module | ticket, review, QA, landing |
//! | L2 significant | a feature, several modules | and the acceptance of the PM |
//! | L3 critical | auth, sandbox, migrations, dependencies, CI, secrets, public API | and an RFC and the sign-off of security |
//!
//! The input is what is known at the time: the request, the scope of a ticket, the diff. Callers take the highest level that they
//! see, so new evidence can raise a level and never lower it.

use crate::ownership::path_matches;
use crate::types::RiskLevel;
use knox_util::js;
use std::collections::HashSet;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffSize {
    pub files: usize,
    pub added: i64,
    pub removed: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RiskInput<'a> {
    /// The request, or the title and the description of a ticket.
    pub text: &'a str,
    /// Globs of a scope, or changed files.
    pub paths: &'a [&'a str],
    pub diff: Option<DiffSize>,
    pub new_dependencies: usize,
    /// Commands that the policy denied or asked about during the work.
    pub command_guard_hits: usize,
    pub secret_hits: usize,
    pub public_api_change: bool,
    /// Of the chart.
    pub risky_paths: &'a [String],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RiskAssessment {
    pub level: RiskLevel,
    /// A line for each rule that applied, for the ticket and the audit.
    pub reasons: Vec<String>,
}

impl RiskAssessment {
    /// Security signs L3 off (ORG-100).
    pub fn security_required(&self) -> bool {
        self.level == RiskLevel::L3
    }
}

/// Words that make a request critical.
static L3_TEXT: LazyLock<Vec<(regex::Regex, &str)>> = LazyLock::new(|| {
    [
        (r"\b(auth(?:entication|orization|n|z)?|oauth|log ?in|sign[- ]?in|passwords?|session tokens?|jwt)\b", "touches authentication"),
        (r"\b(sandbox(?:ing|ed)?|permissions?|access control|acl|privilege|command ?guard|tool ?policy)\b", "touches permissions or the sandbox"),
        (r"\b(secrets?|credentials?|api[- ]?keys?|private keys?|tokens? (?:storage|leak))\b", "touches secrets"),
        (r"\b(migrations?|migrate (?:the )?(?:db|database|schema|data)|schema change|drop (?:table|column))\b", "data migration"),
        (r"\b(public api|breaking change|semver major|exported api)\b", "public API change"),
        (r"\b(ci|github actions|workflows?\.ya?ml|pipeline config|release pipeline)\b", "CI configuration"),
        (r"\b(dependenc(?:y|ies)|upgrade \S+ to|bump \S+|add (?:a |the )?(?:npm|cargo|pip) (?:package|crate)|new package)\b", "dependency change"),
    ]
    .map(|(words, why)| (js::regex(&format!("(?i){words}")), why))
    .into()
});

/// Words of a change in more than one place.
fn names_a_feature(text: &str) -> bool {
    re!(r"(?i)\b(feature|implement|introduce|support for|new (?:command|endpoint|view|page|screen|module|service)|refactor|redesign|rewrite|across|multi-?module|end[- ]to[- ]end)\b").is_match(text)
}

/// A short request for one of these is trivial when nothing else says otherwise.
fn is_trivial(text: &str) -> bool {
    let words = re!(
        r"(?i)\b(typos?|spelling|misspell\w*|rename|comments?|docstrings?|whitespace|indent\w*|format(?:ting)?|lint(?:ing)?|wording|grammar|punctuation)\b"
    );
    js::len(text) <= 200 && words.is_match(text)
}

pub(crate) fn is_doc(path: &str) -> bool {
    re!(r"(?i)(?:^|\/)(?:docs?\/|README|CHANGELOG|LICENSE)|\.(?:md|mdx|rst|txt)$").is_match(path)
}

fn is_test(path: &str) -> bool {
    re!(r"(?i)(?:^|\/)(?:test|tests|__tests__|spec|testdata)(?:\/|$)|\.(?:test|spec)\.[^/]+$").is_match(path)
}

fn top_folder(path: &str) -> &str {
    let mut path = path;
    while let Some(rest) = path.strip_prefix("./") {
        path = rest.trim_start_matches('/');
    }
    path.split_once('/').map_or(".", |(folder, _)| folder)
}

/// The risky glob that a path matches. A glob in a scope cannot be compared with another glob, so what comes before its first
/// wildcard is tried as a folder, too.
fn risky_glob<'a>(path: &str, risky: &'a [String]) -> Option<&'a String> {
    let stem = re!(r"\/?\*\*.*$").replace(path, "");
    let stem = re!(r"\*.*$").replace(&stem, "");
    let inside = (!stem.is_empty() && stem != path).then(|| format!("{stem}/x"));
    risky.iter().find(|glob| path_matches(path, glob) || inside.as_ref().is_some_and(|inside| path_matches(inside, glob)))
}

pub fn assess(input: &RiskInput) -> RiskAssessment {
    let mut critical = Vec::new();
    let text = js::trim(input.text);
    let mut seen = HashSet::new();
    let paths: Vec<&str> = input.paths.iter().map(|path| js::trim(path)).filter(|path| !path.is_empty() && seen.insert(*path)).collect();
    for path in &paths {
        critical.extend(risky_glob(path, input.risky_paths).map(|glob| format!("{path} matches risky path {glob}")));
    }
    critical.extend(L3_TEXT.iter().filter(|(words, _)| words.is_match(text)).map(|(_, why)| format!("request {why}")));
    for (count, what) in [
        (input.secret_hits, "secret-scan hit(s)"),
        (input.command_guard_hits, "command-guard hit(s) during the work"),
        (input.new_dependencies, "new or upgraded dependenc(ies)"),
    ] {
        critical.extend((count > 0).then(|| format!("{count} {what}")));
    }
    if input.public_api_change {
        critical.push("public API changed".into());
    }

    let mut significant = Vec::new();
    if names_a_feature(text) {
        significant.push("request names a feature or multi-module change".to_string());
    }
    let folders: HashSet<&str> = paths.iter().filter(|path| !is_test(path) && !is_doc(path)).map(|path| top_folder(path)).collect();
    if folders.len() >= 2 {
        significant.push(format!("spans {} top-level directories", folders.len()));
    }
    let lines = input.diff.map(|diff| diff.added + diff.removed);
    if let (Some(diff), Some(lines)) = (input.diff, lines)
        && (diff.files > 8 || lines > 400)
    {
        significant.push(format!("diff is {} files / {lines} lines", diff.files));
    }

    let level = if !critical.is_empty() {
        RiskLevel::L3
    } else if !significant.is_empty() {
        RiskLevel::L2
    } else {
        let docs_only = !paths.is_empty() && paths.iter().all(|path| is_doc(path));
        let is_small = lines.is_none_or(|lines| lines <= 20);
        let (level, reason) = match text {
            "" if docs_only && is_small => (RiskLevel::L0, "docs-only change"),
            _ if is_trivial(text) && (paths.is_empty() || docs_only) && is_small => (RiskLevel::L0, "trivial request"),
            _ => (RiskLevel::L1, "normal change"),
        };
        return RiskAssessment { level, reasons: vec![reason.into()] };
    };
    critical.append(&mut significant);
    RiskAssessment { level, reasons: critical }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::DEFAULT_RISKY_PATHS;

    fn level(text: &str, paths: &[&str]) -> RiskLevel {
        let risky_paths: Vec<String> = DEFAULT_RISKY_PATHS.iter().map(ToString::to_string).collect();
        assess(&RiskInput { text, paths, risky_paths: &risky_paths, ..RiskInput::default() }).level
    }

    #[test]
    fn requests_and_paths_have_a_level() {
        use RiskLevel::{L0, L1, L2, L3};
        for (text, paths, expected) in [
            ("Fix the typo in the README", &[][..], L0),
            ("Fix the typo in the README", &["README.md"], L0),
            ("Fix the typo", &["src/a.ts"], L1),
            ("", &["docs/a.md"], L0),
            ("", &["src/a.ts"], L1),
            ("The list is empty after a reload", &[], L1),
            ("Add support for YAML output", &[], L2),
            ("", &["src/a.ts", "lib/b.ts"], L2),
            ("", &["src/a.ts", "test/a.ts", "docs/a.md"], L1),
            ("Log in fails with an empty password", &[], L3),
            ("Bump serde to 2", &[], L3),
            ("", &["src/auth/login.ts"], L3),
            // The glob of a scope reaches into a risky folder.
            ("", &["src/auth/**"], L3),
            ("", &[".github/**"], L3),
        ] {
            assert_eq!(level(text, paths), expected, "{text:?} {paths:?}");
        }
    }

    #[test]
    fn every_rule_that_applies_is_named() {
        let risky_paths = ["src/billing/**".to_string()];
        let assessment = assess(&RiskInput {
            text: "Implement OAuth",
            paths: &["src/billing/a.ts", "./src/billing/a.ts", "lib/x.ts"],
            diff: Some(DiffSize { files: 9, added: 1, removed: 0 }),
            new_dependencies: 1,
            command_guard_hits: 2,
            secret_hits: 3,
            public_api_change: true,
            risky_paths: &risky_paths,
        });
        assert!(assessment.security_required());
        assert_eq!(
            assessment.reasons,
            [
                "src/billing/a.ts matches risky path src/billing/**",
                "./src/billing/a.ts matches risky path src/billing/**",
                "request touches authentication",
                "3 secret-scan hit(s)",
                "2 command-guard hit(s) during the work",
                "1 new or upgraded dependenc(ies)",
                "public API changed",
                "request names a feature or multi-module change",
                "spans 2 top-level directories",
                "diff is 9 files / 1 lines",
            ]
        );
    }

    #[test]
    fn size_decides_what_is_trivial() {
        let of = |added| assess(&RiskInput { text: "Fix a typo", diff: Some(DiffSize { files: 1, added, removed: 0 }), ..RiskInput::default() }).level;
        assert_eq!((of(20), of(21), of(401)), (RiskLevel::L0, RiskLevel::L1, RiskLevel::L2));
        assert_eq!(level(&"typo ".repeat(41), &[]), RiskLevel::L1);
    }
}
