// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/hooks`: the events with hooks, and the hooks that ran last (`hooks.ts`).

use super::{Call, Output, answer};
use knox_config::hooks::{HookEvent, Hooks, log};

const RECENT: usize = 30;

pub fn run(call: Call) -> Output {
    answer(async move {
        let hooks = Hooks::load(&*call.cx.ide, call.cx.is_trusted).await;
        let events: Vec<&str> = HookEvent::ALL.into_iter().filter(|event| hooks.as_ref().is_some_and(|hooks| hooks.has(*event))).map(HookEvent::name).collect();
        let configured = if events.is_empty() {
            "No hooks configured. Add a `hooks:` block to `config.yaml` or `.knoxcoder/config.yaml`, or create `.knoxcoder/hooks.json`.".into()
        } else {
            format!("Active events: {}", events.join(", "))
        };
        let entries = log::last(RECENT);
        let recent = if entries.is_empty() {
            "No hook has run yet in this session.".into()
        } else {
            format!("```\n{}\n```", entries.iter().map(log::format).collect::<Vec<_>>().join("\n"))
        };
        Ok(format!("## Hooks\n\n{configured}\n\n## Audit log (last {})\n\n{recent}", entries.len()))
    })
}
