// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! NEW-01: facts about code are tied to the version of the code they were written about.
//!
//! A memory that names a file of the workspace gets an anchor: the hash of the definition of a name in that file, or of the
//! whole file. The files are not watched. When memories are about to enter a prompt their anchors are compared with the
//! workspace, which also sees edits made outside the agent. The memory is kept when the version is another one, and shown
//! with a note, because most edits leave most facts true; it is closed when every file it was about is gone. Storing the
//! same text again anchors it to the version of now.

use crate::store::{Db, LOG, list};
use crate::text::ident;
use crate::types::text_enum;
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::{js, uri};
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

const FILES_MAX: usize = 3;
const SYMBOLS_PER_FILE_MAX: usize = 3;
const FILE_BYTES_MAX: u64 = 1024 * 1024;
const DEFINITION_LINES_MAX: usize = 150;

text_enum! {
    AnchorKind { File = "file", Symbol = "symbol" } else File
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub kind: AnchorKind,
    /// The path in the workspace, with `#name` for a symbol.
    pub target: String,
    pub version: String,
}

/// What became of the anchors of a memory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Check {
    /// Anchors with another version now.
    pub changed: Vec<String>,
    /// Anchors without a file now.
    pub gone: Vec<String>,
    /// All of them are gone, so the memory was closed.
    pub closed: bool,
}

/// What the target of an anchor is now.
#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Version(String),
    Gone,
    /// It cannot be read now: that says nothing.
    Unknown,
}

fn version_of(text: &str) -> String {
    let mut hash = sha1_smol::Sha1::from(text).digest().to_string();
    hash.truncate(20);
    hash
}

/// The relative paths in a text: at least one folder, and an extension.
pub fn mentioned_paths(text: &str) -> Vec<String> {
    #[expect(clippy::expect_used, reason = "the pattern is a constant, and the tests compile it")]
    static PATH: LazyLock<fancy_regex::Regex> = LazyLock::new(|| {
        let pattern = r#"(?:^|[\s"'`(\[])((?:\./)?(?:[\w.@+-]+/)+[\w.@+-]+\.[A-Za-z0-9]{1,10})(?=$|[\s"'`)\],:;.])"#;
        fancy_regex::Regex::new(&js::translate(pattern)).expect("a valid pattern")
    });
    let mut paths: Vec<String> = Vec::new();
    // A text on which the pattern backtracks too long has no path that is worth the time.
    for found in PATH.captures_iter(text).map_while(Result::ok) {
        let Some(path) = found.get(1).map(|path| path.as_str().strip_prefix("./").unwrap_or(path.as_str())) else { continue };
        if !path.contains("..") && !paths.iter().any(|known| known == path) {
            paths.push(path.into());
        }
    }
    paths
}

/// The names a text can be about: compound names, snake_case and words in backticks.
fn mentioned_names(text: &str) -> Vec<&str> {
    static SNAKE: LazyLock<Regex> = LazyLock::new(|| js::regex(r"\b[A-Za-z][A-Za-z0-9]*(?:_[A-Za-z0-9]+)+\b"));
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| js::regex(r"`([A-Za-z_$][\w$]{2,})`"));
    let compounds = ident::compounds(text).into_iter().map(|(name, _)| name);
    let quoted = QUOTED.captures_iter(text).filter_map(|found| found.get(1)).map(|name| name.as_str());
    let mut seen = HashSet::new();
    compounds.chain(SNAKE.find_iter(text).map(|name| name.as_str())).chain(quoted).filter(|name| seen.insert(*name)).collect()
}

/// The text of the definition of `name`, by a line scanner over the common languages: to the brace that closes it, or, without
/// braces, over the lines that are indented below it.
fn definition<'a>(source: &'a str, name: &str) -> Option<String> {
    if !source.contains(name) {
        return None;
    }
    let n = regex::escape(name);
    let patterns = [
        format!(r"\b(?:function\*?|def|fn|func|class|struct|interface|type|enum|trait|impl|module|object)\s+{n}\b"),
        format!(r"\b(?:const|let|var|val|static|final)\s+{n}\s*(?::[^=]+)?="),
        format!(r"^\s*(?:(?:export|public|private|protected|static|async|override|readonly|abstract|pub(?:\([a-z]+\))?)\s+)*{n}\s*(?:<[^>]*>)?\s*\("),
        format!(r"^\s*{n}\s*[:=]\s*(?:async\s*)?(?:function\b|\([^)]*\)\s*(?::[^=]+)?=>|\w+\s*=>)"),
    ]
    .map(|pattern| Regex::new(&js::translate(&pattern)));
    static BY_INDENT: LazyLock<Regex> = LazyLock::new(|| js::regex(r":\s*(?:#.*)?$"));
    let lines: Vec<&'a str> = source.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line)).collect();
    let start = lines.iter().position(|line| patterns.iter().flatten().any(|pattern| pattern.is_match(line)))?;

    let indent = |line: &str| js::len(line) - js::len(line.trim_start_matches(js::is_space));
    let base = indent(lines[start]);
    let continues = |at: usize| lines[at + 1..].iter().find(|line| !js::trim(line).is_empty()).is_some_and(|line| indent(line) > base);
    // Python: the braces in the body are data.
    let by_indent = BY_INDENT.is_match(lines[start]);
    let (mut depth, mut opened, mut end) = (0_i64, false, start);
    for at in start..lines.len().min(start + DEFINITION_LINES_MAX) {
        let line = lines[at];
        end = at;
        if by_indent {
            if !continues(at) {
                break;
            }
            continue;
        }
        for c in line.chars() {
            match c {
                '{' => {
                    depth += 1;
                    opened = true;
                }
                '}' => depth -= 1,
                _ => {}
            }
        }
        if opened {
            if depth <= 0 {
                break;
            }
            continue;
        }
        // No brace yet: a statement of one line, or a signature over several.
        let statement_ends = line.trim_end_matches(js::is_space).ends_with(';');
        let closes = lines.get(at + 1).is_some_and(|next| next.trim_start_matches(js::is_space).starts_with([')', ']', '{']));
        if statement_ends || (!continues(at) && !closes) {
            break;
        }
    }
    Some(js::trim(&lines[start..=end].join("\n")).to_owned())
}

/// `path` in the workspace; `None` when it would leave it.
fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    Path::new(path).components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir)).then(|| root.join(path))
}

fn read(root: &Path, path: &str) -> Option<String> {
    let path = inside(root, path)?;
    let about = fs::metadata(&path).ok()?;
    if !about.is_file() || about.len() > FILE_BYTES_MAX {
        return None;
    }
    Some(String::from_utf8_lossy(&fs::read(path).ok()?).into_owned())
}

/// The anchors that a text earns in this workspace. Few files are read.
pub fn compute(text: &str, root: &Path) -> Vec<Anchor> {
    let names = mentioned_names(text);
    let mut anchors = Vec::new();
    let sources = mentioned_paths(text).into_iter().filter_map(|path| read(root, &path).map(|source| (path, source)));
    for (path, source) in sources.take(FILES_MAX) {
        let symbols: Vec<Anchor> = names
            .iter()
            .filter_map(|name| {
                let block = definition(&source, name)?;
                Some(Anchor { kind: AnchorKind::Symbol, target: format!("{path}#{name}"), version: version_of(&block) })
            })
            .take(SYMBOLS_PER_FILE_MAX)
            .collect();
        if symbols.is_empty() {
            anchors.push(Anchor { kind: AnchorKind::File, target: path, version: version_of(&source) });
        }
        anchors.extend(symbols);
    }
    anchors
}

fn observe(kind: AnchorKind, target: &str, root: &Path) -> Seen {
    let (path, name) = match target.split_once('#') {
        Some((path, name)) if kind == AnchorKind::Symbol => (path, Some(name)),
        _ => (target, None),
    };
    let Some(file) = inside(root, path) else { return Seen::Unknown };
    if !file.is_file() {
        return Seen::Gone;
    }
    let Some(source) = read(root, path) else { return Seen::Unknown };
    Seen::Version(match name {
        None => version_of(&source),
        // The file does not define the name any more: that is another version as well.
        Some(name) => definition(&source, name).map_or_else(String::new, |block| version_of(&block)),
    })
}

/// Anchors a memory, which was just written or stated again, to the workspace of its conversation. Without a workspace, or
/// when it names no file that exists, it has no anchors.
pub fn anchor(db: &Db, memory_id: i64, text: &str, session_id: Option<&str>) -> Result<()> {
    let Some(session_id) = session_id.filter(|id| !id.is_empty()) else { return Ok(()) };
    if mentioned_paths(text).is_empty() {
        return Ok(());
    }
    let folder: Option<String> = db.value("SELECT workspace_directory FROM brain_sessions WHERE id = ?", [session_id])?;
    let folder = folder.unwrap_or_default();
    if js::trim(&folder).is_empty() {
        return Ok(());
    }
    let anchors = compute(text, &uri::to_path(js::trim(&folder)));
    if anchors.is_empty() {
        return Ok(());
    }
    db.atomic(|| {
        drop_of(db, &[memory_id])?;
        for Anchor { kind, target, version } in &anchors {
            db.run(
                "INSERT OR REPLACE INTO brain_memory_anchors (memory_id, kind, ref, version, checked_at) VALUES (?, ?, ?, ?, datetime('now'))",
                (memory_id, kind, target, version),
            )?;
        }
        Ok(())
    })
}

/// Compares the anchors of these memories with the workspace; those with a change. An anchor that matches again, after a
/// revert, is no longer stale.
pub fn check(db: &Db, memory_ids: &[i64], root: &Path) -> Result<HashMap<i64, Check>> {
    // A workspace that is not there now (a drive, another machine) says nothing about its files.
    if root.as_os_str().is_empty() || !root.is_dir() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(i64, i64, AnchorKind, String, String, bool)> = db.rows(
        "SELECT id, memory_id, kind, ref, version, stale_at IS NOT NULL FROM brain_memory_anchors
          WHERE memory_id IN (SELECT value FROM json_each(?)) ORDER BY id",
        [list(memory_ids)],
    )?;
    let mut checks: IndexMap<i64, (usize, Check)> = IndexMap::new();
    for (id, memory_id, kind, target, version, was_stale) in rows {
        let (total, check) = checks.entry(memory_id).or_default();
        *total += 1;
        let is_stale = match observe(kind, &target, root) {
            Seen::Unknown => continue,
            Seen::Gone => {
                check.gone.push(target);
                true
            }
            Seen::Version(now) if now != version => {
                check.changed.push(target);
                true
            }
            Seen::Version(_) => false,
        };
        if is_stale != was_stale {
            let sql = "UPDATE brain_memory_anchors SET stale_at = CASE WHEN ? THEN datetime('now') END, checked_at = datetime('now') WHERE id = ?";
            db.run(sql, (is_stale, id))?;
        }
    }
    for (memory_id, (total, check)) in &mut checks {
        if check.gone.len() == *total {
            db.run(
                "UPDATE brain_semantic SET valid_to = COALESCE(valid_to, datetime('now')), closed_at = COALESCE(closed_at, datetime('now'))
                  WHERE id = ? AND tombstoned_at IS NULL",
                [*memory_id],
            )?;
            check.closed = true;
            LOG.debug(format_args!("memory {memory_id} is closed: its files are gone"));
        }
    }
    Ok(checks.into_iter().map(|(id, (_, check))| (id, check)).filter(|(_, check)| !check.changed.is_empty() || !check.gone.is_empty()).collect())
}

/// What is shown beside a memory of which an anchor changed.
pub fn note(check: Option<&Check>) -> String {
    let Some(check) = check.filter(|check| !check.closed) else { return String::new() };
    let targets: Vec<&str> = check.changed.iter().chain(&check.gone).take(3).map(String::as_str).collect();
    if targets.is_empty() {
        return String::new();
    }
    format!(" (written against an earlier version of {}: read it before relying on this note)", targets.join(", "))
}

/// An anchor names a path from the text of the memory, so it is erased with it.
pub fn drop_of(db: &Db, memory_ids: &[i64]) -> Result<()> {
    db.run("DELETE FROM brain_memory_anchors WHERE memory_id IN (SELECT value FROM json_each(?))", [list(memory_ids)])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    const HTTP: &str = "export async function fetchWithRetry(url: string) {\n  for (;;) {\n    await fetch(url);\n  }\n  throw new Error(\"gave up\");\n}\n\nexport function buildHeaders() {\n  return {};\n}\n";

    #[test]
    fn a_text_names_paths_and_things() {
        let text = "fetchWithRetry in src/net/http.ts retries three times; see also `buildHeaders` and parse_config_file.";
        assert_eq!(mentioned_paths(text), ["src/net/http.ts"]);
        for name in ["fetchWithRetry", "buildHeaders", "parse_config_file"] {
            assert!(mentioned_names(text).contains(&name), "{name}");
        }
        assert!(mentioned_paths("go up ../secrets/key.pem and http://example.com/a/b.html").is_empty());
    }

    #[test]
    fn a_definition_is_cut_out() {
        let found = definition(HTTP, "fetchWithRetry").unwrap();
        assert!(found.starts_with("export async function fetchWithRetry") && found.ends_with('}') && found.contains("gave up"));
        assert!(!found.contains("buildHeaders"));
        assert_eq!(definition(HTTP, "notDefinedHere"), None);

        let python = "import os\n\ndef load_env(path):\n    data = {}\n    for line in open(path):\n        data[line] = 1\n    return data\n\ndef other():\n    return 2\n";
        let found = definition(python, "load_env").unwrap();
        assert!(found.contains("return data") && !found.contains("other"));
        let rust = "pub fn retry(n: u32) -> u32 {\n    n + 1\n}\n\nfn helper() {}\n";
        assert_eq!(definition(rust, "retry").as_deref(), Some("pub fn retry(n: u32) -> u32 {\n    n + 1\n}"));
        let arrow = "export const toCents = (amount: number) => Math.round(amount * 100);\nconst x = 1;\n";
        assert_eq!(definition(arrow, "toCents").as_deref(), Some("export const toCents = (amount: number) => Math.round(amount * 100);"));
    }

    #[test]
    fn a_text_is_anchored_to_the_definition_or_to_the_file() {
        let dir = TempDir::new("anchors");
        fs::create_dir_all(dir.path().join("src/net")).unwrap();
        fs::write(dir.path().join("src/net/http.ts"), HTTP).unwrap();
        let targets = |text| compute(text, dir.path()).into_iter().map(|anchor| (anchor.kind, anchor.target)).collect::<Vec<_>>();
        assert_eq!(targets("fetchWithRetry in src/net/http.ts retries three times."), [(AnchorKind::Symbol, "src/net/http.ts#fetchWithRetry".into())]);
        assert_eq!(targets("src/net/http.ts holds every outbound call."), [(AnchorKind::File, "src/net/http.ts".into())]);
        assert!(targets("src/missing/file.ts does things.").is_empty());
    }
}
