// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which project a folder is, and which memories belong to it (NEW-24, IMP-25, MEM-64).
//!
//! A project is known by the hash of its folder and by the hash of its repository, the `origin` of `.git/config`. The
//! first identity seen stays its id and later ones become aliases of it, so a folder that moved keeps its memories, and
//! two clones of one repository are one project. What was stored under a later one moves to the project. Only hashes are
//! stored; credentials are dropped before hashing.

use crate::store::{Db, Filter, list};
use crate::types::{EpisodicMemory, MemoryScope, SemanticCategory, SemanticMemory};
use anyhow::Result;
use knox_util::{crypto, uri};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn hash(text: &str) -> String {
    let mut hash = crypto::sha256_hex(text.as_bytes());
    hash.truncate(32);
    hash
}

/// The id that a folder gives on its own (`hashProjectId`). `folder` is hashed as it was given: a path or a file URI.
pub fn path_id(folder: &str) -> String {
    if folder.is_empty() { String::new() } else { hash(folder) }
}

/// `host/owner/repo` for every way to write the URL of one repository: without scheme, user, password, port and `.git`.
pub fn normalize_remote(url: &str) -> String {
    let url = url.trim();
    let after_scheme = url
        .split_once("://")
        .filter(|(scheme, _)| scheme.starts_with(|c: char| c.is_ascii_alphabetic()) && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b"+.-".contains(&b)))
        .map(|(_, rest)| rest);
    let without_user = |text: &str| -> String {
        let host_end = text.find('/').unwrap_or(text.len());
        text[..host_end].find('@').map_or(text, |at| &text[at + 1..]).to_owned()
    };
    let text = match after_scheme {
        Some(rest) => without_user(rest),
        // `git@host:owner/repo`.
        None => {
            let text = without_user(url);
            match text.split_once(':') {
                Some((host, rest)) if !host.is_empty() && !rest.is_empty() && !host.contains(|c: char| c == '/' || c.is_whitespace()) => {
                    format!("{host}/{rest}")
                }
                _ => text,
            }
        }
    };
    let Some((host, rest)) = text.split_once('/') else { return String::new() };
    let host = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    let rest = rest[..rest.find(['?', '#']).unwrap_or(rest.len())].trim_end_matches('/');
    let rest = if rest.len() >= 4 && rest.is_char_boundary(rest.len() - 4) && rest[rest.len() - 4..].eq_ignore_ascii_case(".git") {
        &rest[..rest.len() - 4]
    } else {
        rest
    };
    if host.is_empty() || rest.is_empty() { String::new() } else { format!("{}/{rest}", host.to_lowercase()) }
}

/// The `config` of the repository at `folder`. In a linked worktree or a submodule `.git` is a file that points at it.
fn git_config(folder: &Path) -> Option<PathBuf> {
    let dot_git = folder.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git.join("config"));
    }
    let pointer = fs::read_to_string(&dot_git).ok()?;
    let git_dir = folder.join(pointer.lines().find_map(|line| line.strip_prefix("gitdir:"))?.trim());
    let shared = fs::read_to_string(git_dir.join("commondir")).unwrap_or_default();
    Some(git_dir.join(shared.trim()).join("config"))
}

/// The URL of `origin`, if `folder` is a repository that has one.
pub fn origin_url(folder: &Path) -> Option<String> {
    let config = git_config(folder)?;
    if fs::metadata(&config).ok()?.len() > 1024 * 1024 {
        return None;
    }
    let mut in_origin = false;
    for line in fs::read_to_string(config).ok()?.lines().map(str::trim) {
        if let Some(section) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            let mut words = section.split_whitespace();
            in_origin = words.next().is_some_and(|word| word.eq_ignore_ascii_case("remote")) && words.eq(["\"origin\""]);
        } else if in_origin
            && let Some((key, value)) = line.split_once('=')
            && key.trim() == "url"
            && !value.trim().is_empty()
        {
            return Some(value.trim().into());
        }
    }
    None
}

/// The id that the repository of a folder gives, empty when it has none. The editor names folders by URI; 2.x looked for
/// `.git` under the URI as if it were a path, so there only a plain path had a repository.
pub fn repo_id(folder: &str) -> String {
    if folder.is_empty() {
        return String::new();
    }
    let remote = origin_url(&uri::to_path(folder)).map(|url| normalize_remote(&url)).unwrap_or_default();
    if remote.is_empty() { String::new() } else { hash(&format!("repo:{remote}")) }
}

/// The id of the project that a folder is: the one first given to the folder or to its repository. What it learns it
/// records, so the next lookup by either finds the same.
pub fn resolve_id(db: &Db, folder: &str) -> Result<String> {
    let path_id = path_id(folder);
    if path_id.is_empty() {
        return Ok(path_id);
    }
    let alias_of = |alias: &str| db.value::<String>("SELECT project_id FROM brain_project_aliases WHERE alias = ?", [alias]);
    let add_alias = |alias: &str, project: &str, kind: &str| -> Result<()> {
        if alias != project && db.run("INSERT OR IGNORE INTO brain_project_aliases (alias, project_id, kind) VALUES (?, ?, ?)", (alias, project, kind))? > 0 {
            join_aliases(db)?;
        }
        Ok(())
    };
    let repo_id = repo_id(folder);
    if !repo_id.is_empty()
        && let Some(project) = alias_of(&repo_id)?
    {
        // The folder moved, or it is another clone.
        add_alias(&path_id, &project, "path")?;
        return Ok(project);
    }
    let project = alias_of(&path_id)?.unwrap_or(path_id);
    if !repo_id.is_empty() {
        add_alias(&repo_id, &project, "repo")?;
    }
    Ok(project)
}

/// Gives a project what was stored under its other ids, such as the memories that 2.x kept for each clone of a repository on
/// its own. An id that is itself the project of an alias stays: its folder held another repository before.
pub(crate) fn join_aliases(db: &Db) -> Result<()> {
    db.atomic(|| {
        let join = |table: &str, column: &str| {
            db.run(
                &format!(
                    "UPDATE OR IGNORE {table} SET {column} = (SELECT project_id FROM brain_project_aliases WHERE alias = {table}.{column})
                      WHERE {column} IN (SELECT alias FROM brain_project_aliases WHERE alias NOT IN (SELECT project_id FROM brain_project_aliases))"
                ),
                [],
            )
        };
        let moved = join("brain_sessions", "project_id")? + join("brain_recipes", "project_id")? + join("brain_semantic", "scope_key")?;
        if moved > 0 {
            join("brain_attribution", "scope_key")?;
        }
        Ok(())
    })
}

/// Categories that follow the user into every project.
pub fn is_user_global(category: SemanticCategory) -> bool {
    matches!(category, SemanticCategory::Preference | SemanticCategory::Workflow)
}

/// The conversations whose memories a question may use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectScope {
    /// `None`: all of them. Empty: the project is not known, and only what is user-global may be used.
    pub sessions: Option<Vec<String>>,
    pub project_id: Option<String>,
}

/// The scope of a session, or of a workspace when the session has no row yet (`resolveProjectScope`).
pub fn scope_of(db: &Db, session_id: Option<&str>, folder: Option<&str>) -> Result<ProjectScope> {
    if db.config().memory_scope != MemoryScope::Project {
        return Ok(ProjectScope::default());
    }
    let session_id = session_id.filter(|id| !id.is_empty());
    let session: Option<(Option<String>, Option<String>)> = match session_id {
        Some(id) => db.row("SELECT project_id, workspace_directory FROM brain_sessions WHERE id = ?", [id])?,
        None => None,
    };
    let mut project = session
        .map_or_else(String::new, |(project, folder)| project.filter(|project| !project.is_empty()).unwrap_or_else(|| path_id(&folder.unwrap_or_default())));
    if project.is_empty() {
        project = resolve_id(db, folder.unwrap_or_default())?;
    }
    if project.is_empty() {
        return Ok(ProjectScope { sessions: Some(Vec::new()), project_id: None });
    }
    let mut sessions: Vec<String> = db.values("SELECT id FROM brain_sessions WHERE project_id = ?", [&project])?;
    if let Some(id) = session_id
        && !sessions.iter().any(|session| session == id)
    {
        sessions.push(id.into());
    }
    Ok(ProjectScope { sessions: Some(sessions), project_id: Some(project) })
}

impl ProjectScope {
    /// Limits a query of `brain_semantic` to the scope. It is applied inside every index before ranking, not to its result.
    pub fn limit_semantic(&self, filter: &mut Filter, alias: &str) {
        let Some(sessions) = &self.sessions else { return };
        let p = if alias.is_empty() { String::new() } else { format!("{alias}.") };
        let sessions = list(sessions);
        // FIX-15: a fact whose conversation was deleted has no session any more; `scope_key` still names its project.
        filter.and_values(
            format!(
                "({p}category IN ('preference', 'workflow')
                  OR {p}source_session_id IN (SELECT value FROM json_each(?))
                  OR ({p}source_session_id IS NULL AND COALESCE({p}scope_key, '') != ''
                      AND {p}scope_key IN (SELECT project_id FROM brain_sessions WHERE id IN (SELECT value FROM json_each(?)))))"
            ),
            [sessions.clone(), sessions],
        );
    }

    /// The same for a table with a `session_id`. False when nothing can be in scope.
    pub fn limit_sessions(&self, filter: &mut Filter, column: &str) -> bool {
        let Some(sessions) = &self.sessions else { return true };
        filter.and_with(format!("{column} IN (SELECT value FROM json_each(?))"), list(sessions));
        !sessions.is_empty()
    }

    pub fn keep_semantic(&self, memories: &mut Vec<SemanticMemory>) {
        if let Some(sessions) = &self.sessions {
            let allowed: HashSet<&str> = sessions.iter().map(String::as_str).collect();
            memories.retain(|memory| is_user_global(memory.category) || memory.source_session_id.as_deref().is_some_and(|id| allowed.contains(id)));
        }
    }

    pub fn keep_episodic(&self, memories: &mut Vec<EpisodicMemory>) {
        if let Some(sessions) = &self.sessions {
            let allowed: HashSet<&str> = sessions.iter().map(String::as_str).collect();
            memories.retain(|memory| allowed.contains(memory.session_id.as_str()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::sessions;
    use crate::testing::TestBrain;
    use knox_util::testing::TempDir;
    use serde_json::json;
    use std::fs;

    fn repo(root: &TempDir, name: &str, origin: Option<&str>) -> std::path::PathBuf {
        let folder = root.path().join(name);
        fs::create_dir_all(folder.join(".git")).unwrap();
        let origin = origin.map(|url| format!("[remote \"origin\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n")).unwrap_or_default();
        let config = format!("[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://example.com/other/thing.git\n{origin}");
        fs::write(folder.join(".git/config"), config).unwrap();
        folder
    }

    fn id_of(folder: &Path) -> String {
        repo_id(folder.to_str().unwrap())
    }

    /// What `projectScope.ts` hashed on Windows: the URI of the editor.
    #[test]
    fn a_folder_of_windows_has_the_id_of_2x() {
        let uri = "file:///c%3A/Users/knox/proj";
        assert_eq!(path_id(uri), "5295fd8c2a370c9209b79138f28ffe1c");
        #[cfg(windows)]
        assert_eq!(knox_util::uri::editor_uri(Path::new(r"C:\Users\knox\proj")), uri);
    }

    #[test]
    fn one_form_for_every_way_to_write_a_repository() {
        for url in [
            "https://example.com/acme/widgets.git",
            "https://user:secret@example.com/acme/widgets",
            "git@example.com:acme/widgets.git",
            "ssh://git@EXAMPLE.com:22/acme/widgets.git/",
            "http://example.com/acme/widgets?ref=main",
        ] {
            assert_eq!(normalize_remote(url), "example.com/acme/widgets", "{url}");
        }
        for url in ["", "not a url"] {
            assert_eq!(normalize_remote(url), "", "{url}");
        }
    }

    #[test]
    fn the_repository_is_that_of_origin() {
        let root = TempDir::new("project");
        let folder = repo(&root, "a", Some("git@example.com:acme/reader.git"));
        assert_eq!(origin_url(&folder).as_deref(), Some("git@example.com:acme/reader.git"));
        assert!(id_of(&folder).len() == 32 && id_of(&folder).chars().all(|c| c.is_ascii_hexdigit()));
        // The editor names it by URI.
        assert_eq!(repo_id(&uri::from_path(&folder)), id_of(&folder));
        assert_eq!(id_of(&repo(&root, "b", None)), "");
        assert_eq!(id_of(&root.path().join("no-such-folder")), "");
    }

    #[test]
    fn a_worktree_has_the_repository_of_its_main_folder() {
        let root = TempDir::new("project");
        let main = repo(&root, "main", Some("https://example.com/acme/tree.git"));
        let (linked, git_dir) = (root.path().join("linked"), main.join(".git/worktrees/linked"));
        fs::create_dir_all(&git_dir).unwrap();
        fs::create_dir_all(&linked).unwrap();
        fs::write(git_dir.join("commondir"), "../..\n").unwrap();
        fs::write(linked.join(".git"), format!("gitdir: {}\n", git_dir.display())).unwrap();
        assert!(!id_of(&linked).is_empty());
        assert_eq!(id_of(&linked), id_of(&main));
    }

    fn projects(test: &TestBrain, folders: &[(&str, &Path)]) -> Vec<String> {
        let db = test.db();
        for (session, folder) in folders {
            sessions::create(&db, session, session, folder.to_str().unwrap()).unwrap();
        }
        folders.iter().map(|(session, _)| sessions::get(&db, session).unwrap().unwrap().project_id).collect()
    }

    #[test]
    fn a_project_survives_a_move_of_its_folder() {
        let (test, root) = (TestBrain::new(), TempDir::new("project"));
        let before = repo(&root, "before", Some("https://example.com/acme/moved.git"));
        let first = projects(&test, &[("mv-1", &before)]);
        let after = root.path().join("after");
        fs::rename(&before, &after).unwrap();
        assert_eq!(projects(&test, &[("mv-2", &after)]), first);
        // The first identity stays the id, so what was stored before there were aliases keeps its project.
        assert_eq!(first, [path_id(before.to_str().unwrap())]);
    }

    #[test]
    fn a_folder_that_becomes_a_repository_stays_its_project() {
        let (test, root) = (TestBrain::new(), TempDir::new("project"));
        let folder = root.path().join("late");
        fs::create_dir_all(&folder).unwrap();
        let first = projects(&test, &[("lr-1", &folder)]);
        repo(&root, "late", Some("https://example.com/acme/late.git"));
        assert_eq!(projects(&test, &[("lr-2", &folder)]), first);
        let clone = repo(&root, "clone", Some("git@example.com:acme/late.git"));
        assert_eq!(projects(&test, &[("lr-3", &clone)]), first);
        let other = repo(&root, "other", Some("https://example.com/acme/other.git"));
        assert_ne!(projects(&test, &[("two", &other)]), first);
    }

    /// 2.x gave every clone its own project, because it never found the repository of a folder that the editor names by URI.
    /// Returns the ids of the two clones.
    fn of_2x(db: &Db, clones: [&str; 2]) -> [String; 2] {
        let ids = clones.map(path_id);
        for (folder, id) in clones.iter().zip(&ids) {
            let name = folder.rsplit('/').next().unwrap();
            let of_clone = json!({ "session": format!("old-{name}"), "folder": folder, "id": id });
            for sql in [
                "INSERT INTO brain_sessions (id, workspace_directory, project_id) VALUES (?1 ->> 'session', ?1 ->> 'folder', ?1 ->> 'id')",
                "INSERT INTO brain_semantic (title, content, source_session_id, content_hash, scope_key)
                   VALUES ('only here', ?1 ->> 'session', ?1 ->> 'session', ?1 ->> 'session', ?1 ->> 'id'),
                          ('in both', 'the same', ?1 ->> 'session', 'same', ?1 ->> 'id')",
                "INSERT INTO brain_recipes (id, project_id, title) VALUES (?1 ->> 'session', ?1 ->> 'id', 'recipe')",
                "INSERT INTO brain_attribution (session_id, scope_key) VALUES (?1 ->> 'session', ?1 ->> 'id')",
            ] {
                db.run(sql, [of_clone.to_string()]).unwrap();
            }
        }
        ids
    }

    fn rows_of(db: &Db, project: &str) -> [i64; 4] {
        [("brain_sessions", "project_id"), ("brain_recipes", "project_id"), ("brain_semantic", "scope_key"), ("brain_attribution", "scope_key")]
            .map(|(table, column)| db.count(&format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?"), [project]).unwrap())
    }

    #[test]
    fn clones_bring_the_memories_of_2x_into_their_project() {
        let (test, root) = (TestBrain::new(), TempDir::new("project"));
        let clones = ["first", "second"].map(|name| uri::from_path(&repo(&root, name, Some("git@example.com:acme/two.git"))));
        let db = test.db();
        let [first, second] = of_2x(&db, [&clones[0], &clones[1]]);
        assert_eq!(resolve_id(&db, &clones[0]).unwrap(), first);
        assert_eq!((rows_of(&db, &first), rows_of(&db, &second)), ([1, 1, 2, 1], [1, 1, 2, 1]));
        assert_eq!(resolve_id(&db, &clones[1]).unwrap(), first);
        // A project has the same fact once. The other one is still found by its conversation.
        assert_eq!((rows_of(&db, &first), rows_of(&db, &second)), ([2, 2, 3, 2], [0, 0, 1, 0]));
        let scope = scope_of(&db, None, Some(&clones[1])).unwrap();
        assert_eq!(scope.sessions.map(|sessions| sessions.len()), Some(2));
    }

    #[test]
    fn a_brain_of_3_0_0_is_joined_when_it_opens() {
        let test = TestBrain::new();
        let [first, second] = of_2x(&test.db(), ["file:///w/first", "file:///w/second"]);
        let other = path_id("file:///w/other");
        let add = "INSERT INTO brain_project_aliases (alias, project_id, kind) VALUES (?, ?, ?)";
        test.db().run(add, [second.as_str(), first.as_str(), "path"]).unwrap();
        let db = Db::open(test.db().path(), Default::default()).unwrap();
        assert_eq!(rows_of(&db, &first)[0], 2);
        // The first folder holds another repository now. What it had belongs to the one before.
        db.run(add, [first.as_str(), other.as_str(), "path"]).unwrap();
        join_aliases(&db).unwrap();
        assert_eq!((rows_of(&db, &first)[0], rows_of(&db, &other)[0]), (2, 0));
    }
}
