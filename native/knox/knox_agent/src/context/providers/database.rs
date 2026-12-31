// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@database`: the columns of the tables in the databases of the config (`DatabaseContextProvider.ts`, and the part of the package
//! `dbinfoz` that it used).

use super::{ContextProvider, Params, ProviderContext, describe_hidden};
use crate::context::databases::{Tables, Wanted, mssql, mysql, postgres};
use anyhow::{Context as _, Result, anyhow, bail};
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem};
use knox_util::i18n::t;
use knox_util::{js, uri};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Map, Value, json};
use std::path::Path;

/// Tables of an SQLite file.
const MAX_TABLES: usize = 1_000;

pub struct Database(Vec<Source>);

struct Source {
    name: String,
    /// `postgres`, `sqlite`, `mysql` or `mssql`.
    kind: String,
    params: Params,
}

impl Database {
    pub fn new(params: &Params) -> Self {
        let text = |params: &Params, key| params.text(key).unwrap_or_default();
        let source = |source: Params| Source { name: text(&source, "name"), kind: text(&source, "connection_type"), params: source.table("connection") };
        Self(params.list("connections").map(source).collect())
    }
}

impl Source {
    /// All tables, and the columns by name in each of the wanted ones (`getAllTablesAndSchemas`).
    async fn tables(&self, cx: &ProviderContext, wanted: Wanted<'_>) -> Result<Tables> {
        match self.kind.as_str() {
            "postgres" => postgres_tables(&self.params).await.map_err(|error| anyhow!(postgres::describe(&error))),
            "sqlite" => {
                let file = self.params.text("filename").context("`filename` of the database is missing")?;
                let dirs = cx.ide.workspace_dirs().await?;
                let file = dirs.first().map(|dir| uri::to_path(dir)).unwrap_or_default().join(file);
                tokio::task::spawn_blocking(move || sqlite_tables(&file)).await?
            }
            "mysql" => mysql::tables(&self.params, wanted).await,
            "mssql" => mssql::tables(&self.params, wanted).await,
            _ => bail!("Unsupported database type"),
        }
    }
}

async fn postgres_tables(params: &Params) -> Result<Tables> {
    const SCHEMA: &str = "public";
    let database = postgres::Database::connect(params).await?;
    let names = database.tables(SCHEMA).await?;
    let mut columns = database.columns(SCHEMA, None).await?;
    let table = |name: String| {
        let columns = columns.swap_remove(&name).unwrap_or_default();
        let columns = columns.into_iter().map(|column| (column.name, Value::String(column.data_type)));
        (name, Value::Object(columns.collect()))
    };
    Ok(names.into_iter().map(table).collect())
}

fn sqlite_tables(file: &Path) -> Result<Tables> {
    let database = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let mut tables = database.prepare(&format!("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' LIMIT {MAX_TABLES}"))?;
    let names = tables.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut columns = database.prepare(r#"SELECT name, type, "notnull", dflt_value, pk FROM pragma_table_info(?)"#)?;
    let mut schemas = Map::new();
    for name in names {
        let column = |row: &rusqlite::Row| {
            let described = json!({
                "type": row.get::<_, String>(1)?,
                "nullable": !row.get::<_, bool>(2)?,
                "default": row.get::<_, Option<String>>(3)?,
                "primaryKey": row.get::<_, i64>(4)? != 0,
            });
            Ok((row.get::<_, String>(0)?, described))
        };
        let columns = columns.query_map([&name], column)?.collect::<rusqlite::Result<Map<_, _>>>()?;
        schemas.insert(name, Value::Object(columns));
    }
    Ok(schemas)
}

#[async_trait]
impl ContextProvider for Database {
    fn description(&self) -> ContextProviderDescription {
        describe_hidden("database", "Database", t("databaseSchema"), ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let mut items = Vec::new();
        for source in &self.0 {
            let Source { name, kind, .. } = source;
            let Some(table) = query.strip_prefix(name.as_str()).and_then(|rest| rest.strip_prefix('.')) else { continue };
            let tables = source.tables(cx, &|name| table == "all" || table == name).await?;
            if table == "all" {
                let content = format!("Schema for all tables on {kind} is {}", js::stringify(&tables)?);
                items.push(ContextItem::new(format!("{name}-all-tables-schemas"), t("allTableSchemas"), content));
            } else if let Some(columns) = tables.get(table) {
                let content = format!("Schema for {table} on {kind} is {}", js::stringify(columns)?);
                items.push(ContextItem::new(format!("{name}-{table}-schema"), format!("{table} model"), content));
            }
        }
        Ok(items)
    }

    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let entry = |id: String, title: String| ContextSubmenuItem { id, title, ..ContextSubmenuItem::default() };
        let mut items = Vec::new();
        for source in &self.0 {
            let name = &source.name;
            let tables = source.tables(cx, &|_| false).await?;
            items.push(entry(format!("{name}.all"), format!("{name} All Table Schemas")));
            items.extend(tables.keys().map(|table| entry(format!("{name}.{table}"), format!("{name}.{table} schema"))));
        }
        Ok(items)
    }
}
