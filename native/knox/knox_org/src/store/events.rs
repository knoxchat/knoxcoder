// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The event log (ORG-004, contract I-10).
//!
//! Every change of a row appends one row to `org_events`; `org_rows` is the projection of the last event of each row. An event
//! has the SHA-256 of the canonical JSON before and after, and `chain`: the SHA-256 of the chain before it and its own metadata
//! and hashes, but not of its body. So a changed history breaks the chain, while erasure can still blank a body.

use crate::types::is_slug;
use knox_util::{crypto, js};
use serde_json::{Map, Value, json};

/// Who does the store's own work (rebuilds, migrations).
pub const SYSTEM_ACTOR: &str = "system";
pub const MAX_REASON_CHARS: usize = 1_000;

crate::types::texts! {
    EventOp { Put = "put", Remove = "remove", Erase = "erase" }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OrgEvent {
    pub seq: i64,
    pub at: i64,
    /// A seat, `ceo` or `system`.
    pub actor: String,
    /// The text of a [`crate::types::RowKind`]; a newer Knox may have written another one.
    pub kind: String,
    pub id: String,
    pub op: EventOp,
    pub before_hash: Option<String>,
    pub after_hash: Option<String>,
    pub reason: Option<String>,
    /// The row as it was written, not checked again. `None` for a removal, an erasure, and when the body was erased.
    pub row: Option<Value>,
    pub chain: String,
}

impl OrgEvent {
    pub fn chain_fields(&self) -> ChainFields<'_> {
        ChainFields {
            seq: self.seq,
            at: self.at,
            actor: &self.actor,
            kind: &self.kind,
            id: &self.id,
            op: self.op.as_str(),
            before_hash: self.before_hash.as_deref(),
            after_hash: self.after_hash.as_deref(),
            reason: self.reason.as_deref(),
        }
    }
}

pub fn is_valid_actor(actor: &str) -> bool {
    is_slug(actor)
}

/// The fields in the order in which `JSON.stringify` writes them: whole numbers first, then as they were added.
pub(crate) fn in_js_order(object: Map<String, Value>) -> Map<String, Value> {
    let index_of = |key: &str| key.parse::<u32>().ok().filter(|index| *index < u32::MAX && index.to_string() == key);
    if object.keys().all(|key| index_of(key).is_none()) {
        return object;
    }
    let (mut numbers, texts): (Vec<_>, Vec<_>) = object.into_iter().partition(|(key, _)| index_of(key).is_some());
    numbers.sort_by_key(|(key, _)| index_of(key));
    numbers.into_iter().chain(texts).collect()
}

fn sorted(value: Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut fields: Vec<_> = object.into_iter().map(|(key, value)| (key, sorted(value))).collect();
            fields.sort_by(|a, b| js::compare(&a.0, &b.0));
            in_js_order(fields.into_iter().collect()).into()
        }
        Value::Array(items) => items.into_iter().map(sorted).collect(),
        value => value,
    }
}

/// JSON with the keys of every object sorted, so that equal rows have equal hashes.
pub fn canonical_json(value: Value) -> String {
    // A JSON value always has a text.
    js::stringify(&sorted(value)).unwrap_or_default()
}

/// What the chain covers.
#[derive(Clone, Copy, Debug)]
pub struct ChainFields<'a> {
    pub seq: i64,
    pub at: i64,
    pub actor: &'a str,
    pub kind: &'a str,
    pub id: &'a str,
    pub op: &'a str,
    pub before_hash: Option<&'a str>,
    pub after_hash: Option<&'a str>,
    pub reason: Option<&'a str>,
}

pub fn chain_hash(previous: &str, event: ChainFields) -> String {
    let ChainFields { seq, at, actor, kind, id, op, before_hash, after_hash, reason } = event;
    crypto::sha256_hex(js::stringify(&json!([previous, seq, at, actor, kind, id, op, before_hash, after_hash, reason])).unwrap_or_default())
}

/// The table and the triggers that keep it append-only, as migration 1 of 2.x makes them.
pub(super) const DDL: &str = "
  CREATE TABLE org_events (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    at          INTEGER NOT NULL,
    actor       TEXT    NOT NULL,
    kind        TEXT    NOT NULL,
    id          TEXT    NOT NULL,
    op          TEXT    NOT NULL CHECK (op IN ('put', 'remove', 'erase')),
    before_hash TEXT,
    after_hash  TEXT,
    reason      TEXT,
    body        TEXT,
    chain       TEXT    NOT NULL
  );
  CREATE INDEX org_events_row ON org_events (kind, id, seq);
  CREATE TRIGGER org_events_no_delete BEFORE DELETE ON org_events
  BEGIN
    SELECT RAISE(ABORT, 'org_events is append-only');
  END;
  CREATE TRIGGER org_events_scrub_only BEFORE UPDATE ON org_events
  WHEN NOT (
    NEW.body IS NULL
    AND NEW.seq = OLD.seq AND NEW.at = OLD.at AND NEW.actor = OLD.actor
    AND NEW.kind = OLD.kind AND NEW.id = OLD.id AND NEW.op = OLD.op
    AND NEW.before_hash IS OLD.before_hash AND NEW.after_hash IS OLD.after_hash
    AND NEW.reason IS OLD.reason AND NEW.chain = OLD.chain
  )
  BEGIN
    SELECT RAISE(ABORT, 'org_events is append-only (only erasure may clear a body)');
  END;
";
