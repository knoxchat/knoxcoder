// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Shows what a recipe would change, and applies it without the model (`recipeReplay.ts`; MC-30, MC-32, MC-35).

use super::site::Site;
use super::{LOG, Project, WindowRecipes};
use anyhow::{Result, bail};
use indexmap::IndexMap;
use knox_brain::recipes::ports::Blobs;
use knox_brain::recipes::preview::{self, Preview};
use knox_brain::recipes::replay::{self as replayer, Context, Options, Outcome, Replay, replay_exact};
use knox_brain::recipes::slots::{self, Applied};
use knox_brain::recipes::{Recipe, StepKind, adapt, feedback, metrics, text_of};
use knox_types::Ide;
use knox_types::protocol::turn::{RecipeFilePrompt, RecipePreview, RecipeReplayOutput};

/// What the user chose for a replay.
#[derive(Clone, Debug, Default)]
pub(super) struct How {
    pub slot_values: IndexMap<String, String>,
    /// Only these files; `None`: all of them.
    pub include: Option<Vec<String>>,
    /// Files that the recipe did not write, and that the user allowed (P4.3).
    pub approved_extra: Vec<String>,
    /// The user approved what a model made of the recipe, if there is such a plan.
    pub adapted: bool,
}

/// The files that would change.
pub(super) fn files_of(preview: &Preview) -> Vec<RecipeFilePrompt> {
    let changed = preview.entries.iter().filter(|entry| entry.action.changes());
    changed.map(|entry| RecipeFilePrompt { path: entry.path.clone(), action: entry.action.as_str().into(), extra: Some(entry.needs_approval) }).collect()
}

/// The recipe with values in its slots. The inner error says why they do not fit.
async fn filled(recipe: Recipe, values: &IndexMap<String, String>, blobs: &dyn Blobs) -> Result<Result<Applied, String>> {
    if values.is_empty() || recipe.slots.is_empty() {
        return Ok(Ok(Applied { recipe, texts: IndexMap::new() }));
    }
    let mut contents = IndexMap::new();
    for step in recipe.steps.iter().filter(|step| step.kind == StepKind::WriteFile) {
        let (Some(path), Some(hash)) = (&step.path, &step.blob_hash) else { continue };
        let Some(bytes) = blobs.read_blob(hash).await? else { return Ok(Err(format!("blob for {path} is no longer available"))) };
        contents.insert(path.clone(), text_of(bytes));
    }
    Ok(slots::apply(&recipe, values, &contents).map_err(|error| format!("{error:#}")))
}

fn output(replay: &Replay, more: &Context<'_>, branch: Option<&String>) -> RecipeReplayOutput {
    RecipeReplayOutput {
        status: replay.outcome.to_string(),
        recipe_id: replay.recipe_id.clone(),
        checkpoint_id: replay.checkpoint_id.clone(),
        restored: replay.is_restored,
        reason: replay.reason.clone(),
        applied_paths: replay.applied_paths.clone(),
        failure_context: (replay.outcome != Outcome::Applied).then(|| replayer::failure_context(replay, more)),
        what_if_branch: branch.cloned(),
    }
}

fn refused(recipe_id: &str, reason: String) -> Replay {
    Replay { recipe_id: recipe_id.into(), outcome: Outcome::Refused, reason: Some(reason), ..Replay::default() }
}

/// The first folder that the tools of the agent work in, when it is not the one of the window.
async fn worktree(site: &Site) -> Option<String> {
    let core = site.window.core()?;
    let first = |folders: Result<Vec<String>>| folders.ok()?.into_iter().next();
    let of_agent = first(core.agent_ide().workspace_dirs().await)?;
    (Some(&of_agent) != first(site.window.ide.workspace_dirs().await).as_ref()).then_some(of_agent)
}

impl WindowRecipes {
    /// `None`: the project has no recipe with this id.
    pub(super) async fn preview(&self, project: &Project, id: &str, values: &IndexMap<String, String>) -> Result<Option<RecipePreview>> {
        let Some(recipe) = self.find(project, id).await? else { return Ok(None) };
        let site = self.site(project)?;
        let applied = match filled(recipe, values, &site).await? {
            Ok(applied) => applied,
            Err(reason) => return Ok(Some(RecipePreview { recipe_id: id.into(), refusal: Some(reason.clone()), text: reason, ..Default::default() })),
        };
        let preview = preview::preview(&applied.recipe, &applied.texts, &site).await?;
        let (files, delta) = preview.totals();
        Ok(Some(RecipePreview {
            recipe_id: id.into(),
            allowed: preview.refusal.is_none(),
            refusal: preview.refusal.clone(),
            drifted: preview.is_drifted,
            conflicts: preview.conflicts().into_iter().map(str::to_owned).collect(),
            files: files as u32,
            added: delta.added as u32,
            removed: delta.removed as u32,
            text: preview.text(),
            entries: Some(files_of(&preview)),
        }))
    }

    /// Lets a model change the recipe for a new request, and keeps the plan for the approval of the user.
    pub(super) async fn adapt(&self, site: &Site, recipe: &Recipe, request: &str) -> Result<Preview> {
        self.state().plans.remove(&recipe.id);
        let plan = adapt::plan(recipe, request, site, site).await?;
        let preview = adapt::preview(recipe, &plan, site).await?;
        if let Some(refusal) = &preview.refusal {
            bail!("{refusal}");
        }
        let conflicts = preview.conflicts();
        if !conflicts.is_empty() {
            bail!("cannot merge: {}", conflicts.join(", "));
        }
        self.state().plans.insert(recipe.id.clone(), plan);
        Ok(preview)
    }

    /// Applies recipes one after the other, and stops at the first that fails. It runs to its end, also when the caller does not wait or the
    /// window closes, because half of a replay is worth nothing. `None`: the project has none of them.
    pub(super) async fn replay(&self, project: &Project, ids: Vec<String>, how: How) -> Result<Option<RecipeReplayOutput>> {
        let (window, project) = (self.window()?, project.clone());
        let Some(this) = self.this.upgrade() else { bail!("The window is closed") };
        let work = async move {
            let _one_at_a_time = this.replaying.lock().await;
            this.replay_in_order(&project, &ids, &how).await
        };
        match window.core() {
            Some(core) => core.spawn_to_end(work),
            None => self.runtime.spawn(work),
        }
        .await?
    }

    async fn replay_in_order(&self, project: &Project, ids: &[String], how: &How) -> Result<Option<RecipeReplayOutput>> {
        if let [id] = ids {
            return self.replay_one(project, id, how).await;
        }
        // Each one asks for its own extra files, and the user saw none of them.
        let how = How { approved_extra: Vec::new(), adapted: false, ..how.clone() };
        let (mut applied, mut checkpoint, mut last) = (Vec::new(), None, None);
        for (at, id) in ids.iter().enumerate() {
            let Some(mut one) = self.replay_one(project, id, &how).await? else { continue };
            checkpoint = checkpoint.or_else(|| one.checkpoint_id.take());
            applied.append(&mut one.applied_paths);
            if one.status != Outcome::Applied.as_str() {
                let rest = ids.get(at + 1..).filter(|rest| !rest.is_empty()).map_or_else(|| "none".into(), |rest| rest.join(", "));
                let mut lines = vec![one.failure_context.take().unwrap_or_default()];
                lines.extend((!applied.is_empty()).then(|| format!("Applied before failure: {}", applied.join(", "))));
                lines.push(format!("Stopped before remaining recipes: {rest}"));
                lines.retain(|line| !line.is_empty());
                return Ok(Some(RecipeReplayOutput { checkpoint_id: checkpoint, applied_paths: applied, failure_context: Some(lines.join("\n")), ..one }));
            }
            last = Some(one);
        }
        Ok(last.map(|last| RecipeReplayOutput { checkpoint_id: checkpoint, applied_paths: applied, ..last }))
    }

    async fn replay_one(&self, project: &Project, id: &str, how: &How) -> Result<Option<RecipeReplayOutput>> {
        let Some(recipe) = self.find(project, id).await? else { return Ok(None) };
        let mut site = self.site(project)?;
        // The checkpoint before a replay has the workspace, and nothing would take back what is written elsewhere.
        if let Some(folder) = worktree(&site).await {
            let replay = refused(id, format!("recipes are not applied while the agent works in {folder}"));
            return Ok(Some(output(&replay, &Context::default(), None)));
        }
        let plan = self.state().plans.remove(id).filter(|_| how.adapted);
        let (target, preview) = match &plan {
            Some(plan) => {
                site.what_if = Some((recipe.id.clone(), recipe.intent_fingerprint.clone()));
                let preview = adapt::preview(&recipe, plan, &site).await?;
                (recipe, preview)
            }
            None => {
                let slots: Vec<String> = recipe.slots.iter().map(|slot| slot.name.clone()).collect();
                match filled(recipe, &how.slot_values, &site).await? {
                    Ok(Applied { recipe, texts }) => {
                        let preview = preview::preview(&recipe, &texts, &site).await?;
                        (recipe, preview)
                    }
                    Err(reason) => return Ok(Some(output(&refused(id, reason), &Context { failed_slots: &slots, ..Context::default() }, None))),
                }
            }
        };
        let replay = match preview.obstacle(&target) {
            Some(stopped) => stopped,
            None => {
                let label = plan.as_ref().map(|_| adapt::label(&target));
                let approved = plan.iter().flat_map(|plan| &plan.extra).filter(|(path, _)| how.approved_extra.contains(path));
                let extra = approved.map(|(path, write)| (path.clone(), write.clone())).collect();
                let options = Options { label: label.as_deref(), writes: preview.writes.clone(), include: how.include.as_deref(), extra };
                replay_exact(&target, &options, &site).await?
            }
        };
        self.note(&target, &replay, plan.as_ref(), &preview, !how.slot_values.is_empty(), &site).await;
        Ok(Some(output(&replay, &Context { preview: Some(&preview.text()), ..Context::default() }, site.branch.get())))
    }

    /// Counts the replay for the recipe (MC-34) and for the dashboard (MC-71).
    async fn note(&self, recipe: &Recipe, replay: &Replay, plan: Option<&adapt::Plan>, preview: &Preview, is_slotted: bool, site: &Site) {
        let counted = replay.clone();
        if let Err(error) = self.db(move |db| feedback::record(db, &counted)).await {
            LOG.warn(format_args!("The replay does not count for recipe {}: {error:#}", recipe.short_id()));
        }
        let mut written = Vec::new();
        for path in &replay.applied_paths {
            let step = recipe.steps.iter().find(|step| step.path.as_ref() == Some(path) && step.kind == StepKind::WriteFile);
            match (plan, preview.writes.get(path), step.and_then(|step| step.blob_hash.as_deref())) {
                (Some(plan), ..) => written.extend(plan.writes.get(path).map(|write| write.text.clone())),
                (None, Some(write), _) => written.push(write.text.clone()),
                (None, None, Some(hash)) => written.extend(site.read_blob(hash).await.ok().flatten().map(text_of)),
                (None, None, None) => {}
            }
        }
        let written: Vec<&str> = written.iter().map(String::as_str).collect();
        let run = metrics::Run { written: &written, adapt_reply: plan.map(|plan| plan.reply.as_str()), is_slotted };
        if let Some(event) = metrics::replay(&recipe.id, replay.outcome, replay.applied_paths.len(), &run) {
            self.audit(event);
        }
    }
}
