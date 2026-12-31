// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_view_repo_map` (`implementations/viewRepoMap.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, text};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::json;

pub struct ViewRepoMap;

#[async_trait]
impl BuiltinTool for ViewRepoMap {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::VIEW_REPO_MAP,
            titles: ["viewRepoStructure", "wouldLikeToBrowseRepo", "isRetrievingRepo", "hasViewedRepo"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: r#"View the repository map: subsystem directory counts first, then signatures for the hottest files (MAINTAINERS, Makefile, Kconfig, recently touched).

On kernel/QEMU trees this does not dump every file under drivers/. Pass path to zoom in (e.g. path="mm/" or path="arch/x86"). Optional query boosts matching paths.

Prefer this for orientation; use builtin_glob / builtin_exact_search for a specific filename or symbol. Who owns a path: builtin_maintainers lookup (do not dump MAINTAINERS)."#.into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "path": {
                        "type": "string",
                        "description": "Workspace-relative subdirectory to map (e.g. mm/, arch/x86, drivers/gpu). Default: workspace root.",
                    },
                    "query": {"type": "string", "description": "Optional keyword to rank matching files higher (subsystem, symbol, or folder name)."},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let Some(map) = &cx.services.repo_map else { bail!("The repository map is not available here. Use builtin_view_subdirectory.") };
        // An empty `path` is the whole repository, also beside a `directory_path`.
        let path = if args.get("path").is_some_and(|path| path.is_string()) { text(&args, "path") } else { text(&args, "directory_path") };
        let content = map.generate(&*cx.llm, &*cx.ide, path, text(&args, "query")).await?;
        let description = path.map_or_else(|| "Outline of the code repository structure".into(), |path| format!("Outline of {path}"));
        Ok(vec![ContextItem::new("Repository Structure", description, content)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{RepoMap, Services};
    use crate::testing::{MemoryIde, context, run};
    use knox_types::{Ide, Llm};
    use std::sync::Arc;

    struct Map;

    #[async_trait]
    impl RepoMap for Map {
        async fn generate(&self, _: &dyn Llm, _: &dyn Ide, path: Option<&str>, query: Option<&str>) -> Result<String> {
            Ok(format!("{path:?} {query:?}"))
        }
    }

    #[tokio::test]
    async fn the_map_of_a_folder() {
        let mut cx = context(MemoryIde::with([]));
        assert!(run(&ViewRepoMap, json!({}), &cx).await.is_err());
        cx.services = Arc::new(Services { repo_map: Some(Arc::new(Map)), ..Services::default() });
        for (args, description, content) in [
            (json!({}), "Outline of the code repository structure", "None None"),
            (json!({"directory_path": "mm", "query": " slab "}), "Outline of mm", "Some(\"mm\") Some(\"slab\")"),
        ] {
            let item = run(&ViewRepoMap, args, &cx).await.unwrap().remove(0);
            assert_eq!((item.description.as_str(), item.content.as_str()), (description, content));
        }
    }
}
