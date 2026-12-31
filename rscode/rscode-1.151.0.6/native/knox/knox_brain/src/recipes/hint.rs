// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! A recipe as a worked example in the prompt, when it is not replayed (`recipeHint.ts`): text only, without secrets, and
//! short. Each hint carries `[mem:recipe:<id>]`, so that how the turn ends counts for the recipe when the model cites it
//! (MEM-39).

use super::merge3::unified;
use super::ports::{Blobs, Files};
use super::preview::on_disk;
use super::replay::clipped;
use super::{Recipe, StepKind, text_of};
use crate::cite::Cite;
use crate::types::CiteKind;
use anyhow::Result;
use knox_util::js;
use knox_util::redact::redact_secrets;

pub const MAX_CHARS: usize = 6000;
/// P6.3: of one file, and of the diff against the file that is there now.
const FILE_MAX: usize = 800;
const DIFF_MAX: usize = 600;
const DIFF_LINES: usize = 40;
const STUB_PATHS: usize = 8;
const STUB_CHECKS: usize = 6;

/// How an answer cites the recipe.
pub fn cite(recipe: &Recipe) -> Cite {
    Cite { kind: CiteKind::Recipe, id: recipe.id.clone() }
}

fn checks(recipe: &Recipe, max: usize) -> String {
    let checks = recipe.preconditions.iter().take(max).map(|check| format!("{}={}", check.kind, redact_secrets(&check.value)));
    checks.collect::<Vec<_>>().join("; ")
}

/// The attributes that open both forms.
fn attributes(recipe: &Recipe) -> Result<String> {
    Ok(format!("title={} id={}", js::stringify(&redact_secrets(recipe.label()))?, js::stringify(&recipe.id)?))
}

/// The recipe without contents. It stays in the prompt when there is no room for [`build`].
pub fn stub(recipe: &Recipe, why: Option<&str>) -> Result<String> {
    let mut lines = vec![cite(recipe).to_string(), format!("<verified_recipe_stub {}>", attributes(recipe)?)];
    lines.extend(why.map(|why| redact_secrets(why).into_owned()));
    lines.push(format!("recipe_id: {}", recipe.id));
    let paths: Vec<&str> = recipe.step_paths().collect();
    if !paths.is_empty() {
        let more = if paths.len() > STUB_PATHS { format!(" (+{})", paths.len() - STUB_PATHS) } else { String::new() };
        lines.push(format!("Files: {}{more}", paths[..paths.len().min(STUB_PATHS)].join(", ")));
    }
    if !recipe.slots.is_empty() {
        lines.push(format!("Slots: {}", recipe.slots.iter().map(|slot| slot.name.as_str()).collect::<Vec<_>>().join(", ")));
    }
    if !recipe.preconditions.is_empty() {
        lines.push(format!("Preconditions: {}", checks(recipe, STUB_CHECKS)));
    }
    lines.push("</verified_recipe_stub>".into());
    lines.retain(|line| !line.is_empty());
    Ok(lines.join("\n"))
}

/// The recipe with what it wrote. A file that is there already is shown as a diff against it, when `files` can read the
/// workspace. A blob or a file that cannot be read is left out, not an error.
pub async fn build(recipe: &Recipe, why: Option<&str>, blobs: &dyn Blobs, files: Option<&dyn Files>, max_chars: usize) -> Result<String> {
    let mut head = vec![cite(recipe).to_string(), format!("<verified_recipe {}>", attributes(recipe)?), format!("recipe_id: {}", recipe.id)];
    head.extend(why.map(|why| redact_secrets(why).into_owned()));
    head.push(format!(
        "A similar task was done before and verified ({} passed; used {}x, {} reverts).",
        recipe.oracle.as_ref().map_or("oracle", |oracle| oracle.kind.as_str()),
        recipe.stats.ok,
        recipe.stats.reverted
    ));
    head.push("Reuse its approach where it fits this task; adjust names and paths, and do not copy blindly.".into());
    if !recipe.slots.is_empty() {
        let slots = recipe.slots.iter().map(|slot| match slot.examples.first().filter(|example| !example.is_empty()) {
            Some(example) => format!("{} (e.g. {example})", slot.name),
            None => slot.name.clone(),
        });
        head.push(format!("Values that usually vary: {}.", slots.collect::<Vec<_>>().join(", ")));
    }
    if !recipe.preconditions.is_empty() {
        head.push(format!("Preconditions: {}.", checks(recipe, usize::MAX)));
    }
    head.retain(|line| !line.is_empty());
    let mut out = head.join("\n");
    let mut used = js::len(&out) + 20;

    for step in &recipe.steps {
        let path = step.path.as_deref().unwrap_or_default();
        let block = match step.kind {
            StepKind::Command => format!("Command: {}", redact_secrets(step.command.as_deref().unwrap_or_default())),
            StepKind::DeleteFile => format!("Deleted: {path}"),
            StepKind::WriteFile => {
                let bytes = blobs.read_blob(step.blob_hash.as_deref().unwrap_or_default()).await.ok().flatten();
                match bytes.map(text_of).filter(|text| !text.contains('\0')) {
                    Some(text) => of_file(path, &redact_secrets(&text), files).await,
                    None => format!("File: {path} (content unavailable)"),
                }
            }
        };
        if used + js::len(&block) > max_chars {
            out.push_str("\n… (more steps omitted)");
            break;
        }
        used += js::len(&block) + 1;
        out.push('\n');
        out.push_str(&block);
    }
    Ok(out + "\n</verified_recipe>")
}

async fn of_file(path: &str, text: &str, files: Option<&dyn Files>) -> String {
    let current = match files {
        Some(files) if super::paths::is_safe(path) && files.stays_inside(path).await => on_disk(files, path).await.ok().and_then(|(_, text)| text),
        _ => None,
    };
    match current.filter(|current| current != text) {
        Some(current) => format!("File: {path}\n{}", clipped(&redact_secrets(&unified(path, Some(&current), Some(text), DIFF_LINES)), DIFF_MAX)),
        None => format!("File: {path}\n```\n{}\n```", clipped(text, FILE_MAX)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cite;
    use crate::recipes::tests::{Folder, recipe, write};
    use crate::recipes::{Precondition, Slot, Stats, Step};

    const BUTTON: &str = "export const Button = () => 'x'; // token=sk_live_abcdefghijklmnop1234";

    fn button() -> Recipe {
        Recipe {
            id: "abcdef123456".into(),
            title: "Add Button".into(),
            slots: vec![Slot { name: "componentName".into(), ..Slot::default() }],
            preconditions: vec![Precondition::new("file_exists", "package.json")],
            stats: Stats { replays: 2, ok: 2, ..Stats::default() },
            steps: vec![
                Folder::step("src/Button.tsx", None, BUTTON),
                Folder::step("bin.png", None, "\u{89}P\0G"),
                write("gone.ts", "h3"),
                Step::command("npm run build"),
            ],
            ..recipe("Add Button")
        }
    }

    #[tokio::test]
    async fn a_hint_shows_text_and_hides_the_rest() {
        let folder = Folder::of(&[]).with_blobs(&[BUTTON, "\u{89}P\0G"]);
        let hint = build(&button(), Some("matched Jaccard 0.9"), &folder, Some(&folder), MAX_CHARS).await.unwrap();
        assert!(!hint.contains("abcdefghijklmnop1234"), "{hint}");
        let head = "[mem:recipe:abcdef123456]\n<verified_recipe title=\"Add Button\" id=\"abcdef123456\">\nrecipe_id: abcdef123456\nmatched Jaccard 0.9\n\
                    A similar task was done before and verified (build passed; used 2x, 0 reverts).\n\
                    Reuse its approach where it fits this task; adjust names and paths, and do not copy blindly.\n\
                    Values that usually vary: componentName.\nPreconditions: file_exists=package.json.\nFile: src/Button.tsx\n```\nexport const Button";
        assert!(hint.starts_with(head), "{hint}");
        assert!(hint.ends_with("\nFile: bin.png (content unavailable)\nFile: gone.ts (content unavailable)\nCommand: npm run build\n</verified_recipe>"));
        assert_eq!(cite::parse(&hint), [cite(&button())]);
    }

    #[tokio::test]
    async fn a_file_that_is_there_is_shown_as_a_diff() {
        let folder = Folder::of(&[("src/Button.tsx", "export const Old = () => 'x';\n")]).with_blobs(&["export const Button = () => 'x';\n"]);
        let recipe = Recipe { steps: vec![Folder::step("src/Button.tsx", None, "export const Button = () => 'x';\n")], ..button() };
        let hint = build(&recipe, None, &folder, Some(&folder), MAX_CHARS).await.unwrap();
        assert!(hint.contains("@@") && hint.contains("-export const Old") && !hint.contains("```"), "{hint}");
        // Not when the path leads out of the workspace.
        let linked = Folder::of(&[("src/Button.tsx", "OUTSIDE")]).with_blobs(&["export const Button = () => 'x';\n"]).linked("src/Button.tsx");
        assert!(!build(&recipe, None, &linked, Some(&linked), MAX_CHARS).await.unwrap().contains("OUTSIDE"));
    }

    #[tokio::test]
    async fn a_hint_stays_short() {
        let long = "x".repeat(5000);
        let folder = Folder::of(&[]).with_blobs(&[&long]);
        let recipe = Recipe { steps: (0..9).map(|n| Folder::step(&format!("{n}.ts"), None, &long)).collect(), ..button() };
        let hint = build(&recipe, None, &folder, None, 2500).await.unwrap();
        assert!(js::len(&hint) < 3200 && hint.ends_with("\n… (more steps omitted)\n</verified_recipe>"));
        assert!(hint.contains(&format!("{}\n… (truncated)\n```", "x".repeat(FILE_MAX))));
    }

    #[test]
    fn a_stub_has_no_contents() {
        assert_eq!(
            stub(&button(), Some("similar intent")).unwrap(),
            "[mem:recipe:abcdef123456]\n<verified_recipe_stub title=\"Add Button\" id=\"abcdef123456\">\nsimilar intent\nrecipe_id: abcdef123456\n\
             Files: src/Button.tsx, bin.png, gone.ts\nSlots: componentName\nPreconditions: file_exists=package.json\n</verified_recipe_stub>"
        );
        let many = Recipe { steps: (0..10).map(|n| write(&format!("{n}.ts"), "h")).collect(), ..button() };
        assert!(stub(&many, None).unwrap().contains("7.ts (+2)\n"));
    }
}
