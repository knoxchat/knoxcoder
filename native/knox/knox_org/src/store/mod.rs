// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The records of one project, in `~/.knoxcoder/org/<project>/org.sqlite` (ORG-003, ORG-004).
//!
//! - The project is the hash that the Memory Brain uses, too. Two windows, also one of 2.x, may have the file open: writes are
//!   `BEGIN IMMEDIATE` transactions, and opening runs under a lock between processes.
//! - A row is checked on every write and every read. One that is not valid any more is reported as unreadable: never returned as
//!   if it were fine, and never taken for missing.
//! - Every change names who made it and appends one event in the same transaction ([`events`]). [`OrgStore::revert_to`] undoes by
//!   appending, never by rewriting.
//! - The store knows nothing of the workflow or of the separation of duties; its callers check them.

mod db;
pub mod events;
pub mod fts;
#[cfg(test)]
mod tests;

pub use db::{KEEP_BACKUPS, MIGRATIONS, Migration, backups_dir};
pub use events::{EventOp, OrgEvent, SYSTEM_ACTOR};

use crate::types::{ParsedRow, Row, RowKind, artifact_kind_of, format_id, id_number, parse_row};
use anyhow::{Result, bail};
use events::{ChainFields, MAX_REASON_CHARS, canonical_json, chain_hash, is_valid_actor};
use knox_util::log::Logger;
use knox_util::{clock, crypto, js, lock, paths};
use parking_lot::Mutex;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, params, params_from_iter};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::runtime::{Handle, RuntimeFlavor};

/// Runs work with a database, which may take a while. Where there are other threads, the tasks of this one move there.
pub fn apart<T>(work: impl FnOnce() -> T) -> T {
    match Handle::try_current().map(|runtime| runtime.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(work),
        _ => work(),
    }
}

const LOG: Logger = Logger("org");
const MAX_LIST: usize = 1_000;
const MAX_SEARCH: usize = 200;
const MAX_EVENTS: usize = 5_000;
const MAX_PROBLEMS: usize = 20;

/// The hash of the workspace folder that names a project (`hashProjectId`).
pub fn project_id(workspace_dir: &str) -> String {
    crypto::sha256_hex(workspace_dir)[..32].into()
}

/// `~/.knoxcoder/org` (contract I-9).
pub fn org_root() -> PathBuf {
    paths::global().join("org")
}

pub fn store_path(workspace_dir: &str) -> Result<PathBuf> {
    if js::trim(workspace_dir).is_empty() {
        bail!("org store needs a workspace directory");
    }
    Ok(org_root().join(project_id(workspace_dir)).join("org.sqlite"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    InvalidRow,
    InvalidActor,
    NotFound,
    UnreadableRow,
    NewerSchema,
    Closed,
}

/// What the store refuses. Errors of SQLite and of the file system come as they are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrgStoreError {
    pub code: ErrorCode,
    pub message: String,
}

impl OrgStoreError {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// The code of an error that a function of the store returned.
    pub fn code_of(error: &anyhow::Error) -> Option<ErrorCode> {
        error.downcast_ref::<Self>().map(|error| error.code)
    }
}

impl fmt::Display for OrgStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OrgStoreError {}

/// Who makes a change, and why.
#[derive(Clone, Copy, Debug)]
pub struct By<'a> {
    /// A seat, `ceo` or `system`.
    pub actor: &'a str,
    /// For the log; at most 1000 characters are kept.
    pub reason: Option<&'a str>,
}

impl<'a> By<'a> {
    pub fn new(actor: &'a str) -> Self {
        Self { actor, reason: None }
    }

    pub fn because(actor: &'a str, reason: &'a str) -> Self {
        Self { actor, reason: Some(reason) }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Listing<'a> {
    /// Only rows in one of these states (of a seat: with this status).
    pub states: Option<&'a [&'a str]>,
    pub limit: Option<usize>,
    pub offset: usize,
}

#[derive(Clone, Debug)]
pub struct Listed<T> {
    /// The most recently updated first.
    pub rows: Vec<T>,
    /// The ids of rows that are not valid any more.
    pub unreadable: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub kind: String,
    pub id: String,
    /// The higher the better: BM25, negated.
    pub score: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EventQuery<'a> {
    pub after_seq: i64,
    pub kind: Option<RowKind>,
    pub id: Option<&'a str>,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    pub events: usize,
    /// The first twenty.
    pub problems: Vec<String>,
}

impl Verified {
    pub fn is_ok(&self) -> bool {
        self.problems.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Erased {
    pub existed: bool,
    /// How many events lost their body.
    pub scrubbed: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rebuilt {
    pub rows: usize,
    /// `kind id` of rows whose last body is gone or not valid.
    pub unreadable: Vec<String>,
}

/// A committed change of a row (the hooks of ORG-104 listen).
#[derive(Clone, Copy, Debug)]
pub struct PutEvent<'a> {
    pub kind: RowKind,
    pub row: &'a Value,
    pub before: Option<&'a Value>,
    pub actor: &'a str,
    pub reason: Option<&'a str>,
}

type Observer = Arc<dyn Fn(&PutEvent) + Send + Sync>;
type Observers = Mutex<Vec<(u64, Observer)>>;

/// Listens until it is dropped.
#[must_use = "the observer stops when this is dropped"]
pub struct Observing {
    observers: Arc<Observers>,
    id: u64,
}

impl Drop for Observing {
    fn drop(&mut self) {
        self.observers.lock().retain(|(id, _)| *id != self.id);
    }
}

#[derive(Clone, Debug)]
pub struct StoreInfo {
    pub path: PathBuf,
    /// The version that was found; 0 is a new file.
    pub from_version: usize,
    pub schema_version: usize,
    pub backup: Option<PathBuf>,
    pub corrupt: Option<PathBuf>,
}

type Clock = Box<dyn Fn() -> i64 + Send + Sync>;

pub struct OrgStore {
    /// `None` once it is closed.
    conn: Mutex<Option<Connection>>,
    pub info: StoreInfo,
    observers: Arc<Observers>,
    now: Clock,
}

struct NewEvent<'a> {
    kind: &'a str,
    id: &'a str,
    op: EventOp,
    before_hash: Option<String>,
    after_hash: Option<String>,
    body: Option<&'a str>,
}

fn read_event(row: &rusqlite::Row) -> rusqlite::Result<(OrgEvent, Option<String>)> {
    let body: Option<String> = row.get("body")?;
    let op: String = row.get("op")?;
    let event = OrgEvent {
        seq: row.get("seq")?,
        at: row.get("at")?,
        actor: row.get("actor")?,
        kind: row.get("kind")?,
        id: row.get("id")?,
        // The table allows no other.
        op: EventOp::parse(&op).unwrap_or(EventOp::Erase),
        before_hash: row.get("before_hash")?,
        after_hash: row.get("after_hash")?,
        reason: row.get("reason")?,
        row: body.as_deref().and_then(|body| serde_json::from_str(body).ok()),
        chain: row.get("chain")?,
    };
    Ok((event, body))
}

/// Puts the fields of a stored row that this version does not know into the new version of the row: a newer Knox wrote them, and
/// it must not lose them because an older one changed the state. Nothing else can bring an unknown field in.
fn keep_unknown(stored: &Value, known: &Value, new: &mut Value) {
    match (stored, known, new) {
        (Value::Object(stored), Value::Object(known), Value::Object(new)) => {
            for (key, value) in stored {
                match known.get(key) {
                    None => drop(new.entry(key).or_insert_with(|| value.clone())),
                    Some(known) => {
                        if let Some(new) = new.get_mut(key) {
                            keep_unknown(value, known, new);
                        }
                    }
                }
            }
        }
        (Value::Array(stored), Value::Array(known), Value::Array(new)) => {
            for (stored, known) in stored.iter().zip(known).filter(|(stored, known)| stored != known) {
                let is_same = |new: &&mut Value| *new == known || (known["id"].is_string() && new["id"] == known["id"]);
                if let Some(new) = new.iter_mut().find(is_same) {
                    keep_unknown(stored, known, new);
                }
            }
        }
        _ => {}
    }
}

fn unknown_kept(kind: RowKind, stored: &str, row: &mut Value) {
    if let Ok(stored) = serde_json::from_str::<Value>(stored)
        && let Ok(known) = parse_row(kind, &stored)
    {
        keep_unknown(&stored, &Value::Object(known.into_fields()), row);
    }
}

impl OrgStore {
    /// Opens the store of a workspace, creating or migrating it as needed.
    pub fn open(workspace_dir: &str) -> Result<Self> {
        Self::open_with(workspace_dir, Box::new(clock::now_ms), MIGRATIONS)
    }

    /// For tests: with a clock and migrations of their own.
    pub fn open_with(workspace_dir: &str, now: Clock, migrations: &[Migration]) -> Result<Self> {
        let path = store_path(workspace_dir)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = path.with_file_name("org.sqlite.init.lock");
        let opened = lock::with_file_lock_sync(&lock, lock::Options::default(), || db::open(&path, migrations))??;
        let info = StoreInfo { path, from_version: opened.from_version, schema_version: migrations.len(), backup: opened.backup, corrupt: opened.corrupt };
        Ok(Self { conn: Mutex::new(Some(opened.conn)), info, observers: Arc::default(), now })
    }

    /// The folder of the project: patches, records and journals are beside the database.
    pub fn dir(&self) -> &Path {
        self.info.path.parent().unwrap_or(Path::new("."))
    }

    /// Names the project ([`project_id`]).
    pub fn project(&self) -> String {
        self.dir().file_name().unwrap_or_default().to_string_lossy().into()
    }

    /// The clock of the log, which the rows use, too.
    pub fn now(&self) -> i64 {
        (self.now)()
    }

    fn with<T>(&self, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        match &*self.conn.lock() {
            Some(conn) => work(conn),
            None => Err(OrgStoreError::new(ErrorCode::Closed, "org store is closed").into()),
        }
    }

    fn transaction<T>(&self, work: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        self.with(|conn| db::transaction(conn, work))
    }

    /// Calls `observer` after each committed change of a row, until the result is dropped.
    pub fn observe(&self, observer: impl Fn(&PutEvent) + Send + Sync + 'static) -> Observing {
        let mut observers = self.observers.lock();
        let id = observers.last().map_or(0, |(id, _)| id + 1);
        observers.push((id, Arc::new(observer)));
        Observing { observers: Arc::clone(&self.observers), id }
    }

    /// The next id of an artifact: `KX-1`, `KX-2`, …
    pub fn next_id(&self, kind: RowKind) -> Result<String> {
        self.transaction(|conn| {
            let sql = "INSERT INTO org_counters (kind, next) VALUES (?, 1) ON CONFLICT (kind) DO UPDATE SET next = next + 1 RETURNING next";
            let next = conn.prepare_cached(sql)?.query_row([kind.as_str()], |row| row.get(0))?;
            Ok(format_id(kind, next)?)
        })
    }

    /// Checks and writes one row, and appends an event. Writing what is there already does nothing.
    pub fn put<T: Row>(&self, row: &T, by: By) -> Result<T> {
        self.put_raw(T::KIND, &serde_json::to_value(row)?, by)?.into_row()
    }

    /// [`Self::put`] for a row that is not checked yet.
    pub fn put_raw(&self, kind: RowKind, raw: &Value, by: By) -> Result<ParsedRow> {
        self.write(kind, raw, by, false)
    }

    fn write(&self, kind: RowKind, raw: &Value, by: By, as_it_is: bool) -> Result<ParsedRow> {
        let reason = self.check(by)?;
        let row = parse_row(kind, raw).map_err(|error| OrgStoreError::new(ErrorCode::InvalidRow, error))?;
        let mut new = Value::Object(row.fields().clone());
        if as_it_is {
            keep_unknown(raw, &new.clone(), &mut new);
        }
        let changed = self.transaction(|conn| {
            let sql = "SELECT body FROM org_rows WHERE kind = ? AND id = ?";
            let stored: Option<String> = db::first(conn, sql, [kind.as_str(), row.id()], |row| row.get(0))?;
            if let Some(stored) = stored.as_deref().filter(|_| !as_it_is) {
                unknown_kept(kind, stored, &mut new);
            }
            let body = canonical_json(new);
            let (before_hash, after_hash) = (stored.as_deref().map(crypto::sha256_hex), crypto::sha256_hex(&body));
            if before_hash.as_ref() == Some(&after_hash) {
                return Ok(None);
            }
            let at = self.now();
            write_projection(conn, kind, &row, &body, at)?;
            let event = NewEvent { kind: kind.as_str(), id: row.id(), op: EventOp::Put, before_hash, after_hash: Some(after_hash), body: Some(&body) };
            append_event(conn, at, by.actor, reason.as_deref(), event)?;
            Ok(Some(stored))
        })?;
        if let Some(before) = changed {
            self.notify(kind, &row, before, by.actor, reason.as_deref());
        }
        Ok(row)
    }

    fn notify(&self, kind: RowKind, row: &ParsedRow, before: Option<String>, actor: &str, reason: Option<&str>) {
        // Not while the lock is held: an observer may stop to observe.
        let observers: Vec<Observer> = self.observers.lock().iter().map(|(_, observer)| Arc::clone(observer)).collect();
        if !observers.is_empty() {
            let row = Value::Object(row.fields().clone());
            let before = before.and_then(|before| serde_json::from_str(&before).ok());
            let event = PutEvent { kind, row: &row, before: before.as_ref(), actor, reason };
            observers.iter().for_each(|observer| observer(&event));
        }
    }

    /// Deletes a row; its history keeps the bodies. Whether there was one.
    pub fn remove(&self, kind: RowKind, id: &str, by: By) -> Result<bool> {
        let reason = self.check(by)?;
        self.transaction(|conn| {
            let Some(body) = delete_projection(conn, kind, id)? else { return Ok(false) };
            let event = NewEvent { kind: kind.as_str(), id, op: EventOp::Remove, before_hash: Some(crypto::sha256_hex(body)), after_hash: None, body: None };
            append_event(conn, self.now(), by.actor, reason.as_deref(), event)?;
            Ok(true)
        })
    }

    /// Erases what a row ever said (contract I-10): the row, its index and the bodies of its events. The hashes and the chain
    /// stay, so the history can still be verified.
    pub fn erase(&self, kind: RowKind, id: &str, by: By) -> Result<Erased> {
        let reason = self.check(by)?;
        self.transaction(|conn| {
            let body = delete_projection(conn, kind, id)?;
            let scrubbed = conn.execute("UPDATE org_events SET body = NULL WHERE kind = ? AND id = ? AND body IS NOT NULL", [kind.as_str(), id])?;
            let existed = body.is_some();
            let event = NewEvent { kind: kind.as_str(), id, op: EventOp::Erase, before_hash: body.map(crypto::sha256_hex), after_hash: None, body: None };
            append_event(conn, self.now(), by.actor, reason.as_deref(), event)?;
            Ok(Erased { existed, scrubbed })
        })
    }

    /// Writes the row as event `seq` left it. An error when that event did not write this row, its body was erased, or the old
    /// row is not valid any more.
    pub fn revert_to<T: Row>(&self, id: &str, seq: i64, by: By) -> Result<T> {
        let kind = T::KIND;
        let sql = "SELECT body FROM org_events WHERE seq = ? AND kind = ? AND id = ? AND op = 'put'";
        let body: Option<String> = self.with(|conn| db::first(conn, sql, params![seq, kind.as_str(), id], |row| row.get(0)))?.flatten();
        let Some(body) = body else {
            return Err(OrgStoreError::new(ErrorCode::NotFound, format!("no revertible put #{seq} for {kind} {id}")).into());
        };
        let reason = format!("revert to #{seq}");
        let by = By { reason: by.reason.or(Some(&reason)), ..by };
        self.write(kind, &serde_json::from_str(&body)?, by, true)?.into_row()
    }

    /// The row, or `None` when there is none.
    pub fn get<T: Row>(&self, id: &str) -> Result<Option<T>> {
        self.get_raw(T::KIND, id)?.map(ParsedRow::into_row).transpose()
    }

    /// [`Self::get`] for a kind that is known only at run time.
    pub fn get_raw(&self, kind: RowKind, id: &str) -> Result<Option<ParsedRow>> {
        let sql = "SELECT body FROM org_rows WHERE kind = ? AND id = ?";
        let Some(body) = self.with(|conn| db::first(conn, sql, [kind.as_str(), id], |row| row.get::<_, String>(0)))? else { return Ok(None) };
        match decode(kind, id, &body) {
            Some(row) => Ok(Some(row)),
            None => Err(OrgStoreError::new(ErrorCode::UnreadableRow, format!("{kind} {id} no longer validates")).into()),
        }
    }

    pub fn list<T: Row>(&self, listing: Listing) -> Result<Listed<T>> {
        let mut filter = String::new();
        let mut params = vec![SqlValue::from(T::KIND.as_str().to_string())];
        if let Some(states) = listing.states {
            filter = format!(" AND state IN ({})", vec!["?"; states.len()].join(", "));
            params.extend(states.iter().map(|state| SqlValue::from(state.to_string())));
        }
        let limit = listing.limit.unwrap_or(MAX_LIST).min(MAX_LIST);
        params.extend([limit, listing.offset].map(|number| SqlValue::from(i64::try_from(number).unwrap_or(i64::MAX))));
        let sql = format!("SELECT id, body FROM org_rows WHERE kind = ?{filter} ORDER BY updated_at DESC, rid DESC LIMIT ? OFFSET ?");
        let stored: Vec<(String, String)> = self.with(|conn| {
            let mut statement = conn.prepare_cached(&sql)?;
            let rows = statement.query_map(params_from_iter(params), |row| Ok((row.get(0)?, row.get(1)?)))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })?;
        let mut listed = Listed { rows: Vec::with_capacity(stored.len()), unreadable: Vec::new() };
        for (id, body) in stored {
            match decode(T::KIND, &id, &body) {
                Some(row) => listed.rows.push(row.into_row()?),
                None => listed.unreadable.push(id),
            }
        }
        Ok(listed)
    }

    /// The readable rows, the most recently updated first.
    pub fn all<T: Row>(&self) -> Result<Vec<T>> {
        Ok(self.list(Listing::default())?.rows)
    }

    /// The readable rows in one of these states.
    pub fn in_states<T: Row>(&self, states: &[&str]) -> Result<Vec<T>> {
        Ok(self.list(Listing { states: Some(states), ..Listing::default() })?.rows)
    }

    /// The best 20 rows for a query in plain words, or `limit`; of every kind, or only of `kinds`.
    pub fn search(&self, query: &str, kinds: Option<&[RowKind]>, limit: Option<usize>) -> Result<Vec<SearchHit>> {
        self.with(|conn| {
            let Some(matching) = fts::match_query(query) else { return Ok(Vec::new()) };
            let mut filter = String::new();
            let mut params = vec![SqlValue::from(matching)];
            if let Some(kinds) = kinds {
                filter = format!(" AND kind IN ({})", vec!["?"; kinds.len()].join(", "));
                params.extend(kinds.iter().map(|kind| SqlValue::from(kind.as_str().to_string())));
            }
            params.push(SqlValue::from(limit.unwrap_or(20).min(MAX_SEARCH) as i64));
            let sql = format!("SELECT kind, id, bm25(org_fts) AS score FROM org_fts WHERE org_fts MATCH ?{filter} ORDER BY score LIMIT ?");
            let mut statement = conn.prepare_cached(&sql)?;
            let hits =
                statement.query_map(params_from_iter(params), |row| Ok(SearchHit { kind: row.get(0)?, id: row.get(1)?, score: -row.get::<_, f64>(2)? }))?;
            Ok(hits.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Events, the oldest first.
    pub fn events(&self, query: EventQuery) -> Result<Vec<OrgEvent>> {
        let limit = query.limit.unwrap_or(MAX_EVENTS).min(MAX_EVENTS) as i64;
        let sql = "SELECT * FROM org_events WHERE seq > ?1 AND (?2 IS NULL OR kind = ?2) AND (?3 IS NULL OR id = ?3) ORDER BY seq LIMIT ?4";
        self.with(|conn| {
            let mut statement = conn.prepare_cached(sql)?;
            let events = statement.query_map(params![query.after_seq, query.kind.map(RowKind::as_str), query.id, limit], |row| Ok(read_event(row)?.0))?;
            Ok(events.collect::<rusqlite::Result<_>>()?)
        })
    }

    /// Every event of this kind, or of all kinds, the oldest first. Reads page by page, because a log can be long.
    pub fn each_event(&self, kind: Option<RowKind>, mut visit: impl FnMut(OrgEvent) -> Result<()>) -> Result<()> {
        let mut after_seq = 0;
        loop {
            let page = self.events(EventQuery { after_seq, kind, ..EventQuery::default() })?;
            let Some(last) = page.last() else { return Ok(()) };
            after_seq = last.seq;
            page.into_iter().try_for_each(&mut visit)?;
        }
    }

    /// Every event of one row, the oldest first.
    pub fn history(&self, kind: RowKind, id: &str) -> Result<Vec<OrgEvent>> {
        self.events(EventQuery { kind: Some(kind), id: Some(id), ..EventQuery::default() })
    }

    /// The number of the last event; 0 without any. Cheap, because the view polls it.
    pub fn latest_seq(&self) -> Result<i64> {
        self.with(|conn| Ok(conn.prepare_cached("SELECT ifnull(max(seq), 0) FROM org_events")?.query_row([], |row| row.get(0))?))
    }

    /// Checks the log (the chain, bodies against their hashes, operations) and that every row is what its last event wrote.
    pub fn verify(&self) -> Result<Verified> {
        self.with(|conn| {
            let mut problems = Vec::new();
            let mut note = |problem: String| {
                if problems.len() < MAX_PROBLEMS {
                    problems.push(problem);
                }
            };
            let mut count = 0;
            let mut previous = String::new();
            let mut latest: indexmap::IndexMap<(String, String), (EventOp, Option<String>)> = indexmap::IndexMap::new();
            let mut statement = conn.prepare("SELECT * FROM org_events ORDER BY seq")?;
            let mut events = statement.query([])?;
            while let Some(row) = events.next()? {
                let (event, body) = read_event(row)?;
                let seq = event.seq;
                count += 1;
                if chain_hash(&previous, event.chain_fields()) != event.chain {
                    note(format!("#{seq}: chain mismatch"));
                }
                if body.is_some_and(|body| Some(crypto::sha256_hex(body)) != event.after_hash) {
                    note(format!("#{seq}: body does not match after_hash"));
                }
                if (event.op == EventOp::Put) == event.after_hash.is_none() {
                    note(format!("#{seq}: {} with wrong after_hash", event.op));
                }
                if !is_valid_actor(&event.actor) {
                    note(format!("#{seq}: invalid actor"));
                }
                previous = event.chain;
                latest.insert((event.kind, event.id), (event.op, event.after_hash));
            }
            let mut live = HashSet::new();
            let mut statement = conn.prepare("SELECT kind, id, body FROM org_rows")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let key: (String, String) = (row.get(0)?, row.get(1)?);
                match latest.get(&key) {
                    Some((EventOp::Put, hash)) if Some(crypto::sha256_hex(row.get::<_, String>(2)?)) == *hash => {}
                    Some((EventOp::Put, _)) => note(format!("{} {}: row differs from its last event", key.0, key.1)),
                    _ => note(format!("{} {}: row without a put event", key.0, key.1)),
                }
                live.insert(key);
            }
            for (key, (op, _)) in &latest {
                if *op == EventOp::Put && !live.contains(key) {
                    note(format!("{} {}: put event without a row", key.0, key.1));
                }
            }
            Ok(Verified { events: count, problems })
        })
    }

    /// Makes the rows and the index again from the log. The counters stay, so no id is used twice.
    pub fn rebuild_projection(&self) -> Result<Rebuilt> {
        self.transaction(|conn| {
            conn.execute_batch("DELETE FROM org_fts; DELETE FROM org_rows;")?;
            let sql = "SELECT e.* FROM org_events e
                 JOIN (SELECT kind, id, max(seq) AS seq FROM org_events GROUP BY kind, id) m ON e.seq = m.seq
                 WHERE e.op = 'put' ORDER BY e.seq";
            let mut statement = conn.prepare(sql)?;
            let latest: Vec<(OrgEvent, Option<String>)> = statement.query_map([], read_event)?.collect::<rusqlite::Result<_>>()?;
            let mut rebuilt = Rebuilt { rows: 0, unreadable: Vec::new() };
            for (event, body) in latest {
                let parsed = RowKind::parse(&event.kind).zip(event.row.as_ref()).and_then(|(kind, row)| Some((kind, parse_row(kind, row).ok()?)));
                match (parsed, body) {
                    (Some((kind, row)), Some(body)) => {
                        write_projection(conn, kind, &row, &body, event.at)?;
                        rebuilt.rows += 1;
                    }
                    _ => rebuilt.unreadable.push(format!("{} {}", event.kind, event.id)),
                }
            }
            Ok(rebuilt)
        })
    }

    /// Gives free pages back (ORG-123); the pages and the free pages after it.
    pub fn compact(&self) -> Result<(i64, i64)> {
        self.with(|conn| {
            db::fold_log(conn);
            conn.execute_batch("VACUUM")?;
            db::fold_log(conn);
            let number = |pragma: &str| conn.pragma_query_value(None, pragma, |row| row.get(0));
            Ok((number("page_count")?, number("freelist_count")?))
        })
    }

    /// Further calls are errors. Dropping the store does the same.
    pub fn close(&self) {
        if let Some(conn) = self.conn.lock().take()
            && let Err((_, error)) = conn.close()
        {
            LOG.warn(format!("cannot close {}: {error}", self.info.path.display()));
        }
    }

    fn check(&self, by: By) -> Result<Option<String>> {
        self.with(|_| Ok(()))?;
        if !is_valid_actor(by.actor) {
            return Err(OrgStoreError::new(ErrorCode::InvalidActor, format!("invalid actor: {}", by.actor)).into());
        }
        let reason = js::truncate(js::trim(by.reason.unwrap_or_default()), MAX_REASON_CHARS);
        Ok((!reason.is_empty()).then(|| reason.to_string()))
    }
}

fn decode(kind: RowKind, id: &str, body: &str) -> Option<ParsedRow> {
    parse_row(kind, &serde_json::from_str(body).ok()?).ok().filter(|row| row.id() == id)
}

fn updated_at(row: &Map<String, Value>) -> Option<i64> {
    ["updatedAt", "createdAt", "at"].iter().find_map(|key| row.get(*key)?.as_i64())
}

fn write_projection(conn: &Connection, kind: RowKind, row: &ParsedRow, body: &str, at: i64) -> Result<()> {
    let fields = row.fields();
    let state = fields.get("state").or_else(|| fields.get("status")).and_then(Value::as_str);
    let sql = "INSERT INTO org_rows (kind, id, schema_version, state, body, updated_at) VALUES (?, ?, ?, ?, ?, ?)
         ON CONFLICT (kind, id) DO UPDATE SET schema_version = excluded.schema_version, state = excluded.state, body = excluded.body, updated_at = excluded.updated_at
         RETURNING rid";
    let version = fields.get("schemaVersion").and_then(Value::as_i64);
    let row_id: i64 =
        conn.prepare_cached(sql)?.query_row(params![kind.as_str(), row.id(), version, state, body, updated_at(fields).unwrap_or(at)], |row| row.get(0))?;
    conn.prepare_cached("DELETE FROM org_fts WHERE rowid = ?")?.execute([row_id])?;
    let text = fts::searchable_text(kind, row);
    if !text.is_empty() {
        let sql = "INSERT INTO org_fts (rowid, kind, id, text) VALUES (?, ?, ?, ?)";
        conn.prepare_cached(sql)?.execute(params![row_id, kind.as_str(), row.id(), fts::index_text(&text)])?;
    }
    // A row that came with its number keeps the counter ahead of it.
    if let Some(n) = id_number(row.id()).filter(|_| artifact_kind_of(row.id()) == Some(kind)) {
        let sql = "INSERT INTO org_counters (kind, next) VALUES (?, ?) ON CONFLICT (kind) DO UPDATE SET next = max(next, excluded.next)";
        conn.prepare_cached(sql)?.execute(params![kind.as_str(), n])?;
    }
    Ok(())
}

/// Deletes a row and its index entry; the body it had.
fn delete_projection(conn: &Connection, kind: RowKind, id: &str) -> Result<Option<String>> {
    let sql = "DELETE FROM org_rows WHERE kind = ? AND id = ? RETURNING rid, body";
    let deleted: Option<(i64, String)> = db::first(conn, sql, [kind.as_str(), id], |row| Ok((row.get(0)?, row.get(1)?)))?;
    let Some((row_id, body)) = deleted else { return Ok(None) };
    conn.execute("DELETE FROM org_fts WHERE rowid = ?", [row_id])?;
    Ok(Some(body))
}

/// Only in a transaction, or another window could take the same place in the chain.
fn append_event(conn: &Connection, at: i64, actor: &str, reason: Option<&str>, event: NewEvent) -> Result<()> {
    let last: Option<(i64, String)> = db::first(conn, "SELECT seq, chain FROM org_events ORDER BY seq DESC LIMIT 1", [], |row| Ok((row.get(0)?, row.get(1)?)))?;
    // AUTOINCREMENT never uses a number again, even when the last row is gone.
    let used: Option<i64> = db::first(conn, "SELECT seq FROM sqlite_sequence WHERE name = 'org_events'", [], |row| row.get(0))?;
    let (last_seq, previous) = last.unwrap_or_default();
    let seq = last_seq.max(used.unwrap_or_default()) + 1;
    let NewEvent { kind, id, op, before_hash, after_hash, body } = event;
    let fields = ChainFields { seq, at, actor, kind, id, op: op.as_str(), before_hash: before_hash.as_deref(), after_hash: after_hash.as_deref(), reason };
    let chain = chain_hash(&previous, fields);
    let sql = "INSERT INTO org_events (seq, at, actor, kind, id, op, before_hash, after_hash, reason, body, chain) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)";
    conn.prepare_cached(sql)?.execute(params![seq, at, actor, kind, id, op.as_str(), before_hash, after_hash, reason, body, chain])?;
    Ok(())
}

/// How many rows of each kind there are.
pub fn count_by_kind(store: &OrgStore) -> Result<HashMap<String, i64>> {
    store.with(|conn| {
        let mut statement = conn.prepare("SELECT kind, count(*) FROM org_rows GROUP BY kind")?;
        let counts = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(counts.collect::<rusqlite::Result<_>>()?)
    })
}
