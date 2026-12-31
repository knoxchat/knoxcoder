// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MC-17: the fact that describes a verified recipe, so that recall finds the recipe by its request (`memoryLink.ts`).
//!
//! It holds paths and counts, never the contents of files, and the line `recipe_id: <sha256>`, because a fact has no
//! column for it. `brain_recipes.memory_id` points back.

use super::{Recipe, SlotKind, Status, StepKind, store};
use crate::brain::Brain;
use crate::entity_names;
use crate::store::outcomes::Outcomes;
use crate::store::{Db, LOG, semantic, sessions};
use crate::types::{AddEdgeInput, AddEntityInput, SemanticCategory, StoreInput};
use anyhow::Result;
use async_trait::async_trait;
use knox_util::js;
use knox_util::redact::redact_secrets;
use regex::Regex;
use std::collections::HashSet;
use std::sync::LazyLock;

const LISTED_MAX: usize = 12;
const TITLE_MAX: usize = 120;

/// What the rest of the Memory Brain does with a fact and with the knowledge graph.
#[async_trait]
pub trait Memories: Send + Sync {
    /// Stores a fact as any other (`BrainManager.store`) and returns its id, or that of the fact it repeats.
    async fn store(&self, fact: StoreInput) -> Result<i64>;
    /// `KnowledgeGraph.addEntity`: the id of the thing under its canonical name.
    fn add_entity(&self, db: &Db, entity: &AddEntityInput) -> Result<i64>;
    /// `KnowledgeGraph.addEdge`: an edge that is there already gets stronger.
    fn add_edge(&self, db: &Db, edge: &AddEdgeInput) -> Result<i64>;
}

/// The recipe that a fact describes.
pub fn recipe_id(content: &str) -> Option<&str> {
    content.lines().filter_map(|line| line.strip_prefix("recipe_id: ")).find(|id| is_sha256(id))
}

pub(super) fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether a fact is proven (`recipeMemoryIsVerified`): a recipe or a turn that worked shows it, a revert disproves it.
/// `None` when nothing is known.
pub fn is_verified(content: &str, outcomes: Option<Outcomes>) -> Option<bool> {
    let Outcomes { verified, reverted } = outcomes.unwrap_or_default();
    if reverted > 0 { Some(false) } else { (verified > 0 || recipe_id(content).is_some()).then_some(true) }
}

/// The fact that describes a recipe.
pub fn describe(recipe: &Recipe) -> StoreInput {
    let request = if recipe.intent_text.is_empty() { &recipe.title } else { &recipe.intent_text };
    let mut lines = vec![format!("Verified recipe: {request}")];
    let files = recipe.steps.iter().filter_map(|step| Some(format!("{} {}", if step.kind == StepKind::DeleteFile { '-' } else { '+' }, step.file()?)));
    let files: Vec<String> = files.collect();
    lines.extend(files.iter().take(LISTED_MAX).cloned());
    if files.len() > LISTED_MAX {
        lines.push(format!("... and {} more files", files.len() - LISTED_MAX));
    }
    let commands = recipe.steps.iter().filter(|step| !step.is_file()).filter_map(|step| step.command.as_deref());
    lines.extend(commands.filter(|command| !command.is_empty()).map(|command| format!("$ {command}")));
    if let Some(oracle) = &recipe.oracle {
        let command = oracle.command.as_deref().filter(|command| !command.is_empty()).map(|command| format!(" ({command})"));
        lines.push(format!("Verified by: {}{}", oracle.kind, command.unwrap_or_default()));
    }
    if !recipe.slots.is_empty() {
        lines.push(format!("Varies by: {}", recipe.slots.iter().map(|slot| slot.name.as_str()).collect::<Vec<_>>().join(", ")));
    }
    lines.push(format!("recipe_id: {}", recipe.id));
    let title = format!("Recipe: {}", if recipe.title.is_empty() { &recipe.intent_fingerprint } else { &recipe.title });
    StoreInput {
        category: SemanticCategory::Workflow,
        title: js::truncate(&redact_secrets(&title), TITLE_MAX).to_owned(),
        content: redact_secrets(&lines.join("\n")).into_owned(),
        importance: Some(0.7),
        session_id: recipe.source_session_id.clone().filter(|id| !id.is_empty()),
        ..StoreInput::default()
    }
}

/// Stores the fact of a verified recipe, once. A fact that is gone is stored again (MC-85): an older copy of the database
/// may have come back, and ids are never used twice.
pub async fn link(brain: &Brain, recipe: Recipe, memories: &dyn Memories) -> Result<Recipe> {
    if recipe.status != Status::Verified {
        return Ok(recipe);
    }
    let mut fact = describe(&recipe);
    {
        let db = brain.db()?;
        if let Some(id) = recipe.memory_id
            && semantic::get(&db, id)?.is_some()
        {
            return Ok(recipe);
        }
        // A recipe may outlive its conversation, and one that was saved by hand has none.
        if let Some(id) = &fact.session_id
            && sessions::get(&db, id)?.is_none()
        {
            fact.session_id = None;
        }
    }
    let memory_id = memories.store(fact).await?;
    let db = brain.db()?;
    let linked = store::set_memory_id(&db, &recipe.id, Some(memory_id))?;
    if let Err(error) = db.atomic(|| associate(&db, &linked, memories)) {
        LOG.warn(format!("The graph did not get the files of recipe {}: {error:#}", linked.short_id()));
    }
    Ok(linked)
}

/// Links every verified recipe that lost its fact (MEM-36), as after a rollback; how many. One that fails is logged and stays
/// without.
pub async fn link_lost(brain: &Brain, memories: &dyn Memories) -> usize {
    let query = store::Query { statuses: Some(&[Status::Verified]), ..store::Query::default() };
    let recipes = brain.db().and_then(|db| store::list_all(&db, &query)).unwrap_or_else(|error| {
        LOG.warn(format!("Recipes without a fact are not looked for: {error:#}"));
        Vec::new()
    });
    let mut linked = 0;
    for recipe in recipes {
        let (before, name) = (recipe.memory_id, recipe.short_id().to_owned());
        match link(brain, recipe, memories).await {
            Ok(recipe) => linked += usize::from(recipe.memory_id != before),
            Err(error) => LOG.warn(format!("Recipe {name} stays without a fact: {error:#}")),
        }
    }
    linked
}

/// Files, symbols and packages of a recipe for the knowledge graph.
fn entities(recipe: &Recipe) -> Vec<AddEntityInput> {
    static SYMBOL: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^[A-Z][A-Za-z0-9]{2,}$"));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut add = |name: &str, kind: &str, description: String, confidence: f64| {
        let name = js::trim(name);
        if js::len(name) >= 3 && !entity_names::is_common_noun(name) && seen.insert(format!("{kind}:{}", name.to_lowercase())) {
            let (name, entity_type) = (name.to_owned(), kind.to_owned());
            out.push(AddEntityInput { name, entity_type, description: Some(description), confidence: Some(confidence), ..AddEntityInput::default() });
        }
    };
    for path in recipe.steps.iter().filter_map(|step| step.file()).map(|path| path.replace('\\', "/")) {
        add(&path, "file", "File touched by a verified recipe".into(), 0.8);
        let name = path.rsplit('/').next().unwrap_or_default();
        let stem = name.rsplit_once('.').filter(|(_, extension)| !extension.is_empty()).map_or(name, |(stem, _)| stem);
        if SYMBOL.is_match(stem) {
            add(stem, "class", "Symbol from a verified recipe path".into(), 0.65);
        }
    }
    for check in recipe.preconditions.iter().filter(|check| matches!(check.kind.as_str(), "framework" | "dependency" | "language")) {
        add(&check.value, "technology", format!("Recipe {}", check.kind), 0.75);
    }
    for package in recipe.slots.iter().filter(|slot| slot.kind == SlotKind::Package).flat_map(|slot| &slot.examples) {
        add(package, "technology", "Recipe package slot".into(), 0.6);
    }
    out
}

fn associate(db: &Db, recipe: &Recipe, memories: &dyn Memories) -> Result<()> {
    let ids = entities(recipe).iter().map(|entity| memories.add_entity(db, entity)).collect::<Result<Vec<i64>>>()?;
    for pair in ids.windows(2) {
        let (source_entity_id, target_entity_id, relationship) = (pair[0], pair[1], "recipe_co_touched".into());
        memories.add_edge(db, &AddEdgeInput { source_entity_id, target_entity_id, relationship, weight: Some(0.4), ..AddEdgeInput::default() })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::{Facts, recipe, write};
    use crate::recipes::{NewRecipe, Oracle, OracleKind, Precondition, Slot, Step};
    use crate::testing::TestBrain;

    fn button() -> Recipe {
        Recipe {
            slots: vec![Slot { name: "componentName".into(), kind: SlotKind::Identifier, ..Slot::default() }],
            steps: vec![write("src/Button.tsx", &"a".repeat(64)), Step::command("npm test")],
            oracle: Some(Oracle { kind: OracleKind::Build, passed_at: String::new(), command: Some("npm run build".into()) }),
            ..recipe("Create a Button component")
        }
    }

    #[test]
    fn the_fact_tells_what_the_recipe_does_and_no_contents() {
        let fact = describe(&button());
        assert_eq!((fact.category, fact.title.as_str(), fact.importance), (SemanticCategory::Workflow, "Recipe: Create a Button component", Some(0.7)));
        assert_eq!(
            fact.content,
            format!(
                "Verified recipe: Create a Button component\n+ src/Button.tsx\n$ npm test\nVerified by: build (npm run build)\nVaries by: componentName\nrecipe_id: {}",
                button().id
            )
        );
        assert_eq!(recipe_id(&fact.content), Some(button().id.as_str()));
        let secret = "sk-abcdefghijklmnopqrstuvwxyz123456";
        assert!(!describe(&Recipe { intent_text: format!("use key {secret} for Button"), ..button() }).content.contains(secret));
        let many = Recipe { steps: (0..14).map(|n| write(&format!("{n}.ts"), "h")).collect(), ..button() };
        assert!(describe(&many).content.contains("\n+ 11.ts\n... and 2 more files\n"));
    }

    #[test]
    fn only_a_line_of_its_own_names_a_recipe() {
        let id = "f".repeat(64);
        assert_eq!(recipe_id(&format!("a\nrecipe_id: {id}\nb")), Some(id.as_str()));
        for content in ["recipe_id: nope".into(), String::new(), format!("text recipe_id: {id}"), format!("recipe_id: {id}0")] {
            assert_eq!(recipe_id(&content), None);
        }
    }

    #[test]
    fn a_recipe_is_proven_until_it_is_reverted() {
        let content = describe(&button()).content;
        let outcomes = |verified, reverted| Some(Outcomes { verified, reverted });
        assert_eq!(
            (is_verified(&content, None), is_verified(&content, outcomes(2, 0)), is_verified(&content, outcomes(1, 1))),
            (Some(true), Some(true), Some(false))
        );
        assert_eq!((is_verified("just a fact", outcomes(2, 0)), is_verified("just a fact", None)), (Some(true), None));
    }

    #[test]
    fn the_graph_gets_files_symbols_and_packages() {
        let recipe = Recipe {
            preconditions: vec![Precondition::new("framework", "react"), Precondition::new("file_exists", "package.json")],
            steps: vec![write("src/Button.tsx", "h"), write("src/index.ts", "h")],
            slots: vec![Slot { kind: SlotKind::Package, examples: vec!["lodash".into()], ..Slot::default() }],
            ..button()
        };
        let found: Vec<_> = entities(&recipe).into_iter().map(|entity| format!("{} {}", entity.entity_type, entity.name)).collect();
        assert_eq!(found, ["file src/Button.tsx", "class Button", "file src/index.ts", "technology react", "technology lodash"]);
    }

    /// MC-85.
    #[tokio::test]
    async fn a_recipe_is_linked_once_and_again_when_its_fact_is_gone() {
        let brain = TestBrain::new();
        let new =
            NewRecipe { project_id: "p1".into(), title: "Button".into(), intent_fingerprint: "button".into(), steps: button().steps, ..NewRecipe::default() };
        let oracle = button().oracle.map(|oracle| Oracle { passed_at: "2026-01-01T00:00:00.000Z".into(), ..oracle });
        let candidate = store::create(&brain.db(), &NewRecipe { oracle, ..new }).unwrap().0;
        let facts = Facts(&brain.brain);
        assert_eq!(link(&brain.brain, candidate.clone(), &facts).await.unwrap().memory_id, None);
        let verified = store::transition(&brain.db(), &candidate.id, Status::Verified).unwrap();
        let linked = link(&brain.brain, verified, &facts).await.unwrap();
        let first = linked.memory_id.unwrap();
        assert_eq!(recipe_id(&semantic::get(&brain.db(), first).unwrap().unwrap().content), Some(candidate.id.as_str()));
        assert_eq!(link(&brain.brain, linked.clone(), &facts).await.unwrap().memory_id, Some(first));
        assert_eq!(brain.db().count("SELECT COUNT(*) FROM brain_graph_edges WHERE relationship = 'recipe_co_touched'", []).unwrap(), 1);

        brain.db().run("DELETE FROM brain_semantic WHERE id = ?", [first]).unwrap();
        assert_eq!((link_lost(&brain.brain, &facts).await, link_lost(&brain.brain, &facts).await), (1, 0));
        let again = store::must_get(&brain.db(), &candidate.id).unwrap().memory_id;
        assert!(again.is_some_and(|id| id != first));
    }
}
