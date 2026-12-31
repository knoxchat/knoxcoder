// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Recipes around a turn (`recipeCapture.ts`): before it, one that fits is replayed, offered or shown to the model (MC-24). After it, work
//! that a check has verified becomes a recipe (MC-14).

use super::replay::{How, files_of};
use super::site::{Site, changes_between};
use super::{CAPTURES, LOG, LastTurn, Project, TurnStart, WindowRecipes};
use anyhow::Result;
use indexmap::IndexMap;
use knox_agent::compaction::{RecipeMode, recipe_line};
use knox_agent::turn::decision::AutoReplay;
use knox_agent::turn::recipes::{RecipeTurn, decide};
use knox_brain::project;
use knox_brain::recipes::capture::{Outcome, ToolCall, Turn, capture};
use knox_brain::recipes::matcher::{self, Match, Request};
use knox_brain::recipes::replay::Outcome as Replayed;
use knox_brain::recipes::slots::Around;
use knox_brain::recipes::{OracleKind, Recipe, Status, hint, metrics, promotion, store};
use knox_brain::retrieval::fusion;
use knox_brain::soul::oracle::Verdict;
use knox_brain::soul::turn::intent;
use knox_brain::soul::{Event, EventKind, Recorded};
use knox_brain::types::SemanticCategory;
use knox_config::tool_names;
use knox_core::features::RecipeStart;
use knox_llm::messages::markers::LAST_RECIPE_DECISION;
use knox_types::protocol::turn::{FinishTurn, RecipeCaptureOutcome, RecipeDecision, RecipeMatchOutcome, RecipeReplaySummary, RecipeSave, StartTurn};
use knox_util::{clock, js, uri};
use std::path::Path;

pub(super) const AUTO_REPLAY: &str = "knoxchat.recipes.autoReplay";
const VERIFY_COMMAND: &str = "knoxchat.verifyCommand";
/// Facts that may point at a recipe.
const FACTS: usize = 8;
/// A selection or the name of a file that can stand in a slot.
const MAX_IDENTIFIER: usize = 120;

/// The files that the user sees, and the names in them that a request like "do the same here" means.
#[derive(Default)]
struct View {
    paths: Vec<String>,
    identifiers: Vec<String>,
}

fn is_identifier(text: &str) -> bool {
    js::len(text) <= MAX_IDENTIFIER && re!(r"^[A-Za-z0-9_@][A-Za-z0-9_@./-]*$").is_match(text)
}

/// The path of a document below `root`, with `/`.
pub(super) fn relative(root: &Path, document: &str) -> Option<String> {
    if !document.starts_with("file:") {
        return None;
    }
    let path = uri::to_path(document).strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
    (!path.is_empty()).then_some(path)
}

/// A capture that made nothing.
fn skipped(reason: &str) -> RecipeCaptureOutcome {
    RecipeCaptureOutcome { reason: Some(reason.into()), ..Default::default() }
}

fn captured(recipe: &Recipe, is_new: bool) -> RecipeCaptureOutcome {
    RecipeCaptureOutcome {
        captured: true,
        created: Some(is_new),
        recipe_id: Some(recipe.id.clone()),
        title: Some(recipe.title.clone()),
        status: Some(recipe.status.to_string()),
        ..Default::default()
    }
}

/// The first of the parts that say something, one after the other.
fn joined(parts: [Option<String>; 2]) -> Option<String> {
    let parts: Vec<String> = parts.into_iter().flatten().filter(|part| !part.is_empty()).collect();
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

impl WindowRecipes {
    pub(super) async fn begin_turn(&self, turn: &StartTurn, folder: &str) -> RecipeStart {
        if !self.is_on() {
            return RecipeStart::default();
        }
        if !turn.session_id.is_empty() {
            let start = TurnStart {
                mark: self.memory.last_event(&turn.session_id).map_or(0, |last| last.episodic_id),
                checkpoint_id: self.checkpoint(&turn.session_id, folder),
            };
            let mut state = self.state();
            state.refused.remove(&turn.session_id);
            state.turns.insert(turn.session_id.clone(), start);
        }
        if js::trim(&turn.user_message).is_empty() || folder.is_empty() {
            return RecipeStart::default();
        }
        self.decide(turn, folder).await.unwrap_or_else(|error| {
            LOG.warn(format_args!("No recipe for this turn: {error:#}"));
            RecipeStart::default()
        })
    }

    /// The checkpoint that the workspace is at: the last one that a session noted, else the newest of the project.
    fn checkpoint(&self, session_id: &str, folder: &str) -> Option<String> {
        let noted = self.memory.journal.events(session_id).iter().rev().find_map(|event| event.workspace_checkpoint_id.clone().filter(|id| !id.is_empty()));
        noted.or_else(|| Some(self.window().ok()?.checkpoints.manager.folder_at(&uri::to_path(folder).to_string_lossy())?.engine.chronological().pop()?.id))
    }

    async fn view(&self, root: &Path) -> View {
        let mut view = View::default();
        for document in self.editor.visible_documents().await.unwrap_or_default() {
            let Some(path) = relative(root, &document) else { continue };
            let name = Path::new(&path).file_stem().map(|name| name.to_string_lossy().into_owned());
            view.identifiers.extend(name.filter(|name| is_identifier(name)));
            view.paths.push(path);
        }
        view.identifiers.extend(self.selected_text().await.filter(|text| is_identifier(text)));
        view
    }

    async fn selected_text(&self) -> Option<String> {
        let selection = self.editor.selection().await.ok().flatten().filter(|selection| selection.range.start != selection.range.end)?;
        let text = self.editor.document_text(&selection.uri).await.ok().flatten()?;
        // More than one line is no name.
        let (start, end) = (selection.range.start, selection.range.end);
        let line = text.lines().nth(start.line as usize).filter(|_| start.line == end.line)?;
        Some(js::trim(js::slice(line, start.character as isize, Some(end.character as isize))).to_owned()).filter(|text| !text.is_empty())
    }

    async fn matches(&self, message: &str, project: &Project, view: &View) -> Result<Vec<Match>> {
        let (message, project, paths) = (message.to_owned(), project.clone(), view.paths.clone());
        self.db(move |db| {
            let search = fusion::Search {
                category: Some(SemanticCategory::Workflow),
                facts_only: true,
                limit: Some(FACTS),
                scope: project::scope_of(db, None, Some(&project.uri))?,
                ..fusion::Search::new(&message)
            };
            // Without the facts there is still the text of the recipes.
            let facts =
                fusion::search(db, &search, None).inspect_err(|error| LOG.debug(format_args!("No facts for the recipes: {error:#}"))).unwrap_or_default();
            let facts: Vec<(i64, f64)> = facts.hits.iter().filter_map(|hit| Some((hit.memory.semantic()?.id, hit.score))).collect();
            let request = Request { message: &message, project_id: Some(&project.id), found_facts: &facts, open_paths: &paths, ..Request::default() };
            matcher::find(db, &request)
        })
        .await
    }

    async fn decide(&self, turn: &StartTurn, folder: &str) -> Result<RecipeStart> {
        let message = turn.user_message.as_str();
        let project = self.project_at(folder).await?;
        let site = self.site(&project)?;
        let view = self.view(&site.root).await;
        let matches = self.matches(message, &project, &view).await?;
        let auto_replay = AutoReplay::parse(self.editor.setting(AUTO_REPLAY).as_str().unwrap_or_default());
        let around = Around { paths: &view.paths, identifiers: &view.identifiers, ..Around::default() };
        let mut decision = decide(&matches, &RecipeTurn { message, auto_replay, around }, &site, &site).await;
        let recipe = matches.into_iter().next().map(|best| best.recipe);

        let mut failure = None;
        if let Some(plan) = decision.compose.clone() {
            self.offer_all(&project, &plan.recipes.iter().map(|child| (child.id.clone(), child.title.clone())).collect::<Vec<_>>(), &mut decision).await?;
        } else if let Some(recipe) = &recipe {
            match decision.mode.as_str() {
                "exact" if decision.needs_confirmation => self.offer(&project, recipe, &mut decision).await?,
                "exact" => match self.apply(&project, recipe, &mut decision).await? {
                    None => {
                        self.remember_match(&decision);
                        return Ok(RecipeStart { decision: Some(decision), hint: None });
                    }
                    context => failure = context,
                },
                "adapt" => self.offer_adapted(&site, recipe, message, &mut decision).await,
                _ => {}
            }
        }
        self.remember_match(&decision);
        let hint = self.hint(&decision, recipe.as_ref(), &site, &turn.session_id).await?;
        Ok(RecipeStart { decision: Some(decision), hint: joined([failure, Some(hint)]) })
    }

    /// Several recipes together always ask first.
    async fn offer_all(&self, project: &Project, children: &[(String, String)], decision: &mut RecipeDecision) -> Result<()> {
        decision.needs_confirmation = true;
        let mut texts: Vec<String> = decision.preview.take().filter(|text| !text.is_empty()).into_iter().collect();
        let mut files = Vec::new();
        for (id, title) in children {
            let Some(preview) = self.preview(project, id, &IndexMap::new()).await? else { continue };
            if !preview.text.is_empty() {
                texts.push(format!("### {title}\n{}", preview.text));
            }
            files.extend(preview.entries.unwrap_or_default());
        }
        (decision.preview, decision.files) = (Some(texts.join("\n\n")), Some(files));
        Ok(())
    }

    /// Shows what the recipe would do.
    async fn offer(&self, project: &Project, recipe: &Recipe, decision: &mut RecipeDecision) -> Result<()> {
        let preview = self.preview(project, &recipe.id, &values_of(decision)).await?.unwrap_or_default();
        decision.preview = joined([decision.preview.take(), Some(preview.text)]);
        decision.files = Some(preview.entries.unwrap_or_default());
        Ok(())
    }

    /// Applies the recipe without a question, for the user has allowed that. Returns what the model has to know when it did not work out.
    async fn apply(&self, project: &Project, recipe: &Recipe, decision: &mut RecipeDecision) -> Result<Option<String>> {
        let done = self.replay(project, vec![recipe.id.clone()], How { slot_values: values_of(decision), ..How::default() }).await?.unwrap_or_default();
        if done.status == Replayed::Applied.as_str() {
            decision.undo_checkpoint_id = done.checkpoint_id;
            decision.what_if_branch = done.what_if_branch;
            decision.replay = Some(RecipeReplaySummary { status: done.status, applied_paths: done.applied_paths, reason: done.reason });
            return Ok(None);
        }
        let status = if done.status.is_empty() { Replayed::Refused.to_string() } else { done.status };
        (decision.mode, decision.why) = ("suggest".into(), format!("replay {status}; continuing with the model"));
        decision.replay = Some(RecipeReplaySummary { status, applied_paths: done.applied_paths, reason: done.reason });
        Ok(Some(done.failure_context.unwrap_or_default()))
    }

    /// MC-32: a model plans the change once, and the user sees the diff before anything is written.
    async fn offer_adapted(&self, site: &Site, recipe: &Recipe, message: &str, decision: &mut RecipeDecision) {
        match self.adapt(site, recipe, message).await {
            Ok(preview) => {
                decision.needs_confirmation = true;
                decision.preview = joined([decision.preview.take(), Some(preview.text())]);
                decision.files = Some(files_of(&preview));
            }
            Err(error) => (decision.mode, decision.why) = ("suggest".into(), format!("could not adapt the recipe ({error:#}); using it as a hint")),
        }
    }

    /// What the prompt says about the decision, and the recipe as a worked example.
    async fn hint(&self, decision: &RecipeDecision, recipe: Option<&Recipe>, site: &Site, session_id: &str) -> Result<String> {
        let mode = match decision.mode.as_str() {
            _ if decision.needs_confirmation => RecipeMode::Preview,
            "exact" => RecipeMode::Exact,
            "adapt" => RecipeMode::Adapt,
            "suggest" => RecipeMode::Suggest,
            _ => RecipeMode::Skip,
        };
        let (title, id) = recipe.map(|recipe| (recipe.title.as_str(), recipe.id.as_str())).unzip();
        let line = format!("{LAST_RECIPE_DECISION}: {}", recipe_line(mode, title.unwrap_or_default(), id, Some(&decision.why)));
        let Some(recipe) = recipe else { return Ok(line) };
        self.memory.memory.note_recipe(Some(session_id).filter(|id| !id.is_empty()), &recipe.id, &recipe.title);
        let stub = hint::stub(recipe, Some(&decision.why))?;
        if mode == RecipeMode::Skip {
            return Ok(format!("{line}\n{stub}"));
        }
        let example = hint::build(recipe, Some(&decision.why), site, Some(site), hint::MAX_CHARS).await?;
        Ok(format!("{line}\n{stub}\n\n{example}"))
    }

    fn remember_match(&self, decision: &RecipeDecision) {
        let best = decision.recipe.as_ref();
        let found = decision.matches.iter().flatten().find(|found| best.is_some_and(|best| best.id == found.id));
        let outcome = RecipeMatchOutcome {
            mode: decision.mode.clone(),
            why: decision.why.clone(),
            title: best.map(|best| best.title.clone()),
            score: best.map(|best| best.score),
            replayable: found.is_some_and(|found| found.replayable),
            at: clock::now_iso(),
        };
        self.audit(metrics::matched(outcome.replayable, best.map(|best| (best.title.as_str(), best.score))));
        self.state().last_match = Some(outcome);
    }

    pub(super) fn remember_capture(&self, outcome: RecipeCaptureOutcome) -> RecipeCaptureOutcome {
        let outcome = RecipeCaptureOutcome { at: clock::now_iso(), ..outcome };
        self.audit(metrics::capture(outcome.recipe_id.as_deref(), outcome.reason.as_deref().filter(|_| !outcome.captured)));
        let mut state = self.state();
        state.captures.push_back(outcome.clone());
        if state.captures.len() > CAPTURES {
            state.captures.pop_front();
        }
        outcome
    }

    pub(super) async fn end_turn(&self, turn: &FinishTurn, folder: &str) -> Option<RecipeCaptureOutcome> {
        let (start, is_refused) = {
            let mut state = self.state();
            (state.turns.remove(&turn.session_id), state.refused.remove(&turn.session_id))
        };
        if !self.is_on() {
            return None;
        }
        let outcome = match (turn.session_id.is_empty(), is_refused) {
            (true, _) => skipped("no_session"),
            (_, true) => skipped("user_refused"),
            _ => self.capture_turn(turn, start, folder).await.unwrap_or_else(|error| {
                LOG.warn(format_args!("The turn was not captured: {error:#}"));
                skipped("error")
            }),
        };
        Some(self.remember_capture(outcome))
    }

    async fn capture_turn(&self, turn: &FinishTurn, start: Option<TurnStart>, folder: &str) -> Result<RecipeCaptureOutcome> {
        let project = self.project_at(folder).await?;
        let site = Site { intent: intent(&turn.user_message), ..self.site(&project)? };
        let events = self.memory.journal.events(&turn.session_id);
        let tools: Vec<ToolCall> = turn
            .turn_tools
            .iter()
            .map(|tool| ToolCall { name: tool.name.clone(), args: tool.args.clone().unwrap_or_default(), is_done: tool.status == "done" })
            .collect();
        let (mark, mut checkpoint) = (start.as_ref().map(|start| start.mark), start.and_then(|start| start.checkpoint_id));
        let verify_command = self.verify_command();
        let outcome = self
            .capture(
                &site,
                &Turn {
                    project_id: &project.id,
                    session_id: &turn.session_id,
                    message: &turn.user_message,
                    events: &events,
                    mark,
                    start_checkpoint_id: checkpoint.as_deref(),
                    tools: &tools,
                    allows_commands: turn.allow_command_recipes == Some(true),
                    include: &[],
                    verify_command: &verify_command,
                },
            )
            .await?;
        if checkpoint.is_none() {
            // The first edit of a turn makes one when there is none.
            let own = events.iter().filter(|event| mark.is_some_and(|mark| event.episodic_id > mark));
            checkpoint = own.filter_map(|event| event.workspace_checkpoint_id.clone()).find(|id| !id.is_empty());
        }
        self.state().last_turn = Some(LastTurn { session_id: turn.session_id.clone(), message: turn.user_message.clone(), checkpoint_id: checkpoint });
        Ok(outcome)
    }

    fn verify_command(&self) -> String {
        js::trim(self.editor.setting(VERIFY_COMMAND).as_str().unwrap_or_default()).to_owned()
    }

    async fn capture(&self, site: &Site, turn: &Turn<'_>) -> Result<RecipeCaptureOutcome> {
        let memories = self.memory.memory.memories();
        Ok(match capture(self.memory.brain(), turn, site, Some(&*memories), clock::now_ms()).await? {
            Outcome::Captured { recipe, is_new, .. } => {
                LOG.info(format_args!("{} recipe {} ({} steps)", if is_new { "Captured" } else { "Already had" }, recipe.short_id(), recipe.steps.len()));
                captured(&recipe, is_new)
            }
            Outcome::Skipped(reason) => {
                LOG.debug(format_args!("Not captured: {reason}"));
                skipped(reason.as_str())
            }
        })
    }

    /// Makes a recipe of the last turn or of a checkpoint, because the user says so (P3.4).
    pub(super) async fn save(&self, request: RecipeSave) -> RecipeCaptureOutcome {
        let saved = if !self.is_on() {
            skipped("disabled")
        } else {
            self.save_now(request).await.unwrap_or_else(|error| {
                LOG.warn(format_args!("The recipe was not saved: {error:#}"));
                skipped("error")
            })
        };
        self.remember_capture(saved)
    }

    async fn save_now(&self, request: RecipeSave) -> Result<RecipeCaptureOutcome> {
        let last = self.state().last_turn.clone();
        let message = request.intent.or_else(|| Some(last.as_ref()?.message.clone())).unwrap_or_default();
        let message = js::trim(&message);
        if message.is_empty() {
            return Ok(skipped("no_intent"));
        }
        let project = self.project().await?;
        let mut site = Site { intent: intent(message), ..self.site(&project)? };
        let base = match request.checkpoint_id.filter(|id| !id.is_empty()) {
            // What led to the checkpoint.
            Some(id) => {
                let Some(folder) = self.window()?.checkpoints.manager.folder_of(&id) else { return Ok(skipped("no_checkpoint")) };
                let history = folder.engine.chronological();
                let at = history.iter().position(|checkpoint| checkpoint.id == id);
                let Some(before) = at.and_then(|at| history.get(at.checked_sub(1)?)).map(|before| before.id.clone()) else { return Ok(skipped("no_changes")) };
                site.changes = changes_between(&folder, before.clone(), id).await?;
                if site.changes.is_none() {
                    return Ok(skipped("no_changes"));
                }
                before
            }
            // What the last turn did.
            None => match last.as_ref().and_then(|last| last.checkpoint_id.clone()) {
                Some(before) => before,
                None => return Ok(skipped("no_checkpoint")),
            },
        };
        if request.user_accepted == Some(false) {
            return Ok(skipped("no_oracle"));
        }
        let given = request.session_id.filter(|id| !id.is_empty());
        let session_id = given.or_else(|| Some(last?.session_id)).unwrap_or_else(|| "manual".into());
        let verify_command = self.verify_command();
        // The word of the user stands for the check.
        let oracle =
            Verdict { kind: OracleKind::User, passed: true, command: Some(verify_command.clone()).filter(|command| !command.is_empty()), signature: None };
        let include = request.paths.unwrap_or_default();
        let event = Event {
            session_id: session_id.clone(),
            kind: EventKind::ToolSuccess,
            tool_name: Some(tool_names::EDIT_FILE.into()),
            files: vec!["*".into()],
            workspace_checkpoint_id: Some(base.clone()),
            oracle: Some(oracle),
            ok: true,
            ..Event::default()
        };
        let turn = Turn {
            project_id: &project.id,
            session_id: &session_id,
            message,
            events: &[Recorded { event, episodic_id: 1 }],
            mark: Some(0),
            start_checkpoint_id: Some(&base),
            tools: &[],
            allows_commands: true,
            include: &include,
            verify_command: &verify_command,
        };
        let outcome = self.capture(&site, &turn).await?;
        let Some(id) = outcome.recipe_id.clone() else { return Ok(outcome) };
        let stored = self.db(move |db| {
            if let Err(error) = promotion::accept(db, &id, clock::now_ms()) {
                LOG.warn(format_args!("The recipe stays a candidate: {error:#}"));
            }
            store::must_get(db, &id)
        });
        Ok(captured(&stored.await?, outcome.created == Some(true)))
    }

    /// The user does not want the recipe of the last turn, or that the turn that runs becomes one (P3.5).
    pub(super) async fn refuse(&self, session_id: Option<&str>) -> RecipeCaptureOutcome {
        let last = {
            let mut state = self.state();
            if let Some(id) = session_id.filter(|id| state.turns.contains_key(*id)) {
                state.refused.insert(id.into());
            }
            state.captures.back().cloned().filter(|last| last.captured)
        };
        if let Some(id) = last.as_ref().and_then(|last| last.recipe_id.as_deref()).filter(|_| self.has_memory()) {
            if let Err(error) = self.set_status(id, Status::Retired.as_str()).await {
                LOG.warn(format_args!("The recipe is still there: {error:#}"));
            }
            self.not_this(id, last.as_ref().and_then(|last| last.title.as_deref())).await;
        }
        self.remember_capture(skipped("user_refused"))
    }
}

/// The values of the slots that the decision found.
fn values_of(decision: &RecipeDecision) -> IndexMap<String, String> {
    let slots = decision.slots.iter().flatten();
    slots.filter_map(|slot| Some((slot.name.clone(), slot.value.clone().filter(|value| !value.is_empty())?))).collect()
}
