// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! ORG-080: where a memory applies, as tags in the namespace `scope:`.
//!
//! `scope:project`, `scope:team:<id>`, `scope:role:<id>`, `scope:file:<path>`, `scope:ticket:<id>`. Retrieval stays lexical:
//! a scoped recall ranks hits with an asked scope first, and may add a few memories of a strong scope (a ticket, a file)
//! that the words missed.

use super::{Db, LOG, is_constraint, list, reconcile};
use crate::types::MemoryKind;
use anyhow::Result;
use knox_util::js;
use std::collections::{HashMap, HashSet};

const MAX_TAGS: usize = 32;

/// The tag of a scope: `team:Web` is `scope:team:web`. A path has to be inside the workspace.
pub fn tag(scope: &str) -> Option<String> {
    let scope = js::trim(scope).to_lowercase();
    let scope = scope.strip_prefix("scope:").unwrap_or(&scope);
    if scope == "project" {
        return Some("scope:project".into());
    }
    let (kind, value) = scope.split_once(':')?;
    let value = js::trim(value);
    let valid = match kind {
        "team" | "role" => {
            value.len() <= 64
                && value.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
                && value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
        }
        "ticket" => value
            .strip_prefix("kx-")
            .is_some_and(|number| (1..=9).contains(&number.len()) && !number.starts_with('0') && number.bytes().all(|b| b.is_ascii_digit())),
        "file" => {
            let path = value.strip_prefix("./").unwrap_or(value);
            let has_drive = matches!(path.as_bytes(), [letter, b':', ..] if letter.is_ascii_lowercase());
            let inside = !path.starts_with(['/', '~']) && !has_drive && !path.contains(['\\', '\0']) && path.split('/').all(|part| part != "..");
            return (!path.is_empty() && js::len(path) <= 400 && inside).then(|| format!("scope:file:{path}"));
        }
        _ => false,
    };
    valid.then(|| format!("scope:{kind}:{value}"))
}

/// The tags of the valid scopes, each once.
pub fn tags<S: AsRef<str>>(scopes: &[S]) -> Vec<String> {
    let mut seen = HashSet::new();
    scopes.iter().filter_map(|scope| tag(scope.as_ref())).filter(|tag| seen.insert(tag.clone())).take(MAX_TAGS).collect()
}

/// A ticket or a file is specific enough to bring in a memory that the words of the question missed.
pub fn is_strong(tag: &str) -> bool {
    tag.starts_with("scope:ticket:") || tag.starts_with("scope:file:")
}

pub fn add<S: AsRef<str>>(db: &Db, kind: MemoryKind, id: i64, scopes: &[S]) -> Result<u64> {
    let mut added = 0;
    for tag in tags(scopes) {
        added += db.run("INSERT OR IGNORE INTO brain_tags (memory_type, memory_id, tag) VALUES (?, ?, ?)", (kind, id, tag))?;
    }
    Ok(added)
}

/// The scope tags of each memory that has any.
pub fn of(db: &Db, kind: MemoryKind, ids: &[i64]) -> Result<HashMap<i64, Vec<String>>> {
    let rows: Vec<(i64, String)> = db.rows(
        "SELECT memory_id, tag FROM brain_tags WHERE memory_type = ? AND memory_id IN (SELECT value FROM json_each(?)) AND tag LIKE 'scope:%' ORDER BY id",
        (kind, list(ids)),
    )?;
    let mut tags: HashMap<i64, Vec<String>> = HashMap::new();
    for (id, tag) in rows {
        tags.entry(id).or_default().push(tag);
    }
    Ok(tags)
}

/// The project that owns each fact, empty when none is recorded.
pub fn projects_of(db: &Db, ids: &[i64]) -> Result<HashMap<i64, String>> {
    let rows: Vec<(i64, String)> =
        db.rows("SELECT id, COALESCE(scope_key, '') FROM brain_semantic WHERE id IN (SELECT value FROM json_each(?))", [list(ids)])?;
    Ok(rows.into_iter().collect())
}

/// Facts with any of these scopes that hold now, newest first. With `project`, a fact of another project is left out (ORG-182).
pub fn facts_with<S: AsRef<str>>(db: &Db, scopes: &[S], limit: i64, project: &str) -> Result<Vec<i64>> {
    db.values(
        "SELECT DISTINCT s.id, s.created_at FROM brain_tags t JOIN brain_semantic s ON s.id = t.memory_id
          WHERE t.memory_type = 'semantic' AND t.tag IN (SELECT value FROM json_each(?1))
            AND s.tombstoned_at IS NULL
            AND COALESCE(datetime(s.expires_at) > datetime('now'), 1)
            AND (s.valid_to IS NULL OR datetime(s.valid_to) > datetime('now'))
            AND (?2 = '' OR s.scope_key IS NULL OR s.scope_key = '' OR s.scope_key = ?2)
          ORDER BY s.created_at DESC, s.id DESC LIMIT ?3",
        (list(tags(scopes)), project, limit.clamp(1, 100)),
    )
}

/// ORG-182: gives facts that were stored without a session to the project of `session_id`. Only a row that still has no
/// session and still has the scope is touched, so an id that was used again after a wipe is never taken.
pub fn adopt<S: AsRef<str>>(db: &Db, session_id: &str, facts: &[(i64, S)]) -> Result<u64> {
    let project = reconcile::scope_key(db, Some(session_id))?;
    if project.is_empty() {
        return Ok(0);
    }
    let mut adopted = 0;
    for (id, scope) in facts {
        let Some(tag) = tag(scope.as_ref()) else { continue };
        let moved = db.run(
            "UPDATE brain_semantic SET source_session_id = ?, scope_key = ?
              WHERE id = ? AND (source_session_id IS NULL OR source_session_id = '') AND tombstoned_at IS NULL
                AND EXISTS (SELECT 1 FROM brain_tags t WHERE t.memory_type = 'semantic' AND t.memory_id = brain_semantic.id AND t.tag = ?)",
            (session_id, &project, id, tag),
        );
        match moved {
            Ok(moved) => adopted += moved,
            // The project holds this fact already; the row stays where it is.
            Err(error) if is_constraint(&error) => LOG.debug(format_args!("memory {id} is a fact its project has")),
            Err(error) => return Err(error),
        }
    }
    Ok(adopted)
}

/// MEM-73: an erased memory keeps no tags, scopes or others; they are content too.
pub fn drop_tags(db: &Db, kind: MemoryKind, ids: &[i64]) -> Result<u64> {
    db.run("DELETE FROM brain_tags WHERE memory_type = ? AND memory_id IN (SELECT value FROM json_each(?))", (kind, list(ids)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_of_scopes() {
        for (scope, wanted) in [
            ("project", "scope:project"),
            ("team:Web", "scope:team:web"),
            ("role:tech-lead", "scope:role:tech-lead"),
            ("ticket:KX-12", "scope:ticket:kx-12"),
            ("file:./src/Cli.ts", "scope:file:src/cli.ts"),
            ("scope:team:web", "scope:team:web"),
        ] {
            assert_eq!(tag(scope).as_deref(), Some(wanted), "{scope}");
        }
        for scope in ["file:../etc/passwd", "file:/abs", "file:~/x", "ticket:CR-1", "team:", "nope:x", "pinned", "file:c:/x", ":x", "ticket:kx-0"] {
            assert_eq!(tag(scope), None, "{scope}");
        }
        assert_eq!(tags(&["team:web", "TEAM:web", "bad"]), ["scope:team:web"]);
        assert!(is_strong("scope:file:a.ts") && is_strong("scope:ticket:kx-1") && !is_strong("scope:team:web"));
    }
}
