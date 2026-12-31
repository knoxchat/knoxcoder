// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A rule that a retro adds to a charter (`rituals/retro.ts`, ORG-086). The CEO approves it, and it may change the text of the charter and
//! nothing else: what a role may do never changes through a retro (contract I-5). The ritual itself belongs to the running half.

use crate::board::EffectOutcome;
use crate::charter::{Charter, CharterOrigin, CharterSet};
use crate::org_files::OrgFiles;
use crate::types::DecisionEffect;
use anyhow::{Context, Result, anyhow, bail, ensure};
use knox_util::js;

/// The text with one more line at the end of its list `Rules:`, which is added when there is none (`charterWithRule`).
pub fn with_rule(text: &str, rule: &str) -> String {
    let line = format!("- {}", js::trim(&re!(r"\s+").replace_all(rule, " ")));
    let body = text.trim_end_matches(js::is_space);
    let Some(heading) = re!(r"(?i)\nRules:\n").find(body) else { return format!("{body}\n\nRules:\n{line}\n") };
    let (head, rest) = body.split_at(heading.end());
    let mut lines: Vec<&str> = rest.split('\n').collect();
    let end = lines.iter().position(|line| !re!(r"^\s*- ").is_match(line)).unwrap_or(lines.len());
    lines.insert(end, &line);
    format!("{head}{}\n", lines.join("\n"))
}

/// The first setting that differs between two versions of a charter; `None` when only the text does (`charterChangeOutsideText`).
pub fn change_outside_text(before: &Charter, after: &Charter) -> Option<&'static str> {
    let same = [
        ("name", before.name == after.name),
        ("role", before.role == after.role),
        ("tier", before.tier == after.tier),
        ("readonly", before.readonly == after.readonly),
        ("model", before.model == after.model),
        ("outputSchema", before.output == after.output),
        ("escalatesTo", before.escalates_to == after.escalates_to),
        ("tools", before.tools == after.tools),
        ("authority", before.authority == after.authority),
        ("forbids", before.forbids == after.forbids),
        ("writeScope", before.write_scope == after.write_scope),
        ("memoryScope", before.memory_scope == after.memory_scope),
        ("budgetDefault", before.budget == after.budget),
        // Only the bench promotes a candidate (ORG-142).
        ("status", before.candidate == after.candidate),
    ];
    same.iter().find(|(_, same)| !same).map(|(name, _)| *name)
}

/// Applies a `charter.change` that the CEO approved (`registerCharterChange`): writes the charter into the workspace. `charters` are those of
/// the workspace. An error means that nothing was written.
pub fn apply_charter_change(files: &OrgFiles, charters: &CharterSet, effect: &DecisionEffect) -> Result<EffectOutcome> {
    let (name, data) = (&effect.target, effect.data.as_ref());
    let content = data.and_then(|data| data.get("content")).filter(|text| !text.is_empty()).context("the proposal carries no charter text")?;
    let current = charters.charters.get(name).with_context(|| format!("no charter {name}"))?;
    if let Some(before) = data.and_then(|data| data.get("before")) {
        ensure!(*before == current.text()?, "{name} changed since the retro; propose it again");
    }
    let next = Charter::parse(content, &current.source, CharterOrigin::Workspace).map_err(|error| anyhow!("the new charter does not parse: {error}"))?;
    if let Some(setting) = change_outside_text(current, &next) {
        bail!("refused: the change would alter {setting}, not only the text");
    }
    let file = files.write_charter(name, content)?;
    Ok(EffectOutcome { message: format!("Charter {name} updated: {}", file.display()), changed: Vec::new() })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::DecisionEffectKind;
    use knox_util::testing::TempDir;

    fn engineer() -> (Charter, String) {
        let charter = CharterSet::builtin().charters["engineer"].clone();
        let text = charter.text().unwrap();
        (charter, text)
    }

    #[test]
    fn a_rule_goes_to_the_end_of_the_rules() {
        let (charter, text) = engineer();
        let next = with_rule(&text, " Re-read moved\n files after a bounce. ");
        assert!(next.contains("\n- Re-read moved files after a bounce.\n"));
        assert_eq!(next.lines().count(), text.trim_end().lines().count() + 1);
        assert_eq!(change_outside_text(&charter, &Charter::parse(&next, &charter.source, CharterOrigin::Builtin).unwrap()), None);
        let scout = "---\nname: x\nrole: scout\n---\nYou scout.";
        assert_eq!(with_rule(scout, "Be brief."), format!("{scout}\n\nRules:\n- Be brief.\n"));
        assert_eq!(with_rule("a\nrules:\n- one\n\nLast.\n", "two"), "a\nrules:\n- one\n- two\n\nLast.\n");
    }

    #[test]
    fn only_the_text_of_a_charter_can_change() {
        let (_, text) = engineer();
        let apply = |content: &str, before: &str| {
            let dir = TempDir::new("retro");
            let files = OrgFiles::new(dir.path());
            let data = [("content".to_string(), content.to_string()), ("before".into(), before.into())].into_iter().collect();
            let effect = DecisionEffect { kind: DecisionEffectKind::CharterChange, target: "engineer".into(), data: Some(data) };
            let done = apply_charter_change(&files, &CharterSet::builtin(), &effect);
            (done.map(|_| ()).map_err(|error| error.to_string()), files.read_charter("engineer").unwrap())
        };
        let next = with_rule(&text, "Keep diffs small.");
        assert_eq!(apply(&next, &text), (Ok(()), Some(next.clone())));
        assert_eq!(apply(&next, "an older text"), (Err("engineer changed since the retro; propose it again".into()), None));
        for (setting, line) in
            [("readonly", "readonly: true"), ("status", "status: candidate"), ("writeScope", "writeScope: [\"src/**\"]"), ("tier", "tier: low")]
        {
            let widened = re!(r"(?m)^tier: .*\n").replace(&text, "").replacen("\nrole: engineer\n", &format!("\nrole: engineer\n{line}\n"), 1);
            assert_eq!(apply(&widened, &text), (Err(format!("refused: the change would alter {setting}, not only the text")), None));
        }
    }
}
