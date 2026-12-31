// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `@serial`: the last lines of QEMU, pseudo terminals and serial consoles (`SerialContextProvider.ts`).

use super::{ContextProvider, ProviderContext, describe};
use crate::context::serial;
use anyhow::Result;
use async_trait::async_trait;
use knox_shell::jobs::ShellJobs;
use knox_types::{ContextItem, ContextProviderDescription, ContextProviderType};

const NONE: &str = "No QEMU/PTY job logs. Start with builtin_qemu or builtin_pty_start; serial is the job log.";

pub struct Serial;

#[async_trait]
impl ContextProvider for Serial {
    fn description(&self) -> ContextProviderDescription {
        describe("serial", "Serial", "Last QEMU / PTY / serial job log lines", ContextProviderType::Normal)
    }

    async fn items(&self, _query: &str, cx: &ProviderContext) -> Result<Vec<ContextItem>> {
        let content = serial::format(&cx.services.shell_jobs.as_ref().unwrap_or_else(|| ShellJobs::global()).list()).unwrap_or_else(|| NONE.into());
        Ok(vec![ContextItem::new(serial::TITLE, "QEMU/PTY job artifact tail", content)])
    }
}
