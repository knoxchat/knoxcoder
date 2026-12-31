// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! P6.1, P6.2: recipes as the model sees them through its tool (`agentView.ts`): text without file contents and without
//! secrets. Applying one goes through the replayer of the app.

use super::store::{self, CHANNEL_CAP, Query, Reach, Search};
use super::{Recipe, Status, StepKind};
use crate::store::Db;
use anyhow::Result;
use knox_util::js;
use knox_util::redact::redact_secrets;
use serde::Serialize;
use std::cmp::Reverse;

const PATHS_MAX: usize = 8;
const STEPS_MAX: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Row {
    pub id: String,
    pub title: String,
    pub status: Status,
    pub scope: super::Scope,
    pub uses: i64,
    pub reverts: i64,
    pub files: usize,
    pub slots: Vec<String>,
    pub paths: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub oracle: Option<String>,
    pub pinned: bool,
}

impl From<&Recipe> for Row {
    fn from(recipe: &Recipe) -> Self {
        let oracle = recipe.oracle.as_ref().map(|oracle| match oracle.command.as_deref().filter(|command| !command.is_empty()) {
            Some(command) => format!("{} `{}`", oracle.kind, redact_secrets(command)),
            None => oracle.kind.to_string(),
        });
        Self {
            id: recipe.id.clone(),
            title: redact_secrets(recipe.label()).into_owned(),
            status: recipe.status,
            scope: recipe.scope,
            uses: recipe.stats.ok,
            reverts: recipe.stats.reverted,
            files: recipe.steps.iter().filter(|step| step.is_file()).count(),
            slots: recipe.slots.iter().map(|slot| slot.name.clone()).collect(),
            paths: recipe.step_paths().take(PATHS_MAX).map(str::to_owned).collect(),
            oracle,
            pinned: recipe.pinned,
        }
    }
}

/// `why` explains an empty list.
pub fn list(rows: &[Row], why: Option<&str>) -> String {
    if rows.is_empty() {
        return match why.filter(|why| !why.is_empty()) {
            Some(why) => format!("No matching recipes. {}", redact_secrets(why)),
            None => "No recipes in this project. Capture verified work with knoxchat.recipes.enabled, or attach one with @recipe.".into(),
        };
    }
    let mut lines = vec![format!("{} recipe(s). Apply goes through the verified replayer (confirm=true); do not rewrite these files yourself.", rows.len())];
    for row in rows {
        let mut parts = vec![
            format!("{} {}", row.status, row.scope),
            format!("{} file(s)", row.files),
            format!("used {}x", row.uses),
            format!("{} revert(s)", row.reverts),
        ];
        parts.extend(row.pinned.then(|| "pinned".into()));
        parts.extend((!row.slots.is_empty()).then(|| format!("slots {}", row.slots.join(","))));
        parts.extend(row.oracle.as_ref().map(|oracle| format!("oracle {oracle}")));
        lines.push(format!("- {} id={} ({})", row.title, row.id, parts.join("; ")));
        lines.extend((!row.paths.is_empty()).then(|| format!("  files: {}", row.paths.join(", "))));
    }
    lines.join("\n")
}

/// One recipe in full, with what a replay would do in `preview`.
pub fn details(recipe: &Recipe, why: Option<&str>, preview: Option<&str>) -> Result<String> {
    let row = Row::from(recipe);
    let intent = if recipe.intent_text.is_empty() { &recipe.title } else { &recipe.intent_text };
    let mut lines = vec![
        format!("<recipe id={} title={} status={}>", js::stringify(&row.id)?, js::stringify(&row.title)?, row.status),
        why.map(redact_secrets).unwrap_or_default().into_owned(),
        js::trim(&format!("Intent: {}", redact_secrets(intent))).to_owned(),
    ];
    let slots = recipe.slots.iter().map(|slot| {
        let example = slot.examples.first().filter(|example| !example.is_empty()).map(|example| format!(" e.g. {example}")).unwrap_or_default();
        format!("{} ({}{example})", slot.name, slot.kind)
    });
    let slots: Vec<String> = slots.collect();
    let checks: Vec<String> = recipe.preconditions.iter().map(|check| format!("{}={}", check.kind, redact_secrets(&check.value))).collect();
    lines.extend((!slots.is_empty()).then(|| format!("Slots: {}", slots.join(", "))));
    lines.extend((!checks.is_empty()).then(|| format!("Preconditions: {}", checks.join("; "))));
    lines.push(format!("Oracle: {}", row.oracle.as_deref().unwrap_or("none")));
    lines.push(format!("Stats: used {}x, {} reverts, {} failed verify", row.uses, row.reverts, recipe.stats.failed_verify));
    for step in recipe.steps.iter().take(STEPS_MAX) {
        let path = step.path.as_deref().unwrap_or_default();
        lines.push(match step.kind {
            StepKind::Command => format!("Step: run {}", redact_secrets(step.command.as_deref().unwrap_or_default())),
            StepKind::DeleteFile => format!("Step: delete {path}"),
            StepKind::WriteFile => format!("Step: write {path}"),
        });
    }
    lines.extend((recipe.steps.len() > STEPS_MAX).then(|| "… (more steps omitted)".into()));
    lines.extend(preview.map(str::to_owned));
    lines.push("Do not copy file bodies blindly. Apply with builtin_recipe action=apply confirm=true so the replayer, permissions, and ask card run.".into());
    lines.push("</recipe>".into());
    lines.retain(|line| !line.is_empty());
    Ok(lines.join("\n"))
}

/// Orders a page of recipes by a query over title, request, slots and paths. All words must appear. An empty query keeps the
/// page as it is.
pub fn filter(recipes: Vec<Recipe>, query: &str, limit: usize) -> Vec<Recipe> {
    let query = js::trim(query).to_lowercase();
    let words: Vec<&str> = query.split(js::is_space).filter(|word| !word.is_empty()).collect();
    let mut found: Vec<(i32, Recipe)> = Vec::new();
    for recipe in recipes {
        let slots = recipe.slots.iter().map(|slot| slot.name.as_str());
        let head = [recipe.title.as_str(), &recipe.intent_text, &recipe.intent_fingerprint];
        let text = head.into_iter().chain(slots).chain(recipe.steps.iter().map(super::Step::subject)).collect::<Vec<_>>().join(" ").to_lowercase();
        let is_whole = text.contains(&query);
        if is_whole || words.iter().all(|word| text.contains(word)) {
            let in_title = recipe.title.to_lowercase().contains(&query);
            found.push((if in_title { 2 } else { 0 } + i32::from(is_whole), recipe));
        }
    }
    if !query.is_empty() {
        found.sort_by_key(|(score, recipe)| Reverse((*score, recipe.stats.ok)));
    }
    found.into_iter().take(limit).map(|(_, recipe)| recipe).collect()
}

/// MEM-34: a query goes through the recipe channel; an empty one lists a short page.
pub fn search(db: &Db, project_id: &str, query: &str, limit: usize, statuses: &[Status]) -> Result<Vec<Recipe>> {
    let limit = limit.clamp(1, CHANNEL_CAP as usize);
    let (reach, statuses, query) = (Reach::VisibleIn(project_id), Some(statuses), js::trim(query));
    if query.is_empty() {
        return store::list(db, &Query { reach, statuses, ..Query::default() }, limit as i64);
    }
    let found = store::search(db, &Search { reach, statuses, query, memory_ids: &[], paths: &[], limit: Some(limit as i64) })?;
    Ok(filter(found, query, limit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::{recipe, write};
    use crate::recipes::{Oracle, OracleKind, Precondition, Slot, SlotKind, Stats, Step};

    fn button() -> Recipe {
        Recipe {
            id: "aa".into(),
            title: "Create Button".into(),
            slots: vec![Slot { name: "componentName".into(), kind: SlotKind::Identifier, examples: vec!["Button".into()], ..Slot::default() }],
            steps: vec![write("src/Button.tsx", "h")],
            stats: Stats { replays: 2, ok: 2, ..Stats::default() },
            ..recipe("create a Button component")
        }
    }

    #[test]
    fn a_list_tells_how_to_apply_and_no_contents() {
        assert_eq!(
            list(&[Row::from(&button())], None),
            "1 recipe(s). Apply goes through the verified replayer (confirm=true); do not rewrite these files yourself.\n\
             - Create Button id=aa (verified project; 1 file(s); used 2x; 0 revert(s); slots componentName; oracle build)\n  files: src/Button.tsx"
        );
        assert_eq!(list(&[], Some("because")), "No matching recipes. because");
        assert!(list(&[], None).starts_with("No recipes in this project."));
    }

    #[test]
    fn details_hide_secrets() {
        let secret = format!("ghp_{}", "a1B2".repeat(9));
        let recipe = Recipe {
            oracle: Some(Oracle { kind: OracleKind::Test, passed_at: String::new(), command: Some(format!("TOKEN={secret} npm test")) }),
            preconditions: vec![Precondition::new("file_exists", "package.json")],
            steps: [vec![Step::command(&format!("curl -H {secret}"))], vec![write("a.ts", "h"); 16]].concat(),
            ..button()
        };
        let text = details(&recipe, Some("same intent"), Some("the preview")).unwrap();
        assert!(!text.contains(&secret), "{text}");
        assert!(text.starts_with("<recipe id=\"aa\" title=\"Create Button\" status=verified>\nsame intent\nIntent: create a Button component\n"));
        assert!(text.contains("\nSlots: componentName (identifier e.g. Button)\nPreconditions: file_exists=package.json\nOracle: test `"));
        assert!(text.contains("\nStep: write a.ts\n… (more steps omitted)\nthe preview\nDo not copy") && text.ends_with("\n</recipe>"));
    }

    #[test]
    fn a_query_filters_by_title_path_and_words() {
        let card = Recipe { title: "Create Card".into(), intent_text: "create a Card component".into(), steps: vec![write("src/Card.tsx", "h")], ..button() };
        let titles = |query: &str, limit| filter(vec![button(), card.clone()], query, limit).into_iter().map(|recipe| recipe.title).collect::<Vec<_>>();
        assert_eq!(titles("card", 8), ["Create Card"]);
        assert_eq!(titles("src/button", 8), ["Create Button"]);
        assert_eq!(titles("component  card", 8), ["Create Card"]);
        assert_eq!((titles("nothing", 8).len(), titles("create", 1).len(), titles(" ", 8).len()), (0, 1, 2));
    }
}
