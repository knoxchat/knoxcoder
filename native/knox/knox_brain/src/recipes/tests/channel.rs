// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! MEM-34: a request finds its recipes through the search index, never through a list of all of them.

use super::write;
use crate::recipes::matcher::{self, Request};
use crate::recipes::store::{self, CHANNEL_CAP, Query, Reach, Search};
use crate::recipes::{NewRecipe, Oracle, OracleKind, Recipe, Status, agent_view, intent, promotion};
use crate::store::Db;
use crate::testing::TestBrain;

const AT: i64 = 1_780_272_000_000;

fn verified(db: &Db, project: &str, title: &str, request: &str, path: &str, memory_id: Option<i64>) -> Recipe {
    let new = NewRecipe {
        project_id: project.into(),
        title: title.into(),
        intent_text: request.into(),
        intent_fingerprint: intent::fingerprint(request).key,
        steps: vec![write(path, path)],
        oracle: Some(Oracle { kind: OracleKind::Build, passed_at: "2026-01-01T00:00:00.000Z".into(), command: None }),
        memory_id,
        ..NewRecipe::default()
    };
    let (recipe, _) = store::create(db, &new).unwrap();
    promotion::accept(db, &recipe.id, AT).unwrap().0
}

fn oauth(db: &Db) -> Recipe {
    verified(db, "p1", "oauth jwt refresh", "oauth jwt refresh token omega", "src/auth/jwt.ts", None)
}

fn found(db: &Db, query: &str, memory_ids: &[i64]) -> Vec<String> {
    let search = Search { reach: Reach::VisibleIn("p1"), statuses: Some(&[Status::Verified]), query, memory_ids, ..Search::default() };
    store::search(db, &search).unwrap().into_iter().map(|recipe| recipe.title).collect()
}

#[test]
fn a_recipe_is_found_by_title_request_path_and_chinese_words() {
    let brain = TestBrain::new();
    let db = brain.db();
    oauth(&db);
    verified(&db, "p1", "unrelated lint", "add eslint config", "eslint.config.js", None);
    for (query, title) in [("oauth jwt refresh", "oauth jwt refresh"), ("src/auth/jwt.ts", "oauth jwt refresh"), ("请添加 eslint config", "unrelated lint")]
    {
        assert_eq!(found(&db, query, &[]), [title], "{query}");
    }
    // Without the index the same are found.
    db.batch("DROP TABLE brain_recipes_fts").unwrap();
    for query in ["oauth jwt refresh", "src/auth/jwt.ts"] {
        assert!(found(&db, query, &[]).contains(&"oauth jwt refresh".to_owned()), "{query}");
    }
}

#[test]
fn other_projects_and_retired_recipes_stay_out() {
    let brain = TestBrain::new();
    let db = brain.db();
    oauth(&db);
    verified(&db, "p2", "oauth jwt refresh foreign", "oauth jwt refresh foreign", "src/other.ts", None);
    let retired = verified(&db, "p1", "oauth jwt refresh retired", "oauth jwt refresh retired", "src/retired.ts", None);
    store::transition(&db, &retired.id, Status::Retired).unwrap();
    assert_eq!(found(&db, "oauth jwt refresh", &[]), ["oauth jwt refresh"]);
}

#[test]
fn a_found_fact_brings_its_recipe() {
    let brain = TestBrain::new();
    let db = brain.db();
    verified(&db, "p1", "silent workflow", "zzzz no shared tokens", "src/z.ts", Some(42));
    assert_eq!(found(&db, "oauth jwt refresh", &[]), [""; 0]);
    assert_eq!(found(&db, "oauth jwt refresh", &[42]), ["silent workflow"]);
}

#[test]
fn a_variant_with_another_name_is_found() {
    let brain = TestBrain::new();
    let db = brain.db();
    let button = verified(&db, "p1", "Create Button", "create a React component called Button", "src/Button.tsx", None);
    let request = Request { message: "create a React component called Card", project_id: Some("p1"), ..Request::default() };
    assert_eq!(matcher::find(&db, &request).unwrap()[0].recipe.id, button.id);
}

/// A list of the newest thousand would leave it out (Dilution Lemma).
#[test]
fn an_old_recipe_is_found_among_many() {
    let brain = TestBrain::new();
    let db = brain.db();
    let needle = oauth(&db);
    db.run("UPDATE brain_recipes SET updated_at = '2019-01-01T00:00:00.000Z' WHERE id = ?", [&needle.id]).unwrap();
    db.run(
        "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 1099)
         INSERT INTO brain_recipes (id, project_id, status, title, intent_text, intent_fingerprint, updated_at)
         SELECT printf('decoy%04d', i), 'p1', 'verified', 'decoy ' || i, 'noise filler ' || i, 'decoy filler ' || i, '2026-06-01T00:00:00.000Z' FROM n",
        [],
    )
    .unwrap();
    let query = Query { reach: Reach::Project("p1"), statuses: Some(&[Status::Verified]), ..Query::default() };
    let listed = store::list(&db, &query, 1000).unwrap();
    assert!(listed.len() == 1000 && listed.iter().all(|recipe| recipe.id != needle.id));
    let hits = found(&db, "oauth jwt refresh", &[]);
    assert!(hits.contains(&needle.title) && hits.len() as i64 <= CHANNEL_CAP);
    let request = Request { message: "oauth jwt refresh token", project_id: Some("p1"), ..Request::default() };
    assert_eq!(matcher::find(&db, &request).unwrap()[0].recipe.id, needle.id);
}

#[test]
fn the_agent_gets_a_short_page_without_a_query() {
    let brain = TestBrain::new();
    let db = brain.db();
    for name in ["Card", "Menu", "Table", "Badge"] {
        verified(&db, "p1", &format!("Create {name}"), &format!("create {name} widget"), &format!("src/{name}.tsx"), None);
    }
    let titles = |query, limit| -> Vec<String> {
        agent_view::search(&db, "p1", query, limit, &[Status::Verified]).unwrap().into_iter().map(|recipe| recipe.title).collect()
    };
    assert_eq!(titles("card", 8), ["Create Card"]);
    assert_eq!(titles("", 3).len(), 3);
}
