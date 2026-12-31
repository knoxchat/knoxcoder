// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Configuration, models, sign-in, and what the views share.

use knox_types::{ModelDescription, ModelRole, PermissionMode, ToolSetting};
use knox_util::i18n::Language;

use super::*;
use crate::models::add::{Preset, Provider};
use crate::persist::keys;
use crate::state::chat::PermissionReason;
use crate::state::models::{CatalogModel, CatalogProvider, ROLES};
use crate::state::{ChatMode, Overlay, SettingsTab};

const OPEN_SETTINGS: &str = crate::chrome::OPEN_SETTINGS_COMMAND;

fn model(title: &str, provider: &str, model: &str) -> Value {
    json!({ "title": title, "provider": provider, "model": model })
}

fn models(list: &[Value]) -> Vec<ModelDescription> {
    serde_json::from_value(json!(list)).unwrap()
}

fn vision() -> Value {
    json!({ "title": "GPT-4o", "provider": "knoxchat", "model": "openai/gpt-4o", "capabilities": { "uploadImage": true }, "supportedParameters": ["reasoning_effort"] })
}

/// The view has these models, and the first is selected.
fn use_models(view: &Arc<Controller>, list: &[Value]) {
    let list = models(list);
    view.store.update(|state| {
        let it = &mut state.models;
        it.by_role = ROLES.into_iter().map(|role| (role, list.clone())).collect();
        it.selected = list.first().map(|model| model.title.clone());
        it.selected_by_role = it.selected.iter().map(|title| (ModelRole::Chat, title.clone())).collect();
        it.models = list;
    });
}

#[tokio::test(start_paused = true)]
async fn a_configuration_says_what_the_model_can_do() {
    let view = Window::new("file:///w").chat().await;
    view.use_config(json!({ "models": [vision()] }));
    view.store.read(|state| {
        assert!(state.models.images_supported && state.models.tools_supported && !state.models.web_search_supported);
        assert_eq!(state.models.reasoning_efforts, crate::models::capabilities::DEFAULT_EFFORTS);
        assert_eq!((state.chat.mode, state.settings.show_chat_scrollbar), (ChatMode::Agent, false));
    });
    for shows in [true, false] {
        view.use_config(json!({ "ui": { "showChatScrollbar": shows } }));
        assert_eq!(view.store.read(|state| state.settings.show_chat_scrollbar), shows);
    }
}

#[tokio::test(start_paused = true)]
async fn choosing_a_model_changes_what_it_can_do() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    use_models(&view, &[model("Local", "ollama", "llama3"), vision()]);
    for (title, images) in [("GPT-4o", true), ("Local", false)] {
        view.select_model(Some(title));
        assert_eq!(view.store.read(|state| state.models.images_supported), images, "{title}");
    }
    view.delete_model("GPT-4o");
    settle().await;
    assert_eq!(window.sent("config/deleteModel"), [json!({ "title": "GPT-4o" })]);
}

/// KN-350: the Agent tab stays, whatever the model can do. KN-371: the catalog says it, not the provider's name.
#[tokio::test(start_paused = true)]
async fn tools_follow_the_model() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let local = |tools: Option<bool>| match tools {
        Some(tools) => json!({ "title": "Local", "provider": "ollama", "model": "llama3", "capabilities": { "tools": tools } }),
        None => model("Local", "ollama", "llama3"),
    };
    window.forget_sent();
    for (tools, expected) in [(None, true), (Some(false), false), (Some(true), true)] {
        view.use_config(json!({ "models": [local(tools)] }));
        assert_eq!(view.store.read(|state| (state.models.tools_supported, state.chat.mode)), (expected, ChatMode::Agent), "{tools:?}");
    }
    settle().await;
    assert!(!window.sent("setAgentMode").iter().any(|sent| sent["active"] == false));

    let list = json!([
        { "id": "spacexai/grok-4.7", "name": "Grok", "supported_parameters": ["tools"] },
        { "id": "chat-only", "name": "Chat", "supported_parameters": ["temperature"] },
    ]);
    window.reply("knoxchat/listModels", list);
    view.load_knox_chat_models().await;
    for (id, tools) in [("spacexai/grok-4.7", true), ("chat-only", false)] {
        view.use_config(json!({ "models": [model("M", "knoxchat", id)] }));
        assert_eq!(view.store.read(|state| state.models.tools_supported), tools, "{id}");
        assert_eq!(view.store.read(|state| state.models.knox_chat.models.iter().find(|model| model.model == id).unwrap().supports_tools), tools);
    }
}

#[tokio::test(start_paused = true)]
async fn the_catalog_of_open_router() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    view.load_open_router_models().await;
    assert!(view.store.read(|state| state.models.open_router.models.is_empty() && !state.models.open_router.loading), "an error leaves it empty");

    let list = json!([
        { "id": "anthropic/claude-sonnet-4.6", "name": "Claude Sonnet 4.6", "supported_parameters": ["tools"] },
        { "id": "openai/gpt-4o", "name": "GPT-4o", "supported_parameters": ["temperature"] },
        { "id": "z-ai/glm-5.3-flash", "name": "Z.ai: GLM 5.3 Flash", "pricing": { "prompt": "0.00000015", "completion": "0.0000005" } },
        {
            "id": "~z-ai/glm-flash-latest", "name": "Z.ai: GLM Flash Latest",
            "alias_target": { "name": "Z.ai: GLM 5.3 Flash", "slug": "z-ai/glm-5.3-flash" },
            "pricing": { "prompt": "0.00000002", "completion": "0.0000002475" },
        },
    ]);
    window.reply("openrouter/listModels", list);
    window.forget_sent();
    view.store.update(|state| state.navigate("/addModel/provider/openrouter", false));
    settle().await;
    assert_eq!(window.sent("openrouter/listModels").len(), 1);
    view.store.read(|state| {
        let find = |id: &str| state.models.open_router.models.iter().find(|model| model.model == id).unwrap();
        assert!(find("anthropic/claude-sonnet-4.6").supports_tools && !find("openai/gpt-4o").supports_tools);
        assert!(!state.models.open_router.loading);
        // The page of the provider shows the lower price, that of the alias.
        let price = find("z-ai/glm-5.3-flash").pricing.unwrap();
        assert_eq!((price.badge(), price.tooltip()), ("$0.02/0.2475".into(), "$0.02 / $0.2475 per 1M tokens".into()));
    });
}

/// KN-360. The two accounts are apart.
#[tokio::test(start_paused = true)]
async fn a_list_is_asked_for_when_a_configured_model_needs_it() {
    let at = |provider: &str, base: &str, id: &str| json!({ "title": id, "provider": provider, "model": id, "apiBase": base });
    for (config, asked) in [
        (at("openai", "http://localhost:1234/v1/", "gpt-oss-20b"), (0, 0)),
        (at("openai", "http://localhost:1234/v1/", "openai/gpt-oss-20b"), (1, 0)),
        (model("Claude", "anthropic", "claude-sonnet-5-5"), (0, 0)),
        (model("Grok", "knoxchat", "spacexai/grok"), (1, 0)),
        (model("Grok", "openrouter", "spacexai/grok"), (0, 1)),
        (at("openai", "https://gateway.example/v1/", "spacexai/grok"), (1, 0)),
    ] {
        let window = Window::new("file:///w");
        let view = window.chat().await;
        assert!(window.sent("knoxchat/listModels").is_empty() && window.sent("openrouter/listModels").is_empty(), "there is no model");
        assert!(view.store.read(|state| !state.models.knox_chat.models.is_empty()), "the built-in list is there");
        for _ in 0..2 {
            view.use_config(json!({ "models": [config] }));
            settle().await;
        }
        assert_eq!((window.sent("knoxchat/listModels").len(), window.sent("openrouter/listModels").len()), asked, "{config}");
    }
}

#[tokio::test(start_paused = true)]
async fn sign_in() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let knox = |status: Value| window.send(&UiEvent::KnoxOAuth(serde_json::from_value(status).unwrap()));
    let open_router = |status: Value| window.send(&UiEvent::OpenRouterOAuth(serde_json::from_value(status).unwrap()));
    knox(json!({ "state": "success", "account": { "userId": 9, "username": "knox", "tokenId": 1, "connectedAt": 0 } }));
    view.store.read(|state| {
        let status = state.models.knox_oauth.as_ref().unwrap();
        assert_eq!((status.account.as_ref().unwrap().display_handle().as_str(), status.visible_error()), ("@knox", None));
        assert!(state.models.open_router_oauth.as_ref().is_none_or(|status| status.account.is_none()));
    });
    open_router(json!({ "state": "success", "account": { "label": "KnoxCoder", "creatorUserId": "user_abc", "keyHash": "deadbeef", "connectedAt": 0 } }));
    view.store.read(|state| {
        let account = state.models.open_router_oauth.as_ref().unwrap().account.as_ref().unwrap();
        assert_eq!((account.display_handle().as_str(), account.key_hash.as_deref()), ("KnoxCoder", Some("deadbeef")));
    });
    settle().await;
    assert!(!window.sent("knoxchat/listModels").is_empty() && !window.sent("openrouter/listModels").is_empty());
    for state in ["failed", "waiting_for_consent"] {
        knox(json!({ "state": state, "error": "denied" }));
        open_router(json!({ "state": state, "error": "denied" }));
        view.store.read(|it| {
            let (knox, open_router) = (it.models.knox_oauth.as_ref().unwrap(), it.models.open_router_oauth.as_ref().unwrap());
            assert!(knox.account.is_none() && open_router.account.is_none());
            assert_eq!((knox.visible_error().is_some(), open_router.visible_error().is_some()), (state == "failed", state == "failed"));
        });
    }
}

#[tokio::test(start_paused = true)]
async fn adding_a_model_opens_the_settings() {
    let window = Window::new("file:///w");
    window.store(Scope::Profile, keys::UI_STATE, Some(r#"{"addModelModalProvider":"openrouter"}"#));
    let view = window.chat().await;
    let add = || view.store.read(|state| (state.models.add.provider, state.models.add.role, state.models.add.bulk, state.settings.tab, state.route));
    assert_eq!(add().0, CatalogProvider::OpenRouter, "the last provider");
    view.store.update(|state| state.models.add.provider = CatalogProvider::KnoxChat);
    view.open_add_model();
    settle().await;
    assert_eq!(add(), (CatalogProvider::KnoxChat, Some(ModelRole::Chat), true, SettingsTab::Models, Route::Chat));
    assert_eq!(window.commands(), [OPEN_SETTINGS]);
    assert!(!window.sent("config/refreshProfiles").is_empty());
    view.store.update(|state| state.models.add.provider = CatalogProvider::OpenRouter);
    view.close_add_model();
    assert_eq!((add().0, add().1), (CatalogProvider::OpenRouter, None));
    // NP-12: the notification about a quota.
    window.send(&UiEvent::AddApiKey);
    settle().await;
    assert_eq!((add().0, add().1, window.commands().len()), (CatalogProvider::OpenRouter, Some(ModelRole::Chat), 2));
}

const fn preset(title: &'static str, model: &'static str) -> Preset {
    Preset { title, description: "", model_title: title, model, context_length: Some(128_000), system_message: None }
}

fn provider(id: &str) -> &'static Provider {
    crate::models::add::provider(id).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_connected_model_is_selected_in_every_role() {
    let window = Window::new("file:///w");
    window.reply("config/addModel", json!("Anthropic: Claude Haiku 5.5"));
    let (chat, settings) = (window.chat().await, window.open(Some(Route::Config)).await);
    let deepseek = model("DeepSeek V4.1 Flash", "knoxchat", "deepseek/deepseek-v4.1-flash");
    for view in [&chat, &settings] {
        use_models(view, std::slice::from_ref(&deepseek));
    }
    chat.store.update(|state| state.overlay = Some(Overlay::Tools));
    window.forget_sent();
    settings.add_model(provider("knoxchat"), &preset("Anthropic: Claude Haiku 5.5", "anthropic/claude-haiku-5.5")).await;
    settle().await;
    let added = window.sent("config/addModel").remove(0);
    assert_eq!(added["model"]["title"], "Anthropic: Claude Haiku 5.5");
    assert_eq!(added["model"]["roles"], json!(["chat", "edit", "apply", "summarize", "viewRead", "realTimeSearch"]));
    settings.store.read(|state| {
        assert_eq!(state.models.title(), "Anthropic: Claude Haiku 5.5");
        assert!([ModelRole::Chat, ModelRole::Edit].iter().all(|role| state.models.selected_by_role[role] == "Anthropic: Claude Haiku 5.5"));
    });
    assert!(window.sent("config/updateSelectedModel").iter().any(|sent| sent["title"] == "Anthropic: Claude Haiku 5.5" && sent["role"] == "chat"));
    // The chat hears of it with the configuration, and stays as it is.
    let haiku = model("Anthropic: Claude Haiku 5.5", "knoxchat", "anthropic/claude-haiku-5.5");
    chat.use_config(json!({ "models": [deepseek, haiku], "selectedModelByRole": { "chat": haiku } }));
    assert_eq!(
        chat.store.read(|state| (state.models.title().to_string(), state.overlay, state.chat.mode)),
        ("Anthropic: Claude Haiku 5.5".into(), Some(Overlay::Tools), ChatMode::Agent)
    );
}

#[tokio::test(start_paused = true)]
async fn a_model_is_added_once() {
    let window = Window::new("file:///w");
    window.reply("config/addModel", json!("Anthropic: Claude Haiku 5.5"));
    let view = window.open(Some(Route::Config)).await;
    let haiku = model("Anthropic: Claude Haiku 5.5", "openrouter", "anthropic/claude-haiku-5.5");
    use_models(&view, &[model("DeepSeek V4.1 Flash", "knoxchat", "deepseek/deepseek-v4.1-flash"), haiku]);
    let add = async || {
        window.forget_sent();
        view.add_model(provider("openrouter"), &preset("Anthropic: Claude Haiku 5.5", "anthropic/claude-haiku-5.5")).await;
        settle().await;
        window.sent("config/addModel").len()
    };
    assert_eq!(add().await, 0, "it is there");
    assert_eq!(view.store.read(|state| state.models.title().to_string()), "Anthropic: Claude Haiku 5.5");
    use_models(&view, &[]);
    assert_eq!((add().await, add().await), (1, 0));
}

/// Signed in, the host adds the key. One that was typed is stored with the model.
#[tokio::test(start_paused = true)]
async fn keys_of_open_router() {
    let window = Window::new("file:///w");
    let view = window.open(Some(Route::Config)).await;
    let account = json!({ "state": "success", "account": { "label": "KnoxCoder", "creatorUserId": "user_abc", "keyHash": "deadbeef", "connectedAt": 0 } });
    window.send(&UiEvent::OpenRouterOAuth(serde_json::from_value(account).unwrap()));
    let add = async || {
        window.forget_sent();
        use_models(&view, &[]);
        view.add_model(provider("openrouter"), &preset("GPT-4o", "openai/gpt-4o")).await;
        settle().await;
        window.sent("config/addModel").remove(0)["model"].clone()
    };
    let added = add().await;
    assert_eq!((&added["provider"], added.get("apiKey")), (&json!("openrouter"), None));
    window.send(&UiEvent::OpenRouterOAuth(Default::default()));
    view.store.update(|state| state.models.add.draft.insert(crate::models::add::Field::ApiKey, "sk-or-v1-paste".into()));
    assert_eq!(add().await["apiKey"], "sk-or-v1-paste");
}

#[tokio::test(start_paused = true)]
async fn the_mode_of_the_configuration_is_not_the_users() {
    let window = Window::new("file:///clone");
    let session = |mode: &str, reason: &str| json!({ "experimental": { "sessionPermission": { "mode": mode, "reason": reason } } });
    let profile = |mode: &str, reason: &str| profile(session(mode, reason), Value::Null);
    let permission = |view: &Controller| view.chat(|chat| (chat.permission_mode, chat.permission_reason));
    window.reply("config/getSerializedProfileInfo", profile("acceptEdits", "setting"));
    let first = window.chat().await;
    assert_eq!(permission(&first), (PermissionMode::AcceptEdits, Some(PermissionReason::Setting)));
    assert_eq!(window.stored(Scope::Workspace, keys::WORKSPACE_PERMISSION), None);
    first.use_config(session("fullAuto", "default"));
    assert_eq!(permission(&first).0, PermissionMode::AcceptEdits, "a reload does not change this window");

    // Another window takes what the configuration says now.
    window.reply("config/getSerializedProfileInfo", profile("fullAuto", "default"));
    let second = window.chat().await;
    assert_eq!(permission(&second), (PermissionMode::FullAuto, Some(PermissionReason::Default)));
    assert_eq!(window.stored(Scope::Workspace, keys::WORKSPACE_PERMISSION), None);

    first.set_permission_mode(PermissionMode::FullAuto);
    assert_eq!(window.stored(Scope::Workspace, keys::WORKSPACE_PERMISSION).as_deref(), Some("fullAuto"));
    window.reply("config/getSerializedProfileInfo", profile("acceptEdits", "setting"));
    assert_eq!(permission(&*window.chat().await), (PermissionMode::FullAuto, Some(PermissionReason::Saved)));
}

/// I-20.
#[tokio::test(start_paused = true)]
async fn shift_tab_changes_the_permission_mode() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    for expected in [PermissionMode::AcceptEdits, PermissionMode::FullAuto, PermissionMode::AcceptEdits] {
        view.cycle_permission_mode();
        assert_eq!(view.chat(|chat| chat.permission_mode), expected);
    }
    settle().await;
    let event = window.sent("brain/recordSoulEvent").remove(0);
    assert_eq!((&event["policy"], &event["summary"]), (&json!("ask"), &json!("Permission mode → acceptEdits")));
}

#[tokio::test(start_paused = true)]
async fn every_view_follows_the_language() {
    let window = Window::new("file:///w");
    let mut views = vec![window.chat().await];
    for route in [Route::Memory, Route::CheckpointGraph, Route::History, Route::Config] {
        views.push(window.open(Some(route)).await);
    }
    for (index, language) in [(0, Language::Chinese), (2, Language::English)] {
        views[index].set_language(language);
        settle().await;
        assert!(views.iter().all(|view| view.store.read(|state| state.language) == language));
    }
    window.store(Scope::Profile, keys::LANGUAGE, Some("fr"));
    settle().await;
    assert_eq!(views[1].store.read(|state| state.language), Language::English, "there is no French");
}

#[tokio::test(start_paused = true)]
async fn the_chat_uses_what_the_settings_say_about_tools() {
    let window = Window::new("file:///w");
    let (chat, settings) = (window.chat().await, window.open(Some(Route::Config)).await);
    chat.store.update(|state| state.overlay = Some(Overlay::Models));
    settle().await;
    settings.store.update(|state| {
        state.tools.tools = serde_json::from_value(
            json!([{ "type": "function", "function": { "name": "builtin_edit_file" }, "displayTitle": "", "readonly": false, "group": "Built-In" }]),
        )
        .unwrap();
        state.tools.settings.insert("builtin_edit_file".into(), ToolSetting::AllowedWithoutPermission);
    });
    settings.cycle_tool_permission("builtin_edit_file");
    settings.toggle_tool_group("Built-In");
    settle().await;
    for view in [&chat, &settings] {
        view.store.read(|state| {
            assert_eq!(state.tools.settings["builtin_edit_file"], ToolSetting::AllowedWithPermission);
            assert_eq!(state.tools.excluded_groups, ["Built-In"]);
        });
    }
    assert_eq!(chat.store.read(|state| (state.overlay, state.chat.mode)), (Some(Overlay::Models), ChatMode::Agent));
    let saved = window.saved(Scope::Profile, keys::UI_STATE);
    assert_eq!((&saved["toolSettings"]["builtin_edit_file"], &saved["overlay"]), (&json!("allowedWithPermission"), &json!("models")));
}

#[tokio::test(start_paused = true)]
async fn marked_commands_are_shared_and_recent_ones_stay() {
    let window = Window::new("file:///w");
    window.reply("config/listProfiles", json!({ "profiles": [{ "id": "local", "title": "Local" }], "selectedProfileId": "local" }));
    window.store(Scope::Profile, keys::PROFILE_PREFERENCES, Some(r#"{"local":{"recentSlashCommands":["ship"],"bookmarkedSlashCommands":[]}}"#));
    let (chat, settings) = (window.chat().await, window.open(Some(Route::Config)).await);
    chat.toggle_bookmark("ship");
    settle().await;
    settings.toggle_bookmark("commit");
    settle().await;
    for view in [&chat, &settings] {
        view.store.read(|state| {
            assert_eq!(state.settings.bookmarked_commands, ["ship", "commit"]);
            assert_eq!(state.settings.recent_commands, ["ship"], "{:?}", state.locked_route);
        });
    }
}

#[tokio::test(start_paused = true)]
async fn the_models_tab() {
    let window = Window::new("file:///w");
    let (chat, settings) = (window.chat().await, window.open(Some(Route::Config)).await);
    chat.store.update(|state| state.overlay = Some(Overlay::Tools));
    window.forget_sent();
    settings.set_settings_tab(SettingsTab::Models);
    settle().await;
    for name in ["config/refreshProfiles", "knoxchat/listModels", "openrouter/listModels"] {
        assert!(!window.sent(name).is_empty(), "{name}");
    }
    settings.open_add_model();
    settle().await;
    assert_eq!(window.commands(), Vec::<String>::new(), "it is open");
    let grok = model("Grok", "knoxchat", "spacexai/grok");
    use_models(&settings, &[model("GPT-4o", "knoxchat", "openai/gpt-4o"), grok.clone()]);
    settings.select_model(Some("Grok"));
    settle().await;
    assert!(window.sent("config/updateSelectedModel").iter().any(|sent| sent["title"] == "Grok"));
    chat.use_config(json!({ "models": [grok], "selectedModelByRole": { "chat": grok } }));
    assert_eq!(chat.store.read(|state| (state.models.title().to_string(), state.overlay)), ("Grok".into(), Some(Overlay::Tools)));

    settings.store.update(|state| state.models.add.provider = CatalogProvider::OpenRouter);
    settle().await;
    assert_eq!(chat.store.read(|state| state.models.add.provider), CatalogProvider::OpenRouter);
    let saved = window.saved(Scope::Profile, keys::UI_STATE);
    assert_eq!([&saved["addModelModalProvider"], &saved["settingsTab"], &saved["overlay"]], ["openrouter", "models", "tools"]);
}

#[tokio::test(start_paused = true)]
async fn a_catalog_model_fills_in_its_limits() {
    let window = Window::new("file:///w");
    window.reply("config/addModel", json!("GPT-4o"));
    let view = window.open(Some(Route::Config)).await;
    let entry = CatalogModel { title: "GPT-4o".into(), model: "openai/gpt-4o".into(), context_length: 128_000, ..CatalogModel::default() };
    view.add_catalog_model(provider("openrouter"), &entry).await;
    let added = window.sent("config/addModel").remove(0);
    assert_eq!((&added["model"]["model"], &added["model"]["contextLength"]), (&json!("openai/gpt-4o"), &json!(128_000)));
}

#[tokio::test(start_paused = true)]
async fn efforts_belong_to_a_model() {
    let window = Window::new("file:///w");
    let view = window.chat().await;
    let reasoning = |title: &str| json!({ "title": title, "provider": "knoxchat", "model": title, "supportedParameters": ["reasoning_effort"] });
    use_models(&view, &[reasoning("a"), reasoning("b")]);
    let effort = || view.store.read(|state| state.models.reasoning_effort.clone());
    view.select_model(Some("a"));
    view.set_reasoning_effort("high");
    view.select_model(Some("b"));
    view.set_reasoning_effort("low");
    view.cycle_model(true);
    assert_eq!((view.store.read(|state| state.models.title().to_string()), effort().as_deref()), ("a".into(), Some("high")));
    view.cycle_model(true);
    assert_eq!(effort().as_deref(), Some("low"));
}

#[tokio::test(start_paused = true)]
async fn a_profile_of_the_agent_writes_its_defaults() {
    let window = Window::new("file:///w");
    let view = window.open(Some(Route::Config)).await;
    view.set_agent_profile(knox_types::AgentProfile::Rust);
    settle().await;
    let values = window.sent("config/updateSharedConfig").remove(0)["values"].clone();
    let expected = json!({ "agentProfile": "rust", "agentDoomLoopThreshold": 4, "agentVerifyMode": "command", "agentVerifyCommand": "cargo check --workspace --all-targets" });
    assert_eq!((values, view.store.read(|state| state.settings.agent_doom_loop_threshold)), (expected, 4));
}

#[tokio::test(start_paused = true)]
async fn buttons_of_the_accounts() {
    let window = Window::new("file:///w");
    let view = window.open(Some(Route::Config)).await;
    window.forget_sent();
    for provider in [CatalogProvider::KnoxChat, CatalogProvider::OpenRouter] {
        view.start_sign_in(provider);
        view.cancel_sign_in(provider);
        view.sign_out(provider);
    }
    settle().await;
    let sent: Vec<_> = locked(&window.sent).iter().map(|(name, _)| *name).collect();
    let expected = [
        "knoxchat/oauth/start",
        "knoxchat/oauth/cancel",
        "knoxchat/oauth/signOut",
        "openrouter/oauth/start",
        "openrouter/oauth/cancel",
        "openrouter/oauth/signOut",
    ];
    assert_eq!(sent, expected);
}
