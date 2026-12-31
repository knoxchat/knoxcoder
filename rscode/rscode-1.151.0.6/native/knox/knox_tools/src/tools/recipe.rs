// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_recipe` (`implementations/recipe.ts`).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, flag, text};
use anyhow::Result;
use async_trait::async_trait;
use indexmap::IndexMap;
use knox_config::tool_names;
use knox_types::{ContextItem, RecipeControlRequest, RecipeControlResult, Unsupported};
use knox_util::js;
use serde_json::{Value, json};

pub struct Recipe;

#[async_trait]
impl BuiltinTool for Recipe {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::RECIPE,
            titles: ["recipeToolTitle", "recipeToolWants", "recipeToolRuns", "recipeToolRan"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: "List, preview, or apply a verified recipe (replayable procedure). Apply needs confirm=true and uses the recipe replayer, permissions, and ask card — never rewrite those files yourself. import_skill parses a SKILL.md into a candidate (not replayable until verified locally).".into(),
            parameters: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "preview", "apply", "import_skill"],
                        "description": "list / preview / apply / import_skill",
                    },
                    "query": {"type": "string", "description": "[list] Filter by title, intent, or path"},
                    "recipe_id": {"type": "string", "description": "[preview/apply] Recipe id from list"},
                    "confirm": {
                        "type": "boolean",
                        "description": "[apply] Must be true to run the replayer. Omit or false returns a preview and does not write.",
                    },
                    "slot_values": {
                        "type": "object",
                        "description": "[preview/apply] Slot name → value for parameterized exact",
                        "additionalProperties": {"type": "string"},
                    },
                    "skill_path": {"type": "string", "description": "[import_skill] Workspace path to SKILL.md"},
                    "skill_content": {"type": "string", "description": "[import_skill] Raw SKILL.md text when not reading a file"},
                },
            }),
        }
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let refused = |message: String| Ok(vec![ContextItem::new("Recipe", "Recipe Error", message)]);
        let Some(op) = text(&args, "action") else {
            return refused(format!("Missing required parameter: \"action\". {USE}"));
        };
        if !["list", "preview", "apply", "import_skill"].contains(&op) {
            return refused(format!("Action \"{op}\" is not available on {}. {USE}", tool_names::RECIPE));
        }
        let own = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_string);
        let slots = args.get("slot_values").and_then(Value::as_object).into_iter().flatten();
        let slots: IndexMap<String, String> = slots.filter_map(|(slot, value)| Some((slot.clone(), js::trim(value.as_str()?).to_string()))).collect();
        let slots: IndexMap<String, String> = slots.into_iter().filter(|(_, value)| !value.is_empty()).collect();
        let request = RecipeControlRequest {
            op: op.into(),
            query: own("query"),
            recipe_id: own("recipe_id").map(|id| js::trim(&id).to_string()),
            // Nothing is written unless the model says so in the call.
            confirm: Some(flag(&args, "confirm") == Some(true)),
            slot_values: Some(slots).filter(|slots| !slots.is_empty()),
            skill_path: own("skill_path"),
            skill_content: own("skill_content"),
            ..RecipeControlRequest::default()
        };
        let RecipeControlResult { status, content, .. } = match cx.ide.recipe_control(request).await {
            Err(error) if error.is::<Unsupported>() => RecipeControlResult {
                status: "unavailable".into(),
                content: "Recipes are only available in the VS Code host.".into(),
                ..RecipeControlResult::default()
            },
            result => result?,
        };
        Ok(vec![ContextItem::new("Recipe", status, content)])
    }
}

const USE: &str = "Use list, preview, apply, or import_skill.";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layer::{IdeLayer, Layered};
    use crate::testing::{MemoryIde, args, context};
    use anyhow::anyhow;
    use knox_types::Ide;
    use std::sync::{Arc, Mutex};

    /// An editor with this answer.
    struct Recipes {
        rest: Arc<dyn Ide>,
        answer: Result<(&'static str, &'static str), &'static str>,
        asked: Mutex<Vec<RecipeControlRequest>>,
    }

    #[async_trait]
    impl IdeLayer for Recipes {
        fn inner(&self) -> &Arc<dyn Ide> {
            &self.rest
        }
        async fn recipe_control(&self, request: RecipeControlRequest) -> Result<RecipeControlResult> {
            self.asked.lock().unwrap().push(request);
            let (status, content) = self.answer.map_err(|message| anyhow!(message))?;
            Ok(RecipeControlResult { status: status.into(), content: content.into(), ..RecipeControlResult::default() })
        }
    }

    async fn ask(answer: Result<(&'static str, &'static str), &'static str>, call: Value) -> (Result<ContextItem>, Vec<Value>) {
        let ide = Arc::new(Layered(Recipes { rest: MemoryIde::with([]), answer, asked: Mutex::default() }));
        let item = Recipe.run(args(call), &context(ide.clone())).await.map(|mut items| items.remove(0));
        let asked = ide.0.asked.lock().unwrap().iter().map(|request| json!(request)).collect();
        (item, asked)
    }

    /// The four cases of `recipe.test.ts`, and what each argument becomes.
    #[tokio::test]
    async fn requests_go_to_the_editor() {
        let (item, asked) = ask(Ok(("ok", "1 recipe(s).")), json!({"action": "list", "query": "button"})).await;
        assert_eq!(item.unwrap(), ContextItem::new("Recipe", "ok", "1 recipe(s)."));
        assert_eq!(asked, [json!({"op": "list", "query": "button", "confirm": false})]);

        let (item, asked) = ask(Ok(("needs_confirm", "Nothing was written.")), json!({"action": " apply ", "recipe_id": " abc ", "confirm": "yes"})).await;
        assert_eq!(item.unwrap().description, "needs_confirm");
        assert_eq!(asked, [json!({"op": "apply", "recipeId": "abc", "confirm": false})]);

        let slots = json!({"action": "apply", "recipe_id": "a", "confirm": true, "slot_values": {"name": " Button ", "empty": " ", "count": 3}});
        assert_eq!(ask(Ok(("applied", "")), slots).await.1, [json!({"op": "apply", "recipeId": "a", "confirm": true, "slotValues": {"name": "Button"}})]);
        let import = json!({"action": "import_skill", "skill_path": "a/SKILL.md", "skill_content": " text ", "slot_values": {"a": ""}});
        assert_eq!(ask(Ok(("ok", "")), import).await.1, [json!({"op": "import_skill", "confirm": false, "skillPath": "a/SKILL.md", "skillContent": " text "})]);
        assert_eq!(ask(Err("disk full"), json!({"action": "list"})).await.0.unwrap_err().to_string(), "disk full");
    }

    #[tokio::test]
    async fn what_the_editor_never_hears() {
        for (call, content) in [
            (json!({"action": "delete"}), "Action \"delete\" is not available on builtin_recipe. Use list, preview, apply, or import_skill."),
            (json!({"action": " "}), "Missing required parameter: \"action\". Use list, preview, apply, or import_skill."),
        ] {
            let (item, asked) = ask(Ok(("ok", "")), call).await;
            assert_eq!((item.unwrap(), asked), (ContextItem::new("Recipe", "Recipe Error", content), vec![]));
        }
        let item = Recipe.run(args(json!({"action": "list"})), &context(MemoryIde::with([]))).await.unwrap().remove(0);
        assert_eq!(item, ContextItem::new("Recipe", "unavailable", "Recipes are only available in the VS Code host."));
    }
}
