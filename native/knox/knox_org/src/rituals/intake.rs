// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A request of the CEO (`rituals/intake.ts`, ORG-024). Rules on its words and the paths in it give the risk. A request of L0 is for the
//! chat: nothing is written and no model is asked (contract I-7). Any other one becomes an epic, whose name the Head of Engineering finds.

use crate::crew::Crew;
use crate::department::LOG;
use crate::outputs;
use crate::risk::{RiskAssessment, RiskInput, assess};
use crate::store::By;
use crate::types::*;
use anyhow::{Context, Result, ensure};
use indexmap::IndexSet;
use knox_util::js;

/// What is known about a request besides its words. It can only raise the risk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hint {
    /// The router of the chat takes it for a hard one.
    pub is_hard: bool,
    /// ORG-140: an item of a roadmap is an epic, however small it sounds.
    pub at_least: Option<RiskLevel>,
}

#[derive(Clone, Debug)]
pub enum Intaken {
    /// For the chat, and not for the Department.
    FastPath(RiskAssessment),
    Epic {
        epic: Epic,
        risk: RiskAssessment,
    },
}

/// The paths in a text, like `src/cli/main.ts` or `docs/`.
pub fn paths_in(text: &str) -> Vec<String> {
    const FILES: &str = "ts|tsx|js|mjs|rs|go|py|c|h|md|json|ya?ml|toml";
    static PATHS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| js::regex(&format!(r#"(?:^|[\s`'"(])((?:[\w.-]+/)+[\w.*-]*|[\w-]+\.(?:{FILES}))"#)));
    let mut found = IndexSet::new();
    let mut from = 0;
    while let Some(path) = PATHS.captures_at(text, from).and_then(|parts| parts.get(1)) {
        from = path.end();
        let ends_here = text[from..].chars().next().is_none_or(|next| js::is_space(next) || "`'\"),:;".contains(next));
        let path = path.as_str().strip_prefix("./").unwrap_or(path.as_str());
        if ends_here && !path.starts_with('/') && !path.contains("..") {
            found.insert(path.to_string());
        }
    }
    found.into_iter().take(50).collect()
}

/// How risky a request is, by rules.
pub fn classify(message: &str, risky_paths: &[String], hint: Hint) -> RiskAssessment {
    let paths = paths_in(message);
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut risk = assess(&RiskInput { text: message, paths: &paths, risky_paths, ..RiskInput::default() });
    if hint.is_hard && risk.level < RiskLevel::L2 {
        risk.level = RiskLevel::L2;
        risk.reasons.push("triage hint: hard".into());
    } else if let Some(least) = hint.at_least.filter(|least| *least > risk.level) {
        risk.level = least;
        risk.reasons.push(format!("asked for at least {least}"));
    }
    risk
}

/// A name for the epic from the words of the CEO.
fn plain_title(message: &str) -> String {
    let first = message.split('\n').next().unwrap_or_default();
    let first = re!(r"\s+").replace_all(first, " ");
    match js::len(&first) {
        0 => "Untitled epic".into(),
        length if length > 120 => format!("{}…", js::truncate(&first, 117)),
        _ => first.into_owned(),
    }
}

impl Crew {
    pub async fn intake(&self, message: &str, hint: Hint) -> Result<Intaken> {
        let message = js::trim(message);
        ensure!(!message.is_empty(), "intake needs a message");
        let risk = classify(message, &self.chart.risky_paths, hint);
        if risk.level == RiskLevel::L0 {
            return Ok(Intaken::FastPath(risk));
        }
        let head = self.first_with_role(OrgRole::HeadOfEngineering).context("the org chart has no Head of Engineering seat")?.id();
        let reasons = risk.reasons.join("; ");
        LOG.info(format_args!("intake: {} ({reasons})", risk.level));
        let task = format!(
            "The CEO sent the request below. Name the epic: a short title and, if the request implies one, a measurable success metric.\n\
             Risk level by rule: {} ({reasons}).\n\
             Do not plan tickets; the Product Manager does that next.\n\n\
             CEO request:\n{message}",
            risk.level
        );
        let named = match self.ask::<outputs::Intake>(head, task, |request| request.memory_query = Some(message.into())).await? {
            Ok(answer) => Some(answer.draft),
            Err(error) => {
                LOG.warn(format_args!("the epic has no name from the Head of Engineering: {error:#}"));
                None
            }
        };
        let now = self.store.now();
        let title = named.as_ref().map_or_else(|| plain_title(message), |named| named.title.clone());
        let epic = Epic {
            schema_version: SCHEMA_VERSION,
            id: self.store.next_id(RowKind::Epic)?,
            title: js::truncate(&title, 200).into(),
            intent: js::truncate(message, 8_000).into(),
            success_metric: named.and_then(|named| named.success_metric),
            // ORG-152: `org.yaml` sets the limit of a new epic, and the CEO raises it by a decision.
            budget: Some(self.chart.epic_tokens).filter(|tokens| *tokens > 0).map(|tokens| Budget { tokens: Some(tokens), ..Budget::default() }),
            state: EpicState::Open,
            created_at: now,
            updated_at: now,
        };
        let epic = self.store.put(&epic, By::because(head, &format!("intake {}", risk.level)))?;
        Ok(Intaken::Epic { epic, risk })
    }
}
