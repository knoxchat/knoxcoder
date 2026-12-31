// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use indexmap::IndexSet;
use knox_util::i18n::Language;

use super::*;
use crate::memory::browse::{ExportFormat, FormKind, PinFilter, SortBy};
use crate::memory::settings::{EXPERT, Field, PRODUCT, Shown};
use crate::state::memory::*;
use crate::text::Text;

fn row(id: i64, title: &str) -> Value {
    json!({ "id": id, "title": title, "content": format!("about {title}"), "category": "fact", "created_at": format!("2026-09-{:02}T00:00:00.000Z", 28 - id.min(27)) })
}

/// The Memory page on the tab Memories, with three memories.
async fn page() -> (Arc<Window>, Arc<Controller>) {
    let window = Window::new("file:///w");
    window.reply("getMemoryViewUiState", json!({ "activeTabId": "memories" }));
    window.reply("brain/searchMemories", json!([row(1, "one"), row(2, "two"), row(3, "three")]));
    let view = window.open(Some(Route::Memory)).await;
    window.forget_sent();
    (window, view)
}

fn field(key: &str) -> &'static Field {
    let product: &'static [Field] = PRODUCT.fields;
    product.iter().chain(EXPERT.iter().flat_map(|group| group.fields)).find(|field| field.key == key).unwrap()
}

impl Controller {
    fn memory<T>(&self, read: impl FnOnce(&MemoryState) -> T) -> T {
        self.store.read(|state| read(&state.memory))
    }

    fn memory_ids(&self) -> Vec<i64> {
        self.memory(|memory| memory.browser.visible().iter().map(|row| row.id).collect())
    }

    fn select_memories(&self, ids: &[i64]) {
        self.store.update(|state| state.memory.browser.selection = Some(ids.iter().copied().collect()));
    }

    fn memory_notice(&self) -> Option<Text> {
        self.memory(|memory| memory.browser.notice.clone())
    }

    fn memory_error(&self) -> Option<Text> {
        self.memory(|memory| memory.browser.error.clone())
    }

    fn memory_result(&self) -> (bool, String) {
        self.memory(|memory| memory.settings.result.clone().map(|result| (result.is_error, result.text)).unwrap())
    }
}

/// KN-376, NP-24
#[tokio::test(start_paused = true)]
async fn the_page_opens_on_its_last_tab_and_loads_all() {
    let window = Window::new("file:///w");
    window.reply("getMemoryViewUiState", json!({ "activeTabId": "graph" }));
    window.reply("brain/dashboard", json!({ "stats": { "total_semantic": 4, "total_entities": 3 }, "lastInject": { "items": [{ "id": 7, "kind": "semantic", "reason": "lexical: jwt" }] } }));
    window.reply("brain/getEffectiveContext", json!({ "c_addr": 80 }));
    window.reply("brain/getEbbinghausStats", json!({ "review_due_count": 1 }));
    window.reply("brain/getReviewDue", json!({ "items": [{ "title": "JWT" }], "count": 1 }));
    window.reply("brain/graphStats", json!({ "total_entities": 9, "total_edges": 2 }));
    window.reply("brain/listEntities", json!({ "entities": [{ "id": 1, "name": "Auth" }], "total": 1 }));
    window.reply("brain/getConfig", json!({ "config": { "memory_mode": "full", "retrieval_top_k": 7 } }));
    let view = window.open(Some(Route::Memory)).await;
    view.memory(|memory| {
        assert_eq!(memory.tab, Some(MemoryTab::Graph));
        assert!(!memory.is_loading && !memory.overview.is_loading && !memory.browser.is_loading && !memory.graph.is_loading);
        let overview = &memory.overview;
        assert!(overview.dashboard.is_some() && overview.context.is_some() && overview.retention.is_some() && overview.cycle.is_none());
        assert_eq!((overview.reviews.len(), memory.last_inject.len()), (1, 1));
        assert_eq!((memory.graph.entities.len(), memory.mode.as_str()), (1, "full"));
        assert_eq!(memory.browser.error, Some(Text::key("memoryLoadError")));
        assert_eq!(memory.sessions.error, Some(Text::key("memorySessionHistoryLoadError")));
    });
    assert_eq!(window.sent("brain/getMetricsTrend"), [json!({ "hours": 24.0 })]);
    assert_eq!(window.sent("brain/getConfig").len(), 1);
    view.load_memory_graph(false).await;
    let totals = view.memory(|memory| memory.overview.dashboard.clone().unwrap().stats.unwrap());
    assert_eq!((totals.total_entities, totals.total_edges, totals.total_semantic), (9, 2, 4), "the graph's own count is the newest");
    wait(5000).await;
    assert_eq!(view.memory_error(), None);

    window.forget_sent();
    view.show_memory_tab(MemoryTab::Sessions);
    settle().await;
    assert_eq!(window.sent("saveMemoryViewUiState"), [json!({ "state": { "activeTabId": "sessions" } })]);
    assert_eq!((window.sent("brain/listSessions").len(), window.sent("brain/dashboard").len()), (1, 0));
}

#[tokio::test(start_paused = true)]
async fn a_page_without_a_saved_tab_opens_the_overview() {
    let window = Window::new("file:///w");
    let view = window.open(Some(Route::Memory)).await;
    assert_eq!(view.memory(|memory| memory.tab), Some(MemoryTab::Overview));
}

/// M-01: news of the memory loads the visible tab only, once for a burst, and never under the user's hands.
#[tokio::test(start_paused = true)]
async fn news_refresh_the_visible_tab() {
    let (window, view) = page().await;
    let refreshed = async |name| {
        window.forget_sent();
        window.send(&UiEvent::MemoryChanged);
        wait(300).await;
        window.send(&UiEvent::MemoryChanged);
        window.send(&UiEvent::MemoryEvent { kind: "memory:recalled".into(), timestamp: String::new(), data: Default::default() });
        wait(300).await;
        assert_eq!(window.sent(name).len(), 0);
        wait(300).await;
        window.sent(name).len()
    };
    assert_eq!(refreshed("brain/searchMemories").await, 1);
    assert_eq!(refreshed("brain/dashboard").await, 0);
    view.start_selecting_memories();
    assert_eq!(refreshed("brain/searchMemories").await, 0);
    view.stop_selecting_memories();
    view.show_memory_tab(MemoryTab::Overview);
    settle().await;
    assert_eq!(refreshed("brain/dashboard").await, 1);
    view.show_memory_tab(MemoryTab::Settings);
    settle().await;
    assert_eq!(refreshed("brain/getConfig").await, 0);
}

#[tokio::test(start_paused = true)]
async fn memories_come_in_pages() {
    let window = Window::new("file:///w");
    window.reply_with("brain/searchMemories", |_, request| {
        let (offset, limit) = (request["offset"].as_i64().unwrap(), request["limit"].as_i64().unwrap());
        // The last row of the first page moved to the second one.
        Ok((offset.max(1)..=(offset + limit).min(70)).map(|id| row(id, "m")).collect())
    });
    let view = window.open(Some(Route::Memory)).await;
    let loaded = || view.memory(|memory| (memory.browser.memories.len(), memory.browser.has_more));
    assert_eq!(loaded(), (50, true));
    view.load_memories(true).await;
    assert_eq!(loaded(), (70, false));
    let page = |request: &Value| (request["limit"].clone(), request["offset"].clone());
    assert_eq!(window.sent("brain/searchMemories").iter().map(page).collect::<Vec<_>>(), [(json!(51), json!(0)), (json!(51), json!(50))]);

    window.forget_sent();
    view.search_memories(" m ");
    wait(300).await;
    settle().await;
    view.load_memories(true).await;
    let sent = window.sent("brain/searchMemories");
    assert_eq!(sent.iter().map(page).collect::<Vec<_>>(), [(json!(51), json!(0)), (json!(101), json!(0))], "a search begins at its best match");
    assert_eq!(sent[0]["query"], "m");
    assert_eq!(loaded(), (70, false));
}

#[tokio::test(start_paused = true)]
async fn searches_and_filters_ask_again() {
    let (window, view) = page().await;
    view.start_selecting_memories();
    view.click_memory(1, false);
    view.search_memories("tw");
    assert_eq!(view.memory_ids(), [2], "at once, in what is loaded");
    assert_eq!(view.memory(|memory| memory.browser.selection.clone()), Some(IndexSet::new()));
    wait(200).await;
    view.search_memories("two");
    wait(299).await;
    assert_eq!(window.sent("brain/searchMemories").len(), 0);
    wait(2).await;
    assert_eq!(window.sent("brain/searchMemories").len(), 1);
    assert_eq!(view.memory_ids(), [1, 2, 3], "the core found them");
    view.search_memories("");
    settle().await;
    assert_eq!(window.sent("brain/searchMemories").len(), 2);

    window.forget_sent();
    view.filter_memories(|filter| filter.sort = SortBy::Accessed);
    settle().await;
    assert_eq!(window.sent("brain/searchMemories").len(), 0);
    view.filter_memories(|filter| {
        (filter.tier, filter.pinned, filter.category) = (Some(knox_types::protocol::brain::MemoryTier::Hot), PinFilter::Pinned, Some("fact".into()))
    });
    settle().await;
    let sent = &window.sent("brain/searchMemories")[0];
    assert_eq!((&sent["tier"], &sent["pinned"], &sent["category"]), (&json!("hot"), &json!(true), &json!("fact")));
}

/// M-01
#[tokio::test(start_paused = true)]
async fn selecting() {
    let (_, view) = page().await;
    view.click_memory(2, false);
    assert_eq!(view.memory(|memory| memory.browser.expanded), Some(2));
    view.click_memory(2, false);
    assert_eq!(view.memory(|memory| memory.browser.expanded), None);

    view.start_selecting_memories();
    view.click_memory(1, false);
    let selected = || view.memory(|memory| memory.browser.selected());
    assert_eq!(selected(), Selected::Some);
    view.click_memory(3, true);
    assert_eq!(selected(), Selected::All);
    view.toggle_all_memories();
    assert_eq!(selected(), Selected::None);
    view.toggle_all_memories();
    assert_eq!(selected(), Selected::All);
    view.ask_to_delete_selected_memories();
    view.stop_selecting_memories();
    assert_eq!(selected(), Selected::All, "the question is open");
    view.cancel_memory_deletion();
    view.stop_selecting_memories();
    assert_eq!(view.memory(|memory| memory.browser.selection.clone()), None);
}

/// M-02, M-03
#[tokio::test(start_paused = true)]
async fn deleting_asks_first() {
    let (window, view) = page().await;
    window.reply("brain/deleteMemories", json!({ "deleted": 1, "failed": 1 }));
    window.reply("brain/deleteMemory", json!({ "success": true }));
    view.select_memories(&[1, 2]);
    view.ask_to_delete_selected_memories();
    assert_eq!(view.memory(|memory| memory.browser.deleting.clone()), Some(Deletion { ids: vec![1, 2], is_bulk: true }));
    assert!(window.sent("brain/deleteMemories").is_empty());
    view.delete_memories().await;
    assert_eq!((view.memory_ids(), view.memory(|memory| memory.browser.selection.clone())), (vec![3], None));
    let error = view.memory_error().unwrap();
    assert!(error.show(Language::English).contains("1 memories could not be forgotten"));

    view.ask_to_delete_memory(3);
    view.delete_memories().await;
    assert_eq!(window.sent("brain/deleteMemory"), [json!({ "id": 3 })]);
    assert_eq!((view.memory_ids(), view.memory_error()), (vec![], None));
    view.delete_memories().await;
    assert_eq!(window.sent("brain/deleteMemory").len(), 1, "nothing was asked");
}

#[tokio::test(start_paused = true)]
async fn archiving_and_pinning() {
    let (window, view) = page().await;
    window.reply("brain/pinMemory", json!({ "success": false }));
    view.pin_memory(3, true).await;
    assert_eq!((view.memory_error(), view.memory(|memory| memory.browser.memories[2].pinned)), (Some(Text::key("memoryPinFailed")), false));
    window.reply("brain/pinMemories", json!({ "updated": 2 }));
    view.select_memories(&[1, 3]);
    view.pin_selected_memories(true).await;
    assert_eq!((view.memory_error(), view.memory_notice()), (None, Some(Text::key("memoryBulkPinned"))));
    assert_eq!(view.memory(|memory| memory.browser.memories.iter().map(|row| row.pinned).collect::<Vec<_>>()), [true, false, true]);

    window.reply("brain/archiveMemory", json!({ "success": true }));
    view.archive_memory(1).await;
    assert_eq!((view.memory_ids(), view.memory_notice()), (vec![2, 3], Some(Text::key("memoryArchived"))));
    assert_eq!(view.memory(|memory| memory.browser.selection.clone()), Some(IndexSet::from([3])));
    window.reply("brain/archiveMemories", json!({ "archived": 0, "failed": 1 }));
    view.archive_selected_memories().await;
    assert_eq!(view.memory_error(), Some(Text::with("memoryBulkArchivePartialFail", &[("count", &1)])));
    wait(4001).await;
    assert!(view.memory_notice().is_none() && view.memory_error().is_some());
    wait(1000).await;
    assert_eq!(view.memory_error(), None);
}

/// T2
#[tokio::test(start_paused = true)]
async fn writing_a_memory() {
    let (window, view) = page().await;
    window.reply("brain/store", json!({ "id": 42 }));
    *locked(&window.chat_session) = Some("chat".into());
    view.create_memory();
    view.save_memory_form().await;
    assert_eq!(view.memory_error(), Some(Text::key("memoryCreateFailed")));
    view.change_memory_form(|form| {
        (form.category, form.title, form.content) = ("preference".into(), " always use bun ".into(), "always use bun for installs".into())
    });
    view.save_memory_form().await;
    assert_eq!(
        window.sent("brain/store")[0],
        json!({ "category": "preference", "title": "always use bun", "content": "always use bun for installs", "importance": 0.85, "sessionId": "chat" })
    );
    view.memory(|memory| {
        assert_eq!((memory.form.as_ref(), memory.browser.memories[0].id, memory.browser.memories[0].category.as_deref()), (None, 42, Some("preference")));
        assert_eq!((&memory.browser.notice, &memory.browser.error), (&Some(Text::key("memoryCreated")), &None));
    });

    view.edit_memory(2);
    assert_eq!(view.memory(|memory| memory.form.as_ref().map(|form| (form.kind, form.title.clone()))), Some((FormKind::Edit { id: 2 }, "two".into())));
    view.change_memory_form(|form| form.title = "zwei".into());
    window.reply("brain/updateMemory", json!({ "success": false }));
    view.save_memory_form().await;
    assert_eq!((view.memory_error(), view.memory(|memory| memory.form.is_some())), (Some(Text::key("memoryUpdateFailed")), true));
    window.reply("brain/updateMemory", json!({ "success": true }));
    view.save_memory_form().await;
    assert_eq!((view.memory_notice(), view.memory(|memory| memory.form.is_none())), (Some(Text::key("memoryUpdated")), true));
    assert!(view.memory(|memory| memory.browser.memories.iter().any(|row| row.id == 2 && row.title == "zwei")));

    window.reply("brain/mismatchMemory", json!({ "success": true }));
    view.mismatch_memory(2).await;
    assert_eq!(view.memory_notice(), Some(Text::key("memoryMismatched")));
    view.edit_memory(3);
    view.close_memory_form();
    assert!(view.memory(|memory| memory.form.is_none()));
}

/// T2: Remember, in the chat.
#[tokio::test(start_paused = true)]
async fn remembering_the_draft() {
    let window = Window::new("file:///w");
    window.reply("brain/store", json!({ "id": 1 }));
    let view = window.chat().await;
    view.type_text("never commit secrets");
    view.remember("");
    assert_eq!(
        view.memory(|memory| memory.form.as_ref().map(|form| (form.kind, form.title.clone()))),
        Some((FormKind::Remember, "never commit secrets".into()))
    );
    view.save_memory_form().await;
    assert_eq!((window.sent("brain/store")[0]["category"].as_str(), view.memory_notice()), (Some("fact"), Some(Text::key("memoryCreated"))));
    assert_eq!(view.store.read(|state| state.composer.doc.to_text()), "never commit secrets");
}

/// M-03
#[tokio::test(start_paused = true)]
async fn copying_the_selection() {
    let (window, view) = page().await;
    view.copy_selected_memories(ExportFormat::Json);
    assert!(locked(&window.copied).is_empty());
    view.select_memories(&[1, 3]);
    view.copy_selected_memories(ExportFormat::Json);
    view.copy_selected_memories(ExportFormat::Markdown);
    let copied = locked(&window.copied).clone();
    assert_eq!(serde_json::from_str::<Value>(&copied[0]).unwrap()["count"], 2);
    assert!(copied[1].starts_with("# Memories export (2)"));
    assert_eq!(view.memory_notice(), Some(Text::with("memoryExportSelectedCopied", &[("count", &2)])));
}

/// KN-315, T9
#[tokio::test(start_paused = true)]
async fn sessions() {
    let (window, view) = page().await;
    window.reply("brain/listSessions", json!([{ "id": "s1", "title": "Ship", "message_count": 3 }, { "id": "s2", "title": "Fix" }]));
    window.reply_with("brain/getSessionHistory", |_, request| {
        anyhow::ensure!(request["sessionId"] == "s1", "gone");
        Ok(json!({ "episodic": [{ "role": "user", "content": "hi" }], "message_count": 1 }))
    });
    window
        .reply("brain/searchBacklogs", json!({ "result": { "semantic": [{ "id": 9, "title": "cookie", "content": "httpOnly", "source_session_id": "s1" }] } }));
    view.load_memory_sessions().await;
    view.open_memory_session("s1").await;
    let history = || view.memory(|memory| memory.sessions.history.as_ref().map(|history| history.episodic.len()));
    assert_eq!((view.memory(|memory| memory.sessions.list.len()), history()), (2, Some(1)));
    view.open_memory_session("s2").await;
    assert_eq!((history(), view.memory(|memory| memory.sessions.error.clone())), (None, Some(Text::key("memorySessionHistoryLoadError"))));

    view.search_memory_sessions("c");
    wait(400).await;
    assert!(window.sent("brain/searchBacklogs").is_empty());
    view.search_memory_sessions(" cookie");
    assert!(view.memory(|memory| memory.sessions.is_searching));
    wait(351).await;
    let sent = window.sent("brain/searchBacklogs");
    assert_eq!((&sent[0]["query"], &sent[0]["limit"], &sent[0]["workspaceDir"]), (&json!("cookie"), &json!(30), &json!("file:///w")));
    assert_eq!(view.memory(|memory| (memory.sessions.matches[0].title.clone(), memory.sessions.is_searching)), (Some("cookie".into()), false));
    view.search_memory_sessions("c");
    assert!(view.memory(|memory| memory.sessions.matches.is_empty()));

    window.reply("brain/useSessionAsContext", json!({ "ok": false }));
    view.use_memory_session("s1").await;
    assert_eq!(view.memory(|memory| memory.sessions.error.clone()), Some(Text::key("memorySessionUseAsContextFailed")));
    window.reply("brain/useSessionAsContext", json!({ "ok": true, "pinned": 2 }));
    view.use_memory_session("s1").await;
    assert_eq!(view.memory(|memory| (memory.sessions.error.clone(), memory.notice.clone())), (None, Some(Text::key("memorySessionUsedAsContext"))));

    window.reply("history/delete", json!(null));
    window.reply("history/list", json!([]));
    window.reply("brain/listSessions", json!([{ "id": "s1", "title": "Ship" }]));
    view.delete_memory_session("s2").await;
    assert_eq!(window.sent("history/delete")[0]["id"], "s2");
    assert_eq!(view.memory(|memory| (memory.sessions.list.len(), memory.sessions.selected.clone())), (1, None));
}

/// KN-311, M-04
#[tokio::test(start_paused = true)]
async fn the_graph() {
    let (window, view) = page().await;
    let entity = |id: i64| json!({ "id": id, "name": format!("e{id}"), "entity_type": "concept" });
    window.reply("brain/graphStats", json!({ "total_entities": 3, "total_edges": 1, "max_depth": 2 }));
    window.reply_with("brain/listEntities", move |_, request| {
        let ids = if request["offset"] == 0 { 1..3 } else { 2..4 };
        Ok(json!({ "entities": ids.map(entity).collect::<Vec<_>>(), "total": 3 }))
    });
    view.load_memory_graph(false).await;
    let loaded = || view.memory(|memory| (memory.graph.entities.iter().map(|entity| entity.id).collect::<Vec<_>>(), memory.graph.has_more));
    assert_eq!(loaded(), (vec![1, 2], true));
    view.load_memory_graph(true).await;
    assert_eq!(loaded(), (vec![1, 2, 3], false));

    window.reply("brain/exploreGraph", json!({ "result": { "center": entity(1), "entities": [entity(1), entity(2)], "entity_depths": { "1": 0, "2": 1 } } }));
    view.explore_memory(1).await;
    assert_eq!(window.sent("brain/exploreGraph"), [json!({ "entityId": 1, "depth": 2 })]);
    let center = || view.memory(|memory| memory.graph.explored.as_ref().and_then(|found| found.center.as_ref()).map(|center| center.id));
    window.reply_with("brain/exploreGraph", |_, _| anyhow::bail!("gone"));
    view.explore_memory(2).await;
    assert_eq!((center(), view.memory(|memory| memory.graph.exploring)), (Some(1), None));
    view.close_explored_memory();
    assert_eq!(center(), None);

    window.reply_with("brain/listEntities", |_, _| anyhow::bail!("boom"));
    window.forget_sent();
    view.search_memory_graph("auth");
    wait(301).await;
    assert_eq!(window.sent("brain/searchEntities")[0]["query"], "auth");
    assert!(view.memory(|memory| memory.graph.error.is_some() && memory.graph.entities.len() == 3));
    window.reply("brain/searchEntities", json!([entity(8)]));
    view.filter_memory_graph(Some("concept"));
    settle().await;
    assert_eq!((loaded(), view.memory(|memory| memory.graph.error.clone())), ((vec![8], false), None));
    assert_eq!(window.sent("brain/listEntities").last().unwrap()["entityType"], "concept");
}

/// M-06, T9
#[tokio::test(start_paused = true)]
async fn settings_are_saved() {
    let (window, view) = page().await;
    window.reply("brain/updateConfig", json!({ "success": true }));
    window.reply("brain/getConfig", json!({ "config": { "eta_utility": 0.9, "retrieval_top_k": 40 } }));
    view.load_memory_config().await;
    let shown = |key: &str| view.memory(|memory| field(key).shown(memory.settings.config.as_ref().unwrap()));
    view.set_memory_config(field("retrieval_top_k"), &Shown::Text("2".into()));
    settle().await;
    assert_eq!((window.sent("brain/updateConfig").len(), shown("retrieval_top_k")), (0, Shown::Text("40".into())));
    view.set_memory_config(field("retrieval_top_k"), &Shown::Text("30".into()));
    settle().await;
    assert_eq!(window.sent("brain/updateConfig"), [json!({ "key": "retrieval_top_k", "value": "30" })]);
    let saved = || view.memory(|memory| memory.settings.saved.clone());
    assert_eq!((saved().as_deref(), shown("retrieval_top_k")), (Some("retrieval_top_k"), Shown::Text("30".into())));
    wait(2000).await;
    assert_eq!(saved(), None);

    view.reset_expert_memory_config();
    settle().await;
    assert_eq!((shown("eta_utility"), shown("retrieval_top_k")), (Shown::Text("0.5".into()), Shown::Text("30".into())), "only the expert settings");
    assert!(window.sent("brain/updateConfig").len() > 40);

    window.reply("knox/memoryBrainSettingsSet", json!({ "enabled": false, "workspaceEnabled": true }));
    let brain = || view.memory(|memory| (memory.settings.brain.enabled, memory.settings.brain.workspace_enabled));
    assert_eq!(brain(), (true, true));
    view.set_memory_brain_settings(Some(false), None).await;
    assert_eq!((brain(), window.sent("knox/memoryBrainSettingsSet")), ((false, true), vec![json!({ "enabled": false })]));
    window.reply_with("knox/memoryBrainSettingsSet", |_, _| anyhow::bail!("offline"));
    view.set_memory_brain_settings(None, Some(false)).await;
    assert_eq!(brain(), (false, true));
}

/// KN-314, M-05
#[tokio::test(start_paused = true)]
async fn maintenance() {
    let (window, view) = page().await;
    window.reply("brain/consolidate", json!({ "result": { "promoted": 1 } }));
    window.reply("brain/heal", json!([]));
    window.reply("brain/optimize", json!("Freed 2 MB"));
    view.consolidate_memory().await;
    assert_eq!(view.memory(|memory| (memory.notice.clone(), memory.overview.is_consolidating)), (Some(Text::key("memoryConsolidateResult")), false));

    window.forget_sent();
    view.start_maintenance(Maintenance::Consolidate);
    settle().await;
    assert!(window.sent("brain/consolidate").is_empty());
    view.answer_maintenance(true);
    settle().await;
    assert_eq!(view.memory_result(), (false, "Consolidation complete: 1 promoted".into()));
    assert_eq!((window.sent("brain/dashboard").len(), window.sent("brain/searchMemories").len()), (1, 1));
    wait(5000).await;
    assert_eq!(view.memory(|memory| memory.settings.result.clone()), None);
    window.reply("brain/consolidate", json!({ "result": {} }));
    view.start_maintenance(Maintenance::Consolidate);
    view.answer_maintenance(true);
    settle().await;
    assert_eq!(view.memory_result().1, view.text("memoryConsolidateNoChanges"));

    view.start_maintenance(Maintenance::Purge);
    view.answer_maintenance(false);
    settle().await;
    assert!(window.sent("brain/heal").is_empty());
    view.start_maintenance(Maintenance::Purge);
    view.answer_maintenance(true);
    settle().await;
    assert_eq!((window.sent("brain/heal"), view.memory_result()), (vec![json!({ "action": "prune_expired" })], (false, view.text("memoryActionSuccess"))));
    view.start_maintenance(Maintenance::Optimize);
    settle().await;
    assert_eq!(view.memory_result(), (false, "Freed 2 MB".into()));
    window.reply_with("brain/heal", |_, _| anyhow::bail!("locked"));
    view.start_maintenance(Maintenance::Heal);
    settle().await;
    assert_eq!((view.memory_result(), view.memory(|memory| memory.settings.running)), ((true, view.text("memoryActionFailed")), None));
}

/// KN-314
#[tokio::test(start_paused = true)]
async fn backups() {
    let (window, view) = page().await;
    window.reply("brain/export", json!({ "data": "x".repeat(1536), "filePath": "/tmp/knox-fixture/brain.json", "encrypted": true }));
    view.set_memory_passwords(|export, import| (*export, *import) = (" secret ".into(), "  ".into()));
    view.export_memory().await;
    assert_eq!((window.sent("brain/export"), locked(&window.copied).len()), (vec![json!({ "password": "secret" })], 1));
    let expected = format!("{} (1.5 KB) → /tmp/knox-fixture/brain.json · {}", view.text("memoryExportSuccess"), view.text("memoryExportEncrypted"));
    assert_eq!((view.memory_result(), view.memory(|memory| memory.settings.export_password.clone())), ((false, expected), String::new()));

    let refused = async |data: &str| {
        view.import_memory(data.into()).await;
        view.memory_result()
    };
    assert_eq!(refused("not json").await, (true, view.text("memoryImportInvalidFile")));
    assert_eq!(refused("{}").await, (true, view.text("memoryImportInvalidFile")));
    assert_eq!(refused(r#"{"version":"knox-brain-encrypted-v1"}"#).await, (true, view.text("memoryImportPasswordRequired")));
    assert!(window.sent("brain/import").is_empty());
    window.reply("brain/import", json!({ "result": "Import complete" }));
    view.import_memory(r#"{"version":"knox-brain-v1"}"#.into()).await;
    assert_eq!(view.memory_result(), (false, "Import complete".into()));
    assert!(!window.sent("brain/searchMemories").is_empty(), "all of it is loaded again");
    wait(7999).await;
    assert!(view.memory(|memory| memory.settings.result.is_some()));
    wait(2).await;
    assert!(view.memory(|memory| memory.settings.result.is_none()));
}
