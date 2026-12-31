// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/instructions`: the rules, `AGENTS.md` files and skills that are loaded, with their tokens (`instructions.ts`).

use super::{Call, Output, answer};
use knox_config::rules::report::Report;
use knox_config::rules::{active_paths, consent, discover};
use knox_config::skills::Skill;

pub fn run(call: Call) -> Output {
    answer(async move {
        let ide = &*call.cx.ide;
        let rules = discover(ide).await?;
        let skills: Vec<Skill> = call.cx.skills.iter().flat_map(|skills| skills.all()).cloned().collect();
        let project_rules = consent::of_projects(&rules, &ide.workspace_dirs().await?);
        Ok(Report { project_rules, ..Report::new(&rules, &skills, &active_paths(ide).await) }.to_markdown())
    })
}
