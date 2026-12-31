// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The `always` rules that the files of a project have ([`knox_config::rules::consent`]). The config leaves those out that the user did not
//! agree to. Here they are offered to the user, and the answers are saved.

use crate::history::blocking;
use crate::request::experimental;
use crate::{Core, lock};
use anyhow::Result;
use knox_config::permissions::{Permission, PermissionGate, ToolRequest};
use knox_config::policy::{config_policy, merge_policies};
use knox_config::rules::consent::{AllowRule, Answer, ProjectRules};
use knox_types::PermissionMode;
use knox_types::protocol::turn::{EvaluateToolPolicy, ProjectRule};

impl Core {
    /// The rule without an answer that would let this call through. The question of the call shows it, once in this window.
    pub(crate) async fn project_rule_for(&self, call: &EvaluateToolPolicy) -> Option<ProjectRule> {
        // In Auto no rule of a project changes anything.
        if call.permission_mode == PermissionMode::FullAuto {
            return None;
        }
        let config = self.current_config().await?;
        if config.project_rules.is_empty() {
            return None;
        }
        let gate = self.gate_for(Some(&config), call).await;
        let decide = |gate: &PermissionGate| gate.decide(&ToolRequest { tool_name: &call.tool_name, args: call.args.as_ref(), recent_writes: &[] });
        if decide(&gate) != Permission::Ask {
            return None;
        }
        config.project_rules.iter().find_map(|project| {
            let rule = project.open_rule_for(|rules| {
                let policy = merge_policies([gate.policy.as_ref(), Some(rules)]);
                decide(&PermissionGate { policy: Some(policy), ..gate.clone() }) == Permission::Allow
            })?;
            let is_new = lock(&self.shown_rules).insert([project.folder.clone(), rule.file.clone(), rule.pattern.clone()]);
            let (folder, project, shown) = (project.folder.clone(), project.name(), rule.line());
            is_new.then_some(ProjectRule { folder, file: rule.file, pattern: rule.pattern, project, shown })
        })
    }

    pub(crate) async fn answer_project_rule(&self, rule: ProjectRule, allow: bool) -> Result<bool> {
        let ProjectRule { folder, file, pattern, .. } = rule;
        let answered = ProjectRules { folder, rules: vec![AllowRule { file, pattern, answer: None }] };
        self.answer_project_rules(vec![(answered, if allow { Answer::Allow } else { Answer::KeepAsking })]).await?;
        Ok(true)
    }

    /// Saves the answers. They count at once, also for the turns that run.
    pub async fn answer_project_rules(&self, answers: Vec<(ProjectRules, Answer)>) -> Result<()> {
        blocking(move || answers.iter().try_for_each(|(project, answer)| project.save(*answer))).await??;
        let loaded = self.config.reload().await;
        if let Some(config) = &loaded.config {
            self.turns.set_policy(&config_policy(experimental(Some(config))));
        }
        Ok(())
    }

    /// The `always` rules of the open projects as they are now, with the answers.
    pub async fn project_rules(&self) -> Vec<ProjectRules> {
        self.config.reload().await.config.as_ref().map(|config| config.project_rules.clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests;
