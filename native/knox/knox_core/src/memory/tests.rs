// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::Switches;
use super::pages::NO_BRAIN;
use crate::testing::{Setup, World, calls, in_turn, says, turn, until};
use anyhow::Result;
use knox_llm::testing::Reply;
use knox_types::protocol::Request;
use knox_types::protocol::core::*;
use knox_types::protocol::events::UiEvent;
use knox_types::protocol::turn::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const DEPLOY: &str = "Our deploy target is the staging cluster heron-seven and we always deploy with the script ship.sh.";

async fn remembering(switches: Switches) -> World {
    World::new(Setup { memory: Some(switches), ..Default::default() }, &["fake"], in_turn([says("Noted.")])).await
}

fn store(title: &str, content: &str) -> BrainStoreMemory {
    BrainStoreMemory { category: "decision".into(), title: title.into(), content: content.into(), importance: Some(0.9), ..Default::default() }
}

impl World {
    async fn try_ask<R: Request>(&self, request: R) -> Result<R::Response> {
        self.core.messenger.request(request).await
    }

    fn is_brain_there(&self) -> bool {
        self.memory.as_ref().unwrap().brain().path().exists()
    }

    async fn says(&self, session: &str, user: &str, assistant: &str) {
        self.ask(StartTurn { session_id: session.into(), title: "Deploy".into(), user_message: user.into(), ..Default::default() }).await;
        let turn = FinishTurn {
            session_id: session.into(),
            title: "Deploy".into(),
            user_message: user.into(),
            assistant_message: assistant.into(),
            ..Default::default()
        };
        self.ask(turn).await;
        self.core.endings.close();
        self.core.endings.wait().await;
    }

    /// How often the UI heard that the memories changed.
    fn changes(&self) -> usize {
        self.events.lock().unwrap().iter().filter(|event| matches!(event, UiEvent::MemoryChanged)).count()
    }
}

#[tokio::test]
async fn the_pages_show_what_is_stored() {
    let world = remembering(Switches::default()).await;
    world.says("s1", DEPLOY, "I will use ship.sh in src/deploy/ship.sh for heron-seven.").await;
    let id = world.ask(store("Queue", "The queue of jobs is Redis, not Kafka.")).await.id;
    let other = world.ask(store("Colors", "Buttons are teal.")).await.id;
    assert!(id > 0 && other > id);

    let sessions = world.ask(BrainListSessions::default()).await;
    assert_eq!((sessions[0].id.as_str(), sessions[0].message_count), ("s1", Some(2)));
    let history = world.ask(BrainGetSessionHistory { session_id: "s1".into(), ..Default::default() }).await;
    let said: Vec<_> = history.episodic.iter().map(|turn| turn.role.as_deref().unwrap()).collect();
    assert_eq!(said, ["user", "assistant"]);
    assert_eq!(history.session.unwrap().title, "Deploy");
    let found = world.ask(BrainSearchBacklogs { query: "heron-seven".into(), ..Default::default() }).await.result;
    assert_eq!(found.episodic.len(), 2);
    assert!(world.ask(BrainSummarizeSession { session_id: "s1".into() }).await.contains("heron-seven"));

    let event = BrainRecordSoulEvent { session_id: "s1".into(), kind: "tool_success".into(), recipe_id: Some("r1".into()), ..Default::default() };
    assert!(world.ask(event).await.id > 0);
    let last = world.ask(BrainGetLastSoulEvent { session_id: "s1".into() }).await.unwrap();
    assert_eq!((&last["kind"], &last["metadata"]["recipeId"]), (&json!("tool_success"), &json!("r1")));
    assert_eq!(world.ask(BrainGetLastSoulEvent { session_id: "other".into() }).await, None);

    assert!(world.ask(BrainPinMemory { id }).await.success);
    let titles = |rows: Vec<knox_types::protocol::brain::MemoryRow>| rows.into_iter().map(|row| (row.title, row.pinned)).collect::<Vec<_>>();
    let all = titles(world.ask(BrainSearchMemories { category: Some("decision".into()), ..Default::default() }).await);
    assert!(all.contains(&("Queue".into(), true)) && all.contains(&("Colors".into(), false)), "{all:?}");
    let pinned = |pinned: bool, query: Option<&str>| BrainSearchMemories { pinned: Some(pinned), query: query.map(Into::into), ..Default::default() };
    assert_eq!(titles(world.ask(pinned(true, None)).await), [("Queue".to_string(), true)]);
    assert!(!titles(world.ask(pinned(false, Some("*"))).await).iter().any(|(title, _)| title == "Queue"));
    assert_eq!(titles(world.ask(pinned(true, Some("redis queue"))).await), [("Queue".to_string(), true)]);
    assert_eq!(world.ask(BrainSearchMemories { limit: Some(1), offset: Some(1), ..Default::default() }).await.len(), 1);
    let recalled = world.ask(BrainRecall { query: "redis queue".into(), ..Default::default() }).await.result;
    assert_eq!(recalled["semantic"][0]["title"], "Queue");
    assert!(recalled["episodic"].is_array() && recalled["associations"].is_array());

    let update = BrainUpdateMemory { id: other, category: "preference".into(), title: "Colors".into(), content: "Buttons are blue.".into(), keywords: None };
    assert!(world.ask(update).await.success);
    let blue = world.ask(BrainSearchMemories { category: Some("preference".into()), ..Default::default() }).await;
    assert!(blue.iter().any(|row| row.content == "Buttons are blue."));

    let totals = world.ask(BrainStats {}).await;
    assert!(totals.total_sessions == 1 && totals.total_semantic >= 2 && totals.total_entities > 0 && totals.db_size_bytes > 0, "{totals:?}");
    let entities = world.ask(BrainListEntities::default()).await;
    assert_eq!(entities.total as u64, totals.total_entities);
    let entity = &entities.entities[0];
    let named = world.ask(BrainSearchEntities { query: entity.name.clone(), ..Default::default() }).await;
    assert!(named.iter().any(|found| found.id == entity.id));
    let around = world.ask(BrainExploreGraph { entity_id: entity.id, depth: None }).await.result.unwrap();
    assert_eq!(around.center.unwrap().id, entity.id);
    assert_eq!(world.ask(BrainGraphStats {}).await.total_entities, totals.total_entities);

    let dashboard = world.ask(BrainDashboardGet {}).await;
    assert_eq!(dashboard.stats.unwrap().total_semantic, totals.total_semantic);
    assert!(dashboard.health.is_some() && dashboard.health_score.is_some() && dashboard.consolidation.is_some() && dashboard.graph_stats.is_some());
    assert_eq!(dashboard.sessions.unwrap().len(), 1);
    assert_eq!(world.ask(BrainGetMetricsTrend::default()).await.period_hours, Some(24.0));
    assert!(world.ask(BrainGetEffectiveContext {}).await.c_addr > 0.0);
    world.ask(BrainGetPhaseStatus {}).await;
    world.ask(BrainGetReviewDue::default()).await;
    assert!(!world.ask(BrainGetEbbinghausStats {}).await.config.is_empty());
    let audit = world.ask(BrainGetAuditLog::default()).await.entries;
    assert!(audit.iter().any(|entry| entry.action == "tag:added" && entry.details.is_object()), "{audit:?}");

    let config = world.ask(BrainGetConfig {}).await.config;
    assert!(config.contains_key("memory_build_timeout_ms"));
    assert!(world.ask(BrainUpdateConfig { key: "memory_build_timeout_ms".into(), value: "4321".into() }).await.success);
    assert_eq!(world.ask(StartTurn { session_id: "s1".into(), user_message: "And now?".into(), ..Default::default() }).await.memory_build_timeout_ms, 4321);

    let checkpoint = world.ask(BrainCreateCheckpoint { label: "before".into() }).await;
    let checkpoint_id = checkpoint["id"].as_i64().unwrap();
    assert_eq!(world.ask(BrainListCheckpoints::default()).await[0]["label"], "before");
    world.ask(store("Later", "The cache is Memcached.")).await;
    world.ask(BrainRollbackCheckpoint { checkpoint_id }).await;
    let back = world.ask(BrainSearchMemories::default()).await;
    assert!(back.iter().any(|row| row.title == "Colors") && !back.iter().any(|row| row.title == "Later"));
    assert!(world.ask(BrainDeleteCheckpoint { checkpoint_id }).await.success);

    let ids: Vec<i64> = back.iter().map(|row| row.id).collect();
    let many = world.ask(BrainPinMemories { ids: [ids.as_slice(), &[987_654]].concat() }).await;
    assert_eq!((many.updated as usize, many.failed), (ids.len(), 1));
    assert_eq!(world.ask(BrainUnpinMemories { ids: ids.clone() }).await.updated as usize, ids.len());
    assert!(world.ask(BrainArchiveMemory { id: ids[0] }).await.success);
    assert_eq!(world.ask(BrainArchiveMemories { ids: ids[1..].to_vec() }).await.failed, 0);
    let deleted = world.ask(BrainDeleteMemories { ids: vec![ids[0], 987_654] }).await;
    assert_eq!((deleted.deleted, deleted.failed), (1, 1));

    assert!(world.ask(BrainConsolidate {}).await.result.is_some());
    assert!(!world.ask(BrainOptimize {}).await.is_empty());
    let healed = world.ask(BrainHeal { action: Some("vacuum".into()) }).await;
    assert_eq!((healed.len(), healed[0].action.as_str(), healed[0].success), (1, "vacuum", true));
    assert!(world.try_ask(BrainHeal { action: Some("pray".into()) }).await.is_err());
    world.ask(BrainHeal::default()).await;
    let result = world.ask(BrainDispatch { action: "stats".into(), args: Default::default() }).await.result;
    assert_ne!(result, NO_BRAIN);
}

#[tokio::test]
async fn the_memories_of_the_project() {
    let world = remembering(Switches::default()).await;
    let create = MemoryCreate {
        category: "project-fact".into(),
        title: "Port".into(),
        content: "The service listens on 8081.".into(),
        source: "test".into(),
        ..Default::default()
    };
    let id = world.ask(create).await.id;
    assert_eq!(
        (&world.ask(MemoryList {}).await.items[0]["title"], &world.ask(MemoryList {}).await.items[0]["category"]),
        (&json!("Port"), &json!("project-fact"))
    );
    world.says("s1", DEPLOY, "Noted.").await;
    let search = |category: Option<&str>| MemorySearch { query: "ship.sh".into(), category: category.map(Into::into), limit: None };
    assert!(world.ask(search(None)).await.items[0].to_string().contains("ship.sh"));
    assert_eq!(world.ask(search(Some("fix-pattern"))).await.items, Vec::<Value>::new());
    world.ask(MemoryCleanup {}).await;
    assert!(world.ask(MemoryDelete { id }).await.success);
    assert!(!world.ask(MemoryDelete { id }).await.success);
    let stored = MemoryAutoStore { task_description: "Move the port".into(), files_modified: vec!["src/port.rs".into()], session_summary: None };
    assert!(world.ask(stored).await.success);
    assert!(world.ask(MemoryList {}).await.items.iter().any(|item| item.to_string().contains("src/port.rs")));
    let said = "We decided to use PostgreSQL for the orders because we need transactions.";
    let turn = MemoryPostTurn { session_id: "s1".into(), user_message: said.into(), assistant_message: "Noted.".into(), ..Default::default() };
    let stored = world.ask(turn).await;
    assert!(stored.success && stored.stored > Some(0), "{stored:?}");
}

/// As `isMemoryWriteMessage` decided in 2.x.
#[tokio::test]
async fn the_ui_hears_of_changes_and_not_of_reads() {
    let world = remembering(Switches::default()).await;
    let id = world.ask(store("Queue", "The queue of jobs is Redis.")).await.id;
    assert_eq!(world.changes(), 1);
    world.ask(BrainSearchMemories { query: Some("queue".into()), ..Default::default() }).await;
    world.ask(BrainDashboardGet {}).await;
    world.ask(BrainStats {}).await;
    world.ask(BrainListSessions::default()).await;
    world.ask(BrainGetConfig {}).await;
    assert_eq!(world.changes(), 1);
    world.ask(BrainPinMemory { id }).await;
    assert_eq!(world.changes(), 2);
    // A pinned memory stays.
    assert!(!world.ask(BrainDeleteMemory { id }).await.success);
    assert_eq!(world.changes(), 2);
    world.ask(BrainUnpinMemory { id }).await;
    world.ask(BrainArchiveMemory { id }).await;
    world.ask(BrainDeleteMemory { id }).await;
    assert_eq!(world.changes(), 5);
}

#[tokio::test]
async fn a_tool_of_the_agent_changes_the_memories() {
    let args = json!({ "action": "store", "category": "decision", "title": "Queue", "content": "The queue of jobs is Redis." });
    let setup = Setup { memory: Some(Switches::default()), ..Default::default() };
    let world = World::new(setup, &["fake"], in_turn([calls("c1", "builtin_memory", args), says("Kept.")])).await;
    world.start(turn("Remember that")).await.unwrap().unwrap();
    assert_eq!(world.ask(BrainSearchMemories::default()).await[0].title, "Queue");
    assert!(world.changes() > 0);
}

#[tokio::test]
async fn memory_that_is_off_is_neither_read_nor_written() {
    for switches in [Switches { enabled: false, ..Default::default() }, Switches { workspace_enabled: false, ..Default::default() }] {
        let world = remembering(switches).await;
        world.says("s1", DEPLOY, "Noted.").await;
        world.start(turn("Where do we deploy to?")).await.unwrap().unwrap();
        assert_eq!(world.ask(store("Queue", "Redis")).await.id, 0);
        assert_eq!(world.ask(BrainSearchMemories::default()).await, []);
        assert_eq!(world.ask(BrainStats {}).await, Default::default());
        assert_eq!(world.ask(BrainDashboardGet {}).await, Default::default());
        assert_eq!(world.ask(BrainConsolidate {}).await, Default::default());
        assert_eq!(world.ask(BrainDispatch { action: "stats".into(), args: Default::default() }).await.result, NO_BRAIN);
        let event = BrainRecordSoulEvent { session_id: "s1".into(), kind: "tool_success".into(), ..Default::default() };
        assert_eq!(world.ask(event).await.id, 0);
        let built = world.ask(MemoryBuildContext { message: "deploy".into(), ..Default::default() }).await;
        assert_eq!((built.context, built.items), (None, Some(Vec::new())));
        let refused = [
            world.try_ask(BrainExport::default()).await.unwrap_err(),
            world.try_ask(BrainWipe {}).await.unwrap_err(),
            world.try_ask(BrainImport { data: Some("{}".into()), ..Default::default() }).await.unwrap_err(),
            world.try_ask(BrainSummarizeSession { session_id: "s1".into() }).await.unwrap_err(),
            world.try_ask(BrainCreateCheckpoint { label: "x".into() }).await.unwrap_err(),
            world.try_ask(BrainOptimize {}).await.unwrap_err(),
            world.try_ask(BrainRunPipeline { mode: "pre_turn".into(), ..Default::default() }).await.unwrap_err(),
            world.try_ask(BrainLlmExtractEntities { text: "a".into(), session_id: None }).await.unwrap_err(),
        ];
        for error in refused {
            assert_eq!(error.to_string(), NO_BRAIN);
        }
        world.core.end().await;
        assert!(!world.is_brain_there());
        assert!(world.requests("fake").iter().all(|body| !body.to_string().contains("heron-seven")));
    }
}

#[tokio::test]
async fn the_switches_count_from_one_call_to_the_next() {
    let world = remembering(Switches::default()).await;
    let memory = world.memory.clone().unwrap();
    world.ask(store("Queue", "The queue of jobs is Redis.")).await;
    memory.change_switches(|switches| switches.workspace_enabled = false);
    assert_eq!(world.ask(BrainSearchMemories::default()).await, []);
    assert_eq!(world.ask(store("Colors", "Teal")).await.id, 0);
    memory.change_switches(|switches| switches.workspace_enabled = true);
    let titles: Vec<_> = world.ask(BrainSearchMemories::default()).await.into_iter().map(|row| row.title).collect();
    assert_eq!(titles, ["Queue"]);
    memory.change_switches(|switches| switches.max_bytes = Some(12_345_678.0));
    assert_eq!(memory.brain().config().max_bytes, 12_345_678.0);
}

/// The memory that a request of the model has.
fn prompt(body: &Value) -> String {
    let messages = body["messages"].as_array().unwrap();
    messages.iter().map(|message| message["content"].as_str().map_or_else(|| message["content"].to_string(), Into::into)).collect::<Vec<_>>().join("\n")
}

#[tokio::test]
async fn a_backup_brings_everything_back() {
    let world = remembering(Switches::default()).await;
    world.ask(store("Queue", "The queue of jobs is Redis.")).await;
    let plain = world.ask(BrainExport::default()).await;
    let sealed = world.ask(BrainExport { password: Some(" heron ".into()) }).await;
    assert_eq!((plain.encrypted, sealed.encrypted), (Some(false), Some(true)));
    assert!(plain.data.contains("Redis") && !sealed.data.contains("Redis"));
    let file = plain.file_path.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), plain.data);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
    }

    let backup = world.ask(BrainWipe {}).await.backup.unwrap();
    assert!(std::path::Path::new(&backup).exists());
    assert_eq!(world.ask(BrainSearchMemories::default()).await, []);
    let import = |data: Option<&str>, file: Option<&str>, password: Option<&str>| BrainImport {
        data: data.map(Into::into),
        file_path: file.map(Into::into),
        password: password.map(Into::into),
    };
    let error = |error: anyhow::Error| format!("{error:#}");
    assert_eq!(error(world.try_ask(import(None, None, None)).await.unwrap_err()), "brain/import requires filePath or data");
    assert_eq!(error(world.try_ask(import(Some("{}"), None, None)).await.unwrap_err()), "Invalid export file: missing version field");
    assert!(world.try_ask(import(Some(&sealed.data), None, Some("wrong"))).await.is_err());
    assert!(world.try_ask(import(Some(&sealed.data), None, None)).await.is_err());
    let done = world.ask(import(Some(&sealed.data), None, Some("heron"))).await.result;
    assert!(done.starts_with("Import complete: ") && done.contains("semantic: 1"), "{done}");
    assert_eq!(world.ask(BrainSearchMemories::default()).await[0].content, "The queue of jobs is Redis.");
    // The same file again adds nothing.
    world.ask(import(None, Some(&file), None)).await;
    assert_eq!(world.ask(BrainSearchMemories::default()).await.len(), 1);
}

#[tokio::test]
async fn a_wipe_counts_for_the_other_windows() {
    let world = remembering(Switches::default()).await;
    let other = {
        let models = knox_llm::Models::default();
        super::WindowMemory::new(super::MemoryParts {
            runtime: tokio::runtime::Handle::current(),
            ripgrep: Default::default(),
            catalogs: models.catalogs.clone(),
            blob_size: Box::new(|_| 0),
            switches: Switches::default(),
        })
    };
    let new = |title: &str| knox_brain::types::StoreInput { title: title.into(), content: format!("{title} is Redis."), ..Default::default() };
    other.memory.store(&new("Queue")).unwrap();
    assert_eq!(world.ask(BrainSearchMemories::default()).await.len(), 1);
    world.ask(BrainWipe {}).await;
    assert_eq!(world.ask(BrainSearchMemories::default()).await, []);
    other.memory.store(&new("Cache")).unwrap();
    assert_eq!(world.ask(BrainSearchMemories::default()).await[0].title, "Cache");
}

#[tokio::test]
async fn what_was_said_is_in_the_next_chat() {
    let world = remembering(Switches::default()).await;
    world.says("s1", DEPLOY, "Noted.").await;
    let built = world.ask(MemoryBuildContext { message: "Where do we deploy to?".into(), session_id: Some("s2".into()), ..Default::default() }).await;
    let context = built.context.unwrap();
    assert!(context.contains("deploy with the script ship.sh"), "{context}");
    assert!(!built.items.unwrap().is_empty());
    let last = world.ask(BrainLastInject {}).await.unwrap();
    assert_eq!(last.session_id.as_deref(), Some("s2"));
    assert!(!last.items.is_empty());
}

#[tokio::test]
async fn an_autonomous_run_uses_and_feeds_the_memory() {
    let files = BTreeMap::from([("notes.txt".to_string(), "nothing".to_string())]);
    let replies = [calls("c1", "builtin_read_file", json!({ "filepath": "notes.txt" })), says("The deploy went to heron-seven. GOAL_COMPLETE")];
    let world = World::new(Setup { memory: Some(Switches::default()), files, ..Default::default() }, &["fake"], in_turn(replies)).await;
    world.says("s1", "Hello", "Hi").await;
    world.ask(store("Deploy", DEPLOY)).await;
    let run = BrainRunAutonomousLoop {
        session_id: "s1".into(),
        goal: "Deploy the service to our staging cluster".into(),
        max_iterations: Some(1),
        permission_mode: Some(knox_types::PermissionMode::FullAuto),
        ..Default::default()
    };
    let outcome = world.ask(run).await;
    assert_eq!((outcome.iterations, outcome.cancelled), (1, false), "{outcome:?}");
    assert!(outcome.final_result.contains("heron-seven"));
    let asked = world.requests("fake");
    assert!(prompt(&asked[0]).contains("ship.sh"), "{:#}", asked[0]["messages"]);
    let kinds: Vec<String> = {
        let events = world.events.lock().unwrap();
        events.iter().filter_map(|event| if let UiEvent::MemoryEvent { kind, .. } = event { Some(kind.clone()) } else { None }).collect()
    };
    assert!(kinds.iter().any(|kind| kind.starts_with("autonomous:")), "{kinds:?}");
    assert_eq!(world.ask(BrainGetAutonomousLoopStatus { session_id: "s1".into() }).await, None);
    assert!(!world.ask(BrainCancelAutonomousLoop { session_id: "s1".into() }).await);
    let said = world.ask(BrainGetSessionHistory { session_id: "s1".into(), ..Default::default() }).await;
    assert!(said.episodic.iter().any(|turn| turn.content.contains("tool=builtin_read_file ok=true files=notes.txt")), "{said:?}");
}

/// `auto` in a folder that says nothing: Jev reads the goal, and no turn of the chat came before.
#[tokio::test]
async fn jev_picks_the_profile_of_an_autonomous_run() {
    let config = "agent:\n  profile: auto\njev:\n  enabled: true\n  apiKey: k\n";
    let setup = Setup { memory: Some(Switches::default()), config: config.into(), has_jev: true, ..Default::default() };
    let world = World::new(setup, &["fake"], |model, _, _| match model {
        "fake" => says("GOAL_COMPLETE"),
        _ => Reply::json(json!({ "answers": { "profile": { "type": "choice", "choice": "rust", "confidence": 0.9 } } })),
    })
    .await;
    world.ask(BrainRunAutonomousLoop { session_id: "s1".into(), goal: "Port the parser to Rust".into(), ..Default::default() }).await;
    let asked: Vec<Value> = world.server.all().iter().filter(|request| request.path == "/v1/systemone").map(|request| request.json()).collect();
    let about = asked.iter().find(|body| body.to_string().contains("workspace_hints")).expect("Jev was asked");
    assert!(about.to_string().contains("Port the parser to Rust"), "{about:#}");
}

#[tokio::test]
async fn closing_the_window_ends_a_run() {
    let hang = if cfg!(windows) { "echo x>begun& ping -n 30 127.0.0.1 >nul" } else { "echo x > begun; exec sleep 30" };
    let world = World::new(
        Setup { memory: Some(Switches::default()), ..Default::default() },
        &["fake"],
        in_turn([calls("c1", "builtin_run_terminal_command", json!({ "command": hang }))]),
    )
    .await;
    let run = BrainRunAutonomousLoop {
        session_id: "s1".into(),
        goal: "Wait".into(),
        permission_mode: Some(knox_types::PermissionMode::FullAuto),
        ..Default::default()
    };
    let messenger = world.core.messenger.clone();
    let running = tokio::spawn(async move { messenger.request(run).await });
    let memory = world.memory.clone().unwrap();
    until(|| world.read("begun").filter(|text| text.ends_with('\n'))).await;
    assert!(memory.runs.status("s1").is_some());
    let start = std::time::Instant::now();
    world.core.end().await;
    assert!(start.elapsed().as_secs() < 10);
    assert!(running.await.unwrap().is_ok_and(|outcome| outcome.cancelled));
    assert!(memory.runs.status("s1").is_none());
}

#[tokio::test]
async fn what_was_answered_is_kept_when_the_window_closes() {
    let world = remembering(Switches::default()).await;
    world.ask(StartTurn { session_id: "s1".into(), user_message: DEPLOY.into(), ..Default::default() }).await;
    world.ask(FinishTurn { session_id: "s1".into(), user_message: DEPLOY.into(), assistant_message: "Noted.".into(), ..Default::default() }).await;
    world.core.end().await;
    let said = world.ask(BrainGetSessionHistory { session_id: "s1".into(), ..Default::default() }).await;
    assert_eq!(said.episodic.iter().map(|turn| turn.content.as_str()).collect::<Vec<_>>(), [DEPLOY, "Noted."]);
    assert!(!said.semantic.is_empty());
}
