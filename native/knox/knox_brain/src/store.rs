// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `brain.sqlite`: its schema and every statement that reads or writes it.
//!
//! [`Db`] is the open connection. All store functions are plain functions over a `&Db`, so they compose: one guard from
//! [`crate::brain::Brain::db`] serves a whole operation, and [`Db::atomic`] makes several of them one transaction. A 2.x
//! window may have the same file open, so the schema, the triggers and the stored values are those of 2.x.

pub mod archive;
pub mod attribution;
pub mod audit;
pub mod batch;
pub mod checkpoints;
pub mod compression;
pub mod conflicts;
pub mod derivation;
pub mod episodic;
pub mod erasure;
pub mod filters;
pub mod fts;
pub mod graph;
pub mod io;
mod json_rows;
pub mod learning;
pub mod lex_backfill;
mod lexical;
pub mod maintenance;
pub mod org_knowledge;
pub mod organization;
pub mod outcomes;
pub mod rate_limit;
pub mod reconcile;
pub mod review;
mod row;
pub mod safety;
pub mod schema;
pub mod scope_tags;
pub mod semantic;
pub mod sessions;
pub mod snapshots;
pub mod supersession;
pub mod term_links;
pub mod tiers;
pub mod topics;
pub mod tree;
pub mod turn_voids;

#[cfg(test)]
mod tests;

pub(crate) use row::Blob;
pub use row::FromRow;

use crate::config::MemoryConfig;
use anyhow::{Context as _, Result};
use knox_util::log::Logger;
use rusqlite::types::{FromSql, Value};
use rusqlite::{Connection, ErrorCode, Params};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

pub(crate) const LOG: Logger = Logger("brain");
/// Every statement of the store fits, so each is prepared once per connection.
const CACHED_STATEMENTS: usize = 512;

/// The settings of the brain, shared by its connection and everything that reads them. A reader takes a snapshot.
#[derive(Clone, Default)]
pub struct SharedConfig(Arc<RwLock<Settings>>);

#[derive(Default)]
struct Settings {
    config: Arc<MemoryConfig>,
    /// `knoxchat.memoryBrain.maxBytes`: a setting of the editor, over the row of the brain.
    max_bytes: Option<f64>,
}

impl SharedConfig {
    pub fn get(&self) -> Arc<MemoryConfig> {
        self.0.read().unwrap_or_else(PoisonError::into_inner).config.clone()
    }

    /// Changes the settings in memory only; [`Db::save_config`] also writes them.
    pub fn update(&self, change: impl FnOnce(&mut MemoryConfig)) {
        change(Arc::make_mut(&mut self.0.write().unwrap_or_else(PoisonError::into_inner).config));
    }

    /// `applyBrainMaxBytesSetting`.
    pub fn set_max_bytes(&self, bytes: f64) {
        if bytes.is_finite() && bytes >= 0.0 {
            let mut settings = self.0.write().unwrap_or_else(PoisonError::into_inner);
            settings.max_bytes = Some(bytes.floor());
            Arc::make_mut(&mut settings.config).max_bytes = bytes.floor();
        }
    }

    fn load(&self, mut config: MemoryConfig) {
        let mut settings = self.0.write().unwrap_or_else(PoisonError::into_inner);
        config.max_bytes = settings.max_bytes.unwrap_or(config.max_bytes);
        settings.config = Arc::new(config);
    }
}

/// The open database.
pub struct Db {
    conn: Connection,
    path: PathBuf,
    config: SharedConfig,
    /// When [`tiers::recompute_if_stale`] last did it, in milliseconds.
    tiers_recomputed_at: Cell<i64>,
    leaf_counts: RefCell<tree::LeafCounts>,
    /// How often [`Db::rows`] ran.
    #[cfg(test)]
    pub(crate) lists: Cell<usize>,
}

impl Db {
    /// Opens `path`, creating or migrating it as needed. A corrupt file is moved aside first and an old one backed up.
    pub fn open(path: &Path, config: SharedConfig) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        }
        // A backup, a quarantine and a migration must not run in two windows at once: the second would back up or move a
        // file that the first has open. After that, WAL and the busy timeout are enough.
        let lock = PathBuf::from(format!("{}.init.lock", path.display()));
        let db = knox_util::lock::with_file_lock_sync(&lock, knox_util::lock::Options::default(), || {
            safety::prepare(path);
            knox_util::private::create(path)?;
            let db = Self {
                conn: Connection::open(path)?,
                path: path.to_path_buf(),
                config,
                tiers_recomputed_at: Cell::new(i64::MIN / 2),
                leaf_counts: RefCell::default(),
                #[cfg(test)]
                lists: Cell::default(),
            };
            db.conn.set_prepared_statement_cache_capacity(CACHED_STATEMENTS);
            safety::apply_pragmas(&db)?;
            schema::create_or_migrate(&db)?;
            fts::install(&db)?;
            db.conn.pragma_update(None, "user_version", schema::VERSION)?;
            // Opening replayed any WAL that a crash left; fold it into the main file.
            db.fold_wal();
            anyhow::Ok(db)
        })
        .and_then(|opened| opened)
        .with_context(|| format!("cannot open {}", path.display()))?;
        lex_backfill::run(&db, lex_backfill::BATCH_AT_OPEN)?;
        db.load_config()?;
        safety::enforce_size_cap(&db, safety::max_bytes(&db.config()))?;
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The directory of the brain: its snapshots and backups are beside the database.
    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    pub fn config(&self) -> Arc<MemoryConfig> {
        self.config.get()
    }

    /// The defaults with the rows of `brain_config` over them.
    pub fn load_config(&self) -> Result<()> {
        let rows: Vec<(String, String)> = self.rows("SELECT key, value FROM brain_config", [])?;
        let mut config = MemoryConfig::default();
        for (key, value) in rows {
            config.set(&key, &value);
        }
        self.config.load(config);
        Ok(())
    }

    /// Writes one setting. A key that this version does not know is kept for the one that does.
    pub fn save_config(&self, key: &str, value: &str) -> Result<()> {
        self.run(
            "INSERT INTO brain_config (key, value, updated_at) VALUES (?1, ?2, datetime('now'))
             ON CONFLICT(key) DO UPDATE SET value = ?2, updated_at = datetime('now')",
            (key, value),
        )?;
        self.config.update(|config| {
            config.set(key, value);
        });
        Ok(())
    }

    /// Runs one statement; the number of rows it changed.
    pub fn run(&self, sql: &str, params: impl Params) -> Result<u64> {
        Ok(self.conn.prepare_cached(sql)?.execute(params)? as u64)
    }

    /// Runs an `INSERT`; the id of the new row.
    pub fn insert(&self, sql: &str, params: impl Params) -> Result<i64> {
        self.run(sql, params)?;
        Ok(self.conn.last_insert_rowid())
    }

    /// The first row, if any.
    pub fn row<T: FromRow>(&self, sql: &str, params: impl Params) -> Result<Option<T>> {
        let mut statement = self.conn.prepare_cached(sql)?;
        let mut rows = statement.query(params)?;
        Ok(rows.next()?.map(T::from_row).transpose()?)
    }

    pub fn rows<T: FromRow>(&self, sql: &str, params: impl Params) -> Result<Vec<T>> {
        #[cfg(test)]
        self.lists.set(self.lists.get() + 1);
        let mut statement = self.conn.prepare_cached(sql)?;
        Ok(statement.query_map(params, T::from_row)?.collect::<rusqlite::Result<_>>()?)
    }

    /// Reads rows one at a time, for a walk over a whole table.
    pub fn each<T: FromRow>(&self, sql: &str, params: impl Params, mut visit: impl FnMut(T)) -> Result<()> {
        let mut statement = self.conn.prepare_cached(sql)?;
        let mut rows = statement.query(params)?;
        while let Some(row) = rows.next()? {
            visit(T::from_row(row)?);
        }
        Ok(())
    }

    /// The first column of the first row. NULL is no value.
    pub fn value<T: FromSql>(&self, sql: &str, params: impl Params) -> Result<Option<T>> {
        let mut statement = self.conn.prepare_cached(sql)?;
        let mut rows = statement.query(params)?;
        Ok(rows.next()?.map(|row| row.get::<_, Option<T>>(0)).transpose()?.flatten())
    }

    /// The first column of every row, without the NULLs.
    pub fn values<T: FromSql>(&self, sql: &str, params: impl Params) -> Result<Vec<T>> {
        let mut statement = self.conn.prepare_cached(sql)?;
        let values = statement.query_map(params, |row| row.get::<_, Option<T>>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(values.into_iter().flatten().collect())
    }

    /// `SELECT COUNT(*)` and other numbers; 0 when there is none.
    pub fn count(&self, sql: &str, params: impl Params) -> Result<i64> {
        Ok(self.value(sql, params)?.unwrap_or(0))
    }

    /// Whether the query has a row.
    pub fn exists(&self, sql: &str, params: impl Params) -> Result<bool> {
        Ok(self.conn.prepare_cached(sql)?.exists(params)?)
    }

    /// Several statements without parameters, such as DDL.
    pub fn batch(&self, sql: &str) -> Result<()> {
        Ok(self.conn.execute_batch(sql)?)
    }

    /// Runs `work` in a transaction: all of it lands or none. Inside another `atomic` it is a savepoint, so an inner failure
    /// that the caller handles undoes only the inner part.
    pub fn atomic<T>(&self, work: impl FnOnce() -> Result<T>) -> Result<T> {
        // IMMEDIATE takes the write lock at once: a transaction that read first cannot wait for another window's write.
        let (begin, commit, undo) = if self.conn.is_autocommit() {
            ("BEGIN IMMEDIATE", "COMMIT", "ROLLBACK")
        } else {
            ("SAVEPOINT knox", "RELEASE knox", "ROLLBACK TO knox; RELEASE knox")
        };
        self.batch(begin)?;
        let done = work().and_then(|value| self.batch(commit).map(|()| value));
        if done.is_err()
            && let Err(error) = self.batch(undo)
        {
            LOG.error(&format!("cannot undo a failed write: {error:#}"));
        }
        done
    }

    /// Moves the write-ahead log into the main file. Another window that reads can prevent it, which only delays it.
    pub(crate) fn fold_wal(&self) {
        if let Err(error) = self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
            LOG.debug(&format!("the write-ahead log stays: {error}"));
        }
    }

    pub(crate) fn pragma_number(&self, name: &str) -> Result<i64> {
        Ok(self.conn.pragma_query_value(None, name, |row| row.get(0))?)
    }

    /// For the few that need more than statements: a backup, a function.
    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

/// The conditions of a query that is put together from optional parts, and their parameters.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    conditions: Vec<String>,
    params: Vec<Value>,
}

impl Filter {
    pub fn new(condition: impl Into<String>) -> Self {
        Self { conditions: vec![condition.into()], params: Vec::new() }
    }

    pub fn and(&mut self, condition: impl Into<String>) -> &mut Self {
        self.conditions.push(condition.into());
        self
    }

    /// A condition with one `?`.
    pub fn and_with(&mut self, condition: impl Into<String>, value: impl Into<Value>) -> &mut Self {
        self.and_values(condition, [value])
    }

    /// A condition with a `?` per value.
    pub fn and_values<V: Into<Value>>(&mut self, condition: impl Into<String>, values: impl IntoIterator<Item = V>) -> &mut Self {
        self.params.extend(values.into_iter().map(Into::into));
        self.and(condition)
    }

    /// `condition` once per value, one of which has to hold. Without values the condition is left out.
    pub fn and_any(&mut self, condition: &str, values: impl IntoIterator<Item = String>) -> &mut Self {
        let placeholders = condition.matches('?').count();
        let before = self.params.len();
        for value in values {
            self.params.extend(std::iter::repeat_n(Value::Text(value), placeholders));
        }
        match (self.params.len() - before).checked_div(placeholders).unwrap_or(0) {
            0 => self,
            count => self.and(format!("({})", vec![condition; count].join(" OR "))),
        }
    }

    /// For behind `WHERE`.
    pub fn sql(&self) -> String {
        if self.conditions.is_empty() { "1 = 1".into() } else { self.conditions.join(" AND ") }
    }

    /// The parameters of the conditions, then `more`: a limit, for example.
    pub fn params(&self, more: impl IntoIterator<Item = i64>) -> rusqlite::ParamsFromIter<Vec<Value>> {
        self.params_after([], more)
    }

    /// The same behind the parameters of what stands before the conditions, such as a `MATCH`.
    pub fn params_after(&self, first: impl IntoIterator<Item = Value>, more: impl IntoIterator<Item = i64>) -> rusqlite::ParamsFromIter<Vec<Value>> {
        rusqlite::params_from_iter(first.into_iter().chain(self.params.iter().cloned()).chain(more.into_iter().map(Value::Integer)).collect::<Vec<_>>())
    }
}

/// Whether a write failed because the row exists already or points at nothing.
pub fn is_constraint(error: &anyhow::Error) -> bool {
    matches!(error.downcast_ref(), Some(rusqlite::Error::SqliteFailure(failure, _)) if failure.code == ErrorCode::ConstraintViolation)
}

/// A list of ids or words as one parameter, for `IN (SELECT value FROM json_each(?))`: the statement stays the same for any
/// number of them, and SQLite's limit of parameters does not apply.
pub fn list<T: serde::Serialize>(items: impl IntoIterator<Item = T>) -> String {
    serde_json::Value::from_iter(items.into_iter().map(|item| serde_json::json!(item))).to_string()
}

/// A search word in a `LIKE … ESCAPE '\'`, with its own wildcards taken literally.
pub fn like(text: &str) -> String {
    let mut pattern = String::with_capacity(text.len() + 2);
    pattern.push('%');
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}
