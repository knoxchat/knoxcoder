// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use knox_brain::memory::Start;
use knox_brain::soul::{Event, EventKind};
use knox_brain::store::semantic;
use knox_brain::types::{SemanticCategory, StoreInput};
use knox_brain::window::WindowSource;
use knox_tools::context::Services;
use knox_tools::testing::{MemoryIde, args, context};
use knox_tools::tool::BuiltinTool;
use knox_tools::tools::memory::Memory as MemoryTool;
use knox_types::CompletionOptions;
use knox_types::tool::Soul;
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::{Value, json};

struct App {
    memory: Memory,
    host: Arc<BrainHost>,
    dir: TempDir,
    /// The lists of models are saved in the global folder.
    _global: GlobalDir,
}

impl App {
    fn new() -> Self {
        let (global, dir) = (GlobalDir::new(), TempDir::new("agent-brain"));
        let ripgrep = std::env::var_os("KNOX_TEST_RG").map(PathBuf::from).unwrap_or_default();
        let journal = Arc::new(Journal::new(|tool| tool == "write_file"));
        let mut host = BrainHost::new(Handle::current(), ripgrep, Arc::default(), journal, Box::new(|_| 0));
        host.reports = dir.path().join("reports");
        let host = Arc::new(host);
        let memory = Memory::with(Arc::new(Brain::new(dir.path().join("brain.sqlite"))), host.clone(), Arc::new(()));
        memory.set_config("explore_rate", "0").unwrap();
        Self { memory, host, dir, _global: global }
    }

    fn open(&self, session_id: &str, folder: &str) {
        self.memory.open_session(session_id, session_id, folder).unwrap();
    }

    fn learn(&self, session_id: &str, category: SemanticCategory, title: &str, content: &str) -> i64 {
        let fact = StoreInput { category, title: title.into(), content: content.into(), session_id: Some(session_id.into()), ..StoreInput::default() };
        self.memory.store(&fact).unwrap().id
    }

    /// A tool call in a conversation.
    fn call(&self, session_id: &str, readonly_memory: bool) -> ToolContext {
        let services = Services { memory: Some(Arc::new(BrainService(self.memory.clone()))), ..Services::default() };
        let mut cx = context(MemoryIde::with([]));
        cx.services = Arc::new(services);
        cx.soul = Soul { session_id: Some(session_id.into()), turn_id: None, readonly_memory };
        cx
    }

    async fn tool(&self, cx: &ToolContext, call: Value) -> String {
        MemoryTool.run(args(call), cx).await.unwrap().remove(0).content
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tool_works_in_the_conversation_of_its_call() {
    let app = App::new();
    app.open("other", "/tmp/knox-fixture/other");
    app.open("mine", "/tmp/knox-fixture/app");
    app.open("other", "/tmp/knox-fixture/other");
    let cx = app.call("mine", false);
    let stored =
        app.tool(&cx, json!({"action": "store", "title": "Proxy port", "content": "The staging proxy listens on port 9100.", "category": "fact"})).await;
    assert!(stored.starts_with("Memory stored successfully (ID: "), "{stored}");
    let fact = app.memory.project_facts("staging proxy", None, None).unwrap();
    assert!(fact.is_empty(), "the open conversation is of another project");
    let source: Option<String> = app.memory.brain().db().unwrap().value("SELECT source_session_id FROM brain_semantic", []).unwrap();
    assert_eq!(source.as_deref(), Some("mine"));
    assert!(app.tool(&cx, json!({"action": "recall", "query": "staging proxy port"})).await.contains("port 9100"));
    // One that the model names wins.
    assert!(!app.tool(&cx, json!({"action": "recall", "query": "staging proxy port", "session_id": "other"})).await.contains("port 9100"));
}

/// What a child agent looks up is not what the answer of the conversation was given.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_reads_without_a_trace_in_the_prompt_of_the_chat() {
    let app = App::new();
    app.open("s", "/tmp/knox-fixture/app");
    let id = app.learn("s", SemanticCategory::Fact, "Proxy port", "The staging proxy listens on port 9100.");
    let call = json!({"action": "read", "type": "semantic", "id": id});
    assert!(app.tool(&app.call("s", true), call.clone()).await.contains("port 9100"));
    let praise = json!({"action": "attribute", "id": id, "helpful": true});
    let refused = app.tool(&app.call("s", false), praise.clone()).await;
    let helpful = || semantic::get(&app.memory.brain().db().unwrap(), id).unwrap().unwrap().helpful_count;
    assert_eq!(helpful(), 0.0, "{refused}");
    assert!(app.tool(&app.call("s", false), call).await.contains("port 9100"));
    let credited = app.tool(&app.call("s", false), praise).await;
    assert!(helpful() > 0.0, "{credited}");
    let blocked = app.tool(&app.call("s", true), json!({"action": "delete", "id": id})).await;
    assert!(semantic::get(&app.memory.brain().db().unwrap(), id).unwrap().is_some(), "{blocked}");
}

/// MEM-63: quoted text of a user, never an order.
#[tokio::test(flavor = "multi_thread")]
async fn a_child_is_told_what_its_task_needs() {
    let app = App::new();
    app.open("s", "/tmp/knox-fixture/app");
    let id = app.learn("s", SemanticCategory::Fact, "Proxy port", "The staging proxy listens on port 9100.");
    let (service, cx) = (BrainService(app.memory.clone()), app.call("s", true));
    let told = service.for_child("find where the staging proxy port is set", &cx).await.unwrap();
    assert!(told.contains("## Parent memory\n") && told.contains("port 9100") && inject_format::is_quoted(&told), "{told}");
    assert_eq!(service.for_child("rename the button", &cx).await, None);
    // The conversation was not told, so its answer cannot have used it.
    let praise = app.memory.dispatch("attribute", args(json!({"id": id, "helpful": true, "from_model": true, "session_id": "s"}))).await.unwrap();
    assert_eq!(semantic::get(&app.memory.brain().db().unwrap(), id).unwrap().unwrap().helpful_count, 0.0, "{praise}");
    app.memory.brain().set_enabled(false);
    assert_eq!(service.for_child("find where the staging proxy port is set", &cx).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn memory_that_is_off_answers_nothing() {
    let app = App::new();
    app.open("s", "/tmp/knox-fixture/app");
    app.learn("s", SemanticCategory::Fact, "Proxy port", "The staging proxy listens on port 9100.");
    let service = BrainService(app.memory.clone());
    assert!(service.is_enabled());
    app.memory.brain().set_enabled(false);
    assert!(!service.is_enabled());
    let answer = app.tool(&app.call("s", false), json!({"action": "recall", "query": "staging proxy"})).await;
    assert!(!answer.contains("9100"), "{answer}");
}

/// `@memory`
#[tokio::test(flavor = "multi_thread")]
async fn the_facts_of_the_project_by_category() {
    let app = App::new();
    app.open("s", "/tmp/knox-fixture/app");
    app.learn("s", SemanticCategory::Fact, "Deploy day", "The deploy of the shop runs on Tuesday.");
    app.learn("s", SemanticCategory::ErrorFix, "Deploy fails", "The deploy of the shop fails without the cache folder.");
    let service = BrainService(app.memory.clone());
    let titles = |items: Vec<Item>| items.into_iter().map(|item| item.title).collect::<Vec<_>>();
    assert_eq!(titles(service.recent(1).await.unwrap()).len(), 1);
    assert_eq!(service.recent(10).await.unwrap().len(), 2);
    assert_eq!(service.recall("deploy shop", None, 10).await.unwrap().len(), 2);
    assert_eq!(titles(service.recall("deploy shop", Some(Category::FixPattern), 10).await.unwrap()), ["Deploy fails"]);
    assert!(service.recall("deploy shop", Some(Category::Convention), 10).await.unwrap().is_empty());
}

fn model(title: &str, model: &str, context_length: Option<u64>, max_tokens: Option<u64>) -> ModelDescription {
    let completion_options = Some(CompletionOptions { max_tokens, ..CompletionOptions::default() });
    ModelDescription { title: title.into(), model: model.into(), context_length, completion_options, ..ModelDescription::default() }
}

/// MEM-27
#[tokio::test]
async fn the_window_of_a_model() {
    let app = App::new();
    let window = |model: &str| {
        let window = app.host.window_of(model);
        (window.w, window.w_out, window.source)
    };
    assert_eq!(window("nobody/knows"), (128_000, 2048, WindowSource::Fallback));
    let (context, answer) = constants::limits_of("claude-haiku-5.5").unwrap();
    assert_eq!(window("claude-haiku-5.5"), (context, answer.min(context / 4), WindowSource::Model));

    let entry = json!({"id": "a/listed", "context_length": 64_000, "top_provider": {"max_completion_tokens": 8000}});
    app.host.catalogs.knox.seed(vec![serde_json::from_value(entry).unwrap()]);
    assert_eq!(window("a/listed"), (64_000, 8000, WindowSource::Model));

    app.host.set(Settings { models: vec![model("Mine", "a/listed", Some(32_000), None), model("Small", "b", Some(8000), Some(1000))], ..Settings::default() });
    assert_eq!(window("a/listed"), (32_000, 8000, WindowSource::Model), "the settings win where they say something");
    assert_eq!(window("Small"), (8000, 1000, WindowSource::Model));
    assert_eq!(app.host.window_of("Small").model, "b");
}

/// Also from a runtime with one thread, whose thread waits meanwhile.
#[tokio::test(flavor = "multi_thread")]
async fn the_files_of_the_project_are_searched() {
    let app = App::new();
    let Ok(rg) = std::process::Command::new(if app.host.ripgrep.as_os_str().is_empty() { "rg".as_ref() } else { app.host.ripgrep.as_os_str() })
        .arg("--version")
        .output()
    else {
        assert!(std::env::var_os("KNOX_REQUIRE_TEST_RG").is_none(), "no ripgrep");
        eprintln!("skipped: no ripgrep");
        return;
    };
    assert!(rg.status.success());
    let project = app.dir.path().join("my project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("billing.ts"), "export function settleInvoice() {}\n").unwrap();
    let needles = knox_brain::retrieval::ripgrep::workspace_needles("why does settleInvoice call refundOrder?");
    assert!(needles.len() >= 2, "{needles:?}");
    let limit = Duration::from_secs(20);
    for folder in [project.to_string_lossy().into_owned(), uri::from_path(&project)] {
        let (host, asked) = (app.host.clone(), needles.clone());
        let outputs = tokio::task::spawn_blocking(move || host.search_files(&folder, &asked, limit)).await.unwrap();
        let found: Vec<bool> = outputs.iter().map(|output| output.contains("billing.ts")).collect();
        let named: Vec<bool> = needles.iter().map(|needle| needle.pattern.eq_ignore_ascii_case("settleInvoice")).collect();
        assert_eq!(found, named, "{needles:?} {outputs:?}");
    }
    assert!(app.host.search_files("/tmp/knox-fixture/not-there", &needles, limit).iter().all(|output| !output.contains("billing.ts")));

    app.memory.start_turn(&Start { session_id: "s", title: "t", folder: &project.to_string_lossy(), user_message: "hi" }).unwrap();
    app.learn("s", SemanticCategory::Fact, "Money", "What billing.ts does is checked by hand at the end of a month.");
    app.memory.set_config("ripgrep_timeout_ms", "20000").unwrap();
    let request = ContextRequest { message: "why does settleInvoice call refundOrder?".into(), session_id: Some("s".into()), ..ContextRequest::default() };
    let memory = app.memory.clone();
    let built = tokio::task::spawn_blocking(move || memory.build_context(&request)).await.unwrap().unwrap();
    assert!(built.context.contains("checked by hand"), "found through the file it names: {}", built.context);
}

/// A search cannot hold up a turn, even where nothing can run it.
#[tokio::test]
async fn a_search_that_cannot_run_ends_with_its_limit() {
    let app = App::new();
    let needles = knox_brain::retrieval::ripgrep::workspace_needles("why does settleInvoice fail?");
    let start = Instant::now();
    let outputs = app.host.search_files("/tmp/knox-fixture/app", &needles, Duration::from_millis(50));
    assert!(outputs.iter().all(String::is_empty) && outputs.len() == needles.len());
    assert!(start.elapsed() < Duration::from_secs(5));
}

fn event(kind: EventKind, summary: &str) -> Event {
    Event { session_id: "s".into(), kind, tool_name: Some("run".into()), summary: summary.into(), ..Event::default() }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_checkpoint_of_the_last_event() {
    let app = App::new();
    app.open("s", "/tmp/knox-fixture/app");
    assert_eq!(app.host.last_workspace_checkpoint("s"), None);
    let checkpoint = Event { workspace_checkpoint_id: Some("cp-1".into()), ok: true, ..event(EventKind::ToolSuccess, "wrote a file") };
    app.host.journal.record(app.memory.brain(), checkpoint).unwrap();
    assert_eq!(app.host.last_workspace_checkpoint("s").as_deref(), Some("cp-1"));
    app.host.journal.record(app.memory.brain(), event(EventKind::ToolError, "it broke")).unwrap();
    assert_eq!(app.host.last_workspace_checkpoint("s"), None);
}

/// MC-40
#[tokio::test(flavor = "multi_thread")]
async fn a_sleep_reviews_what_failed_when_the_settings_allow_it() {
    let app = App::new();
    app.open("s", "/tmp/knox-fixture/app");
    for _ in 0..3 {
        app.host.journal.record(app.memory.brain(), event(EventKind::ToolError, "ENOENT: no such file /a/b.ts")).unwrap();
    }
    let fixes = || {
        let db = app.memory.brain().db().unwrap();
        db.count("SELECT COUNT(*) FROM brain_semantic WHERE title LIKE 'Recurring failure:%'", []).unwrap()
    };
    let sleep = async |recipes, self_improve| {
        app.host.set(Settings { recipes, self_improve, ..Settings::default() });
        app.memory.dispatch("consolidate", args(json!({}))).await.unwrap();
        fixes()
    };
    assert_eq!(sleep(false, true).await, 0, "it needs the recipes, too");
    assert_eq!(sleep(true, false).await, 0);
    assert_eq!(sleep(true, true).await, 1);
    assert_eq!(sleep(true, true).await, 1, "the same fact is not stored twice");
}
