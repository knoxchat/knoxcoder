// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Whether two tickets can touch the same file (`scopeOverlap.ts`, ORG-063).
//!
//! The answer is no only when no path can match both globs, so tickets that run at the same time never write the same file. It may
//! be yes for globs that share no path: then two tickets run one after the other, which costs only time.

use crate::types::Ticket;
use knox_config::policy::glob::{self, Glob};
use knox_util::paths::{IGNORES_CASE, fold_case};
use std::collections::{HashMap, HashSet};

const WILD: [char; 2] = ['*', '?'];

/// Whether one part of a path can match both patterns.
fn segments_overlap(a: &str, b: &str) -> bool {
    let is_wild = |segment: &str| segment.contains(WILD);
    match (is_wild(a), is_wild(b)) {
        (false, false) => a == b,
        (false, true) => Glob::new(b).is_match(a),
        (true, false) => Glob::new(a).is_match(b),
        // Only the plain ends can rule it out.
        (true, true) => {
            let start = |segment: &str| segment.split(WILD).next().unwrap_or_default().to_string();
            let end = |segment: &str| segment.rsplit(WILD).next().unwrap_or_default().to_string();
            let ((start_a, start_b), (end_a, end_b)) = ((start(a), start(b)), (end(a), end(b)));
            (start_a.starts_with(&start_b) || start_b.starts_with(&start_a)) && (end_a.ends_with(&end_b) || end_b.ends_with(&end_a))
        }
    }
}

/// False only when no path can match both globs.
pub fn globs_overlap(a: &str, b: &str) -> bool {
    // Windows and macOS write `Src/a.ts` and `src/a.ts` to one file.
    let normalize = |glob: &str| if IGNORES_CASE { fold_case(&glob::normalize(glob)) } else { glob::normalize(glob) };
    let (a, b) = (normalize(a), normalize(b));
    let split = |glob: &str| glob.split('/').filter(|part| !part.is_empty()).map(str::to_string).collect::<Vec<_>>();
    let (a, b) = (split(&a), split(&b));
    // `a**b` can span folders.
    if a.iter().chain(&b).any(|part| part.contains("**") && part != "**") {
        return true;
    }
    // `can[i][j]`: the rest of `a` from `i` and that of `b` from `j` can match the same path.
    let mut can = vec![vec![false; b.len() + 1]; a.len() + 1];
    for i in (0..=a.len()).rev() {
        for j in (0..=b.len()).rev() {
            let (any_a, any_b) = (a.get(i).is_some_and(|part| part == "**"), b.get(j).is_some_and(|part| part == "**"));
            can[i][j] = if any_a || any_b {
                (any_a && (can[i + 1][j] || (j < b.len() && can[i][j + 1]))) || (any_b && (can[i][j + 1] || (i < a.len() && can[i + 1][j])))
            } else if i < a.len() && j < b.len() {
                can[i + 1][j + 1] && segments_overlap(&a[i], &b[j])
            } else {
                i == a.len() && j == b.len()
            };
        }
    }
    can[0][0]
}

/// The first pair of globs that may share a path.
pub fn scope_overlap<'a>(a: &'a [String], b: &'a [String]) -> Option<(&'a str, &'a str)> {
    a.iter().find_map(|x| b.iter().find(|y| globs_overlap(x, y)).map(|y| (x.as_str(), y.as_str())))
}

/// Whether `a` waits for ticket `b`, also through others.
pub fn depends_on(a: &Ticket, b: &str, tickets: &HashMap<&str, &Ticket>) -> bool {
    let mut open: Vec<&str> = a.deps.iter().map(String::as_str).collect();
    let mut seen = HashSet::new();
    while let Some(id) = open.pop() {
        if id == b {
            return true;
        }
        if seen.insert(id) {
            open.extend(tickets.get(id).into_iter().flat_map(|ticket| &ticket.deps).map(String::as_str));
        }
    }
    false
}

/// Two tickets that must not run at the same time, although neither waits for the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    pub a: String,
    pub b: String,
    pub globs: (String, String),
}

pub fn unordered_overlaps(tickets: &[Ticket]) -> Vec<Overlap> {
    let by_id: HashMap<&str, &Ticket> = tickets.iter().map(|ticket| (ticket.id.as_str(), ticket)).collect();
    let mut overlaps = Vec::new();
    for (at, a) in tickets.iter().enumerate() {
        for b in &tickets[at + 1..] {
            if depends_on(a, &b.id, &by_id) || depends_on(b, &a.id, &by_id) {
                continue;
            }
            if let Some((x, y)) = scope_overlap(&a.scope, &b.scope) {
                overlaps.push(Overlap { a: a.id.clone(), b: b.id.clone(), globs: (x.into(), y.into()) });
            }
        }
    }
    overlaps
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ownership::path_matches;
    use crate::testing::{strings, ticket};

    #[test]
    fn globs_that_share_no_path_do_not_overlap() {
        for (a, b, expected) in [
            ("src/cli.ts", "src/cli.ts", true),
            ("src/cli.ts", "src/server.ts", false),
            ("src/**", "src/cli.ts", true),
            ("src/**", "test/**", false),
            ("src/cli/**", "src/server/**", false),
            ("src/*.ts", "src/cli.ts", true),
            ("src/*.ts", "src/cli.js", false),
            ("src/*.ts", "src/a/b.ts", false),
            ("src/**/*.test.ts", "src/a/b/c.test.ts", true),
            ("src/**/*.test.ts", "test/a.test.ts", false),
            ("**", "anything/at/all", true),
            // A bare name matches at any depth.
            ("*.md", "docs/guide.md", true),
            ("*.md", "src/a.ts", false),
            ("src/a*.ts", "src/b*.ts", false),
            ("src/a*.ts", "src/*b.ts", true),
            ("src/*.ts", "src/*.js", false),
            ("src/cli", "src/cli/x.ts", false),
        ] {
            assert_eq!([globs_overlap(a, b), globs_overlap(b, a)], [expected; 2], "{a} and {b}");
        }
    }

    #[test]
    fn a_shared_path_is_never_missed() {
        let paths = ["src/cli.ts", "src/a/b.ts", "src/a/b.test.ts", "test/a.test.ts", "docs/x.md", "README.md", "src/ab.ts", "a/b/c/d.ts"];
        let globs = ["src/**", "src/*.ts", "src/a/**", "**/*.test.ts", "*.md", "src/a*.ts", "src/*b.ts", "a/**/d.ts", "test/**", "**", "src/cli.ts"];
        for a in globs {
            for b in globs {
                let is_shared = paths.iter().any(|path| path_matches(path, a) && path_matches(path, b));
                assert!(!is_shared || globs_overlap(a, b), "{a} and {b}");
            }
        }
    }

    #[test]
    fn tickets_in_order_do_not_overlap() {
        assert_eq!(scope_overlap(&strings(&["src/a/**", "docs/**"]), &strings(&["docs/x.md"])), Some(("docs/**", "docs/x.md")));
        assert_eq!(scope_overlap(&strings(&["src/a/**"]), &strings(&["src/b/**"])), None);
        let of = |n, scope: &[&str], deps: &[&str]| Ticket { scope: strings(scope), deps: strings(deps), ..ticket(n) };
        let tickets = [of(1, &["src/**"], &[]), of(2, &["src/x.ts"], &["KX-3"]), of(3, &["docs/**"], &["KX-1"]), of(4, &["src/y.ts"], &[])];
        let overlap = Overlap { a: "KX-1".into(), b: "KX-4".into(), globs: ("src/**".into(), "src/y.ts".into()) };
        assert_eq!(unordered_overlaps(&tickets), [overlap]);
    }
}
