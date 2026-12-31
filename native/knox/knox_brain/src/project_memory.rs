// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Project memory (`MemoryManager`): the older, smaller face of the brain that `@memory` and the `memory/*` requests show.
//! It had a database of its own, whose rows move into the brain once.

use crate::store::{Db, LOG, erasure, filters, reconcile};
use crate::text::sanitize;
use crate::time;
use crate::types::{SemanticCategory, SemanticMemory, StoreInput, text_enum};
use anyhow::Result;
use indexmap::IndexSet;
use knox_util::{clock, js, paths};
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::path::{Path, PathBuf};

const MIGRATED: &str = "legacy_memory_migrated";
/// Facts about finished tasks are forgotten after so many days.
const TASK_TTL_DAYS: f64 = 90.0;

text_enum! {
    Category {
        Convention = "convention", FixPattern = "fix-pattern", ProjectFact = "project-fact", UserNote = "user-note",
    } else UserNote
}

impl Category {
    pub const fn in_brain(self) -> SemanticCategory {
        match self {
            Self::Convention => SemanticCategory::CodePattern,
            Self::FixPattern => SemanticCategory::ErrorFix,
            Self::ProjectFact => SemanticCategory::ProjectContext,
            Self::UserNote => SemanticCategory::Fact,
        }
    }

    const fn of(category: SemanticCategory) -> Self {
        match category {
            SemanticCategory::CodePattern => Self::Convention,
            SemanticCategory::ErrorFix => Self::FixPattern,
            SemanticCategory::Fact => Self::UserNote,
            _ => Self::ProjectFact,
        }
    }
}

/// A memory as `memory/list` and `memory/search` answer it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: i64,
    pub category: Category,
    pub title: String,
    pub content: String,
    /// The session that it was learned in.
    pub source: String,
    pub relevance_score: f64,
    pub keywords: String,
    pub retrieval_count: i64,
    pub created_at: String,
    pub last_accessed_at: Option<String>,
    pub expires_at: Option<String>,
}

impl From<SemanticMemory> for Item {
    fn from(memory: SemanticMemory) -> Self {
        Self {
            id: memory.id,
            category: Category::of(memory.category),
            title: memory.title,
            content: memory.content,
            source: memory.source_session_id.unwrap_or_else(|| "brain".into()),
            relevance_score: memory.importance_score,
            keywords: memory.keywords,
            retrieval_count: memory.retrieval_count,
            created_at: memory.created_at,
            last_accessed_at: memory.last_accessed_at,
            expires_at: memory.expires_at,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct New<'a> {
    pub category: Category,
    pub title: &'a str,
    pub content: &'a str,
    /// What made it, such as `user` or `auto-extract`. It becomes a keyword.
    pub source: &'a str,
    pub keywords: &'a str,
    pub relevance: Option<f64>,
    pub ttl_days: Option<f64>,
}

/// Stores a memory; its id.
pub fn remember(db: &Db, new: &New<'_>) -> Result<i64> {
    let source = if new.source.is_empty() { String::new() } else { format!("source:{}", new.source) };
    let keywords = [new.keywords, &source].into_iter().filter(|word| !word.is_empty()).collect::<Vec<_>>().join(", ");
    let input = StoreInput {
        category: new.category.in_brain(),
        title: new.title.into(),
        content: new.content.into(),
        keywords: Some(keywords),
        importance: Some(new.relevance.unwrap_or(0.5)),
        ttl_days: new.ttl_days,
        ..StoreInput::default()
    };
    Ok(reconcile::store(db, &input)?.id)
}

/// Notes which files a finished task changed; the id, or `None` when the paths say nothing.
pub fn remember_task(db: &Db, task: &str, files: &[String]) -> Result<Option<i64>> {
    let after_first = |at: Option<usize>| at.filter(|at| *at > 0);
    let kinds: IndexSet<&str> = files.iter().filter_map(|file| after_first(file.rfind('.')).map(|dot| &file[dot..])).collect();
    let dirs: IndexSet<&str> = files.iter().filter_map(|file| after_first(file.rfind(['/', '\\'])).map(|slash| &file[..slash])).collect();
    let names = dirs.iter().filter_map(|dir| dir.rsplit(['/', '\\']).next()).filter(|name| !name.is_empty());
    let keywords = kinds.iter().copied().chain(names).collect::<Vec<_>>().join(", ");
    if keywords.is_empty() {
        return Ok(None);
    }
    let joined = |set: &IndexSet<&str>| set.iter().copied().collect::<Vec<_>>().join(", ");
    let content = format!("Files modified: {}\nFile types: {}\nDirectories: {}", files.join(", "), joined(&kinds), joined(&dirs));
    let new = New {
        category: Category::ProjectFact,
        title: &format!("Task: {}", js::truncate(task, 80)),
        content: &content,
        source: "auto-extract",
        keywords: &keywords,
        relevance: Some(0.4),
        ttl_days: Some(TASK_TTL_DAYS),
    };
    remember(db, &new).map(Some)
}

/// The newest memories.
pub fn list(db: &Db, limit: usize) -> Result<Vec<Item>> {
    let sql = format!("SELECT * FROM brain_semantic WHERE tombstoned_at IS NULL AND {} ORDER BY created_at DESC, id DESC LIMIT ?", filters::not_expired(""));
    Ok(db.rows::<SemanticMemory>(&sql, [limit as i64])?.into_iter().map(Item::from).collect())
}

/// Forgets the memories whose time is over; how many.
pub fn cleanup(db: &Db) -> Result<usize> {
    erasure::forget_expired(db)
}

/// The database that project memory had before the brain.
pub fn old_store() -> PathBuf {
    paths::dev_data().join("memory.sqlite")
}

struct OldRow {
    category: Category,
    title: String,
    content: String,
    source: String,
    relevance: f64,
    keywords: String,
    expires_at: Option<String>,
}

fn old_rows(path: &Path) -> Result<Vec<OldRow>> {
    let old = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if !old.table_exists(None, "memories")? {
        return Ok(Vec::new());
    }
    let mut statement = old.prepare("SELECT category, title, content, source, relevance_score, keywords, expires_at FROM memories ORDER BY created_at DESC")?;
    let rows = statement.query_map([], |row| {
        Ok(OldRow {
            category: row.get(0)?,
            title: row.get(1)?,
            content: row.get(2)?,
            source: row.get(3)?,
            relevance: row.get(4)?,
            keywords: row.get(5)?,
            expires_at: row.get(6)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Moves the rows of the old store into the brain, once; how many. The old file stays as it is, as a backup.
pub fn import_old_store(db: &Db, path: &Path) -> Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let rows = old_rows(path)?;
    db.atomic(|| {
        let done: Option<String> = db.value("SELECT value FROM brain_config WHERE key = ?", [MIGRATED])?;
        if done.as_deref() == Some("true") {
            return Ok(0);
        }
        let now = clock::now_ms();
        let mut moved = 0;
        for row in &rows {
            let left_ms = row.expires_at.as_deref().and_then(time::parse).map(|at| at - now);
            if left_ms.is_some_and(|left| left <= 0) {
                continue;
            }
            if ![&row.title, &row.content].into_iter().all(|text| sanitize::scan(text).is_safe()) {
                LOG.warn(format_args!("an old memory was left out, because it looks like an attack: {}", js::truncate(&row.title, 60)));
                continue;
            }
            let new = New {
                category: row.category,
                title: &row.title,
                content: &row.content,
                source: &row.source,
                keywords: &row.keywords,
                relevance: Some(row.relevance),
                ttl_days: left_ms.map(|left| (left as f64 / 86_400_000.0).ceil()),
            };
            remember(db, &new)?;
            moved += 1;
        }
        db.save_config(MIGRATED, "true")?;
        Ok(moved)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::semantic;
    use crate::testing::{TestBrain, fact, fixture_path};

    #[test]
    fn the_old_store_moves_into_the_brain_once() {
        let test = TestBrain::new();
        let db = test.db();
        let old = fixture_path("db/project-memory.sqlite");
        let before = std::fs::read(&old).unwrap();
        // One of the five is expired, one holds an attack.
        assert_eq!(import_old_store(&db, &old).unwrap(), 3);
        assert_eq!(import_old_store(&db, &old).unwrap(), 0);
        assert_eq!(std::fs::read(&old).unwrap(), before);

        let mut items = list(&db, 100).unwrap();
        items.sort_by(|a, b| a.title.cmp(&b.title));
        let seen: Vec<_> =
            items.iter().map(|item| (item.category, item.title.as_str(), item.keywords.as_str(), item.relevance_score, item.expires_at.is_some())).collect();
        assert_eq!(
            seen,
            [
                (Category::FixPattern, "Fix: ENOENT", "enoent, source:auto-extract", 0.7, false),
                (Category::UserNote, "Likes tabs", "source:user", 0.5, false),
                (Category::Convention, "Naming", "naming, source:user", 0.9, true),
            ]
        );
        assert_eq!(import_old_store(&db, Path::new("/nowhere/memory.sqlite")).unwrap(), 0);
    }

    #[test]
    fn a_finished_task_is_remembered_by_its_files() {
        let test = TestBrain::new();
        let db = test.db();
        let files = ["src/net/http.ts", "src/net/tls.ts", "README.md"].map(str::to_owned);
        let id = remember_task(&db, &"a long task ".repeat(20), &files).unwrap().unwrap();
        let memory = semantic::get(&db, id).unwrap().unwrap();
        assert_eq!((js::len(&memory.title), memory.keywords.as_str()), (86, ".ts, .md, net, source:auto-extract"));
        assert_eq!(memory.content, "Files modified: src/net/http.ts, src/net/tls.ts, README.md\nFile types: .ts, .md\nDirectories: src/net");
        assert!(memory.expires_at.is_some());
        assert_eq!(remember_task(&db, "nothing to say", &["Makefile".into()]).unwrap(), None);
    }

    #[test]
    fn an_expired_memory_is_not_listed_and_is_cleaned_up() {
        let test = TestBrain::new();
        let db = test.db();
        let (old, new) = (fact(&db, "Old", "It is over"), fact(&db, "New", "It goes on"));
        db.run("UPDATE brain_semantic SET expires_at = datetime('now', '-1 day') WHERE id = ?", [old]).unwrap();
        let ids = |db| list(db, 10).unwrap().iter().map(|item| item.id).collect::<Vec<_>>();
        assert_eq!(ids(&db), [new]);
        assert_eq!((cleanup(&db).unwrap(), cleanup(&db).unwrap()), (1, 0));
        let row = semantic::get(&db, old).unwrap().unwrap();
        assert_eq!((row.tombstone_reason.as_deref(), row.content.as_str()), (Some("ttl"), ""));
        assert_eq!(serde_json::to_value(&list(&db, 1).unwrap()[0]).unwrap()["relevanceScore"], 0.5);
    }
}
