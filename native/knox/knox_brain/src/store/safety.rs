// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Keeps `brain.sqlite` whole and bounded: a backup before a migration, a corrupt file set aside, the `max_bytes` valve.

use super::{Db, LOG, filters, list, schema};
use crate::config::{MemoryConfig, js_number};
use crate::time;
use crate::types::MemoryKind;
use anyhow::{Context as _, Result};
use rusqlite::{Connection, ErrorCode};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// 5 s: another window may be writing.
pub(crate) const BUSY: Duration = Duration::from_secs(5);
const KEEP_BACKUPS: usize = 3;
const SIDE_FILES: [&str; 2] = ["-wal", "-shm"];

/// The files that SQLite keeps with a database have its name with more behind it.
pub fn beside(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

pub fn backups_dir(db_path: &Path) -> PathBuf {
    db_path.with_file_name("backups")
}

/// What [`prepare`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Prepared {
    /// The copy made before a migration.
    pub backup: Option<PathBuf>,
    /// Where the corrupt file went.
    pub corrupt: Option<PathBuf>,
}

/// Runs before the brain is opened. It never fails: opening reports what is wrong with the file.
pub fn prepare(path: &Path) -> Prepared {
    if !path.exists() {
        remove_orphan_wal(path);
        return Prepared::default();
    }
    let version = match inspect(path) {
        Ok(Some(version)) => version,
        Ok(None) => return set_aside(path),
        Err(error) => {
            // Only definite corruption moves the file. Another window that holds it, or any other error, does not.
            let code = error.downcast_ref::<rusqlite::Error>().and_then(rusqlite::Error::sqlite_error_code);
            if matches!(code, Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)) {
                return set_aside(path);
            }
            LOG.warn(format_args!("the brain could not be checked: {error:#}"));
            return Prepared::default();
        }
    };
    if version >= schema::VERSION {
        return Prepared::default();
    }
    match back_up(path, version) {
        Ok(backup) => Prepared { backup: Some(backup), corrupt: None },
        Err(error) => {
            LOG.warn(format_args!("no backup of the brain before its migration: {error:#}"));
            Prepared::default()
        }
    }
}

/// `user_version`, `None` when the file is damaged.
fn inspect(path: &Path) -> Result<Option<i64>> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(BUSY)?;
    let check: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    let version = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    Ok((check == "ok").then_some(version))
}

fn set_aside(path: &Path) -> Prepared {
    let to = beside(path, &format!(".corrupt-{}", time::file_stamp()));
    if let Err(error) = fs::rename(path, &to) {
        LOG.error(format_args!("the brain is corrupt and cannot be moved aside: {error}"));
        return Prepared::default();
    }
    for suffix in SIDE_FILES {
        let side = beside(path, suffix);
        if side.exists()
            && let Err(error) = fs::rename(&side, beside(&to, suffix))
        {
            LOG.warn(format_args!("{} stays beside the new brain: {error}", side.display()));
        }
    }
    LOG.error(format_args!("the brain is corrupt; it is kept as {}", to.display()));
    Prepared { backup: None, corrupt: Some(to) }
}

/// Removes a log whose database is gone. SQLite would replay it into the next file of that name.
fn remove_orphan_wal(path: &Path) {
    for side in SIDE_FILES.map(|suffix| beside(path, suffix)) {
        if side.exists()
            && let Err(error) = fs::remove_file(&side)
        {
            LOG.warn(format_args!("{} cannot be removed: {error}", side.display()));
        }
    }
}

/// Copies the database, with its log folded in, to `backups/`.
fn back_up(path: &Path, version: i64) -> Result<PathBuf> {
    let dir = backups_dir(path);
    fs::create_dir_all(&dir)?;
    let to = dir.join(format!("brain-v{version}-{}.sqlite", time::file_stamp()));
    let conn = Connection::open(path)?;
    conn.busy_timeout(BUSY)?;
    knox_util::private::create(&to)?;
    // Another window that reads keeps the log; VACUUM INTO reads through it either way.
    conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    conn.execute("VACUUM INTO ?", [to.to_str().context("the path of the brain is not text")?])?;
    prune_backups(&dir)?;
    Ok(to)
}

/// Keeps the newest few copies made before a migration. (2.x sorted the copies of a wiped brain among them; those came
/// last, and from the third on every new migration copy was deleted at once.)
fn prune_backups(dir: &Path) -> Result<()> {
    let mut copies: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("brain-v") && name.ends_with(".sqlite")))
        .collect();
    // The name has the version before the time, so the files are ordered by the time in it.
    copies.sort_by_key(|path| path.file_name().and_then(|name| name.to_str()).and_then(|name| name.splitn(3, '-').nth(2)).map(str::to_owned));
    for old in &copies[..copies.len().saturating_sub(KEEP_BACKUPS)] {
        fs::remove_file(old)?;
    }
    Ok(())
}

pub(super) fn apply_pragmas(db: &Db) -> Result<()> {
    let conn = db.connection();
    conn.busy_timeout(BUSY)?;
    conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.query_row("PRAGMA wal_autocheckpoint = 1000", [], |_| Ok(()))?;
    conn.query_row("PRAGMA journal_size_limit = 67108864", [], |_| Ok(()))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(())
}

// ── The size valve ────────────────────────────────────────────────────────

/// The cap on `brain.sqlite` and its log; 0 is none. `KNOX_BRAIN_MAX_BYTES` wins over the settings.
pub fn max_bytes(config: &MemoryConfig) -> u64 {
    max_bytes_with(std::env::var("KNOX_BRAIN_MAX_BYTES").ok().as_deref(), config)
}

pub(super) fn max_bytes_with(env: Option<&str>, config: &MemoryConfig) -> u64 {
    let default = MemoryConfig::default().max_bytes;
    let bytes = env.filter(|env| !env.trim().is_empty()).map_or(config.max_bytes, |env| js_number(env).unwrap_or(default));
    (if bytes.is_finite() && bytes >= 0.0 { bytes } else { default }) as u64
}

const REASON: &str = "max_bytes";
/// Rows given back per step; a memory forgotten a moment ago is among the last.
const RECLAIM_BATCH: i64 = 250;
const AUDIT_KEEP: i64 = 1000;

fn size_on_disk(path: &Path) -> u64 {
    [path.to_path_buf(), beside(path, "-wal")].iter().filter_map(|file| fs::metadata(file).ok()).map(|file| file.len()).sum()
}

fn used_bytes(db: &Db) -> Result<f64> {
    Ok((db.pragma_number("page_count")? - db.pragma_number("freelist_count")?) as f64 * db.pragma_number("page_size")? as f64)
}

/// MEM-04, MEM-06: brings the file under `max_bytes`: expired facts, then the oldest turns, are tombstoned, tombstones are
/// given back oldest first, and the file is compacted. A live fact, an entity or a procedure is never deleted for space.
/// Returns the number of rows it took, `None` when there was nothing to do.
pub fn enforce_size_cap(db: &Db, max_bytes: u64) -> Result<Option<u64>> {
    if max_bytes == 0 || size_on_disk(db.path()) <= max_bytes {
        return Ok(None);
    }
    db.fold_wal();
    let target = max_bytes as f64 * 0.9;
    let expired = format!("SELECT id FROM brain_semantic WHERE tombstoned_at IS NULL AND {} AND {}", filters::EXPIRED, filters::NOT_PINNED);
    let expired: Vec<i64> = db.values(&expired, [])?;
    let mut taken = tombstone(db, MemoryKind::Semantic, &expired)?;
    for _ in 0..40 {
        if used_bytes(db)? <= target {
            break;
        }
        let reclaimed = reclaim(db)?;
        if reclaimed > 0 {
            taken += reclaimed;
            continue;
        }
        let live = db.count("SELECT COUNT(*) FROM brain_episodic WHERE tombstoned_at IS NULL", [])?;
        let oldest: Vec<i64> =
            db.values("SELECT id FROM brain_episodic WHERE tombstoned_at IS NULL ORDER BY created_at ASC, id ASC LIMIT ?", [(live / 5).max(100)])?;
        let tombstoned = tombstone(db, MemoryKind::Episodic, &oldest)?;
        if tombstoned == 0 {
            break;
        }
        taken += tombstoned + reclaim(db)?;
    }
    if used_bytes(db)? > target {
        // The last resort: the oldest entries of the audit log, never all of it.
        taken += db.run(
            "DELETE FROM brain_audit_log WHERE id IN (
               SELECT id FROM brain_audit_log ORDER BY created_at ASC, id ASC LIMIT MAX(0, (SELECT COUNT(*) FROM brain_audit_log) - ?))",
            [AUDIT_KEEP],
        )?;
    }
    db.fold_wal();
    if taken > 0 {
        // Another window with an open transaction prevents it; the next start tries again.
        if let Err(error) = db.batch("VACUUM") {
            LOG.warn(format_args!("the brain is not compacted: {error:#}"));
        }
        db.fold_wal();
    }
    Ok(Some(taken))
}

fn tombstone(db: &Db, kind: MemoryKind, ids: &[i64]) -> Result<u64> {
    if ids.is_empty() {
        return Ok(0);
    }
    db.atomic(|| {
        let sql = format!(
            "UPDATE {} SET tombstoned_at = datetime('now'), tombstone_reason = ?, tier = 'frozen'
              WHERE id IN (SELECT value FROM json_each(?)) AND tombstoned_at IS NULL",
            kind.table()
        );
        let done = db.run(&sql, (REASON, list(ids)))?;
        let details = json!({ "reason": REASON, "via": REASON, "count": ids.len(), "ids": &ids[..ids.len().min(32)] });
        db.run(
            "INSERT INTO brain_audit_log (action, target_type, target_id, details) VALUES ('tombstone', ?, ?, ?)",
            (kind, ids[0].to_string(), details.to_string()),
        )?;
        Ok(done)
    })
}

/// Deletes the oldest tombstones and what pointed at them.
fn reclaim(db: &Db) -> Result<u64> {
    db.atomic(|| {
        let mut remaining = RECLAIM_BATCH;
        for kind in [MemoryKind::Semantic, MemoryKind::Episodic] {
            let sql = format!(
                "DELETE FROM {table} WHERE id IN (SELECT id FROM {table} WHERE tombstoned_at IS NOT NULL ORDER BY created_at ASC, id ASC LIMIT ?)",
                table = kind.table()
            );
            remaining -= db.run(&sql, [remaining])? as i64;
        }
        let deleted = (RECLAIM_BATCH - remaining) as u64;
        Ok(if deleted > 0 { deleted + prune_dangling_leaves(db)? } else { 0 })
    })
}

/// Drops the leaves of the summary tree whose memory was deleted. A tombstone still counts as an original (losslessness).
pub fn prune_dangling_leaves(db: &Db) -> Result<u64> {
    db.run(
        "DELETE FROM brain_summary_tree
          WHERE kind = 'leaf' AND NOT (
            (COALESCE(leaf_type, '') = 'semantic' AND CAST(COALESCE(leaf_id, '') AS INTEGER) IN (SELECT id FROM brain_semantic))
            OR (COALESCE(leaf_type, '') = 'episodic' AND CAST(COALESCE(leaf_id, '') AS INTEGER) IN (SELECT id FROM brain_episodic))
          )",
        [],
    )
}
