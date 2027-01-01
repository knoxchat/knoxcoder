// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Applying the hunks of a patch ([`knox_config::patch`]) to the text of a file (`core/tools/applyPatchFormat.ts`).

use super::drift;
use super::matching::{self, Mismatch, Plain, indent, is_crlf, line_sequence, reindent, to_crlf, to_lf};
use anyhow::{Result, anyhow, bail};
use knox_config::patch::{Hunk, LineKind, PatchOp};
use knox_util::js;
use std::iter::repeat_n;

/// The lines of a file, without the empty one after a last line break.
struct Lines<'a> {
    lines: Vec<&'a str>,
    ends_with_break: bool,
}

impl<'a> Lines<'a> {
    fn new(content: &'a str) -> Self {
        let body = content.strip_suffix('\n');
        let lines = if content.is_empty() { Vec::new() } else { body.unwrap_or(content).split('\n').collect() };
        Self { lines, ends_with_break: body.is_some() }
    }

    fn join(&self) -> String {
        self.lines.join("\n") + if self.ends_with_break { "\n" } else { "" }
    }

    /// `trySplice`: replaces `old` when it is in one place. The second value is the number of places.
    fn replace(&self, old: &[&str], new: &[&str], header: &str) -> (Option<String>, usize) {
        let mut hits = line_sequence(&self.lines, old);
        if hits.len() > 1
            && !header.is_empty()
            && let Some(&from) = line_sequence(&self.lines, &[header]).first()
            && hits.iter().any(|hit| *hit >= from)
        {
            hits.retain(|hit| *hit >= from);
        }
        let [at] = hits[..] else { return (None, hits.len()) };
        let block = &self.lines[at..at + old.len()];
        let new = realigned(block, old, new);
        let lines: Vec<&str> =
            self.lines[..at].iter().copied().chain(new.iter().map(String::as_str)).chain(self.lines[at + old.len()..].iter().copied()).collect();
        (Some(Lines { lines, ends_with_break: self.ends_with_break }.join()), 1)
    }
}

/// `alignNewLines`: the new lines with the indentation of the file, when that of the hunk differs.
fn realigned(block: &[&str], old: &[&str], new: &[&str]) -> Vec<String> {
    let indents = old.iter().position(|line| !js::trim(line).is_empty()).map(|first| (indent(old[first]), indent(block[first])));
    match indents {
        Some((model, file)) if model != file => new.iter().map(|line| reindent(line, model, file)).collect(),
        _ => new.iter().map(|line| line.to_string()).collect(),
    }
}

fn old_and_new(lines: &[(LineKind, String)]) -> (Vec<&str>, Vec<&str>) {
    let without = |kind: LineKind| lines.iter().filter(|(line_kind, _)| *line_kind != kind).map(|(_, text)| text.as_str()).collect();
    (without(LineKind::Added), without(LineKind::Removed))
}

/// `fuzzSides`: the hunk with fewer and fewer lines of context, for context that is out of date.
fn with_less_context(hunk: &Hunk) -> impl Iterator<Item = (Vec<&str>, Vec<&str>)> {
    let is_context = |(kind, _): &&(LineKind, String)| *kind == LineKind::Context;
    let lead = hunk.lines.iter().take_while(is_context).count();
    let trail = hunk.lines[lead..].iter().rev().take_while(is_context).count();
    let drops = (0..=lead).flat_map(move |first| (0..=trail).map(move |last| (first, last))).skip(1);
    drops.map(|(first, last)| old_and_new(&hunk.lines[first..hunk.lines.len() - last])).filter(|(old, _)| !old.is_empty())
}

/// `tryJoinedReplacement`: the hunk as one text, which may start or end within a line, or be wrapped differently.
fn replace_joined(content: &str, old: &[&str], new: &[&str], path: &str) -> Result<Option<String>> {
    let (old, new) = (old.join("\n"), new.join("\n"));
    if old.is_empty() {
        return Ok(None);
    }
    let plain = Plain::new(content);
    match matching::apply_all(&plain.text, &[(&old, &new)], path) {
        Ok(applied) => return Ok(Some(plain.restore(&applied.text))),
        Err(Mismatch::NotUnique) => bail!("Patch hunk matched more than once in \"{path}\". Add more unique context or an @@ locator."),
        Err(Mismatch::NotFound | Mismatch::NoChange | Mismatch::Invalid(_)) => {}
    }
    let [span] = &matching::wrapped_spans(&plain.text, &old)[..] else { return Ok(None) };
    let mut text = plain.text.to_string();
    text.replace_range(span.clone(), &to_lf(&new));
    Ok(Some(plain.restore(&text)))
}

/// `applyHunksToContent`: the text after the hunks, one after the other.
pub fn apply_hunks(content: &str, hunks: &[Hunk], path: &str) -> Result<String> {
    // Added lines come without CR, so a file with CRLF is patched without them.
    if is_crlf(content) {
        return Ok(to_crlf(&apply_to_lf(&content.replace("\r\n", "\n"), hunks, path)?));
    }
    apply_to_lf(content, hunks, path)
}

fn apply_to_lf(content: &str, hunks: &[Hunk], path: &str) -> Result<String> {
    hunks.iter().try_fold(content.to_string(), |text, hunk| apply_hunk(&text, hunk, path))
}

fn apply_hunk(content: &str, hunk: &Hunk, path: &str) -> Result<String> {
    let mut file = Lines::new(content);
    let (old, new) = old_and_new(&hunk.lines);
    if old.is_empty() {
        let after = if hunk.header.is_empty() { None } else { line_sequence(&file.lines, &[&hunk.header]).first().copied() };
        match after {
            Some(at) => drop(file.lines.splice(at + 1..at + 1, new)),
            None => {
                file.lines.extend(new);
                file.ends_with_break = true;
            }
        }
        return Ok(file.join());
    }
    match file.replace(&old, &new, &hunk.header) {
        (Some(text), _) => return Ok(text),
        (None, 0) => {}
        (None, count) => bail!("Patch hunk matched {count} times in \"{path}\". Add more unique context or an @@ locator."),
    }
    if let Some(text) = with_less_context(hunk).find_map(|(old, new)| file.replace(&old, &new, &hunk.header).0) {
        return Ok(text);
    }
    if let Some(text) = replace_joined(content, &old, &new, path)? {
        return Ok(text);
    }
    let only = |kind: LineKind| hunk.lines.iter().filter(|(line_kind, _)| *line_kind == kind).map(|(_, text)| text.as_str()).collect::<Vec<_>>();
    let (removed, added) = (only(LineKind::Removed), only(LineKind::Added));
    if !removed.is_empty() {
        if let (Some(text), _) = file.replace(&removed, &added, &hunk.header) {
            return Ok(text);
        }
        if let Some(text) = replace_joined(content, &removed, &added, path)? {
            return Ok(text);
        }
    }
    // A line break at the end of both, so that they are whole lines.
    let [old, new] = [old, new].map(|lines| lines.iter().map(|line| format!("{line}\n")).collect::<String>());
    if let Some(text) = drift::merge(content, &old, &new) {
        return Ok(text);
    }
    let hint = matching::closest_part(content, &old).map_or_else(String::new, |part| format!("\nThe closest text in the file now is:\n{part}"));
    Err(anyhow!("Patch hunk did not match \"{path}\". Read the file and regenerate the hunk with exact context.{hint}"))
}

/// `formatOpsSummary`: one line for each file, as `git status` has them.
pub fn summary(ops: &[PatchOp]) -> String {
    let line = |op: &PatchOp| match op {
        PatchOp::Add { path, .. } => format!("A\t{path}"),
        PatchOp::Delete { path } => format!("D\t{path}"),
        PatchOp::Update { path, move_to: Some(to), .. } => format!("R\t{path} -> {to}"),
        PatchOp::Update { path, move_to: None, .. } => format!("M\t{path}"),
    };
    ops.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// One file of [`preview`].
pub struct FileChange<'a> {
    pub path: &'a str,
    pub move_to: Option<&'a str>,
    /// `None`: the file is new.
    pub before: Option<&'a str>,
    /// `None`: the file is deleted.
    pub after: Option<&'a str>,
}

/// `formatUnifiedDiffPreview`: what the patch did, at most 80 lines of each file. The model gets it, so its form stays that of 2.x, which
/// compares line by line.
pub fn preview(changes: &[FileChange]) -> String {
    const MAX: usize = 80;
    let mut blocks = Vec::new();
    for change in changes {
        let target = change.move_to.unwrap_or(change.path);
        blocks.push(format!("--- {}", if change.before.is_some() { change.path } else { "/dev/null" }));
        blocks.push(format!("+++ {}", if change.after.is_some() { target } else { "/dev/null" }));
        match (change.before, change.after) {
            (Some(before), Some(after)) => {
                let label = change.move_to.map_or_else(|| change.path.to_string(), |to| format!("{} -> {to}", change.path));
                blocks.push(format!("@@ {label} @@"));
                let (old, new): (Vec<&str>, Vec<&str>) = (before.split('\n').collect(), after.split('\n').collect());
                for (line, now) in old.iter().zip(new.iter().map(Some).chain(repeat_n(None, old.len()))).take(MAX) {
                    if now == Some(line) {
                        blocks.push(format!(" {line}"));
                    } else {
                        blocks.push(format!("-{line}"));
                        blocks.extend(now.map(|now| format!("+{now}")));
                    }
                }
                if old.len() > MAX || new.len() > MAX {
                    blocks.push(" ... (truncated)".into());
                }
            }
            (before, after) => {
                let (sign, text) = if let Some(after) = after { ('+', after) } else { ('-', before.unwrap_or_default()) };
                let lines: Vec<&str> = text.split('\n').collect();
                blocks.extend(lines.iter().take(MAX).map(|line| format!("{sign}{line}")));
                if lines.len() > MAX {
                    blocks.push(format!("{sign}... ({} more lines)", lines.len() - MAX));
                }
            }
        }
        blocks.push(String::new());
    }
    blocks.join("\n").trim_end_matches(js::is_space).to_string()
}

#[cfg(test)]
mod tests;
