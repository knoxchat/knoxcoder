// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-32: a verified recipe for a task that is close, but not the same (`adapt.ts`).
//!
//! The model is called once. It sees the files of the recipe and the new request, and answers with a small patch against
//! them. The patch is applied in memory, merged with the edits of the user, and replayed like any recipe, with checkpoint,
//! check and restore. A patch that deletes, renames, touches a secret file or does not fit is refused. Files that the recipe
//! did not write are only written when the user chooses them (P4.3).

use super::merge3::merge3;
use super::ports::Files;
use super::preview::{self, Action, Entry, Preview, on_disk};
use super::replay::{Write, refusal};
use super::{Recipe, StepKind, paths, text_of};
use anyhow::{Context as _, Result, bail};
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_util::js;
use knox_util::redact::{is_sensitive_secret_file, redact_secrets};
use std::fmt::Write as _;

/// Characters of all files together that the model is sent. A larger recipe is left to the model as a whole.
pub const MAX_CHARS: usize = 24_000;

/// One operation of a patch in the format of the `apply_patch` tool.
pub enum PatchOp {
    Add {
        path: String,
        content: String,
    },
    Delete {
        path: String,
    },
    /// `edit` applies the hunks to a text, or says why they do not fit.
    Update {
        path: String,
        moves: bool,
        edit: Box<dyn Fn(&str) -> Result<String> + Send + Sync>,
    },
}

/// The model, and the patch format of the tools.
#[async_trait]
pub trait Adapter: Send + Sync {
    /// One call: a prompt, and the text that comes back.
    async fn complete(&self, prompt: &str) -> Result<String>;
    /// `parseApplyPatch`.
    fn parse_patch(&self, reply: &str) -> Result<Vec<PatchOp>>;
}

/// What the model made of a recipe. Nothing is written yet.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// The files of the recipe that change.
    pub writes: IndexMap<String, Write>,
    /// Files that the recipe did not write.
    pub extra: IndexMap<String, Write>,
    pub prompt: String,
    pub reply: String,
}

pub fn prompt(request: &str, recipe: &Recipe, saved: &IndexMap<String, String>) -> Result<String> {
    let title = if recipe.title.is_empty() { &recipe.intent_text } else { &recipe.title };
    let mut out = format!(
        "You are adapting a verified piece of work to a new request.\nNew request: {}\nThe saved version (title {}) wrote the files below.\n",
        js::stringify(&redact_secrets(request))?,
        js::stringify(&redact_secrets(title))?
    );
    out.push_str(
        "Answer with ONLY a patch in this format, changing as little as possible, and nothing else:\n*** Begin Patch\n\
         *** Update File: <one of the paths below>\n@@\n <unchanged context line>\n-<old line>\n+<new line>\n*** End Patch\n\
         Rules: only update the files listed; no new files, renames or deletes; context lines must match the saved file exactly.\n\
         If the saved version already satisfies the request, answer with exactly: NO_CHANGES\n",
    );
    for (path, text) in saved {
        write!(out, "\n### {path}\n```\n{}\n```", redact_secrets(text))?;
    }
    Ok(out)
}

/// Asks the model. The error says why the recipe cannot be adapted; then the turn goes on without it.
pub async fn plan(recipe: &Recipe, request: &str, files: &dyn Files, adapter: &dyn Adapter) -> Result<Plan> {
    if let Some(reason) = refusal(recipe, &|command| files.danger(command)) {
        bail!(reason);
    }
    let mut saved = IndexMap::new();
    let mut bases = IndexMap::new();
    for step in recipe.steps.iter().filter(|step| step.kind == StepKind::WriteFile) {
        let path = step.path.as_deref().unwrap_or_default();
        let bytes = files.read_blob(step.blob_hash.as_deref().unwrap_or_default()).await?;
        let text = bytes.map(text_of).filter(|text| !text.contains(['\0', '\u{fffd}']));
        saved.insert(path.to_owned(), text.with_context(|| format!("saved version of {path} is unavailable or not text"))?);
        bases.insert(path, step.base_blob_hash.as_deref());
    }
    if saved.is_empty() {
        bail!("recipe writes no files to adapt");
    }
    if saved.values().map(|text| js::len(text)).sum::<usize>() > MAX_CHARS {
        bail!("recipe is too large to adapt; the model should generate");
    }

    let prompt = prompt(request, recipe, &saved)?;
    let reply = js::trim(&adapter.complete(&prompt).await?).to_owned();
    let mut plan = Plan { prompt, reply, ..Plan::default() };
    if plan.reply == "NO_CHANGES" {
        return Ok(plan);
    }
    let mut adapted: IndexMap<String, String> = IndexMap::new();
    for op in adapter.parse_patch(&plan.reply).map_err(|error| anyhow::anyhow!("model did not return a valid patch: {error:#}"))? {
        let path = match &op {
            PatchOp::Delete { path } => bail!("patch deletes {path}; deletes are not adapted"),
            PatchOp::Update { path, moves: true, .. } => bail!("patch renames {path}; renames are not adapted"),
            PatchOp::Update { path, .. } | PatchOp::Add { path, .. } => path.clone(),
        };
        if !paths::is_safe(&path) || !files.stays_inside(&path).await {
            bail!("unsafe path in patch: {path}");
        }
        if is_sensitive_secret_file(&path) {
            bail!("patch touches a secret file: {path}");
        }
        let edited = |before: &str| match &op {
            PatchOp::Add { content, .. } => Ok(content.clone()),
            PatchOp::Update { edit, .. } => edit(before),
            PatchOp::Delete { .. } => Ok(String::new()),
        };
        if let Some(original) = saved.get(&path) {
            let text = edited(adapted.get(&path).unwrap_or(original))?;
            adapted.insert(path, text);
        } else if let Some(extra) = plan.extra.get_mut(&path) {
            extra.text = edited(&extra.text)?;
        } else {
            let (over, current) = on_disk(files, &path).await?;
            plan.extra.insert(path, Write { text: edited(&current.unwrap_or_default())?, over });
        }
    }

    // The change of the model goes on top of what is on disk, never over it.
    for (path, text) in adapted.into_iter().filter(|(path, text)| *text != saved[path]) {
        let (over, current) = on_disk(files, &path).await?;
        let base = bases.get(path.as_str()).copied().flatten().filter(|hash| !hash.is_empty());
        let text = match current {
            Some(current) if over.as_deref() != base => match merge3(&saved[&path], &current, &text) {
                Ok(text) => text,
                Err(conflict) => bail!("{path}: {conflict}"),
            },
            _ => text,
        };
        plan.writes.insert(path, Write { text, over });
    }
    Ok(plan)
}

/// The preview of the recipe, with what the model changed in its place, and the extra files that need an approval. Its
/// [`writes`](Preview::writes) are for the replay; those of [`Plan::extra`] that the user chose are its `extra`.
pub async fn preview(recipe: &Recipe, plan: &Plan, files: &dyn Files) -> Result<Preview> {
    let mut out = preview::preview(recipe, &IndexMap::new(), files).await?;
    if out.refusal.is_some() {
        return Ok(out);
    }
    for (path, write, is_extra) in
        plan.writes.iter().map(|(path, write)| (path, write, false)).chain(plan.extra.iter().map(|(path, write)| (path, write, true)))
    {
        let (hash, current) = on_disk(files, path).await?;
        let action = if current.is_none() { Action::Create } else { Action::Modify };
        let mut entry = Entry::change(path, action, current.as_deref(), Some(&write.text));
        if hash != write.over {
            entry = Entry::conflict(path, "file changed since the recipe was adapted");
        }
        entry.needs_approval = is_extra;
        if is_extra {
            // Without an approval it is not written, so it stands in nobody's way.
            if entry.action == Action::Conflict {
                continue;
            }
        } else {
            out.writes.insert(path.clone(), write.clone());
        }
        match out.entries.iter_mut().find(|known| known.path == *path) {
            Some(known) => *known = entry,
            None => out.entries.push(entry),
        }
    }
    Ok(out)
}

/// The name of the checkpoint before an adapted recipe runs.
pub fn label(recipe: &Recipe) -> String {
    format!("pre-adapt: {}", recipe.name())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::replay::{Options, Outcome, Replay, replay_exact};
    use crate::recipes::tests::{Folder, Reply, recipe};
    use crate::recipes::{Status, Step};

    const PATCH: &str = "*** Begin Patch\n*** Update File: src/Button.tsx\n@@\n-  return <div className=\"button\">{props.value}</div>;\n\
                         +  return <button className=\"button\">{props.value}</button>;\n*** End Patch";

    fn saved() -> [(&'static str, String); 3] {
        let rows: String = (0..40).map(|n| format!("  const row{n} = useMemo(() => compute{n}(props.value, {n}), [props.value]);\n")).collect();
        let component = format!(
            "import React, {{ useMemo }} from \"react\";\nexport function Button(props: {{ value: number }}) {{\n{rows}  return <div className=\"button\">{{props.value}}</div>;\n}}\n"
        );
        let styles = (0..30).map(|n| format!(".button-{n} {{ margin: {n}px; padding: {n}px; }}\n")).collect();
        let cases: String = (0..25).map(|n| format!("it(\"renders {n}\", () => {{ expect(Button).toBeDefined(); }});\n")).collect();
        [("src/Button.tsx", component), ("src/Button.css", styles), ("src/Button.test.tsx", format!("import {{ Button }} from \"./Button\";\n{cases}"))]
    }

    fn button() -> Recipe {
        let steps = saved().iter().map(|(path, text)| Folder::step(path, None, text)).collect();
        Recipe { title: "create Button component".into(), steps, ..recipe("create a Button component") }
    }

    /// A workspace where `src/Button.tsx` has this text.
    fn folder(component: Option<&str>) -> Folder {
        let files: Vec<_> = component.map(|text| ("src/Button.tsx", text)).into_iter().collect();
        Folder::of(&files).with_blobs(&saved().each_ref().map(|(_, text)| text.as_str()))
    }

    async fn plan_for(reply: &str, folder: &Folder) -> Result<Plan> {
        plan(&button(), "make it a button element", folder, &Reply::new(reply)).await
    }

    async fn apply(plan: &Plan, approved: &[&str], folder: &Folder) -> Replay {
        let shown = preview(&button(), plan, folder).await.unwrap();
        if let Some(stop) = shown.obstacle(&button()) {
            return stop;
        }
        let extra = plan.extra.iter().filter(|(path, _)| approved.contains(&path.as_str())).map(|(path, write)| (path.clone(), write.clone()));
        let options = Options { label: Some(&label(&button())), writes: shown.writes, extra: extra.collect(), ..Options::default() };
        replay_exact(&button(), &options, folder).await.unwrap()
    }

    fn patch(body: &str) -> String {
        format!("*** Begin Patch\n{body}\n*** End Patch")
    }

    #[tokio::test]
    async fn one_call_changes_one_file() {
        let (folder, model) = (folder(None), Reply::new(PATCH));
        let made = plan(&button(), "make it a button element", &folder, &model).await.unwrap();
        assert_eq!((made.writes.keys().map(String::as_str).collect::<Vec<_>>(), made.extra.len()), (vec!["src/Button.tsx"], 0));
        let prompts = model.prompts.lock().clone();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].starts_with("You are adapting a verified piece of work to a new request.\nNew request: \"make it a button element\"\n"));
        assert!(prompts[0].contains("NO_CHANGES\n\n### src/Button.tsx\n```\nimport React") && prompts[0].ends_with("});\n\n```"));

        let done = apply(&made, &[], &folder).await;
        assert_eq!((done.outcome, folder.log()[0].as_str()), (Outcome::Applied, "checkpoint pre-adapt: create Button component"));
        assert!(folder.text("src/Button.tsx").unwrap().contains("<button"));
        assert_eq!(folder.text("src/Button.css").unwrap(), saved()[1].1);
        // The answer is far shorter than the files.
        assert!(made.reply.len() * 10 < saved().iter().map(|(_, text)| text.len()).sum::<usize>() * 3);
    }

    #[tokio::test]
    async fn no_changes_and_fences_are_answers_too() {
        let made = plan_for(" NO_CHANGES\n", &folder(None)).await.unwrap();
        assert_eq!((made.writes.len(), made.extra.len()), (0, 0));
        assert!(plan_for(&format!("```diff\n{PATCH}\n```"), &folder(None)).await.is_ok());
    }

    #[tokio::test]
    async fn an_extra_file_waits_for_the_user() {
        let reply = patch("*** Add File: src/Extra.ts\n+hello");
        let folder = folder(None);
        let made = plan_for(&reply, &folder).await.unwrap();
        assert_eq!((made.writes.len(), &made.extra["src/Extra.ts"]), (0, &Write { text: "hello\n".into(), over: None }));
        let shown = preview(&button(), &made, &folder).await.unwrap();
        assert!(shown.text().contains("\ncreate    src/Extra.ts (needs approval)\n"));
        assert_eq!(apply(&made, &[], &folder).await.outcome, Outcome::Applied);
        assert_eq!(folder.text("src/Extra.ts"), None);
        assert_eq!(apply(&made, &["src/Extra.ts"], &folder).await.outcome, Outcome::Applied);
        assert_eq!(folder.text("src/Extra.ts").as_deref(), Some("hello\n"));
    }

    #[tokio::test]
    async fn these_answers_are_refused() {
        for (reply, reason) in [
            (patch("*** Update File: ../x.ts\n@@\n-a\n+b"), "unsafe path in patch: ../x.ts"),
            (patch("*** Add File: linked/x.ts\n+b"), "unsafe path in patch: linked/x.ts"),
            (patch("*** Add File: .env\n+b"), "patch touches a secret file: .env"),
            (patch("*** Delete File: src/Button.tsx"), "patch deletes src/Button.tsx; deletes are not adapted"),
            (patch("*** Update File: src/Button.tsx\n*** Move to: src/Other.tsx\n@@\n-a\n+b"), "patch renames src/Button.tsx; renames are not adapted"),
            ("Sure! Here is the code".into(), "model did not return a valid patch: no patch"),
            (patch("*** Update File: src/Button.tsx\n@@\n-nonexistent line\n+x"), "the hunk does not match"),
        ] {
            assert_eq!(plan_for(&reply, &folder(None).linked("linked/x.ts")).await.unwrap_err().to_string(), reason);
        }
    }

    #[tokio::test]
    async fn the_model_is_not_asked_about_these() {
        let big = "x".repeat(MAX_CHARS + 1);
        let folder = folder(None).with_blobs(&[&big, "a\0b"]);
        let of = |text: &str| Recipe { steps: vec![Folder::step("a.ts", None, text)], ..button() };
        for (recipe, reason) in [
            (Recipe { status: Status::Candidate, ..button() }, "recipe is candidate, not verified"),
            (Recipe { steps: vec![Step::command("npm test")], ..button() }, "recipe writes no files to adapt"),
            (of(&big), "recipe is too large to adapt; the model should generate"),
            (of("a\0b"), "saved version of a.ts is unavailable or not text"),
            (of("gone"), "saved version of a.ts is unavailable or not text"),
        ] {
            let model = Reply::new(PATCH);
            assert_eq!(plan(&recipe, "x", &folder, &model).await.unwrap_err().to_string(), reason);
            assert_eq!(model.prompts.lock().len(), 0);
        }
    }

    #[tokio::test]
    async fn an_edit_of_the_user_is_kept() {
        let [(_, component), ..] = saved();
        let folder_of = |from: &str, to: &str| folder(Some(&component.replace(from, to)));
        let edited = folder_of("const row0", "const firstRow");
        let made = plan_for(PATCH, &edited).await.unwrap();
        assert_eq!(apply(&made, &[], &edited).await.outcome, Outcome::Applied);
        let text = edited.text("src/Button.tsx").unwrap();
        assert!(text.contains("firstRow") && text.contains("<button"));

        let conflicting = folder_of("<div className=\"button\">{props.value}</div>", "<span>{props.value}</span>");
        assert!(plan_for(PATCH, &conflicting).await.unwrap_err().to_string().starts_with("src/Button.tsx: conflicting edits near line"));

        // An edit between the preview and the approval.
        let later = folder(Some(&component));
        let made = plan_for(PATCH, &later).await.unwrap();
        later.put("src/Button.tsx", "LATER");
        assert_eq!(apply(&made, &[], &later).await.outcome, Outcome::Drifted);
        assert_eq!(later.text("src/Button.tsx").as_deref(), Some("LATER"));
    }

    #[tokio::test]
    async fn the_preview_shows_the_adapted_file() {
        let [(_, component), ..] = saved();
        let folder = folder(Some(&component));
        let made = plan_for(PATCH, &folder).await.unwrap();
        let shown = preview(&button(), &made, &folder).await.unwrap();
        let actions: Vec<_> = shown.entries.iter().map(|entry| (entry.path.as_str(), entry.action)).collect();
        assert_eq!(actions, [("src/Button.tsx", Action::Modify), ("src/Button.css", Action::Create), ("src/Button.test.tsx", Action::Create)]);
        assert!(shown.entries[0].diff.contains("\n+  return <button"));
        // It is written even though the saved version is on disk already.
        assert_eq!(apply(&made, &[], &folder).await.outcome, Outcome::Applied);
        assert!(folder.text("src/Button.tsx").unwrap().contains("<button"));
    }
}
