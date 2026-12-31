// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the user may change on a recipe: title, notes, slots, and the checks of files and dependencies (`inspector.ts`).
//! The same gates as for a capture hold, and what does not pass is an error, not a correction.

use super::{Precondition, Slot, SlotKind, paths, slots};
use anyhow::{Result, bail};
use indexmap::IndexSet;
use knox_util::js;
use knox_util::redact::redact_secrets;
use regex::Regex;
use serde::Deserialize;
use serde_json::Map;
use std::sync::LazyLock;

/// A pinned recipe scores a little higher. One that shares no word with the request still does not match.
pub const PIN_BOOST: f64 = 1.08;
const TITLE_MAX: usize = 120;
const NOTES_MAX: usize = 2000;
const EXAMPLES_MAX: usize = 8;

/// The checks a user may add and remove. The language and the frameworks stay as they were captured.
pub fn is_user_kind(kind: &str) -> bool {
    matches!(kind, "file_exists" | "file_absent" | "dependency")
}

pub fn title(title: &str) -> Result<String> {
    let title = redact_secrets(title);
    let title = js::truncate(js::trim(&title), TITLE_MAX);
    if title.is_empty() {
        bail!("Recipe title cannot be empty");
    }
    Ok(title.to_owned())
}

pub fn notes(notes: &str) -> String {
    js::truncate(&redact_secrets(notes), NOTES_MAX).to_owned()
}

/// A slot as the page sends it. The kind is not checked yet.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct SlotEdit {
    pub name: String,
    pub kind: String,
    pub examples: Vec<String>,
}

pub fn slots(edits: &[SlotEdit]) -> Result<Vec<Slot>> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| js::regex(r"^[A-Za-z_][A-Za-z0-9_]{0,39}$"));
    let mut out: Vec<Slot> = Vec::new();
    for edit in edits {
        let name = js::trim(&edit.name);
        if !NAME.is_match(name) {
            bail!("Invalid slot name: {}", or_empty(name));
        }
        if out.iter().any(|slot| slot.name == name) {
            bail!("Duplicate slot: {name}");
        }
        let Some(kind) = SlotKind::parse(&edit.kind) else { bail!("Invalid slot kind: {}", edit.kind) };
        let examples: IndexSet<String> =
            edit.examples.iter().map(|value| redact_secrets(value).into_owned()).filter(|value| slots::is_safe_value(value)).collect();
        out.push(Slot { name: name.to_owned(), kind, examples: examples.into_iter().take(EXAMPLES_MAX).collect(), more: Map::new() });
    }
    Ok(out)
}

/// The checks of the capture that stay, then those of the user.
pub fn preconditions(current: &[Precondition], edits: &[Precondition]) -> Result<Vec<Precondition>> {
    let mut out: Vec<Precondition> = current.iter().filter(|check| !is_user_kind(&check.kind)).cloned().collect();
    let kept = out.len();
    for edit in edits {
        if !is_user_kind(&edit.kind) {
            bail!("Only file_exists, file_absent, and dependency checks can be edited");
        }
        let value = redact_secrets(&edit.value);
        let value = js::trim(&value);
        if edit.kind == "dependency" && !slots::is_safe_value(value) {
            bail!("Invalid dependency: {}", or_empty(value));
        }
        if edit.kind != "dependency" && !paths::is_safe(value) {
            bail!("Unsafe path: {}", or_empty(value));
        }
        if !out[kept..].iter().any(|check| check.kind == edit.kind && check.value == value) {
            // What another version wrote on a check stays with it.
            let known = current.iter().find(|check| check.kind == edit.kind && check.value == value);
            out.push(known.cloned().unwrap_or_else(|| Precondition::new(&edit.kind, value)));
        }
    }
    Ok(out)
}

fn or_empty(value: &str) -> &str {
    if value.is_empty() { "(empty)" } else { value }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "sk-abcdefghijklmnopqrstuvwxyz0123456789";

    #[test]
    fn titles_and_notes_are_redacted_and_short() {
        assert_eq!(title("  Add Button  ").unwrap(), "Add Button");
        assert_eq!(title("   ").unwrap_err().to_string(), "Recipe title cannot be empty");
        assert_eq!(title(&"a".repeat(200)).unwrap().len(), 120);
        assert_eq!(notes("keep this"), "keep this");
        assert!(!notes(&format!("key={SECRET}")).contains(SECRET));
        assert_eq!(notes(&"a".repeat(3000)).len(), 2000);
    }

    #[test]
    fn slots_are_checked() {
        let edit = |name: &str, kind: &str, examples: &[&str]| SlotEdit {
            name: name.into(),
            kind: kind.into(),
            examples: examples.iter().map(|value| value.to_string()).collect(),
        };
        let found = slots(&[edit("componentName", "identifier", &["Button", "../etc", "Button"])]).unwrap();
        assert_eq!(found, [Slot { name: "componentName".into(), kind: SlotKind::Identifier, examples: vec!["Button".into()], more: Map::new() }]);
        for (edits, error) in [
            (vec![edit("bad name", "identifier", &[])], "Invalid slot name: bad name"),
            (vec![edit(" ", "identifier", &[])], "Invalid slot name: (empty)"),
            (vec![edit("x", "shell", &[])], "Invalid slot kind: shell"),
            (vec![edit("a", "identifier", &[]), edit("a", "path", &[])], "Duplicate slot: a"),
        ] {
            assert_eq!(slots(&edits).unwrap_err().to_string(), error);
        }
    }

    #[test]
    fn the_checks_of_the_capture_stay() {
        let current = [Precondition::new("language", "typescript"), Precondition::new("file_exists", "old.ts")];
        let merged = preconditions(&current, &[Precondition::new("file_exists", "src/Button.tsx"), Precondition::new("dependency", "react")]).unwrap();
        assert_eq!(merged, [current[0].clone(), Precondition::new("file_exists", "src/Button.tsx"), Precondition::new("dependency", "react")]);
        for (kind, value, error) in [
            ("language", "typescript", "Only file_exists, file_absent, and dependency checks can be edited"),
            ("file_exists", "../etc/passwd", "Unsafe path: ../etc/passwd"),
            ("dependency", "a;rm", "Invalid dependency: a;rm"),
        ] {
            assert_eq!(preconditions(&current, &[Precondition::new(kind, value)]).unwrap_err().to_string(), error);
        }
    }
}
