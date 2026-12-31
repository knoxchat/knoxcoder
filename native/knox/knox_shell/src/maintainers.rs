// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The MAINTAINERS file of Linux and QEMU (HL-20, `maintainersParse.ts`): who looks after a path. The model gets the
//! records that match, never the file.

use crate::build::lines;
use knox_util::js;
use std::cmp::Reverse;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MaintainerRecord {
    pub title: String,
    pub maintainers: Vec<String>,
    pub reviewers: Vec<String>,
    pub lists: Vec<String>,
    pub status: Option<String>,
    pub files: Vec<String>,
    pub excludes: Vec<String>,
    pub keywords: Vec<String>,
}

/// Records that were found; `truncated` when there are more.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MaintainerHits<'a> {
    pub hits: Vec<&'a MaintainerRecord>,
    pub truncated: bool,
}

/// `./a\b` and `/a/b` as `a/b`.
pub fn normalize_maintainer_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    path.strip_prefix("./").unwrap_or(&path).trim_start_matches('/').to_string()
}

/// `*` and `?` in one part of a path.
fn part_matches(part: &[char], glob: &[char]) -> bool {
    let (mut at, mut star) = ((0, 0), None);
    while at.0 < part.len() {
        match glob.get(at.1) {
            Some('*') => {
                star = Some(at);
                at.1 += 1;
            }
            Some(c) if *c == '?' || *c == part[at.0] => at = (at.0 + 1, at.1 + 1),
            _ => {
                // The last star takes one character more.
                let Some((start, glob_at)) = star else { return false };
                star = Some((start + 1, glob_at));
                at = (start + 1, glob_at + 1);
            }
        }
    }
    glob[at.1..].iter().all(|c| *c == '*')
}

/// A shell glob from the root of the repository; one that ends in `/` has everything below it.
pub fn match_maintainer_pattern(path: &str, pattern: &str) -> bool {
    let (path, pattern) = (normalize_maintainer_path(path), normalize_maintainer_path(pattern));
    if path.is_empty() || pattern.is_empty() {
        return false;
    }
    if pattern == "*" || pattern == "**" {
        return true;
    }
    if let Some(folder) = pattern.strip_suffix('/') {
        return path == folder || path.starts_with(&pattern);
    }
    let parts = |text: &str| text.split('/').map(|part| part.chars().collect()).collect::<Vec<Vec<char>>>();
    let (path, pattern) = (parts(&path), parts(&pattern));
    path.len() == pattern.len() && path.iter().zip(&pattern).all(|(part, glob)| part_matches(part, glob))
}

pub fn parse_maintainers(text: &str) -> Vec<MaintainerRecord> {
    let mut records = Vec::new();
    let mut current: Option<MaintainerRecord> = None;
    let mut title: Vec<&str> = Vec::new();
    let mut end = |record: Option<MaintainerRecord>| records.extend(record.filter(|record| !record.title.is_empty()));
    for line in lines(text).map(js::trim) {
        if line.is_empty() {
            end(current.take());
            continue;
        }
        let Some(tag) = pattern!(r"^([A-Z]):\s*(.*)$").captures(line) else {
            end(current.take());
            title.push(line);
            continue;
        };
        let record = current.get_or_insert_with(|| MaintainerRecord { title: std::mem::take(&mut title).join(" "), ..MaintainerRecord::default() });
        let value = tag[2].to_string();
        match &tag[1] {
            "M" => record.maintainers.push(value),
            "R" => record.reviewers.push(value),
            "L" => record.lists.push(value),
            "S" => record.status = Some(value),
            "F" => record.files.push(value),
            "X" => record.excludes.push(value),
            "K" => record.keywords.push(value),
            _ => {}
        }
    }
    end(current);
    records
}

/// How closely a record names the path: 0 not at all, 1 by `*`, else the length of its pattern.
fn specificity(record: &MaintainerRecord, path: &str) -> usize {
    if record.excludes.iter().any(|pattern| match_maintainer_pattern(path, pattern)) {
        return 0;
    }
    let score = |pattern: &String| if pattern == "*" || pattern == "**" { 1 } else { js::len(&normalize_maintainer_path(pattern)) };
    record.files.iter().filter(|pattern| match_maintainer_pattern(path, pattern)).map(score).max().unwrap_or(0)
}

/// The records for a path, the closest first; `THE REST` only when there is nothing else.
pub fn lookup_maintainers<'a>(records: &'a [MaintainerRecord], path: &str, cap: usize) -> MaintainerHits<'a> {
    let mut found: Vec<(usize, &MaintainerRecord)> = records.iter().map(|record| (specificity(record, path), record)).filter(|(score, _)| *score > 0).collect();
    found.sort_by(|(a, first), (b, second)| Reverse(a).cmp(&Reverse(b)).then_with(|| js::locale_compare(&first.title, &second.title)));
    if found.iter().any(|(score, _)| *score > 1) {
        found.retain(|(score, _)| *score > 1);
    }
    MaintainerHits { truncated: found.len() > cap, hits: found.into_iter().take(cap).map(|(_, record)| record).collect() }
}

/// The records with `query` in any of their fields, in the order of the file.
pub fn search_maintainers<'a>(records: &'a [MaintainerRecord], query: &str, cap: usize) -> MaintainerHits<'a> {
    let query = js::trim(query).to_lowercase();
    if query.is_empty() {
        return MaintainerHits::default();
    }
    let matches = |record: &&MaintainerRecord| {
        let lists = [&record.maintainers, &record.reviewers, &record.lists, &record.files, &record.keywords];
        let fields = [&record.title].into_iter().chain(lists.into_iter().flatten()).chain(&record.status);
        fields.map(String::as_str).collect::<Vec<_>>().join("\n").to_lowercase().contains(&query)
    };
    let mut hits: Vec<&MaintainerRecord> = records.iter().filter(matches).take(cap + 1).collect();
    let truncated = hits.len() > cap;
    hits.truncate(cap);
    MaintainerHits { hits, truncated }
}

pub fn format_maintainer_record(record: &MaintainerRecord) -> String {
    let mut out = vec![format!("### {}", record.title)];
    let mut tag = |tag: &str, values: &[String], cap: usize| out.extend(values.iter().take(cap).map(|value| format!("{tag}: {value}")));
    tag("S", record.status.as_slice(), 1);
    tag("M", &record.maintainers, usize::MAX);
    tag("R", &record.reviewers, 4);
    tag("L", &record.lists, 4);
    let first = |values: &[String], cap: usize| values[..values.len().min(cap)].join(", ");
    if !record.files.is_empty() {
        out.push(format!("F: {}{}", first(&record.files, 8), if record.files.len() > 8 { ", …" } else { "" }));
    }
    if !record.excludes.is_empty() {
        out.push(format!("X: {}", first(&record.excludes, 4)));
    }
    out.join("\n")
}

/// `empty` when there are none; `cap` is what the search was limited to.
pub fn format_maintainer_hits(found: &MaintainerHits, cap: usize, empty: &str) -> String {
    if found.hits.is_empty() {
        return empty.to_string();
    }
    let body = found.hits.iter().map(|record| format_maintainer_record(record)).collect::<Vec<_>>().join("\n\n");
    if found.truncated { format!("{body}\n\ntruncated at {cap}; pass a narrower path/query") } else { body }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "MEMORY MANAGEMENT\n\
        M:\tAndrew Morton <akpm@linux-foundation.org>\n\
        L:\tlinux-mm@kvack.org\n\
        S:\tMaintained\n\
        F:\tinclude/linux/mm.h\n\
        F:\tmm/\n\
        X:\tmm/kmsan/\n\
        \n\
        FILESYSTEMS [GENERIC]\n\
        M:\tAlexander Viro <viro@zeniv.linux.org.uk>\n\
        F:\tfs/\n\
        \n\
        THE REST\n\
        M:\tNobody\n\
        S:\tOrphan\n\
        F:\t*";

    fn titles<'a>(found: &MaintainerHits<'a>) -> Vec<&'a str> {
        found.hits.iter().map(|record| record.title.as_str()).collect()
    }

    #[test]
    fn folders_and_globs_match() {
        for (path, pattern, matches) in [
            ("mm/filemap.c", "mm/", true),
            ("fs/read_write.c", "mm/", false),
            ("./include/linux/mm.h", "include/linux/mm.h", true),
            ("arch/x86/Makefile", "arch/*/Makefile", true),
            ("arch/x86/boot/Makefile", "arch/*/Makefile", false),
            ("drivers/net/a-b-c.c", "drivers/net/a*b*.c", true),
            ("drivers/net/a-b-c.h", "drivers/net/a*b*.c", false),
            ("mm/slab.c", "mm/sl?b.*", true),
            ("mm/slxc", "mm/sl.c", false),
            ("mm", "mm/", true),
            ("any/thing", "*", true),
            ("", "*", false),
        ] {
            assert_eq!(match_maintainer_pattern(path, pattern), matches, "{path} {pattern}");
        }
    }

    #[test]
    fn the_closest_record_wins_and_excludes_count() {
        let records = parse_maintainers(FILE);
        let found = lookup_maintainers(&records, "mm/filemap.c", 8);
        assert_eq!(titles(&found), ["MEMORY MANAGEMENT"]);
        assert!(found.hits[0].maintainers[0].contains("Andrew Morton"));
        assert_eq!(titles(&lookup_maintainers(&records, "mm/kmsan/kmsan.c", 8)), ["THE REST"]);
    }

    #[test]
    fn records_are_searched_and_shown() {
        let records = parse_maintainers(FILE);
        let found = search_maintainers(&records, " VIRO ", 12);
        assert_eq!(titles(&found), ["FILESYSTEMS [GENERIC]"]);
        assert_eq!(format_maintainer_hits(&found, 12, "none"), "### FILESYSTEMS [GENERIC]\nM: Alexander Viro <viro@zeniv.linux.org.uk>\nF: fs/");
        let found = search_maintainers(&records, "m", 1);
        assert!(found.truncated && format_maintainer_hits(&found, 1, "none").ends_with("\n\ntruncated at 1; pass a narrower path/query"));
        assert_eq!(format_maintainer_hits(&search_maintainers(&records, " ", 1), 1, "none"), "none");
    }
}
