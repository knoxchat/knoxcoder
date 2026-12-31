// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The tabs and dialogs of the Memory page. Its content comes from the replies of the host, as in the editor.

use std::sync::Arc;
use std::time::Duration;

use knox_gui::testing::Host;
use knox_view::controller::Controller;
use knox_view::memory::recipes::Action;
use knox_view::state::Route;
use knox_view::state::memory::{Maintenance, MemoryTab};
use serde_json::{Value, json};

use super::Scene;
use super::checkpoints::{DAY, MINUTE, ago};

const fn scene(name: &'static str) -> Scene {
    Scene { name, route: Some(Route::Memory), set: |_| {}, draw: None }
}

pub const SCENES: &[Scene] = &[
    scene("memory-overview"),
    scene("memory-overview-new"),
    scene("memory-overview-failed"),
    scene("memory-browser"),
    scene("memory-browser-open"),
    scene("memory-browser-select"),
    scene("memory-browser-delete"),
    scene("memory-browser-form"),
    scene("memory-browser-empty"),
    scene("memory-sessions"),
    scene("memory-sessions-search"),
    scene("memory-graph"),
    scene("memory-graph-explore"),
    scene("memory-graph-empty"),
    scene("memory-recipes"),
    scene("memory-recipes-open"),
    scene("memory-recipes-preview"),
    scene("memory-recipes-share"),
    scene("memory-recipes-empty"),
    scene("memory-settings"),
    scene("memory-settings-expert"),
    scene("memory-settings-purge"),
];

const FACTS: [(&str, &str, &str, &str); 8] = [
    ("decision", "Tokens live for an hour", "The refresh token is kept in the keychain, never in a file. Decided after the review of the login.", "hot"),
    (
        "fact",
        "Tests need a database",
        "Set `TEST_DATABASE_URL`, else the suites are skipped.\n\n- start it with `make db`\n- it listens on port 5433",
        "active",
    ),
    ("workflow", "How a release is made", "Raise the version, run the full suite, tag, and only then publish the notes.", "warm"),
    ("preference", "Short names for local variables, long ones for what is public", "Asked for in three reviews.", "hot"),
    ("bug_fix", "The parser ran out of stack on deep nesting", "It counts the depth now and stops at 256.", "cold"),
    ("architecture", "登录流程", "先检查令牌，再打开会话。令牌过期时会自动刷新，用户不会看到任何提示。", "active"),
    ("fact", "The old API is frozen", "Nothing new goes there; its users move to the new one step by step.", "frozen"),
    ("fact", "Colours come from the theme", "No fixed colours outside of the palette.", "warm"),
];

fn memories() -> Value {
    let row = |(index, (category, title, content, tier)): (usize, &(&str, &str, &str, &str))| {
        json!({
            "id": index + 1, "category": category, "title": title, "content": content, "keywords": "auth,token", "tier": tier,
            "importance_score": 0.95 - index as f64 * 0.1, "retrieval_count": 24 - index * 3, "created_at": ago((index as i64 + 1) * 2 * DAY),
            "last_accessed_at": ago((index as i64 * index as i64 + 1) * 40 * MINUTE), "pinned": index == 0, "source_session_id": "session-1",
        })
    };
    FACTS.iter().enumerate().map(row).collect()
}

fn sessions() -> Value {
    json!([
        { "id": "session-1", "title": "Make the login robust", "workspace_directory": "/tmp/knox-fixture/project", "created_at": ago(DAY), "updated_at": ago(9 * MINUTE), "message_count": 42, "summary": "The login retries, and tells what went wrong.", "is_active": true },
        { "id": "session-2", "title": "Split the parser into a lexer and a tree, and see that the messages of errors stay as they were", "created_at": ago(3 * DAY), "updated_at": ago(2 * DAY), "message_count": 7, "is_active": false },
        { "id": "session-3", "title": "", "created_at": ago(30 * DAY), "message_count": 0, "is_active": false },
    ])
}

fn history() -> Value {
    let turn = |id: usize, role: &str, content: &str| json!({ "id": id, "session_id": "session-1", "type": "message", "role": role, "content": content, "token_count": 120 * id, "tier": "active", "created_at": ago(DAY - id as i64 * MINUTE) });
    json!({
        "session": sessions()[0], "token_estimate": 18_400, "message_count": 42, "topics": [{ "topic": "login" }, { "topic": "keychain" }, { "topic": "retry" }],
        "semantic": [memories()[0], memories()[1]],
        "episodic": [
            turn(1, "user", "The login fails when the network is slow. What can we do?"),
            turn(2, "assistant", "It gives up after the first try. I would **retry twice** and then say what went wrong:\n\n```rust\nfor attempt in 0..3 {\n    if let Ok(reply) = send(&request) {\n        return Ok(reply);\n    }\n}\n```\n\nThe waiting time doubles each time."),
            turn(3, "user", "Good, do that. And keep the token in the keychain."),
        ],
    })
}

const ENTITIES: [(&str, &str, &str); 12] = [
    ("login.rs", "file", "Checks the token and opens a session"),
    ("Keychain", "library", "Keeps secrets"),
    ("retry", "function", "Waits longer each time"),
    ("Session", "class", ""),
    ("token", "concept", "What proves who someone is"),
    ("client.rs", "file", "Sends the requests"),
    ("parser", "module", ""),
    ("tokio", "library", ""),
    ("登录", "concept", "登录流程"),
    ("Timeout", "error", "No reply in time"),
    ("settings.ts", "file", ""),
    ("a_function_with_a_name_that_is_too_long_for_its_place_in_the_drawing", "function", ""),
];

fn entity(index: usize) -> Value {
    let (name, kind, about) = ENTITIES[index];
    json!({ "id": index + 1, "name": name, "entity_type": kind, "description": about, "mention_count": 30 - 2 * index, "edge_count": 12 - index })
}

fn explored() -> Value {
    let edge = |(index, (from, to, relationship)): (usize, &(usize, usize, &str))| json!({ "id": index + 1, "source_entity_id": from, "target_entity_id": to, "relationship": relationship, "weight": 1.0 });
    let edges = [
        (1, 2, "reads from"),
        (1, 3, "calls"),
        (1, 4, "opens"),
        (4, 5, "holds"),
        (6, 3, "calls"),
        (3, 10, "waits after"),
        (1, 9, "implements"),
        (6, 8, "uses"),
    ];
    json!({ "result": {
        "center": entity(0), "entities": (0..10).map(entity).collect::<Vec<_>>(), "edges": edges.iter().enumerate().map(edge).collect::<Vec<_>>(), "depth_reached": 2,
        "entity_depths": { "1": 0, "2": 1, "3": 1, "4": 1, "9": 1, "5": 2, "10": 2, "6": 2, "8": 3 },
    } })
}

fn graph_stats() -> Value {
    json!({
        "total_entities": 214, "total_edges": 480, "entity_types": { "file": 96, "function": 58, "concept": 31, "library": 17, "class": 9, "module": 2, "error": 1 },
        "channel_size": 214, "max_entities": 5000, "ppr_alpha": 0.15, "max_depth": 3,
    })
}

fn dashboard() -> Value {
    let run = |days: i64| json!({ "timestamp": ago(days * DAY), "duration_ms": 420 + 40 * days, "promoted": 4, "demoted": days, "pruned": 1 });
    json!({
        "stats": {
            "total_sessions": 38, "total_episodic": 1204, "total_semantic": 312, "total_associations": 640, "total_entities": 214, "total_edges": 480, "total_patterns": 12,
            "total_procedures": 9, "total_tags": 41, "total_collections": 3, "tier_counts": { "active": 24, "hot": 58, "warm": 120, "cold": 80, "frozen": 30 },
            "category_counts": { "fact": 140, "decision": 64, "workflow": 40, "preference": 28, "bug_fix": 25, "architecture": 15 }, "entity_type_counts": {},
            "oldest_memory": ago(200 * DAY), "newest_memory": ago(9 * MINUTE), "db_size_bytes": 18_400_000,
        },
        "health": {
            "status": "degraded", "db_size_bytes": 18_400_000, "total_memories": 312, "fragmentation_ratio": 0.18, "oldest_unaccessed_days": 96,
            "issues": ["The index is fragmented"], "recommendations": ["Optimize the database", "Look through the memories that were not used for 90 days"],
        },
        "lastInject": { "at": ago(9 * MINUTE), "items": [
            { "id": 1, "kind": "semantic", "title": "Tokens live for an hour", "category": "decision", "reason": "lexical: token", "score": 0.82 },
            { "id": 2, "kind": "graph", "title": "Tests need a database", "category": "fact", "reason": "graph: login.rs", "score": 0.44 },
        ] },
        "graphStats": graph_stats(), "sessions": sessions(),
        "healthScore": {
            "overall": 0.82, "grade": "B", "dimensions": { "freshness": 0.9, "coverage": 0.74, "integrity": 1.0, "retrieval": 0.66 },
            "weights": { "freshness": 0.25, "coverage": 0.25, "integrity": 0.25, "retrieval": 0.25 },
        },
        "consolidation": {
            "total_runs": 14, "last_run_at": ago(DAY), "last_duration_ms": 430, "avg_duration_ms": 510, "total_promoted": 60, "total_demoted": 22, "total_pruned": 9, "total_distilled": 12,
            "total_replayed": 31, "total_compressed": 48, "scheduler_active": true, "scheduler_interval_hours": 6, "next_scheduled_at": ago(-5 * 60 * MINUTE),
            "last_sub_phases": { "replay": 6, "distill": 2, "prune": 1 }, "cycle_history": [run(1), run(2), run(3)],
        },
    })
}

fn context() -> Value {
    let level = |id: &str, name: &str, tokens: u64, role: &str, lifetime: &str| json!({ "id": id, "name": name, "tokens": tokens, "ratio": 1.0, "effective_tokens": tokens, "role": role, "in_c_addr": role == "store", "lifetime": lifetime });
    json!({
        "c_addr": 1_840_000, "c_use": 92_000, "w": 200_000, "w_out": 32_000, "routed_model": "example-model", "rec_rolling": 0.91, "h_0_85": 365, "sigma": 9.2, "epsilon_b": null,
        "epsilon_s": 0.05, "epsilon_omega": 0.08, "rec_w": 0.88, "theorem_held": true, "last_context_max_tokens": 160_000, "window_utilization": 0.46,
        "tier_tokens": { "active": 12_000, "hot": 40_000, "warm": 210_000, "cold": 640_000, "frozen": 900_000 },
        "memory_levels": [
            level("M0", "Sensory Buffer", 900, "buffer", "turn"), level("M1", "Working Memory", 24_000, "buffer", "call"), level("M2", "Session + tree", 92_000, "buffer", "session"),
            level("M3", "Episodic", 640_000, "store", "stored"), level("M4", "Semantic", 210_000, "store", "stored"), level("M5", "Graph", 98_000, "store", "stored"),
        ],
        "working_memory_tokens": 24_000, "working_memory_budget": 40_000, "sensory_buffer_tokens": 900, "graph_entity_count": 214, "graph_channel_size": 214, "graph_max_depth": 3,
        "graph_ppr_alpha": 0.15, "graph_ppr_epsilon": 0.0001, "compression_ratios": { "active": 1.0, "hot": 0.8, "warm": 0.5, "cold": 0.25, "frozen": 0.1 }, "memory_tokens_saved": 480_000,
    })
}

fn recipes(is_empty: bool) -> Value {
    if is_empty {
        return json!({ "recipes": [] });
    }
    let recipe = |id: &str, title: &str, status: &str, more: Value| {
        let mut recipe = json!({
            "id": id, "title": title, "status": status, "scope": "project", "uses": 4, "ok": 4, "reverted": 0, "failedVerify": 0, "files": 2, "oracleKind": "test",
            "oracleCommand": "cargo test", "sourceCheckpointIds": ["cp-01aaaaaa", "cp-02bbbbbb"], "lastReplayedAt": ago(DAY), "updatedAt": ago(DAY), "familyId": id,
        });
        let (Some(recipe_fields), Value::Object(more)) = (recipe.as_object_mut(), more) else { return recipe };
        recipe_fields.extend(more);
        recipe
    };
    json!({
        "recipes": [
            recipe("rec-1", "Add a component with a test", "verified", json!({
                "familyId": "component", "pinned": true, "skillEligible": true, "intentText": "add a button component", "intentFingerprint": "add|component|button",
                "slots": [{ "name": "componentName", "kind": "identifier", "examples": ["Button", "Card"] }], "slotValues": { "componentName": "Button" },
                "preconditions": [{ "kind": "path_exists", "value": "src/components" }], "memoryId": 3, "notes": "Works for plain components only.",
                "steps": [{ "kind": "create", "path": "src/components/Button.tsx" }, { "kind": "modify", "path": "src/index.ts" }, { "kind": "command", "command": "npm test" }],
            })),
            recipe("rec-2", "Add a component with a test", "verified", json!({ "familyId": "component", "slots": [{ "name": "componentName", "kind": "identifier" }], "slotValues": { "componentName": "Card" } })),
            recipe("rec-3", "Raise the version everywhere", "candidate", json!({ "scope": "global", "uses": 0, "lastReplayedAt": null })),
            recipe("rec-4", "Rename a setting and its documentation in both languages", "quarantined", json!({ "failedVerify": 2, "reverted": 1 })),
            recipe("rec-5", "The old way to add a page", "retired", json!({ "sourceCheckpointIds": [] })),
        ],
        "lastCapture": { "captured": true, "created": true, "recipeId": "rec-3", "title": "Raise the version everywhere", "status": "candidate", "at": ago(9 * MINUTE) },
        "lastCaptures": [{ "captured": false, "reason": "no_verify", "at": ago(DAY) }, { "captured": true, "recipeId": "rec-3", "title": "Raise the version everywhere", "status": "candidate", "at": ago(9 * MINUTE) }],
        "lastMatch": { "mode": "generate", "why": "score", "title": "Add a component with a test", "score": 0.61, "replayable": false, "at": ago(9 * MINUTE) },
    })
}

const PREVIEW: &str = "2 files, +14 -1\n\n--- a/src/index.ts\n+++ b/src/index.ts\n@@ -1,2 +1,3 @@\n export * from './Card';\n+export * from './Button';\n export * from './List';\n--- /dev/null\n+++ b/src/components/Button.tsx\n@@ -0,0 +1,5 @@\n+export function Button(props: Props) {\n+  return (\n+    <button onClick={props.onClick}>{props.label}</button>\n+  );\n+}\n";

/// What the host answers. The first load happens before the scene sets its state.
pub fn answer(scene: &str, host: &Host) {
    let Some(scene) = scene.strip_prefix("memory-") else { return };
    let is_empty = scene.ends_with("-empty") || scene == "overview-new";
    let tab = scene.split('-').next().map(|tab| if tab == "browser" { "memories" } else { tab });
    host.reply("getMemoryViewUiState", json!({ "activeTabId": tab }));
    if scene != "overview-failed" {
        host.reply("brain/dashboard", if is_empty { json!({ "stats": {} }) } else { dashboard() });
        host.reply("brain/getEffectiveContext", if is_empty { json!({ "c_addr": 0 }) } else { context() });
    }
    let snapshot = |index: usize| json!({ "avg_response_ms": 40 + index * 3, "success_rate": 0.97, "memory_count": 312 - index * 9, "c_addr": 1_840_000 - index * 60_000, "c_use": 92_000 - index * 4000 });
    host.reply("brain/getMetricsTrend", json!({
        "snapshots": (0..if is_empty { 0 } else { 12 }).map(snapshot).collect::<Vec<_>>(), "period_hours": 24, "avg_response_trend": "improving", "success_rate_trend": "stable", "growth_rate_trend": "growing",
        "compression_trend": "stable", "addressable_memory_trend": "accelerating",
    }));
    host.reply("brain/getPhaseStatus", json!({
        "active_phase": "retrieval", "last_completed": { "phase": "encoding", "at": ago(9 * MINUTE) }, "phase_counts": { "sensory_input": 90, "encoding": 88, "retrieval": 40 }, "cycle_invariant_met": true,
        "budget_invariant_met": true, "reachability_invariant_met": true, "losslessness_invariant_met": true, "freshness_invariant_met": false, "erasure_invariant_met": true, "background_sleep_active": true,
    }));
    host.reply("brain/getReviewDue", json!({ "count": 2, "items": [
        { "memory_id": 3, "category": "workflow", "title": "How a release is made", "importance_score": 0.7, "current_retention": 0.42, "days_until_review": -2.0, "overdue": true },
        { "memory_id": 7, "category": "fact", "title": "The old API is frozen", "importance_score": 0.3, "current_retention": 0.71, "days_until_review": 3.5, "overdue": false },
    ] }));
    host.reply("brain/getEbbinghausStats", json!({ "config": { "base_strength": 1.0, "threshold": 0.5 }, "review_due_count": 2, "avg_retention": 0.78 }));
    host.reply("brain/searchMemories", if is_empty { json!([]) } else { memories() });
    host.reply("brain/listSessions", if is_empty { json!([]) } else { sessions() });
    host.reply("brain/getSessionHistory", history());
    host.reply("brain/searchBacklogs", json!({ "result": {
        "semantic": [memories()[0]], "episodic": [{ "id": 3, "session_id": "session-1", "role": "user", "content": "Good, do that. And keep the token in the keychain.", "created_at": ago(DAY) }],
        "sessions_searched": 3, "total_matches": 2,
    } }));
    host.reply("brain/graphStats", if is_empty { json!({}) } else { graph_stats() });
    let entities =
        if is_empty { json!({ "entities": [], "total": 0 }) } else { json!({ "entities": (0..ENTITIES.len()).map(entity).collect::<Vec<_>>(), "total": 214 }) };
    host.reply("brain/listEntities", entities);
    host.reply("brain/exploreGraph", explored());
    host.reply("brain/getConfig", json!({ "config": { "memory_mode": "balanced", "retrieval_top_k": 50, "wm_inject_min_relevance": 0.35 } }));
    host.reply("knox/memoryBrainSettings", json!({ "enabled": true, "workspaceEnabled": true }));
    host.reply("knox/recipeSettings", json!({ "enabled": !is_empty, "autoReplay": "ask", "selfImprove": false }));
    host.reply("knox/recipeList", recipes(is_empty));
    host.reply(
        "knox/recipePreview",
        json!({ "recipeId": "rec-1", "allowed": true, "drifted": false, "conflicts": [], "files": 2, "added": 14, "removed": 1, "text": PREVIEW,
        "entries": [{ "path": "src/index.ts", "action": "modify" }, { "path": "src/components/Button.tsx", "action": "create" }] }),
    );
}

/// Goes from the first load to what the scene shows.
pub async fn open(scene: &str, controller: &Arc<Controller>) {
    let Some(scene) = scene.strip_prefix("memory-") else { return };
    let tab = controller.store.read(|state| state.memory.tab);
    controller.show_memory_tab(tab.unwrap_or(MemoryTab::Overview));
    tokio::time::sleep(Duration::from_millis(300)).await;
    match scene {
        "browser-open" => controller.click_memory(2, false),
        "browser-select" | "browser-delete" => {
            controller.start_selecting_memories();
            controller.click_memory(1, false);
            controller.click_memory(3, true);
            if scene == "browser-delete" {
                controller.ask_to_delete_selected_memories();
            }
        }
        "browser-form" => controller.edit_memory(2),
        "sessions" => controller.open_memory_session("session-1").await,
        "sessions-search" => {
            controller.search_memory_sessions("token");
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        "graph-explore" => controller.explore_memory(1).await,
        "recipes-open" => controller.open_recipe("rec-1").await,
        "recipes-preview" => controller.run_recipe_action("rec-1", Action::Preview),
        "recipes-share" => controller.run_recipe_action("rec-1", Action::ShareWithProjects),
        "settings-expert" => controller.toggle_expert_memory_config(),
        "settings-purge" => controller.start_maintenance(Maintenance::Purge),
        _ => {}
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
}
