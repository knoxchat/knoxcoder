// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Compares with what the commands of 2.x asked the model and answered.

use super::*;
use crate::context::testing::{Replies, World, WorldIde, repository, services, world_in};
use crate::testing::{ScriptedLlm, fixture, hook_log};
use knox_util::testing::{GlobalDir, TempDir};
use serde_json::{Value, json};

struct Run {
    ide: Arc<WorldIde>,
    llm: Arc<ScriptedLlm>,
    cx: CommandContext,
}

impl Run {
    fn new(world: World, answers: Vec<String>) -> Self {
        let (ide, llm) = (world.ide(), Arc::new(ScriptedLlm::new(answers)));
        let cx = CommandContext {
            ide: ide.clone(),
            llm: llm.clone(),
            history: Vec::new(),
            cancel: CancellationToken::new(),
            services: Arc::new(services()),
            skills: None,
            is_trusted: true,
            policy: AgentPolicy::default(),
        };
        Self { ide, llm, cx }
    }

    async fn command(&self, name: &str, input: &str, params: Value) -> Result<Vec<String>> {
        let command = SlashCommandDescription { name: name.into(), params: params.as_object().cloned(), ..Default::default() };
        let call = SlashCommandCall { command, input: input.into(), context_items: Vec::new(), history_index: 0, selected_code: Vec::new() };
        run(&descriptions(), call, self.cx.clone()).try_collect().await
    }
}

/// What the model was asked, as the fixtures have it. The age of a commit changes.
fn asked(run: &Run) -> String {
    let ask = |request: crate::testing::Request| match request.prompt {
        Some(prompt) if request.options.max_tokens.is_some() => json!({ "prompt": prompt, "options": { "maxTokens": request.options.max_tokens } }),
        Some(prompt) => prompt.into(),
        None => serde_json::to_value(request.messages).unwrap(),
    };
    without_age(&Value::Array(run.llm.requests().into_iter().map(ask).collect()))
}

fn without_age(prompts: &Value) -> String {
    re!(r"\d+ years ago").replace_all(&serde_json::to_string_pretty(prompts).unwrap(), "N years ago").into_owned()
}

#[tokio::test]
async fn commands_do_what_they_did_in_2_x() {
    let _log = hook_log().await;
    let _home = GlobalDir::new();
    let fixture = fixture::<Value>("context_commands.json");
    let repository = repository();
    for case in fixture["cases"].as_array().unwrap() {
        let [name, input, world] = ["name", "input", "world"].map(|key| case[key].as_str().unwrap());
        let what = format!("{name} {input:?} {}", case["params"]);
        let world = match world {
            _ if case["git"] == true => world_in(&repository),
            "agents" => World::new(fixture["worlds"]["agents"].clone()),
            name => World::named(name),
        };
        let mut run = Run::new(world, serde_json::from_value(case["answers"].clone()).unwrap());
        run.cx.history = serde_json::from_value(case["history"].clone()).unwrap();
        match run.command(name, input, case["params"].clone()).await {
            Ok(text) => {
                assert!(text.iter().all(|chunk| !chunk.is_empty()));
                assert_eq!(text.concat(), case["text"], "{what}");
            }
            Err(error) => assert_eq!(error.to_string(), case["error"], "{what}"),
        }
        assert_eq!(asked(&run), without_age(&case["prompts"]), "{what}");
        assert_eq!(json!(run.ide.0.log()), case["calls"], "{what}");
        for (uri, text) in case["written"].as_object().unwrap() {
            assert_eq!(json!(run.ide.0.text(uri)), *text, "{what}");
        }
    }
}

#[test]
fn the_catalog_is_that_of_2_x() {
    let expected = &fixture::<Value>("context_providers.json")["descriptions"]["commands"];
    assert_eq!(serde_json::to_value(descriptions()).unwrap(), *expected);
    let mut config = KnoxConfig::default();
    config.add_commands([SlashCommandDescription { name: "commit".into(), description: "Mine".into(), prompt: Some("Write".into()), params: None }]);
    add_to_config(&mut config);
    assert_eq!(config.settings.slash_commands.len(), 13);
    assert_eq!(config.settings.slash_commands[0].description, "Mine");
}

#[tokio::test]
async fn only_known_commands_run() {
    let run_with = async |commands: &[SlashCommandDescription], name: &str| {
        let command = SlashCommandDescription { name: name.into(), ..Default::default() };
        let call = SlashCommandCall { command, input: String::new(), context_items: Vec::new(), history_index: 0, selected_code: Vec::new() };
        run(commands, call, Run::new(World::named("app"), Vec::new()).cx).try_collect::<Vec<_>>().await.unwrap_err().to_string()
    };
    assert_eq!(run_with(&descriptions(), "nope").await, "Unknown slash command nope");
    let own = SlashCommandDescription { name: "commit".into(), prompt: Some("x".into()), ..Default::default() };
    let expected = "Slash command \"/commit\" is prompt-based and must be expanded client-side, not executed via run()";
    assert_eq!(run_with(&[own], "commit").await, expected);
}

#[tokio::test]
async fn options_of_git_are_refused() {
    let dir = repository();
    let target = dir.path().join("written");
    let run = Run::new(world_in(&dir), Vec::new());
    let option = format!("--output={}", target.display());
    let text = run.command("pr", &format!("/pr --base={option}"), Value::Null).await.unwrap().concat();
    assert!(text.starts_with("Could not compute diff against"), "{text}");
    let text = run.command("changelog", &format!("/changelog --since={option}"), Value::Null).await.unwrap().concat();
    assert_eq!(text, "Failed to read git log. Make sure you're in a git repository.");
    assert!(!target.exists());
}

#[tokio::test]
async fn a_branch_that_only_the_remote_has() {
    let dir = repository();
    let git = |args: &[&str]| assert!(std::process::Command::new("git").args(args).current_dir(dir.path()).status().unwrap().success());
    git(&["update-ref", "refs/remotes/origin/release", "main"]);
    let run = Run::new(world_in(&dir), vec!["ok".into()]);
    assert_eq!(run.command("pr", "/pr --base=release", Value::Null).await.unwrap(), ["ok"]);
    let prompt = asked(&run);
    assert!(prompt.contains("→ `release`") && prompt.contains("Add c") && prompt.contains("2 files changed"), "{prompt}");
}

#[tokio::test]
async fn the_answer_of_a_server() {
    let mut run = Run::new(World::named("app"), Vec::new());
    let replies = Replies::new([(200, "hello".to_string()), (404, String::new()), (500, "broken".into())]);
    run.cx.services = Arc::new(ContextServices { web: replies.clone(), ..services() });
    let params = json!({ "url": "http://localhost:8000/x" });
    assert_eq!(run.command("http", "\"say \\\"hi\\\"\"", params.clone()).await.unwrap(), ["hello"]);
    assert_eq!(run.command("http", "x", params.clone()).await.unwrap_err().to_string(), "Not Found");
    assert_eq!(run.command("http", "x", params).await.unwrap_err().to_string(), "broken");
    assert_eq!(replies.asked.lock().unwrap()[0].0.body.as_deref(), Some(r#"{"input":"say \"hi\""}"#));
}

#[tokio::test]
async fn cmd_runs_nothing_that_the_policy_denies() {
    let ran = async |command: &str| {
        let mut run = Run::new(World::named("app"), vec![command.into()]);
        run.cx.policy = serde_json::from_value(json!({ "commands": [{ "pattern": "npm publish*", "action": "deny" }] })).unwrap();
        let texts = run.command("cmd", "/cmd do it", Value::Null).await.unwrap().concat();
        assert!(texts.contains(command), "{texts}");
        let is_shown_only = texts.contains(&t("dangerousCommandWarning"));
        assert_eq!(run.ide.0.log().len(), usize::from(!is_shown_only), "{command}");
        !is_shown_only
    };
    assert!(ran("npm test").await);
    for command in ["npm publish --tag next", "mkfs.ext4 disk.img", "dd if=image of=disk.img", "cargo publish", "echo x > /etc/hosts"] {
        assert!(!ran(command).await, "{command}");
    }
}

#[tokio::test]
async fn a_command_stops_the_model_when_it_is_dropped() {
    let run = Run::new(World::named("app"), vec!["a long answer that nobody waits for".into()]);
    let command = SlashCommandDescription { name: "commit".into(), ..Default::default() };
    let call = SlashCommandCall { command, input: "/commit".into(), context_items: Vec::new(), history_index: 0, selected_code: Vec::new() };
    let mut output = super::run(&descriptions(), call, run.cx.clone());
    assert_eq!(output.next().await.unwrap().unwrap(), "a long ");
    assert_eq!(run.llm.open_requests(), 1);
    drop(output);
    assert_eq!(run.llm.open_requests(), 0);
}

#[tokio::test]
async fn transcripts_are_those_of_2_x_without_secrets() {
    let _home = GlobalDir::new();
    let expected = &fixture::<Value>("context_commands.json")["share"];
    let dir = TempDir::new("share");
    let output = dir.path().join("new").join("folder");
    let mut run = Run::new(World::named("app"), Vec::new());
    run.cx.history = serde_json::from_value(expected["history"].clone()).unwrap();
    let texts = run.command("share", "/share", json!({ "outputDir": output })).await.unwrap();
    let log = run.ide.0.log();
    let file = log[0].strip_prefix("open ").unwrap();
    assert!(re!(r"^\d{8}T\d{6}_session\.md$").is_match(&uri::basename(file)) && output.is_dir());
    let written = run.ide.0.text(file).unwrap();
    assert_eq!(re!(r"Exported: .*").replace(&written, "Exported: DATE"), expected["body"].as_str().unwrap());
    let folder = output.to_string_lossy().into_owned();
    let encoded = knox_util::js::encode_uri_component(&folder);
    let as_there = |text: &String| {
        // The chat shows them as one text.
        let text = text.trim_start().replace(&encoded, "DIR").replace(&folder, "DIR").replace(r"DIR\", "DIR/").replace("DIR%5C", "DIR%2F");
        re!(r"\d{8}T\d{6}").replace_all(&text, "TIME").into_owned()
    };
    assert!(texts[1].starts_with("\n\n"));
    let texts: Vec<String> = texts.iter().map(as_there).collect();
    assert_eq!(json!(texts), expected["texts"]);

    let secret = format!("ghp_{}", "A".repeat(36));
    let rules = ChatMessage::system("Rules and memories of the user");
    run.cx.history = vec![rules, ChatMessage::user(format!("token {secret}")), ChatMessage::assistant("ok"), ChatMessage::user("/share")];
    run.command("share", "/share", Value::Null).await.unwrap();
    let text = run.ide.0.text(run.ide.0.log()[1].strip_prefix("open ").unwrap()).unwrap();
    assert!(text.contains("token") && !text.contains(&secret) && !text.contains("memories"), "{text}");
}

#[tokio::test]
async fn where_transcripts_go() {
    let _home = GlobalDir::new();
    let run = Run::new(World::named("app"), Vec::new());
    let folder = async |output: Value| {
        let params = Params::from(Some(&json!({ "outputDir": output })));
        Call { input: String::new(), params, cx: run.cx.clone() }.output_folder().await.unwrap().to_string_lossy().into_owned()
    };
    let home = knox_config::policy::paths::home_dir();
    for (output, expected) in [
        (json!(null), knox_util::paths::global().to_string_lossy().into_owned()),
        (json!("."), "/tmp/knox-fixture/ws/".into()),
        (json!("./chats"), "/tmp/knox-fixture/ws/chats".into()),
        (json!("chats"), "/tmp/knox-fixture/ws/chats".into()),
        (json!("/elsewhere"), "/elsewhere".into()),
        (json!("~/chats"), format!("{home}/chats")),
    ] {
        let slashes = |path: String| if cfg!(windows) { path.replace('\\', "/") } else { path };
        assert_eq!(slashes(folder(output).await), slashes(expected));
    }
}

#[tokio::test]
async fn rules_and_hooks_are_shown() {
    let _home = GlobalDir::new();
    let world = World::of_files(&json!({ "AGENTS.md": "# Rules", ".knoxcoder/hooks.json": r#"{"hooks":{"PreToolUse":[{"command":"true"}]}}"# }));
    let mut run = Run::new(world, Vec::new());
    let text = run.command("instructions", "/instructions", Value::Null).await.unwrap().concat();
    assert!(text.contains("AGENTS.md"), "{text}");
    let text = run.command("hooks", "/hooks", Value::Null).await.unwrap().concat();
    assert!(text.contains("Active events: "), "{text}");
    // Commands of a repository that the user does not trust.
    run.cx.is_trusted = false;
    let text = run.command("hooks", "/hooks", Value::Null).await.unwrap().concat();
    assert!(text.contains("No hooks configured."), "{text}");
}

#[tokio::test]
async fn without_a_workspace_there_is_nothing_to_do() {
    let run = Run::new(World::named("app").with("noWorkspace", json!(true)), Vec::new());
    for name in ["pr", "changelog", "init"] {
        assert_eq!(run.command(name, "", Value::Null).await.unwrap(), ["No workspace directory found."], "{name}");
    }
}
