// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Recipes are level M₅ of the memory (MEM-09, MEM-37; `m5Surface.ts` and the part of `MemoryHierarchy.ts` about M₅).
//!
//! What the brain learned beside them, procedures and patterns, gives way to a recipe with the same intent: it is neither
//! shown nor counted. A recipe in quarantine still owns its intent, a retired one does not.

use super::intent;
use crate::store::Db;
use anyhow::Result;
use knox_util::js;
use std::collections::HashSet;

const KEPT: &str = "status IN ('candidate', 'verified', 'quarantined')";

/// The intents that recipes own.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    fingerprints: HashSet<String>,
    /// The facts of the recipes.
    pub memory_ids: HashSet<i64>,
}

impl Coverage {
    pub fn load(db: &Db) -> Result<Self> {
        let mut out = Self::default();
        out.add(&rows(db)?);
        Ok(out)
    }

    fn add(&mut self, recipes: &[Row]) {
        for (title, intent_text, fingerprint, memory_id) in recipes {
            let derived = joined(&[title, intent_text]);
            self.fingerprints.extend([js::trim(fingerprint).to_owned(), derived].into_iter().filter(|key| !key.is_empty()));
            self.memory_ids.extend(memory_id.filter(|id| *id > 0));
        }
    }

    /// Whether a recipe has the intent of the text. English and Chinese words for the same have one fingerprint.
    pub fn owns(&self, text: &str) -> bool {
        !self.fingerprints.is_empty() && self.fingerprints.contains(&intent::fingerprint(text).key)
    }

    /// Whether a recipe has the intent of one of the texts, or of all together: those of a procedure or a pattern.
    pub fn covers(&self, texts: &[&str]) -> bool {
        self.fingerprints.contains(&joined(texts)) || texts.iter().any(|text| self.owns(text))
    }
}

/// `leftoverIntentFingerprint`
fn joined(texts: &[&str]) -> String {
    let texts: Vec<&str> = texts.iter().copied().filter(|text| !js::trim(text).is_empty()).collect();
    intent::fingerprint(&texts.join(" ")).key
}

type Row = (String, String, String, Option<i64>);

fn rows(db: &Db) -> Result<Vec<Row>> {
    let sql = format!("SELECT COALESCE(title, ''), COALESCE(intent_text, ''), COALESCE(intent_fingerprint, ''), memory_id FROM brain_recipes WHERE {KEPT}");
    db.rows(&sql, [])
}

/// What recipes add to the addressable memory. The bytes of their blobs and the checkpoints are not part of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Footprint {
    pub tokens: usize,
    /// The facts that are counted here, so not in M₄.
    pub memory_ids: HashSet<i64>,
}

/// A recipe counts with its fact, once for all recipes that share it, and without a fact with its title and request.
/// Procedures count unless a recipe covers them.
pub fn footprint(db: &Db) -> Result<Footprint> {
    let recipes = rows(db)?;
    let mut out = Footprint::default();
    for (title, intent_text, _, memory_id) in &recipes {
        let fact = memory_id.filter(|id| *id > 0).map(|id| {
            db.value::<i64>(
                "SELECT (LENGTH(COALESCE(title, '')) + LENGTH(COALESCE(content, '')) + LENGTH(COALESCE(keywords, ''))) / 4 FROM brain_semantic
                  WHERE id = ? AND COALESCE(tombstoned_at, '') = ''",
                [id],
            )
            .map(|tokens| tokens.map(|tokens| (id, tokens as usize)))
        });
        match fact.transpose()?.flatten() {
            Some((id, tokens)) => out.tokens += if out.memory_ids.insert(id) { tokens } else { 0 },
            None => out.tokens += (js::len(title) + js::len(intent_text)) / 4,
        }
    }

    let mut coverage = Coverage::default();
    coverage.add(&recipes);
    let sql = "SELECT COALESCE(name, ''), COALESCE(description, ''), COALESCE(steps, ''), COALESCE(trigger_pattern, '') FROM brain_procedures";
    db.each(sql, [], |(name, description, steps, trigger): (String, String, String, String)| {
        if !coverage.covers(&[&name, &trigger, &description]) {
            out.tokens += [name, description, steps, trigger].iter().map(|text| js::len(text)).sum::<usize>() / 4;
        }
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{learning, reconcile};
    use crate::testing::TestBrain;
    use crate::types::{SemanticCategory, StoreInput, StoreProcedureInput};

    fn add(db: &Db, id: &str, title: &str, intent: &str, status: &str, memory_id: Option<i64>) {
        let sql = "INSERT INTO brain_recipes (id, title, intent_text, status, memory_id) VALUES (?, ?, ?, ?, ?)";
        db.run(sql, (id, title, intent, status, memory_id)).unwrap();
    }

    fn workflow(db: &Db, content: &str) -> (i64, usize) {
        let fact = StoreInput { category: SemanticCategory::Workflow, title: "Workflow once".into(), content: content.into(), ..StoreInput::default() };
        let id = reconcile::store(db, &fact).unwrap().id;
        let sql = "SELECT (LENGTH(title) + LENGTH(content) + LENGTH(keywords)) / 4 FROM brain_semantic WHERE id = ?";
        (id, db.count(sql, [id]).unwrap() as usize)
    }

    fn tokens(db: &Db) -> usize {
        footprint(db).unwrap().tokens
    }

    #[test]
    fn a_recipe_without_a_fact_counts_with_its_title_and_request() {
        let brain = TestBrain::new();
        let db = brain.db();
        let (title, request) = ("Replay login form", "scaffold the login form from the verified recipe");
        add(&db, "r-unlinked", title, request, "candidate", None);
        add(&db, "r-retired", "Retired should not count", "nor should this request", "retired", None);
        assert_eq!(footprint(&db).unwrap(), Footprint { tokens: (title.len() + request.len()) / 4, memory_ids: HashSet::new() });
    }

    #[test]
    fn a_shared_fact_counts_once_until_it_is_gone() {
        let brain = TestBrain::new();
        let db = brain.db();
        let (id, size) = workflow(&db, "linked-workflow-token-body-for-m5-once-counting");
        add(&db, "r-linked", "Replay auth", "replay the auth workflow", "verified", Some(id));
        add(&db, "r-shared", "Second recipe", "with the same fact", "quarantined", Some(id));
        assert_eq!(footprint(&db).unwrap(), Footprint { tokens: size, memory_ids: [id].into() });

        db.run("UPDATE brain_recipes SET status = 'retired' WHERE id = 'r-shared'", []).unwrap();
        assert_eq!(tokens(&db), size);
        db.run("UPDATE brain_semantic SET tombstoned_at = '2026-01-01' WHERE id = ?", [id]).unwrap();
        assert_eq!(footprint(&db).unwrap(), Footprint { tokens: ("Replay auth".len() + "replay the auth workflow".len()) / 4, memory_ids: HashSet::new() });
        db.run("UPDATE brain_recipes SET status = 'retired'", []).unwrap();
        assert_eq!(footprint(&db).unwrap(), Footprint::default());
    }

    #[test]
    fn a_procedure_counts_unless_a_recipe_covers_it() {
        let brain = TestBrain::new();
        let db = brain.db();
        let procedure = StoreProcedureInput {
            name: "Setup login workflow".into(),
            description: "counted when no recipe has its intent".into(),
            steps: vec!["step-one".into(), "step-two".into()],
            trigger_pattern: "how to setup the login workflow".into(),
            ..StoreProcedureInput::default()
        };
        learning::add_procedure(&db, &procedure).unwrap();
        let size = (procedure.name.len() + procedure.description.len() + r#"["step-one","step-two"]"#.len() + procedure.trigger_pattern.len()) / 4;
        add(&db, "r-other", "Has a blob", "blob bytes do not count", "verified", None);
        db.run("INSERT INTO brain_recipe_steps (recipe_id, seq, kind, path, blob_hash) VALUES ('r-other', 0, 'write_file', 'a.ts', ?)", ["a".repeat(64)])
            .unwrap();
        let other = ("Has a blob".len() + "blob bytes do not count".len()) / 4;
        assert_eq!(tokens(&db), other + size);
        add(&db, "r-same", "", "how to setup the login workflow", "candidate", None);
        assert_eq!(tokens(&db), other + "how to setup the login workflow".len() / 4);
    }

    #[test]
    fn a_recipe_owns_its_intent_in_any_words() {
        let brain = TestBrain::new();
        let db = brain.db();
        assert!(!Coverage::load(&db).unwrap().covers(&["", " "]));
        add(&db, "r", "", "how to setup the login workflow", "quarantined", Some(4));
        let coverage = Coverage::load(&db).unwrap();
        assert_eq!(coverage.memory_ids, [4].into());
        assert!(coverage.owns("how to setup the login workflow") && coverage.owns("the login workflow: how to SETUP"));
        assert!(coverage.covers(&["Setup login workflow", "how to setup the login workflow"]));
        assert!(!coverage.owns("hello") && !coverage.owns("") && !coverage.covers(&["rotate jwt refresh tokens"]));
    }
}
