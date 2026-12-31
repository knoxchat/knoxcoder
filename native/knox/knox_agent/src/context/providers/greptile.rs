// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@greptile`: an answer about the repository on GitHub (`GreptileContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe, first_folder};
use crate::context::web::{self, Reach};
use anyhow::{Context as _, Result, anyhow, ensure};
use async_trait::async_trait;
use knox_config::fetch::Request;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;
use knox_util::log::Logger;
use knox_util::{git, js};
use serde_json::{Value, json};

const LOG: Logger = Logger("@greptile");

pub struct Greptile {
    token: Option<String>,
    github_token: Option<String>,
}

fn from_environment(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

impl Greptile {
    pub fn new(params: &Params) -> Self {
        Self { token: params.text("GreptileToken"), github_token: params.text("GithubToken") }
    }
}

fn item(source: &Value) -> ContextItem {
    let [file, first, last, summary] = ["filepath", "linestart", "lineend", "summary"].map(|key| web::text(source, key));
    let name = file.rsplit(['/', '\\']).next().unwrap_or_default().to_string();
    let content = format!("File: {file}\nLines: {first}-{last}\n\n{summary}");
    ContextItem::new(name, file, content)
}

#[async_trait]
impl ContextProvider for Greptile {
    fn description(&self) -> ContextProviderDescription {
        describe("greptile", "Greptile", t("insertQueryToGreptile"), ContextProviderType::Query)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let token = self.token.clone().or_else(|| from_environment("GREPTILE_AUTH_TOKEN")).with_context(|| t("greptileTokenNotFound"))?;
        let github_token = self.github_token.clone().or_else(|| from_environment("GITHUB_TOKEN")).with_context(|| t("githubTokenNotFound"))?;
        let dir = first_folder(cx).await?;
        let remote = git::origin_url(&dir).await.unwrap_or_default();
        ensure!(remote.contains("github.com"), t("unableToDetermineRemoteType"));
        let repository = json!({
            "remote": "github",
            "branch": git::branch(&dir).await,
            "repository": git::repo_name(&dir).await.unwrap_or_default(),
        });
        let body = json!({
            "messages": [{ "id": "<string>", "content": query, "role": "user" }],
            "repositories": [repository],
            "sessionId": "default-session",
            "stream": false,
            "genius": true,
        });
        let request = Request {
            url: "https://api.greptile.com/v2/query".into(),
            headers: vec![("Authorization".into(), format!("Bearer {token}")), ("X-GitHub-Token".into(), github_token), web::json_header()],
            body: Some(js::stringify(&body)?),
            ..Request::default()
        };
        let answer = web::json(cx, request, Reach::Public).await.map_err(|error| {
            LOG.warn(error);
            anyhow!(t("errorFetchingGreptileContext"))
        })?;
        Ok(answer["sources"].as_array().into_iter().flatten().map(item).collect())
    }
}
