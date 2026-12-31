// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The audit log: what was stored, archived, forgotten, and by whom. It never holds the text of a memory.

use super::{Db, Filter, LOG};
use crate::types::AuditLogEntry;
use anyhow::Result;
use knox_util::js;
use serde_json::Value;
use std::fmt::Display;

/// Adds an entry. The log never fails the operation it is about.
pub fn record(db: &Db, action: &str, target_type: &str, target_id: impl Display, details: &Value) {
    let written = js::stringify(details).map_err(Into::into).and_then(|details| {
        db.run(
            "INSERT INTO brain_audit_log (action, target_type, target_id, details) VALUES (?, ?, ?, ?)",
            (action, target_type, target_id.to_string(), details),
        )
    });
    if let Err(error) = written {
        LOG.warn(format_args!("no audit entry for {action} of {target_type} {target_id}: {error:#}"));
    }
}

/// Adds the entry of a memory event such as `session:summarized` (`emit`). It is about the `id` in `data`, else about its
/// `session_id`.
pub fn event(db: &Db, name: &str, data: &Value) {
    let about = match data.get("id").or_else(|| data.get("session_id")) {
        Some(Value::String(id)) => id.clone(),
        Some(Value::Null) | None => String::new(),
        Some(id) => id.to_string(),
    };
    record(db, name, name.split(':').next().unwrap_or(name), about, data);
}

#[derive(Clone, Debug, Default)]
pub struct AuditQuery {
    pub action: Option<String>,
    pub target_type: Option<String>,
    pub target_id: Option<String>,
    pub since: Option<String>,
    /// 50 when absent.
    pub limit: Option<i64>,
}

/// The entries that match, newest first.
pub fn entries(db: &Db, query: &AuditQuery) -> Result<Vec<AuditLogEntry>> {
    let mut filter = Filter::default();
    let conditions =
        [("action = ?", &query.action), ("target_type = ?", &query.target_type), ("target_id = ?", &query.target_id), ("created_at >= ?", &query.since)];
    for (condition, value) in conditions {
        if let Some(value) = value.as_ref().filter(|value| !value.is_empty()) {
            filter.and_with(condition, value.clone());
        }
    }
    let sql = format!("SELECT * FROM brain_audit_log WHERE {} ORDER BY created_at DESC, id DESC LIMIT ?", filter.sql());
    db.rows(&sql, filter.params([query.limit.unwrap_or(50)]))
}
