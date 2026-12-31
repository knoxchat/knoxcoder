// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Department needs of the store of recipes: a change that worked, kept to be repeated (`recipes.ts`, ORG-083).
//!
//! A ticket that resembles verified work starts with its recipe as a playbook. That is data: the seat still edits, and the check, the
//! review and the queue still decide. A recipe that has proved itself can become a skill, but only when the CEO says so.

use crate::board::EffectOutcome;
use crate::department::{LOG, Office, Proposal};
use crate::landing::RecipeUse;
use crate::memory::{files_in_scope, query_of};
use crate::session::Section;
use crate::types::*;
use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use knox_brain::recipes::matcher::Match;
use knox_brain::recipes::skill::{self, Home};
use knox_brain::recipes::{Recipe, Status, StepKind};
use knox_brain::store::outcomes::ReplayOutcome;
use knox_config::team_bundle::BundleFile;
use knox_util::js;
use knox_util::redact::contains_secret;
use std::path::Path;

/// A green landing that may become a recipe (ORG-186).
#[derive(Clone, Debug)]
pub struct RecipeCapture<'a> {
    pub intent: &'a str,
    pub checkpoint_id: &'a str,
    /// Path, text before and text after; `None` is no file.
    pub files: Vec<(&'a str, Option<&'a str>, Option<&'a str>)>,
    pub oracle: SoulOracle,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Captured {
    /// As a new one, or the bytes of an earlier one a second time.
    Recipe(RecipeUse),
    /// Why there is none.
    Skipped(String),
}

#[async_trait]
pub trait OrgRecipes: Send + Sync {
    /// The verified recipe that fits the text best.
    fn find(&self, message: &str, paths: &[String]) -> Result<Option<Match>>;
    fn get(&self, id: &str) -> Result<Option<Recipe>>;
    async fn capture(&self, landing: &RecipeCapture<'_>) -> Result<Captured>;
    /// The landing behind it was reverted (ORG-185). A second call changes nothing.
    fn undo(&self, recipe: &RecipeUse) -> Result<()>;

    /// The bytes that a step of a recipe writes (ORG-187); `None` when they are gone.
    async fn read_blob(&self, _hash: &str) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    /// Counts how a [replay](crate::replay) went.
    fn record_replay(&self, _recipe_id: &str, _outcome: ReplayOutcome) -> Result<()> {
        Ok(())
    }
}

/// Verified work that a ticket resembles.
#[derive(Clone, Debug)]
pub struct Playbook {
    pub matched: Match,
    pub section: Section,
}

/// The playbook of a ticket. Without one, or when the store fails, the engineer starts without it.
pub fn playbook_for(recipes: Option<&dyn OrgRecipes>, ticket: &Ticket) -> Option<Playbook> {
    let paths: Vec<String> = files_in_scope(&ticket.scope).map(str::to_string).collect();
    let found = recipes?.find(&query_of(ticket), &paths).inspect_err(|error| LOG.warn(format_args!("{}: no playbook: {error:#}", ticket.id)));
    let matched = found.ok()?.filter(|matched| matched.recipe.status == Status::Verified)?;
    let title = format!("Playbook: {}", matched.recipe.title);
    Some(Playbook { section: Section::new(js::truncate(&title, 200), describe(&matched)), matched })
}

/// The first twelve characters of an id, for people.
pub(crate) fn short(id: &str) -> &str {
    js::truncate(id, 12)
}

fn describe(matched: &Match) -> String {
    let (recipe, stats) = (&matched.recipe, &matched.recipe.stats);
    let mut lines = vec![
        format!("Verified work this ticket resembles (recipe {}, score {}; {}).", short(&recipe.id), matched.score, matched.why),
        format!("Track record: {} ok, {} reverted, {} failed verifies.", stats.ok, stats.reverted, stats.failed_verify),
    ];
    lines.extend(recipe.oracle.as_ref().map(|oracle| {
        let command = oracle.command.as_deref().filter(|command| !command.is_empty()).map(|command| format!(" `{command}`")).unwrap_or_default();
        format!("It was verified by: {}{command}.", oracle.kind.as_str())
    }));
    lines.push("Steps:".into());
    lines.extend(recipe.steps.iter().zip(1..).map(|(step, n)| match &step.command {
        Some(command) if !command.is_empty() => format!("{n}. run `{command}`"),
        _ if step.kind == StepKind::Command => format!("{n}. run ``"),
        _ => format!("{n}. {}{}", step.kind.as_str(), step.path.as_deref().filter(|path| !path.is_empty()).map(|path| format!(" {path}")).unwrap_or_default()),
    }));
    lines.push("Use it as a playbook, not a script: adapt every step to this ticket and its scope. Nothing is replayed for you.".into());
    lines.join("\n")
}

/// Asks the CEO whether a recipe becomes a skill (`proposeSkillFromRecipe`). `None` when it has not proved itself; a question that is
/// open is given again.
pub fn propose_skill(office: &Office, recipe: &Recipe, from: &str, reason: &str) -> Result<Option<DecisionRequest>> {
    let Some(skill) = skill::Proposal::new(recipe) else { return Ok(None) };
    let is_about_it = |decision: &DecisionRequest| {
        decision.effect.as_ref().is_some_and(|effect| effect.kind == DecisionEffectKind::SkillPromote && effect.target == recipe.id)
    };
    if let Some(open) = office.store.in_states::<DecisionRequest>(&["open"])?.into_iter().find(is_about_it) {
        return Ok(Some(open));
    }
    let question = format!("Make the verified workflow \"{}\" a skill named {}? {reason}", recipe.title, skill.name());
    let label = js::truncate(&format!("Add skill {}", skill.name()), 200).to_string();
    let proposal = Proposal {
        from,
        question: js::trim(&question).into(),
        approve: (label, Some("Written to ~/.knoxcoder/skills; every agent can load it.".into())),
        decline: ("Keep it as a recipe", None),
        advice: Some(true),
        blocking: Vec::new(),
        effect: DecisionEffect {
            kind: DecisionEffectKind::SkillPromote,
            target: recipe.id.clone(),
            data: Some([("name".to_string(), skill.name().to_string())].into_iter().collect()),
        },
    };
    office.propose(proposal, "skill proposal").map(Some)
}

/// Applies a `skill.promote` that the CEO approved (`registerSkillPromotion`). The recipe may have failed since; a skill that is there
/// stays as it is.
pub fn promote_skill(recipes: &dyn OrgRecipes, skills: &Path, effect: &DecisionEffect) -> Result<EffectOutcome> {
    let id = short(&effect.target);
    let recipe = recipes.get(&effect.target)?.with_context(|| format!("recipe {id} no longer exists"))?;
    let Some(skill) = skill::Proposal::new(&recipe) else { bail!("recipe {id} is no longer eligible (reverted or failed since)") };
    let path = skill.write(Home::Global(skills)).map_err(|error| anyhow!("skill {} not written: {error}", skill.name()))?;
    let shown = skills.parent().and_then(|home| path.strip_prefix(home).ok()).unwrap_or(&path);
    Ok(EffectOutcome { message: format!("Skill {} written to {}", skill.name(), shown.display()), changed: Vec::new() })
}

/// Recipes that have proved themselves, as skills for the bundle of a team (`recipeSkillFiles`, ORG-144). Of two with one name, the recipe
/// with the first id counts. [`knox_config::team_bundle::export`] leaves out those of which the project has its own.
pub fn team_skills(recipes: &[Recipe]) -> Vec<BundleFile> {
    let mut sorted: Vec<&Recipe> = recipes.iter().collect();
    sorted.sort_by(|a, b| js::locale_compare(&a.id, &b.id));
    let mut skills: Vec<BundleFile> = Vec::new();
    for skill in sorted.into_iter().filter_map(skill::Proposal::new) {
        let path = format!("skills/{}/SKILL.md", skill.name());
        if !contains_secret(skill.content()) && !skills.iter().any(|known| known.path == path) {
            skills.push(BundleFile { path, content: skill.content().into() });
        }
    }
    skills
}
