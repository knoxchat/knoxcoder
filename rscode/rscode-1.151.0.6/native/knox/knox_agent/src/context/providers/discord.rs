// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@discord`: the latest messages of a channel (`DiscordContextProvider.ts`).

use super::{ContextProvider, Params, ProviderContext, describe};
use crate::context::web::{self, Reach};
use anyhow::{Result, bail};
use async_trait::async_trait;
use knox_config::fetch::{Request, Response};
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType, ContextSubmenuItem};
use knox_util::i18n::{t, t_with};
use knox_util::js;
use serde::Deserialize;

const API: &str = "https://discord.com/api/v10";
/// The type of a channel with text.
const TEXT_CHANNEL: u32 = 0;

pub struct Discord {
    key: String,
    guild: String,
}

#[derive(Deserialize)]
struct Channel {
    id: String,
    name: Option<String>,
    topic: Option<String>,
    #[serde(rename = "type")]
    kind: Option<u32>,
}

#[derive(Deserialize)]
struct Message {
    content: String,
    author: Option<Author>,
    timestamp: String,
}

#[derive(Deserialize)]
struct Author {
    username: String,
}

impl Discord {
    pub fn new(params: &Params) -> Self {
        Self { key: params.text("discordKey").unwrap_or_default(), guild: params.text("guildId").unwrap_or_default() }
    }

    /// `failure` is the key of the text for an answer that is an error.
    async fn get(&self, path: String, failure: &str, cx: &ProviderContext) -> Result<Response> {
        let headers = vec![("Authorization".into(), format!("Bot {}", self.key)), web::json_header()];
        let response = cx.services.web.send(&*cx.ide, Request { headers, ..Request::get(format!("{API}{path}")) }, Reach::Public).await?;
        if !response.is_ok() {
            bail!(t_with(failure, &[("status", &web::reason(response.status))]));
        }
        Ok(response)
    }

    async fn channels(&self, cx: &ProviderContext) -> Result<Vec<Channel>> {
        let path = format!("/guilds/{}/channels", js::encode_uri_component(&self.guild));
        let mut channels: Vec<Channel> = serde_json::from_str(&self.get(path, "failedToFetchChannels", cx).await?.body)?;
        channels.retain(|channel| channel.kind == Some(TEXT_CHANNEL));
        Ok(channels)
    }
}

#[async_trait]
impl ContextProvider for Discord {
    fn description(&self) -> ContextProviderDescription {
        describe("discord", "Discord", t("selectAChannel"), ContextProviderType::Submenu)
    }

    async fn items(&self, query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let channels = self.channels(cx).await?;
        let chosen = channels.iter().find(|channel| channel.id == query || channel.name.as_deref() == Some(query)).or(channels.first());
        let Some(Channel { id, .. }) = chosen else { return Ok(Vec::new()) };
        let path = format!("/channels/{}/messages", js::encode_uri_component(id));
        let messages: Vec<Message> = serde_json::from_str(&self.get(path, "failedToFetchMessages", cx).await?.body)?;
        let mut parts = vec!["# Discord Channel Messages".into(), format!("Channel ID: {id}")];
        parts.push(if messages.is_empty() { t("noMessagesFound") } else { "## Messages".into() });
        parts.extend(messages.iter().map(|Message { content, author, timestamp }| {
            let author = author.as_ref().map_or("Unknown User", |author| &author.username);
            format!("### {author} at {timestamp}\n\n{content}")
        }));
        Ok(vec![ContextItem::new(format!("Messages from channel {id}"), t("latestMessages"), parts.join("\n\n"))])
    }

    async fn submenu(&self, cx: &ProviderContext) -> Result<Vec<ContextSubmenuItem>> {
        let entry = |Channel { id, name, topic, .. }: Channel| ContextSubmenuItem {
            title: name.filter(|name| !name.is_empty()).unwrap_or_else(|| format!("Channel {id}")),
            description: topic.unwrap_or_default(),
            id,
            ..ContextSubmenuItem::default()
        };
        Ok(self.channels(cx).await?.into_iter().map(entry).collect())
    }
}
