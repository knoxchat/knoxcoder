// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What `builtin_recipe` and `@recipe` do (`recipeAgent.ts`; P6.1, P6.2, P6.4): the model may list and preview recipes, apply a verified one
//! after the user said yes, and make a candidate of a skill.

use super::replay::How;
use super::{Project, WindowRecipes};
use anyhow::Result;
use knox_brain::recipes::agent_view::{self, Row, details};
use knox_brain::recipes::replay::Outcome;
use knox_brain::recipes::store::LIVE;
use knox_brain::recipes::{NewRecipe, Precondition, Recipe, Status, Step, StepKind, family, intent, skill, store};
use knox_config::policy::command::dangerous_command;
use knox_config::skills::front_matter::FrontMatter;
use knox_types::{RecipeControlRequest, RecipeControlResult, RecipeControlRow};
use knox_util::redact::{is_sensitive_secret_file, redact_secrets};
use knox_util::{js, paths};
use std::path::{Component, Path, PathBuf};

const LISTED: u32 = 12;
const MAX_LISTED: u32 = 30;
/// A bigger file is no part of a recipe that comes from a skill.
const MAX_FILE: u64 = 512 * 1024;
/// More than that is no skill.
const MAX_SKILL: u64 = 1024 * 1024;

fn answer(status: &str, content: impl Into<String>) -> RecipeControlResult {
    RecipeControlResult { content: content.into(), status: status.into(), ..Default::default() }
}

fn about(recipe: &Recipe, status: &str, content: String) -> RecipeControlResult {
    RecipeControlResult { recipe_id: Some(recipe.id.clone()), title: Some(recipe.title.clone()), ..answer(status, content) }
}

/// The path of a file in the workspace, with its `.` and `..` resolved. `None` when it leads out.
fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    let mut at = PathBuf::new();
    for part in root.join(path.replace('\\', "/")).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(at.pop()),
            part => at.push(part),
        }
    }
    // A link in the workspace may lead out of it.
    let is_inside = at.starts_with(root) && paths::real(&at).map_or(true, |real| paths::real(root).is_ok_and(|root| real.starts_with(root)));
    is_inside.then_some(at)
}

/// The text of a small file.
async fn small_file(path: &Path, max: u64) -> Option<Vec<u8>> {
    let found = tokio::fs::metadata(path).await.ok()?;
    if !found.is_file() || found.len() > max { None } else { tokio::fs::read(path).await.ok() }
}

impl WindowRecipes {
    pub(crate) async fn control(&self, request: RecipeControlRequest) -> RecipeControlResult {
        if !self.is_on() {
            return answer("unavailable", "Recipes are off. Enable knoxchat.recipes.enabled to list, preview, or apply them.");
        }
        self.control_in_project(&request).await.unwrap_or_else(|error| answer("error", format!("{error:#}")))
    }

    async fn control_in_project(&self, request: &RecipeControlRequest) -> Result<RecipeControlResult> {
        let project = self.project().await?;
        if project.uri.is_empty() {
            return Ok(answer("unavailable", "No workspace folder."));
        }
        let id = request.recipe_id.as_deref().filter(|id| !id.is_empty());
        match (request.op.as_str(), id) {
            ("list", _) => self.list_for_agent(&project, request).await,
            ("preview" | "apply", None) => Ok(answer("error", format!("{} needs recipe_id.", request.op))),
            ("preview" | "apply", Some(id)) => match self.find(&project, id).await? {
                None => Ok(answer("refused", format!("Recipe {id} not found."))),
                Some(recipe) if request.op == "preview" => self.preview_for_agent(&project, &recipe, request).await,
                Some(recipe) => self.apply_for_agent(&project, &recipe, request).await,
            },
            ("import_skill", _) => self.import_skill(&project, request).await,
            (op, _) => Ok(answer("error", format!("Unknown recipe action \"{op}\"."))),
        }
    }

    async fn list_for_agent(&self, project: &Project, request: &RecipeControlRequest) -> Result<RecipeControlResult> {
        let (id, query) = (project.id.clone(), request.query.clone().unwrap_or_default());
        let limit = request.limit.unwrap_or(LISTED).clamp(1, MAX_LISTED) as usize;
        let found = self.db(move |db| agent_view::search(db, &id, &query, limit, &LIVE)).await?;
        let rows: Vec<Row> = found.iter().map(Row::from).collect();
        let why = self.state().last_match.as_ref().map(|last| last.why.clone());
        let row = |row: &Row| RecipeControlRow {
            id: row.id.clone(),
            title: row.title.clone(),
            status: row.status.to_string(),
            files: row.files as u32,
            slots: row.slots.clone(),
        };
        Ok(RecipeControlResult { recipes: Some(rows.iter().map(row).collect()), ..answer("ok", agent_view::list(&rows, why.as_deref())) })
    }

    async fn preview_for_agent(&self, project: &Project, recipe: &Recipe, request: &RecipeControlRequest) -> Result<RecipeControlResult> {
        let preview = self.preview(project, &recipe.id, &request.slot_values.clone().unwrap_or_default()).await?.unwrap_or_default();
        let content = details(recipe, preview.refusal.as_deref(), Some(&preview.text))?;
        Ok(RecipeControlResult { preview: Some(preview.text), ..about(recipe, if preview.allowed { "ok" } else { "refused" }, content) })
    }

    async fn apply_for_agent(&self, project: &Project, recipe: &Recipe, request: &RecipeControlRequest) -> Result<RecipeControlResult> {
        if recipe.status != Status::Verified {
            let why = format!("Recipe \"{}\" is {}, not verified. Imported skills and candidates are never auto-replayed.", recipe.title, recipe.status);
            return Ok(about(recipe, "refused", why));
        }
        if request.confirm != Some(true) {
            let preview = self.preview_for_agent(project, recipe, request).await?;
            let next = "Nothing was written. Call apply again with confirm=true after the user approves, or use the recipe card Apply button.";
            return Ok(RecipeControlResult { status: "needs_confirm".into(), content: format!("{}\n\n{next}", preview.content), ..preview });
        }
        let how = How { slot_values: request.slot_values.clone().unwrap_or_default(), include: request.include_paths.clone(), ..How::default() };
        let Some(done) = self.replay(project, vec![recipe.id.clone()], how).await? else {
            return Ok(answer("refused", format!("Recipe {} could not be applied.", recipe.id)));
        };
        if done.status != Outcome::Applied.as_str() {
            let why = done.failure_context.filter(|why| !why.is_empty());
            let why = why.unwrap_or_else(|| format!("Recipe apply {}: {}", done.status, done.reason.as_deref().unwrap_or("unknown")));
            return Ok(about(recipe, "refused", why));
        }
        let text = format!(
            "Applied verified recipe \"{}\" id={} to {} file(s) through the replayer. Undo restores checkpoint {}.",
            recipe.title,
            recipe.id,
            done.applied_paths.len(),
            done.checkpoint_id.as_deref().unwrap_or("(none)")
        );
        Ok(about(recipe, "applied", text))
    }

    /// Makes a candidate of a skill. It has no check that passed, so nothing replays it before the work was verified here.
    async fn import_skill(&self, project: &Project, request: &RecipeControlRequest) -> Result<RecipeControlResult> {
        let root = project.root();
        let mut text = js::trim(request.skill_content.as_deref().unwrap_or_default()).to_owned();
        if let Some(path) = request.skill_path.as_deref().filter(|path| text.is_empty() && !path.is_empty()) {
            let Some(at) = inside(&root, path) else { return Ok(answer("refused", "skill_path is outside the workspace.")) };
            let Some(bytes) = small_file(&at, MAX_SKILL).await else { return Ok(answer("error", format!("Could not read {path}."))) };
            text = String::from_utf8_lossy(&bytes).into_owned();
        }
        if text.is_empty() {
            return Ok(answer("error", "import_skill needs skill_path or skill_content."));
        }
        let matter = FrontMatter::parse(&text).unwrap_or_else(|| FrontMatter { content: text, ..FrontMatter::default() });
        let field = |name: &str| matter.data.get(name).map(String::as_str).unwrap_or_default();
        let sketch = match skill::parse(field("name"), field("description"), &matter.content, &|command| dangerous_command(command)) {
            Ok(sketch) => sketch,
            Err(reason) => return Ok(answer("refused", reason)),
        };

        let site = self.site(project)?;
        let mut steps = Vec::new();
        for path in sketch.files.iter().filter(|path| !is_sensitive_secret_file(path)) {
            let Some(at) = inside(&root, path) else { continue };
            let Some(bytes) = small_file(&at, MAX_FILE).await.filter(|bytes| !bytes.contains(&0)) else { continue };
            steps.push(Step { kind: StepKind::WriteFile, path: Some(path.clone()), blob_hash: Some(site.keep(bytes).await?), ..Step::default() });
        }
        let mut commands = sketch.commands;
        commands.extend(sketch.verify_command.filter(|verify| !commands.contains(verify)));
        steps.extend(commands.iter().map(|command| Step::command(command)));
        if steps.is_empty() {
            let why = "Skill lists files that are not on disk yet, and has no replayable command. Capture after the work exists, or add a verify command.";
            return Ok(answer("refused", why));
        }
        let mut preconditions = sketch.preconditions;
        if preconditions.is_empty() {
            preconditions = steps.iter().filter_map(Step::file).map(|path| Precondition::new("file_exists", path)).collect();
        }
        let mut new = NewRecipe {
            project_id: project.id.clone(),
            title: sketch.title,
            intent_fingerprint: intent::fingerprint(&sketch.intent_text).key,
            intent_text: sketch.intent_text,
            slots: sketch.slots,
            preconditions,
            steps,
            ..NewRecipe::default()
        };
        new.family_id = family::family_id(family::Procedure {
            project_id: &new.project_id,
            intent_text: &new.intent_text,
            intent_fingerprint: &new.intent_fingerprint,
            slots: &new.slots,
            slot_values: &new.slot_values,
            steps: &new.steps,
        })?;
        let name = redact_secrets(Some(field("name")).filter(|name| !name.is_empty()).unwrap_or("imported-skill")).into_owned();
        let notes = format!("imported from skill {name}; candidate until verified locally");
        let recipe = self.db(move |db| {
            let (recipe, is_new) = store::create(db, &new)?;
            // The notes of the user on a recipe that was there stay.
            if is_new { store::annotate(db, &recipe.id, None, Some(&notes), None) } else { Ok(recipe) }
        });
        let recipe = recipe.await?;
        let text = match recipe.status {
            Status::Candidate => {
                format!("Imported skill \"{name}\" as candidate recipe \"{}\" id={}. It is not replayable until verified locally.", recipe.title, recipe.id)
            }
            status => format!("Skill \"{name}\" is recipe \"{}\" id={} already, which is {status}.", recipe.title, recipe.id),
        };
        Ok(about(&recipe, "ok", text))
    }
}
