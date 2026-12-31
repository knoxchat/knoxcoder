// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The change of a checkpoint tree as text (`treeDiff.ts`, ORG-189): a unified diff with `diff --git` headers, which reviews, security
//! rules and hashes read like one of git. A file that is no text is there with the hashes of its bytes, so the hash of the change still
//! covers it. The hash also is what a review is about, so the text is that of 2.x to the byte.

use super::store::{OpenStore, TreeChange, TreeEntry};
use anyhow::Result;
use knox_util::line_diff;

/// More edits than this show the file as replaced.
const MAX_EDITS: usize = 3_000;
const CONTEXT: usize = 3;
const NO_NEWLINE: &str = "\\ No newline at end of file";

/// The text of a file; `None` when it is not text.
pub fn exact_text(bytes: &[u8]) -> Option<&str> {
    if bytes.contains(&0) { None } else { std::str::from_utf8(bytes).ok() }
}

fn header((old_start, old): (usize, usize), (new_start, new): (usize, usize)) -> String {
    let range = |start: usize, count: usize| if count == 1 { start.to_string() } else { format!("{start},{count}") };
    format!("@@ -{} +{} @@", range(old_start, old), range(new_start, new))
}

fn push(out: &mut Vec<String>, sign: char, lines: &[&str]) {
    for line in lines {
        out.push(format!("{sign}{}", line.strip_suffix('\n').unwrap_or(line)));
        if !line.ends_with('\n') {
            out.push(NO_NEWLINE.into());
        }
    }
}

/// The hunks with three lines around each edit; edits with at most six lines between them are in one (`structuredPatch`).
fn hunks(before: &str, after: &str) -> Vec<String> {
    let (old, new): (Vec<&str>, Vec<&str>) = (before.split_inclusive('\n').collect(), after.split_inclusive('\n').collect());
    let mut out = Vec::new();
    let Some(parts) = line_diff::diff_within(&old, &new, MAX_EDITS) else {
        out.push(header((usize::from(!old.is_empty()), old.len()), (usize::from(!new.is_empty()), new.len())));
        push(&mut out, '-', &old);
        push(&mut out, '+', &new);
        return out;
    };
    let mut at = 0;
    while let Some(first) = parts[at..].iter().position(|part| !part.same).map(|next| at + next) {
        let is_near = |at: &usize| !(parts[*at].same && (parts[*at].old.len() > CONTEXT * 2 || at + 1 == parts.len()));
        let end = (first..parts.len()).find(|at| !is_near(at)).unwrap_or(parts.len());
        let (lead, trail) =
            (first.checked_sub(1).map_or(0, |before| parts[before].old.len().min(CONTEXT)), parts.get(end).map_or(0, |after| after.old.len().min(CONTEXT)));
        let old_range = parts[first].old.start - lead..parts[end - 1].old.end + trail;
        let new_range = parts[first].new.start - lead..parts[end - 1].new.end + trail;
        // Without old lines, too, the first line is 1 here, where git says 0.
        out.push(header((old_range.start + 1, old_range.len()), (new_range.start + 1, new_range.len())));
        push(&mut out, ' ', &old[old_range.start..parts[first].old.start]);
        for part in &parts[first..end] {
            if part.same {
                push(&mut out, ' ', &old[part.old.clone()]);
            } else {
                push(&mut out, '-', &old[part.old.clone()]);
                push(&mut out, '+', &new[part.new.clone()]);
            }
        }
        push(&mut out, ' ', &old[parts[end - 1].old.end..old_range.end]);
        at = end;
    }
    out
}

fn mode(entry: &TreeEntry) -> &'static str {
    if entry.is_exec() { "100755" } else { "100644" }
}

/// The patch of these changes; their contents must be in the store.
pub fn patch(trees: &OpenStore, changes: &[TreeChange]) -> Result<String> {
    let mut out: Vec<String> = Vec::new();
    for TreeChange { path, before, after } in changes {
        out.push(format!("diff --git a/{path} b/{path}"));
        match (before, after) {
            (None, Some(after)) => out.push(format!("new file mode {}", mode(after))),
            (Some(before), None) => out.push(format!("deleted file mode {}", mode(before))),
            (Some(before), Some(after)) if before.is_exec() != after.is_exec() => {
                out.extend([format!("old mode {}", mode(before)), format!("new mode {}", mode(after))]);
            }
            _ => {}
        }
        let [old, new] = [before, after].map(|entry| entry.as_ref().map(|entry| entry.sha.as_str()));
        if old == new {
            continue;
        }
        let name = |side: &str, sha: Option<&str>| sha.map_or("/dev/null".into(), |_| format!("{side}/{path}"));
        let (old_name, new_name) = (name("a", old), name("b", new));
        let read = |sha: Option<&str>| sha.map(|sha| trees.read(sha)).transpose();
        let (old_bytes, new_bytes) = (read(old)?.unwrap_or_default(), read(new)?.unwrap_or_default());
        let (Some(old_text), Some(new_text)) = (exact_text(&old_bytes), exact_text(&new_bytes)) else {
            out.push(format!("Binary files {old_name} and {new_name} differ"));
            out.push(format!("sha256 {} -> {}", old.unwrap_or("-"), new.unwrap_or("-")));
            continue;
        };
        let hunks = hunks(old_text, new_text);
        if !hunks.is_empty() {
            out.extend([format!("--- {old_name}"), format!("+++ {new_name}")]);
            out.extend(hunks);
        }
    }
    Ok(if out.is_empty() { String::new() } else { out.join("\n") + "\n" })
}
