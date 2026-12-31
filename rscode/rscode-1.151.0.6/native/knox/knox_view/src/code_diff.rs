// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The changes of a tool call as a diff with `+N/-N`, counted like the checkpoints do and not like Git.

use knox_util::line_diff;
use knox_util::tool_path::sanitize;
use serde_json::{Map, Value};

use crate::markdown::Fence;
use crate::state::ToolCall;
use crate::tools::args::{display_args, streamed_code};
use crate::tools::names;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DiffStats {
    pub additions: usize,
    pub deletions: usize,
}

impl DiffStats {
    pub fn is_empty(self) -> bool {
        self == Self::default()
    }
}

impl std::iter::Sum for DiffStats {
    fn sum<I: Iterator<Item = Self>>(stats: I) -> Self {
        stats.fold(Self::default(), |sum, stats| Self { additions: sum.additions + stats.additions, deletions: sum.deletions + stats.deletions })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileDiff {
    pub filepath: String,
    /// Lines with `+`, `-` or a space before them, or the plain text of a new file.
    pub code: String,
    pub is_diff: bool,
    pub stats: DiffStats,
    /// The first changed line of the new text with its context, 1-based.
    pub line: Option<usize>,
}

/// Lines shown around a change.
const CONTEXT: usize = 3;

pub fn file_diff(filepath: &str, old: &str, new: &str) -> FileDiff {
    let (old, new) = (line_diff::lines(old), line_diff::lines(new));
    let hunks = line_diff::diff(&old, &new);
    let mut file = FileDiff { filepath: filepath.into(), is_diff: true, ..FileDiff::default() };
    let mut lines = Vec::new();
    for (at, hunk) in hunks.iter().enumerate() {
        if !hunk.same {
            file.stats.deletions += hunk.old.len();
            file.stats.additions += hunk.new.len();
            file.line.get_or_insert(hunk.new.start + 1);
            lines.extend(old[hunk.old.clone()].iter().map(|line| format!("-{line}")));
            lines.extend(new[hunk.new.clone()].iter().map(|line| format!("+{line}")));
            continue;
        }
        // The end of the change before, and the start of the one after.
        let (is_first, is_last) = (at == 0, at + 1 == hunks.len());
        let after = if is_first { hunk.new.start } else { (hunk.new.start + CONTEXT).min(hunk.new.end) };
        let before = if is_last { hunk.new.end } else { hunk.new.end.saturating_sub(CONTEXT).max(after) };
        lines.extend(new[hunk.new.start..after].iter().map(|line| format!(" {line}")));
        if !is_last {
            file.line.get_or_insert(before + 1);
            lines.extend(new[before..hunk.new.end].iter().map(|line| format!(" {line}")));
        }
    }
    // A patch that streams starts with lines that stay.
    if file.stats.is_empty() && !new.is_empty() {
        (lines, file.line) = (new.iter().map(|line| format!(" {line}")).collect(), Some(1));
    }
    file.code = lines.join("\n");
    file
}

fn is_patch(code: &str) -> bool {
    re!(r"(?m)^\*\*\* (?:Begin Patch|Add File:|Update File:|Delete File:)").is_match(code)
}

/// The files of a `*** Begin Patch`, also one that still streams.
pub fn split_patch(code: &str) -> Vec<FileDiff> {
    struct Side {
        kind: String,
        filepath: String,
        old: Vec<String>,
        new: Vec<String>,
    }
    let mut files: Vec<Side> = Vec::new();
    for line in code.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)) {
        if let Some(header) = re!(r"^\*\*\* (Add|Update|Delete) File:\s*(.+?)\s*$").captures(line) {
            files.push(Side { kind: header[1].into(), filepath: sanitize(&header[2]), old: Vec::new(), new: Vec::new() });
            continue;
        }
        let Some(file) = files.last_mut() else { continue };
        if let Some(moved) = re!(r"^\*\*\* Move to:\s*(.+?)\s*$").captures(line) {
            file.filepath = sanitize(&moved[1]);
        }
        if line.is_empty() || line.starts_with("*** ") || line.starts_with("@@") {
            continue;
        }
        let text = |marker: char| line.strip_prefix([marker, ' ']).unwrap_or(line).to_string();
        match (file.kind.as_str(), line.as_bytes()[0]) {
            ("Add", _) => file.new.push(text('+')),
            ("Delete", _) => file.old.push(text('-')),
            (_, b'+') => file.new.push(text('+')),
            (_, b'-') => file.old.push(text('-')),
            _ => {
                file.old.push(text(' '));
                file.new.push(text(' '));
            }
        }
    }
    files.iter().filter(|file| !file.filepath.is_empty()).map(|file| file_diff(&file.filepath, &file.old.join("\n"), &file.new.join("\n"))).collect()
}

/// The first file that a patch names.
pub fn first_patch_file(patch: &str) -> Option<&str> {
    let file = re!(r"\*\*\* (?:Add|Update|Delete|Move) File: (.+)").captures(patch)?.extract::<1>().1[0];
    Some(knox_util::js::trim(file)).filter(|file| !file.is_empty())
}

/// The numbers of a patch in a reply. `None` for other code: a reply says nothing of what it replaces.
pub fn fence_stats(fence: &Fence) -> Option<DiffStats> {
    if !is_patch(&fence.code) {
        return None;
    }
    Some(split_patch(&fence.code).into_iter().map(|file| file.stats).sum()).filter(|stats: &DiffStats| !stats.is_empty())
}

fn text(args: &Map<String, Value>, keys: [&str; 4]) -> Option<String> {
    keys.iter().find_map(|key| args.get(*key)?.as_str()).map(Into::into)
}

/// The old and new texts of an edit.
fn edits(args: &Map<String, Value>) -> Vec<(String, String)> {
    let edit = |args: &Map<String, Value>| {
        let old = text(args, ["old_string", "oldText", "old_str", "old_text"]);
        let new = text(args, ["new_string", "newText", "new_str", "new_text"]);
        (old.is_some() || new.is_some()).then(|| (old.unwrap_or_default(), new.unwrap_or_default()))
    };
    match args.get("edits").and_then(Value::as_array).filter(|edits| !edits.is_empty()) {
        Some(edits) => edits.iter().filter_map(|value| edit(value.as_object()?)).collect(),
        None => edit(args).into_iter().collect(),
    }
}

/// The diffs on the card of a call. Empty when it does not change files or, like `write_file`, does not say what it
/// replaces.
pub fn of_call(call: &ToolCall) -> Vec<FileDiff> {
    let (args, streamed) = (display_args(call), streamed_code(call));
    match names::bare(&call.name).as_str() {
        "create_new_file" | "createnewfile" => {
            let contents = ["contents", "content"].iter().find_map(|key| args.get(*key)?.as_str()).unwrap_or(&streamed.code);
            if streamed.filepath.is_empty() && contents.is_empty() {
                return Vec::new();
            }
            let filepath = if streamed.filepath.is_empty() { "untitled".into() } else { streamed.filepath };
            let stats = DiffStats { additions: line_diff::lines(contents).len(), deletions: 0 };
            return vec![FileDiff { filepath, code: contents.into(), is_diff: false, stats, line: None }];
        }
        "edit_file" | "editfile" if !streamed.filepath.is_empty() => {
            let parts: Vec<_> = edits(&args).iter().map(|(old, new)| file_diff(&streamed.filepath, old, new)).collect();
            if let Some(first) = parts.first() {
                let code = parts.iter().map(|part| part.code.as_str()).filter(|code| !code.is_empty()).collect::<Vec<_>>().join("\n");
                let stats = parts.iter().map(|part| part.stats).sum();
                return vec![FileDiff { filepath: streamed.filepath, code, is_diff: true, stats, line: first.line }];
            }
        }
        "write_file" | "writefile" => return Vec::new(),
        "apply_patch" | "applypatch" => return split_patch(&streamed.code),
        _ => {}
    }
    if streamed.key == Some("patch") || is_patch(&streamed.code) { split_patch(&streamed.code) } else { Vec::new() }
}

#[cfg(test)]
mod tests {
    use knox_types::ToolStatus;
    use serde_json::json;

    use super::*;

    fn stats(additions: usize, deletions: usize) -> DiffStats {
        DiffStats { additions, deletions }
    }

    #[test]
    fn changes_with_their_context() {
        let numbered = |from: usize| (from..from + 20).map(|line| line.to_string()).collect::<Vec<_>>();
        let (old, mut new) = (numbered(0), numbered(0));
        new[5] = "five".into();
        new.remove(18);
        let diff = file_diff("a", &old.join("\n"), &new.join("\n"));
        assert_eq!(diff.code, " 2\n 3\n 4\n-5\n+five\n 6\n 7\n 8\n 15\n 16\n 17\n-18\n 19");
        assert_eq!((diff.stats, diff.line), (stats(1, 2), Some(3)));
        for (old, new, code, expected) in [
            ("keep\ngone\nkeep", "keep\nadded\nkeep", " keep\n-gone\n+added\n keep", stats(1, 1)),
            ("", "a\nb", "+a\n+b", stats(2, 0)),
            ("a", "a", " a", stats(0, 0)),
        ] {
            let diff = file_diff("a", old, new);
            assert_eq!((diff.code.as_str(), diff.stats), (code, expected), "{old} {new}");
        }
    }

    #[test]
    fn patches() {
        let patch = "*** Begin Patch\n*** Update File: drivers/gpu/i915.rs\n@@\n pub fn init() {\n+    let _ = modeset_self_test();\n\
            *** Add File: net/vlan.rs\n+pub const GATE_VLAN_MARKER: &str = \"gate\";\n+fn vlan_self_test() -> bool {\n*** End Patch";
        let files = split_patch(patch);
        assert_eq!(
            files.iter().map(|file| (file.filepath.as_str(), file.stats)).collect::<Vec<_>>(),
            [("drivers/gpu/i915.rs", stats(1, 0)), ("net/vlan.rs", stats(2, 0))]
        );
        assert_eq!(files[0].code, " pub fn init() {\n+    let _ = modeset_self_test();");
        assert_eq!(split_patch("diff --git a/lib.rs b/lib.rs\n--- a/lib.rs\n+++ b/lib.rs\n@@ -548,3 +548,2 @@\n-#[cfg(x)]\n pub mod vlan;"), []);
        for (patch, filepath, expected) in [
            ("*** Begin Patch\n*** Update File: lib.rs\n pub mod a;\n-#[cfg(x)]\n pub mod vlan;\n*** End Patch", "lib.rs", stats(0, 1)),
            ("*** Begin Patch\n*** Update File: main.rs\n@@\n-old\n+new", "main.rs", stats(1, 1)),
            ("*** Update File: a.rs\n*** Move to: b.rs\n-old", "b.rs", stats(0, 1)),
            ("*** Delete File: a.rs\n-old", "a.rs", stats(0, 1)),
        ] {
            assert_eq!((split_patch(patch)[0].filepath.as_str(), split_patch(patch)[0].stats), (filepath, expected));
        }
        let fence = |code: &str| fence_stats(&Fence { code: code.into(), ..Fence::default() });
        assert_eq!([fence("const x = 1;"), fence("diff --git a/lib.rs b/lib.rs\n+a\n-b"), fence(patch)], [None, None, Some(stats(3, 0))]);
    }

    #[test]
    fn cards() {
        let of = |name: &str, args: Value| of_call(&ToolCall::new("t", name, args.to_string(), ToolStatus::Generating));
        let edit = of("builtin_edit_file", json!({"filepath": "src/a.ts", "old_string": "x", "new_string": "y\nz"}));
        assert_eq!((edit.len(), edit[0].filepath.as_str(), edit[0].stats, edit[0].code.as_str()), (1, "src/a.ts", stats(2, 1), "-x\n+y\n+z"));
        let edits = of("builtin_edit_file", json!({"filepath": "a", "edits": [{"oldText": "1", "newText": "2"}, {"old_str": "3"}]}));
        assert_eq!((edits[0].stats, edits[0].code.as_str()), (stats(1, 2), "-1\n+2\n-3"));
        let created = of("builtin_create_new_file", json!({"filepath": "src/new.ts", "contents": "export const x = 1;\nexport const y = 2;"}));
        assert_eq!((created[0].stats, created[0].is_diff), (stats(2, 0), false));
        assert_eq!(of("builtin_apply_patch", json!({"patch": "*** Update File: a.rs\n-1"}))[0].stats, stats(0, 1));
        assert_eq!(of("builtin_write_file", json!({"filepath": "a", "contents": "b"})), []);
        assert_eq!(of("builtin_read_file", json!({"filepath": "a"})), []);
    }
}
