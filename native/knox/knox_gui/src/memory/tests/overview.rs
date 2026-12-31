// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use gpui::TestAppContext;
use knox_view::state::Route;
use knox_view::state::memory::MemoryTab;
use serde_json::{Value, json};

use super::{click_last, open, show};

fn dashboard() -> Value {
    json!({
        "stats": { "total_sessions": 2, "total_episodic": 3, "total_semantic": 4, "total_entities": 5, "total_edges": 6, "tier_counts": { "hot": 1, "warm": 1, "cold": 1 } },
        "health": { "status": "healthy" }, "healthScore": { "overall": 0.91, "grade": "A" },
        "lastInject": { "items": [{ "id": 7, "kind": "semantic", "title": "auth cookie", "reason": "lexical: jwt" }] },
    })
}

fn context() -> Value {
    let level = |id: &str, name: &str, tokens: u32, role: &str, lifetime: &str| json!({ "id": id, "name": name, "tokens": tokens, "role": role, "in_c_addr": role == "store", "lifetime": lifetime });
    json!({
        "c_addr": 80, "c_use": 12, "w": 4096, "rec_rolling": 0.85, "h_0_85": 365, "working_memory_budget": 100, "tier_tokens": { "hot": 50, "warm": 20, "cold": 10 },
        "memory_levels": [
            level("M1", "Sensory", 4, "buffer", "turn"), level("M2", "Working Memory", 4, "buffer", "call"),
            level("M3", "Session + tree", 20, "store", "session"), level("M4", "Semantic / episodic", 60, "store", "stored"),
        ],
    })
}

/// The tab that an own editor of the page starts with stays, and there is no composer.
#[gpui::test]
fn the_page_has_an_editor_of_its_own(cx: &mut TestAppContext) {
    let mut stage = open(cx, MemoryTab::Overview, []);
    stage.update(|state| state.navigate(Route::Chat.path(), false));
    assert!(stage.state(|state| state.route == Route::Memory));
    let tabs: Vec<_> = stage.nodes().into_iter().filter(|node| node.role == "Tab").map(|node| node.label).collect();
    assert_eq!(tabs, ["Overview", "Memories", "Sessions", "Graph", "Recipes", "Settings"]);
    assert!(!stage.nodes().iter().any(|node| node.role == "MultilineTextInput"));
}

#[gpui::test]
fn the_arrow_keys_go_through_the_tabs(cx: &mut TestAppContext) {
    let mut stage = open(cx, MemoryTab::Overview, []);
    stage.tab_to(|node| node.role == "Tab");
    stage.press("right");
    assert_eq!(stage.focused().expect("a tab").label, "Memories");
    assert_eq!(stage.state(|state| state.memory.tab), Some(MemoryTab::Memories));
    assert_eq!(stage.host.sent("saveMemoryViewUiState").pop().expect("the tab is kept")["state"]["activeTabId"], json!("memories"));
}

/// Nothing is drawn before the host said which tab was open last, so that the overview does not flash.
#[gpui::test]
fn the_page_waits_for_its_tab(cx: &mut TestAppContext) {
    let mut stage = open(cx, MemoryTab::Overview, []);
    stage.update(|state| state.memory.tab = None);
    assert!(!stage.shows("Overview"));
}

/// KN-376: the numbers of the overview, and the memories that the last answer got.
#[gpui::test]
fn the_overview_counts(cx: &mut TestAppContext) {
    let replies = [
        ("brain/dashboard", dashboard()),
        ("brain/getEffectiveContext", context()),
        ("brain/getEbbinghausStats", json!({ "config": { "lambda": 0.05 }, "review_due_count": 1, "avg_retention": 0.8 })),
    ];
    let mut stage = open(cx, MemoryTab::Overview, replies);
    stage.cx.simulate_resize(gpui::size(gpui::px(400.), gpui::px(3000.)));
    stage.settle();
    for text in
        ["80%", "C_addr", "C_use", "85.0%", "H_0.85", "365d", "Session + tree", "Working Memory", "Health Score: 91.0/100", "injected last turn · lexical: jwt"]
    {
        assert!(stage.shows(text), "{text}");
    }
    assert!(!stage.shows("λ") && !stage.shows("C_eff"));
}

/// Every card at once: a screen reader finds each part under an id of its own, else GPUI's tests panic.
#[gpui::test]
fn every_card_of_the_overview(cx: &mut TestAppContext) {
    let day = "2026-09-26T00:00:00Z";
    let full = json!({
        "stats": {
            "total_semantic": 4, "tier_counts": { "active": 1, "hot": 1, "warm": 1, "cold": 1, "frozen": 1 }, "category_counts": { "fact": 3, "decision": 1 },
            "entity_type_counts": { "file": 3, "fact": 1 }, "oldest_memory": day, "newest_memory": day, "db_size_bytes": 2048,
        },
        "health": { "status": "critical", "issues": ["full", "slow"], "recommendations": ["Optimize", "Heal"] },
        "graphStats": { "total_entities": 5, "total_edges": 6, "entity_types": { "file": 3 }, "channel_size": 5, "ppr_alpha": 0.15, "ppr_epsilon": 0.0001, "max_depth": 3 },
        "sessions": [{ "id": "s1", "title": "Ship", "message_count": 3 }, { "id": "s2", "title": "Ship", "message_count": 3 }],
        "consolidation": { "total_runs": 2, "last_run_at": day, "last_duration_ms": 5, "avg_duration_ms": 5, "last_sub_phases": { "replay": 1, "prune": 1 }, "cycle_history": [{ "timestamp": day, "duration_ms": 5, "promoted": 1 }] },
    });
    let snapshot = json!({ "avg_response_ms": 40, "success_rate": 0.97, "memory_count": 312, "c_addr": 80 });
    let review = |id: i64| json!({ "memory_id": id, "category": "fact", "title": "old", "current_retention": 0.4, "overdue": true });
    let replies = [
        ("brain/dashboard", full),
        ("brain/getEffectiveContext", context()),
        (
            "brain/getMetricsTrend",
            json!({ "snapshots": [snapshot, snapshot], "period_hours": 24, "avg_response_trend": "stable", "success_rate_trend": "stable", "growth_rate_trend": "growing", "addressable_memory_trend": "growing" }),
        ),
        ("brain/getPhaseStatus", json!({ "active_phase": "retrieval", "phase_counts": { "encoding": 2 }, "background_sleep_active": true })),
        ("brain/getReviewDue", json!({ "count": 2, "items": [review(1), review(2)] })),
        ("brain/getEbbinghausStats", json!({ "config": {}, "review_due_count": 2, "avg_retention": 0.8 })),
    ];
    let mut stage = open(cx, MemoryTab::Overview, replies);
    for width in [320., 400., 900.] {
        stage.cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(4000.)));
        stage.settle();
        for text in ["Heal", "slow", "growing", "8-Phase Memory Cycle", "replay", "Ship", "Frozen", "Recommendations"] {
            assert!(stage.shows(text), "{text} at {width}");
        }
    }
}

/// M-01, and what a failed consolidation says.
#[gpui::test]
fn the_overview_loads_and_consolidates(cx: &mut TestAppContext) {
    let mut stage = open(cx, MemoryTab::Overview, []);
    stage.update(|state| state.memory.overview.is_loading = true);
    assert!(stage.nodes().iter().any(|node| node.role == "Status"));
    stage.host.reply("brain/dashboard", dashboard());
    stage.update(|state| state.memory.overview.is_loading = false);
    show(&mut stage, MemoryTab::Overview);
    stage.click("Consolidate");
    assert_eq!(stage.host.sent("brain/consolidate").len(), 1);
    let notice = stage.nodes().into_iter().find(|node| node.role == "Alert").expect("a failure is an alert");
    click_last(&mut stage, "Close");
    assert!(!stage.shows(&notice.label));
}
