// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Reads patches of `builtin_apply_patch` (the parser of `core/tools/applyPatchFormat.ts`; `knox_tools` applies them).
//! The policy needs it to know which files a patch touches.
//!
//! ```text
//! *** Begin Patch
//! *** Add File: path/to/new.ts
//! +line
//! *** Update File: old/path.ts
//! *** Move to: new/path.ts
//! @@ optional locator
//!  context
//! -old
//! +new
//! *** Delete File: path/to/gone.ts
//! *** End Patch
//! ```

use anyhow::{Result, bail};
use knox_util::js;
use knox_util::tool_path::sanitize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hunk {
    /// The text after `@@`, a hint where the hunk is.
    pub header: String,
    pub lines: Vec<(LineKind, String)>,
}

impl Hunk {
    /// The lines before the change.
    pub fn old_lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().filter(|(kind, _)| *kind != LineKind::Added).map(|(_, text)| text.as_str())
    }

    /// The lines after the change.
    pub fn new_lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().filter(|(kind, _)| *kind != LineKind::Removed).map(|(_, text)| text.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchOp {
    Add { path: String, content: String },
    Delete { path: String },
    Update { path: String, move_to: Option<String>, hunks: Vec<Hunk> },
}

const BEGIN: &str = "*** Begin Patch";
const END: &str = "*** End Patch";
const ADD: &str = "*** Add File:";
const UPDATE: &str = "*** Update File:";
const DELETE: &str = "*** Delete File:";
const MOVE: &str = "*** Move to:";
const NO_NEWLINE: &str = "\\ No newline at end of file";
const DEV_NULL: &str = "/dev/null";

/// The patch without a Markdown fence around it.
pub fn strip_fences(raw: &str) -> String {
    let text = raw.strip_prefix('\u{feff}').unwrap_or(raw).replace("\r\n", "\n");
    let fenced = re!(r"^```(?:patch|diff)?\s*\n([\s\S]*?)\n```\s*$").captures(&text);
    js::trim(fenced.as_ref().and_then(|found| found.get(1)).map_or(&text, |body| body.as_str())).to_string()
}

fn is_op_header(line: &str) -> bool {
    [ADD, UPDATE, DELETE].iter().any(|header| line.starts_with(header)) || line == BEGIN || line == END
}

/// Lines of `git diff` between the file names and the hunks.
fn is_git_meta(line: &str) -> bool {
    ["diff --git ", "new file mode ", "deleted file mode ", "old mode ", "new mode ", "similarity index ", "rename from ", "rename to "]
        .iter()
        .any(|meta| line.starts_with(meta))
        || re!(r"(?i)^index [0-9a-f]+\.\.").is_match(line)
}

fn is_diff_meta(line: &str) -> bool {
    is_git_meta(line) || re!(r"^(?:---|\+\+\+)\s+\S").is_match(line)
}

fn parse_hunks<'a>(body: impl IntoIterator<Item = &'a str>) -> Vec<Hunk> {
    let mut hunks: Vec<Hunk> = Vec::new();
    let mut current: Option<Hunk> = None;
    for line in body.into_iter().filter(|line| !is_diff_meta(line)) {
        if let Some(header) = line.strip_prefix("@@") {
            hunks.extend(current.replace(Hunk { header: js::trim(header).to_string(), lines: Vec::new() }));
            continue;
        }
        let hunk = current.get_or_insert_default();
        let (kind, text) = match line.as_bytes().first() {
            Some(b'+') => (LineKind::Added, &line[1..]),
            Some(b'-') => (LineKind::Removed, &line[1..]),
            Some(b' ') => (LineKind::Context, &line[1..]),
            _ if line == NO_NEWLINE => continue,
            // An empty line, or context whose leading space the model left out.
            _ if js::trim(line).is_empty() => (LineKind::Context, ""),
            _ => (LineKind::Context, line),
        };
        hunk.lines.push((kind, text.to_string()));
    }
    hunks.extend(current);
    hunks.retain(|hunk| !hunk.lines.is_empty());
    hunks
}

fn parse_added(body: &[&str]) -> Result<String> {
    let mut content = String::new();
    for line in body.iter().filter(|line| !is_diff_meta(line) && !line.starts_with("@@")) {
        if *line == NO_NEWLINE {
            content.truncate(content.len().saturating_sub(1));
            return Ok(content);
        }
        if line.starts_with('-') {
            bail!("Add File hunks cannot contain '-' lines. Use Update File to change existing content.");
        }
        content.push_str(line.strip_prefix(['+', ' ']).unwrap_or(line));
        content.push('\n');
    }
    Ok(content)
}

/// The path of a `---` or `+++` line.
fn unified_path(raw: &str) -> String {
    let path = js::trim(raw);
    let path = path.split_once('\t').map_or(path, |(path, _)| path);
    let quoted = |quote| path.strip_prefix(quote)?.strip_suffix(quote);
    let path = quoted('"').or_else(|| quoted('\'')).unwrap_or(path);
    let path = path.strip_prefix("a/").or_else(|| path.strip_prefix("b/")).unwrap_or(path);
    if path == DEV_NULL || path == "dev/null" { DEV_NULL.to_string() } else { sanitize(path) }
}

fn looks_unified(text: &str) -> bool {
    let has = |start: &str| text.split('\n').any(|line| line.starts_with(start));
    has("diff --git ") || (has("@@") && (has("--- ") || has("+++ ")))
}

fn bad_line(line: &str) -> anyhow::Error {
    anyhow::anyhow!("Invalid patch line: \"{line}\". Expected \"*** Add File:\", \"*** Update File:\", or \"*** Delete File:\".")
}

/// Reads a unified diff (`--- a/file`, `+++ b/file`, `@@`).
pub fn parse_unified_diff(text: &str) -> Result<Vec<PatchOp>> {
    let text = text.replace("\r\n", "\n");
    let mut lines = text.split('\n').peekable();
    let mut ops: Vec<PatchOp> = Vec::new();
    let mut old_path: Option<String> = None;
    // The file of the last `+++` line, until a `---` line ends it.
    let mut open = false;
    while let Some(line) = lines.next() {
        if is_git_meta(line) {
            continue;
        }
        if let Some(path) = line.strip_prefix("--- ") {
            open = false;
            old_path = Some(unified_path(path));
        } else if let Some(path) = line.strip_prefix("+++ ") {
            let path = unified_path(path);
            let old = old_path.as_deref().filter(|old| !old.is_empty() && *old != DEV_NULL);
            let op = match old {
                Some(old) if path == DEV_NULL => PatchOp::Delete { path: old.to_string() },
                None if path != DEV_NULL => PatchOp::Add { path, content: String::new() },
                None => PatchOp::Update { path: old_path.clone().unwrap_or(path), move_to: None, hunks: Vec::new() },
                Some(_) => PatchOp::Update { path, move_to: None, hunks: Vec::new() },
            };
            // A second `+++` without `---` replaces the first.
            if open {
                ops.pop();
            }
            ops.push(op);
            open = true;
        } else if line.starts_with("@@") {
            let Some(op) = ops.last_mut().filter(|_| open) else { return Err(bad_line(line)) };
            let mut body = vec![line];
            let ends = |line: &&str| line.starts_with("@@") || line.starts_with("--- ") || line.starts_with("diff --git ") || js::trim(line) == END;
            while let Some(line) = lines.next_if(|line| !ends(line)) {
                body.push(line);
            }
            let parsed = parse_hunks(body);
            match op {
                PatchOp::Update { hunks, .. } => hunks.extend(parsed),
                PatchOp::Add { content, .. } => content.extend(parsed.iter().flat_map(Hunk::new_lines).flat_map(|line| [line, "\n"])),
                PatchOp::Delete { .. } => {}
            }
        }
    }
    Ok(ops)
}

/// Reads a patch: the format above, or a unified diff when there are no `*** Update File:` headers.
pub fn parse(raw: &str) -> Result<Vec<PatchOp>> {
    let text = strip_fences(raw);
    if text.is_empty() {
        bail!("Patch is empty.");
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut at = usize::from(js::trim(lines[0]) == BEGIN);
    at += lines[at..].iter().take_while(|line| js::trim(line).is_empty()).count();

    let rest = lines[at..].join("\n");
    if looks_unified(&rest) && ![UPDATE, ADD, DELETE].iter().any(|header| rest.contains(header)) {
        let ops = parse_unified_diff(&rest)?;
        if ops.is_empty() {
            bail!("Patch contains no file operations.");
        }
        return Ok(ops);
    }

    let mut ops = Vec::new();
    while let Some(line) = lines.get(at) {
        at += 1;
        let trimmed = js::trim(line);
        if trimmed.is_empty() || trimmed == END {
            continue;
        }
        let body_from = |from: usize| {
            let length = lines[from..].iter().take_while(|line| !is_op_header(line)).count();
            &lines[from..from + length]
        };
        if let Some(path) = line.strip_prefix(ADD).map(sanitize) {
            if path.is_empty() {
                bail!("Add File is missing a path.");
            }
            let body = body_from(at);
            at += body.len();
            ops.push(PatchOp::Add { path, content: parse_added(body)? });
        } else if let Some(path) = line.strip_prefix(DELETE).map(sanitize) {
            if path.is_empty() {
                bail!("Delete File is missing a path.");
            }
            at += body_from(at).len();
            ops.push(PatchOp::Delete { path });
        } else if let Some(path) = line.strip_prefix(UPDATE).map(sanitize) {
            if path.is_empty() {
                bail!("Update File is missing a path.");
            }
            let move_to = lines.get(at).and_then(|line| line.strip_prefix(MOVE)).map(sanitize);
            if move_to.as_deref() == Some("") {
                bail!("Move to is missing a path for \"{path}\".");
            }
            at += usize::from(move_to.is_some());
            let body = body_from(at);
            at += body.len();
            ops.push(PatchOp::Update { path, move_to, hunks: parse_hunks(body.iter().copied()) });
        } else {
            return Err(bad_line(line));
        }
    }
    if ops.is_empty() {
        bail!("Patch contains no file operations.");
    }
    Ok(ops)
}

/// The files a patch touches, each once, with the targets of moves; none when it cannot be read
/// (`extractPatchFilePaths`).
pub fn file_paths(raw: &str) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for op in parse(raw).unwrap_or_default() {
        let (path, move_to) = match op {
            PatchOp::Add { path, .. } | PatchOp::Delete { path } => (path, None),
            PatchOp::Update { path, move_to, .. } => (path, move_to),
        };
        for path in [Some(path), move_to].into_iter().flatten() {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "*** Begin Patch
*** Add File: src/new.ts
+export const x = 1;
*** Update File: src/a.ts
@@
 const a = 1;
-const b = 2;
+const b = 3;
*** Delete File: src/gone.ts
*** End Patch";

    fn update(path: &str, move_to: Option<&str>, header: &str, lines: &[(LineKind, &str)]) -> PatchOp {
        let lines = lines.iter().map(|(kind, text)| (*kind, text.to_string())).collect();
        PatchOp::Update { path: path.into(), move_to: move_to.map(Into::into), hunks: vec![Hunk { header: header.into(), lines }] }
    }

    #[test]
    fn add_update_and_delete() {
        use LineKind::*;
        let expected = [
            PatchOp::Add { path: "src/new.ts".into(), content: "export const x = 1;\n".into() },
            update("src/a.ts", None, "", &[(Context, "const a = 1;"), (Removed, "const b = 2;"), (Added, "const b = 3;")]),
            PatchOp::Delete { path: "src/gone.ts".into() },
        ];
        assert_eq!(parse(SAMPLE).unwrap(), expected);
        assert_eq!(parse(&format!("```patch\n{SAMPLE}\n```")).unwrap(), expected);
        assert_eq!(parse(&SAMPLE.replace('\n', "\r\n").replace("File: ", "File: >")).unwrap(), expected);
    }

    #[test]
    fn a_move_and_a_locator() {
        use LineKind::*;
        let patch = "*** Begin Patch\n*** Update File: old.ts\n*** Move to: new.ts\n@@ function b\n-old\n+new\nplain\n\n*** End Patch";
        let lines = [(Removed, "old"), (Added, "new"), (Context, "plain"), (Context, "")];
        assert_eq!(parse(patch).unwrap(), [update("old.ts", Some("new.ts"), "function b", &lines)]);
        assert_eq!(file_paths(patch), ["old.ts", "new.ts"]);
    }

    #[test]
    fn added_files_may_end_without_a_newline() {
        let patch = "*** Add File: a.txt\n+one\n+two\n\\ No newline at end of file";
        assert_eq!(parse(patch).unwrap(), [PatchOp::Add { path: "a.txt".into(), content: "one\ntwo".into() }]);
    }

    #[test]
    fn unified_diffs() {
        use LineKind::*;
        let diff = "diff --git a/src/a.ts b/src/a.ts\nindex 0a1..2b3 100644\n--- a/src/a.ts\n+++ b/src/a.ts\n@@ -1,2 +1,2 @@\n const a = 1;\n-const b = 2;\n+const b = 3;\n--- /dev/null\n+++ b/new.ts\n@@ -0,0 +1 @@\n+x\n--- a/gone.ts\n+++ /dev/null\n@@ -1 +0,0 @@\n-y\n";
        let expected = [
            update("src/a.ts", None, "-1,2 +1,2 @@", &[(Context, "const a = 1;"), (Removed, "const b = 2;"), (Added, "const b = 3;")]),
            PatchOp::Add { path: "new.ts".into(), content: "x\n".into() },
            PatchOp::Delete { path: "gone.ts".into() },
        ];
        assert_eq!(parse(diff).unwrap(), expected);
    }

    #[test]
    fn bad_patches() {
        let error = |patch: &str| parse(patch).unwrap_err().to_string();
        assert_eq!(error(""), "Patch is empty.");
        assert!(error("just text").starts_with("Invalid patch line: \"just text\""));
        assert!(error("*** Add File: a\n-x").contains("cannot contain '-' lines"));
        assert_eq!(error("*** Update File: a\n*** Move to:\n+x"), "Move to is missing a path for \"a\".");
        assert_eq!(error("*** Begin Patch\n*** End Patch"), "Patch contains no file operations.");
        assert_eq!(file_paths("not a patch"), Vec::<String>::new());
    }

    #[test]
    fn paths_of_a_patch() {
        assert_eq!(file_paths(SAMPLE), ["src/new.ts", "src/a.ts", "src/gone.ts"]);
    }
}
