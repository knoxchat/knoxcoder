// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Who owns a path (ORG-008), from two sources:
//! 1. what the teams of the chart declare. The most specific glob wins (more plain characters, then fewer wildcards, then the
//!    order of the teams), so `src/auth/**` beats `src/**`, and that beats `**`;
//! 2. what landings teach: the seat that last landed a green change of the path, then of its folder, then of each folder above.
//!    Only when no declared glob names a lead.
//!
//! Globs, folders and times decide, never a model (contract I-1).

use crate::types::Team;
use indexmap::IndexMap;
use knox_config::policy::glob::Glob;
use knox_util::js;
use std::cmp::Reverse;
use std::collections::HashMap;

#[derive(Clone, Debug)]
struct Rule {
    team: String,
    lead: Option<String>,
    glob: String,
    pattern: Glob,
}

/// What Release says about one landing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastLanding {
    pub seat: String,
    pub team: Option<String>,
    pub paths: Vec<String>,
    pub green: bool,
    pub at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OwnerSource {
    Declared,
    Learned,
    #[default]
    None,
}

impl std::fmt::Display for OwnerSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Declared => "declared",
            Self::Learned => "learned",
            Self::None => "none",
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Owner {
    pub team: Option<String>,
    /// Who reviews: the lead of the team, or the last seat that landed there.
    pub seat: Option<String>,
    pub source: OwnerSource,
    /// The glob or the folder that matched.
    pub matched: Option<String>,
}

/// The paths of a change that one seat owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnedPaths {
    pub team: Option<String>,
    pub seat: String,
    pub source: OwnerSource,
    pub matched: Option<String>,
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Owners {
    pub owners: Vec<OwnedPaths>,
    /// These need a second engineer as the reviewer.
    pub unowned: Vec<String>,
}

fn normalize(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = re!(r"^\.\/+").replace(&path, "");
    let path = re!(r"\/+").replace_all(&path, "/");
    path.strip_suffix('/').unwrap_or(&path).to_string()
}

/// Whether the whole relative path matches, not only its last part.
pub fn path_matches(path: &str, glob: &str) -> bool {
    Glob::rule(glob).is_match(&normalize(path))
}

/// The path, then every folder above it: `a/b/c.ts`, `a/b`, `a`. Not the root, which says nothing about who knows a file.
fn chain(path: &str) -> Vec<String> {
    let path = normalize(path);
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    (1..=parts.len()).rev().map(|n| parts[..n].join("/")).collect()
}

/// The last green landing of each path and folder. A red one makes nobody an owner.
#[derive(Clone, Debug, Default)]
pub struct LearnedOwnership(HashMap<String, (String, Option<String>, i64)>);

impl LearnedOwnership {
    pub fn new(records: &[PastLanding]) -> Self {
        let mut learned = Self::default();
        records.iter().for_each(|record| learned.add(record));
        learned
    }

    pub fn add(&mut self, record: &PastLanding) {
        if !record.green {
            return;
        }
        for prefix in record.paths.iter().flat_map(|path| chain(path)) {
            let is_later = |(seat, _, at): &(String, Option<String>, i64)| record.at > *at || (record.at == *at && js::compare(&record.seat, seat).is_lt());
            if self.0.get(&prefix).is_none_or(is_later) {
                self.0.insert(prefix, (record.seat.clone(), record.team.clone(), record.at));
            }
        }
    }

    fn owner_of(&self, path: &str) -> Option<Owner> {
        let prefix = chain(path).into_iter().find(|prefix| self.0.contains_key(prefix))?;
        let (seat, team, _) = self.0.get(&prefix)?;
        Some(Owner { team: team.clone(), seat: Some(seat.clone()), source: OwnerSource::Learned, matched: Some(prefix) })
    }
}

#[derive(Clone, Debug, Default)]
pub struct OwnershipMap {
    /// The most specific first.
    rules: Vec<Rule>,
    learned: LearnedOwnership,
}

impl OwnershipMap {
    pub fn new(teams: &[Team], landings: &[PastLanding]) -> Self {
        let mut rules: Vec<Rule> = Vec::new();
        for team in teams {
            let rule = |glob: &String| Rule { team: team.id.clone(), lead: team.lead.clone(), glob: glob.clone(), pattern: Glob::rule(glob) };
            rules.extend(team.owned_paths.iter().map(rule));
        }
        // The sort is stable, so the order of the teams decides at last.
        rules.sort_by_key(|rule| {
            let wildcards = re!(r"\*\*|\*|\?");
            let literal = wildcards.replace_all(&rule.glob, "");
            (Reverse(js::len(&literal)), wildcards.find_iter(&rule.glob).count())
        });
        Self { rules, learned: LearnedOwnership::new(landings) }
    }

    fn declared(&self, path: &str) -> Option<&Rule> {
        let path = normalize(path);
        self.rules.iter().find(|rule| rule.pattern.is_match(&path))
    }

    /// The team whose glob is the most specific one for this path.
    pub fn declared_team(&self, path: &str) -> Option<&str> {
        self.declared_by(path).map(|(team, _)| team)
    }

    /// The team that owns a path by its declaration, and the glob that says so.
    pub fn declared_by(&self, path: &str) -> Option<(&str, &str)> {
        self.declared(path).map(|rule| (rule.team.as_str(), rule.glob.as_str()))
    }

    pub fn owner_of(&self, path: &str) -> Owner {
        let rule = self.declared(path);
        let of_rule =
            |rule: &Rule| Owner { team: Some(rule.team.clone()), seat: rule.lead.clone(), source: OwnerSource::Declared, matched: Some(rule.glob.clone()) };
        if let Some(rule) = rule.filter(|rule| rule.lead.is_some()) {
            return of_rule(rule);
        }
        match self.learned.owner_of(path) {
            Some(owner) => Owner { team: rule.map(|rule| rule.team.clone()).or(owner.team), ..owner },
            None => rule.map(of_rule).unwrap_or_default(),
        }
    }

    /// The owners of a change, with their paths.
    pub fn owners_of(&self, paths: &[&str]) -> Owners {
        let mut paths: Vec<String> = paths.iter().map(|path| normalize(path)).collect();
        paths.sort_by(|a, b| js::compare(a, b));
        paths.dedup();
        let mut unowned = Vec::new();
        let mut owners: IndexMap<(Option<String>, String), OwnedPaths> = IndexMap::new();
        for path in paths {
            let Owner { team, seat, source, matched } = self.owner_of(&path);
            let Some(seat) = seat else {
                unowned.push(path);
                continue;
            };
            let owned = owners.entry((team.clone(), seat.clone())).or_insert_with(|| OwnedPaths { team, seat, source, matched, paths: Vec::new() });
            owned.paths.push(path);
        }
        Owners { owners: owners.into_values().collect(), unowned }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::SCHEMA_VERSION;

    fn team(id: &str, lead: Option<&str>, owns: &str) -> Team {
        Team {
            schema_version: SCHEMA_VERSION,
            id: id.into(),
            name: id.into(),
            lead: lead.map(str::to_string),
            owned_paths: vec![owns.into()],
            seats: Vec::new(),
        }
    }

    fn teams() -> Vec<Team> {
        vec![team("core", Some("core-lead"), "**"), team("auth", Some("auth-lead"), "src/auth/**"), team("docs", None, "docs/**")]
    }

    fn landing(seat: &str, path: &str, green: bool, at: i64) -> PastLanding {
        PastLanding { seat: seat.into(), team: None, paths: vec![path.into()], green, at }
    }

    #[test]
    fn the_most_specific_glob_wins() {
        let map = OwnershipMap::new(&teams(), &[]);
        let expected = Owner { team: Some("auth".into()), seat: Some("auth-lead".into()), source: OwnerSource::Declared, matched: Some("src/auth/**".into()) };
        assert_eq!(map.owner_of("src/auth/login.ts"), expected);
        assert_eq!(map.owner_of("./src\\auth\\x.ts"), expected);
        assert_eq!(map.owner_of("src/cli/main.ts").seat.as_deref(), Some("core-lead"));
    }

    #[test]
    fn without_a_lead_the_last_green_landing_decides() {
        let intro = "docs/guide/intro.md";
        let landings = [
            landing("eng-1", intro, true, 10),
            landing("eng-2", intro, true, 20),
            landing("eng-1", intro, false, 30),
            landing("eng-1", "docs/api/x.md", true, 5),
        ];
        let map = OwnershipMap::new(&teams(), &landings);
        for (path, seat, matched) in
            [(intro, "eng-2", intro), ("docs/guide/new.md", "eng-2", "docs/guide"), ("docs/other.md", "eng-2", "docs"), ("docs/api/y.md", "eng-1", "docs/api")]
        {
            let owner = map.owner_of(path);
            assert_eq!((owner.team.as_deref(), owner.seat.as_deref(), owner.source), (Some("docs"), Some(seat), OwnerSource::Learned), "{path}");
            assert_eq!(owner.matched.as_deref(), Some(matched));
        }
        let tie = OwnershipMap::new(&[], &[landing("b", "x/y.ts", true, 1), landing("a", "x/y.ts", true, 1)]);
        assert_eq!(tie.owner_of("x/y.ts").seat.as_deref(), Some("a"));
        assert_eq!(tie.owner_of("other/file.ts"), Owner::default());
    }

    #[test]
    fn a_change_is_grouped_by_owner() {
        let map = OwnershipMap::new(&teams()[1..], &[]);
        let Owners { owners, unowned } = map.owners_of(&["src/auth/b.ts", "src/x.ts", "src/auth/a.ts", "docs/a.md", "./src/x.ts"]);
        assert_eq!((owners.len(), owners[0].seat.as_str()), (1, "auth-lead"));
        assert_eq!(owners[0].paths, ["src/auth/a.ts", "src/auth/b.ts"]);
        assert_eq!(unowned, ["docs/a.md", "src/x.ts"]);
    }

    #[test]
    fn a_glob_is_about_the_whole_path() {
        assert!(path_matches("src/auth/x.ts", "src/auth/**"));
        assert!(!path_matches("lib/src/auth/x.ts", "src/auth/**"));
    }
}
