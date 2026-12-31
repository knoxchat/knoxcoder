// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Growing the branched tree of a session (MEM-24, MEM-53). Searching it belongs to retrieval.
//!
//! It grows like a B-tree from the right: a node has at most `b` children, all parents of leaves are at one depth, and a
//! full tree gets a new root. Its depth is therefore ⌈log_b n⌉.

use crate::store::tree::{self, estimate_tokens, root_text, session_of_root};
use crate::store::{Db, compression, filters, like};
use crate::text::sketch::{Bloom, TermCounts};
use crate::types::MemoryRef;
use anyhow::Result;
use knox_util::js;
use std::collections::HashSet;

const LEAF_TEXT_MAX: usize = 400;
const DEFAULT_BRANCHING: usize = 8;

/// `resolveTreeBranching` (`tree_branching_b`, b): how many children a node may have.
pub(crate) fn branching(db: &Db) -> usize {
    Some(db.config().tree_branching_b).filter(|branching| branching.is_finite() && *branching >= 2.0).map_or(DEFAULT_BRANCHING, |branching| branching as usize)
}

/// The root of a session's branched tree with its text; the newest, should there be two.
pub fn root_of(db: &Db, session_id: &str) -> Result<Option<(i64, String)>> {
    // 2.x dropped `_` from the id here, so a session with one in its name lost its tree.
    let first_line = like(&format!("{}\n", root_text(session_id)));
    db.row(
        r"SELECT id, text FROM brain_summary_tree WHERE parent_id IS NULL AND kind = 'node' AND (text = ? OR text LIKE ? ESCAPE '\') ORDER BY id DESC LIMIT 1",
        (root_text(session_id), &first_line[1..]),
    )
}

fn add_node(db: &Db, parent: Option<i64>, text: &str, height: usize) -> Result<i64> {
    db.insert(
        "INSERT INTO brain_summary_tree (parent_id, kind, text, token_count, sketch_bloom, sketch_terms) VALUES (?, 'node', ?, ?, ?, ?)",
        (parent, text, estimate_tokens(text), Bloom::for_height(height as u32).as_bytes(), TermCounts::default().to_json()?),
    )
}

/// The way from the root down to the newest parent of leaves.
fn rightmost_path(db: &Db, root: i64) -> Result<Vec<i64>> {
    let mut path = vec![root];
    let mut last = root;
    while let Some(id) = db.value("SELECT id FROM brain_summary_tree WHERE parent_id = ? AND kind = 'node' ORDER BY id DESC LIMIT 1", [last])?
        && !path.contains(&id)
    {
        path.push(id);
        last = id;
    }
    Ok(path)
}

/// The tree of a session while leaves are added.
struct Growing<'a> {
    db: &'a Db,
    session_id: &'a str,
    root: i64,
    branching: i64,
}

impl Growing<'_> {
    /// The lowest node on the right with room gets a chain down to the depth of the others. Returns its end.
    fn open_parent(&mut self) -> Result<i64> {
        let path = rightmost_path(self.db, self.root)?;
        let mut with_room = None;
        for (level, id) in path.iter().enumerate().rev() {
            if self.db.count("SELECT COUNT(*) FROM brain_summary_tree WHERE parent_id = ?", [id])? < self.branching {
                with_room = Some((level, *id, path.len()));
                break;
            }
        }
        let (level, mut parent, depth) = match with_room {
            Some(found) => found,
            None => (0, self.split_root(path.len())?, path.len() + 1),
        };
        for below in level + 1..depth {
            parent = add_node(self.db, Some(parent), "", depth - 1 - below)?;
        }
        Ok(parent)
    }

    /// Puts a new root of this height over the full one.
    fn split_root(&mut self, height: usize) -> Result<i64> {
        let root = add_node(self.db, None, &root_text(self.session_id), height)?;
        let digest = tree::digest(self.db, self.root)?;
        self.db
            .run("UPDATE brain_summary_tree SET parent_id = ?, text = ?, token_count = ? WHERE id = ?", (root, &digest, estimate_tokens(&digest), self.root))?;
        self.root = root;
        Ok(root)
    }

    fn has(&self, memory: MemoryRef) -> Result<bool> {
        let parents: Vec<i64> = self
            .db
            .values("SELECT parent_id FROM brain_summary_tree WHERE kind = 'leaf' AND leaf_type = ? AND leaf_id = ?", (memory.kind, memory.id.to_string()))?;
        for parent in parents {
            if tree::path_up(self.db, parent)?.contains(&self.root) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Adds a leaf unless the memory is one. The sketches above it are not written yet.
    fn add(&mut self, memory: MemoryRef, text: &str) -> Result<bool> {
        if self.has(memory)? {
            return Ok(false);
        }
        let parent = self.open_parent()?;
        let shown = js::truncate(text, LEAF_TEXT_MAX);
        self.db.run(
            "INSERT INTO brain_summary_tree (parent_id, kind, leaf_type, leaf_id, text, token_count, sketch_terms) VALUES (?, 'leaf', ?, ?, ?, ?, ?)",
            // The leaf shows its start and knows the words of all its text (MEM-53).
            (parent, memory.kind, memory.id.to_string(), shown, estimate_tokens(shown), tree::leaf_terms_json(text)?),
        )?;
        Ok(true)
    }
}

/// Puts the memories of a session that are not in its tree yet into it (φ₅, `ingestSessionLeaves`); how many. The cost is
/// that of what is new and of the tree of this one session, so it can run after every turn (FIX-31).
pub fn ingest_session(db: &Db, session_id: &str) -> Result<usize> {
    if session_id.is_empty() {
        return Ok(0);
    }
    // Rows that are leaves of another structure, the sources of a summary, have no sketch and are still offered.
    let not_a_leaf = |kind: &str| {
        format!(
            "NOT EXISTS (SELECT 1 FROM brain_summary_tree t WHERE t.kind = 'leaf' AND t.leaf_type = '{kind}' AND t.leaf_id = CAST(m.id AS TEXT)
               AND t.parent_id IS NOT NULL AND t.sketch_terms IS NOT NULL)"
        )
    };
    db.atomic(|| {
        let facts: Vec<(i64, String, String, Option<String>)> = db.rows(
            &format!(
                "SELECT m.id, m.title, m.content, m.keywords FROM brain_semantic m WHERE m.source_session_id = ? AND m.tombstoned_at IS NULL AND {} AND {} ORDER BY m.id",
                filters::not_expired("m"),
                not_a_leaf("semantic")
            ),
            [session_id],
        )?;
        let turns: Vec<(i64, String)> = db.rows(
            &format!("SELECT m.id, m.content FROM brain_episodic m WHERE m.session_id = ? AND m.tombstoned_at IS NULL AND {} ORDER BY m.id", not_a_leaf("episodic")),
            [session_id],
        )?;
        let facts = facts.into_iter().map(|(id, title, content, keywords)| {
            let parts = [title, compression::decompress(content), keywords.unwrap_or_default()];
            (MemoryRef::semantic(id), parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n"))
        });
        let new: Vec<(MemoryRef, String)> =
            facts.chain(turns.into_iter().map(|(id, content)| (MemoryRef::episodic(id), compression::decompress(content)))).collect();

        let root = root_of(db, session_id)?.map(|(id, _)| id);
        let root = match root {
            Some(root) => root,
            None if new.is_empty() => return Ok(0),
            None => add_node(db, None, &root_text(session_id), 0)?,
        };
        let mut tree = Growing { db, session_id, root, branching: branching(db) as i64 };
        let mut added = 0;
        for (memory, text) in &new {
            added += usize::from(tree.add(*memory, text)?);
        }
        if added > 0 {
            refresh_below(db, tree.root, &mut HashSet::new())?;
        }
        if added > 0 || lacks_sketch(db, tree.root)? {
            tree::rebuild_sketches(db, tree.root)?;
        }
        Ok(added)
    })
}

/// A tree from before the sketches, or of a restored snapshot.
fn lacks_sketch(db: &Db, root: i64) -> Result<bool> {
    db.exists(&format!("{NODES_BELOW} SELECT 1 FROM below JOIN brain_summary_tree t ON t.id = below.id WHERE t.sketch_bloom IS NULL"), [root])
}

/// All nodes under one, itself included.
const NODES_BELOW: &str = "WITH RECURSIVE below(id) AS (
     SELECT ? UNION ALL SELECT c.id FROM brain_summary_tree c JOIN below ON c.parent_id = below.id WHERE c.kind = 'node'
   )";

fn refresh_below(db: &Db, node: i64, seen: &mut HashSet<i64>) -> Result<()> {
    if seen.insert(node) {
        for child in tree::children(db, node)?.iter().filter(|child| child.leaf.is_none()) {
            refresh_below(db, child.id, seen)?;
        }
        tree::refresh_text(db, node)?;
    }
    Ok(())
}

/// Writes the summary text of the branched trees from their leaves, of one session or of all (φ₇, `refreshLazySummaryText`);
/// how many. (2.x did this to every tree, which replaced the text of distilled summaries by their first lines.)
pub fn refresh_texts(db: &Db, session_id: Option<&str>) -> Result<usize> {
    let roots: Vec<i64> = match session_id {
        Some(session_id) => root_of(db, session_id)?.into_iter().map(|(id, _)| id).collect(),
        None => {
            let all: Vec<(i64, String)> = db.rows("SELECT id, text FROM brain_summary_tree WHERE parent_id IS NULL AND kind = 'node'", [])?;
            all.into_iter().filter(|(_, text)| session_of_root(text).is_some()).map(|(id, _)| id).collect()
        }
    };
    db.atomic(|| roots.iter().try_for_each(|root| refresh_below(db, *root, &mut HashSet::new())))?;
    Ok(roots.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::semantic;
    use crate::testing::{TestBrain, new_fact, session, turn};
    use crate::types::StoreInput;

    fn grown(branching: i64, session_id: &str, facts: usize) -> TestBrain {
        let test = TestBrain::new();
        let db = test.db();
        db.save_config("tree_branching_b", &branching.to_string()).unwrap();
        session(&db, session_id);
        for i in 0..facts {
            let new = StoreInput { session_id: Some(session_id.into()), ..new_fact(&format!("Leaf {i}"), &format!("branching leaf {i} term{i}zz unique-{i}")) };
            semantic::insert(&db, &new).unwrap();
        }
        assert_eq!(ingest_session(&db, session_id).unwrap(), facts);
        drop(db);
        test
    }

    /// The most children of a node, and the levels of nodes.
    fn shape(db: &Db, root: i64) -> (usize, usize) {
        let children = tree::children(db, root).unwrap();
        let below = children.iter().filter(|child| child.leaf.is_none()).map(|child| shape(db, child.id));
        below.fold((children.len(), 1), |(most, levels), (children, below)| (most.max(children), levels.max(below + 1)))
    }

    /// MEM-24, MEM-53.
    #[test]
    fn a_node_has_at_most_b_children_and_the_tree_is_as_flat_as_it_can_be() {
        for (branching, facts, levels) in [(2, 5, 3), (2, 33, 6), (8, 8, 1), (8, 200, 3)] {
            let test = grown(branching, "s", facts);
            let db = test.db();
            let (root, text) = root_of(&db, "s").unwrap().unwrap();
            let (most, depth) = shape(&db, root);
            assert!(most <= branching as usize && depth <= levels, "{branching} {facts}: {most} {depth}");
            assert!(text.starts_with("tree-root:s"));
            assert_eq!(tree::stale_sketches(&db, 300).unwrap(), (facts, Vec::new()));
            assert_eq!(ingest_session(&db, "s").unwrap(), 0, "each once");
        }
    }

    #[test]
    fn a_missing_sketch_is_written_again() {
        let test = grown(4, "s", 30);
        let db = test.db();
        db.run("UPDATE brain_summary_tree SET sketch_bloom = NULL WHERE kind = 'node' AND parent_id IS NULL", []).unwrap();
        assert!(!tree::stale_sketches(&db, 30).unwrap().1.is_empty());
        assert!(!crate::invariants::check_freshness(&db).unwrap().met);
        assert_eq!(ingest_session(&db, "s").unwrap(), 0);
        assert!(tree::stale_sketches(&db, 30).unwrap().1.is_empty());
        assert!(crate::invariants::check_freshness(&db).unwrap().met);
    }

    /// 2.x took `_` out of the id to look for the root, and gave the conversation a new tree every time.
    #[test]
    fn a_session_with_an_underscore_keeps_its_tree() {
        let test = grown(8, "chat_1%", 3);
        let db = test.db();
        session(&db, "chatx1y");
        turn(&db, "chatx1y", "user", "Another conversation, with an id that is nearly the same.");
        turn(&db, "chat_1%", "user", "A later turn of the first.");
        assert_eq!((ingest_session(&db, "chatx1y").unwrap(), ingest_session(&db, "chat_1%").unwrap()), (1, 1));
        assert_eq!(db.count("SELECT COUNT(*) FROM brain_summary_tree WHERE parent_id IS NULL", []).unwrap(), 2);
        let (root, _) = root_of(&db, "chat_1%").unwrap().unwrap();
        assert_eq!(tree::children(&db, root).unwrap().len(), 4);
        assert!(ingest_session(&db, "").unwrap() == 0 && root_of(&db, "nobody").unwrap().is_none());
    }

    /// 2.x compared a leaf with the number of its own row, so one leaf whose row had the number of its memory hid every
    /// memory after it from the trees.
    #[test]
    fn a_leaf_with_the_number_of_its_memory_hides_no_other() {
        let test = grown(8, "s", 3);
        let db = test.db();
        assert_eq!(db.count("SELECT COUNT(*) FROM brain_summary_tree WHERE kind = 'leaf' AND leaf_id = CAST(id - 1 AS TEXT)", []).unwrap(), 3);
        db.run("UPDATE brain_summary_tree SET leaf_id = CAST(id AS TEXT) WHERE leaf_id = '1'", []).unwrap();
        semantic::insert(&db, &StoreInput { session_id: Some("s".into()), ..new_fact("Fourth", "a fourth fact, which is new") }).unwrap();
        assert_eq!(ingest_session(&db, "s").unwrap(), 2, "the first, whose leaf is gone, and the fourth");
    }

    #[test]
    fn a_turn_without_facts_is_a_leaf_and_the_texts_follow_the_leaves() {
        let test = TestBrain::new();
        let db = test.db();
        session(&db, "s");
        turn(&db, "s", "user", "we keep hitting knoxTreeEpisodicOnlyToken while chatting");
        assert_eq!(ingest_session(&db, "s").unwrap(), 1);
        db.run("UPDATE brain_summary_tree SET text = 'tree-root:s' WHERE kind = 'node'", []).unwrap();
        let distilled = add_node(&db, None, "Distilled", 0).unwrap();
        assert_eq!(refresh_texts(&db, None).unwrap(), 1);
        assert!(root_of(&db, "s").unwrap().unwrap().1.contains("knoxTreeEpisodicOnlyToken"));
        assert_eq!(db.value::<String>("SELECT text FROM brain_summary_tree WHERE id = ?", [distilled]).unwrap().as_deref(), Some("Distilled"));
    }
}
