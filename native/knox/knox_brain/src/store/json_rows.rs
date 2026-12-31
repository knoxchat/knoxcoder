// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Rows as JSON objects, for snapshots and exports, which name the columns.

use super::Db;
use anyhow::{Result, ensure};
use rusqlite::Params;
use rusqlite::types::{Value as Sql, ValueRef};
use serde_json::{Map, Value, json};

/// What to do with a row that is there already.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Existing {
    Fail,
    Keep,
}

/// Every row of a table.
pub(super) fn all(db: &Db, table: &str, order: &str) -> Result<Vec<Value>> {
    read(db, &format!("SELECT * FROM {table} ORDER BY {order}"), [])
}

pub(super) fn one(db: &Db, table: &str, id: &str) -> Result<Option<Value>> {
    Ok(read(db, &format!("SELECT * FROM {table} WHERE id = ?"), [id])?.pop())
}

/// A blob is what `JSON.stringify` makes of a Node buffer, as 2.x wrote it.
fn read(db: &Db, sql: &str, params: impl Params) -> Result<Vec<Value>> {
    let mut statement = db.connection().prepare(sql)?;
    let names: Vec<String> = statement.column_names().into_iter().map(str::to_owned).collect();
    let rows = statement.query_map(params, |row| {
        let mut object = Map::with_capacity(names.len());
        for (index, name) in names.iter().enumerate() {
            let value = match row.get_ref(index)? {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(number) => number.into(),
                ValueRef::Real(number) => number.into(),
                ValueRef::Text(text) => String::from_utf8_lossy(text).into(),
                ValueRef::Blob(bytes) => json!({ "type": "Buffer", "data": bytes }),
            };
            object.insert(name.clone(), value);
        }
        Ok(Value::Object(object))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn to_sql(value: &Value) -> Sql {
    match value {
        Value::Null => Sql::Null,
        Value::Bool(flag) => Sql::Integer((*flag).into()),
        Value::Number(number) => number.as_i64().map_or_else(|| Sql::Real(number.as_f64().unwrap_or(0.0)), Sql::Integer),
        Value::String(text) => Sql::Text(text.clone()),
        Value::Object(object) if object.get("type").and_then(Value::as_str) == Some("Buffer") => {
            let bytes = object.get("data").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_u64);
            Sql::Blob(bytes.map(|byte| byte as u8).collect())
        }
        other => Sql::Text(other.to_string()),
    }
}

/// Writes rows into one table.
pub(super) struct Inserter<'a> {
    db: &'a Db,
    table: &'a str,
    columns: Vec<String>,
    existing: Existing,
}

impl<'a> Inserter<'a> {
    pub fn new(db: &'a Db, table: &'a str, existing: Existing) -> Result<Self> {
        let columns: Vec<String> = db.values("SELECT name FROM pragma_table_info(?)", [table])?;
        ensure!(!columns.is_empty(), "the brain has no table {table}");
        Ok(Self { db, table, columns, existing })
    }

    /// Writes the fields that the table has a column for, and `more`; whether a row was added.
    pub fn insert(&self, row: &Map<String, Value>, more: &[(&str, Sql)]) -> Result<bool> {
        let given = row.iter().filter(|(name, _)| self.columns.contains(name) && !more.iter().any(|(other, _)| other == name));
        let (mut names, mut values): (Vec<&str>, Vec<Sql>) = given.map(|(name, value)| (name.as_str(), to_sql(value))).unzip();
        for (name, value) in more {
            names.push(name);
            values.push(value.clone());
        }
        if names.is_empty() {
            return Ok(false);
        }
        let or = if self.existing == Existing::Keep { "OR IGNORE " } else { "" };
        let sql = format!("INSERT {or}INTO {} ({}) VALUES (?{})", self.table, names.join(", "), ", ?".repeat(names.len() - 1));
        Ok(self.db.run(&sql, rusqlite::params_from_iter(values))? > 0)
    }
}
