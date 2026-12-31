// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A checkpoint as a patch that git reads, and patches from anywhere as a checkpoint (CP-47, `patch.ts`).

use super::branch::predecessor;
use super::create::CreateOptions;
use super::diff::{FileDiff, Status};
use super::files::New;
use super::merge::merge_text;
use super::merge_state::{conflicts, refused};
use super::pick::name;
use super::{Engine, LOG};
use crate::sandbox;
use crate::store::audit::{Action, Event};
use crate::time::Time;
use anyhow::{Context, bail, ensure};
use chrono::DateTime;
use indexmap::IndexMap;
use knox_types::checkpoint::{ApplyResult, PatchExport};

const TRAILER: &str = "X-Knox-Checkpoint: ";
const NO_NEWLINE: &str = "\\ No newline at end of file";
const DEV_NULL: &str = "/dev/null";

/// The lines of a text with their ends.
fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// All of a file as one hunk, as 2.x writes and needs it: it merges the hunk as if it were the whole file.
fn whole_hunk(old: Option<&str>, new: Option<&str>) -> String {
    let [old_lines, new_lines] = [old, new].map(|text| lines(text.unwrap_or_default()));
    let first = |text: Option<&str>| u8::from(text.is_some());
    let mut hunk = format!("@@ -{},{} +{},{} @@", first(old), old_lines.len(), first(new), new_lines.len());
    for (sign, line) in old_lines.iter().map(|line| ('-', line)).chain(new_lines.iter().map(|line| ('+', line))) {
        hunk += &format!("\n{sign}{}", line.trim_end_matches('\n'));
        // 2.x left this out, and so gave the file a last line end that it did not have.
        if !line.ends_with('\n') {
            hunk += &format!("\n{NO_NEWLINE}");
        }
    }
    hunk
}

/// `formatUnifiedPatch`.
pub fn format_patch(files: &[&FileDiff], id: &str, description: &str, created: Time) -> String {
    let date = DateTime::from_timestamp_millis(created.0).unwrap_or_default().format("%a, %d %b %Y %H:%M:%S GMT");
    // A line end would end the header.
    let subject = Some(description.lines().next().unwrap_or_default()).filter(|subject| !subject.is_empty()).unwrap_or(id);
    let mut patch = format!("From {id} {date}\nDate: {created}\nSubject: {subject}\n{TRAILER}{id}\n");
    for file in files {
        let (to, from) = (&file.path, file.old_path.as_ref().unwrap_or(&file.path));
        let (is_new, is_gone) = (file.status == Status::Added, file.status == Status::Deleted);
        let old = if is_new { to.clone() } else { format!("a/{from}") };
        let new = if is_gone { to.clone() } else { format!("b/{to}") };
        patch += &format!("diff --git {old} {new}\n");
        match file.status {
            Status::Renamed => patch += &format!("rename from {from}\nrename to {to}\n"),
            Status::Copied => patch += &format!("copy from {from}\ncopy to {to}\n"),
            _ => {}
        }
        let [old, new] = [(is_new, old), (is_gone, new)].map(|(missing, path)| if missing { DEV_NULL.into() } else { path });
        patch += &format!("--- {old}\n+++ {new}\n{}\n", whole_hunk(file.old_content.as_deref(), file.new_content.as_deref()));
    }
    patch
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Hunk {
    /// The first line in the old file, from 1.
    start: usize,
    /// The lines before and after, with their ends.
    old: Vec<String>,
    new: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Origin {
    #[default]
    Same,
    Renamed,
    Copied,
}

/// `ParsedPatchFile`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PatchFile {
    /// Unset for a new file.
    old: Option<String>,
    /// Unset for a deleted file.
    new: Option<String>,
    origin: Origin,
    hunks: Vec<Hunk>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Patch {
    files: Vec<PatchFile>,
    checkpoint_id: Option<String>,
    subject: Option<String>,
}

/// A path as git quotes it: `"a/caf\303\251"`.
fn unquoted(path: &str) -> anyhow::Result<String> {
    let Some(quoted) = path.strip_prefix('"').and_then(|path| path.strip_suffix('"')) else { return Ok(path.into()) };
    let (mut bytes, mut rest) = (Vec::new(), quoted.as_bytes());
    while let Some((byte, after)) = rest.split_first() {
        rest = after;
        if *byte != b'\\' {
            bytes.push(*byte);
            continue;
        }
        let octal = rest.get(..3).and_then(|digits| std::str::from_utf8(digits).ok()).and_then(|digits| u8::from_str_radix(digits, 8).ok());
        if let Some(byte) = octal {
            bytes.push(byte);
            rest = &rest[3..];
            continue;
        }
        let Some((escaped, after)) = rest.split_first() else { bail!("Malformed patch: bad path {path}") };
        bytes.push(match escaped {
            b'n' => b'\n',
            b't' => b'\t',
            b'r' => b'\r',
            other => *other,
        });
        rest = after;
    }
    String::from_utf8(bytes).with_context(|| format!("Malformed patch: bad path {path}"))
}

/// The path of a `---` or `+++` line; `None` for `/dev/null`.
fn header_path(header: &str, prefix: &str) -> anyhow::Result<Option<String>> {
    // `diff -u` adds the time after a tab.
    let path = unquoted(header.split('\t').next().unwrap_or_default().trim())?;
    Ok((path != DEV_NULL).then(|| path.strip_prefix(prefix).unwrap_or(&path).to_owned()))
}

/// The numbers of `@@ -1,2 +3,4 @@`: the first old line, and how many old and new lines there are.
fn hunk_header(line: &str) -> Option<(usize, usize, usize)> {
    let mut ranges = line.strip_prefix("@@ ")?.split(' ');
    let mut range = |sign| {
        let range = ranges.next()?.strip_prefix(sign)?;
        let (start, count) = range.split_once(',').unwrap_or((range, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    let ((start, old), (_, new)): ((usize, usize), (usize, usize)) = (range('-')?, range('+')?);
    Some((start, old, new))
}

/// Reads a patch of Knox, git or `diff -u` (`parseUnifiedPatch`). 2.x glued the hunks of a file together, and refused files
/// that are only renamed, empty or without a `diff --git` line.
fn parse(text: &str) -> anyhow::Result<Patch> {
    ensure!(text.contains("diff --git") || text.contains("--- "), "Malformed patch: no diff --git or --- header");
    let mut patch = Patch::default();
    let mut file: Option<PatchFile> = None;
    // Whether the current file was announced by `diff --git`, and has its two paths.
    let (mut announced, mut named) = (false, false);
    let mut left = (0, 0);
    let mut last_sign = ' ';
    let all: Vec<&str> = text.strip_suffix('\n').unwrap_or(text).split('\n').collect();
    let mut at = 0;
    while let Some(line) = all.get(at).copied() {
        at += 1;
        let next = all.get(at).copied().unwrap_or_default();
        if line.starts_with("diff --git ") {
            patch.files.extend(file.replace(PatchFile::default()));
            (announced, named, left) = (true, false, (0, 0));
            continue;
        }
        if left == (0, 0) && line.starts_with("--- ") && next.starts_with("+++ ") {
            if named || !announced {
                patch.files.extend(file.take());
            }
            let entry = file.get_or_insert_default();
            (entry.old, entry.new) = (header_path(&line[4..], "a/")?, header_path(&next[4..], "b/")?);
            (announced, named) = (false, true);
            at += 1;
            continue;
        }
        let Some(entry) = &mut file else {
            if let Some(id) = line.strip_prefix(TRAILER.trim_end()) {
                patch.checkpoint_id = id.split_whitespace().next().map(String::from);
            } else if let Some(subject) = line.strip_prefix("Subject:") {
                patch.subject = Some(subject.trim().to_owned()).filter(|subject| !subject.is_empty());
            }
            continue;
        };
        if left == (0, 0) && line.starts_with("@@") {
            ensure!(named, "Malformed patch: missing ---/+++ headers");
            let (start, old, new) = hunk_header(line).with_context(|| format!("Malformed patch: bad hunk header {line}"))?;
            entry.hunks.push(Hunk { start, ..Hunk::default() });
            left = (old, new);
            continue;
        }
        if left != (0, 0) {
            let Some(hunk) = entry.hunks.last_mut() else { continue };
            // Editors cut the blank of an empty line that did not change.
            let (sign, content) = line.chars().next().map_or((' ', ""), |sign| (sign, &line[sign.len_utf8()..]));
            let content = || format!("{content}\n");
            let is_old = matches!(sign, ' ' | '-');
            let is_new = matches!(sign, ' ' | '+');
            if sign == '\\' {
                cut_newline(hunk, last_sign);
                continue;
            }
            ensure!((is_old || is_new) && !(is_old && left.0 == 0) && !(is_new && left.1 == 0), "Malformed patch: a hunk has other lines than it says");
            if is_old {
                hunk.old.push(content());
                left.0 -= 1;
            }
            if is_new {
                hunk.new.push(content());
                left.1 -= 1;
            }
            last_sign = sign;
            continue;
        }
        if line.starts_with('\\') {
            if let Some(hunk) = entry.hunks.last_mut() {
                cut_newline(hunk, last_sign);
            }
        } else if line.starts_with("GIT binary patch") || line.starts_with("Binary files ") {
            bail!("A patch of binary files cannot be applied");
        } else if named {
            continue;
        } else if let Some(path) = line.strip_prefix("rename from ") {
            (entry.old, entry.origin) = (Some(unquoted(path.trim())?), Origin::Renamed);
        } else if let Some(path) = line.strip_prefix("copy from ") {
            (entry.old, entry.origin) = (Some(unquoted(path.trim())?), Origin::Copied);
        } else if let Some(path) = line.strip_prefix("rename to ").or_else(|| line.strip_prefix("copy to ")) {
            entry.new = Some(unquoted(path.trim())?);
        } else if line.starts_with("new file mode") || line.starts_with("deleted file mode") {
            // An empty file has no other line with its path.
            let header = all[..at].iter().rev().find_map(|line| line.strip_prefix("diff --git ")).unwrap_or_default();
            let half = header.split_at_checked(header.len() / 2).map(|(_, new)| new.trim()).unwrap_or_default();
            let path = header_path(half, "b/")?;
            *(if line.starts_with("new") { &mut entry.new } else { &mut entry.old }) = path;
        }
    }
    ensure!(left == (0, 0), "Malformed patch: it ends within a hunk");
    patch.files.extend(file);
    ensure!(!patch.files.is_empty(), "Malformed patch: empty diff");
    for file in &patch.files {
        ensure!(file.old.is_some() || file.new.is_some(), "Malformed patch: missing ---/+++ headers");
        let changes_text = file.origin == Origin::Same && file.old.is_some() && file.new.is_some();
        ensure!(!changes_text || !file.hunks.is_empty(), "Malformed patch: missing hunk");
    }
    Ok(patch)
}

/// The last line of a hunk has no line end.
fn cut_newline(hunk: &mut Hunk, sign: char) {
    for (lines, is_meant) in [(&mut hunk.old, sign != '+'), (&mut hunk.new, sign != '-')] {
        if let Some(line) = lines.last_mut().filter(|line| is_meant && line.ends_with('\n')) {
            line.pop();
        }
    }
}

fn same_line(a: &str, b: &str) -> bool {
    a.trim_end_matches('\n') == b.trim_end_matches('\n')
}

/// The text after all hunks, or `None` for a conflict.
fn patched(text: &str, hunks: &[Hunk]) -> Option<String> {
    let mut result = lines(text).into_iter().map(String::from).collect::<Vec<_>>();
    let (mut shift, mut earliest) = (0, 0);
    for hunk in hunks {
        let expected = (hunk.start as isize - 1 + shift).max(0) as usize;
        let fits = |at: &usize| result[*at..].iter().zip(&hunk.old).filter(|(a, b)| same_line(a, b)).count() == hunk.old.len();
        // The nearest place counts: the same lines can be in a file more than once.
        let places = (earliest..=result.len().saturating_sub(hunk.old.len())).filter(|at| at + hunk.old.len() <= result.len()).filter(fits);
        let place = places.min_by_key(|at| at.abs_diff(expected)).filter(|_| !hunk.old.is_empty() || result.is_empty());
        let Some(at) = place else { return merged(text, hunks) };
        let end = at + hunk.old.len();
        let mut new = hunk.new.clone();
        // A patch of 2.x does not say that the last line has no end.
        let is_open = |lines: &[String]| lines.last().is_some_and(|line| !line.ends_with('\n'));
        if end == result.len()
            && is_open(&result)
            && !is_open(&hunk.old)
            && let Some(last) = new.last_mut().filter(|last| last.ends_with('\n'))
        {
            last.pop();
        }
        shift = at as isize - (hunk.start as isize - 1) + new.len() as isize - hunk.old.len() as isize;
        earliest = at + new.len();
        result.splice(at..end, new);
    }
    Some(result.concat())
}

/// Merges a hunk that starts with the file as if it were all of it, which it is in patches of Knox.
fn merged(text: &str, hunks: &[Hunk]) -> Option<String> {
    let [hunk] = hunks else { return None };
    let is_open = !text.is_empty() && !text.ends_with('\n');
    let side = |lines: &[String]| {
        let side = lines.concat();
        if is_open { side.trim_end_matches('\n').to_owned() } else { side }
    };
    (hunk.start <= 1).then(|| merge_text(&side(&hunk.old), text, &side(&hunk.new)))?
}

impl Engine {
    /// The changes of a checkpoint as a patch. It has no binary files.
    pub fn export_patch(&self, id: &str) -> anyhow::Result<PatchExport> {
        let failed = |message: String| Ok(PatchExport { message: Some(message), ..PatchExport::default() });
        let history = self.history();
        let Some(source) = history.iter().find(|checkpoint| checkpoint.id == id) else { return failed(format!("Checkpoint {id} not found")) };
        let Some(parent) = predecessor(&history, source) else { return failed(format!("Checkpoint {id} is the first one and changes nothing")) };
        let Some(diff) = self.diff(id, Some(&parent.id))? else { return failed(format!("Could not diff {id}")) };
        // 2.x wrote binary files as Base64 text, and with the patch such a text into the workspace.
        let is_text = |file: &&FileDiff| {
            let is_utf8 = |encoding: &Option<String>| encoding.as_deref().is_none_or(|encoding| encoding == "utf8");
            is_utf8(&file.old_encoding) && is_utf8(&file.new_encoding)
        };
        let (text, other): (Vec<&FileDiff>, Vec<&FileDiff>) = diff.files.iter().partition(is_text);
        let other: Vec<&str> = other.into_iter().map(|file| file.path.as_str()).collect();
        let left_out = (!other.is_empty()).then(|| format!("The patch leaves out files that are not UTF-8 text: {}", other.join(", ")));
        if text.is_empty() {
            return failed(left_out.unwrap_or_else(|| format!("Checkpoint {id} changes nothing")));
        }
        let patch = format_patch(&text, id, name(source), source.created);
        LOG.info(format!("Exported a patch of {id} with {} files", text.len()));
        let file_count = u32::try_from(text.len()).ok();
        Ok(PatchExport { success: true, patch: Some(patch), checkpoint_id: Some(id.into()), file_count, message: left_out })
    }

    /// Changes the files as a patch says and makes a checkpoint of them. When one file does not fit, nothing changes.
    pub fn apply_patch(&self, text: &str) -> anyhow::Result<ApplyResult> {
        if let Some(message) = self.busy() {
            return Ok(refused(message));
        }
        let patch = match parse(text) {
            Ok(patch) => patch,
            Err(error) => return Ok(refused(format!("{error:#}"))),
        };
        // A patch can change a file twice.
        let mut planned: IndexMap<String, Option<String>> = IndexMap::new();
        for file in &patch.files {
            if let Err(refusal) = self.plan(file, &mut planned) {
                return Ok(refusal);
            }
        }
        let files: Vec<(String, New)> =
            planned.iter().map(|(path, text)| (path.clone(), text.as_ref().map_or(New::Gone, |text| New::Bytes(text.clone().into_bytes())))).collect();
        let written = self.write_files(&files)?;
        if written.written.is_empty() && written.removed.is_empty() {
            return Ok(ApplyResult { success: true, empty: Some(true), ..ApplyResult::default() });
        }
        let options = CreateOptions {
            description: Some(patch.subject.unwrap_or_else(|| "Apply patch".into())),
            tags: vec!["patch".into(), patch.checkpoint_id.clone().unwrap_or_else(|| "external".into())],
            include: planned.keys().cloned().collect(),
            allow_empty: true,
            ..CreateOptions::default()
        };
        let created = self.create(&options).and_then(|id| id.context("Patch written but checkpoint was empty"));
        let event = |event: Event| patch.checkpoint_id.iter().fold(event.detail("files", files.len()), |event, id| event.detail("source", id.as_str()));
        match created {
            Ok(id) => {
                self.audit(event(Event::success(Action::Patch)).resource(&id));
                LOG.info(format!("Applied a patch as {id}"));
                let (restored_files, removed_files) = (written.written, written.removed);
                Ok(ApplyResult { success: true, checkpoint_id: Some(id), restored_files, removed_files, ..ApplyResult::default() })
            }
            Err(error) => {
                self.put_back(written)?;
                self.audit(event(Event::failure(Action::Patch, format!("{error:#}"))));
                Err(error)
            }
        }
    }

    /// Adds what a file of a patch becomes; the error is the answer for the user.
    fn plan(&self, file: &PatchFile, planned: &mut IndexMap<String, Option<String>>) -> Result<(), ApplyResult> {
        let conflict = |path: &String| ApplyResult { conflicts: conflicts([path]), ..refused(format!("Conflict applying {path}")) };
        for path in file.old.iter().chain(&file.new) {
            if sandbox::is_unsafe(path) || self.writable(path).is_err() {
                return Err(refused(format!("Unsafe patch path {path}")));
            }
        }
        let read = |planned: &IndexMap<String, Option<String>>, path: &String| match planned.get(path) {
            Some(text) => Ok(text.clone()),
            None => {
                let bytes = self.live(path).ok().filter(|bytes| !bytes.as_ref().is_some_and(|bytes| bytes.contains(&0)));
                let text = bytes.map(|bytes| bytes.map(String::from_utf8).transpose().ok()).unwrap_or_default();
                text.ok_or_else(|| refused(format!("Binary or unreadable {path}")))
            }
        };
        let Some(new) = &file.new else {
            let old = file.old.as_ref().ok_or_else(|| refused("Malformed patch: file with no path"))?;
            // 2.x deleted the file whatever was in it.
            if let Some(text) = read(planned, old)? {
                let is_whole = file.hunks.is_empty() && text.is_empty() || patched(&text, &file.hunks).is_some_and(|rest| rest.is_empty());
                if !is_whole {
                    return Err(conflict(old));
                }
            }
            planned.insert(old.clone(), None);
            return Ok(());
        };
        let there = read(planned, new)?;
        let source = match (&file.old, file.origin) {
            // The new file is the old one, changed. 2.x began with an empty file, and so wrote an empty one.
            (Some(old), Origin::Renamed | Origin::Copied) if old != new => {
                if there.is_some() {
                    return Err(conflict(new));
                }
                // A copy is one of the file as it was before the patch.
                let before = IndexMap::new();
                Some(read(if file.origin == Origin::Copied { &before } else { planned }, old)?.ok_or_else(|| conflict(old))?)
            }
            (Some(_), _) => Some(there.ok_or_else(|| conflict(new))?),
            (None, _) => there,
        };
        let text = match (&file.old, source) {
            (None, source) => {
                let text = file.hunks.iter().flat_map(|hunk| &hunk.new).map(String::as_str).collect::<String>();
                if source.is_some_and(|there| !there.is_empty() && there != text) {
                    return Err(conflict(new));
                }
                text
            }
            (Some(_), source) => patched(&source.unwrap_or_default(), &file.hunks).ok_or_else(|| conflict(new))?,
        };
        if let Some(old) = file.old.as_ref().filter(|old| file.origin == Origin::Renamed && *old != new) {
            planned.insert(old.clone(), None);
        }
        planned.insert(new.clone(), Some(text));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Workspace, fixture};
    use serde_json::Value;

    fn diff(file: &Value) -> FileDiff {
        let text = |key: &str| file[key].as_str().map(String::from);
        let status = [Status::Added, Status::Deleted, Status::Modified, Status::Renamed, Status::Copied];
        FileDiff {
            path: text("relativePath").unwrap(),
            status: status.into_iter().find(|status| status.as_str() == file["status"]).unwrap(),
            old_path: text("oldPath"),
            old_content: text("oldContent"),
            new_content: text("newContent"),
            old_encoding: None,
            new_encoding: None,
        }
    }

    #[test]
    fn a_patch_is_the_one_of_2_x_and_applies() {
        let saved = fixture("patch-2x.json");
        let files: Vec<FileDiff> = saved["files"].as_array().unwrap().iter().map(diff).collect();
        let created = Time::parse(saved["meta"]["created"].as_str().unwrap()).unwrap();
        let [id, description] = ["id", "description"].map(|key| saved["meta"][key].as_str().unwrap());
        let text = format_patch(&files.iter().collect::<Vec<_>>(), id, description, created);
        assert_eq!(text, saved["patch"].as_str().unwrap());

        let ws = Workspace::new(&[("a.ts", "keep\nshared\n"), ("gone.ts", "--- old\nlast\n"), ("from.ts", "hello\nworld\n")]);
        ws.checkpoint("base");
        let applied = ws.engine.apply_patch(&text).unwrap();
        assert!(applied.success, "{applied:?}");
        assert_eq!(["a.ts", "src/new.ts", "src/to.ts"].map(|path| ws.read(path)), ["keep\nshared-theirs\n", "one\n\n- two\n+++ three\n", "hello\nthere\n"]);
        assert_eq!(ws.read("copy.ts"), "keep\nshared\nmore\n", "it is a copy of the file before the patch");
        assert!(!ws.exists("gone.ts") && !ws.exists("from.ts"));
        let info = ws.engine.find(&applied.checkpoint_id.unwrap()).unwrap();
        assert_eq!((info.description.as_str(), info.tags), (description, Some(vec!["patch".into(), id.into()])));
        // A deleted file is not a conflict when it is gone already, but the others are.
        assert_eq!(ws.engine.apply_patch(&text).unwrap().message.as_deref(), Some("Conflict applying src/to.ts"));
    }

    #[test]
    fn a_checkpoint_goes_round_as_a_patch() {
        let ws = Workspace::new(&[("a.ts", "keep\nshared"), ("i.png", "\u{0}1"), ("old.ts", "same\nlines\n")]);
        let first = ws.checkpoint("parent");
        assert!(!ws.engine.export_patch(&first).unwrap().success && !ws.engine.export_patch("cp_x").unwrap().success);
        ws.write("a.ts", "keep\nshared-theirs");
        ws.write("i.png", "\u{0}2");
        ws.remove("old.ts");
        ws.write("new.ts", "same\nlines\n");
        ws.write("empty.ts", "");
        let id = ws.checkpoint("Change\nand more");
        let exported = ws.engine.export_patch(&id).unwrap();
        assert_eq!((exported.success, exported.file_count), (true, Some(3)));
        assert!(exported.message.unwrap().ends_with("i.png"));
        let patch = exported.patch.unwrap();
        assert!(patch.contains("Subject: Change\nX-Knox-Checkpoint: ") && patch.contains("rename from old.ts") && patch.contains(NO_NEWLINE));

        assert!(ws.engine.checkout(&first, None).unwrap().success());
        // On a base that moved on.
        ws.write("a.ts", "keep-ours\nshared");
        let applied = ws.engine.apply_patch(&patch).unwrap();
        assert!(applied.success, "{applied:?}");
        assert_eq!(["a.ts", "new.ts", "empty.ts"].map(|path| ws.read(path)), ["keep-ours\nshared-theirs", "same\nlines\n", ""]);
        assert!(!ws.exists("old.ts"), "2.x wrote an empty new.ts and deleted old.ts");
        assert_eq!(ws.engine.revert(&applied.checkpoint_id.unwrap(), None).unwrap().removed_files, ["empty.ts", "new.ts"]);
    }

    #[test]
    fn a_patch_of_git_is_applied_where_its_lines_are() {
        let numbered = |from: usize, to: usize| (from..=to).map(|line| format!("line {line}\n")).collect::<String>();
        let ws = Workspace::new(&[("n.txt", &format!("new first\n{}", numbered(1, 20))), ("caf\u{e9}.txt", "x\n"), ("empty", ""), ("s.sh", "a\n")]);
        ws.checkpoint("base");
        let patch = "diff --git a/n.txt b/n.txt\nindex 1..2 100644\n--- a/n.txt\n+++ b/n.txt\n\
            @@ -2,3 +2,4 @@ line 1\n line 2\n-line 3\n+line three\n+line three and a half\n line 4\n\
            @@ -18,3 +19,2 @@\n line 18\n-line 19\n line 20\n\
            diff --git \"a/caf\\303\\251.txt\" \"b/caf\\303\\251.txt\"\n--- \"a/caf\\303\\251.txt\"\n+++ \"b/caf\\303\\251.txt\"\n@@ -1 +1 @@\n-x\n+y\n\\ No newline at end of file\n\
            diff --git a/empty b/empty\ndeleted file mode 100644\nindex e69de29..0000000\n\
            diff --git a/void b/void\nnew file mode 100644\nindex 0000000..e69de29\n\
            diff --git a/s.sh b/t.sh\nsimilarity index 100%\nrename from s.sh\nrename to t.sh\n-- \n2.40.0\n";
        let applied = ws.engine.apply_patch(patch).unwrap();
        assert!(applied.success, "{applied:?}");
        let expected = format!("new first\n{}line three\nline three and a half\n{}line 20\n", numbered(1, 2), numbered(4, 18));
        assert_eq!((ws.read("n.txt"), ws.read("caf\u{e9}.txt").as_str(), ws.read("t.sh").as_str(), ws.read("void").as_str()), (expected, "y", "a\n", ""));
        assert!(!ws.exists("empty") && !ws.exists("s.sh"));
        let info = ws.engine.find(&applied.checkpoint_id.unwrap()).unwrap();
        assert_eq!((info.description.as_str(), info.tags), ("Apply patch", Some(vec!["patch".into(), "external".into()])));

        let plain = "--- n.txt\t2026-01-01\n+++ n.txt\t2026-01-02\n@@ -1,2 +1,2 @@\n-new first\n+first\n line 1\n--- t.sh\n+++ t.sh\n@@ -1 +1 @@\n-a\n+b\n";
        assert!(ws.engine.apply_patch(plain).unwrap().success);
        assert!(ws.read("n.txt").starts_with("first\nline 1\n") && ws.read("t.sh") == "b\n");
        assert_eq!(ws.engine.apply_patch("--- t.sh\n+++ t.sh\n@@ -1 +1 @@\n-a\n+b\n").unwrap().empty, Some(true));
    }

    #[test]
    fn a_patch_that_does_not_fit_changes_nothing() {
        let ws = Workspace::new(&[("a.ts", "safe\n"), ("b.ts", "mine\n"), ("i.png", "\u{0}")]);
        ws.checkpoint("base");
        let hunk = "@@ -1,1 +1,1 @@\n-safe\n+changed\n";
        let first = format!("diff --git a/a.ts b/a.ts\n--- a/a.ts\n+++ b/a.ts\n{hunk}");
        for (rest, message) in [
            ("diff --git a/b.ts b/b.ts\n--- a/b.ts\n+++ b/b.ts\n@@ -1,1 +1,1 @@\n-theirs\n+other\n", "Conflict applying b.ts"),
            ("diff --git a/b.ts b.ts\n--- a/b.ts\n+++ /dev/null\n@@ -1,1 +0,0 @@\n-theirs\n", "Conflict applying b.ts"),
            ("diff --git b.ts b/b.ts\n--- /dev/null\n+++ b/b.ts\n@@ -0,0 +1,1 @@\n+new\n", "Conflict applying b.ts"),
            ("diff --git a/a.ts b/b.ts\nrename from a.ts\nrename to b.ts\n", "Conflict applying b.ts"),
            ("diff --git a/none.ts b/none.ts\n--- a/none.ts\n+++ b/none.ts\n@@ -1,1 +1,1 @@\n-a\n+b\n", "Conflict applying none.ts"),
            ("diff --git a/i.png b/i.png\n--- a/i.png\n+++ b/i.png\n@@ -1,1 +1,1 @@\n-a\n+b\n", "Binary or unreadable i.png"),
            ("diff --git a/../x b/../x\n--- a/../x\n+++ b/../x\n@@ -1,1 +1,1 @@\n-a\n+b\n", "Unsafe patch path ../x"),
            ("diff --git a/b.ts b/b.ts\nindex 1..2\n", "Malformed patch: missing ---/+++ headers"),
            ("diff --git a/b.ts b/b.ts\n--- a/b.ts\n+++ b/b.ts\n", "Malformed patch: missing hunk"),
            ("diff --git a/b.ts b/b.ts\n--- a/b.ts\n+++ b/b.ts\n@@ -1,2 +1,1 @@\n-mine\n", "Malformed patch: it ends within a hunk"),
            ("diff --git a/b.ts b/b.ts\n--- a/b.ts\n+++ b/b.ts\n@@ -1,1 +1,2 @@\n-mine\n-more\n", "Malformed patch: a hunk has other lines than it says"),
            ("diff --git a/i.png b/i.png\nGIT binary patch\nliteral 1\n", "A patch of binary files cannot be applied"),
        ] {
            assert_eq!(ws.engine.apply_patch(&format!("{first}{rest}")).unwrap().message.as_deref(), Some(message), "{rest}");
        }
        for (text, message) in [("this is not a patch", "Malformed patch: no diff --git or --- header"), ("--- only this", "Malformed patch: empty diff")] {
            assert_eq!(ws.engine.apply_patch(text).unwrap().message.as_deref(), Some(message));
        }
        assert_eq!((ws.read("a.ts").as_str(), ws.read("b.ts").as_str(), ws.ids().len()), ("safe\n", "mine\n", 1));
    }
}
