// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The model lists of KnoxChat and OpenRouter: limits, capabilities and prices. A list is kept for a day in memory and as
//! `knoxChatModelsCache.json` / `openrouterModelsCache.json`, and the last good one is used while the network is down
//! (`core/llm/knoxChatModels.ts`, `openrouterModels.ts` and their `*Disk.ts`).

pub mod capabilities;
pub mod effort;
mod metadata;
pub mod pricing;

pub use metadata::ModelMetadata;
pub(crate) use metadata::number;

use crate::http::attribution::OPENROUTER_ATTRIBUTION;
use crate::http::{Http, Request};
use crate::oauth::session::{SessionKey, SessionKeys};
use anyhow::{Result, bail};
use futures::future::join_all;
use knox_types::{CancellationToken, ModelDescription};
use knox_util::i18n::{t, t_with};
use knox_util::log::Logger;
use knox_util::{atomic, clock, hosts, js, paths};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

const LOG: Logger = Logger("models");

/// With prices, modalities and capabilities.
pub const KNOX_CHAT_MODELS_URL: &str = "https://api.knoxos.com/v1/models?interactive=true";
pub const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models";

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Loading the config waits for a list, so a network that swallows packets must not hold it up for long.
const FETCH_LIMIT: Duration = Duration::from_secs(30);

pub type Models = Arc<[Arc<ModelMetadata>]>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    KnoxChat,
    OpenRouter,
}

impl Source {
    fn file(self) -> &'static str {
        match self {
            Self::KnoxChat => "knoxChatModelsCache.json",
            Self::OpenRouter => "openrouterModelsCache.json",
        }
    }
}

/// A list as it is saved.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    version: u32,
    saved_at: i64,
    models: Vec<ModelMetadata>,
}

#[derive(Default)]
struct State {
    models: Models,
    saved_at: i64,
    /// The file was looked at.
    read: bool,
}

pub struct Catalog {
    source: Source,
    url: String,
    key: SessionKey,
    http: Http,
    state: Mutex<State>,
    fetching: tokio::sync::Mutex<()>,
    fetches: AtomicU64,
}

impl Catalog {
    pub fn knoxchat(url: &str) -> Self {
        Self::new(Source::KnoxChat, url, SessionKey::default())
    }

    /// `key` goes with the request when somebody is signed in; the list is public.
    pub fn openrouter(url: &str, key: SessionKey) -> Self {
        Self::new(Source::OpenRouter, url, key)
    }

    fn new(source: Source, url: &str, key: SessionKey) -> Self {
        Self {
            source,
            url: url.into(),
            key,
            http: Http::default(),
            state: Mutex::default(),
            fetching: tokio::sync::Mutex::default(),
            fetches: AtomicU64::new(0),
        }
    }

    /// The state with the last good list of the disk, which is read once.
    fn state(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.read && state.models.is_empty() {
            state.read = true;
            let file = paths::global().join(self.source.file());
            // A file that is missing or broken is replaced by the next request.
            let saved = std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice::<Saved>(&bytes).ok());
            if let Some(saved) = saved.filter(|saved| saved.version == 1) {
                state.models = self.adopt(saved.models);
                state.saved_at = saved.saved_at;
            }
        }
        state
    }

    fn adopt(&self, mut models: Vec<ModelMetadata>) -> Models {
        if self.source == Source::OpenRouter {
            apply_alias_prices(&mut models);
        }
        models.into_iter().map(Arc::new).collect()
    }

    /// Takes a list somebody else fetched, and saves it.
    pub fn seed(&self, models: Vec<ModelMetadata>) {
        if models.is_empty() {
            return;
        }
        let (models, saved_at) = (self.adopt(models), clock::now_ms());
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = State { models: models.clone(), saved_at, read: true };
        let saved = Saved { version: 1, saved_at, models: models.iter().map(|model| (**model).clone()).collect() };
        let written = js::stringify(&saved).map_err(anyhow::Error::from).and_then(|text| Ok(atomic::write(&paths::global().join(self.source.file()), text)?));
        if let Err(error) = written {
            LOG.debug(format!("the model list was not saved: {error}"));
        }
    }

    pub fn find(&self, model: &str) -> Option<Arc<ModelMetadata>> {
        self.state().models.iter().find(|entry| entry.is(model)).cloned()
    }

    fn fresh(&self) -> Option<Models> {
        let state = self.state();
        (!state.models.is_empty() && clock::now_ms() - state.saved_at < DAY_MS).then(|| state.models.clone())
    }

    /// The list, from the network when the one here is older than a day. Never fails: the last good list is better than none.
    pub async fn models(&self) -> Models {
        if let Some(models) = self.fresh() {
            return models;
        }
        let before = self.fetches.load(Ordering::Acquire);
        let _one_at_a_time = self.fetching.lock().await;
        // Whoever waited takes the result of the request it waited for, also when that failed.
        if self.fetches.load(Ordering::Acquire) == before {
            match tokio::time::timeout(FETCH_LIMIT, self.fetch()).await {
                Ok(Ok(models)) => self.seed(models),
                Ok(Err(error)) => LOG.warn(format!("{} {error}", self.failure())),
                Err(_) => LOG.warn(format!("{} no answer in time", self.failure())),
            }
            self.fetches.fetch_add(1, Ordering::Release);
        }
        let models = self.state().models.clone();
        if models.is_empty() && self.source == Source::OpenRouter { fallback_models() } else { models }
    }

    fn failure(&self) -> String {
        t(match self.source {
            Source::KnoxChat => "failedToFetchKnoxChatModels",
            Source::OpenRouter => "failedToFetchOpenRouterModels",
        })
    }

    async fn fetch(&self) -> Result<Vec<ModelMetadata>> {
        let mut request = Request::get(&self.url);
        if self.source == Source::OpenRouter {
            request = request.header("User-Agent", "KnoxCoder");
            request.headers.extend(OPENROUTER_ATTRIBUTION.iter().map(|(name, value)| ((*name).to_string(), (*value).to_string())));
            if let Some(key) = self.key.get() {
                request = request.header("Authorization", format!("Bearer {key}"));
            }
        }
        let response = self.http.send(request, &CancellationToken::new()).await?;
        if !response.status().is_success() {
            bail!(t_with("failedToFetchModels", &[("status", &response.status().canonical_reason().unwrap_or_default())]));
        }
        Ok(listed(response.json().await?))
    }
}

/// The entries of an answer of `/models`.
pub(crate) fn listed(mut answer: Value) -> Vec<ModelMetadata> {
    match answer.get_mut("data").map(Value::take) {
        Some(Value::Array(models)) => models.into_iter().map(ModelMetadata).collect(),
        _ => Vec::new(),
    }
}

/// Coding models to choose from while the list of OpenRouter cannot be reached.
fn fallback_models() -> Models {
    [("anthropic/claude-sonnet-5.5", "Claude Sonnet 5.5"), ("openai/gpt-6.1-sol", "GPT-6.1 Sol"), ("google/gemini-3.8-flash", "Gemini 3.8 Flash")]
        .into_iter()
        .map(|(id, name)| Arc::new(ModelMetadata(json!({"id": id, "name": name, "supported_parameters": ["tools", "tool_choice"]}))))
        .collect()
}

/// OpenRouter lists a model with the usual price, and a `~…-latest` alias of it with the lowest one, which is what its
/// website shows and what is billed. The model takes the price of its alias when that is lower.
fn apply_alias_prices(models: &mut [ModelMetadata]) {
    fn sum(model: &ModelMetadata) -> f64 {
        model.price("prompt").zip(model.price("completion")).map_or(f64::INFINITY, |(prompt, completion)| prompt + completion)
    }
    let mut lowest: HashMap<String, (f64, Value)> = HashMap::new();
    for model in &*models {
        let Some(target) = model.0["alias_target"]["slug"].as_str().filter(|slug| !slug.is_empty()) else { continue };
        let price = sum(model);
        if price < lowest.get(target).map_or(f64::INFINITY, |(price, _)| *price) {
            lowest.insert(target.into(), (price, model.0["pricing"].clone()));
        }
    }
    for model in models {
        if let Some((price, pricing)) = lowest.get(model.id())
            && *price < sum(model)
        {
            model.0["pricing"] = pricing.clone();
        }
    }
}

/// Lists of other OpenAI-compatible servers, by address and key.
#[derive(Default)]
struct HostLists(Mutex<HashMap<String, Arc<HostList>>>);

struct HostList {
    at: i64,
    models: tokio::sync::OnceCell<Models>,
}

pub struct Catalogs {
    pub knox: Catalog,
    pub openrouter: Catalog,
    hosts: HostLists,
}

impl Default for Catalogs {
    fn default() -> Self {
        Self::new(&SessionKeys::default())
    }
}

impl Catalogs {
    pub fn new(keys: &SessionKeys) -> Self {
        Self::with_urls(KNOX_CHAT_MODELS_URL, OPENROUTER_MODELS_URL, keys)
    }

    pub fn with_urls(knox: &str, openrouter: &str, keys: &SessionKeys) -> Self {
        Self { knox: Catalog::knoxchat(knox), openrouter: Catalog::openrouter(openrouter, keys.openrouter.clone()), hosts: HostLists::default() }
    }

    /// The entry of a model whose provider has a list here.
    pub(crate) fn entry(&self, provider: &str, model: &str) -> Option<Arc<ModelMetadata>> {
        match provider {
            "knoxchat" => self.knox.find(model),
            "openrouter" => self.openrouter.find(model),
            _ => None,
        }
    }

    /// Fills limits, capabilities, parameters and modalities of configured models from the live lists. Only the lists of their providers are
    /// asked for.
    pub async fn enrich(&self, models: &mut [ModelDescription]) {
        let used = [(&self.knox, hosts::is_of_knox as fn(&ModelDescription) -> bool), (&self.openrouter, hosts::is_of_openrouter)];
        let used: Vec<_> = used.into_iter().filter(|(_, is_of)| models.iter().any(is_of)).collect();
        let lists = join_all(used.iter().map(|(catalog, _)| catalog.models())).await;
        for ((_, is_of), entries) in used.into_iter().zip(lists) {
            for model in models.iter_mut().filter(|model| is_of(model)) {
                if let Some(entry) = entries.iter().find(|entry| entry.is(&model.model)) {
                    entry.enrich(model);
                }
            }
        }
    }

    /// The list of the server a model runs on, asked for once a day. A server without one stays without for as long.
    pub(crate) async fn of_host(&self, url: &str, key: Option<&str>, fetch: impl Future<Output = Result<Vec<ModelMetadata>>>) -> Models {
        let list = {
            let mut lists = self.hosts.0.lock().unwrap_or_else(PoisonError::into_inner);
            let now = clock::now_ms();
            let new = || Arc::new(HostList { at: now, models: tokio::sync::OnceCell::new() });
            let entry = lists.entry(format!("{url}::{}", key.unwrap_or_default())).or_insert_with(new);
            if now - entry.at >= DAY_MS {
                *entry = new();
            }
            entry.clone()
        };
        let load = async {
            let models = fetch.await.unwrap_or_else(|error| {
                LOG.debug(format!("Unable to load model metadata from {url}: {error}"));
                Vec::new()
            });
            models.into_iter().map(Arc::new).collect()
        };
        list.models.get_or_init(|| load).await.clone()
    }

    /// Keeps the shared lists as new as what a model's own server answered.
    pub(crate) fn seed_from_host(&self, model: &ModelDescription, models: &[ModelMetadata]) {
        if hosts::is_of_knox(model) {
            self.knox.seed(models.to_vec());
        } else if hosts::is_of_openrouter(model) {
            self.openrouter.seed(models.to_vec());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Reply, Server};
    use knox_util::testing::GlobalDir;

    fn entry(id: &str) -> ModelMetadata {
        ModelMetadata(json!({"id": id, "supported_parameters": ["tools"]}))
    }

    #[test]
    fn addresses_and_files_stay() {
        assert_eq!(KNOX_CHAT_MODELS_URL, "https://api.knoxos.com/v1/models?interactive=true");
        assert_eq!(OPENROUTER_MODELS_URL, "https://openrouter.ai/api/v1/models");
        assert_eq!((Source::KnoxChat.file(), Source::OpenRouter.file()), ("knoxChatModelsCache.json", "openrouterModelsCache.json"));
    }

    #[test]
    fn a_seeded_list_is_saved_and_read_by_the_next_start() {
        let dir = GlobalDir::new();
        let catalogs = Catalogs::default();
        assert!(catalogs.knox.find("openai/gpt").is_none());
        catalogs.knox.seed(vec![entry("openai/gpt")]);
        catalogs.openrouter.seed(vec![entry("anthropic/claude")]);
        // The lists do not mix.
        assert!(catalogs.openrouter.find("openai/gpt").is_none() && catalogs.knox.find("anthropic/claude").is_none());

        let restarted = Catalogs::default();
        assert_eq!(restarted.knox.find("openai/gpt").unwrap().id(), "openai/gpt");
        assert_eq!(restarted.openrouter.find("anthropic/claude").unwrap().id(), "anthropic/claude");

        for broken in ["{", r#"{"version":2,"savedAt":1,"models":[{"id":"x"}]}"#, r#"{"version":1,"savedAt":"1","models":[{"id":"x"}]}"#] {
            std::fs::write(dir.path().join("knoxChatModelsCache.json"), broken).unwrap();
            assert!(Catalogs::default().knox.find("x").is_none());
        }
    }

    #[test]
    fn a_file_of_the_typescript_version_is_read() {
        let dir = GlobalDir::new();
        std::fs::write(dir.path().join("knoxChatModelsCache.json"), r#"{"version":1,"savedAt":1791400000000,"models":[{"id":"a/b","root":"b"}]}"#).unwrap();
        assert_eq!(Catalogs::default().knox.find("b").unwrap().id(), "a/b");
    }

    #[test]
    fn a_model_takes_the_lower_price_of_its_alias() {
        let mut models = vec![
            ModelMetadata(
                json!({"id": "z-ai/glm-5.3-flash", "pricing": {"prompt": "0.00000015", "completion": "0.0000005", "input_cache_read": "0.00000003"}}),
            ),
            ModelMetadata(json!({"id": "~z-ai/glm-flash-latest", "alias_target": {"slug": "z-ai/glm-5.3-flash"},
                "pricing": {"prompt": "0.00000002", "completion": "0.0000002475", "input_cache_read": "0.00000001"}})),
            ModelMetadata(json!({"id": "~z-ai/dear-latest", "alias_target": {"slug": "z-ai/glm-5.3-flash"}, "pricing": {"prompt": "1", "completion": "1"}})),
            ModelMetadata(json!({"id": "~no-price", "alias_target": {"slug": "z-ai/glm-5.3-flash"}})),
        ];
        apply_alias_prices(&mut models);
        let low = json!({"prompt": "0.00000002", "completion": "0.0000002475", "input_cache_read": "0.00000001"});
        assert_eq!((&models[0].0["pricing"], &models[1].0["pricing"]), (&low, &low));
        assert_eq!(models[2].0["pricing"]["prompt"], "1");
        assert!(models[3].0.get("pricing").is_none());
    }

    #[tokio::test]
    async fn one_request_fills_the_list_for_a_day() {
        let _dir = GlobalDir::new();
        let server = Server::start(|_| Reply::json(json!({"data": [{"id": "a"}]}))).await;
        let keys = SessionKeys::default();
        let catalogs = Catalogs::with_urls(&server.url("/knox"), &server.url("/or"), &keys);
        let (first, second) = tokio::join!(catalogs.openrouter.models(), catalogs.openrouter.models());
        assert_eq!((first.len(), second.len(), server.count()), (1, 1, 1));
        let request = server.last();
        assert_eq!((request.header("authorization"), request.header("user-agent")), (None, Some("KnoxCoder")));
        assert_eq!(request.header("x-openrouter-title"), Some("KnoxCoder"));
        assert!(request.header("http-referer").is_some());

        // The file is as old as the list.
        keys.openrouter.set(Some("sk-or-test"));
        let restarted = Catalogs::with_urls(&server.url("/knox"), &server.url("/or"), &keys);
        assert_eq!((restarted.openrouter.models().await.len(), server.count()), (1, 1));
        clock::set_for_test(Some(clock::now_ms() + DAY_MS));
        assert_eq!((restarted.openrouter.models().await.len(), server.count()), (1, 2));
        assert_eq!(server.last().header("authorization"), Some("Bearer sk-or-test"));
        clock::set_for_test(None);
    }

    #[tokio::test]
    async fn a_failure_leaves_the_last_good_list() {
        let _dir = GlobalDir::new();
        let server = Server::start(|_| Reply::status(500, "no")).await;
        let catalogs = Catalogs::with_urls(&server.url("/knox"), &server.url("/or"), &SessionKeys::default());
        assert!(catalogs.knox.models().await.is_empty());
        let fallback: Vec<String> = catalogs.openrouter.models().await.iter().map(|model| model.id().into()).collect();
        assert_eq!(fallback, ["anthropic/claude-sonnet-5.5", "openai/gpt-6.1-sol", "google/gemini-3.8-flash"]);
        // What is only a fallback is not known for sure.
        assert!(catalogs.openrouter.find("openai/gpt-6.1-sol").is_none());

        clock::set_for_test(Some(1000));
        catalogs.knox.seed(vec![entry("old")]);
        clock::set_for_test(None);
        assert_eq!(catalogs.knox.models().await[0].id(), "old");
    }

    #[tokio::test]
    async fn only_models_of_a_list_are_enriched() {
        let _dir = GlobalDir::new();
        let catalogs = Catalogs::with_urls("http://127.0.0.1:1", "http://127.0.0.1:1", &SessionKeys::default());
        catalogs.knox.seed(vec![ModelMetadata(json!({"id": "m", "context_length": 1000}))]);
        catalogs.openrouter.seed(vec![ModelMetadata(json!({"id": "m", "context_length": 2000}))]);
        let model = |provider: &str, api_base: Option<&str>| ModelDescription {
            provider: provider.into(),
            model: "m".into(),
            api_base: api_base.map(str::to_string),
            ..Default::default()
        };
        let mut models = [
            model("knoxchat", None),
            model("openrouter", Some("https://openrouter.ai/api/v1/")),
            model("openai", Some("https://openrouter.ai/api/v1/")),
            model("openai", Some("https://api.knoxos.com/v1/")),
            model("openai", None),
        ];
        catalogs.enrich(&mut models).await;
        assert_eq!(models.map(|model| model.context_length), [Some(1000), Some(2000), Some(2000), Some(1000), None]);
    }

    #[tokio::test]
    async fn only_the_lists_of_configured_providers_are_asked_for() {
        let list = async || Server::start(|_| Reply::json(json!({"data": [{"id": "vendor/m", "context_length": 9000}]}))).await;
        for (provider, api_base, asked) in
            [("openai", Some("http://localhost:1234/v1/"), (0, 0)), ("anthropic", None, (0, 0)), ("knoxchat", None, (1, 0)), ("openrouter", None, (0, 1))]
        {
            let _dir = GlobalDir::new();
            let (knox, openrouter) = (list().await, list().await);
            let catalogs = Catalogs::with_urls(&knox.url("/models"), &openrouter.url("/models"), &SessionKeys::default());
            let mut models =
                [ModelDescription { provider: provider.into(), model: "vendor/m".into(), api_base: api_base.map(Into::into), ..Default::default() }];
            catalogs.enrich(&mut models).await;
            assert_eq!((knox.count(), openrouter.count()), asked, "{provider}");
            assert_eq!(models[0].context_length, (asked != (0, 0)).then_some(9000));
        }
    }

    #[tokio::test]
    async fn the_list_of_a_server_is_asked_for_once() {
        let catalogs = Catalogs::default();
        let answer = async || Ok(vec![entry("x")]);
        assert_eq!(catalogs.of_host("http://a", Some("k"), answer()).await.len(), 1);
        assert_eq!(catalogs.of_host("http://a", Some("k"), async { bail!("not asked") }).await.len(), 1);
        assert_eq!(catalogs.of_host("http://a", None, async { bail!("refused") }).await.len(), 0);
        assert_eq!(catalogs.of_host("http://a", None, answer()).await.len(), 0);
    }
}
