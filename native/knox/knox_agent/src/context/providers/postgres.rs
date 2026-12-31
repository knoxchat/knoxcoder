// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@postgres`: the columns and the first rows of a table (`PostgresContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe_hidden};
use crate::context::databases::postgres::{self, Database};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem};
use knox_util::i18n::{t, t_with};
use knox_util::js;
use serde_json::json;

const ALL_TABLES: &str = "__all_tables";

pub struct Postgres {
    params: Params,
    database: String,
    schema: String,
    sample_rows: usize,
}

impl Postgres {
    pub fn new(params: &Params) -> Self {
        Self {
            database: params.text("database").unwrap_or_default(),
            schema: params.text("schema").unwrap_or_else(|| "public".into()),
            sample_rows: params.number("sampleRows").unwrap_or(3),
            params: params.clone(),
        }
    }

    async fn table(&self, database: &Database, id: &str) -> Result<ContextItem> {
        let Some((schema, table)) = id.split_once('.') else { bail!(t_with("tableNameFormat", &[("name", &id)])) };
        let columns = database.columns(schema, Some(table)).await?.swap_remove(table).unwrap_or_default();
        let described: Vec<_> = columns
            .iter()
            .map(|column| json!({ "column_name": column.name, "data_type": column.data_type, "character_maximum_length": column.max_length }))
            .collect();
        let rows = database.sample(schema, table, &columns, self.sample_rows).await?;
        let content = format!(
            "Postgres schema for database {} table {id}:\n{}\n\nSample rows: {}",
            self.database,
            js::stringify_pretty(&described)?,
            js::stringify_pretty(&rows)?
        );
        Ok(ContextItem::new(format!("{}-{id}-schema-and-sample-rows", self.database), format!("Schema and sample rows for table {id}"), content))
    }

    async fn ids(&self, database: &Database) -> Result<Vec<String>> {
        Ok(database.tables(&self.schema).await?.into_iter().map(|table| format!("{}.{table}", self.schema)).collect())
    }
}

fn failed(error: &anyhow::Error) -> anyhow::Error {
    anyhow!(t_with("failedToQueryPostgres", &[("error", &postgres::describe(error))]))
}

#[async_trait]
impl ContextProvider for Postgres {
    fn description(&self) -> ContextProviderDescription {
        describe_hidden("postgres", "PostgreSQL", t("retrievePostgresSchemas"), ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, _cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let read = async {
            let database = Database::connect(&self.params).await?;
            let ids = if query == ALL_TABLES { self.ids(&database).await? } else { vec![query.to_string()] };
            let mut items = Vec::new();
            for id in ids {
                items.push(self.table(&database, &id).await?);
            }
            anyhow::Ok(items)
        };
        read.await.map_err(|error| failed(&error))
    }

    async fn submenu(&self, _cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let read = async { self.ids(&Database::connect(&self.params).await?).await };
        let entry = |id: String, title: String, description: String| ContextSubmenuItem { id, title, description, ..ContextSubmenuItem::default() };
        let rows = self.sample_rows;
        let ids = read.await.map_err(|error| failed(&error))?;
        let mut items: Vec<_> = ids.into_iter().map(|id| entry(id.clone(), id.clone(), format!("Schema from {id} and {rows} sample rows."))).collect();
        items.push(entry(ALL_TABLES.into(), "All tables".into(), format!("Schema from all tables and {rows} sample rows each.")));
        Ok(items)
    }
}
