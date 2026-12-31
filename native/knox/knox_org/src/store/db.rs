// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Opening `org.sqlite` without losing data (ORG-003).
//!
//! `PRAGMA user_version` is the version of the schema. An existing file is backed up before it is migrated (the newest three
//! backups stay), and a file that is not a database is moved aside. A file from a newer Knox is refused and left as it is: the
//! guards read these rows, so a wrong reading is worse than no board.

use super::events;
use super::{ErrorCode, OrgStoreError};
use anyhow::{Context as _, Result};
use knox_util::clock;
use knox_util::log::Logger;
use rusqlite::{Connection, OptionalExtension, ffi};
use std::fs;
use std::path::{Path, PathBuf};

const LOG: Logger = Logger("org");
pub const KEEP_BACKUPS: usize = 3;

/// Takes the schema one version up.
pub type Migration = fn(&Connection) -> Result<()>;

/// Migration `i` leads from version `i` to `i + 1`. Never change one that shipped; append.
pub const MIGRATIONS: &[Migration] = &[|conn| {
    conn.execute_batch(events::DDL)?;
    conn.execute_batch(
        "
      CREATE TABLE org_rows (
        rid            INTEGER PRIMARY KEY,
        kind           TEXT    NOT NULL,
        id             TEXT    NOT NULL,
        schema_version INTEGER NOT NULL,
        state          TEXT,
        body           TEXT    NOT NULL,
        updated_at     INTEGER NOT NULL,
        UNIQUE (kind, id)
      );
      CREATE INDEX org_rows_kind_state ON org_rows (kind, state, updated_at);
      CREATE TABLE org_counters (
        kind TEXT PRIMARY KEY,
        next INTEGER NOT NULL
      ) WITHOUT ROWID;
      CREATE VIRTUAL TABLE org_fts USING fts5(
        kind UNINDEXED,
        id UNINDEXED,
        text,
        tokenize = 'unicode61 remove_diacritics 2'
      );
    ",
    )?;
    // Deleted text also leaves the index (I-10).
    conn.execute_batch("INSERT INTO org_fts (org_fts, rank) VALUES ('secure-delete', 1);")?;
    Ok(())
}];

pub(super) struct Opened {
    pub conn: Connection,
    pub from_version: usize,
    pub backup: Option<PathBuf>,
    pub corrupt: Option<PathBuf>,
}

fn stamp() -> String {
    clock::now_iso().replace([':', '.'], "-")
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub fn backups_dir(db: &Path) -> PathBuf {
    db.with_file_name("backups")
}

/// The file is definitely not a usable database; any other error may pass.
fn is_corruption(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<rusqlite::Error>().and_then(rusqlite::Error::sqlite_error_code),
        Some(rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase)
    )
}

fn move_aside(db: &Path) -> Result<PathBuf> {
    let aside = with_suffix(db, &format!(".corrupt-{}", stamp()));
    fs::rename(db, &aside).with_context(|| format!("cannot move the corrupt {} aside", db.display()))?;
    for extra in ["-wal", "-shm"] {
        let from = with_suffix(db, extra);
        if from.exists()
            && let Err(error) = fs::rename(&from, with_suffix(&aside, extra))
        {
            LOG.warn(format!("cannot move {} aside: {error}", from.display()));
        }
    }
    Ok(aside)
}

/// A log without its database belongs to another file.
fn remove_orphan_log(db: &Path) {
    if !db.exists() {
        for extra in ["-wal", "-shm"] {
            // Mostly there is none.
            let _ = fs::remove_file(with_suffix(db, extra));
        }
    }
}

fn version_of(conn: &Connection) -> Result<usize> {
    let check: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_CORRUPT), Some("database disk image is malformed".into())).into());
    }
    let version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    Ok(version as usize)
}

/// Opens without writing: the other pragmas change the header, and a newer file must stay as it is.
fn probe(db: &Path) -> Result<(Connection, usize)> {
    let conn = Connection::open(db)?;
    conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
    let version = version_of(&conn)?;
    Ok((conn, version))
}

fn back_up(conn: &Connection, db: &Path, version: usize) -> Result<PathBuf> {
    let dir = backups_dir(db);
    fs::create_dir_all(&dir)?;
    let name = |n: usize| dir.join(format!("org-v{version}-{}{}.sqlite", stamp(), if n == 0 { String::new() } else { format!("-{n}") }));
    let Some(copy) = (0..).map(name).find(|path| !path.exists()) else { anyhow::bail!("no free name for a backup") };
    fold_log(conn);
    knox_util::private::create(&copy)?;
    conn.execute("VACUUM INTO ?", [copy.to_string_lossy()])?;
    let mut backups: Vec<PathBuf> = fs::read_dir(&dir)?.flatten().map(|entry| entry.path()).collect();
    backups.retain(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("org-v") && name.ends_with(".sqlite")));
    backups.sort();
    for old in &backups[..backups.len().saturating_sub(KEEP_BACKUPS)] {
        if let Err(error) = fs::remove_file(old) {
            LOG.warn(format!("cannot remove the old backup {}: {error}", old.display()));
        }
    }
    Ok(copy)
}

/// Another window that reads can prevent it, which does no harm.
pub(super) fn fold_log(conn: &Connection) {
    if let Err(error) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
        LOG.debug(format!("the write-ahead log stays: {error}"));
    }
}

/// Runs `work` in one transaction that takes the write lock at once, so that nothing it read can change under it.
pub(super) fn transaction<T>(conn: &Connection, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let done = work(conn).and_then(|value| {
        conn.execute_batch("COMMIT")?;
        Ok(value)
    });
    if done.is_err()
        && !conn.is_autocommit()
        && let Err(error) = conn.execute_batch("ROLLBACK")
    {
        LOG.error(format!("cannot roll back: {error}"));
    }
    done
}

/// Under the lock `<db>.init.lock`, because a backup and a migration must not run in two windows at once.
pub(super) fn open(db: &Path, migrations: &[Migration]) -> Result<Opened> {
    remove_orphan_log(db);
    let mut corrupt = None;
    knox_util::private::create(db).with_context(|| format!("cannot create {}", db.display()))?;
    let (conn, from_version) = match probe(db) {
        Ok(opened) => opened,
        Err(error) if is_corruption(&error) && db.exists() => {
            corrupt = Some(move_aside(db)?);
            knox_util::private::create(db)?;
            (Connection::open(db)?, 0)
        }
        Err(error) => return Err(error.context(format!("cannot open {}", db.display()))),
    };
    if from_version > migrations.len() {
        let message = format!("org.sqlite is schema v{from_version}; this Knox understands v{}. Update Knox.", migrations.len());
        return Err(OrgStoreError::new(ErrorCode::NewerSchema, message).into());
    }
    // `secure_delete`: erased rows must not stay in free pages (contract I-10).
    conn.execute_batch(
        "PRAGMA busy_timeout = 5000; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON;",
    )?;
    let backup = if (1..migrations.len()).contains(&from_version) { Some(back_up(&conn, db, from_version)?) } else { None };
    for (version, migrate) in migrations.iter().enumerate().skip(from_version) {
        transaction(&conn, |conn| {
            migrate(conn)?;
            conn.pragma_update(None, "user_version", version as u32 + 1)?;
            Ok(())
        })?;
    }
    Ok(Opened { conn, from_version, backup, corrupt })
}

/// The first row of a query, if any.
pub(super) fn first<T>(
    conn: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
    read: impl FnOnce(&rusqlite::Row) -> rusqlite::Result<T>,
) -> Result<Option<T>> {
    Ok(conn.prepare_cached(sql)?.query_row(params, read).optional()?)
}
