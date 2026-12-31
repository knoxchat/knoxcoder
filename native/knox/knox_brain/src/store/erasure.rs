// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Forgetting for good (MEM-06, MEM-73). What is left of a memory is a row without content that says when and why.
//!
//! [`erase`] returns when every copy is gone: the text and its postings, tags, anchors and links, the edges and entities of
//! the graph that only this memory showed, the summaries above it, the snapshots of the brain, and the words of it in the
//! pointers to file checkpoints. What was derived from it is forgotten with it.

use super::snapshots::Forgotten;
use super::{Db, archive, audit, conflicts, derivation, filters, fts, graph, like, list, scope_tags, snapshots, supersession, term_links, tree};
use crate::anchors;
use crate::text::words::content_words;
use crate::text::{ident, minhash};
use crate::types::{EpisodicMemory, MemoryKind, MemoryRef, SemanticMemory};
use anyhow::Result;
use knox_util::js;
use regex::RegexBuilder;
use serde_json::json;
use std::collections::{BTreeSet, HashSet};

pub const TTL: &str = "ttl";
pub const FORGET: &str = "forget";
pub const PRIVACY_WIPE: &str = "privacy_wipe";

#[derive(Clone, Copy, Debug)]
pub struct Erase<'a> {
    /// Stays in the row.
    pub reason: &'a str,
    /// The way, for the audit log: `forget`, `ttl`, `privacy`, `undo_store` or `session_delete`.
    pub via: &'a str,
    /// Only the wipe takes pinned facts too; to forget one the user unpins it.
    pub include_pinned: bool,
    /// An entry in the audit log per memory; without it the caller writes one for all.
    pub audit_each: bool,
}

impl<'a> Erase<'a> {
    pub const fn new(reason: &'a str, via: &'a str) -> Self {
        Self { reason, via, include_pinned: false, audit_each: true }
    }
}

/// What is erased, as it was.
struct Leaf {
    id: i64,
    text: String,
    session: Option<String>,
    parent_id: Option<i64>,
}

impl Leaf {
    /// The words of it that a checkpoint pointer may repeat.
    fn telling_words(&self) -> impl Iterator<Item = String> {
        let mut seen = HashSet::new();
        content_words(&self.text).into_iter().filter(move |word| js::len(word) >= 6 && seen.insert(word.clone())).take(24)
    }
}

fn load(db: &Db, kind: MemoryKind, ids: &[i64]) -> Result<Vec<Leaf>> {
    let sql = format!("SELECT * FROM {} WHERE id IN (SELECT value FROM json_each(?)) AND tombstoned_at IS NULL", kind.table());
    Ok(match kind {
        MemoryKind::Semantic => db
            .rows::<SemanticMemory>(&sql, [list(ids)])?
            .into_iter()
            .map(|m| Leaf { id: m.id, text: [m.title, m.content, m.keywords].join("\n"), session: m.source_session_id, parent_id: m.parent_id })
            .collect(),
        MemoryKind::Episodic => db
            .rows::<EpisodicMemory>(&sql, [list(ids)])?
            .into_iter()
            .map(|m| Leaf { id: m.id, text: m.content, session: Some(m.session_id), parent_id: m.parent_id })
            .collect(),
    })
}

/// Erases the live ones of `ids`; how many. What was derived from them is erased too and not counted.
pub fn erase(db: &Db, kind: MemoryKind, ids: &[i64], how: &Erase<'_>) -> Result<usize> {
    let ids = if kind == MemoryKind::Semantic && !how.include_pinned { archive::without_pinned(db, ids)? } else { ids.to_vec() };
    db.atomic(|| {
        let leaves = load(db, kind, &ids)?;
        if leaves.is_empty() {
            return Ok(0);
        }
        let ids: Vec<i64> = leaves.iter().map(|leaf| leaf.id).collect();
        let words: BTreeSet<String> = leaves.iter().flat_map(Leaf::telling_words).collect();
        // FIX-17: an insight that was distilled from these quotes them.
        let insights = insights_from(db, kind, &leaves)?;

        // 1. The row and what hangs on its text. The triggers take the postings out.
        blank(db, kind, &ids, how.reason)?;
        scope_tags::drop_tags(db, kind, &ids)?;
        if kind == MemoryKind::Semantic {
            supersession::blank_reasons(db, &ids)?;
            anchors::drop_of(db, &ids)?;
            conflicts::drop_of(db, &ids)?;
        }
        term_links::drop_of(db, kind, &ids)?;
        // 2. The postings of the frozen segment.
        fts::thaw(db, kind, &ids)?;
        // 3. Edges that only these showed, then things that nothing names any more.
        let edges = graph::drop_evidence(db, kind, &ids)?;
        let entities = drop_unnamed_entities(db, kind, &ids, &leaves)?;
        // 4. The summaries above.
        let nodes = tree::regenerate_without(db, kind, &ids)?;

        let forgotten = Forgotten { kind, ids: &ids, entities: &entities, edges: &edges };
        snapshots::scrub(db, &forgotten)?;
        scrub_checkpoint_pointers(db, &words)?;

        let derived = Erase { include_pinned: true, ..*how };
        erase(db, MemoryKind::Semantic, &insights, &derived)?;
        if kind == MemoryKind::Semantic {
            derivation::drop_of(db, &ids)?;
        }
        // NEW-02: forgetting a source forgets what was learned only from it, and what was learned from that. The end of a
        // time to live and a deleted conversation are no request to forget what was learned.
        if !matches!(how.via, "ttl" | "session_delete") {
            let orphans = derivation::void_sources(db, kind, &ids)?;
            erase(db, MemoryKind::Semantic, &orphans, &derived)?;
            if kind == MemoryKind::Episodic {
                let summaries = drop_session_summaries(db, &ids, &leaves)?;
                erase(db, MemoryKind::Semantic, &summaries, &derived)?;
            }
        }
        if how.audit_each {
            let steps = json!({ "content": ids.len(), "postings": ids.len(), "graph": edges.len() + entities.len(), "tree": nodes });
            for leaf in &leaves {
                let details = json!({ "reason": how.reason, "via": how.via, "steps": steps, "scope": leaf.session });
                audit::record(db, "forget", kind.as_str(), leaf.id, &details);
            }
        }
        Ok(ids.len())
    })
}

fn blank(db: &Db, kind: MemoryKind, ids: &[i64], reason: &str) -> Result<()> {
    let texts = match kind {
        MemoryKind::Semantic => "title = '', keywords = '', expansion_terms = '', content_hash = NULL, slot_key = NULL, slot_single = NULL,",
        MemoryKind::Episodic => "",
    };
    let sql = format!(
        "UPDATE {} SET {texts} content = '', lex_extra = '', minhash = NULL, tombstoned_at = datetime('now'), tombstone_reason = ?, tier = 'frozen'
          WHERE id IN (SELECT value FROM json_each(?))",
        kind.table()
    );
    db.run(&sql, (reason, list(ids)))?;
    Ok(())
}

/// Live insights whose `summary_of` names one of `leaves`. Distilling pointed the `parent_id` of its sources at it.
fn insights_from(db: &Db, kind: MemoryKind, leaves: &[Leaf]) -> Result<Vec<i64>> {
    let parents = list(leaves.iter().filter_map(|leaf| leaf.parent_id));
    let rows: Vec<(i64, Option<String>)> = db.rows(
        "SELECT id, summary_of FROM brain_semantic WHERE id IN (SELECT value FROM json_each(?)) AND category = 'insight' AND tombstoned_at IS NULL",
        [parents],
    )?;
    let erased: HashSet<MemoryRef> = leaves.iter().map(|leaf| MemoryRef { kind, id: leaf.id }).collect();
    let quotes = |sources: Option<&str>| tree::parse_sources(sources).iter().any(|source| erased.contains(source));
    Ok(rows.into_iter().filter(|(id, sources)| !erased.contains(&MemoryRef::semantic(*id)) && quotes(sources.as_deref())).map(|(id, _)| id).collect())
}

/// Takes the summaries off the conversations of these turns, which may say what the turns said, and returns the facts that
/// repeat them. Old versions did not record which turns a summary was made of; one that is younger than a turn counts.
fn drop_session_summaries(db: &Db, turns: &[i64], leaves: &[Leaf]) -> Result<Vec<i64>> {
    let sessions: BTreeSet<&str> = leaves.iter().filter_map(|leaf| leaf.session.as_deref()).collect();
    let sessions = serde_json::to_string(&sessions)?;
    db.run("UPDATE brain_sessions SET summary = NULL WHERE summary IS NOT NULL AND id IN (SELECT value FROM json_each(?))", [&sessions])?;
    let rows: Vec<(i64, Option<String>, bool)> = db.rows(
        "SELECT id, summary_of, summary_of IS NULL AND title LIKE 'Session Summary: %' AND EXISTS (
                  SELECT 1 FROM brain_episodic e
                   WHERE e.id IN (SELECT value FROM json_each(?)) AND e.session_id = s.source_session_id AND e.created_at <= s.created_at)
           FROM brain_semantic s WHERE category = 'summary' AND tombstoned_at IS NULL",
        [list(turns)],
    )?;
    let erased: HashSet<MemoryRef> = turns.iter().map(|id| MemoryRef::episodic(*id)).collect();
    let tells = |sources: Option<&str>| tree::parse_sources(sources).iter().any(|source| erased.contains(source));
    Ok(rows.into_iter().filter(|(_, sources, old)| *old || tells(sources.as_deref())).map(|(id, ..)| id).collect())
}

/// Drops the links of the memories, and the entities that their text named and no live memory does, with their edges. Returns
/// these entities.
fn drop_unnamed_entities(db: &Db, kind: MemoryKind, ids: &[i64], leaves: &[Leaf]) -> Result<Vec<i64>> {
    db.run(
        "DELETE FROM brain_associations WHERE (source_type = ?1 AND source_id IN (SELECT value FROM json_each(?2)))
            OR (target_type = ?1 AND target_id IN (SELECT value FROM json_each(?2)))",
        (kind, list(ids)),
    )?;
    let text = leaves.iter().map(|leaf| leaf.text.to_lowercase()).collect::<Vec<_>>().join("\n");
    let entities: Vec<(i64, String)> = db.rows("SELECT id, TRIM(name) FROM brain_entities WHERE LENGTH(TRIM(name)) >= 2", [])?;
    let mut dropped = Vec::new();
    for (id, name) in entities {
        if !text.contains(&name.to_lowercase()) {
            continue;
        }
        let named = db.exists(
            r"SELECT 1 FROM brain_semantic WHERE tombstoned_at IS NULL
                 AND (title LIKE ?1 ESCAPE '\' OR content LIKE ?1 ESCAPE '\' OR keywords LIKE ?1 ESCAPE '\')
              UNION ALL SELECT 1 FROM brain_episodic WHERE tombstoned_at IS NULL AND content LIKE ?1 ESCAPE '\' LIMIT 1",
            [like(&name)],
        )?;
        if !named {
            db.run("DELETE FROM brain_graph_edges WHERE source_entity_id = ?1 OR target_entity_id = ?1", [id])?;
            db.run("DELETE FROM brain_entities WHERE id = ?", [id])?;
            dropped.push(id);
        }
    }
    Ok(dropped)
}

/// Takes the words out of the pointers to file checkpoints, which repeat what a turn was about.
fn scrub_checkpoint_pointers(db: &Db, words: &BTreeSet<String>) -> Result<()> {
    let pointers: Vec<(i64, String)> =
        db.rows("SELECT id, content FROM brain_episodic WHERE tombstoned_at IS NULL AND json_extract(metadata, '$.kind') = 'checkpoint'", [])?;
    for (id, content) in pointers {
        let lower = content.to_lowercase();
        // The longest first, so that a word does not leave the rest of one that holds it.
        let mut found: Vec<String> = words.iter().filter(|word| lower.contains(*word)).map(|word| regex::escape(word)).collect();
        if found.is_empty() {
            continue;
        }
        found.sort_by_key(|word| std::cmp::Reverse(word.len()));
        let scrubbed = RegexBuilder::new(&found.join("|")).case_insensitive(true).build()?.replace_all(&content, "").into_owned();
        let left: Vec<&str> = scrubbed.split(js::is_space).filter(|word| !word.is_empty()).collect();
        let content = left.join(" ");
        db.run(
            "UPDATE brain_episodic SET content = ?, lex_extra = ?, minhash = ? WHERE id = ?",
            (&content, ident::parts_text(&[&content]), minhash::encode(&content, minhash::Params::from(&*db.config())), id),
        )?;
    }
    Ok(())
}

/// Forgets the facts whose time to live is over; how many. Pinned ones stay.
pub fn forget_expired(db: &Db) -> Result<usize> {
    let expired: Vec<i64> = db.values(&format!("SELECT id FROM brain_semantic WHERE tombstoned_at IS NULL AND {}", filters::EXPIRED), [])?;
    erase(db, MemoryKind::Semantic, &expired, &Erase::new(TTL, "ttl"))
}

/// Erases everything, pinned or not, with one entry in the audit log.
pub fn erase_all(db: &Db) -> Result<()> {
    let how = Erase { include_pinned: true, audit_each: false, ..Erase::new(PRIVACY_WIPE, "privacy") };
    db.atomic(|| {
        let mut erased = [0; 2];
        for (erased, kind) in erased.iter_mut().zip([MemoryKind::Semantic, MemoryKind::Episodic]) {
            let ids: Vec<i64> = db.values(&format!("SELECT id FROM {} WHERE tombstoned_at IS NULL", kind.table()), [])?;
            *erased = erase(db, kind, &ids, &how)?;
        }
        audit::record(db, "forget", "brain", "", &json!({ "reason": PRIVACY_WIPE, "via": "privacy", "semantic": erased[0], "episodic": erased[1] }));
        Ok(())
    })
}
