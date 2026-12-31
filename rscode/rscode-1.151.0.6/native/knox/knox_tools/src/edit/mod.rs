// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Replacing text in files: what the model meant to replace, and what the file is then. Without files or editor, for
//! `builtin_edit_file` and `builtin_apply_patch`.

pub mod matching;
pub mod patch;

use crate::args::edits::{NEW_KEYS, OLD_KEYS, as_list, pick};
use crate::rust_defaults;
use crate::tool::Args;
use anyhow::{Result, anyhow, bail};
use indexmap::IndexMap;
use knox_util::i18n::{t, t_with};
use knox_util::js;
use matching::{Mismatch, Plain, has_bare_lf, indent, is_crlf, lines, reindent, to_crlf};
use serde_json::Value;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, PoisonError};

/// `EditSpec`: one replacement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub old: String,
    pub new: String,
    pub all: bool,
}

impl Edit {
    fn is_no_op(&self) -> bool {
        !self.old.is_empty() && self.old == self.new
    }
}

enum Entry {
    Edit(Edit),
    /// Only the old text. Deletes it, unless the call was cut off here.
    Deletion(Edit),
    Empty,
    Bad(String),
}

fn read_entry(entry: &Value, index: usize) -> Entry {
    let bad = |detail: String| Entry::Bad(format!("edits[{index}] needs string old_string/oldText{detail}"));
    let fields = match entry {
        Value::Null => return Entry::Empty,
        Value::String(text) if js::trim(text).is_empty() => return Entry::Empty,
        Value::Object(fields) => fields,
        _ => return bad(String::new()),
    };
    let all = is_replace_all(fields);
    match (pick(fields, OLD_KEYS), pick(fields, NEW_KEYS)) {
        (None, None) => Entry::Empty,
        (None, Some(_)) => bad(format!(" (got keys: {})", fields.keys().map(String::as_str).collect::<Vec<_>>().join(", "))),
        (Some(old), Some(new)) => Entry::Edit(Edit { old, new, all }),
        (Some(old), None) => Entry::Deletion(Edit { old, new: String::new(), all }),
    }
}

fn is_replace_all(fields: &Args) -> bool {
    fields.get("replace_all").filter(|all| !all.is_null()).or_else(|| fields.get("replaceAll")) == Some(&Value::Bool(true))
}

/// `collectEditsDetailed`: the edits of a call in one list, from `edits` and from the single pair, and a note about those left out because
/// the call was cut off.
pub fn collect(args: &Args) -> Result<(Vec<Edit>, String)> {
    let entries: Vec<Entry> = as_list(args.get("edits")).unwrap_or_default().iter().enumerate().map(|(index, entry)| read_entry(entry, index)).collect();
    let last_complete = entries.iter().rposition(|entry| matches!(entry, Entry::Edit(_)));
    let last_good = entries.iter().rposition(|entry| matches!(entry, Entry::Edit(_) | Entry::Deletion(_)));
    let mut edits = Vec::new();
    let mut skipped = 0;
    for (index, entry) in entries.into_iter().enumerate() {
        match entry {
            Entry::Empty => {}
            Entry::Bad(message) if last_good.is_some_and(|last| index < last) => bail!(message),
            Entry::Bad(_) => skipped += 1,
            Entry::Deletion(_) if last_complete.is_some_and(|last| index > last) => skipped += 1,
            Entry::Edit(edit) | Entry::Deletion(edit) => edits.push(edit),
        }
    }
    let note = match skipped {
        0 => String::new(),
        1 => "Skipped 1 trailing incomplete edit (call was likely cut off).".into(),
        _ => format!("Skipped {skipped} trailing incomplete edits (call was likely cut off)."),
    };
    if let Some(old) = pick(args, OLD_KEYS) {
        let new = pick(args, NEW_KEYS);
        if new.is_some() || edits.is_empty() {
            edits.push(Edit { old, new: new.unwrap_or_default(), all: is_replace_all(args) });
        }
    }
    if edits.is_empty() {
        bail!(t_with("missingRequiredParam", &[("param", &"old_string")]));
    }
    Ok((edits, note))
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Edited {
    pub text: String,
    pub replaced: usize,
    /// How the text was found when it was not exactly there.
    pub note: String,
}

/// `applyCollectedEdits`: all edits or none. They are looked for in the file as it was; when that fails, one after the other, so that
/// an edit can build on the one before.
pub fn apply(path: &str, content: &str, edits: &[Edit]) -> Result<Edited> {
    let changing: Vec<&Edit> = edits.iter().filter(|edit| !edit.is_no_op()).collect();
    let unchanged = || Edited { text: content.into(), ..Edited::default() };
    let mut edited = if changing.is_empty() {
        unchanged()
    } else if changing.iter().any(|edit| edit.all) {
        apply_in_order(path, content, &changing)?
    } else {
        let plain = Plain::new(content);
        let pairs: Vec<(&str, &str)> = changing.iter().map(|edit| (edit.old.as_str(), edit.new.as_str())).collect();
        match matching::apply_all(&plain.text, &pairs, path) {
            Ok(applied) => Edited {
                text: plain.restore(&applied.text),
                replaced: applied.replaced,
                note: if applied.loosely {
                    "old_string did not match exactly; it matched after normalizing quotes, dashes, or trailing whitespace.".into()
                } else {
                    String::new()
                },
            },
            Err(Mismatch::NoChange) => unchanged(),
            Err(Mismatch::Invalid(message)) => bail!(message),
            Err(Mismatch::NotFound | Mismatch::NotUnique) => apply_in_order(path, content, &changing)?,
        }
    };
    let skipped = match edits.len() - changing.len() {
        0 => return Ok(edited),
        1 => "Skipped 1 no-op replacement (old_string === new_string).".to_string(),
        count => format!("Skipped {count} no-op replacements (old_string === new_string)."),
    };
    edited.note = if edited.note.is_empty() { skipped } else { format!("{skipped}\n{}", edited.note) };
    Ok(edited)
}

/// `applySequentialEdits`.
fn apply_in_order(path: &str, content: &str, edits: &[&Edit]) -> Result<Edited> {
    let mut result = Edited { text: content.into(), ..Edited::default() };
    let mut notes = Vec::new();
    for (index, edit) in edits.iter().enumerate() {
        let one = apply_one(path, &result.text, edit).map_err(|error| match edits.len() {
            1 => error,
            count => anyhow!("Edit {} of {count} failed (no changes written): {error}", index + 1),
        })?;
        result = Edited { replaced: result.replaced + one.replaced, ..one };
        notes.extend((!result.note.is_empty()).then(|| std::mem::take(&mut result.note)));
    }
    result.note = notes.join("\n");
    Ok(result)
}

/// `applyEditToContent`.
fn apply_one(path: &str, content: &str, edit: &Edit) -> Result<Edited> {
    if edit.old.is_empty() {
        bail!(t("editOldStringEmpty"));
    }
    let count_of = |old: &str| content.matches(old).count();
    let not_unique = |count: usize| anyhow!(t_with("editOldStringNotUnique", &[("filepath", &path), ("count", &count)]));
    // A CRLF file stays one when the model sends bare LF.
    let fit = |new: String| if is_crlf(content) && has_bare_lf(&new) { to_crlf(&new) } else { new };

    let found = match count_of(&edit.old) {
        0 => other_forms(path, content, edit).into_iter().map(|(old, new)| (count_of(&old), old, new)).find(|(count, ..)| *count > 0).map(|found| {
            let note = "old_string did not match exactly; it matched after aligning line endings, Rust pins, copied line numbers, or indentation/trailing whitespace with the file on disk.";
            (found, note)
        }),
        count => Some(((count, edit.old.clone(), edit.new.clone()), "")),
    };
    if let Some(((count, old, new), note)) = found {
        if count > 1 && !edit.all {
            return Err(not_unique(count));
        }
        let text = content.replacen(&old, &fit(new), if edit.all { usize::MAX } else { 1 });
        return Ok(Edited { text, replaced: if edit.all { count } else { 1 }, note: note.into() });
    }

    let spans = matching::wrapped_spans(content, &strip_gutter(&edit.old));
    if spans.len() > 1 && !edit.all {
        return Err(not_unique(spans.len()));
    }
    if spans.is_empty() {
        let mut message = t_with("editOldStringNotFound", &[("filepath", &path)]);
        let closest = matching::closest_lines(content, &edit.old);
        if !closest.is_empty() {
            message = format!("{message}\n{}", t_with("editClosestLines", &[("lines", &closest.join("\n"))]));
        }
        bail!(message);
    }
    let new = fit(edit.new.clone());
    let mut text = content.to_string();
    for span in spans.iter().rev() {
        text.replace_range(span.clone(), &new);
    }
    let note = "old_string did not match exactly; it matched after ignoring line wrapping and extra whitespace.".into();
    Ok(Edited { text, replaced: spans.len(), note })
}

/// `fallbackOldStrings`: what an old text that is not in the file may have been, with the new text to match, the closest first.
fn other_forms(path: &str, content: &str, edit: &Edit) -> Vec<(String, String)> {
    let Edit { old, new, .. } = edit;
    let is_dos = content.contains("\r\n");
    let mut forms: Vec<(String, String)> = Vec::new();
    if is_dos && !old.contains("\r\n") {
        forms.push((to_crlf(old), to_crlf(new)));
    }
    let aligned = rust_defaults::align_snippet(path, old);
    if aligned != *old {
        // The new text gets the same versions, or the edit would bring the old edition back.
        let aligned_new = rust_defaults::align_snippet(path, new);
        let dos = (is_dos && !aligned.contains("\r\n")).then(|| (to_crlf(&aligned), to_crlf(&aligned_new)));
        forms.push((aligned.into_owned(), aligned_new.into_owned()));
        forms.extend(dos);
    }
    let (bare_old, bare_new) = (strip_gutter(old), strip_gutter(new));
    if bare_old != *old {
        forms.push((bare_old.clone(), bare_new.clone()));
        if is_dos {
            forms.push((to_crlf(&bare_old), to_crlf(&bare_new)));
        }
    }
    forms.extend(find_reindented(content, &bare_old, &bare_new));
    forms.retain(|(old, _)| !old.is_empty());
    forms
}

/// `stripLineNumberGutter`: without the `  34 | ` of `builtin_read_file`, when every line that is not blank has it: `1 | 2` is code.
fn strip_gutter(text: &str) -> String {
    let gutter = re!(r"^\s*\d+\s*\|\s?");
    let mut written = text.split('\n').filter(|line| !js::trim(line).is_empty()).peekable();
    if written.peek().is_none() || !written.all(|line| gutter.is_match(line)) {
        return text.into();
    }
    text.split('\n').map(|line| gutter.replace(line, "")).collect::<Vec<_>>().join("\n")
}

/// `findWhitespaceInsensitiveBlock`: the one block of whole lines that differs from `old` only in the space around each line, as it is in
/// the file, and `new` with its indentation.
fn find_reindented(content: &str, old: &str, new: &str) -> Option<(String, String)> {
    let ends_with_break = old.ends_with('\n');
    if ends_with_break != new.ends_with('\n') {
        return None;
    }
    let without_breaks = |text: &str| re!(r"(\r?\n)+$").replace(text, "").into_owned();
    let (old, mut new) = (without_breaks(old), without_breaks(new));
    let old_lines = lines(&old);
    let wanted: Vec<&str> = old_lines.iter().map(|line| js::trim(line)).collect();
    let first = wanted.iter().position(|line| !line.is_empty())?;
    let file: Vec<&str> = content.split('\n').collect();
    let trimmed: Vec<&str> = file.iter().map(|line| js::trim(line)).collect();
    let mut hits = trimmed.windows(wanted.len()).enumerate().filter(|(_, window)| *window == wanted).map(|(at, _)| at);
    let (Some(hit), None) = (hits.next(), hits.next()) else { return None };

    let block = &file[hit..hit + wanted.len()];
    let is_dos = block.iter().any(|line| line.ends_with('\r'));
    let mut actual = block.join("\n");
    if actual.ends_with('\r') {
        actual.pop();
    }
    let (model, file) = (indent(old_lines[first]), indent(block[first]));
    if model != file {
        new = lines(&new).into_iter().map(|line| reindent(line, model, file)).collect::<Vec<_>>().join("\n");
    }
    if is_dos {
        new = to_crlf(&new);
    }
    let end = match (ends_with_break, is_dos) {
        (false, _) => "",
        (true, true) => "\r\n",
        (true, false) => "\n",
    };
    Some((actual + end, new + end))
}

/// `compactDiff`: the changed lines, without those before and after that are the same.
pub fn compact_diff(before: &str, after: &str) -> String {
    const MAX_LINES: usize = 40;
    let (old, new): (Vec<&str>, Vec<&str>) = (before.split('\n').collect(), after.split('\n').collect());
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let shorter = old.len().min(new.len()) - head;
    let tail = old.iter().rev().zip(new.iter().rev()).take(shorter).take_while(|(a, b)| a == b).count();
    let (removed, added) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let signed = |sign: char, lines: &[&str]| lines.iter().map(|line| format!("{sign}{}", line.strip_suffix('\r').unwrap_or(line))).collect::<Vec<_>>();
    let mut diff = vec![format!("@@ line {}: -{} +{} @@", head + 1, removed.len(), added.len())];
    diff.extend(signed('-', removed));
    diff.extend(signed('+', added));
    if diff.len() > MAX_LINES {
        let hidden = diff.len() - MAX_LINES;
        diff.truncate(MAX_LINES);
        diff.push(format!("... ({hidden} more diff lines)"));
    }
    diff.join("\n")
}

/// What the agent last read from or wrote to a file, as a hash. When the file differs at the next edit, someone else has changed it.
#[derive(Default)]
pub struct SeenFiles(Mutex<IndexMap<String, u64>>);

impl SeenFiles {
    const MAX: usize = 500;

    fn hash(content: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        content.hash(&mut hasher);
        hasher.finish()
    }

    /// `noteFileContent`.
    pub fn note(&self, uri: &str, content: &str) {
        let mut seen = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if seen.len() >= Self::MAX && !seen.contains_key(uri) {
            seen.shift_remove_index(0);
        }
        seen.insert(uri.into(), Self::hash(content));
    }

    /// `isStaleSinceKnown`.
    pub fn is_stale(&self, uri: &str, content: &str) -> bool {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).get(uri).is_some_and(|seen| *seen != Self::hash(content))
    }
}

#[cfg(test)]
mod tests;
