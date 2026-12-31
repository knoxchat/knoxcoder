// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the user does with the work of a recipe (`recipeFeedback.ts`, `recipeBundle.ts`): a diff that was accepted or rejected, a file that
//! was edited after a replay (P7.1), and a checkpoint that was restored (MC-34). A bundle can bring recipes of others (MC-63).

use super::turn::relative;
use super::{LOG, Project, WindowRecipes};
use crate::editor::DiffEvent;
use anyhow::Result;
use knox_brain::recipes::bundle::{receive, share};
use knox_brain::recipes::skill::Proposal;
use knox_brain::recipes::store::{Query, Reach};
use knox_brain::recipes::{Recipe, Scope, Status, feedback, metrics, promotion, store};
use knox_brain::soul::{Event, EventKind};
use knox_checkpoints::TEXTS;
use knox_checkpoints::engine::transfer::OnRecipes;
use knox_config::team_bundle::BundleFile;
use knox_types::ToastType;
use knox_util::redact::contains_secret;
use knox_util::{clock, js};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::Arc;

/// Hears of the diffs that the user accepts and rejects.
pub(super) fn follow(recipes: &Arc<WindowRecipes>) {
    let this = Arc::downgrade(recipes);
    recipes.editor.on_diff_event(Arc::new(move |event| {
        let DiffEvent::Settled { uri, accepted } = event else { return };
        let Some(this) = this.upgrade().filter(|this| this.is_on()) else { return };
        this.runtime.clone().spawn(async move {
            let done = if accepted {
                this.accept_diff(&uri).await
            } else {
                this.correct("rejected_diff", vec![uri.clone()], None, format!("rejected diff: {uri}")).await
            };
            if let Err(error) = done {
                LOG.warn(format_args!("A diff does not count for the recipes: {error:#}"));
            }
        });
    }));
}

impl WindowRecipes {
    /// The user accepted the changes of a file, so the recipes that made it and passed a check are verified.
    async fn accept_diff(&self, document: &str) -> Result<()> {
        let project = self.project().await?;
        let Some(path) = relative(&project.root(), document) else { return Ok(()) };
        self.db(move |db| {
            let query = Query { reach: Reach::Project(&project.id), statuses: Some(&[Status::Candidate]), ..Query::default() };
            let made = |recipe: &Recipe| recipe.oracle.is_some() && recipe.step_paths().any(|step| step == path);
            for recipe in store::list_all(db, &query)?.iter().filter(|recipe| made(recipe)) {
                if let Err(error) = promotion::accept(db, &recipe.id, clock::now_ms()) {
                    LOG.debug(format_args!("Recipe {} stays a candidate: {error:#}", recipe.short_id()));
                }
            }
            Ok(())
        })
        .await
    }

    /// Notes for the self-review that the user did not want something so.
    async fn correct(&self, correction: &str, files: Vec<String>, recipe_id: Option<&str>, summary: String) -> Result<()> {
        let Some(session_id) = self.memory.memory.active_session().filter(|id| !id.is_empty()) else { return Ok(()) };
        let mut metadata = Map::from_iter([("correction".to_owned(), json!(correction))]);
        metadata.extend(recipe_id.map(|id| ("recipeId".to_owned(), json!(id))));
        let event = Event { session_id, kind: EventKind::UserCorrection, files, ok: false, summary, metadata, ..Event::default() };
        self.memory.record(event).await;
        Ok(())
    }

    /// The user did not want this recipe.
    pub(super) async fn not_this(&self, recipe_id: &str, title: Option<&str>) {
        let title = title.filter(|title| !title.is_empty());
        let text = title.map_or_else(|| "not this".into(), |title| format!("not this: skipped recipe \"{title}\""));
        if let Err(error) = self.correct("not_this", Vec::new(), Some(recipe_id), text).await {
            LOG.warn(format_args!("The refusal was not noted: {error:#}"));
        }
    }

    /// The user saved a file. Shortly after a replay that is a correction of it.
    pub(crate) async fn saved(&self, document: &str) -> Result<()> {
        if !self.is_on() {
            return Ok(());
        }
        let project = self.project().await?;
        let Some(path) = relative(&project.root(), document) else { return Ok(()) };
        let files = vec![path.clone()];
        for recipe in self.db(move |db| feedback::edited(db, &files, clock::now_ms())).await?.iter().filter(|recipe| project.holds(recipe)) {
            self.correct("edited_after_apply", vec![path.clone()], Some(&recipe.id), format!("edited after apply: {path}")).await?;
        }
        Ok(())
    }

    /// The recipes whose replay a restore of these files takes back.
    pub(crate) async fn undone(&self, files: &[String]) -> Vec<Recipe> {
        if !self.is_on() || files.is_empty() {
            return Vec::new();
        }
        let files = files.to_vec();
        let found = async {
            let project = self.project().await?;
            let recipes = self.db(move |db| feedback::undone(db, &files, clock::now_ms())).await?;
            anyhow::Ok(recipes.into_iter().filter(|recipe| project.holds(recipe)).collect())
        };
        found.await.unwrap_or_else(|error| {
            LOG.warn(format_args!("The restore does not count for the recipes: {error:#}"));
            Vec::new()
        })
    }

    /// Counts that their replays were taken back.
    pub(crate) async fn revert(&self, recipes: Vec<Recipe>) {
        for recipe in recipes {
            let id = recipe.id.clone();
            match self.db(move |db| feedback::revert(db, &id)).await {
                Ok(_) => self.audit(metrics::revert(&recipe.id)),
                Err(error) => LOG.warn(format_args!("The restore does not count for recipe {}: {error:#}", recipe.short_id())),
            }
        }
    }

    /// The numbers of recipes of projects and of those for all projects.
    pub(crate) async fn counts(&self) -> Option<(usize, usize)> {
        if !self.has_memory() {
            return None;
        }
        let recipes = self.db(|db| store::list_all(db, &Query::default())).await;
        let recipes = recipes.inspect_err(|error| LOG.warn(format_args!("The recipes were not counted: {error:#}"))).ok()?;
        let global = recipes.iter().filter(|recipe| recipe.scope == Scope::Global).count();
        Some((recipes.len() - global, global))
    }

    /// MC-63: the verified recipes of the project without a command, for a bundle that the user shares.
    pub(crate) async fn shareable(&self) -> Result<Vec<Value>> {
        self.verified().await?.iter().filter_map(share).map(|recipe| Ok(serde_json::to_value(recipe)?)).collect()
    }

    /// ORG-144: the recipes of the project that proved themselves, as skill files for a team bundle, in the order of their ids.
    pub(crate) async fn skills(&self) -> Result<Vec<BundleFile>> {
        let mut recipes = self.verified().await?;
        recipes.sort_by(|a, b| js::locale_compare(&a.id, &b.id));
        let mut names = HashSet::new();
        let skills = recipes.iter().filter_map(Proposal::new);
        let skills = skills.filter(|skill| !contains_secret(skill.content()) && names.insert(skill.name().to_owned()));
        Ok(skills.map(|skill| BundleFile { path: format!("skills/{}/SKILL.md", skill.name()), content: skill.content().into() }).collect())
    }

    async fn verified(&self) -> Result<Vec<Recipe>> {
        if !self.is_on() {
            return Ok(Vec::new());
        }
        let project = self.project().await?;
        let recipes = self.db(move |db| {
            let query = Query { reach: Reach::Project(&project.id), statuses: Some(&[Status::Verified]), ..Query::default() };
            store::list_all(db, &query)
        });
        recipes.await
    }

    /// Takes the recipes of a bundle as candidates of this project. It is called on a worker thread.
    pub(crate) fn importer(&self) -> Option<OnRecipes> {
        let this = self.this.upgrade().filter(|this| this.is_on())?;
        Some(Arc::new(move |recipes, blobs| this.runtime.block_on(this.import(recipes, blobs))))
    }

    async fn import(&self, recipes: Vec<Value>, blobs: &HashSet<String>) -> Result<()> {
        let Some(project) = Some(self.project().await?).filter(|project: &Project| !project.uri.is_empty()) else { return Ok(()) };
        let (new, rejected) = receive(Some(&Value::Array(recipes)), blobs, &project.id);
        let created = self.db(move |db| {
            db.atomic(|| {
                let mut created = 0;
                for recipe in &new {
                    created += usize::from(store::create(db, recipe)?.1);
                }
                Ok(created)
            })
        });
        let (created, rejected) = (created.await?, rejected.len());
        if created + rejected > 0 {
            let text = TEXTS.t_with("checkpoint.import.recipesResult", &[("created", &created), ("rejected", &rejected)]);
            let editor = self.editor.clone();
            self.runtime.spawn(async move { drop(editor.notify(ToastType::Info, &text, &[]).await) });
        }
        Ok(())
    }
}
