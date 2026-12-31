// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_memory` (`implementations/memory.ts`). Administrative actions stay callable and are not in the schema (K-070).

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::ContextItem;
use serde_json::{Value, json};

pub struct Memory;

#[async_trait]
impl BuiltinTool for Memory {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::MEMORY,
            titles: ["memoryToolTitle", "memoryToolWants", "memoryToolRuns", "memoryToolRan"],
            readonly: false,
            group: BUILT_IN_GROUP,
            description: "Durable facts and decisions only; do not store file contents. Actions: store, recall, read, recent, search, delete, archive, build_context, pin, unpin, attribute.".into(),
            parameters: json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["store", "recall", "read", "recent", "search", "delete", "archive", "build_context", "pin", "unpin", "attribute"],
                        "description": "store / recall / read / recent / search / delete / archive / build_context / pin / unpin / attribute",
                    },
                    "category": {
                        "type": "string",
                        "enum": ["fact", "preference", "decision", "summary", "insight", "code_pattern", "error_fix", "project_context", "workflow"],
                        "description": "[store] Category of the memory",
                    },
                    "title": {"type": "string", "description": "[store] Short title"},
                    "content": {"type": "string", "description": "[store] Fact or decision text — not file contents"},
                    "keywords": {"type": "string", "description": "[store] Comma-separated keywords"},
                    "importance": {"type": "number", "description": "[store] 0.0–1.0 (default 0.5)"},
                    "ttl_days": {"type": "number", "description": "[store] Days to keep (omit = permanent)"},
                    "query": {"type": "string", "description": "[recall/search/build_context] Query text"},
                    "include_episodic": {"type": "boolean", "description": "[recall] Include conversation snippets (default true)"},
                    "session_id": {"type": "string", "description": "[recall/build_context/attribute] Session id"},
                    "id": {
                        "type": ["number", "string"],
                        "description": "[read/delete/archive/pin/unpin/attribute] Memory id. read returns the whole memory behind a passage or snippet. delete erases; archive is reversible. read and attribute also accept a [mem:type:id] cite.",
                    },
                    "memory_id": {"type": ["number", "string"], "description": "[pin/unpin/attribute] Alias for id"},
                    "helpful": {"type": "boolean", "description": "[attribute] true if the memory helped; false if it was wrong or unused"},
                    "limit": {
                        "type": "number",
                        "description": "[recall/search/build_context/recent] Max results. recent lists the project's latest conversations.",
                    },
                },
            }),
        }
    }

    async fn run(&self, mut args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let item = |description: &str, content: String| Ok(vec![ContextItem::new("Memory", description, content)]);
        let action = args.get("action").and_then(Value::as_str).unwrap_or_default().to_string();
        if action.is_empty() {
            return item(FAILED, format!("Missing required parameter: \"action\". Product actions: {}.", ACTIONS.join(", ")));
        }
        let Some(memory) = cx.services.memory.as_ref().filter(|memory| memory.is_enabled()) else {
            return item("Memory Brain is off", "Memory Brain is turned off in settings. Nothing was read or stored.".into());
        };
        if !ACTIONS.contains(&action.as_str()) {
            let known = ACTIONS.join(", ");
            return item(FAILED, format!("Action \"{action}\" is not available on builtin_memory. Use {known}. Admin stays on brain/* host handlers."));
        }
        if cx.soul.readonly_memory && !READS.contains(&action.as_str()) {
            let blocked = format!("Memory action \"{action}\" writes the brain. This child agent may only recall, search, or build_context.");
            return item(FAILED, blocked);
        }
        // Set here and nowhere else, so that a call cannot leave it out (FIX-39).
        args.insert("from_model".into(), true.into());
        match memory.dispatch(&action, args, cx).await {
            Ok(content) => item(&format!("Memory Brain — {action}"), content),
            Err(error) => item(FAILED, format!("Error executing memory action \"{action}\": {error}")),
        }
    }
}

const FAILED: &str = "Memory Brain Error";
/// `MEMORY_PRODUCT_ACTIONS`
const ACTIONS: [&str; 11] = ["store", "recall", "read", "recent", "search", "delete", "archive", "build_context", "pin", "unpin", "attribute"];
/// Those that a child agent may call; `knox_brain::soul` has them all.
const READS: [&str; 5] = ["recall", "read", "recent", "search", "build_context"];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{MemoryActions, Services};
    use crate::testing::{MemoryIde, args, context};
    use anyhow::bail;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct Brain {
        is_off: bool,
        calls: Mutex<Vec<Value>>,
    }

    #[async_trait]
    impl MemoryActions for Brain {
        fn is_enabled(&self) -> bool {
            !self.is_off
        }
        async fn dispatch(&self, action: &str, args: Args, _: &ToolContext) -> Result<String> {
            self.calls.lock().unwrap().push(Value::Object(args));
            if action == "delete" {
                bail!("not found");
            }
            Ok(format!("did {action}"))
        }
    }

    async fn call(brain: Option<Brain>, readonly: bool, call: Value) -> (ContextItem, Vec<Value>) {
        let brain = brain.map(Arc::new);
        let memory = brain.clone().map(|brain| brain as Arc<dyn MemoryActions>);
        let mut cx = ToolContext { services: Arc::new(Services { memory, ..Services::default() }), ..context(MemoryIde::with([])) };
        cx.soul.readonly_memory = readonly;
        let item = Memory.run(args(call), &cx).await.unwrap().remove(0);
        (item, brain.map(|brain| brain.calls.lock().unwrap().clone()).unwrap_or_default())
    }

    /// Texts that 2.x gives, also for a child that may only read.
    #[tokio::test]
    async fn answers_are_those_of_2x() {
        let rows: Vec<(Value, bool, bool, Value)> = serde_json::from_str(include_str!("../../fixtures/memory_calls.json")).unwrap();
        for (args, is_off, readonly, expected) in rows {
            let (item, calls) = call(Some(Brain { is_off, ..Brain::default() }), readonly, args.clone()).await;
            assert_eq!(
                json!({"name": item.name, "description": item.description, "content": item.content, "calls": calls}),
                expected,
                "{args} {is_off} {readonly}"
            );
        }
    }

    #[test]
    fn the_schema_has_these_actions() {
        assert_eq!(Memory.spec().parameters["properties"]["action"]["enum"], json!(ACTIONS));
        assert!(READS.iter().all(|action| ACTIONS.contains(action)));
    }

    #[tokio::test]
    async fn without_a_brain_nothing_is_stored() {
        assert_eq!(call(None, false, json!({"action": "store"})).await.0.description, "Memory Brain is off");
    }
}
