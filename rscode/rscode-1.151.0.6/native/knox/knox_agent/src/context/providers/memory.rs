// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@memory`: what Knox learned about the project (`ProjectMemoryContextProvider.ts`). `fix-pattern: imports` asks for one kind.

use super::{ContextProvider, ProviderContext, describe};
use crate::context::ProjectMemory;
use anyhow::Result;
use async_trait::async_trait;
use knox_brain::project_memory::{Category, Item};
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem, Unsupported};
use knox_util::js;

const RECENT: usize = 5;
const FOUND: usize = 8;
const IN_MENU: usize = 20;
const MENU_CHARS: usize = 80;

pub struct Memory;

fn service(cx: &ProviderContext) -> Result<&dyn ProjectMemory> {
    Ok(cx.services.memory.as_deref().ok_or(Unsupported("Project Memory"))?)
}

fn category_and_query(query: &str) -> (Option<Category>, &str) {
    let prefix = re!(r"(?i)^(convention|fix-pattern|project-fact|user-note):\s*");
    let Some(found) = prefix.captures(query) else { return (None, query) };
    let category = match found[1].to_ascii_lowercase().as_str() {
        "convention" => Category::Convention,
        "fix-pattern" => Category::FixPattern,
        "project-fact" => Category::ProjectFact,
        _ => Category::UserNote,
    };
    (Some(category), &query[found[0].len()..])
}

fn item(memory: &Item, relevance: Option<f64>) -> ContextItem {
    let Item { title, category, source, content, .. } = memory;
    let relevance = relevance.map(|score| format!("\nRelevance: {}%", js::round(score * 100.0))).unwrap_or_default();
    ContextItem::new(
        format!("Memory: {title}"),
        format!("[{category}] {title}"),
        format!("# {title}\n\nCategory: {category}\nSource: {source}{relevance}\n\n{content}"),
    )
}

#[async_trait]
impl ContextProvider for Memory {
    fn description(&self) -> ContextProviderDescription {
        let description = "Search stored project memories — conventions, fix patterns, and learnings";
        describe("memory", "Project Memory", description, ContextProviderType::Query)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let memory = service(cx)?;
        if js::trim(query).is_empty() {
            return Ok(memory.recent(RECENT).await?.iter().map(|found| item(found, None)).collect());
        }
        let (category, query) = category_and_query(query);
        let found = memory.recall(query, category, FOUND).await?;
        Ok(found.iter().map(|found| item(found, Some(found.relevance_score))).collect())
    }

    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let entry = |memory: Item| ContextSubmenuItem {
            id: memory.id.to_string(),
            description: format!("[{}] {}", memory.category, js::truncate(&memory.content, MENU_CHARS)),
            title: memory.title,
            ..ContextSubmenuItem::default()
        };
        Ok(service(cx)?.recent(IN_MENU).await?.into_iter().map(entry).collect())
    }
}
