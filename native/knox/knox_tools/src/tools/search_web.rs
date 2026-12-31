// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `builtin_search_web` (`implementations/searchWeb.ts`): Knox's search endpoint, or the search of the model's provider.

use crate::context::ToolContext;
use crate::tool::{Args, BUILT_IN_GROUP, BuiltinTool, Spec, required};
use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use knox_config::tool_names;
use knox_types::{CancellationToken, CompletionOptions, ContextItem, Llm};
use knox_util::i18n::{t, t_with};
use serde_json::json;
use std::time::Duration;

const RESULTS: usize = 5;

pub struct SearchWeb;

#[async_trait]
impl BuiltinTool for SearchWeb {
    fn spec(&self) -> Spec {
        Spec {
            name: tool_names::SEARCH_WEB,
            titles: ["webSearch", "wouldLikeToSearchWeb", "isSearchingWeb", "hasSearchedWeb"],
            readonly: true,
            group: BUILT_IN_GROUP,
            description: "Performs a live web search via the retrieval endpoint (or provider-native web_search when retrieval is unavailable and the model supports it). Returns real search results — not model guesswork. Use only when external, up-to-date information is required; common programming questions usually do not need web search. Prefer the Web Search toggle when the chat model advertises native web_search.".into(),
            parameters: json!({
                "type": "object",
                "required": ["query"],
                "properties": {"query": {"type": "string", "description": "Natural language search keywords"}},
            }),
        }
    }

    fn aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[("query", &["q", "search", "prompt"])]
    }

    fn timeout(&self, _args: &Args) -> Option<Duration> {
        Some(Duration::from_secs(20))
    }

    async fn run(&self, args: Args, cx: &ToolContext) -> Result<Vec<ContextItem>> {
        let query = required(&args, "query")?;
        let found = match &cx.services.web_search {
            Some(service) => service.search(query, RESULTS).await,
            None => Err(anyhow!("The search service is not available")),
        };
        let error = match found {
            Ok(items) => return Ok(items),
            Err(error) => error,
        };
        by_model(&*cx.llm, query, cx.cancel.clone(), &error).await
    }
}

/// The search of the model's provider, when Knox's own failed with `error`.
pub async fn by_model(llm: &dyn Llm, query: &str, cancel: CancellationToken, error: &anyhow::Error) -> Result<Vec<ContextItem>> {
    // Text of a model that cannot search would be guesswork, so it never stands for results.
    if !llm.supports_web_search() {
        bail!(t_with("webSearchFailed", &[("error", &format!("{error}. {}", t("webSearchNoHallucinationFallback")))]));
    }
    let prompt = format!("Search the web for: \"{query}\"\n\nProvide up-to-date information with facts and sources when available.");
    let options = CompletionOptions { web_search: Some(true), ..CompletionOptions::default() };
    match llm.complete(prompt, cancel, options).await {
        Ok(answer) => Ok(vec![ContextItem::new(
            t("providerNativeWebSearchResults"),
            t_with("providerNativeWebSearchDescription", &[("query", &query)]),
            format!("{}\n\n{answer}", t("providerNativeWebSearchNotice")),
        )]),
        Err(native) => bail!(t_with("webSearchFailed", &[("error", &format!("{error}; native web search also failed: {native}"))])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{Services, WebSearch};
    use crate::testing::{MemoryIde, TestLlm, context, run};
    use knox_types::{ModelCapability, ModelDescription};
    use std::sync::Arc;

    struct Endpoint(Option<ContextItem>);

    #[async_trait]
    impl WebSearch for Endpoint {
        async fn search(&self, _query: &str, count: usize) -> Result<Vec<ContextItem>> {
            assert_eq!(count, 5);
            Ok(vec![self.0.clone().ok_or_else(|| anyhow!("endpoint down"))?])
        }
    }

    fn with_search(description: ModelDescription, answers: &[&str], found: Option<ContextItem>) -> (ToolContext, Arc<TestLlm>) {
        let answers = answers.iter().map(|answer| answer.to_string()).collect::<Vec<_>>();
        let llm = Arc::new(TestLlm { description, answers: std::sync::Mutex::new(answers.into()), ..TestLlm::default() });
        let services = Services { web_search: Some(Arc::new(Endpoint(found))), ..Services::default() };
        (ToolContext { llm: Arc::clone(&llm) as _, services: Arc::new(services), ..context(MemoryIde::with([])) }, llm)
    }

    fn searching() -> [ModelDescription; 2] {
        [
            ModelDescription { capabilities: Some(ModelCapability { web_search: Some(true), ..Default::default() }), ..Default::default() },
            ModelDescription { supported_parameters: Some(vec!["web_search".into()]), ..Default::default() },
        ]
    }

    #[tokio::test]
    async fn results_of_the_endpoint_come_first() {
        let item = ContextItem::new("Result", "desc", "live hit");
        let (cx, llm) = with_search(searching()[0].clone(), &["not used"], Some(item.clone()));
        assert_eq!(run(&SearchWeb, json!({"q": "vite"}), &cx).await.unwrap(), [item]);
        assert_eq!(llm.answers.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_model_that_can_search_helps_out_under_its_name() {
        for model in searching() {
            let (cx, llm) = with_search(model, &["native answer with sources"], None);
            let item = run(&SearchWeb, json!({"query": "rust async"}), &cx).await.unwrap().remove(0);
            assert_eq!(item.name, "Provider Web Search");
            assert!(item.content.starts_with("[Provider-native web search") && item.content.ends_with("]\n\nnative answer with sources"));
            assert!(llm.prompts.lock().unwrap()[0].starts_with("Search the web for: \"rust async\""));
            assert_eq!(llm.options.lock().unwrap().web_search, Some(true));
        }
    }

    #[tokio::test]
    async fn other_models_are_not_asked() {
        let model = ModelDescription { capabilities: Some(ModelCapability { web_search: Some(false), ..Default::default() }), ..Default::default() };
        for model in [model, ModelDescription::default()] {
            let (cx, llm) = with_search(model, &["fiction"], None);
            let error = run(&SearchWeb, json!({"query": "secret facts"}), &cx).await.unwrap_err().to_string();
            assert!(error.starts_with("Web search failed: endpoint down. The retrieval endpoint failed"), "{error}");
            assert_eq!(llm.answers.lock().unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn both_errors_are_reported() {
        let (cx, _) = with_search(searching()[0].clone(), &[], None);
        let error = run(&SearchWeb, json!({"query": "x"}), &cx).await.unwrap_err().to_string();
        assert!(error.starts_with("Web search failed: endpoint down; native web search also failed: "), "{error}");
    }
}
