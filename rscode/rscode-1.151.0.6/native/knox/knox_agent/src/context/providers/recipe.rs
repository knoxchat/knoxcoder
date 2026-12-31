// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@recipe`: a verified procedure for this turn, without waiting for the matcher to find it (`RecipeContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe};
use anyhow::Result;
use async_trait::async_trait;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem, RecipeControlRequest, RecipeControlRow, Unsupported};
use knox_util::js;

const FOUND: u32 = 8;
const IN_MENU: u32 = 20;

pub struct Recipe;

#[async_trait]
impl ContextProvider for Recipe {
    fn description(&self) -> ContextProviderDescription {
        describe("recipe", "Recipe", "Attach a verified recipe (replayable procedure) to this turn", ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let name = js::trim(query);
        let is_id = re!(r"(?i)^[a-f0-9]{12,64}$").is_match(name);
        let request = if is_id {
            RecipeControlRequest { op: "preview".into(), recipe_id: Some(name.into()), ..RecipeControlRequest::default() }
        } else {
            RecipeControlRequest { op: "list".into(), query: Some(query.into()), limit: Some(FOUND), ..RecipeControlRequest::default() }
        };
        let result = match cx.ide.recipe_control(request).await {
            Err(error) if error.is::<Unsupported>() => {
                return Ok(vec![ContextItem::new("Recipes", "unavailable", "Recipes are only available in the VS Code host.")]);
            }
            result => result?,
        };
        let title = if is_id {
            result.title.filter(|title| !title.is_empty()).unwrap_or_else(|| format!("Recipe {}", &name[..8]))
        } else if name.is_empty() {
            "Recipes".into()
        } else {
            format!("Recipes matching \"{name}\"")
        };
        Ok(vec![ContextItem::new(title, result.status, result.content)])
    }

    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let request = RecipeControlRequest { op: "list".into(), limit: Some(IN_MENU), ..RecipeControlRequest::default() };
        let result = match cx.ide.recipe_control(request).await {
            Err(error) if error.is::<Unsupported>() => return Ok(Vec::new()),
            result => result?,
        };
        let entry = |RecipeControlRow { id, title, status, files, slots }| {
            let slots = if slots.is_empty() { String::new() } else { format!(" · slots {}", slots.join(", ")) };
            ContextSubmenuItem { id, title, description: format!("{status} · {files} file(s){slots}"), ..ContextSubmenuItem::default() }
        };
        Ok(result.recipes.unwrap_or_default().into_iter().map(entry).collect())
    }
}
