//! base/parts/storage/node/storage.ts: `SQLiteStorageDatabase` with the `Storage` cache in front of it, the
//! `state.vscdb` files of the global and workspace storage scopes. Writes go to disk on every change, where
//! upstream batches them for 100 ms. A fresh opener handles corruption under an exclusive file lock.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::ValueRef;
use rusqlite::{Connection, ErrorCode, ffi, params};

pub mod profiles;
pub mod state;

/// Matches upstream `SQLiteStorageDatabase.BUSY_OPEN_TIMEOUT` (2000 ms).
const OPEN_BUSY_TIMEOUT: Duration = Duration::from_millis(2000);

pub struct Storage {
    items: BTreeMap<String, String>,
    /// Closed immediately on corruption, before releasing the shared file lock.
    connection: Option<Connection>,
    /// Declared after `connection` so field drop order keeps the shared lock through SQLite close.
    lease: Option<fs::File>,
    /// The database file; `None` for a storage that lives in memory by request.
    path: Option<PathBuf>,
    /// SQLite busy timeout used only when opening or flushing pending writes on close (never on interactive calls).
    open_busy_timeout: Duration,
    /// The file could not be opened or created and the data lives in memory until close.
    in_memory_fallback: bool,
    /// `in_memory_fallback` was caused by `SQLITE_BUSY`/`SQLITE_LOCKED` on open, so pending writes can replay on close.
    opened_busy: bool,
    /// The corrupt connection has retired. Only the local cache remains accessible.
    erroneous: bool,
    /// Unpersisted writes (including those made during a busy-open fallback), replayed on a later write or close.
    pending_writes: BTreeMap<String, PendingWrite>,
}

/// What the database held before a refused change was queued.
#[derive(Clone)]
enum Baseline {
    /// A change that carries no baseline — a plain `set`/`delete` (no conflict result to hand back, so an
    /// acknowledged workspace-trust or extension-state change is never dropped) or a handle that opened while the
    /// database was locked and never read the row: its queued changes replay unconditionally.
    Unread,
    /// The committed row read before the write: a replay applies the change only while the row still holds it, so
    /// a queued write never overwrites a row another handle changed since.
    Committed(Option<String>),
    /// The read before the write failed (a durable record write): whether another handle changed the row since is
    /// unknown, so the automatic replay drops the change and takes the committed row for the cache. Repeating the
    /// refused `set_durable`/`delete_durable` explicitly attempts the database operation again.
    Unknown,
}

/// A change the database refused: the value the storage wants the row to hold and what the row held before the
/// write was attempted (`Baseline`).
#[derive(Clone)]
struct PendingWrite {
    value: Option<String>,
    baseline: Baseline,
}

impl Storage {
    /// Opens or creates the database at `path`. A corrupt file is replaced by its `.backup`, else by an empty
    /// database; a locked or unwritable path falls back to memory without touching the file on disk.
    pub fn open(path: &Path) -> Storage {
        Self::open_with_busy_timeout(path, OPEN_BUSY_TIMEOUT)
    }

    fn open_with_busy_timeout(path: &Path, open_busy_timeout: Duration) -> Storage {
        let mut storage = Self::in_memory();
        storage.path = Some(path.to_owned());
        storage.open_busy_timeout = open_busy_timeout;
        match connect(path, open_busy_timeout) {
            Ok((connection, items, lease)) => {
                storage.connection = Some(connection);
                storage.items = items;
                storage.lease = Some(lease);
            }
            Err(error) => {
                eprintln!("[storage {}] open(): {error}", path.display());
                storage.in_memory_fallback = true;
                storage.opened_busy = error.downcast_ref::<rusqlite::Error>().is_some_and(is_busy_error)
                    || error.downcast_ref::<std::io::Error>().is_some_and(|err| err.kind() == std::io::ErrorKind::WouldBlock);
            }
        }
        storage
    }

    pub fn in_memory() -> Storage {
        Storage {
            items: BTreeMap::new(),
            connection: None,
            lease: None,
            path: None,
            open_busy_timeout: Duration::ZERO,
            in_memory_fallback: false,
            opened_busy: false,
            erroneous: false,
            pending_writes: BTreeMap::new(),
        }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.items.get(key).map(String::as_str)
    }

    pub fn items(&self) -> impl Iterator<Item = (&str, &String)> {
        self.items.iter().map(|(key, value)| (key.as_str(), value))
    }

    /// The items whose keys start with `prefix`, in key order, without walking the others.
    pub fn items_with_prefix<'a>(&'a self, prefix: &'a str) -> impl Iterator<Item = (&'a str, &'a String)> {
        self.items.range::<str, _>((std::ops::Bound::Included(prefix), std::ops::Bound::Unbounded)).take_while(move |(key, _)| key.starts_with(prefix)).map(|(key, value)| (key.as_str(), value))
    }

    pub fn set(&mut self, key: &str, value: String) {
        // An equal cached value is no write — except over a queued one: repeating a set the database refused writes
        // the database operation itself now instead of waiting for the pending queue to flush.
        if self.items.get(key) == Some(&value) && !self.pending_writes.contains_key(key) {
            return;
        }
        self.items.insert(key.to_owned(), value);
        if self.in_memory_fallback {
            if self.opened_busy {
                self.queue(key, Some(self.items[key].clone()), Baseline::Unread);
            }
            return;
        }
        let Some(connection) = self.connection.as_ref() else { return };
        // No baseline: plain setters have no conflict result to hand back, so a refused change replays unconditionally
        // as it did before the durable record existed (workspace trust and extension state write through here).
        let value = &self.items[key];
        let result = write_item(connection, key, value);
        if let Err(error) = result {
            self.queue(key, Some(value.clone()), Baseline::Unread);
            self.check::<()>(Err(error), "updateItems()");
        } else {
            self.pending_writes.remove(key);
            self.flush_pending_writes(true);
        }
    }

    pub fn delete(&mut self, key: &str) {
        let previous = self.items.remove(key);
        // A queued delete that failed is retried even though the item is already out of the cache: repeating the
        // delete writes the database operation itself now instead of waiting for the pending queue to flush.
        if previous.is_none() && !self.opened_busy && !self.pending_writes.contains_key(key) {
            return;
        }
        if self.in_memory_fallback {
            if self.opened_busy {
                self.queue(key, None, Baseline::Unread);
            }
            return;
        }
        let Some(connection) = self.connection.as_ref() else { return };
        // No baseline: a plain delete replays unconditionally (see `set`).
        let result = delete_item(connection, key);
        if let Err(error) = result {
            self.queue(key, None, Baseline::Unread);
            self.check::<()>(Err(error), "updateItems()");
        } else {
            self.pending_writes.remove(key);
            self.flush_pending_writes(true);
        }
    }

    /// `set`, answering whether the storage file holds the value: a storage with no database (in-memory), an
    /// in-memory fallback, and a write that failed and is only queued all count as not saved. A durable set always
    /// writes the row: an equal cached value can be stale next to another handle that changed the file.
    pub fn set_durable(&mut self, key: &str, value: String) -> bool {
        self.write_durable(key, Some(value))
    }

    /// `delete`, answering whether the storage file dropped the item (`false` without a database, on an in-memory
    /// fallback or a queued failed delete). A durable delete always runs the delete, so a key missing from this
    /// handle's cache but written by another handle is dropped too.
    pub fn delete_durable(&mut self, key: &str) -> bool {
        self.write_durable(key, None)
    }

    /// `delete_durable` only while the file still holds `expected`: a row another handle replaced since — a
    /// successor's record — is left alone. Answers whether the file no longer holds `expected`; `false` only when
    /// the delete could not run (a locked or unavailable database), so the caller retries.
    pub fn delete_durable_while(&mut self, key: &str, expected: &str) -> bool {
        if self.in_memory_fallback {
            return false;
        }
        let Some(connection) = self.connection.as_ref() else { return false };
        let result = connection.execute("DELETE FROM ItemTable WHERE key = ?1 AND value = ?2", params![key, expected]);
        match self.check(result, "updateItems()") {
            Some(_) => {
                self.pending_writes.remove(key);
                if self.items.get(key).map(String::as_str) == Some(expected) {
                    self.items.remove(key);
                }
                self.flush_pending_writes(false);
                true
            }
            None => false,
        }
    }

    /// One database write for the durable setters, never skipped for a cache hit: updates the cache, queues a write
    /// the file refused (replayed on a later successful write or close), and answers whether the file holds the
    /// result.
    fn write_durable(&mut self, key: &str, value: Option<String>) -> bool {
        match &value {
            Some(value) => {
                self.items.insert(key.to_owned(), value.clone());
            }
            None => {
                self.items.remove(key);
            }
        }
        if self.in_memory_fallback {
            if self.opened_busy {
                self.queue(key, value, Baseline::Unread);
            }
            return false;
        }
        let Some(connection) = self.connection.as_ref() else { return false };
        let baseline = baseline_of(connection, key);
        let result = match &value {
            Some(value) => write_item(connection, key, value),
            None => delete_item(connection, key),
        };
        if let Err(error) = result {
            self.queue(key, value, baseline);
            self.check::<()>(Err(error), "updateItems()");
        } else {
            self.pending_writes.remove(key);
            self.flush_pending_writes(false);
        }
        self.connection.is_some() && !self.in_memory_fallback && !self.pending_writes.contains_key(key)
    }

    /// Queues a change the database refused. A durable change queued behind a live connection remembers the
    /// committed row it replaced (`baseline_of`, `stored_item` before the write, never this handle's cache): the
    /// replay applies it only while the database still holds that baseline, so a queued write cannot overwrite a row
    /// another handle changed since. A change with no baseline (`Baseline::Unread`: a plain `set`/`delete`, or a
    /// handle that opened while the database was locked) replays unconditionally, while a failed read of a durable
    /// write (`Baseline::Unknown`) drops the change on replay and takes the committed row. A key that already has a
    /// queued change takes the newest request's baseline, so a durable change replayed after another handle committed
    /// against it is not skipped. When that read failed it keeps an older committed baseline, never `Unread`: a durable
    /// change must not replay unconditionally.
    fn queue(&mut self, key: &str, value: Option<String>, baseline: Baseline) {
        let baseline = match (baseline, self.pending_writes.get(key)) {
            (Baseline::Unknown, Some(PendingWrite { baseline: Baseline::Committed(row), .. })) => Baseline::Committed(row.clone()),
            (baseline, _) => baseline,
        };
        self.pending_writes.insert(key.to_owned(), PendingWrite { value, baseline });
    }

    /// The item the storage file holds, read back from the database: the committed value, never this handle's cache
    /// or a change it queued and the database refused (`pending_writes`) — a pending write is no committed value and
    /// a pending delete is no committed absence, so the row reads as the database holds it (and the cache keeps the
    /// pending change). `Err` when the database could not be read or the on-disk storage is unavailable (its open
    /// fell back to memory, or a corrupt read retired the connection) — a failed read is not an absent item; the
    /// cache stays as it was, so the caller can retry instead of trusting a value the file may no longer hold. A
    /// storage that lives in memory by request has no file and holds no durable item: `Ok(None)`.
    pub fn get_durable(&mut self, key: &str) -> Result<Option<String>, ()> {
        if self.in_memory_fallback || (self.connection.is_none() && self.path.is_some()) {
            return Err(());
        }
        let Some(connection) = self.connection.as_ref() else { return Ok(None) };
        let result = stored_item(connection, key);
        let stored = match self.check(result, "getDurable()") {
            Some(stored) => stored,
            None => return Err(()),
        };
        if !self.pending_writes.contains_key(key) {
            match &stored {
                Some(value) => {
                    self.items.insert(key.to_owned(), value.clone());
                }
                None => {
                    self.items.remove(key);
                }
            }
        }
        Ok(stored)
    }

    /// The database file; `None` for a storage in memory.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// The cache takes a value that another window's `Storage` of the same file already wrote (storage.ts
    /// `onDidChangeValue` of another window).
    pub fn take_written(&mut self, key: &str, value: String) {
        self.items.insert(key.to_owned(), value);
        self.pending_writes.remove(key);
    }

    /// Rereads the cache from the file, which another process may have written.
    pub fn refresh(&mut self) {
        if self.connection.is_none() || self.in_memory_fallback {
            return;
        }
        if let Some(mut items) = self.read_stored_items() {
            for (key, queued) in &self.pending_writes {
                match &queued.value {
                    Some(value) => {
                        items.insert(key.clone(), value.clone());
                    }
                    None => {
                        items.remove(key);
                    }
                }
            }
            self.items = items;
        }
    }

    /// `checkIntegrity(full)`: SQLite's verdict, `ok` for a healthy file.
    pub fn check_integrity(&mut self, full: bool) -> String {
        if self.erroneous {
            return "error".into();
        }
        let Some(connection) = self.connection.as_ref() else { return "ok".into() };
        let sql = if full { "PRAGMA integrity_check" } else { "PRAGMA quick_check" };
        let result = connection.query_row(sql, [], |row| row.get::<_, String>(0));
        self.check(result, "checkIntegrity()").unwrap_or_else(|| "error".into())
    }

    /// Replays the queued changes a matching baseline still allows. `plain` says the write that made the database
    /// reachable was a plain `set`/`delete`: a durable write is no flush point for a plain change queued after a
    /// refusal — it carries no baseline and would overwrite a row another handle changed since — so only a plain
    /// write or close replays one, as it did before the durable record existed.
    fn flush_pending_writes(&mut self, plain: bool) {
        if self.pending_writes.is_empty() || self.in_memory_fallback {
            return;
        }
        let pending: BTreeMap<String, PendingWrite> = self
            .pending_writes
            .iter()
            .filter(|(_, queued)| plain || !matches!(queued.baseline, Baseline::Unread))
            .map(|(key, queued)| (key.clone(), queued.clone()))
            .collect();
        if pending.is_empty() {
            return;
        }
        let Some(connection) = self.connection.as_mut() else { return };
        let result = replay_writes(connection, &pending);
        if let Some(conflicts) = self.check(result, "updateItems()") {
            // A queued change skipped because another handle changed the row is not in the file: the cache takes
            // the committed value, so a read or an equal-value fast path cannot answer with the discarded change.
            for (key, stored) in conflicts {
                match stored {
                    Some(value) => {
                        self.items.insert(key, value);
                    }
                    None => {
                        self.items.remove(&key);
                    }
                }
            }
            for key in pending.keys() {
                self.pending_writes.remove(key);
            }
        }
    }

    /// `getItems()` read from the database, not the cache.
    fn read_stored_items(&mut self) -> Option<BTreeMap<String, String>> {
        let result = read_items(self.connection.as_ref()?);
        self.check(result, "getItems()")
    }

    #[cfg(test)]
    fn stored_items(&mut self) -> BTreeMap<String, String> {
        self.read_stored_items().unwrap_or_default()
    }

    /// Retire the connection before allowing a new opener to replace its database.
    fn check<T>(&mut self, result: rusqlite::Result<T>, operation: &str) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                eprintln!("[storage {}] {operation}: {error}", self.name());
                if is_corrupt_error(&error) {
                    self.erroneous = true;
                    self.connection.take();
                    self.lease.take();
                }
                None
            }
        }
    }

    fn name(&self) -> String {
        self.path.as_deref().map_or(":memory:".into(), |path| path.display().to_string())
    }
}

impl Storage {
    /// Replay outstanding changes before publishing a backup of this database.
    fn close(&mut self, path: &Path) -> Result<(), Box<dyn Error>> {
        if self.opened_busy && !self.pending_writes.is_empty() {
            let lease = shared_lease(path)?;
            let (connection, _) = do_connect(path, self.open_busy_timeout)?;
            self.connection = Some(connection);
            self.lease = Some(lease);
        }
        let Some(connection) = self.connection.as_mut() else { return Ok(()) };
        if !self.pending_writes.is_empty() {
            connection.busy_timeout(self.open_busy_timeout)?;
            replay_writes(connection, &self.pending_writes)?;
        }
        backup(connection, path)
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        let Some(path) = self.path.take() else { return };
        if let Err(error) = self.close(&path) {
            eprintln!("[storage {}] close(): {error}", path.display());
        }
    }
}

/// One item of a database another app owns (an import): opened read-only, so neither the file nor its journal
/// changes; `None` when the file or the key is missing or the database is locked.
pub fn read_item(path: &Path, key: &str) -> Option<String> {
    let connection = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX).ok()?;
    connection.query_row("SELECT value FROM ItemTable WHERE key = ?1", params![key], |row| row.get_ref(0).map(text)).ok()
}

fn lock_file(path: &Path) -> std::io::Result<fs::File> {
    fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)
}

fn shared_lease(path: &Path) -> std::io::Result<fs::File> {
    let lease = lock_file(&path.with_added_extension("lock"))?;
    lease.try_lock_shared().map_err(std::io::Error::from)?;
    Ok(lease)
}

type OpenDatabase = (Connection, BTreeMap<String, String>, fs::File);

fn connect(path: &Path, timeout: Duration) -> Result<OpenDatabase, Box<dyn Error>> {
    let lease = shared_lease(path)?;
    match do_connect(path, timeout) {
        Ok((connection, items)) => return Ok((connection, items, lease)),
        Err(error) if is_corrupt_error(&error) => (),
        Err(error) => return Err(error.into()),
    }

    // Only replace the path with every participating SQLite connection closed. Recheck
    // under the exclusive lock because another opener may already have restored it.
    lease.unlock()?;
    match lease.try_lock() {
        Ok(()) => {
            match do_connect(path, timeout) {
                Err(error) if is_corrupt_error(&error) => recover_from_backup(path, timeout)?,
                result => drop(result?),
            }
            lease.unlock()?;
        }
        Err(fs::TryLockError::WouldBlock) => (),
        Err(fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    lease.try_lock_shared().map_err(std::io::Error::from)?;
    let (connection, items) = do_connect(path, timeout)?;
    Ok((connection, items, lease))
}

fn recover_from_backup(path: &Path, timeout: Duration) -> Result<(), Box<dyn Error>> {
    // SQLite sidecars belong to the damaged database. Never attach them to a replacement.
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_owned();
        sidecar.push(suffix);
        if Path::new(&sidecar).try_exists()? {
            return Err("database still has SQLite sidecars".into());
        }
    }

    let parent = path.parent().unwrap_or(Path::new("."));
    let mut replacement = tempfile::NamedTempFile::new_in(parent)?;
    match fs::copy(backup_path(path), replacement.path()) {
        Ok(_) => match do_connect(replacement.path(), timeout) {
            Ok(connected) => drop(connected),
            Err(error) if is_corrupt_error(&error) => replacement = tempfile::NamedTempFile::new_in(parent)?,
            Err(error) => return Err(error.into()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
        Err(error) => return Err(error.into()),
    }
    replacement.persist(path)?;
    Ok(())
}

/// Opens the file, creates the table, reads all items to verify the table pages are intact, then clears
/// `busy_timeout` so interactive main-thread statements never block the UI thread.
fn do_connect(path: &Path, open_busy_timeout: Duration) -> rusqlite::Result<(Connection, BTreeMap<String, String>)> {
    let connection = Connection::open(path)?;
    connection.busy_timeout(open_busy_timeout)?;
    connection.execute_batch("PRAGMA user_version = 1;CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);")?;
    let items = read_items(&connection)?;
    connection.busy_timeout(Duration::ZERO)?;
    Ok((connection, items))
}

fn write_item(connection: &Connection, key: &str, value: &str) -> rusqlite::Result<usize> {
    let sql = "INSERT INTO ItemTable VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value WHERE value != excluded.value";
    connection.execute(sql, params![key, value])
}

fn delete_item(connection: &Connection, key: &str) -> rusqlite::Result<usize> {
    connection.execute("DELETE FROM ItemTable WHERE key = ?1", params![key])
}

/// Replays the queued changes a matching baseline still allows and answers the rows it skipped with the value the
/// file holds for them, so the caller can reconcile its cache with the committed state. A change whose baseline
/// read failed (`Baseline::Unknown`) is skipped too: what it would overwrite is unknown.
fn replay_writes(connection: &mut Connection, pending: &BTreeMap<String, PendingWrite>) -> rusqlite::Result<Vec<(String, Option<String>)>> {
    let transaction = connection.transaction()?;
    let mut conflicts = Vec::new();
    for (key, queued) in pending {
        match &queued.baseline {
            Baseline::Unread => {}
            Baseline::Committed(baseline) => {
                let stored = stored_item(&transaction, key)?;
                if stored != *baseline {
                    // Another handle changed the row since this change was queued: the queued change is stale.
                    conflicts.push((key.clone(), stored));
                    continue;
                }
            }
            Baseline::Unknown => {
                conflicts.push((key.clone(), stored_item(&transaction, key)?));
                continue;
            }
        }
        match &queued.value {
            Some(value) => {
                write_item(&transaction, key, value)?;
            }
            None => {
                delete_item(&transaction, key)?;
            }
        }
    }
    transaction.commit()?;
    Ok(conflicts)
}

fn is_busy_error(error: &rusqlite::Error) -> bool {
    matches!(error.sqlite_error_code(), Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked))
}

fn is_corrupt_error(error: &rusqlite::Error) -> bool {
    matches!(error.sqlite_error_code(), Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase))
        || matches!(error.sqlite_error().map(|err| err.extended_code.get()), Some(ffi::SQLITE_IOERR_SHORT_READ))
}

fn read_items(connection: &Connection) -> rusqlite::Result<BTreeMap<String, String>> {
    let mut statement = connection.prepare("SELECT * FROM ItemTable")?;
    let rows = statement.query_map([], |row| Ok((text(row.get_ref(0)?), text(row.get_ref(1)?))))?;
    rows.collect()
}

/// One item as the database file holds it, `None` while the key is absent.
fn stored_item(connection: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    use rusqlite::OptionalExtension;
    connection.query_row("SELECT value FROM ItemTable WHERE key = ?1", params![key], |row| row.get_ref(0).map(text)).optional()
}

/// The baseline a refused write is queued with: the committed row `stored_item` reads, or `Baseline::Unknown` when
/// that read fails — the replay then drops the change instead of overwriting a row another handle may have changed.
fn baseline_of(connection: &Connection, key: &str) -> Baseline {
    match stored_item(connection, key) {
        Ok(stored) => Baseline::Committed(stored),
        Err(_) => Baseline::Unknown,
    }
}

/// Upstream writes strings, which SQLite stores as TEXT; a BLOB written by another tool is read as UTF-8.
fn text(value: ValueRef) -> String {
    match value {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => String::from_utf8_lossy(bytes).into_owned(),
        ValueRef::Integer(number) => number.to_string(),
        ValueRef::Real(number) => number.to_string(),
        ValueRef::Null => String::new(),
    }
}

/// Publish a consistent SQLite snapshot, including committed WAL pages, only after it succeeds.
fn backup(connection: &Connection, path: &Path) -> Result<(), Box<dyn Error>> {
    // Serialize snapshot creation and publication so an older snapshot cannot publish last.
    let publisher = lock_file(&path.with_added_extension("backup.lock"))?;
    match publisher.try_lock() {
        Ok(()) => (),
        Err(fs::TryLockError::WouldBlock) => return Ok(()),
        Err(fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let temporary = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    connection.backup(rusqlite::MAIN_DB, temporary.path(), rusqlite::backup::NO_PROGRESS)?;
    // A snapshot of a WAL database can inherit WAL mode. Make the published file readable without sidecars.
    {
        let snapshot = Connection::open(temporary.path())?;
        snapshot.execute_batch("PRAGMA journal_mode=DELETE")?;
        let verdict: String = snapshot.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
        if verdict != "ok" {
            return Err(verdict.into());
        }
    }
    temporary.persist(backup_path(path))?;
    Ok(())
}

fn backup_path(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_owned();
    backup.push(".backup");
    PathBuf::from(backup)
}

/// The SQLiteStorageDatabase and Storage cases of base/parts/storage/test/node/storage.integrationTest.ts.
/// Left out: event, flush-timing and concurrency cases (writes here are synchronous) and `optimize`.
#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("code-gpui-storage-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_items() -> Vec<(String, String)> {
        vec![("foo".into(), "bar".into()), ("some/foo/path".into(), "some/bar/path".into()), (r#"{"foo":"bar"}"#.into(), r#"{"bar":"foo"}"#.into())]
    }

    fn insert(storage: &mut Storage, items: &[(String, String)]) {
        for (key, value) in items {
            storage.set(key, value.clone());
        }
    }

    /// `testDBBasics`, checked against the file rather than the cache.
    fn db_basics(path: &Path) -> bool {
        let mut storage = Storage::open(path);
        let opened_erroneous = storage.erroneous || storage.in_memory_fallback;
        assert_eq!(storage.stored_items().len(), 0);
        let items = sample_items();
        insert(&mut storage, &items);
        let stored = storage.stored_items();
        assert_eq!(stored.len(), 3);
        assert_eq!(stored["foo"], "bar");
        assert_eq!(stored["some/foo/path"], "some/bar/path");
        assert_eq!(stored[r#"{"foo":"bar"}"#], r#"{"bar":"foo"}"#);

        storage.delete("foo");
        let stored = storage.stored_items();
        assert_eq!(stored.len(), 2);
        assert!(!stored.contains_key("foo"));

        insert(&mut storage, &items);
        storage.set("foo", "otherbar".into());
        assert_eq!(storage.stored_items()["foo"], "otherbar");

        for key in ["foo", "bar", "some/foo/path", r#"{"foo":"bar"}"#] {
            storage.delete(key);
        }
        assert_eq!(storage.stored_items().len(), 0);
        assert!(!storage.erroneous);
        opened_erroneous
    }

    #[test]
    fn basics() {
        let dir = test_dir("basics");
        assert!(!db_basics(&dir.join("storage.db")));
        assert!(!db_basics(&dir.join("storage.db")), "open multiple times");
    }

    #[test]
    fn corrupt_db_falls_back_to_empty_db() {
        let dir = test_dir("corrupt");
        let path = dir.join("broken.db");
        fs::write(&path, "This is a broken DB").unwrap();
        let mut storage = Storage::open(&path);
        assert!(!storage.in_memory_fallback);
        assert_eq!(storage.stored_items().len(), 0);
        drop(storage);
        db_basics(&path);
    }

    #[test]
    fn corrupt_db_restores_from_previous_backup() {
        let dir = test_dir("backup");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        fs::write(&path, "This is now a broken DB").unwrap();
        let mut storage = Storage::open(&path);
        let stored = storage.stored_items();
        assert_eq!(stored.len(), 3);
        assert_eq!(stored["some/foo/path"], "some/bar/path");
        assert!(!storage.erroneous);
    }

    #[test]
    fn corrupt_db_falls_back_to_empty_db_if_backup_is_corrupt() {
        let dir = test_dir("backup-corrupt");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        fs::write(&path, "This is now a broken DB").unwrap();
        fs::write(backup_path(&path), "This is now also a broken DB").unwrap();
        assert_eq!(Storage::open(&path).stored_items().len(), 0);
        db_basics(&path);
    }

    #[test]
    fn corrupt_close_defers_to_backup_on_reopen() {
        let path = test_dir("runtime-corrupt").join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        let mut storage = Storage::open(&path);
        fs::write(&path, "broken database").unwrap();
        assert_ne!(storage.check_integrity(true), "ok");
        drop(storage);
        assert_eq!(fs::read(&path).unwrap(), b"broken database");
        assert_eq!(read_file_items(&backup_path(&path)), expected_sample_map());
        assert_eq!(Storage::open(&path).stored_items(), expected_sample_map());
    }

    #[test]
    fn values_survive_reopen_and_pass_integrity_checks() {
        let dir = test_dir("reopen");
        let path = dir.join("storage.db");
        let mut storage = Storage::open(&path);
        storage.set("workbench.panel.height", "419".into());
        storage.set(&"very.long.key.".repeat(40), "is long".into());
        assert_eq!(storage.check_integrity(true), "ok");
        assert_eq!(storage.check_integrity(false), "ok");
        drop(storage);
        let storage = Storage::open(&path);
        assert_eq!(storage.get("workbench.panel.height"), Some("419"));
        assert_eq!(storage.get(&"very.long.key.".repeat(40)), Some("is long"));
    }

    #[test]
    fn very_large_item_value() {
        let dir = test_dir("large");
        let mut storage = Storage::open(&dir.join("storage.db"));
        let large: String = (0..3_600_000u32).map(|index| char::from(b'a' + (index % 26) as u8)).collect();
        storage.set("super.large.string", large.clone());
        storage.set("colorthemedata", "{}".into());
        assert_eq!(storage.stored_items()["super.large.string"], large);
        storage.delete("super.large.string");
        let stored = storage.stored_items();
        assert!(!stored.contains_key("super.large.string"));
        assert_eq!(stored["colorthemedata"], "{}");
    }

    #[test]
    fn lots_of_insert_and_delete() {
        let dir = test_dir("many");
        let mut storage = Storage::open(&dir.join("storage.db"));
        for index in 0..400 {
            storage.set(&format!("key{index}"), format!("value{index}"));
        }
        assert_eq!(storage.stored_items().len(), 400);
        for index in 0..400 {
            storage.delete(&format!("key{index}"));
        }
        assert_eq!(storage.stored_items().len(), 0);
    }

    #[test]
    fn invalid_path_falls_back_to_memory() {
        let dir = test_dir("invalid");
        let mut storage = Storage::open(&dir.join("nonexist/storage.db"));
        assert!(storage.in_memory_fallback);
        storage.set("foo", "bar".into());
        assert_eq!(storage.get("foo"), Some("bar"));
    }

    fn read_file_items(path: &Path) -> BTreeMap<String, String> {
        let connection = Connection::open(path).unwrap();
        read_items(&connection).unwrap()
    }

    fn expected_sample_map() -> BTreeMap<String, String> {
        sample_items().into_iter().collect()
    }

    fn hold_exclusive_lock(path: &Path, hold: Duration, insert_row: Option<(&'static str, &'static str)>) -> std::thread::JoinHandle<()> {
        let path = path.to_owned();
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let connection = Connection::open(&path).unwrap();
            connection.execute_batch("BEGIN EXCLUSIVE").unwrap();
            locked_tx.send(()).unwrap();
            std::thread::sleep(hold);
            if let Some((key, value)) = insert_row {
                connection.execute("INSERT INTO ItemTable VALUES (?1, ?2)", params![key, value]).unwrap();
            }
            connection.execute_batch("COMMIT").unwrap();
        });
        locked_rx.recv().unwrap();
        handle
    }

    #[test]
    fn busy_refresh_preserves_cache_live_db_and_backup() {
        let dir = test_dir("busy-refresh");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        assert_eq!(read_file_items(&backup_path(&path)), expected_sample_map());

        let mut storage = Storage::open_with_busy_timeout(&path, Duration::from_millis(20));
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();

        storage.refresh();
        assert!(!storage.erroneous);
        assert_eq!(storage.get("foo"), Some("bar"));
        assert_eq!(storage.get("some/foo/path"), Some("some/bar/path"));
        assert_eq!(storage.get(r#"{"foo":"bar"}"#), Some(r#"{"bar":"foo"}"#));

        drop(storage);
        blocker.execute_batch("ROLLBACK").unwrap();
        drop(blocker);

        assert_eq!(read_file_items(&path), expected_sample_map());
        assert_eq!(read_file_items(&backup_path(&path)), expected_sample_map());
    }

    /// A change the plain `set`/`delete` queued while another connection's exclusive lock refused both the row read
    /// and the write replays unconditionally once the lock clears, as before the durable record existed: a refused
    /// read never drops a caller's acknowledged change (workspace trust mementos, extension state).
    #[test]
    fn busy_set_and_delete_replay_on_drop_preserving_concurrent_writes() {
        let dir = test_dir("busy-write-replay");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());

        let mut storage = Storage::open_with_busy_timeout(&path, Duration::from_millis(50));
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        blocker.execute("INSERT INTO ItemTable VALUES (?1, ?2)", params!["concurrent", "kept"]).unwrap();

        storage.set("blocked", "value".into());
        storage.delete("foo");
        assert!(!storage.erroneous);
        assert_eq!(storage.pending_writes.len(), 2);

        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        drop(storage);

        let mut expected = expected_sample_map();
        expected.insert("concurrent".into(), "kept".into());
        expected.insert("blocked".into(), "value".into());
        expected.remove("foo");
        assert_eq!(read_file_items(&path), expected, "the plain changes replay once the lock clears");
        assert_eq!(read_file_items(&backup_path(&path)), expected);
    }

    /// A plain `set` or `delete` whose write the database refused (the row still readable) replays unconditionally
    /// once the lock clears: its caller got no conflict result, so a row another handle changed meanwhile does not
    /// drop the acknowledged workspace-trust or extension-state change (merge-base behavior).
    #[test]
    fn refused_plain_writes_replay_unconditionally_over_a_row_another_handle_changed() {
        let dir = test_dir("plain-baseline-concurrent");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        let mut first = Storage::open(&path);
        let mut second = Storage::open(&path);
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        first.set("key", "queued".into());
        first.delete("foo");
        assert_eq!(first.pending_writes.len(), 2, "the row still reads but the write is refused");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert!(second.set_durable("key", "other".into()), "another handle changes the queued row");
        assert!(second.set_durable("foo", "granted".into()), "and the deleted row");
        first.set("trigger", "x".into());
        assert_eq!(read_item(&path, "key").as_deref(), Some("queued"), "the plain set replays over the other handle's row");
        assert_eq!(read_item(&path, "foo"), None, "the plain delete replays too");
        assert_eq!(first.get("key"), Some("queued"));
        assert_eq!(first.get("foo"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn busy_write_held_through_drop_does_not_wipe_live_db_or_backup() {
        let dir = test_dir("busy-write-drop");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());

        let mut storage = Storage::open_with_busy_timeout(&path, Duration::from_millis(20));
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();

        storage.set("blocked", "value".into());
        storage.delete("foo");
        assert!(!storage.erroneous);

        drop(storage);
        blocker.execute_batch("ROLLBACK").unwrap();
        drop(blocker);

        assert_eq!(read_file_items(&path), expected_sample_map());
        assert_eq!(read_file_items(&backup_path(&path)), expected_sample_map());
    }

    #[test]
    fn busy_open_does_not_unlink_live_db_and_replays_writes_on_drop() {
        let dir = test_dir("busy-open");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        assert_eq!(read_file_items(&backup_path(&path)), expected_sample_map());

        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        blocker.execute("INSERT INTO ItemTable VALUES (?1, ?2)", params!["during_lock", "kept"]).unwrap();

        let mut storage = Storage::open_with_busy_timeout(&path, Duration::from_millis(20));
        assert!(storage.in_memory_fallback);
        assert!(storage.opened_busy);
        assert!(!storage.erroneous);
        storage.set("fallback", "in-memory".into());
        storage.delete("foo");
        assert_eq!(storage.get("fallback"), Some("in-memory"));

        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        drop(storage);

        let mut expected_live = expected_sample_map();
        expected_live.remove("foo");
        expected_live.insert("during_lock".into(), "kept".into());
        expected_live.insert("fallback".into(), "in-memory".into());
        assert_eq!(read_file_items(&path), expected_live);
        assert_eq!(read_file_items(&backup_path(&path)), expected_live);
    }

    #[test]
    fn recovery_lock_allows_busy_open_and_replays_queued_write() {
        let dir = test_dir("contended-recovery-lock");
        let path = dir.join("state.vscdb");
        let lease = lock_file(&path.with_added_extension("lock")).unwrap();
        lease.lock().unwrap();
        let (opened, ready) = std::sync::mpsc::channel();
        let (release, closing) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let path = &path;
            scope.spawn(move || {
                let mut storage = Storage::open(path);
                storage.set("pending", "value".into());
                opened.send(()).unwrap();
                closing.recv().unwrap();
                drop(storage);
            });
            let result = ready.recv_timeout(Duration::from_secs(2));
            drop(lease);
            release.send(()).unwrap();
            result.unwrap();
        });
        assert_eq!(read_item(&path, "pending").as_deref(), Some("value"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn backup_lock_allows_close_and_preserves_last_snapshot() {
        let dir = test_dir("contended-backup-lock");
        let path = dir.join("state.vscdb");
        Storage::open(&path).set("value", "previous".into());
        let mut storage = Storage::open(&path);
        storage.set("value", "current".into());
        let publisher = lock_file(&path.with_added_extension("backup.lock")).unwrap();
        publisher.lock().unwrap();
        let (closed, finished) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            scope.spawn(move || {
                drop(storage);
                closed.send(()).unwrap();
            });
            let result = finished.recv_timeout(Duration::from_secs(2));
            drop(publisher);
            result.unwrap();
        });
        assert_eq!(read_item(&path, "value").as_deref(), Some("current"));
        assert_eq!(read_item(&backup_path(&path), "value").as_deref(), Some("previous"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn backup_includes_committed_rows_in_another_connections_wal() {
        let path = test_dir("wal-backup").join("storage.db");
        let storage = Storage::open(&path);
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("PRAGMA journal_mode=WAL").unwrap();
        write_item(&writer, "committed", "present").unwrap();
        drop(storage);
        assert_eq!(read_item(&backup_path(&path), "committed").as_deref(), Some("present"));
    }

    #[test]
    fn stale_corrupt_handle_preserves_recovered_rows_on_close() {
        let path = test_dir("stale-corrupt-close").join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        let mut stale = Storage::open(&path);
        fs::write(&path, "broken database").unwrap();
        assert_ne!(stale.check_integrity(true), "ok");
        assert!(stale.erroneous);

        let mut recovered = Storage::open(&path);
        assert_eq!(recovered.get("foo"), Some("bar"));
        recovered.set("new", "committed".into());
        drop(recovered);
        let mut expected = expected_sample_map();
        expected.insert("new".into(), "committed".into());
        assert_eq!(read_file_items(&path), expected);
        assert_eq!(read_file_items(&backup_path(&path)), expected);
        drop(stale);
        assert_eq!(read_file_items(&path), expected);
        assert_eq!(read_file_items(&backup_path(&path)), expected);
    }

    #[test]
    fn recovery_waits_for_other_disk_handles_to_retire() {
        let path = test_dir("recovery-shared-lock").join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        let mut live = Storage::open(&path);
        fs::write(&path, "broken database").unwrap();
        let fallback = Storage::open(&path);
        assert!(fallback.in_memory_fallback);
        assert_eq!(fs::read(&path).unwrap(), b"broken database");
        assert_ne!(live.check_integrity(true), "ok");
        let recovered = Storage::open(&path);
        assert_eq!(recovered.items, expected_sample_map());
        assert_eq!(read_file_items(&backup_path(&path)), expected_sample_map());
    }

    #[test]
    fn readonly_write_failure_preserves_other_windows_rows() {
        let path = test_dir("readonly-write").join("storage.db");
        let mut storage = Storage::open(&path);
        let writer = Connection::open(&path).unwrap();
        write_item(&writer, "concurrent", "present").unwrap();
        storage.connection.as_ref().unwrap().execute_batch("PRAGMA query_only=ON").unwrap();
        storage.set("failed", "local".into());
        drop(storage);
        assert_eq!(read_item(&path, "concurrent").as_deref(), Some("present"));
    }

    #[test]
    fn corrupt_item_table_page_recovers_from_backup_on_open() {
        let dir = test_dir("corrupt-table-page");
        let path = dir.join("storage.db");
        {
            let mut storage = Storage::open(&path);
            for i in 0..80 {
                storage.set(&format!("key-{i:03}"), "v".repeat(200));
            }
        }
        let expected = read_file_items(&backup_path(&path));
        assert_eq!(expected.len(), 80);

        // Corrupt the last data page while keeping the SQLite header and schema (page 1) valid.
        let mut bytes = fs::read(&path).unwrap();
        assert!(bytes.len() >= 8192, "expected multi-page database, got {} bytes", bytes.len());
        let last_page_start = bytes.len() - 4096;
        for byte in &mut bytes[last_page_start..] {
            *byte = 0xFF;
        }
        fs::write(&path, bytes).unwrap();

        // Confirm schema pragma still succeeds while SELECT fails with corruption.
        let probe = Connection::open(&path).unwrap();
        probe.execute_batch("PRAGMA user_version = 1; CREATE TABLE IF NOT EXISTS ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);").unwrap();
        assert!(is_corrupt_error(&read_items(&probe).unwrap_err()));
        drop(probe);

        let storage = Storage::open(&path);
        assert!(!storage.in_memory_fallback);
        assert!(!storage.erroneous);
        assert_eq!(storage.items, expected);
        assert_eq!(read_file_items(&backup_path(&path)), expected);
        drop(storage);
        assert_eq!(read_file_items(&path), expected);
    }

    #[test]
    fn brief_lock_succeeds_on_open_and_interactive_calls_do_not_block() {
        let dir = test_dir("brief-lock");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());

        let handle = hold_exclusive_lock(&path, Duration::from_millis(25), Some(("from_open_lock", "1")));
        let mut storage = Storage::open_with_busy_timeout(&path, Duration::from_millis(1000));
        handle.join().unwrap();
        assert!(!storage.in_memory_fallback);
        assert!(!storage.erroneous);
        assert_eq!(storage.get("foo"), Some("bar"));
        assert_eq!(storage.get("from_open_lock"), Some("1"));

        // Interactive set/refresh must return promptly instead of blocking for open_busy_timeout (1000 ms).
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let started = std::time::Instant::now();
        storage.refresh();
        storage.set("queued", "val".into());
        assert!(started.elapsed() < Duration::from_millis(200), "interactive call blocked for {:?}", started.elapsed());
        blocker.execute_batch("ROLLBACK").unwrap();
        drop(blocker);

        // Next successful write opportunistically flushes pending writes too. The plain set queued while the lock
        // refused both the read and the write replays once the lock is gone, as before the durable record existed.
        storage.set("flush_trigger", "ok".into());
        assert!(storage.pending_writes.is_empty());
        assert_eq!(read_file_items(&path).get("queued").map(String::as_str), Some("val"), "a plain set queued during the lock replays on the next flush");
        assert_eq!(read_file_items(&path).get("flush_trigger").map(String::as_str), Some("ok"));
        drop(storage);
        assert_eq!(read_item(&backup_path(&path), "queued").as_deref(), Some("val"));
    }

    #[test]
    fn runtime_corruption_on_refresh_retires_the_connection() {
        let dir = test_dir("runtime-corrupt-refresh");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());

        let mut storage = Storage::open(&path);
        fs::write(&path, "This is now a broken DB").unwrap();
        storage.refresh();
        assert!(storage.erroneous);
        assert_eq!(storage.get("foo"), Some("bar"));

        storage.set("retired", "local".into());
        assert_eq!(storage.get("retired"), Some("local"));
        drop(storage);

        assert_eq!(fs::read(&path).unwrap(), b"This is now a broken DB");
        assert_eq!(read_file_items(&backup_path(&path)), expected_sample_map());
    }

    /// `set_durable` / `delete_durable`: a storage in memory reports its items as not saved; the database file
    /// reports them as saved (and the file holds them).
    #[test]
    fn durable_writes_report_whether_the_file_holds_them() {
        let mut memory = Storage::in_memory();
        assert!(!memory.set_durable("key", "value".into()), "in memory, nothing is durable");
        assert_eq!(memory.get_durable("key"), Ok(None), "the cached value of an unacknowledged write is no durable item");
        assert!(!memory.delete_durable("key"));
        let dir = test_dir("durable");
        let mut storage = Storage::open(&dir.join("storage.db"));
        assert!(storage.set_durable("key", "value".into()));
        assert_eq!(storage.get_durable("key"), Ok(Some("value".to_string())));
        assert_eq!(storage.stored_items().get("key").map(String::as_str), Some("value"));
        assert!(storage.delete_durable("key"));
        assert_eq!(storage.get_durable("key"), Ok(None));
        assert_eq!(storage.stored_items().get("key"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The durable setters never trust this handle's cache: another handle can change the file after the cache
    /// loaded, so a durable set writes even when the cache already holds the value and a durable delete drops a key
    /// this handle never saw.
    #[test]
    fn durable_writes_and_deletes_ignore_a_matching_but_stale_cache() {
        let dir = test_dir("durable-stale-cache");
        let path = dir.join("storage.db");
        let mut first = Storage::open(&path);
        assert!(first.set_durable("key", "8".into()));
        let mut second = Storage::open(&path);
        assert_eq!(second.get("key"), Some("8"), "the second handle's cache holds 8");
        assert!(first.set_durable("key", "10".into()));
        assert!(second.set_durable("key", "8".into()), "the durable set writes although its cache already holds 8");
        assert_eq!(read_item(&path, "key").as_deref(), Some("8"), "the file holds the durable set, not the other handle's 10");

        let mut writer = Storage::open(&path);
        assert!(writer.set_durable("added", "1".into()));
        assert!(second.delete_durable("added"), "the durable delete runs although the cache has no key");
        assert_eq!(read_item(&path, "added"), None, "the other handle's row is dropped");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The durable read goes to the database: a record another window cleared cannot come back from this window's
    /// stale cache, and a read the database lock refused is an error, not a stale answer — once the lock is gone the
    /// empty database reads as absent.
    #[test]
    fn get_durable_reads_the_database_past_a_stale_cache() {
        let dir = test_dir("durable-stale");
        let path = dir.join("storage.db");
        let mut first = Storage::open(&path);
        assert!(first.set_durable("key", "8".into()));
        let mut second = Storage::open_with_busy_timeout(&path, Duration::from_millis(50));
        assert_eq!(second.get_durable("key"), Ok(Some("8".to_string())), "the second opener sees the record");
        assert!(first.delete_durable("key"));
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        assert_eq!(second.get_durable("key"), Err(()), "a locked read fails instead of trusting the stale cache");
        assert_eq!(second.get("key"), Some("8"), "the failed read leaves the cache as it was");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert_eq!(second.get_durable("key"), Ok(None), "the released lock reads the empty database as absent, not the stale cache");
        let _ = fs::remove_dir_all(&dir);
    }

    /// An on-disk storage that is unavailable (its open fell back to memory) is not an empty one: a durable read
    /// fails instead of answering "absent", while a storage that lives in memory by request holds no record at all.
    #[test]
    fn get_durable_reports_an_unavailable_database_as_an_error() {
        let dir = test_dir("durable-unavailable");
        let mut fallback = Storage::open(&dir.join("nonexist/storage.db"));
        assert!(fallback.in_memory_fallback);
        assert_eq!(fallback.get_durable("key"), Err(()), "an unavailable file is not an absent record");
        assert_eq!(Storage::in_memory().get_durable("key"), Ok(None), "a storage in memory by request holds no record");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A durable write or delete the database lock refused stays in the cache and the pending queue; repeating the
    /// durable call retries the queued operation (the cache already holds the value) once the lock is gone. While
    /// the lock is held the durable read fails; once it clears the read reports the committed row — the queued
    /// change never reached the file — until the retry applies it.
    #[test]
    fn durable_retries_queued_writes_after_the_lock_clears() {
        let dir = test_dir("durable-retry");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        let mut storage = Storage::open_with_busy_timeout(&path, Duration::from_millis(50));
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();

        assert!(!storage.set_durable("blocked", "value".into()), "the lock refuses the write");
        assert_eq!(storage.get("blocked"), Some("value"), "the cache holds what the file does not");
        assert_eq!(storage.get_durable("blocked"), Err(()), "a queued write is no durable item and the locked read fails");
        assert!(!storage.delete_durable("foo"));
        assert_eq!(storage.get_durable("foo"), Err(()), "a queued delete is no durable drop and the locked read fails");
        assert_eq!(storage.pending_writes.len(), 2);

        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert_eq!(storage.get_durable("blocked"), Ok(None), "the queued write never reached the file");
        assert_eq!(storage.get_durable("foo"), Ok(Some("bar".to_string())), "the queued delete never reached the file");
        assert!(storage.set_durable("blocked", "value".into()), "the retry flushes the queued write");
        assert!(storage.pending_writes.is_empty());
        assert!(storage.delete_durable("foo"), "the retry flushes the queued delete");
        assert_eq!(storage.get_durable("blocked"), Ok(Some("value".to_string())));
        assert_eq!(storage.get_durable("foo"), Ok(None));
        assert_eq!(read_item(&path, "blocked").as_deref(), Some("value"));
        assert_eq!(read_item(&path, "foo"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// While another connection's write lock refuses the write (the file still readable), a refused delete still
    /// reads as the committed row and a refused write as the committed absence: a queued change is a pending local
    /// state, not the database's answer.
    #[test]
    fn get_durable_reports_the_committed_row_not_a_queued_change() {
        let dir = test_dir("durable-queued-read");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        let mut storage = Storage::open(&path);
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(!storage.delete_durable("foo"), "the lock refuses the delete");
        assert_eq!(storage.get("foo"), None, "the cache took the delete");
        assert_eq!(storage.get_durable("foo"), Ok(Some("bar".to_string())), "the file still holds the row");
        assert!(!storage.set_durable("fresh", "value".into()), "the lock refuses the write");
        assert_eq!(storage.get_durable("fresh"), Ok(None), "the file holds no such row yet");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert!(storage.set_durable("flush", "ok".into()), "the write flushes the queue");
        assert_eq!(storage.get_durable("foo"), Ok(None), "the queued delete applied");
        assert_eq!(storage.get_durable("fresh"), Ok(Some("value".to_string())), "the queued write applied");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A queued write replays only while the database still holds the value it replaced: a row another handle
    /// changed since is not overwritten by the stale queued value, and the durable setter's answer stays true for
    /// the key it wrote.
    #[test]
    fn a_stale_queued_write_does_not_overwrite_a_row_another_handle_changed() {
        let dir = test_dir("durable-stale-replay");
        let path = dir.join("storage.db");
        let mut first = Storage::open(&path);
        let mut second = Storage::open(&path);
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(!first.set_durable("key", "8".into()), "the lock refuses the write and queues it");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert!(second.set_durable("key", "10".into()), "the other handle writes the row");
        assert!(first.set_durable("other", "x".into()), "the next durable write flushes the queue");
        assert_eq!(read_item(&path, "key").as_deref(), Some("10"), "the stale queued 8 is dropped, not replayed over 10");
        assert_eq!(first.get("key"), Some("10"), "the cache takes the committed row the skipped queued write never replaced");
        assert_eq!(read_item(&path, "other").as_deref(), Some("x"));
        assert_eq!(first.get_durable("key"), Ok(Some("10".to_string())), "the durable read sees the row the other handle wrote");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The baseline a refused change is queued with is the committed row read before the write, not this handle's
    /// stale cache: A caches 8, B commits 10, and A's write of 12 is refused — once the lock clears, replay sees the
    /// committed 10 it was queued against and persists 12.
    #[test]
    fn a_refused_write_replays_against_the_committed_row_not_a_stale_cache() {
        let dir = test_dir("refused-committed-baseline");
        let path = dir.join("storage.db");
        let mut first = Storage::open(&path);
        assert!(first.set_durable("key", "8".into()));
        let mut second = Storage::open(&path);
        assert!(second.set_durable("key", "10".into()));
        assert_eq!(first.get("key"), Some("8"), "the first handle's cache still holds 8");
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(!first.set_durable("key", "12".into()), "the lock refuses the write and queues it");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert!(first.set_durable("other", "x".into()), "the next durable write flushes the queue");
        assert_eq!(read_item(&path, "key").as_deref(), Some("12"), "the queued 12 replays over the row it was queued against");
        assert_eq!(first.get("key"), Some("12"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A refused write whose committed-row read also failed (another connection's exclusive lock) is not replayed
    /// unconditionally: what it would overwrite is unknown, so the replay drops it and the cache takes the row
    /// another handle committed meanwhile.
    #[test]
    fn a_refused_write_whose_baseline_read_failed_is_dropped_not_replayed() {
        let dir = test_dir("refused-unknown-baseline");
        let path = dir.join("storage.db");
        let mut first = Storage::open(&path);
        assert!(first.set_durable("key", "8".into()));
        let mut second = Storage::open(&path);
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        assert!(!first.set_durable("key", "12".into()), "the exclusive lock refuses the read and the write");
        assert_eq!(first.get("key"), Some("12"), "the cache holds what the file does not");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert!(second.set_durable("key", "10".into()), "the other handle commits a newer row");
        assert!(first.set_durable("other", "x".into()), "the next durable write flushes the queue");
        assert_eq!(read_item(&path, "key").as_deref(), Some("10"), "the change queued without a baseline does not overwrite the newer row");
        assert_eq!(first.get("key"), Some("10"), "the cache takes the committed row the dropped change never replaced");
        assert_eq!(read_item(&path, "other").as_deref(), Some("x"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A durable change refused behind a queued plain one does not take over its unconditional replay.
    #[test]
    fn a_refused_durable_write_behind_a_plain_one_is_dropped_when_the_row_moved() {
        let dir = test_dir("refused-durable-behind-plain");
        let path = dir.join("storage.db");
        let mut first = Storage::open(&path);
        let mut second = Storage::open(&path);
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        first.set("key", "1".into());
        assert!(!first.set_durable("key", "2".into()));
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert!(second.set_durable("key", "10".into()));
        assert!(first.set_durable("other", "x".into()), "the next durable write flushes the queue");
        assert_eq!(read_item(&path, "key").as_deref(), Some("10"));
        assert_eq!(first.get("key"), Some("10"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A key that already has a queued change takes the newest refused write's committed baseline: after the first
    /// refusal was queued, another handle commits 10; the queued 8 is replaced by a 12 queued against 10, and the
    /// replay persists 12 instead of skipping it against the first refusal's baseline.
    #[test]
    fn a_refused_write_keeps_the_newest_committed_baseline_when_the_key_is_already_queued() {
        let dir = test_dir("refused-newest-baseline");
        let path = dir.join("storage.db");
        let mut first = Storage::open(&path);
        let mut second = Storage::open(&path);
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(!first.set_durable("key", "8".into()), "the lock refuses the write and queues it");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert!(second.set_durable("key", "10".into()), "the other handle commits the row");
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(!first.set_durable("key", "12".into()), "the lock refuses the newer write too");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert!(first.set_durable("other", "x".into()), "the next durable write flushes the queue");
        assert_eq!(read_item(&path, "key").as_deref(), Some("12"), "the newest request replays against the row it was queued against");
        assert_eq!(first.get("key"), Some("12"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Repeating a `set` the exclusive lock refused writes the database operation itself once the lock clears
    /// instead of waiting for the pending queue to flush.
    #[test]
    fn explicit_set_retry_writes_a_refused_busy_set() {
        let dir = test_dir("explicit-set-retry");
        let path = dir.join("storage.db");
        let mut storage = Storage::open_with_busy_timeout(&path, Duration::from_millis(50));
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        storage.set("blocked", "value".into());
        assert_eq!(storage.pending_writes.len(), 1, "the lock refuses the read and the write");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        storage.set("blocked", "value".into());
        assert!(storage.pending_writes.is_empty(), "the explicit retry writes the pending change");
        assert_eq!(read_item(&path, "blocked").as_deref(), Some("value"));
        assert_eq!(storage.get("blocked"), Some("value"));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Repeating a `delete` the exclusive lock refused writes the database delete itself once the lock clears,
    /// although the cache no longer holds the key.
    #[test]
    fn explicit_delete_retry_drops_a_refused_busy_delete() {
        let dir = test_dir("explicit-delete-retry");
        let path = dir.join("storage.db");
        insert(&mut Storage::open(&path), &sample_items());
        let mut storage = Storage::open_with_busy_timeout(&path, Duration::from_millis(50));
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        storage.delete("foo");
        assert_eq!(storage.pending_writes.len(), 1, "the lock refuses the read and the delete");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        storage.delete("foo");
        assert!(storage.pending_writes.is_empty(), "the explicit retry deletes the queued row");
        assert_eq!(read_item(&path, "foo"), None);
        assert_eq!(storage.get("foo"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A durable write is no flush point for a plain change queued after a refusal: the plain change replays on the
    /// next plain write or close, as before the durable record existed, never when the glass record is stored.
    #[test]
    fn a_durable_write_does_not_flush_a_queued_plain_write() {
        let dir = test_dir("durable-plain-flush");
        let path = dir.join("storage.db");
        let mut first = Storage::open(&path);
        let mut second = Storage::open(&path);
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        first.set("extension.state", "enabled-list".into());
        assert_eq!(first.pending_writes.len(), 1, "the lock refuses the plain write and queues it");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        assert!(second.set_durable("extension.state", "newer-list".into()), "another handle commits a newer value");
        assert!(first.set_durable("glass.kwinBlurOriginal", "8:4".into()), "the durable write lands");
        assert_eq!(read_item(&path, "extension.state").as_deref(), Some("newer-list"), "the queued plain write is not replayed over the newer value");
        assert_eq!(first.pending_writes.len(), 1, "the plain write stays queued");
        first.set("trigger", "x".into());
        assert_eq!(read_item(&path, "extension.state").as_deref(), Some("enabled-list"), "a plain write still replays it, as before");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `delete_durable_while` drops the row this handle read and leaves a successor's substitute record alone.
    #[test]
    fn delete_durable_while_leaves_a_successor_record_alone() {
        let dir = test_dir("durable-delete-while");
        let path = dir.join("storage.db");
        let mut first = Storage::open(&path);
        assert!(first.set_durable("glass.kwinBlurOriginal", "8:4".into()));
        assert!(first.delete_durable_while("glass.kwinBlurOriginal", "8:4"), "the row this handle read is gone");
        assert_eq!(first.get_durable("glass.kwinBlurOriginal"), Ok(None));
        assert!(first.set_durable("glass.kwinBlurOriginal", "8:4".into()));
        let mut second = Storage::open(&path);
        assert!(second.set_durable("glass.kwinBlurOriginal", "10:5".into()), "a successor replaces the record");
        assert!(first.delete_durable_while("glass.kwinBlurOriginal", "8:4"), "the record the first worker read is gone");
        assert_eq!(first.get_durable("glass.kwinBlurOriginal"), Ok(Some("10:5".to_string())), "the successor's record stays");
        let blocker = Connection::open(&path).unwrap();
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(!first.delete_durable_while("glass.kwinBlurOriginal", "10:5"), "a lock refuses the delete");
        blocker.execute_batch("COMMIT").unwrap();
        drop(blocker);
        let _ = fs::remove_dir_all(&dir);
    }
}
