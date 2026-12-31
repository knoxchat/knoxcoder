// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-35, MC-36: what a replay would change, before it changes anything (`replayPreview.ts`).
//!
//! A file that the user edited since the capture is merged: the version the recipe found, the file now, and what the recipe
//! writes. When they do not fit together it is a conflict, and the caller lets the model adapt the recipe or suggests it.

use super::merge3::{Delta, MAX_DIFF_LINES, delta, merge3, unified};
use super::ports::Files;
use super::replay::{Drift, Replay, Write, clipped, drift, refusal};
use super::{Recipe, Step, StepKind, text_of};
use anyhow::Result;
use indexmap::IndexMap;
use knox_util::crypto;
use serde::Serialize;

/// Of all diffs, in the text for people.
const DIFFS_MAX: usize = 8000;

/// MC-90. The page puts localized words around it.
pub const LATENCY_NOTE: &str = "This listing is instant; Apply runs the real tool path and the recorded check, which can take seconds.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Create,
    Modify,
    Delete,
    Unchanged,
    Merge,
    Conflict,
    MissingBlob,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Modify => "modify",
            Self::Delete => "delete",
            Self::Unchanged => "unchanged",
            Self::Merge => "merge",
            Self::Conflict => "conflict",
            Self::MissingBlob => "missing_blob",
        }
    }

    /// Whether the file would change.
    pub fn changes(self) -> bool {
        !matches!(self, Self::Unchanged | Self::Conflict | Self::MissingBlob)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub path: String,
    pub action: Action,
    #[serde(flatten)]
    pub delta: Delta,
    /// Empty when nothing would change.
    pub diff: String,
    /// Why it is a conflict, or what is missing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// A file that the recipe did not write. It is only written when the user chooses it.
    pub needs_approval: bool,
}

impl Entry {
    fn still(path: &str, action: Action, reason: Option<String>) -> Self {
        Self { path: path.into(), action, delta: Delta::default(), diff: String::new(), reason, needs_approval: false }
    }

    pub(super) fn conflict(path: &str, reason: &str) -> Self {
        Self::still(path, Action::Conflict, Some(reason.into()))
    }

    /// `None` is a file that is not there.
    pub(super) fn change(path: &str, action: Action, before: Option<&str>, after: Option<&str>) -> Self {
        let (delta, diff) = (delta(before.unwrap_or_default(), after.unwrap_or_default()), unified(path, before, after, MAX_DIFF_LINES));
        Self { path: path.into(), action, delta, diff, reason: None, needs_approval: false }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub recipe_id: String,
    /// Why the recipe does not run at all; then there is nothing else.
    pub refusal: Option<String>,
    pub entries: Vec<Entry>,
    pub commands: Vec<String>,
    /// A file is not as the recipe found it, whether it could be merged or not.
    pub is_drifted: bool,
    /// What to write in place of the blobs ([`Options::writes`](super::replay::Options::writes)).
    pub writes: IndexMap<String, Write>,
}

/// What to do about the edits of the user (MC-36).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Advice {
    Exact,
    /// Replay the merged files.
    Merge,
    /// Let the model adapt the recipe.
    Adapt,
}

impl Preview {
    /// The files that cannot be written.
    pub fn conflicts(&self) -> Vec<&str> {
        self.entries.iter().filter(|entry| matches!(entry.action, Action::Conflict | Action::MissingBlob)).map(|entry| entry.path.as_str()).collect()
    }

    /// The number of files that change, and their lines.
    pub fn totals(&self) -> (usize, Delta) {
        let mut total = (0, Delta::default());
        for entry in self.entries.iter().filter(|entry| entry.action.changes()) {
            total.0 += 1;
            total.1 += entry.delta;
        }
        total
    }

    pub fn advice(&self) -> Advice {
        if !self.conflicts().is_empty() {
            Advice::Adapt
        } else if self.entries.iter().any(|entry| entry.action == Action::Merge) {
            Advice::Merge
        } else {
            Advice::Exact
        }
    }

    /// Why this must not be applied: the recipe is refused, or files are in conflict.
    pub fn obstacle(&self, recipe: &Recipe) -> Option<Replay> {
        if let Some(refusal) = &self.refusal {
            return Some(Replay::refused(recipe, refusal));
        }
        let conflicts: Vec<String> = self.conflicts().into_iter().map(str::to_owned).collect();
        (!conflicts.is_empty()).then(|| Replay::drifted(recipe, "files changed since capture and cannot be merged", conflicts))
    }

    /// A line for each file, then the diffs.
    pub fn text(&self) -> String {
        if let Some(refusal) = &self.refusal {
            return format!("Replay refused: {refusal}");
        }
        let (files, Delta { added, removed }) = self.totals();
        let mut lines = vec![LATENCY_NOTE.to_owned(), format!("{files} file(s), +{added} -{removed}")];
        for Entry { path, action, reason, needs_approval, .. } in &self.entries {
            let approval = if *needs_approval { " (needs approval)" } else { "" };
            let reason = reason.as_ref().map(|reason| format!(" ({reason})")).unwrap_or_default();
            lines.push(format!("{:<9} {path}{approval}{reason}", action.as_str()));
        }
        lines.extend(self.commands.iter().map(|command| format!("command   {command}")));
        let diffs: Vec<&str> = self.entries.iter().map(|entry| entry.diff.as_str()).filter(|diff| !diff.is_empty()).collect();
        if !diffs.is_empty() {
            lines.extend([String::new(), clipped(&diffs.join("\n\n"), DIFFS_MAX)]);
        }
        lines.join("\n")
    }
}

/// The hash and the text of a file, or nothing when it is not there.
pub(super) async fn on_disk(files: &dyn Files, path: &str) -> Result<(Option<String>, Option<String>)> {
    let hash = files.current_hash(path).await?;
    let text = if hash.is_some() { files.read_current(path).await? } else { None };
    Ok((hash, text))
}

/// `texts` replaces the contents of files by path, after [`slots::apply`](super::slots::apply).
pub async fn preview(recipe: &Recipe, texts: &IndexMap<String, String>, files: &dyn Files) -> Result<Preview> {
    let mut out = Preview { recipe_id: recipe.id.clone(), refusal: refusal(recipe, &|command| files.danger(command)), ..Preview::default() };
    if out.refusal.is_some() {
        return Ok(out);
    }
    for step in &recipe.steps {
        let entry = match step.file() {
            None => {
                out.commands.push(step.command.clone().unwrap_or_default());
                continue;
            }
            Some(path) if !files.stays_inside(path).await => Entry::conflict(path, "path leads out of the workspace"),
            Some(path) => of_file(step, path, texts.get(path), files, &mut out).await?,
        };
        out.entries.push(entry);
    }
    Ok(out)
}

async fn of_file(step: &Step, path: &str, text: Option<&String>, files: &dyn Files, out: &mut Preview) -> Result<Entry> {
    let (hash, current) = on_disk(files, path).await?;
    // A text with filled slots is not the one of the blob.
    let result_hash = text.map(crypto::sha256_hex).or_else(|| step.blob_hash.clone());
    let state = drift(step, result_hash.as_deref(), hash.as_deref());
    out.is_drifted |= state == Drift::Drifted;
    if step.kind == StepKind::DeleteFile {
        return Ok(match state {
            Drift::Applied => Entry::still(path, Action::Unchanged, None),
            Drift::Clean => Entry::change(path, Action::Delete, current.as_deref(), None),
            Drift::Drifted => Entry::conflict(path, "file changed since capture"),
        });
    }
    let result = match text {
        Some(text) => text.clone(),
        None => match files.read_blob(step.blob_hash.as_deref().unwrap_or_default()).await? {
            Some(bytes) => text_of(bytes),
            None => return Ok(Entry::still(path, Action::MissingBlob, Some("saved bytes are no longer available".into()))),
        },
    };
    if text.is_some() && state != Drift::Drifted {
        out.writes.insert(path.into(), Write { text: result.clone(), over: hash.clone() });
    }
    let (action, result) = match state {
        Drift::Applied => return Ok(Entry::still(path, Action::Unchanged, None)),
        Drift::Clean => (if current.is_none() { Action::Create } else { Action::Modify }, result),
        Drift::Drifted => {
            let base = match step.base_blob_hash.as_deref().filter(|hash| !hash.is_empty()) {
                Some(hash) => files.read_blob(hash).await?.map(text_of),
                None => None,
            };
            let (Some(base), Some(current)) = (base, current.as_deref()) else {
                return Ok(Entry::conflict(path, "cannot merge: no base version or file missing"));
            };
            let merged = match merge3(&base, current, &result) {
                Ok(merged) => merged,
                Err(conflict) => return Ok(Entry::conflict(path, &conflict.to_string())),
            };
            out.writes.insert(path.into(), Write { text: merged.clone(), over: hash });
            (Action::Merge, merged)
        }
    };
    Ok(Entry::change(path, action, current.as_deref(), Some(&result)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::replay::{Options, Outcome, replay_exact};
    use crate::recipes::tests::{Folder, recipe};
    use crate::recipes::{Slot, SlotKind, Status, slots};

    const BASE: &str = "l1\nl2\nl3\nl4\nl5";
    const RESULT: &str = "l1\nl2\nl3\nl4\nl5\nl6";

    fn add_l6() -> Recipe {
        Recipe { steps: vec![Folder::step("src/a.ts", Some(BASE), RESULT)], ..recipe("add l6") }
    }

    fn folder(text: &str) -> Folder {
        Folder::of(&[("src/a.ts", text)]).with_blobs(&[BASE, RESULT])
    }

    async fn show(recipe: &Recipe, folder: &Folder) -> Preview {
        preview(recipe, &IndexMap::new(), folder).await.unwrap()
    }

    #[tokio::test]
    async fn a_clean_replay_shows_its_diff() {
        let shown = show(&add_l6(), &folder(BASE)).await;
        assert_eq!((shown.entries[0].action, shown.entries[0].delta), (Action::Modify, Delta { added: 1, removed: 0 }));
        assert_eq!((shown.is_drifted, shown.advice(), shown.writes.len()), (false, Advice::Exact, 0));
        let text = shown.text();
        assert!(text.starts_with(&format!("{LATENCY_NOTE}\n1 file(s), +1 -0\nmodify    src/a.ts\n\n--- a/src/a.ts\n")) && text.ends_with("+l6"), "{text}");
    }

    #[tokio::test]
    async fn an_applied_recipe_changes_nothing() {
        let shown = show(&add_l6(), &folder(RESULT)).await;
        assert_eq!((shown.entries[0].action, shown.totals().0), (Action::Unchanged, 0));
    }

    #[tokio::test]
    async fn an_edit_elsewhere_is_merged() {
        let folder = folder(&BASE.replace("l1", "USER"));
        let shown = show(&add_l6(), &folder).await;
        assert_eq!((shown.entries[0].action, shown.advice(), shown.is_drifted), (Action::Merge, Advice::Merge, true));
        let options = Options { writes: shown.writes, ..Options::default() };
        assert_eq!(replay_exact(&add_l6(), &options, &folder).await.unwrap().outcome, Outcome::Applied);
        assert_eq!(folder.text("src/a.ts").as_deref(), Some("USER\nl2\nl3\nl4\nl5\nl6"));
        // An edit after the preview is not lost.
        folder.put("src/a.ts", "LATER");
        assert_eq!(replay_exact(&add_l6(), &options, &folder).await.unwrap().outcome, Outcome::Drifted);
        assert_eq!(folder.text("src/a.ts").as_deref(), Some("LATER"));
    }

    #[tokio::test]
    async fn an_edit_at_the_same_place_is_a_conflict() {
        let folder = folder(&format!("{BASE}\nUSER TAIL"));
        let shown = show(&add_l6(), &folder).await;
        assert_eq!((shown.entries[0].action, shown.advice(), shown.conflicts()), (Action::Conflict, Advice::Adapt, vec!["src/a.ts"]));
        let stop = shown.obstacle(&add_l6()).unwrap();
        assert_eq!((stop.outcome, stop.reason.as_deref()), (Outcome::Drifted, Some("files changed since capture and cannot be merged: src/a.ts")));
        assert_eq!(replay_exact(&add_l6(), &Options::default(), &folder).await.unwrap().outcome, Outcome::Drifted);
    }

    #[tokio::test]
    async fn a_refused_recipe_has_no_preview() {
        let shown = show(&Recipe { status: Status::Candidate, ..add_l6() }, &folder(BASE)).await;
        assert_eq!(shown.text(), "Replay refused: recipe is candidate, not verified");
        assert_eq!(shown.obstacle(&add_l6()).unwrap().outcome, Outcome::Refused);
        let linked = show(&add_l6(), &folder(BASE).linked("src/a.ts")).await;
        assert_eq!(linked.entries[0].reason.as_deref(), Some("path leads out of the workspace"));
        let gone = show(&add_l6(), &Folder::of(&[("src/a.ts", BASE)])).await;
        assert_eq!((gone.entries[0].action, gone.conflicts().len()), (Action::MissingBlob, 1));
    }

    #[tokio::test]
    async fn filled_slots_are_shown_and_merged_like_a_blob() {
        const BEFORE: &str = "{\n  \"name\": \"app\",\n  \"private\": true,\n  \"dependencies\": {\n  }\n}\n";
        let with = |text: &str, package: &str| text.replace("ies\": {\n", &format!("ies\": {{\n    \"{package}\": \"*\"\n"));
        let slot = Slot { name: "packageName".into(), kind: SlotKind::Package, examples: vec!["lodash".into()], ..Slot::default() };
        let recipe = Recipe { slots: vec![slot], steps: vec![Folder::step("package.json", Some(BEFORE), &with(BEFORE, "lodash"))], ..recipe("install lodash") };
        // The user has renamed the project since.
        let now = BEFORE.replace("app", "shop");
        let folder = Folder::of(&[("package.json", &now)]).with_blobs(&[BEFORE, &with(BEFORE, "lodash")]);
        let contents = IndexMap::from([("package.json".into(), with(BEFORE, "lodash"))]);
        let filled = slots::apply(&recipe, &IndexMap::from([("packageName".into(), "zod".into())]), &contents).unwrap();
        let shown = preview(&filled.recipe, &filled.texts, &folder).await.unwrap();
        assert_eq!(shown.entries[0].action, Action::Merge);
        assert!(shown.text().contains("\"zod\"") && !shown.text().contains("lodash"));
        let done = replay_exact(&filled.recipe, &Options { writes: shown.writes, ..Options::default() }, &folder).await.unwrap();
        assert_eq!(done.outcome, Outcome::Applied);
        assert_eq!(folder.text("package.json").unwrap(), with(&now, "zod"));
    }
}
