// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::file::{BLOCK, CONFIG, UNROLLED};
use super::shared::SHAPE;
use super::*;
use crate::policy::config_policy;
use async_trait::async_trait;
use knox_types::{AgentProfile, ConfigValidationError, IdeSettings, ModelDescription, SlashCommandDescription};
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::{GlobalDir, TempDir};
use knox_util::{js, uri};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `tests/fixtures/schema.jsonl` holds values and what the zod schemas of 2.x say about them.
#[test]
fn values_are_checked_as_before() {
    let path = std::env::var("KNOX_SCHEMA_CASES").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/schema.jsonl").into());
    let mut different = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let schema = match case["kind"].as_str().unwrap() {
            "config" => &CONFIG,
            "unrolled" => &UNROLLED,
            "block" => &BLOCK,
            _ => &SHAPE,
        };
        let text = |value: &Value| js::stringify(value).unwrap();
        let (expected, result) = match schema.parse(&case["value"]) {
            Ok(value) => (text(&case["ok"]), text(&value)),
            Err(issues) => (case["error"].as_str().unwrap_or("valid").to_string(), issues.to_string()),
        };
        if result != expected {
            let at = result.bytes().zip(expected.bytes()).take_while(|(a, b)| a == b).count().saturating_sub(300);
            let part = |text: &str| {
                String::from_utf8_lossy(&text.as_bytes()[at.min(text.len())..text.len().min(at + 700)])
                    .replace("\n", " ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            different.push(format!("expected {}\n     got {}\n      in {line}", part(&expected), part(&result)));
        }
    }
    assert!(different.is_empty(), "{} differences:\n{}", different.len(), different[..different.len().min(12)].join("\n"));
}

struct NoModels;

#[async_trait]
impl Complete for NoModels {
    async fn complete(&self, _: &mut KnoxConfig, _: &mut Vec<ConfigValidationError>) {}
}

/// `tests/fixtures/load.jsonl` holds files in `~/.knoxcoder` and a workspace, and what the config handler of 2.x made of them.
#[tokio::test]
async fn files_load_as_before() {
    let mut different = Vec::new();
    for line in include_str!("../../tests/fixtures/load.jsonl").lines() {
        let case: Value = serde_json::from_str(line).unwrap();
        let (global, workspace) = (GlobalDir::new(), TempDir::new("load"));
        for (file, text) in case["files"].as_object().unwrap() {
            let file = match file.strip_prefix("global/") {
                Some(file) => global.path().join(file),
                None => workspace.path().join(file.strip_prefix("ws/").unwrap()),
            };
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text.as_str().unwrap()).unwrap();
        }
        let settings = case.get("settings").map(|settings| serde_json::from_value(settings.clone()).unwrap()).unwrap_or_default();
        let ide = FileSystemIde::new(uri::from_path(workspace.path())).with_settings(settings);
        let handler = ConfigHandler::new(Arc::new(ide), Arc::new(NoModels));
        handler.reload_profiles().await.unwrap();
        if let Some(profile) = case["profile"].as_str() {
            handler.select_profile(Some(profile.replace("$ROOT/global", &global.path().display().to_string()))).await.unwrap();
        }

        let ui = handler.for_ui().await;
        let data = handler.load().await.config.as_ref().map(|config| config.data.clone());
        let read = |name: &str| std::fs::read_to_string(global.path().join(name)).ok();
        let config = ui.config.map(|mut config| {
            // 2.x had no such field: see `only_the_check_of_the_user_runs_without_a_question`.
            if let Some(policy) = config.experimental.as_mut().and_then(|settings| settings.agent_policy_from_rules.as_mut()) {
                policy.verify_command = None;
            }
            let title = |model: &Option<ModelDescription>| model.as_ref().map(|model| model.title.clone());
            json!({
                "models": config.models,
                "systemMessage": config.system_message,
                "disableSessionTitles": config.disable_session_titles,
                "ui": config.ui,
                "experimental": config.experimental,
                "rules": config.rules,
                "slashCommands": config.slash_commands,
                "selected": config.selected_model_by_role.iter().map(|(role, model)| (json!(role).as_str().unwrap().to_string(), json!(title(model)))).collect::<Map<_, _>>(),
                "data": data.filter(|data| !data.is_empty()),
            })
        });
        let profiles: Vec<Value> =
            handler.profiles().profiles.unwrap().into_iter().map(|profile| json!({ "id": profile.id, "title": profile.title, "uri": profile.uri })).collect();
        let result = json!({
            "errors": ui.errors,
            "interrupted": ui.config_load_interrupted,
            "config": config,
            "profiles": profiles,
            "globalContext": read("globalContext.json").map(|text| serde_json::from_str::<Value>(&text).unwrap()),
            "configFile": read("config.yaml"),
        });
        let text =
            result.to_string().replace(&global.path().display().to_string(), "$ROOT/global").replace(&workspace.path().display().to_string(), "$ROOT/ws");
        let mut result: Value = serde_json::from_str(&text).unwrap();
        let mut expected = case["result"].clone();
        for value in [&mut result, &mut expected] {
            drop_unset(value);
        }
        differences(case["name"].as_str().unwrap(), &result, &expected, &mut different);
    }
    assert!(different.is_empty(), "{}", different.join("\n"));
}

/// `undefined` is not written by one and `null` by the other, and `14` is `14.0`.
fn drop_unset(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.values_mut().for_each(drop_unset);
            object.retain(|_, value| !value.is_null() && *value != json!({}));
        }
        Value::Array(items) => items.iter_mut().for_each(drop_unset),
        Value::Number(number) => *value = json!(number.as_f64()),
        _ => {}
    }
}

/// Every place where the two are not the same.
fn differences(at: &str, result: &Value, expected: &Value, found: &mut Vec<String>) {
    if let (Some(result), Some(expected)) = (result.as_object(), expected.as_object()) {
        let keys: BTreeSet<&String> = result.keys().chain(expected.keys()).collect();
        for key in keys {
            differences(&format!("{at}.{key}"), result.get(key).unwrap_or(&Value::Null), expected.get(key).unwrap_or(&Value::Null), found);
        }
    } else if result != expected {
        found.push(format!("{at}\n     got {result}\nexpected {expected}"));
    }
}

fn write_config(text: &str) {
    std::fs::write(knox_util::paths::config_yaml(), text).unwrap();
}

fn handler(complete: impl Complete + 'static) -> ConfigHandler {
    ConfigHandler::new(Arc::new(FileSystemIde::new("file:///nowhere/knox")), Arc::new(complete))
}

/// A model `config.yaml` may list.
const MODEL: &str = "name: Mine\nversion: 1.0.0\nmodels:\n  - { name: Main, provider: openai, model: m }\n";

#[tokio::test]
async fn the_ui_does_not_get_the_key_of_jev() {
    let _global = GlobalDir::new();
    write_config(&format!("{MODEL}jev:\n  apiKey: ${{{{ secrets.CARGO_PKG_NAME }}}}\n"));
    let handler = handler(NoModels);
    handler.reload_profiles().await.unwrap();
    let key = |config: &knox_types::UiKnoxConfig| config.experimental.clone().unwrap().jev.unwrap().api_key;
    assert_eq!(key(&handler.config().await.unwrap().settings).as_deref(), Some("knox_config"));
    assert_eq!(key(&handler.for_ui().await.config.unwrap()), None);
}

struct Counting(Arc<AtomicUsize>);

#[async_trait]
impl Complete for Counting {
    async fn complete(&self, config: &mut KnoxConfig, errors: &mut Vec<ConfigValidationError>) {
        tokio::task::yield_now().await;
        self.0.fetch_add(1, Ordering::Relaxed);
        let command = |name: &str| SlashCommandDescription { name: name.into(), description: "built in".into(), prompt: None, params: None };
        config.add_commands([command("doc"), command("commit")]);
        errors.push(ConfigValidationError { fatal: false, message: "from above".into() });
    }
}

#[tokio::test]
async fn a_config_is_loaded_once_until_it_is_reloaded() {
    let _global = GlobalDir::new();
    write_config(&format!("{MODEL}prompts:\n  - {{ name: doc, description: mine, prompt: x }}\n"));
    let loads = Arc::new(AtomicUsize::new(0));
    let handler = handler(Counting(loads.clone()));
    assert_eq!(*handler.load().await, Loaded::default());
    assert_eq!(handler.for_ui().await.config, None);

    let mut changes = handler.configs();
    handler.reload_profiles().await.unwrap();
    let (one, two) = tokio::join!(handler.load(), handler.load());
    assert!(Arc::ptr_eq(&one, &two) && Arc::ptr_eq(&one, &changes.borrow_and_update()));
    assert_eq!(loads.load(Ordering::Relaxed), 1);
    let config = one.config.as_ref().unwrap();
    let commands: Vec<_> = config.settings.slash_commands.iter().map(|command| (command.name.as_str(), command.description.as_str())).collect();
    assert_eq!((commands, one.errors[0].message.as_str()), (vec![("doc", "mine"), ("commit", "built in")], "from above"));
    assert_eq!(config.model(Some("Gone")).unwrap().title, "Main");

    write_config("name: [");
    let broken = handler.reload().await;
    assert!(broken.config.is_none() && broken.errors[0].fatal && changes.has_changed().unwrap());
    assert!(handler.config().await.unwrap_err().to_string().starts_with("Failed to parse assistant:"));

    write_config(MODEL);
    let settings = IdeSettings { agent_profile: Some(AgentProfile::Systems), ..IdeSettings::default() };
    let config = handler.set_ide_settings(settings).await.config.clone().unwrap();
    assert_eq!(config.settings.experimental.as_ref().unwrap().agent_profile, Some(AgentProfile::Systems));
}

/// The settings of a workspace can come with the project.
#[tokio::test]
async fn only_the_check_of_the_user_runs_without_a_question() {
    let _global = GlobalDir::new();
    write_config(MODEL);
    let handler = handler(NoModels);
    handler.reload_profiles().await.unwrap();
    let verify = async |settings: IdeSettings| {
        let config = handler.set_ide_settings(settings).await.config.clone().unwrap();
        config_policy(config.settings.experimental.as_ref()).verify_command
    };
    let of_user = IdeSettings { agent_verify_command: Some(" make test ".into()), ..IdeSettings::default() };
    let of_workspace = IdeSettings { is_workspace_verify_command: true, ..of_user.clone() };
    assert_eq!(verify(IdeSettings::default()).await, None);
    assert_eq!(verify(of_user).await.as_deref(), Some("make test"));
    assert_eq!(verify(of_workspace.clone()).await, None);
    write_config(&format!("{MODEL}agent:\n  verify:\n    command: make check\n"));
    handler.reload().await;
    assert_eq!(verify(of_workspace).await.as_deref(), Some("make check"));
}

#[test]
fn files_of_assistants() {
    let global = GlobalDir::new();
    let file = |name: &str| uri::from_path(&global.path().join("assistants").join(name));
    assert!(is_assistant_file(&file("a.yaml")) && is_assistant_file(&file("deep/b.yml")));
    assert!(!is_assistant_file(&file("a.md")) && !is_assistant_file("file:///elsewhere/a.yaml"));
}

#[test]
fn names_of_added_models() {
    let glm = "Z.ai: GLM 5.3 Flash";
    let cases: [(&[&str], &str, &str, &str); 6] = [
        (&[], glm, "knoxchat", glm),
        (&[glm], glm, "openrouter", "OpenRouter · Z.ai: GLM 5.3 Flash"),
        (&[glm], glm, "knoxchat", "KnoxStudio · Z.ai: GLM 5.3 Flash"),
        (&[glm, "OpenRouter · Z.ai: GLM 5.3 Flash"], glm, "openrouter", "OpenRouter · Z.ai: GLM 5.3 Flash (1)"),
        (&["Local Llama"], "Local Llama", "", "Local Llama (1)"),
        (&["X"], "X", "custom-lab", "custom-lab · X"),
    ];
    for (existing, title, provider, expected) in cases {
        assert_eq!(file::unique_model_name(existing, title, provider), expected);
    }
}

/// The file that 1.138.2 and 2.0.0-beta wrote.
#[tokio::test]
async fn a_file_of_an_older_version_is_left_as_it_is() {
    let _global = GlobalDir::new();
    let text = "name: Knox\nversion: \"1.0.0\"\nschema: v1\nmodels:\n  - name: My GPT\n    provider: openai\n    model: gpt-4o\n    apiKey: sk-fixture-not-real\ncontext:\n  - provider: file\n  - provider: diff\n  - provider: memory\n";
    write_config(text);
    let handler = handler(NoModels);
    handler.reload_profiles().await.unwrap();
    let config = handler.config().await.unwrap();
    let model = &config.settings.models[0];
    assert_eq!((config.settings.models.len(), model.title.as_str(), model.provider.as_str(), model.model.as_str()), (1, "My GPT", "openai", "gpt-4o"));
    assert_eq!(std::fs::read_to_string(knox_util::paths::config_yaml()).unwrap(), text);
}

#[test]
fn a_model_is_added_once() {
    let global = GlobalDir::new();
    write_config("# mine\nname: Mine\nversion: 1.0.0\n");
    let model = |provider: &str| ModelDescription {
        title: "Haiku".into(),
        provider: provider.into(),
        model: "anthropic/claude-haiku-5.5".into(),
        ..ModelDescription::default()
    };
    assert_eq!(file::add_model(&model("knoxchat")).unwrap(), "Haiku");
    assert_eq!(file::add_model(&model("openrouter")).unwrap(), "OpenRouter · Haiku");
    assert_eq!(file::add_model(&model("openrouter")).unwrap(), "OpenRouter · Haiku");
    file::delete_model("Haiku").unwrap();
    file::add_prompt("t", "d", "p").unwrap();
    let text = std::fs::read_to_string(knox_util::paths::config_yaml()).unwrap();
    let expected = "name: Mine\nversion: 1.0.0\nmodels:\n  - name: OpenRouter · Haiku\n    provider: openrouter\n    model: anthropic/claude-haiku-5.5\n";
    assert!(text.starts_with(expected), "{text}");
    assert!(text.contains("prompts:\n  - name: t\n"), "{text}");
    let backups: Vec<String> = std::fs::read_dir(global.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with("config.yaml."))
        .collect();
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert!(std::fs::read_to_string(global.path().join(&backups[0])).unwrap().starts_with("# mine"));
}

#[test]
fn shared_settings_that_do_not_fit_are_not_saved() {
    let _global = GlobalDir::new();
    let values = json!({ "fontSize": 13, "agentMaxSteps": 5000, "unknown": 1, "agentPolicyCommands": "ask git *" });
    let saved = shared::update(values.as_object().unwrap());
    assert_eq!(Value::from(saved), json!({ "fontSize": 13, "agentPolicyCommands": "ask git *" }));
    assert_eq!(shared::get().font_size, Some(13.0));
}
