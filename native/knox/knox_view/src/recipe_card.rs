// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The card that asks before a recipe is replayed, in the chat (MC-35) and in the Recipes tab, and what is said afterwards.

use knox_types::protocol::turn::RecipeSlotPrompt;
use knox_util::i18n::Language;
use knox_util::js;

use crate::state::recipes::TurnRecipe;
use crate::text::Text;

/// What the user decides about before anything is written.
#[derive(Clone, Debug, PartialEq)]
pub struct RecipeCard {
    pub title: Text,
    /// The recipes, in order, when several together do the task.
    pub steps: Vec<Text>,
    /// Each one needs a value.
    pub slots: Vec<RecipeSlotPrompt>,
    /// Unset without `files`.
    pub files_key: Option<&'static str>,
    pub files: Vec<CardFile>,
    /// Markdown.
    pub preview: Option<String>,
    /// Every slot has a value.
    pub is_ready: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardFile {
    pub path: String,
    /// The recipe did not have it: it is written only when the user checks it.
    pub is_extra: bool,
    pub is_included: bool,
}

impl CardFile {
    pub fn label(&self, language: Language) -> String {
        if self.is_extra { format!("{} ({})", self.path, crate::TEXTS.translate(language, "recipeFileExtra", &[])) } else { self.path.clone() }
    }
}

impl RecipeCard {
    /// Unset when no card waits for the user.
    pub fn new(recipe: &TurnRecipe) -> Option<Self> {
        let it = &recipe.decision;
        let title = &it.recipe.as_ref().filter(|_| recipe.awaiting_choice)?.title;
        let steps: Vec<_> = it
            .compose
            .iter()
            .flat_map(|plan| &plan.recipes)
            .enumerate()
            .map(|(index, recipe)| Text::with("recipeComposeStep", &[("index", &(index + 1)), ("title", &recipe.title)]))
            .collect();
        let files: Vec<_> = it
            .files
            .iter()
            .flatten()
            .enumerate()
            .map(|(index, file)| CardFile { path: file.path.clone(), is_extra: file.extra == Some(true), is_included: recipe.included.contains(&index) })
            .collect();
        let files_key = if files.iter().any(|file| file.is_extra) { "recipeExtraFiles" } else { "recipePartialFiles" };
        let title = if it.compose.is_some() {
            Text::with("recipeComposeTitle", &[("title", title), ("count", &steps.len())])
        } else {
            Text::with("recipePreviewTitle", &[("title", title)])
        };
        Some(Self {
            title,
            steps,
            slots: it.slots.clone().unwrap_or_default(),
            files_key: (!files.is_empty()).then_some(files_key),
            files,
            preview: it.preview.as_deref().map(to_markdown).filter(|preview| !preview.is_empty()),
            is_ready: recipe.is_ready(),
        })
    }
}

/// The line above a reply that a recipe wrote or helped with (P6.5). One that was passed over is not mentioned.
#[derive(Clone, Debug, PartialEq)]
pub struct RecipeNotice<'a> {
    pub text: Text,
    /// The Git branch that has the adapted files.
    pub what_if: Option<Text>,
    /// The checkpoint before the replay.
    pub undo: Option<&'a str>,
    /// It worked often enough to become a skill (MC-42).
    pub can_promote: bool,
}

impl<'a> RecipeNotice<'a> {
    pub fn new(recipe: &'a TurnRecipe) -> Option<Self> {
        let it = &recipe.decision;
        let used = it.recipe.as_ref()?;
        let key = match it.mode.as_str() {
            "generate" => return None,
            _ if recipe.awaiting_choice => "recipeDecisionPreviewed",
            "exact" => "recipeDecisionExact",
            "adapt" => "recipeDecisionAdapt",
            _ => "recipeDecisionSuggest",
        };
        let applied = |text: &'a Option<String>| text.as_deref().filter(|text| !text.is_empty() && it.mode != "suggest");
        Some(Self {
            text: Text::with(key, &[("title", &used.title), ("uses", &used.uses), ("reverts", &used.reverts)]),
            what_if: applied(&it.what_if_branch).map(what_if),
            undo: applied(&it.undo_checkpoint_id),
            can_promote: used.skill_eligible == Some(true) && !recipe.awaiting_choice && recipe.skill_result.is_none(),
        })
    }
}

fn what_if(branch: &str) -> Text {
    Text::with("recipeWhatIfBranch", &[("branch", &branch)])
}

/// What became of a replay from the Recipes tab.
#[derive(Clone, Debug, PartialEq)]
pub enum Replayed<'a> {
    Applied { text: Text, what_if: Option<Text>, undo: Option<&'a str> },
    Failed(Text),
}

impl<'a> Replayed<'a> {
    pub fn new(recipe: &'a TurnRecipe) -> Option<Self> {
        let it = &recipe.decision;
        let title = &it.recipe.as_ref().filter(|_| !recipe.awaiting_choice)?.title;
        let replay = it.replay.as_ref()?;
        if replay.status != "applied" {
            let reason = replay.reason.as_deref().filter(|reason| !reason.is_empty()).unwrap_or("unknown");
            return Some(Self::Failed(Text::with("memoryRecipeReplayFailed", &[("title", title), ("reason", &reason)])));
        }
        let filled = |text: &'a Option<String>| text.as_deref().filter(|text| !text.is_empty());
        Some(Self::Applied {
            text: Text::with("recipeReplayApplied", &[("title", title), ("count", &replay.applied_paths.len())]),
            what_if: filled(&it.what_if_branch).map(what_if),
            undo: filled(&it.undo_checkpoint_id),
        })
    }
}

fn starts_diff(line: &str) -> bool {
    ["--- ", "+++ ", "diff --git ", "@@ "].iter().any(|start| line.starts_with(start))
}

/// `src/a.ts (cannot merge)` with the path as code.
fn path(text: &str) -> String {
    let text = js::trim(text);
    match re!(r"^(\S+)(\s+\(.*\))?$").captures(text) {
        Some(found) => format!("`{}`{}", &found[1], found.get(2).map_or("", |note| note.as_str())),
        None => format!("`{text}`"),
    }
}

/// A block of code that `text` cannot end.
fn fenced(language: &str, text: &str) -> String {
    let longest = re!(r"`{3,}").find_iter(text).map(|found| found.len()).max().unwrap_or(2);
    let fence = "`".repeat(longest + 1);
    format!("{fence}{language}\n{text}\n{fence}")
}

/// The host lists the files and commands, then the diffs, as plain text.
pub fn to_markdown(preview: &str) -> String {
    let text = preview.replace("\r\n", "\n");
    let text = js::trim(&text);
    if text.is_empty() || re!(r"(?m)^```").is_match(text) {
        return text.into();
    }
    if text.starts_with("Replay refused:") {
        return format!("**{text}**");
    }
    let mut lines = text.split('\n').skip_while(|line| js::trim(line).is_empty() || line.starts_with("This listing is instant")).peekable();
    let mut parts = Vec::new();
    if let Some(summary) = lines.next_if(|line| re!(r"^\d+\s+file\(s\),").is_match(js::trim(line))) {
        parts.push(format!("**{}**", js::trim(summary)));
    }
    let (mut notes, mut files, mut commands) = (Vec::new(), Vec::new(), Vec::new());
    while let Some(line) = lines.next_if(|line| !starts_diff(line)) {
        if js::trim(line).is_empty() {
            break;
        }
        if let Some(command) = re!(r"^command\s+(.*)$").captures(line) {
            commands.push(command[1].to_string());
        } else if let Some(file) = re!(r"^(create|modify|delete|unchanged|merge|conflict|missing_blob)\s+(\S.*)$").captures(line) {
            files.push(format!("- `{}` {}", &file[1], path(&file[2])));
        } else {
            notes.push(line.to_string());
        }
    }
    notes.extend(files);
    parts.push(notes.join("\n"));
    if !commands.is_empty() {
        parts.push(fenced("bash", &commands.join("\n")));
    }
    let rest = lines.collect::<Vec<_>>().join("\n");
    let rest = rest.trim_matches('\n');
    parts.push(if rest.lines().any(starts_diff) { fenced("diff", rest) } else { rest.into() });
    parts.retain(|part| !part.is_empty());
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use knox_types::protocol::turn::*;
    use serde::Deserialize;

    use super::*;
    use crate::state::recipes::RecipeSource;

    fn recipe(change: impl FnOnce(&mut RecipeDecision)) -> TurnRecipe {
        let used = RecipeRef { id: "r1".into(), title: "Add lint script".into(), uses: 5, skill_eligible: Some(true), ..Default::default() };
        let mut decision = RecipeDecision { mode: "exact".into(), recipe: Some(used), ..RecipeDecision::default() };
        change(&mut decision);
        TurnRecipe::new(decision, RecipeSource::Turn)
    }

    #[test]
    fn a_card_asks() {
        let file = |path: &str, extra| RecipeFilePrompt { path: path.into(), action: "create".into(), extra };
        let mut asked = recipe(|it| {
            it.preview = Some("1 file(s), +1 -0".into());
            it.files = Some(vec![file("a.ts", None), file("b.ts", Some(true))]);
            it.slots = Some(vec![RecipeSlotPrompt { name: "x".into(), ..Default::default() }]);
        });
        assert_eq!(RecipeCard::new(&asked), None);
        asked.awaiting_choice = true;
        let card = RecipeCard::new(&asked).unwrap();
        assert_eq!(
            (card.title, card.files_key, card.is_ready),
            (Text::with("recipePreviewTitle", &[("title", &"Add lint script")]), Some("recipeExtraFiles"), false)
        );
        assert_eq!(card.files.iter().map(|file| file.is_included).collect::<Vec<_>>(), [true, false]);
        assert!(card.files[1].label(Language::English).starts_with("b.ts ("));
        assert_eq!(card.preview.as_deref(), Some("**1 file(s), +1 -0**"));

        let step = |id: &str| PlannedRecipe { id: id.into(), title: id.to_uppercase(), ..Default::default() };
        asked.decision.compose = Some(RecipePlan { recipes: vec![step("a"), step("b")], ..Default::default() });
        let card = RecipeCard::new(&asked).unwrap();
        assert_eq!(card.title, Text::with("recipeComposeTitle", &[("title", &"Add lint script"), ("count", &2)]));
        assert_eq!(card.steps[1], Text::with("recipeComposeStep", &[("index", &2), ("title", &"B")]));
    }

    #[test]
    fn a_notice_names_the_recipe() {
        let applied =
            |mode: &str| recipe(|it| (it.mode, it.undo_checkpoint_id, it.what_if_branch) = (mode.into(), Some("cp1".into()), Some("what-if/a".into())));
        let text = |key| Text::with(key, &[("title", &"Add lint script"), ("uses", &5), ("reverts", &0)]);
        let used = recipe(|_| {});
        assert_eq!(RecipeNotice::new(&used), Some(RecipeNotice { text: text("recipeDecisionExact"), what_if: None, undo: None, can_promote: true }));
        let (adapted, hinted) = (applied("adapt"), applied("suggest"));
        assert_eq!(
            RecipeNotice::new(&adapted).map(|notice| (notice.text, notice.undo, notice.what_if.is_some())),
            Some((text("recipeDecisionAdapt"), Some("cp1"), true))
        );
        assert_eq!(RecipeNotice::new(&hinted).map(|notice| (notice.text, notice.undo, notice.what_if)), Some((text("recipeDecisionSuggest"), None, None)));
        let waiting = TurnRecipe { awaiting_choice: true, ..applied("exact") };
        assert_eq!(RecipeNotice::new(&waiting).map(|notice| (notice.text, notice.can_promote)), Some((text("recipeDecisionPreviewed"), false)));
        assert_eq!(RecipeNotice::new(&applied("generate")), None);
        assert_eq!(RecipeNotice::new(&recipe(|it| it.recipe = None)), None);
        crate::text::assert_translated([
            "recipeDecisionExact",
            "recipeDecisionAdapt",
            "recipeDecisionSuggest",
            "recipeDecisionPreviewed",
            "recipePreviewLatency",
            "recipeSlotsNeedValues",
            "recipePartialFiles",
        ]);
    }

    #[test]
    fn what_became_of_a_replay() {
        let replay = |status: &str, reason: Option<&str>| RecipeReplaySummary {
            status: status.into(),
            applied_paths: vec!["a.ts".into()],
            reason: reason.map(Into::into),
        };
        let applied = recipe(|it| (it.replay, it.undo_checkpoint_id) = (Some(replay("applied", None)), Some("cp1".into())));
        let text = Text::with("recipeReplayApplied", &[("title", &"Add lint script"), ("count", &1)]);
        assert_eq!(Replayed::new(&applied), Some(Replayed::Applied { text, what_if: None, undo: Some("cp1") }));
        let failed = |reason: &str| Some(Replayed::Failed(Text::with("memoryRecipeReplayFailed", &[("title", &"Add lint script"), ("reason", &reason)])));
        assert_eq!(Replayed::new(&recipe(|it| it.replay = Some(replay("failed_apply", Some("drift"))))), failed("drift"));
        assert_eq!(Replayed::new(&recipe(|it| it.replay = Some(replay("failed_apply", None)))), failed("unknown"));
        assert_eq!(Replayed::new(&recipe(|_| {})), None);
    }

    #[derive(Deserialize)]
    struct Case {
        preview: String,
        markdown: String,
    }

    #[test]
    fn as_in_2_x() {
        let cases: Vec<Case> = serde_json::from_str(include_str!("../fixtures/recipe_previews.json")).unwrap();
        assert!(cases.len() > 8);
        for case in cases {
            assert_eq!(to_markdown(&case.preview), case.markdown, "{}", case.preview);
        }
    }

    #[test]
    fn a_diff_of_markdown_stays_in_its_block() {
        let markdown = to_markdown("1 file(s), +3 -0\nmodify README.md\n\n--- a/README.md\n+++ b/README.md\n ```sh\n+npm test\n ```");
        assert!(markdown.ends_with("\n ```\n````") && markdown.contains("\n````diff\n--- a/README.md"), "{markdown}");
    }
}
