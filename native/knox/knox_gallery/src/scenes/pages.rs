// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The smaller pages.

use knox_types::protocol::oauth::OAuthState;
use knox_view::State;
use knox_view::models::catalog::fallback_models;
use knox_view::state::Route;
use knox_view::state::models::{CatalogModel, Pricing};

use super::{Scene, parse};

pub const SCENES: &[Scene] = &[
    Scene { name: "stats", route: None, set: |state| state.route = Route::Stats, draw: None },
    Scene { name: "config-errors", route: None, set: errors, draw: None },
    Scene { name: "add-model", route: None, set: |state| state.route = Route::AddModel, draw: None },
    Scene { name: "provider-knoxchat", route: None, set: |state| provider(state, "knoxchat"), draw: None },
    Scene { name: "provider-openrouter", route: None, set: |state| provider(state, "openrouter"), draw: None },
    Scene { name: "provider-openai", route: None, set: |state| provider(state, "openai"), draw: None },
    Scene { name: "batch-diff", route: None, set: batch, draw: None },
    Scene { name: "batch-diff-empty", route: None, set: |state| state.route = Route::BatchDiff, draw: None },
];

fn errors(state: &mut State) {
    state.route = Route::ConfigError;
    state.settings.errors = parse!([
        { "fatal": false, "message": "The model \"Fixture: Large Model 5\" has no API key." },
        { "fatal": true, "message": "config.yaml, line 12: this is not a list: models" },
    ]);
}

pub fn catalogs(state: &mut State) {
    let model = |index: usize| CatalogModel {
        title: format!("Fixture: Model {index}{}", if index % 3 == 0 { " With a Name That Is Long" } else { "" }),
        model: format!("fixture/model-{index}"),
        context_length: 128_000 * (1 + index as u64 % 8),
        max_tokens: Some(32_000),
        category: Some(["Fixture", "Example", "Sample"][index % 3].into()),
        supports_tools: true,
        supports_reasoning: index % 2 == 0,
        supports_web_search: index % 5 == 0,
        modalities: Some(vec!["text".into(), "image".into()]),
        pricing: Some(Pricing { prompt_per_1k: 0.0004, completion_per_1k: 0.002 }),
        ..CatalogModel::default()
    };
    let models = &mut state.models;
    models.models = vec![parse!({ "title": "Fixture: Model 1", "provider": "knoxchat", "model": "fixture/model-1" })];
    models.knox_chat.models = fallback_models().into_iter().chain((0..30).map(model)).collect();
    models.open_router.models = (0..400).map(model).collect();
    models.knox_oauth = Some(parse!({ "state": "success", "account": { "userId": 1, "username": "fixture", "tokenId": 1, "connectedAt": 1 } }));
}

fn provider(state: &mut State, id: &str) {
    catalogs(state);
    (state.route, state.provider_name) = (Route::AddModelProvider, Some(id.into()));
    state.models.open_router_oauth = Some(parse!({ "state": "failed", "error": "timeout" }));
    if id == "openrouter" {
        state.models.knox_oauth = Some(knox_types::protocol::oauth::OAuthStatus { state: OAuthState::WaitingForConsent, error: None, account: None });
    }
}

fn batch(state: &mut State) {
    state.route = Route::BatchDiff;
    let file = |path: &str, changes: u32, selected: bool| serde_json::json!({ "filepath": format!("file:///tmp/knox-fixture/{path}"), "numDiffs": changes, "selected": selected });
    let mut files = vec![
        file("src/list.rs", 3, true),
        file("src/view/a_module_with_a_rather_long_name/mod.rs", 12, true),
        file("Cargo.toml", 1, false),
        file("docs/a page with spaces.md", 2, false),
    ];
    files.extend((0..40).map(|index| file(&format!("src/generated/part_{index}.rs"), 1, false)));
    state.panels.pending_files = parse!(files);
}
