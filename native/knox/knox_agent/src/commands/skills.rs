// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `/skills`: the loaded skills and where they come from (`skills.ts`).

use super::{Call, Output, say};
use indexmap::IndexSet;
use knox_config::skills::Skill;

const NOT_LOADED: &str = "No skills system initialized. Skills will be available once the skill manager loads.";
const NONE: &str = "No skills loaded.

To add skills, create `SKILL.md` files in:
- `~/.knoxcoder/skills/` (global, Knox-native)
- `skills/` or `skill/` in your workspace
- `.claude/` or `.agents/` (external formats)
- `.opencode/skill/` or `.opencode/skills/`

Or configure additional paths in your Knox config under `skills.paths`.";

fn list(skills: &[&Skill]) -> String {
    if skills.is_empty() {
        return NONE.into();
    }
    let mut text = format!("## Loaded Skills ({})\n\n", skills.len());
    for Skill { name, description, location, .. } in skills {
        text += &format!("- **{name}** - {description}\n  - Source: `{}`\n", location.display());
    }
    let folders: IndexSet<_> = skills.iter().filter_map(|skill| skill.location.parent()).collect();
    text += &format!("\n### Scanned Directories ({})\n\n", folders.len());
    for folder in folders {
        text += &format!("- `{}`\n", folder.display());
    }
    text
}

pub fn run(call: Call) -> Output {
    say(call.cx.skills.map_or_else(|| NOT_LOADED.into(), |skills| list(&skills.all().collect::<Vec<_>>())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_and_their_folders() {
        let skill =
            |name: &str| Skill { name: name.into(), description: format!("About {name}"), location: format!("/s/{name}/SKILL.md").into(), ..Skill::default() };
        assert_eq!(
            list(&[&skill("a"), &skill("b")]),
            "## Loaded Skills (2)\n\n- **a** - About a\n  - Source: `/s/a/SKILL.md`\n- **b** - About b\n  - Source: `/s/b/SKILL.md`\n\n### Scanned Directories (2)\n\n- `/s/a`\n- `/s/b`\n"
        );
        assert!(list(&[]).starts_with("No skills loaded.\n\nTo add skills"));
    }
}
