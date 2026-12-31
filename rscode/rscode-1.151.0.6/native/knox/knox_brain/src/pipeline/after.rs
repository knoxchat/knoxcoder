// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What an answer leaves in memory without a model: φ₄ learns what the turn stated and φ₅ links it (`runPostTurn`).

use super::phases::Phase;
use super::session::Session;
use crate::extraction::{self, Extracted, Message, Turn, rules};
use crate::recipes::surface::Coverage;
use crate::retrieval::patterns;
use crate::store::{Db, LOG};
use crate::summary_tree;
use crate::types::{BrainTask, LearnPatternInput};
use anyhow::Result;
use knox_types::protocol::brain::BrainPhase;
use knox_util::js;
use std::collections::HashSet;

/// A pattern of code is learned from what the last two hours stored.
const NEW_PATTERNS: &str = "SELECT id, title, content FROM brain_semantic
      WHERE source_session_id = ? AND category = 'code_pattern' AND created_at > datetime('now', '-2 hours')";
const SIGNATURE_CHARS: usize = 120;
const SIGNATURE_CHARS_MIN: usize = 20;
const HINT_CHARS: usize = 80;

/// What was said in a turn. `text` is all of it, for callers that do not know its parts.
#[derive(Clone, Copy, Debug, Default)]
pub struct Said<'a> {
    pub text: &'a str,
    /// Who said `text`; `assistant` when empty.
    pub role: &'a str,
    pub parts: Turn<'a>,
}

impl Said<'_> {
    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && !self.has_parts()
    }

    fn has_parts(&self) -> bool {
        [self.parts.user, self.parts.assistant, self.parts.tools].iter().any(|part| !js::trim(part).is_empty())
    }
}

/// φ₄ and φ₅ of a turn, with what they learned.
pub fn run(db: &Db, session: &mut Session, id: &str, said: &Said<'_>) -> (Vec<Phase>, Extracted) {
    let (consolidation, learned) = consolidate(db, session, Some(id), said);
    let storage = store(db, Some(id), said, learned);
    (vec![consolidation, storage], learned)
}

/// φ₄.
pub fn consolidate(db: &Db, session: &mut Session, id: Option<&str>, said: &Said<'_>) -> (Phase, Extracted) {
    let mut learned = Extracted::default();
    let phase = Phase::run(BrainPhase::Consolidation, || {
        let Some(id) = id else { return Ok(("skipped (no session)".into(), None)) };
        if said.is_empty() {
            return Ok(("skipped (no turn content)".into(), None));
        }
        learned = learn(db, session, id, said)?;
        Ok((format!("{} semantic, {} entities", learned.facts, learned.entities), None))
    });
    (phase, learned)
}

fn learn(db: &Db, session: &mut Session, id: &str, said: &Said<'_>) -> Result<Extracted> {
    let (messages, opened): (&mut usize, &mut Option<BrainTask>) = (&mut session.messages, &mut session.opened);
    let learned = if said.has_parts() {
        extraction::read_turn(db, id, &said.parts, messages, opened)?
    } else if let Some((user, assistant)) = rules::split_labels(said.text) {
        extraction::read_turn(db, id, &Turn { user, assistant, tools: "" }, messages, opened)?
    } else {
        let role = if said.role.is_empty() { "assistant" } else { said.role };
        extraction::read(db, &Message { session_id: id, role, content: said.text, src: None, row: None }, messages, opened)?
    };
    if learned.facts > 0 {
        session.goal.note_knowledge(js::truncate(said.text, HINT_CHARS));
    }
    Ok(learned)
}

/// φ₅ (`persistToLongTerm`): the turns go under the summary tree, and code patterns that no recipe has become learning patterns.
pub fn store(db: &Db, id: Option<&str>, said: &Said<'_>, learned: Extracted) -> Phase {
    Phase::run(BrainPhase::LongTermStorage, || {
        let Some(id) = id else { return Ok(("skipped (no session)".into(), None)) };
        let linked = summary_tree::ingest_session(db, id)?;
        if learned.facts == 0 && learned.entities == 0 {
            let detail = match linked {
                0 if said.text.is_empty() => "skipped (no extraction)".into(),
                0 => "no new knowledge to persist".into(),
                linked => format!("M₃/M₄ tree linked {linked} (no new extract)"),
            };
            return Ok((detail, None));
        }
        let of_session: Vec<(Option<i64>,)> = db.rows(
            "SELECT memory_id FROM brain_recipes WHERE status IN ('candidate', 'verified', 'quarantined')
                AND (source_session_id = ?1 OR memory_id IN (SELECT id FROM brain_semantic WHERE source_session_id = ?1))",
            [id],
        )?;
        let facts_of_recipes: HashSet<i64> = of_session.iter().filter_map(|(memory,)| *memory).collect();
        let recipes = Coverage::load(db)?;
        let mut patterns = 0;
        for (fact, title, content) in db.rows::<(i64, String, String)>(NEW_PATTERNS, [id])? {
            let is_of_recipe = recipes.memory_ids.contains(&fact) || facts_of_recipes.contains(&fact) || recipes.covers(&[&title, &content]);
            if !is_of_recipe && learn_pattern(db, &recipes, js::truncate(&title, 80), js::truncate(&content, 300)) {
                patterns += 1;
            }
        }
        // Sleep sets the tiers, so nothing is promoted here (MEM-15).
        Ok((format!("M₄ promoted 0, M₅ recipes {}, leftover procedural {patterns}, compressed {linked}", of_session.len()), None))
    })
}

/// A way of working that went well (`BasalGanglia.recordSuccess`), unless a recipe has it (MEM-37).
fn learn_pattern(db: &Db, recipes: &Coverage, signature: &str, description: &str) -> bool {
    if recipes.covers(&[signature, description]) {
        return false;
    }
    let pattern = LearnPatternInput {
        goal_type: "coding".into(),
        pattern_signature: signature.into(),
        description: description.into(),
        success: true,
        ..LearnPatternInput::default()
    };
    patterns::learn(db, &pattern).inspect_err(|error| LOG.warn(format_args!("a pattern was not learned: {error:#}"))).is_ok()
}

/// Notes that a turn taught something, as a pattern with its first words.
pub fn learn_from_turn(db: &Db, said: &Said<'_>, learned: Extracted) -> Result<()> {
    if (learned.facts == 0 && learned.entities == 0) || !db.config().learning_enabled {
        return Ok(());
    }
    let words: Vec<&str> = js::truncate(said.text, SIGNATURE_CHARS).split(js::is_space).filter(|word| !word.is_empty()).collect();
    let signature = words.join(" ");
    if js::len(&signature) >= SIGNATURE_CHARS_MIN {
        let description = format!("Turn extraction: {} semantic, {} entities", learned.facts, learned.entities);
        learn_pattern(db, &Coverage::load(db)?, &signature, &description);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::{recipe, write};
    use crate::recipes::{NewRecipe, Status, store as recipes};
    use crate::store::{learning, semantic};
    use crate::testing::{TestBrain, new_fact, session, turn};
    use crate::types::{SemanticCategory, StoreInput};

    const HOW_TO: &str = "set up login with a session cookie";

    fn learned() -> Extracted {
        Extracted { facts: 1, ..Extracted::default() }
    }

    fn pattern(db: &Db, title: &str, content: &str) -> i64 {
        semantic::insert(db, &StoreInput { category: SemanticCategory::CodePattern, session_id: Some("s".into()), ..new_fact(title, content) }).unwrap()
    }

    fn add_recipe(db: &Db, intent: &str, memory_id: Option<i64>) {
        let new = NewRecipe {
            project_id: "p".into(),
            title: intent.into(),
            intent_text: intent.into(),
            intent_fingerprint: crate::recipes::intent::fingerprint(intent).key,
            oracle: recipe("x").oracle,
            steps: vec![write(&format!("src/{}.ts", js::len(intent)), "h")],
            source_session_id: Some("s".into()),
            memory_id,
            ..NewRecipe::default()
        };
        recipes::transition(db, &recipes::create(db, &new).unwrap().0.id, Status::Verified).unwrap();
    }

    fn patterns(db: &Db) -> i64 {
        db.count("SELECT COUNT(*) FROM brain_learning_patterns", []).unwrap()
    }

    /// MEM-09, MEM-37.
    #[test]
    fn a_pattern_is_learned_unless_a_recipe_has_it() {
        let brain = TestBrain::new();
        let db = brain.db();
        session(&db, "s");
        let detail = || store(&db, Some("s"), &Said::default(), learned()).detail.split(", compressed").next().unwrap().to_owned();
        pattern(&db, "Unlinked pattern signature", "no recipe has this way of working yet");
        assert_eq!(detail(), "M₄ promoted 0, M₅ recipes 0, leftover procedural 1");
        assert_eq!(patterns(&db), 1);

        db.batch("DELETE FROM brain_semantic; DELETE FROM brain_learning_patterns").unwrap();
        let linked = pattern(&db, "Linked pattern signature", "this one stands for a recipe");
        add_recipe(&db, "export the report as parquet", Some(linked));
        pattern(&db, "Setup login workflow", HOW_TO);
        add_recipe(&db, HOW_TO, None);
        assert_eq!(detail(), "M₄ promoted 0, M₅ recipes 2, leftover procedural 0");
        assert_eq!(patterns(&db), 0);
        assert!(learn_pattern(&db, &Coverage::load(&db).unwrap(), "Another signature", "nothing has it yet"));
    }

    /// MEM-05: a node points to the turns, which stay as they are.
    #[test]
    fn turns_go_under_the_tree_and_keep_their_text() {
        let brain = TestBrain::new();
        let db = brain.db();
        session(&db, "s");
        let text = "The staging proxy listens on port 9100 and nothing else does.";
        let id = turn(&db, "s", "user", text);
        let said = Said { text, ..Said::default() };
        assert_eq!(store(&db, Some("s"), &said, Extracted::default()).detail, "M₃/M₄ tree linked 1 (no new extract)");
        assert_eq!(store(&db, Some("s"), &said, Extracted::default()).detail, "no new knowledge to persist");
        assert_eq!(store(&db, None, &said, learned()).detail, "skipped (no session)");
        let leaves: Vec<String> = db.values("SELECT leaf_id FROM brain_summary_tree WHERE leaf_type = 'episodic'", []).unwrap();
        assert_eq!(leaves, [id.to_string()]);
        let kept: Option<String> = db.value("SELECT content FROM brain_episodic WHERE id = ?", [id]).unwrap();
        assert_eq!(kept.as_deref(), Some(text));
    }

    /// `Hippocampus.encode`.
    #[test]
    fn a_labelled_text_is_read_as_the_two_who_spoke() {
        let brain = TestBrain::new();
        let db = brain.db();
        session(&db, "s");
        let mut held = Session::new(&db.config(), 32_000);
        let text = "User: We decided to use SQLite for the memory store.\nAssistant: I'll update the file and let you know when it is done.";
        let (phases, learned) = run(&db, &mut held, "s", &Said { text, role: "assistant", ..Said::default() });
        assert_eq!((phases.len(), learned.facts), (2, 1));
        let facts: Vec<(String, String)> = db.rows("SELECT category, src FROM brain_semantic", []).unwrap();
        assert_eq!(facts, [("decision".to_owned(), "user".to_owned())]);
        assert!(held.goal.knowledge().is_some() && held.goal.get().is_none());
        let (phases, _) = run(&db, &mut held, "s", &Said::default());
        assert_eq!(phases[0].detail, "skipped (no turn content)");
    }

    #[test]
    fn what_a_turn_taught_becomes_a_pattern_with_its_first_words() {
        let brain = TestBrain::new();
        let db = brain.db();
        let said = Said { text: "We decided   to use SQLite for the memory store.", ..Said::default() };
        learn_from_turn(&db, &said, Extracted::default()).unwrap();
        assert_eq!(patterns(&db), 0);
        learn_from_turn(&db, &said, learned()).unwrap();
        let known = learning::patterns(&db, None, 10).unwrap();
        assert!(known[0].pattern_signature.starts_with("We decided to use SQLite"), "{}", known[0].pattern_signature);
        db.save_config("learning_enabled", "false").unwrap();
        learn_from_turn(&db, &Said { text: "We decided to use Postgres for the billing store.", ..said }, learned()).unwrap();
        assert_eq!(patterns(&db), 1);
    }
}
