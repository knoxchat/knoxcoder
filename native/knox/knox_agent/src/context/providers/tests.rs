// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Compares with what the providers of 2.x gave for the same workspace and the same answers of servers.

use super::*;
use crate::context::testing::{Replies, World, WorldIde, context, repository, services, strings, world_in};
use crate::context::web::Reach;
use crate::context::{ContextServices, ProjectMemory, requests};
use crate::testing::{ScriptedLlm, fixture, grammars};
use anyhow::Result;
use async_trait::async_trait;
use knox_brain::project_memory::{Category, Item};
use knox_tools::context::WebSearch;
use knox_types::{ContextSubmenuItem, Unsupported};
use knox_util::testing::TempDir;
use serde_json::{Value, json};
use std::sync::Mutex;

fn provider(name: &str, params: &Value) -> Arc<dyn ContextProvider> {
    let builtin = BUILTINS.iter().find(|builtin| builtin.title == name).unwrap();
    (builtin.make)(&Params::from(Some(params)))
}

fn json<T: serde::Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap()
}

/// The memories of the fixture.
#[derive(Default)]
struct Memories(Mutex<Vec<String>>);

impl Memories {
    fn items(category: Option<Category>) -> Vec<Item> {
        let item = |id, category, title: &str, content: String, source: &str, relevance_score| Item {
            id,
            category,
            title: title.into(),
            content,
            source: source.into(),
            relevance_score,
            keywords: String::new(),
            retrieval_count: 0,
            created_at: String::new(),
            last_accessed_at: None,
            expires_at: None,
        };
        let mut items = vec![
            item(3, Category::Convention, "Naming", "Use snake case. ".repeat(10), "session-1", 0.876),
            item(9, Category::UserNote, "Tabs", "Four spaces".into(), "brain", 0.125),
        ];
        items.retain(|item| category.is_none_or(|category| category == item.category));
        items
    }
}

#[async_trait]
impl ProjectMemory for Memories {
    async fn recent(&self, limit: usize) -> Result<Vec<Item>> {
        self.0.lock().unwrap().push(format!("list {limit}"));
        Ok(Self::items(None))
    }
    async fn recall(&self, query: &str, category: Option<Category>, limit: usize) -> Result<Vec<Item>> {
        self.0.lock().unwrap().push(format!("recall {}", json!([query, category.map(|category| category.to_string()), limit])));
        Ok(Self::items(category))
    }
}

struct SearchEngine(Mutex<Vec<String>>);

#[async_trait]
impl WebSearch for SearchEngine {
    async fn search(&self, query: &str, count: usize) -> Result<Vec<ContextItem>> {
        self.0.lock().unwrap().push(format!("{query} {count}"));
        Ok(vec![ContextItem::new("n", "d", "c")])
    }
}

/// One request to a provider with everything it may touch.
struct Run {
    ide: Arc<WorldIde>,
    replies: Arc<Replies>,
    memories: Arc<Memories>,
    cx: ProviderContext,
}

impl Run {
    fn new(case: &Value) -> Self {
        let (ide, replies, memories) = (World::named(case["world"].as_str().unwrap()).ide(), Replies::of(&case["replies"]), Arc::<Memories>::default());
        let services = ContextServices { web: replies.clone(), memory: Some(memories.clone()), ..services() };
        Self { cx: context(ide.clone(), services), ide, replies, memories }
    }

    /// The outcome in the shape of the fixture, whose requests have only some of the headers.
    fn check(&self, expected: &Value, outcome: Result<Value>, what: &str) {
        match outcome {
            Ok(value) => assert_eq!(value, expected["ok"], "{what}"),
            Err(error) => assert_eq!(error.to_string(), expected["error"], "{what}"),
        }
        let mut calls = self.ide.0.log();
        calls.extend(self.memories.0.lock().unwrap().iter().cloned());
        assert_eq!(calls, strings(&expected["calls"]), "{what}");

        let asked = self.replies.asked.lock().unwrap();
        let requests = expected["requests"].as_array().unwrap();
        assert_eq!(asked.len(), requests.len(), "{what}");
        for ((request, _), expected) in asked.iter().zip(requests) {
            assert_eq!((json!(request.url), json!(request.body)), (expected["url"].clone(), expected["body"].clone()), "{what}");
            for (name, value) in expected["headers"].as_object().unwrap() {
                let found: Vec<&String> = request.headers.iter().filter(|(other, _)| other.eq_ignore_ascii_case(name)).map(|(_, value)| value).collect();
                assert_eq!(found, [value.as_str().unwrap()], "{what} {name}");
            }
            assert!(!request.url.contains("SECRET") && !request.body.as_deref().unwrap_or_default().contains("SECRET"), "{what}");
        }
    }
}

#[tokio::test]
async fn items_are_those_of_2_x() {
    let mut compared = 0;
    for case in fixture::<Value>("context_providers.json")["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let provider = provider(name, &case["params"]);
        assert_eq!(json(provider.description()), case["description"], "{name}");
        // These have their own tests: they talk to a server, or to a service that 2.x reached in another way.
        if ["postgres", "database", "web", "clipboard"].contains(&name) {
            continue;
        }
        for query in case["queries"].as_array().unwrap() {
            let mut expected = query.clone();
            if name == "google"
                && let Some(content) = expected["ok"][0]["content"].as_str().map(|content| content.replace("undefined\n", ""))
            {
                expected["ok"][0]["content"] = content.into();
            }
            let (run, text) = (Run::new(case), query["query"].as_str().unwrap());
            let outcome = provider.items(text, &run.cx).await.map(json);
            run.check(&expected, outcome, &format!("@{name} {} {text}", case["params"]));
            compared += 1;
        }
        if let Some(submenu) = case.get("submenu") {
            let run = Run::new(case);
            let outcome = provider.submenu(&run.cx).await.map(json);
            run.check(submenu, outcome, &format!("the menu of @{name}"));
            compared += 1;
        }
    }
    assert!(compared > 45, "{compared}");
}

#[test]
fn descriptions_are_those_of_2_x() {
    let expected = &fixture::<Value>("context_providers.json")["descriptions"]["providers"];
    let all: Vec<_> = BUILTINS.iter().map(|builtin| (builtin.make)(&Params::default())).collect();
    assert_eq!(json(descriptions(&all)), *expected);
    for (builtin, provider) in BUILTINS.iter().zip(&all) {
        assert_eq!(builtin.title, provider.description().title);
    }
}

#[test]
fn a_config_has_the_defaults_and_its_own() {
    let entry = |provider: &str, params: Value| ContextEntry { provider: provider.into(), params: Some(params) };
    let titles = |providers: &[Arc<dyn ContextProvider>]| providers.iter().map(|provider| provider.description().title).collect::<Vec<_>>();
    let mut errors = Vec::new();
    let defaults = ["file", "diff", "problems", "repo-map", "terminal", "memory", "recipe"];
    assert_eq!(titles(&of_config(&[], &mut errors)), defaults);
    assert!(errors.is_empty());

    let entries = [
        entry("os", json!(null)),
        entry("http", json!({ "url": "http://a", "title": "docs" })),
        entry("diff", json!({ "includeUnstaged": false })),
        entry("web", json!({})),
        entry("http", json!({ "url": "http://b", "title": "docs", "displayTitle": "Second" })),
        entry("outline", json!({ "key": "SECRET" })),
        entry("google", json!({ "serperApiKey": "" })),
        entry("discord", json!({})),
        entry("postgres", json!({ "host": "h", "password": "SECRET" })),
        entry("database", json!({ "connections": [] })),
        entry("issue", json!(null)),
        entry("http", json!({})),
    ];
    let mut config = KnoxConfig { context: entries.to_vec(), ..KnoxConfig::default() };
    add_to_config(&mut config, &mut errors);
    let providers = config.settings.context_providers;
    let described: Vec<_> = providers.iter().map(|provider| (provider.title.as_str(), provider.category.as_deref().unwrap())).collect();
    let own = [("os", "core"), ("docs", "core"), ("web", "integration")];
    assert_eq!(described, defaults.map(|title| (title, "core")).into_iter().chain(own).collect::<Vec<_>>());
    assert_eq!(providers[8].display_title, "Second");
    let skipped = |name: &str, reason: &str| format!("Integration context provider \"{name}\" skipped: requires {reason}");
    let messages: Vec<String> = errors.iter().map(|error| error.message.clone()).collect();
    assert_eq!(
        messages,
        [
            "Unknown context provider outline".to_string(),
            skipped("google", "serperApiKey"),
            skipped("discord", "discordKey"),
            skipped("postgres", "host and database"),
            skipped("database", "connections[]"),
            skipped("issue", "githubToken"),
            skipped("http", "url"),
        ]
    );
    assert!(errors.iter().all(|error| !error.fatal));
}

#[tokio::test]
async fn own_settings_of_a_default_count() {
    let entries = [ContextEntry { provider: "diff".into(), params: Some(json!({ "includeUnstaged": false })) }];
    let providers = of_config(&entries, &mut Vec::new());
    let cx = context(World::named("app").ide(), services());
    assert!(!providers[1].items("", &cx).await.unwrap()[0].content.contains("UNSTAGED"));
}

#[tokio::test]
async fn keys_stay_in_their_requests() {
    let id = r#"{"owner":"o/../x","repo":"r","issue_number":12}"#;
    for (name, params, query, reach) in [
        ("google", json!({ "serperApiKey": "SECRET" }), "x", Reach::Public),
        ("discord", json!({ "discordKey": "SECRET", "guildId": "../77" }), "x", Reach::Public),
        ("issue", json!({ "githubToken": "SECRET", "repos": [{ "owner": "o", "repo": "r" }] }), id, Reach::Public),
        ("issue", json!({ "githubToken": "SECRET", "domain": "git.example.com", "repos": [{ "owner": "o", "repo": "r" }] }), id, Reach::Configured),
        ("http", json!({ "url": "http://localhost:1/x", "headers": { "Authorization": "SECRET", "content-type": "text/x" } }), "x", Reach::Configured),
    ] {
        let provider = provider(name, &params);
        for status in [401, 500, 299] {
            let ide = World::named("app").ide();
            // Not JSON, and it repeats what it was sent.
            let replies = Replies::new([(status, "SECRET".to_string()), (status, "SECRET".to_string())]);
            let cx = context(ide.clone(), ContextServices { web: replies.clone(), ..services() });
            assert!(requests::context_items(&[Arc::clone(&provider)], name, query, &cx).await.is_empty());
            let submenu = provider.submenu(&cx).await;
            let shown = format!("{:?} {:?}", ide.0.log(), submenu.map_err(|error| format!("{error:?}")));
            assert!(shown.contains("toast") && !shown.contains("SECRET"), "{shown}");
            for (request, reached) in replies.asked.lock().unwrap().iter() {
                assert_eq!(*reached, reach, "{name}");
                assert!(!request.url.contains("/../") && !request.url.contains("SECRET"), "{}", request.url);
                assert!(request.headers.iter().any(|(_, value)| value.contains("SECRET")));
                assert!(request.headers.iter().filter(|(name, _)| name.eq_ignore_ascii_case("content-type")).count() <= 1);
            }
        }
    }
}

#[tokio::test]
async fn issues_of_an_enterprise_server_are_asked_there() {
    let replies = Replies::new([(200, "[]".to_string())]);
    let cx = context(World::named("app").ide(), ContextServices { web: replies.clone(), ..services() });
    let params = json!({ "githubToken": "x", "domain": "git.example.com", "repos": [{ "owner": "o", "repo": "r", "type": "all" }] });
    provider("issue", &params).submenu(&cx).await.unwrap();
    assert_eq!(replies.asked.lock().unwrap()[0].0.url, "https://git.example.com/api/v3/repos/o/r/issues?state=all");
}

#[tokio::test]
async fn greptile_is_asked_about_the_repository() {
    let dir = repository();
    let source = json!({ "filepath": "src\\a/b.rs", "linestart": 1, "lineend": 4, "summary": "It parses" });
    let answers = [(200, json!({ "sources": [source] }).to_string()), (500, "SECRET".into())];
    let replies = Replies::new(answers);
    let cx = context(world_in(&dir).ide(), ContextServices { web: replies.clone(), ..services() });
    let greptile = provider("greptile", &json!({ "GreptileToken": "SECRET-a", "GithubToken": "SECRET-b" }));
    assert_eq!(greptile.items("why", &cx).await.unwrap_err().to_string(), "Unable to determine remote type");

    let add = ["remote", "add", "origin", "git@github.com:o/r.git"];
    assert!(std::process::Command::new("git").args(add).current_dir(dir.path()).status().unwrap().success());
    let items = greptile.items("why", &cx).await.unwrap();
    assert_eq!(items, [ContextItem::new("b.rs", "src\\a/b.rs", "File: src\\a/b.rs\nLines: 1-4\n\nIt parses")]);
    assert_eq!(greptile.items("why", &cx).await.unwrap_err().to_string(), "Error fetching context items from Greptile");
    let asked = replies.asked.lock().unwrap();
    assert_eq!(
        asked[0].0.body.as_deref().unwrap(),
        r#"{"messages":[{"id":"<string>","content":"why","role":"user"}],"repositories":[{"remote":"github","branch":"feature/x","repository":"o/r"}],"sessionId":"default-session","stream":false,"genius":true}"#
    );
}

#[tokio::test]
async fn hidden_files_are_not_attached_by_themselves() {
    let range = json!({ "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 0 } });
    let problem = |file: &str| json!({ "filepath": file, "range": range, "message": "m" });
    let world = World::named("app")
        .with("openFiles", json!(["private/keys.ts", "src/lib/log.ts"]))
        .with("problems", json!([problem("private/keys.ts"), problem("src/lib/log.ts")]))
        .with("current", json!("private/keys.ts"));
    let cx = context(world.ide(), services());
    let items = async |name, query| provider(name, &json!({})).items(query, &cx).await.unwrap();
    assert_eq!(items("open", "").await.iter().map(|item| item.name.as_str()).collect::<Vec<_>>(), ["log.ts"]);
    assert_eq!(items("problems", "").await.iter().map(|item| item.name.as_str()).collect::<Vec<_>>(), ["Warning in log.ts"]);
    assert!(items("currentFile", "non-mention-usage").await.is_empty());
    // The user asks for it.
    assert_eq!(items("currentFile", "").await.len(), 1);
}

#[tokio::test]
async fn a_folder_is_listed_up_to_a_limit() {
    let files: serde_json::Map<String, Value> = (0..600).map(|i| (format!("many/{i:03}.ts"), json!(""))).collect();
    let cx = context(World::of_files(&Value::Object(files)).ide(), services());
    let items = provider("file", &json!({})).items(&cx.ide.workspace_dirs().await.unwrap()[0], &cx).await.unwrap();
    assert!(items[0].content.ends_with("```\n\n(truncated, showing first 500 entries)"));
    // The folder itself is one of them.
    assert!(items[0].content.contains("many/498.ts\n```") && !items[0].content.contains("many/499.ts"));
}

#[tokio::test]
async fn menus_of_files_and_folders() {
    let cx = context(World::named("app").ide(), services());
    let ids = |items: Vec<ContextSubmenuItem>| items.into_iter().map(|item| (item.description, item.icon.unwrap_or_default())).collect::<Vec<_>>();
    let files = ids(provider("file", &json!({})).submenu(&cx).await.unwrap());
    let has = |name: &str, icon: &str| files.contains(&(name.into(), icon.into()));
    assert!(has("README.md", "file") && has("view", "folder") && has("App.tsx", "file"), "{files:?}");
    assert!(!files.iter().any(|(name, _)| name == "node_modules" || name == ".git"), "{files:?}");
    let folders = provider("repo-map", &json!({})).submenu(&cx).await.unwrap();
    assert_eq!((folders[0].id.as_str(), folders[0].title.as_str(), &folders[0].icon), ("entire-codebase", "Entire Codebase", &None));
    assert!(folders.len() > 3 && folders[1..].iter().all(|item| item.icon.as_deref() == Some("folder") && !item.id.contains("node_modules")));
}

#[tokio::test]
async fn menus_without_a_workspace() {
    let cx = context(World::named("app").with("noWorkspace", json!(true)).ide(), services());
    assert!(provider("file", &json!({})).submenu(&cx).await.unwrap().is_empty());
    let folders = provider("repo-map", &json!({})).submenu(&cx).await.unwrap();
    assert_eq!(folders.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["entire-codebase"]);
}

#[tokio::test]
async fn the_repo_map_is_that_of_the_folder() {
    let Some(grammars) = grammars() else { return };
    let _home = knox_util::testing::GlobalDir::new();
    let mut cx = context(World::named("app").ide(), ContextServices { grammars, ..services() });
    let repo_map = provider("repo-map", &json!({}));
    assert!(repo_map.items("entire-codebase", &cx).await.is_err(), "it needs the size of the model");
    cx.llm = Some(Arc::new(ScriptedLlm::new([""])));
    let folder = format!("{}/src/lib", crate::context::testing::ROOT);
    let [all, lib] = [repo_map.items("entire-codebase", &cx).await.unwrap(), repo_map.items(&folder, &cx).await.unwrap()].map(|items| items[0].content.clone());
    assert!(all.contains("src/view/App.tsx") && lib.contains("cache.ts") && !lib.contains("App.tsx"), "{lib}");
}

#[tokio::test]
async fn copied_texts() {
    let cx = context(World::named("app").ide(), services());
    for text in ["first text that is quite long 1234", "second"] {
        cx.services.clipboard.lock().unwrap().add(text);
    }
    let clipboard = provider("clipboard", &json!({}));
    let menu = clipboard.submenu(&cx).await.unwrap();
    let shown: Vec<_> = menu.iter().map(|item| (item.title.as_str(), item.description.as_str())).collect();
    assert_eq!(shown, [("second", "#1"), ("first text that is q", "#2")]);
    let items = clipboard.items(&menu[1].id, &cx).await.unwrap();
    assert_eq!(items, [ContextItem::new("Clipboard Item", "first text that is q", "first text that is quite long 1234")]);
    assert!(clipboard.items("none", &cx).await.unwrap().is_empty());
    assert_eq!(clipboard.submenu(&cx).await.unwrap()[0].title, "first text that is q", "the chosen one is the first");
}

#[tokio::test]
async fn the_web_is_searched_for_the_message() {
    let engine = Arc::new(SearchEngine(Mutex::default()));
    let cx = context(World::named("app").ide(), ContextServices { web_search: Some(engine.clone()), ..services() });
    assert_eq!(provider("web", &json!({})).items("q", &cx).await.unwrap().len(), 1);
    provider("web", &json!({ "n": 2 })).items("q", &cx).await.unwrap();
    assert_eq!(*engine.0.lock().unwrap(), ["the whole message 6", "the whole message 2"]);
    let without = context(World::named("app").ide(), services());
    for name in ["web", "memory"] {
        assert!(provider(name, &json!({})).items("q", &without).await.unwrap_err().is::<Unsupported>(), "{name}");
    }
}

#[tokio::test]
async fn a_model_that_can_search_answers_for_the_web() {
    let ask = async |parameters: Option<Vec<String>>| {
        let mut llm = ScriptedLlm::new(["found it"]);
        llm.description.supported_parameters = parameters;
        let llm = Arc::new(llm);
        let cx = ProviderContext { llm: Some(llm.clone()), ..context(World::named("app").ide(), services()) };
        (provider("web", &json!({})).items("q", &cx).await, llm.requests())
    };
    let (found, requests) = ask(Some(vec!["web_search".into()])).await;
    assert!(found.unwrap()[0].content.ends_with("found it"));
    assert!(requests[0].prompt.as_ref().unwrap().contains("the whole message") && requests[0].options.web_search == Some(true));
    let (refused, requests) = ask(None).await;
    assert!(refused.unwrap_err().to_string().starts_with("Web search failed: ") && requests.is_empty(), "no guesses");
}

#[tokio::test]
async fn a_page_that_is_not_allowed_is_an_error() {
    let ide = World::named("app").ide();
    let cx = context(ide.clone(), services());
    assert!(requests::context_items(&[provider("url", &json!({}))], "url", "http://localhost/", &cx).await.is_empty());
    assert_eq!(ide.0.log(), ["toast Error getting context item url: Error: Blocked host: localhost"]);
    let page = ContextItem::new("Title", "https://a.example/", "text");
    let replies = Replies { page: Some(page.clone()), ..Replies::default() };
    let cx = context(ide, ContextServices { web: Arc::new(replies), ..services() });
    assert_eq!(provider("url", &json!({})).items("https://a.example/", &cx).await.unwrap(), [page]);
}

#[tokio::test]
async fn commits_are_those_of_2_x() {
    let dir = repository();
    let cx = context(world_in(&dir).ide(), services());
    let expected = &fixture::<Value>("context.json")["commits"];
    for case in expected["items"].as_array().unwrap() {
        let items = provider("commit", &case["params"]).items(case["query"].as_str().unwrap(), &cx).await.unwrap();
        assert_eq!(json(items), case["items"], "{}", case["query"]);
    }
    for case in expected["menus"].as_array().unwrap() {
        assert_eq!(json(provider("commit", &case["params"]).submenu(&cx).await.unwrap()), case["items"]);
    }
    let target = dir.path().join("written");
    let option = format!("--output={}", target.display());
    assert!(provider("commit", &json!({})).items(&option, &cx).await.unwrap().is_empty() && !target.exists());
}

#[tokio::test]
async fn an_empty_repository_has_no_commits() {
    let dir = TempDir::new("context-no-commits");
    let cx = context(world_in(&dir).ide(), services());
    assert!(provider("commit", &json!({})).submenu(&cx).await.unwrap().is_empty());
}

#[tokio::test]
async fn requests_of_the_ui() {
    let cx = context(World::named("app").ide(), services());
    let providers = of_config(&[], &mut Vec::new());
    let items = requests::context_items(&providers, "diff", "", &cx).await;
    assert_eq!(items[0].id.as_ref().unwrap().provider_title, "diff");
    assert_eq!(requests::context_items(&providers, "currentFile", "", &cx).await.len(), 1, "without an entry in the config");
    assert!(requests::context_items(&providers, "os", "", &cx).await.is_empty() && requests::submenu_items(&providers, "os", &cx).await.unwrap().is_empty());
    assert!(!requests::submenu_items(&providers, "file", &cx).await.unwrap().is_empty());
    assert_eq!(requests::search_files(&cx.services, &*cx.ide, "cache", Some(1)).await.unwrap().len(), 1);
    cx.cancel.cancel();
    assert!(requests::context_items(&providers, "diff", "", &cx).await.is_empty());
}

mod databases {
    use super::*;
    use crate::context::databases::postgres::stand_in::{Answer, Server, start};
    use crate::context::databases::testing::MySql;

    fn cells<const N: usize>(cells: [Option<&str>; N]) -> Vec<Option<String>> {
        cells.map(|cell| cell.map(str::to_string)).to_vec()
    }

    /// The tables of the fixture, as a server sends them.
    fn answer(sql: &str) -> Result<Answer, String> {
        const USERS: [(&str, &str, Option<&str>, &str); 8] = [
            ("id", "integer", None, "int4"),
            ("name", "character varying", Some("40"), "varchar"),
            ("big", "bigint", None, "int8"),
            ("ok", "boolean", None, "bool"),
            ("at", "timestamp with time zone", None, "timestamptz"),
            ("price", "numeric", None, "numeric"),
            ("data", "jsonb", None, "jsonb"),
            ("ratio", "double precision", None, "float8"),
        ];
        let is_about = |table: &str| !sql.contains("table_name = ") || sql.contains(&format!("table_name = '{table}'"));
        Ok(if sql.starts_with("BEGIN") {
            (vec![], vec![])
        } else if sql.contains("information_schema.tables") {
            (vec!["table_name"], vec![cells([Some("users")]), cells([Some("empty")])])
        } else if sql.contains("information_schema.columns") {
            let mut rows = Vec::new();
            if is_about("empty") {
                rows.push(cells([Some("empty"), Some("x"), Some("text"), None, Some("text")]));
            }
            if is_about("users") {
                rows.extend(USERS.map(|(name, kind, length, udt)| cells([Some("users"), Some(name), Some(kind), length, Some(udt)])));
            }
            (vec!["table_name", "column_name", "data_type", "character_maximum_length", "udt_name"], rows)
        } else if sql.starts_with(r#"SELECT * FROM "public"."users" LIMIT "#) {
            let rows = vec![
                cells([
                    Some("1"),
                    Some("Ann \"A\""),
                    Some("9007199254740993"),
                    Some("t"),
                    Some("2026-01-02 03:04:05.678+00"),
                    Some("12.50"),
                    Some(r#"{"a": [1, 2.0]}"#),
                    Some("0.1"),
                ]),
                cells([Some("2"), None, Some("2"), Some("f"), Some("2026-01-02 03:04:05+02"), Some("1"), Some("null"), Some("1e+21")]),
                cells([Some("3"), Some("ü"), Some("3"), Some("t"), None, None, Some("[]"), Some("NaN")]),
            ];
            let count = sql.rsplit(' ').next().unwrap().parse().unwrap();
            (USERS.map(|column| column.0).to_vec(), rows.into_iter().take(count).collect())
        } else if sql == r#"SELECT * FROM "public"."empty" LIMIT 3"# {
            (vec!["x"], vec![])
        } else {
            return Err(format!("no table for {sql}"));
        })
    }

    fn local(params: &Value, server: &Server) -> Value {
        let mut params = params.clone();
        for (key, value) in [("host", json!("127.0.0.1")), ("port", json!(server.port)), ("user", json!("me")), ("password", json!("SECRET-pg"))] {
            params[key] = value;
        }
        params
    }

    #[tokio::test]
    async fn postgres_is_that_of_2_x() {
        let server = start(answer).await;
        let cx = context(World::named("app").ide(), services());
        for case in fixture::<Value>("context_providers.json")["cases"].as_array().unwrap().iter().filter(|case| case["name"] == "postgres") {
            let postgres = provider("postgres", &local(&case["params"], &server));
            for query in case["queries"].as_array().unwrap() {
                let expected = query.get("ok").or(query.get("error")).unwrap();
                let found = postgres.items(query["query"].as_str().unwrap(), &cx).await.map_or_else(|error| json(error.to_string()), json);
                assert_eq!(found, *expected, "{}", query["query"]);
            }
            let expected = case["submenu"]["ok"].to_string().replace("undefined", "3");
            assert_eq!(json(postgres.submenu(&cx).await.unwrap()).to_string(), expected);
        }
        let got = server.got.lock().unwrap();
        assert_eq!(got[..2], ["SECRET-pg", "BEGIN READ ONLY; SET LOCAL statement_timeout = '10s'"]);
        assert!(got.iter().filter(|text| text.starts_with("BEGIN")).count() == got.iter().filter(|text| *text == "SECRET-pg").count());
    }

    #[tokio::test]
    async fn an_error_has_the_message_of_the_server() {
        let server = start(answer).await;
        let cx = context(World::named("app").ide(), services());
        let postgres = provider("postgres", &local(&json!({ "database": "db" }), &server));
        let error = postgres.items(r#"public.x"; DROP TABLE users; --"#, &cx).await.unwrap_err();
        let expected = r#"Failed to query PostgreSQL database: error: no table for SELECT * FROM "public"."x""; DROP TABLE users; --" LIMIT 3"#;
        assert_eq!(error.to_string(), expected);
        // Nobody listens there.
        let nowhere = provider("postgres", &json!({ "host": "127.0.0.1", "port": 1, "database": "db", "user": "me", "password": "SECRET" }));
        let error = format!("{:?}", nowhere.submenu(&cx).await.unwrap_err());
        assert!(error.starts_with("Failed to query PostgreSQL database: Error: ") && !error.contains("SECRET"), "{error}");
    }

    #[tokio::test]
    async fn the_schemas_of_postgres_are_those_of_2_x() {
        let server = start(answer).await;
        let cx = context(World::named("app").ide(), services());
        let cases = fixture::<Value>("context_providers.json");
        let case = cases["cases"].as_array().unwrap().iter().find(|case| case["name"] == "database").unwrap();
        let mut params = case["params"].clone();
        for connection in params["connections"].as_array_mut().unwrap() {
            connection["connection"] = local(&connection["connection"], &server);
        }
        let database = provider("database", &params);
        for query in case["queries"].as_array().unwrap() {
            assert_eq!(json(database.items(query["query"].as_str().unwrap(), &cx).await.unwrap()), query["ok"], "{}", query["query"]);
        }
        assert_eq!(json(database.submenu(&cx).await.unwrap()), case["submenu"]["ok"]);
    }

    #[tokio::test]
    async fn a_table_of_mysql_has_the_texts_of_2_x() {
        let server = MySql::recorded("MySQL 8.4").await;
        let connection = json!({ "host": "127.0.0.1", "port": server.port, "user": "me", "password": "SECRET", "database": "shop" });
        let database = provider("database", &json!({ "connections": [{ "name": "shop", "connection_type": "mysql", "connection": connection }] }));
        let cx = context(World::named("app").ide(), services());
        let tables = fixture::<Value>("databases.json")["mysql"]["MySQL 8.4"]["tables"].as_str().unwrap().to_string();
        let all = database.items("shop.all", &cx).await.unwrap();
        assert_eq!(
            (all[0].name.as_str(), all[0].content.as_str()),
            ("shop-all-tables-schemas", format!("Schema for all tables on mysql is {tables}").as_str())
        );
        let one = database.items("shop.recent", &cx).await.unwrap();
        let recent = r#"{"id":{"type":"int unsigned","nullable":false,"key":"","default":"0"},"email":{"type":"varchar(190)","nullable":false,"key":"","default":null}}"#;
        assert_eq!((one[0].name.as_str(), one[0].content.as_str()), ("shop-recent-schema", format!("Schema for recent on mysql is {recent}").as_str()));
        let before = server.ended().await.len();
        let ids: Vec<_> = database.submenu(&cx).await.unwrap().into_iter().map(|item| item.id).collect();
        assert_eq!(ids, ["shop.all", "shop.odd name `x`", "shop.orders", "shop.recent", "shop.users"]);
        // The menu needs no columns: a login, a transaction, the names and a goodbye.
        assert_eq!(server.ended().await.len() - before, 4);
    }

    #[tokio::test]
    async fn sqlite_files_are_only_read() {
        let expected = &fixture::<Value>("context_providers.json")["sqlite"];
        let dir = TempDir::new("context-sqlite");
        let file = dir.path().join("data.db");
        rusqlite::Connection::open(&file).unwrap().execute_batch(expected["sql"].as_str().unwrap()).unwrap();
        let before = std::fs::read(&file).unwrap();
        let connection = |name: &str, kind: &str, file: &str| json!({ "name": name, "connection_type": kind, "connection": { "filename": file } });
        let cx = context(world_in(&dir).ide(), services());
        let database = provider("database", &json!({ "connections": [connection("my.db", "sqlite", "data.db")] }));
        let items = database.items("my.db.all", &cx).await.unwrap();
        assert_eq!(items[0].content, format!("Schema for all tables on sqlite is {}", expected["tables"].as_str().unwrap()));
        assert_eq!(database.items("my.db.odd", &cx).await.unwrap()[0].name, "my.db-odd-schema");
        assert_eq!(database.submenu(&cx).await.unwrap().len(), 4);
        assert_eq!(std::fs::read(&file).unwrap(), before);

        for (kind, message) in [
            ("mysql", "`database` of the connection is missing"),
            ("mssql", "`server` of the connection is missing"),
            ("sqlite", "`filename` of the database is missing"),
            ("oracle", "Unsupported database type"),
        ] {
            let error = provider("database", &json!({ "connections": [connection("x", kind, "")] })).submenu(&cx).await.unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
        }
        // A wrong name makes no file.
        let missing = provider("database", &json!({ "connections": [connection("x", "sqlite", "none.db")] }));
        assert!(missing.submenu(&cx).await.is_err() && !dir.path().join("none.db").exists());
    }

    #[tokio::test]
    async fn a_server_that_does_not_answer_ends_with_the_request() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let params = json!({ "host": "127.0.0.1", "port": listener.local_addr().unwrap().port(), "database": "db", "user": "me" });
        let cx = context(World::named("app").ide(), services());
        let postgres = provider("postgres", &params);
        let (request, accepted) = tokio::join!(tokio::time::timeout(std::time::Duration::from_millis(200), postgres.submenu(&cx)), listener.accept());
        assert!(request.is_err());
        let (mut stream, _) = accepted.unwrap();
        let mut rest = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut rest).await.unwrap();
        assert!(!rest.is_empty(), "the connection is closed after the greeting");
    }
}
