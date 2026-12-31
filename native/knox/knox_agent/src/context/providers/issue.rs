// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@issue`: an issue on GitHub with its comments (`GitHubIssuesContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe};
use crate::context::web::{self, Reach};
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use knox_config::fetch::Request;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem};
use knox_util::i18n::t;
use knox_util::js;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub struct Issue {
    token: String,
    /// A GitHub Enterprise server.
    domain: Option<String>,
    repos: Vec<Repo>,
}

struct Repo {
    owner: String,
    name: String,
    state: String,
}

/// The id of an entry in the menu.
#[derive(Serialize, Deserialize)]
struct Id {
    owner: String,
    repo: String,
    issue_number: u64,
}

impl Issue {
    pub fn new(params: &Params) -> Self {
        let repo = |repo: Params| {
            let text = |key| repo.text(key);
            Some(Repo { owner: text("owner")?, name: text("repo")?, state: text("type").unwrap_or_else(|| "open".into()) })
        };
        Self { token: params.text("githubToken").unwrap_or_default(), domain: params.text("domain"), repos: params.list("repos").filter_map(repo).collect() }
    }

    async fn get(&self, owner: &str, repo: &str, path: &str, cx: &ProviderContext) -> Result<Value> {
        let (server, reach) = match &self.domain {
            Some(domain) => (format!("https://{domain}/api/v3"), Reach::Configured),
            None => ("https://api.github.com".into(), Reach::Public),
        };
        let [owner, repo] = [owner, repo].map(js::encode_uri_component);
        let headers = vec![
            ("Authorization".into(), format!("token {}", self.token)),
            ("Accept".into(), "application/vnd.github.v3+json".into()),
            // GitHub refuses requests without one.
            ("User-Agent".into(), "KnoxCoder".into()),
        ];
        web::json(cx, Request { headers, ..Request::get(format!("{server}/repos/{owner}/{repo}/issues{path}")) }, reach).await
    }
}

#[async_trait]
impl ContextProvider for Issue {
    fn description(&self) -> ContextProviderDescription {
        describe("issue", "GitHub Issues", t("referenceGithubIssues"), ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let Id { owner, repo, issue_number } = serde_json::from_str(query).context("Not the id of an issue")?;
        let issue = self.get(&owner, &repo, &format!("/{issue_number}"), cx).await?;
        let comments = self.get(&owner, &repo, &format!("/{issue_number}/comments"), cx).await?;
        let body = web::text(&issue, "body");
        let mut parts = vec![if body.is_empty() { "No description".into() } else { body }];
        parts.extend(comments.as_array().into_iter().flatten().map(|comment| web::text(comment, "body")));
        let number = web::text(&issue, "number");
        let content = format!("# GitHub Issue #{number} in {owner}/{repo}\n\n{}", parts.join("\n\n---\n\n"));
        Ok(vec![ContextItem::new(web::text(&issue, "title"), format!("#{number}"), content)])
    }

    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let mut items = Vec::new();
        for Repo { owner, name, state } in &self.repos {
            let issues = self.get(owner, name, &format!("?state={}", js::encode_uri_component(state)), cx).await?;
            for issue in issues.as_array().into_iter().flatten() {
                let Some(issue_number) = issue["number"].as_u64() else { continue };
                items.push(ContextSubmenuItem {
                    id: js::stringify(&Id { owner: owner.clone(), repo: name.clone(), issue_number })?,
                    title: web::text(issue, "title"),
                    description: format!("#{issue_number}"),
                    ..ContextSubmenuItem::default()
                });
            }
        }
        Ok(items)
    }
}
