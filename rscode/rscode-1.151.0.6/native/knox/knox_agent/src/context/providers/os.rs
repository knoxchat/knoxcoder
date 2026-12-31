// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@os`: the system that Knox runs on (`OSContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe};
use anyhow::Result;
use async_trait::async_trait;
use knox_config::rules::{node_arch, node_platform};
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};
use knox_util::i18n::t;

pub struct Os;

#[async_trait]
impl ContextProvider for Os {
    fn description(&self) -> ContextProviderDescription {
        describe("os", "Operating System", t("osAndCpuInfo"), ContextProviderType::Normal)
    }

    async fn items(&self, _query: &str, _cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let platform = if cfg!(windows) { "Windows" } else { node_platform() };
        let content = format!("I am running {platform} on {}.", node_arch());
        Ok(vec![ContextItem::new("Operating System", t("yourOsAndCpu"), content)])
    }
}
