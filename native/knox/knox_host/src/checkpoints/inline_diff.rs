// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What changed in the open documents since a checkpoint, in the text (CP-29, `InlineDiffDecorator.ts`): colours, signs in
//! the margin, hovers, lenses, and commands that bring lines back.

use super::{Checkpoints, LOG, file_path};
use crate::Window;
use crate::editor::{Marks, Provider, Sign};
use crate::language::text_of_uri;
use anyhow::Result;
use knox_checkpoints::TEXTS;
use knox_checkpoints::engine::diff::FileText;
use knox_checkpoints::inline_diff::{InlineChange, LineChange, changed_lines};
use knox_checkpoints::settings::InlineDiffSettings;
use knox_types::{Position, Range, ToastType};
use knox_util::js;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::task::{AbortHandle, spawn_blocking};

const ENABLED: &str = "knox.checkpoints.inlineDiff.enabled";
const ENABLED_KEY: &str = "knoxCheckpointInlineDiffEnabled";
const LINES_KEY: &str = "knoxCheckpointDiffLines";
/// How long the text must rest before it is compared again. 2.x compared the whole text at every key.
const REST: Duration = Duration::from_millis(150);
const LINE_END: u32 = 1 << 30;

/// The marks of added, removed and changed lines: the name, the colour and the sign.
const LINES: [(&str, &str, Sign); 3] = [
    ("knox-diff-added", "34, 197, 94", Sign { color: 0x22_c55e, across: 4., down: 4. }),
    ("knox-diff-removed", "239, 68, 68", Sign { color: 0xef_4444, across: 4., down: 0. }),
    ("knox-diff-modified", "59, 130, 246", Sign { color: 0x3b_82f6, across: 4., down: 6. }),
];
const WORDS: &str = "knox-diff-words";
const KINDS: &[&str] = &[LINES[0].0, LINES[1].0, LINES[2].0, WORDS];

/// A document next to the checkpoint.
#[derive(Clone, Debug, Default)]
struct Compared {
    path: String,
    changes: Arc<Vec<InlineChange>>,
    /// How many lines the document has.
    lines: usize,
}

#[derive(Default)]
struct State {
    /// `None` while nothing is compared.
    checkpoint: Option<String>,
    /// By the URI of the document.
    compared: HashMap<String, Compared>,
    /// The texts at the checkpoint, `None` where it does not have the file.
    originals: HashMap<String, Option<Arc<String>>>,
    /// Comparisons that wait until the text rests.
    waiting: HashMap<String, AbortHandle>,
}

#[derive(Default)]
pub struct InlineDiff {
    state: Mutex<State>,
    /// The provider of the lenses, once there is one.
    lenses: tokio::sync::Mutex<Option<u64>>,
    /// The commands write the setting, which must not call them again.
    saving: AtomicBool,
}

impl InlineDiff {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn checkpoint(&self) -> Option<String> {
        self.state().checkpoint.clone()
    }

    fn compared(&self, uri: &str) -> Compared {
        self.state().compared.get(uri).cloned().unwrap_or_default()
    }
}

impl Compared {
    /// The line where a change is shown: one behind the end is on the last line.
    fn shown_at(&self, change: &InlineChange) -> usize {
        change.line.min(self.lines.saturating_sub(1))
    }

    /// The first change of each line that shows any, both counted from 0.
    fn targets(&self) -> BTreeMap<usize, usize> {
        let mut targets = BTreeMap::new();
        for change in &*self.changes {
            targets.entry(self.shown_at(change)).or_insert(change.line);
        }
        targets
    }

    fn marks(&self, text: &str, settings: &InlineDiffSettings) -> Vec<Marks> {
        let lines: Vec<&str> = text.split('\n').collect();
        let (mut ranges, mut words) = (<[Vec<Value>; 3]>::default(), Vec::new());
        for change in &*self.changes {
            let (line, current) = (self.shown_at(change) + 1, lines.get(change.line).copied().unwrap_or_default());
            let mut mark = json!({ "range": { "startLineNumber": line, "startColumn": 1, "endLineNumber": line, "endColumn": LINE_END } });
            if settings.show_hover_previews {
                mark["hoverMessage"] = json!({ "value": hover(change, current), "isTrusted": true, "supportHtml": true });
            }
            let kind = match &change.change {
                LineChange::Added => 0,
                LineChange::Removed { .. } => 1,
                LineChange::Modified { words: new, .. } => {
                    let column = |byte: usize| js::len(&current[..byte]) + 1;
                    words.extend(new.iter().map(|word| {
                        json!({ "range": { "startLineNumber": line, "startColumn": column(word.start), "endLineNumber": line, "endColumn": column(word.end) } })
                    }));
                    2
                }
            };
            ranges[kind].push(mark);
        }
        let mut marks: Vec<Marks> = LINES.into_iter().zip(ranges).map(|((kind, color, sign), ranges)| {
            let style = json!({ "isWholeLine": true, "backgroundColor": format!("rgba({color}, 0.15)"), "overviewRulerColor": format!("rgb({color})"), "overviewRulerLane": 1 });
            let style = if settings.show_line_decorations { style } else { json!({}) };
            let ranges = if settings.show_line_decorations || settings.show_gutter_icons || settings.show_hover_previews { ranges } else { Vec::new() };
            Marks { kind, style, sign: settings.show_gutter_icons.then_some(sign), ranges: ranges.into() }
        }).collect();
        let words = if settings.highlight_word_changes { words } else { Vec::new() };
        marks.push(Marks {
            kind: WORDS,
            style: json!({ "backgroundColor": "rgba(34, 197, 94, 0.35)", "borderRadius": "2px" }),
            sign: None,
            ranges: words.into(),
        });
        marks
    }

    fn lenses(&self, checkpoint: &str, uri: &str) -> Vec<Value> {
        let lens = |line: usize, title: String, id: &str, arguments: Value| {
            let range = json!({ "startLineNumber": line + 1, "startColumn": 1, "endLineNumber": line + 1, "endColumn": 1 });
            json!({ "range": range, "command": { "id": id, "title": title, "arguments": arguments } })
        };
        if self.changes.is_empty() {
            return Vec::new();
        }
        let counts = [
            ('+', (|change| matches!(change, LineChange::Added)) as fn(&LineChange) -> bool),
            ('-', |change| matches!(change, LineChange::Removed { .. })),
            ('~', |change| matches!(change, LineChange::Modified { .. })),
        ];
        let counts = counts.map(|(sign, is)| (sign, self.changes.iter().filter(|change| is(&change.change)).count()));
        let summary = counts.iter().filter(|(_, count)| *count > 0).map(|(sign, count)| format!("{sign}{count}")).collect::<Vec<_>>().join(" ");
        let top = [
            lens(0, format!("📊 Checkpoint diff: {summary} lines"), "knox.checkpoints.viewFileDiff", json!([checkpoint, self.path])),
            lens(0, "✖ Hide diff".into(), "knox.checkpoints.hideDiff", json!([])),
        ];
        let blocks = blocks(&self.changes).into_iter().map(|(start, end)| {
            let count = end - start + 1;
            let title = format!("↩ Restore block ({count} line{})", if count > 1 { "s" } else { "" });
            lens(start, title, "knox.checkpoints.restoreBlock", json!([uri, start, end]))
        });
        top.into_iter().chain(blocks).collect()
    }
}

/// The first and the last line of the changes that are next to each other, or have one line between.
fn blocks(changes: &[InlineChange]) -> Vec<(usize, usize)> {
    let mut blocks: Vec<(usize, usize)> = Vec::new();
    for change in changes {
        match blocks.last_mut() {
            Some((_, end)) if change.line <= *end + 2 => *end = change.line,
            _ => blocks.push((change.line, change.line)),
        }
    }
    blocks
}

fn hover(change: &InlineChange, current: &str) -> String {
    let current = current.trim_end_matches('\r');
    let what = match &change.change {
        LineChange::Added => format!("**Added line**\n\n```\n{current}\n```"),
        LineChange::Removed { original } => format!("**Removed line** (was:)\n\n```diff\n- {original}\n```"),
        LineChange::Modified { original, .. } => {
            format!("**Modified line**\n\nOriginal:\n```diff\n- {original}\n```\n\nCurrent:\n```diff\n+ {current}\n```")
        }
    };
    let line = js::encode_uri_component(&json!({ "lineNumber": change.line }).to_string());
    format!("{what}\n\n---\n[Restore line](command:knox.checkpoints.restoreLine?{line}) | [View full diff](command:knox.checkpoints.viewFileDiff)")
}

/// The edits that take back `changes`, which are in order. The ranges are those of `text`.
fn edits(text: &str, changes: &[InlineChange]) -> Vec<(Range, String)> {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = text.split('\n').map(|line| line.trim_end_matches('\r')).collect();
    let last = lines.len() - 1;
    let at = |line: usize, character: usize| Position { line: line as u32, character: character as u32 };
    let end_of = |line: usize| at(line, js::len(lines[line]));
    let mut edits: Vec<(Range, String)> = Vec::new();
    let mut rest = changes;
    while let Some(change) = rest.first() {
        let line = change.line;
        // Added lines in a row, and those that were removed at one place, are one edit.
        let count = match &change.change {
            LineChange::Modified { .. } => 1,
            LineChange::Added => (0..).zip(rest).take_while(|(at, next)| matches!(next.change, LineChange::Added) && next.line == line + at).count(),
            LineChange::Removed { .. } => rest.iter().take_while(|next| matches!(next.change, LineChange::Removed { .. }) && next.line == line).count(),
        };
        let (own, others) = rest.split_at(count);
        rest = others;
        let originals = own.iter().filter_map(|change| match &change.change {
            LineChange::Added => None,
            LineChange::Removed { original } | LineChange::Modified { original, .. } => Some(original.trim_end_matches('\r')),
        });
        let originals = originals.collect::<Vec<_>>().join(eol);
        let edit = match &change.change {
            // With the break after them; at the end of the text with the one before.
            LineChange::Added if line + count <= last => (at(line, 0), at(line + count, 0), String::new()),
            LineChange::Added => (if line > 0 { end_of(line - 1) } else { at(0, 0) }, end_of(last), String::new()),
            LineChange::Modified { .. } => (at(line, 0), end_of(line.min(last)), originals),
            LineChange::Removed { .. } if lines == [""] => (at(0, 0), at(0, 0), originals),
            LineChange::Removed { .. } if line > last => (end_of(last), end_of(last), format!("{eol}{originals}")),
            LineChange::Removed { .. } => (at(line, 0), at(line, 0), format!("{originals}{eol}")),
        };
        edits.push((Range { start: edit.0, end: edit.1 }, edit.2));
    }
    edits
}

impl Checkpoints {
    /// The text of a document at the checkpoint that is compared with.
    async fn original(&self, checkpoint: &str, uri: &str) -> Result<Option<(Arc<String>, String)>> {
        let Some((folder, path)) = file_path(uri).and_then(|path| self.locate(&path)) else { return Ok(None) };
        // 2.x looked for the file of any folder at the checkpoint of the active one.
        if !self.manager.folder_of(checkpoint).is_some_and(|own| Arc::ptr_eq(&own, &folder)) {
            return Ok(None);
        }
        let known = self.inline_diff.state().originals.get(uri).cloned();
        let original = match known {
            Some(original) => original,
            None => {
                let (id, file) = (checkpoint.to_owned(), path.clone());
                let original = match folder.read(move |engine| engine.file_at(&id, &file)).await?? {
                    FileText::Text(text) => Some(Arc::new(text)),
                    FileText::NoCheckpoint | FileText::Missing | FileText::Binary => None,
                };
                let mut state = self.inline_diff.state();
                if state.checkpoint.as_deref() == Some(checkpoint) {
                    state.originals.insert(uri.to_owned(), original.clone());
                }
                original
            }
        };
        Ok(original.map(|original| (original, path)))
    }
}

impl Window {
    /// Compares the documents with a checkpoint from now on. `by_user`: keeps it in the settings and says so.
    pub(crate) async fn show_inline_diff(self: &Arc<Self>, checkpoint: &str, by_user: bool) -> Result<()> {
        let checkpoints = &self.checkpoints;
        let has_files = checkpoints.manager.read_at(checkpoint, |engine, id| Ok(engine.state_at(id)?.is_some_and(|tree| !tree.is_empty())));
        if !has_files.await? {
            return self.editor.notify(ToastType::Warning, &TEXTS.t("checkpoint.diff.noSnapshots"), &[]).await.map(drop);
        }
        {
            let mut state = checkpoints.inline_diff.state();
            state.waiting.drain().for_each(|(_, task)| task.abort());
            *state = State { checkpoint: Some(checkpoint.to_owned()), ..State::default() };
        }
        self.editor.follow_edits(true);
        self.provide_diff_lenses().await?;
        self.refresh_shown_diffs().await?;
        if by_user {
            self.save_inline_diff(true).await?;
            let text = TEXTS.t_with("checkpoint.diff.showingDiff", &[("id", &js::truncate(checkpoint, 8))]);
            self.editor.notify(ToastType::Info, &text, &[]).await?;
        }
        Ok(())
    }

    pub(crate) async fn hide_inline_diff(self: &Arc<Self>, by_user: bool) -> Result<()> {
        let inline_diff = &self.checkpoints.inline_diff;
        let before = std::mem::take(&mut *inline_diff.state());
        before.waiting.into_values().for_each(|task| task.abort());
        if before.checkpoint.is_some() {
            self.editor.follow_edits(false);
            self.editor.clear_marks(KINDS).await?;
            if let Some(handle) = inline_diff.lenses.lock().await.take() {
                self.editor.remove_provider(handle).await?;
            }
            self.set_diff_context(&Compared::default()).await?;
        }
        if by_user { self.save_inline_diff(false).await } else { Ok(()) }
    }

    async fn save_inline_diff(&self, enabled: bool) -> Result<()> {
        let saving = &self.checkpoints.inline_diff.saving;
        saving.store(true, Ordering::Relaxed);
        let saved = self.editor.set_setting(ENABLED, Some(json!(enabled))).await;
        saving.store(false, Ordering::Relaxed);
        saved
    }

    /// The user changed `knox.checkpoints.inlineDiff`, or the window opened.
    pub(super) async fn inline_diff_setting_changed(self: &Arc<Self>) {
        let checkpoints = &self.checkpoints;
        if checkpoints.inline_diff.saving.load(Ordering::Relaxed) {
            return;
        }
        let shown = checkpoints.inline_diff.checkpoint();
        let changed = match (InlineDiffSettings::read(&*checkpoints.host).enabled, shown) {
            (false, None) => Ok(()),
            (false, Some(_)) => self.hide_inline_diff(false).await,
            // The other settings say what is shown.
            (true, Some(_)) => {
                async {
                    self.provide_diff_lenses().await?;
                    self.refresh_shown_diffs().await
                }
                .await
            }
            (true, None) => match checkpoints.history().first() {
                Some(latest) => self.show_inline_diff(&latest.id, false).await,
                None => Ok(()),
            },
        };
        if let Err(error) = changed {
            LOG.warn(format!("Cannot compare the open files with the checkpoint: {error:#}"));
        }
    }

    async fn refresh_shown_diffs(self: &Arc<Self>) -> Result<()> {
        for uri in self.editor.visible_documents().await? {
            self.compare(&uri).await?;
        }
        Ok(())
    }

    /// A document became active.
    pub(super) async fn refresh_inline_diff(self: &Arc<Self>, uri: &str) {
        if self.checkpoints.inline_diff.checkpoint().is_some()
            && let Err(error) = self.compare(uri).await
        {
            LOG.warn(format!("Cannot compare {uri} with the checkpoint: {error:#}"));
        }
    }

    /// Compares a document again when its text rests.
    pub(super) fn inline_diff_later(self: &Arc<Self>, uri: String) {
        let mut state = self.checkpoints.inline_diff.state();
        if state.checkpoint.is_none() {
            return;
        }
        let (window, document) = (Arc::downgrade(self), uri.clone());
        let task = crate::runtime().spawn(async move {
            tokio::time::sleep(REST).await;
            if let Some(window) = window.upgrade() {
                window.refresh_inline_diff(&document).await;
            }
        });
        if let Some(before) = state.waiting.insert(uri, task.abort_handle()) {
            before.abort();
        }
    }

    async fn compare(self: &Arc<Self>, uri: &str) -> Result<()> {
        let checkpoints = &self.checkpoints;
        let Some(checkpoint) = checkpoints.inline_diff.checkpoint() else { return Ok(()) };
        let original = checkpoints.original(&checkpoint, uri).await?;
        let text = self.editor.document_text(uri).await?;
        let Some(((original, path), text)) = original.zip(text) else {
            // A file that the checkpoint does not have shows nothing.
            if checkpoints.inline_diff.state().compared.remove(uri).is_some() {
                self.mark_changes(uri, &Compared::default(), "").await?;
            }
            return self.set_active_diff_context().await;
        };
        let compare = move || {
            let changes = Arc::new(changed_lines(&original, &text));
            (Compared { path, changes, lines: text.split('\n').count() }, text)
        };
        let (compared, text) = spawn_blocking(compare).await?;
        {
            let mut state = checkpoints.inline_diff.state();
            // The user can have hidden it meanwhile, or chosen another checkpoint.
            if state.checkpoint.as_ref() != Some(&checkpoint) {
                return Ok(());
            }
            state.compared.insert(uri.to_owned(), compared.clone());
        }
        self.mark_changes(uri, &compared, &text).await?;
        self.set_active_diff_context().await
    }

    async fn mark_changes(&self, uri: &str, compared: &Compared, text: &str) -> Result<()> {
        let settings = InlineDiffSettings::read(&*self.checkpoints.host);
        self.editor.mark(uri, compared.marks(text, &settings)).await?;
        let lenses = *self.checkpoints.inline_diff.lenses.lock().await;
        match lenses {
            Some(handle) => self.editor.code_lenses_changed(handle).await,
            None => Ok(()),
        }
    }

    async fn set_active_diff_context(&self) -> Result<()> {
        let active = self.editor.selection().await?.map(|selection| self.checkpoints.inline_diff.compared(&selection.uri));
        self.set_diff_context(&active.unwrap_or_default()).await
    }

    /// The context keys for menus and keybindings: whether the active document has changes, and on which lines, from 1.
    async fn set_diff_context(&self, active: &Compared) -> Result<()> {
        let lines: Vec<usize> = active.targets().into_keys().map(|line| line + 1).collect();
        self.editor.run_command("_setContext", vec![json!(ENABLED_KEY), json!(!lines.is_empty())]).await?;
        self.editor.run_command("_setContext", vec![json!(LINES_KEY), json!(lines)]).await.map(drop)
    }

    /// Adds the lenses above the text and above each block of changes, or takes them away, as the settings say.
    async fn provide_diff_lenses(self: &Arc<Self>) -> Result<()> {
        let wanted = InlineDiffSettings::read(&*self.checkpoints.host).show_code_lens;
        let mut lenses = self.checkpoints.inline_diff.lenses.lock().await;
        if !wanted {
            return match lenses.take() {
                Some(handle) => self.editor.remove_provider(handle).await,
                None => Ok(()),
            };
        }
        if lenses.is_some() {
            return Ok(());
        }
        let window = Arc::downgrade(self);
        let answer = move |method: &'static str, args: Vec<Value>| {
            let window = window.upgrade();
            Box::pin(async move {
                let uri = &text_of_uri(args.get(1).unwrap_or(&Value::Null));
                let shown = window.filter(|_| method == "$provideCodeLenses").and_then(|window| {
                    let inline_diff = &window.checkpoints.inline_diff;
                    Some(inline_diff.compared(uri).lenses(&inline_diff.checkpoint()?, uri))
                });
                Ok(json!({ "cacheId": 0, "lenses": shown.unwrap_or_default() }))
            }) as _
        };
        let args = vec![json!([{ "scheme": "file" }]), Value::Null];
        let provider = Provider { method: "$registerCodeLensSupport", args, follows_problems: false, answer: Arc::new(answer) };
        *lenses = Some(self.editor.add_provider(provider).await?);
        Ok(())
    }

    /// Brings back what the checkpoint has at a line of the margin, which counts from 1.
    pub(crate) async fn restore_line_of_margin(self: &Arc<Self>, uri: &str, line: usize) -> Result<()> {
        let shown = line.saturating_sub(1);
        let target = self.checkpoints.inline_diff.compared(uri).targets().get(&shown).copied().unwrap_or(shown);
        self.restore_line(uri, target).await
    }

    /// Takes back the first change at a line, counted from 0.
    pub(crate) async fn restore_line(self: &Arc<Self>, uri: &str, line: usize) -> Result<()> {
        self.take_back(uri, move |changes| changes.into_iter().find(|change| change.line == line).into_iter().collect()).await
    }

    /// Takes back the changes from line `start` to `end`, counted from 0, as one step of the undo history.
    ///
    /// 2.x restored them line by line with the numbers from before the first edit, so it hit wrong lines.
    pub(crate) async fn restore_block(self: &Arc<Self>, uri: &str, start: usize, end: usize) -> Result<()> {
        self.take_back(uri, move |mut changes| {
            changes.retain(|change| (start..=end).contains(&change.line));
            changes
        })
        .await
    }

    async fn take_back(self: &Arc<Self>, uri: &str, choose: impl FnOnce(Vec<InlineChange>) -> Vec<InlineChange> + Send + 'static) -> Result<()> {
        let checkpoints = &self.checkpoints;
        let (Some(checkpoint), Some(text)) = (checkpoints.inline_diff.checkpoint(), self.editor.document_text(uri).await?) else {
            return self.editor.notify(ToastType::Warning, &TEXTS.t("checkpoint.diff.noOriginalContent"), &[]).await.map(drop);
        };
        let edits = match checkpoints.original(&checkpoint, uri).await? {
            // The marks may be older than the text.
            Some((original, _)) => spawn_blocking(move || edits(&text, &choose(changed_lines(&original, &text)))).await?,
            None => Vec::new(),
        };
        if edits.is_empty() {
            return self.editor.notify(ToastType::Warning, &TEXTS.t("checkpoint.diff.noOriginalContent"), &[]).await.map(drop);
        }
        if !self.editor.edit_document(uri, edits).await? {
            let text = TEXTS.t_with("checkpoint.failedRestore", &[("error", &"edit rejected")]);
            return self.editor.notify(ToastType::Warning, &text, &[]).await.map(drop);
        }
        self.compare(uri).await?;
        self.editor.notify(ToastType::Info, &TEXTS.t("checkpoint.diff.lineRestored"), &[]).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compared(original: &str, text: &str) -> Compared {
        Compared { path: "a.ts".into(), changes: Arc::new(changed_lines(original, text)), lines: text.split('\n').count() }
    }

    fn apply(text: &str, edits: Vec<(Range, String)>) -> String {
        let offset = |position: Position| {
            let line: usize = text.split('\n').take(position.line as usize).map(|line| line.len() + 1).sum();
            line + position.character as usize
        };
        let mut result = text.to_owned();
        for (range, new) in edits.into_iter().rev() {
            result.replace_range(offset(range.start)..offset(range.end), &new);
        }
        result
    }

    #[test]
    fn taking_back_every_change_gives_the_original() {
        for (original, text) in [
            ("a\nb\nc\n", "a\nx\nc\n"),
            ("a\nb\nc\n", "a\nc\n"),
            ("a\nb\nc", "a"),
            ("a", "a\nb\nc"),
            ("a\nb", ""),
            ("a\nb\nc\nd\n", "x\na\nc\ny\nz\nd\n"),
            ("a\nb\nc", "x\ny\nz\nw"),
            ("a\r\nb\r\nc\r\n", "a\r\nc\r\n"),
            ("a\r\nb\r\nc", "a\r\nB\r\nc"),
        ] {
            assert_eq!(apply(text, edits(text, &changed_lines(original, text))), original, "{text:?}");
        }
        // Only what a text without a break at its end cannot show stays.
        assert_eq!(apply("x", edits("x", &changed_lines("", "x"))), "");
    }

    #[test]
    fn one_line_is_taken_back_alone() {
        let changes = changed_lines("one\ntwo\nthree\nfour\n", "one\nfour\n");
        assert_eq!(changes.len(), 2);
        assert_eq!(apply("one\nfour\n", edits("one\nfour\n", &changes[..1])), "one\ntwo\nfour\n");
    }

    #[test]
    fn lenses_count_the_changes_and_restore_each_block() {
        let compared = compared("a\nb\nc\nd\ne\nf\ng\nh\n", "a\nB\nc\nD\ne\nf\ng\nh\nnew\n");
        let lenses = compared.lenses("cp_1", "file:///a.ts");
        let title = |at: usize| lenses[at]["command"]["title"].as_str().unwrap().to_owned();
        assert_eq!([0, 1, 2, 3].map(title), ["📊 Checkpoint diff: +1 ~2 lines", "✖ Hide diff", "↩ Restore block (3 lines)", "↩ Restore block (1 line)"]);
        assert_eq!(lenses[0]["command"]["arguments"], json!(["cp_1", "a.ts"]));
        assert_eq!(lenses[2]["command"]["arguments"], json!(["file:///a.ts", 1, 3]));
        assert_eq!((&lenses[2]["range"]["startLineNumber"], &lenses[3]["range"]["startLineNumber"]), (&json!(2), &json!(9)));
        assert!(Compared::default().lenses("cp_1", "file:///a.ts").is_empty());
    }

    #[test]
    fn marks_follow_the_settings_and_stay_in_the_text() {
        // The last line was removed, so its mark is on the line that is the last now.
        let text = "let ä = one;\nlast";
        let compared = compared("let ä = two;\nlast\ngone", text);
        assert_eq!(compared.targets(), [(0, 0), (1, 2)].into());
        let settings = InlineDiffSettings::default();
        let marks = compared.marks(text, &settings);
        let count = |marks: &[Marks]| marks.iter().map(|marks| marks.ranges.as_array().unwrap().len()).collect::<Vec<_>>();
        assert_eq!((count(&marks), marks.iter().filter(|marks| marks.sign.is_some()).count()), (vec![0, 1, 1, 1], 3));
        assert_eq!(marks[1].ranges[0]["range"]["startLineNumber"], 2);
        assert_eq!(marks[3].ranges[0]["range"], json!({ "startLineNumber": 1, "startColumn": 9, "endLineNumber": 1, "endColumn": 12 }));
        let hover = marks[2].ranges[0]["hoverMessage"]["value"].as_str().unwrap();
        let start = "**Modified line**\n\nOriginal:\n```diff\n- let ä = two;\n```\n\nCurrent:\n```diff\n+ let ä = one;\n```\n\n---\n";
        assert_eq!(
            hover.strip_prefix(start).unwrap(),
            "[Restore line](command:knox.checkpoints.restoreLine?%7B%22lineNumber%22%3A0%7D) | [View full diff](command:knox.checkpoints.viewFileDiff)"
        );
        let plain = InlineDiffSettings { show_gutter_icons: false, show_hover_previews: false, highlight_word_changes: false, ..settings };
        let marks = compared.marks(text, &plain);
        assert_eq!((count(&marks), marks.iter().all(|marks| marks.sign.is_none())), (vec![0, 1, 1, 0], true));
        assert!(marks[2].ranges[0].get("hoverMessage").is_none());
        let nothing = InlineDiffSettings { show_line_decorations: false, ..plain };
        assert_eq!(count(&compared.marks(text, &nothing)), [0, 0, 0, 0]);
    }
}
