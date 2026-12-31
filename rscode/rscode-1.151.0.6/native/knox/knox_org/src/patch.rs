// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reads unified git patches: the diff of a change request is one.

use crate::types::Diffstat;
use indexmap::IndexMap;
use knox_util::{crypto, js};
use std::collections::BTreeSet;

/// What a review is about: the SHA-256 of the patch (contract I-5).
pub fn diff_hash(patch: &str) -> String {
    crypto::sha256_hex(patch)
}

/// The lines that each file gains and loses.
pub fn diffstat(patch: &str) -> IndexMap<String, Diffstat> {
    let mut stat: IndexMap<String, Diffstat> = IndexMap::new();
    let mut current: Option<usize> = None;
    let mut in_hunk = false;
    for line in patch.split('\n') {
        if let Some(header) = re!(r"^diff --git a\/(.+?) b\/(.+)$").captures(line) {
            let entry = stat.entry(header[2].to_string());
            current = Some(entry.index());
            entry.or_default();
            in_hunk = false;
            continue;
        }
        in_hunk |= line.starts_with("@@");
        let Some((_, counts)) = current.filter(|_| in_hunk).and_then(|at| stat.get_index_mut(at)) else { continue };
        if line.starts_with('+') && !line.starts_with("+++") {
            counts.added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            counts.removed += 1;
        }
    }
    stat
}

/// The added lines of each file that is not deleted.
pub fn added_lines(patch: &str) -> IndexMap<&str, Vec<&str>> {
    let mut added: IndexMap<&str, Vec<&str>> = IndexMap::new();
    let mut file = None;
    for line in patch.split('\n') {
        if let Some(target) = line.strip_prefix("+++ ") {
            let target = js::trim(target);
            file = (target != "/dev/null").then(|| target.strip_prefix("b/").unwrap_or(target));
        } else if let (Some(file), Some(text)) = (file.filter(|file| !file.is_empty()), line.strip_prefix('+')) {
            added.entry(file).or_default().push(text);
        }
    }
    added
}

/// The part of each file, by its new path, without the `index` lines: these change with other files (`filePatchSections`).
pub fn sections(patch: &str) -> IndexMap<&str, String> {
    let mut sections: IndexMap<&str, Vec<&str>> = IndexMap::new();
    for line in patch.split('\n') {
        if let Some(header) = re!(r"^diff --git a\/(.+?) b\/(.+)$").captures(line) {
            let file = header.get(2).map_or("", |file| file.as_str());
            // Of a file that is there twice, the last one counts.
            sections.insert(file, vec![line]);
            let last = sections.len() - 1;
            if let Some(at) = sections.get_index_of(file) {
                sections.move_index(at, last);
            }
        } else if let Some((_, lines)) = sections.last_mut().filter(|_| !re!(r"^index [0-9a-f]+\.\.[0-9a-f]+").is_match(line)) {
            lines.push(line);
        }
    }
    sections.into_iter().map(|(file, lines)| (file, lines.join("\n"))).collect()
}

/// One line that a patch adds or removes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChangedLine<'a> {
    pub file: &'a str,
    pub is_added: bool,
    pub text: &'a str,
}

pub fn changed_lines(patch: &str) -> Vec<ChangedLine<'_>> {
    let mut lines = Vec::new();
    let mut file = "";
    for line in patch.split('\n') {
        if let Some(header) = re!(r"^diff --git a\/(.+?) b\/(.+)$").captures(line) {
            file = header.get(2).map_or("", |file| file.as_str());
        } else if !line.starts_with("+++ ") && !line.starts_with("--- ") {
            let added = line.strip_prefix('+').map(|text| ChangedLine { file, is_added: true, text });
            lines.extend(added.or_else(|| line.strip_prefix('-').map(|text| ChangedLine { file, is_added: false, text })));
        }
    }
    lines
}

/// The files that a patch deletes or renames.
pub fn removed_paths(patch: &str) -> BTreeSet<String> {
    let mut removed = BTreeSet::new();
    let mut current: Option<String> = None;
    for line in patch.split('\n') {
        if let Some(header) = re!(r"^diff --git a\/(.+?) b\/(.+)$").captures(line) {
            if header[1] != header[2] {
                removed.insert(header[1].to_string());
            }
            current = Some(header[1].to_string());
        } else if line.starts_with("deleted file mode") || line == "+++ /dev/null" {
            removed.extend(current.clone());
        } else if let Some(from) = line.strip_prefix("rename from ").filter(|from| !from.is_empty()) {
            removed.insert(from.into());
        }
    }
    removed
}

pub(crate) fn is_test_file(file: &str) -> bool {
    re!(r"(?:^|\/)(?:test|tests|__tests__)\/|\.(?:test|spec)\.[^/]+$").is_match(file)
}

/// The exported declarations of TypeScript, JavaScript, Rust and Go that a patch adds and removes, outside tests (`apiChanges`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApiChanges {
    /// Also those that were declared before and changed.
    pub added: BTreeSet<String>,
    pub removed: BTreeSet<String>,
    /// Those of `added` that were declared before, too.
    pub redeclared: BTreeSet<String>,
}

pub fn api_changes(patch: &str) -> ApiChanges {
    let declaration = re!(
        r"^\s*(?:export\s+(?:default\s+)?(?:declare\s+)?(?:async\s+)?(?:function\*?|const|let|var|class|interface|type|enum|abstract\s+class)\s+([A-Za-z_$][\w$]*)|pub(?:\([^)]*\))?\s+(?:async\s+)?(?:fn|struct|enum|trait|type|const|static|mod)\s+([A-Za-z_]\w*)|func\s+(?:\([^)]*\)\s*)?([A-Z]\w*)\s*\()"
    );
    let mut changes = ApiChanges::default();
    let mut file = "";
    for line in patch.split('\n') {
        if let Some(target) = line.strip_prefix("+++ ") {
            file = target.strip_prefix("b/").unwrap_or(target);
        }
        if line.starts_with("+++ ") || line.starts_with("--- ") || is_test_file(file) {
            continue;
        }
        let (names, text) = match (line.strip_prefix('+'), line.strip_prefix('-')) {
            (Some(text), _) => (&mut changes.added, text),
            (_, Some(text)) => (&mut changes.removed, text),
            _ => continue,
        };
        let name = declaration.captures(text).and_then(|found| found.get(1).or(found.get(2)).or(found.get(3)));
        names.extend(name.map(|name| name.as_str().to_string()));
    }
    // One that was moved or changed was not removed.
    let ApiChanges { added, removed, redeclared } = &mut changes;
    redeclared.extend(removed.extract_if(.., |name| added.contains(name)));
    changes
}

/// For tests: a patch of one file.
#[cfg(test)]
pub(crate) fn of(file: &str, added: &[&str], removed: &[&str]) -> String {
    let mut lines = vec![format!("diff --git a/{file} b/{file}"), format!("--- a/{file}"), format!("+++ b/{file}"), "@@ -1 +1 @@".into()];
    lines.extend(removed.iter().map(|line| format!("-{line}")));
    lines.extend(added.iter().map(|line| format!("+{line}")));
    lines.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_lines_per_file() {
        let patch = of("a c/x.ts", &["1", "++ 2", "+3"], &["1"]) + &of("y.ts", &[], &["-- gone"]) + "diff --git a/old.ts b/new.ts\nrename from old.ts\n";
        let stat = diffstat(&patch);
        let counts: Vec<(&str, i64, i64)> = stat.iter().map(|(file, stat)| (file.as_str(), stat.added, stat.removed)).collect();
        // As in 2.x, an added line that begins with `++` is taken for a header.
        assert_eq!(counts, [("a c/x.ts", 2, 1), ("y.ts", 0, 0), ("new.ts", 0, 0)]);
        assert_eq!(diff_hash("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn sections_leave_blob_ids_out() {
        let patch = "diff --git a/a.ts b/a.ts\nindex 12ab..34cd 100644\n+x\ndiff --git a/b.ts b/b.ts\n+y";
        let expected = [("a.ts", "diff --git a/a.ts b/a.ts\n+x".to_string()), ("b.ts", "diff --git a/b.ts b/b.ts\n+y".into())];
        assert_eq!(sections(patch).into_iter().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn added_lines_leave_deleted_files_out() {
        let patch = of("a.ts", &["x"], &["w"]) + "diff --git a/b.ts b/b.ts\n--- a/b.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-gone\n";
        assert_eq!(added_lines(&patch).into_iter().collect::<Vec<_>>(), [("a.ts", vec!["x"])]);
    }

    #[test]
    fn exports_come_and_go_outside_tests_and_moves() {
        let changes = |file: &str, added: &[&str], removed: &[&str]| {
            let ApiChanges { added, removed, redeclared } = api_changes(&of(file, added, removed));
            [added, removed, redeclared].map(|names| names.into_iter().collect::<Vec<_>>().join(" "))
        };
        assert_eq!(changes("src/a.ts", &["export function b() {}", "export const C = 1;"], &["export function a() {}"]), ["C b", "a", ""]);
        assert_eq!(changes("src/a.ts", &["export async function a(x: number) {}"], &["export function a() {}"]), ["a", "", "a"]);
        assert_eq!(changes("src/lib.rs", &["pub fn new() -> Self {}"], &["pub(crate) struct Old;"]), ["new", "Old", ""]);
        assert_eq!(changes("a.go", &["func (s *Server) Serve(", "func local("], &[]), ["Serve", "", ""]);
        assert_eq!(changes("test/a.test.ts", &[], &["export function helper() {}"]), ["", "", ""]);
    }
}
