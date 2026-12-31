// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Recipes: the one that fits the chat's turn, and the Recipes tab of the Memory page.

use std::collections::BTreeSet;

use indexmap::IndexMap;
use knox_types::protocol::turn::{RecipeCaptureOutcome, RecipeDecision, RecipeMatchOutcome, RecipeReplay, RecipeSettings};
use knox_util::js;

use crate::memory::browse::recipe_id;
use crate::memory::recipes::{Edits, Recipe, RecipeFilter, Status};
use crate::text::Text;

/// Where a [`TurnRecipe`] comes from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecipeSource {
    #[default]
    Turn,
    /// Preview or Replay in the Recipes tab.
    Tab,
}

/// The recipe that fits this turn (MC-25), and its card.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TurnRecipe {
    pub decision: RecipeDecision,
    /// The files, by their place in `decision.files`, that Apply writes. Ones outside the recipe start unchecked.
    pub included: BTreeSet<usize>,
    /// The card waits for Apply or Skip.
    pub awaiting_choice: bool,
    pub source: RecipeSource,
    /// What became of "Promote to skill" (MC-42).
    pub skill_result: Option<String>,
}

impl TurnRecipe {
    pub fn new(decision: RecipeDecision, source: RecipeSource) -> Self {
        let files = decision.files.iter().flatten().enumerate();
        let included = files.filter(|(_, file)| file.extra != Some(true)).map(|(index, _)| index).collect();
        Self { decision, included, source, ..Self::default() }
    }

    /// MC-35, MC-32: a replay that has something to show and that the user did not answer yet.
    pub fn needs_choice(&self) -> bool {
        let it = &self.decision;
        let is_waiting = it.recipe.is_some() && matches!(it.mode.as_str(), "exact" | "adapt") && it.needs_confirmation && it.replay.is_none();
        let has_slots = it.slots.as_ref().is_some_and(|slots| !slots.is_empty());
        let has_files = it.files.as_ref().is_some_and(|files| !files.is_empty());
        is_waiting && (it.preview.as_ref().is_some_and(|preview| !preview.is_empty()) || has_slots || has_files || it.compose.is_some())
    }

    /// Every slot has a value.
    pub fn is_ready(&self) -> bool {
        self.decision.slots.iter().flatten().all(|slot| slot.value.as_deref().is_some_and(|value| !js::trim(value).is_empty()))
    }

    /// The request that applies it. `None`: there is no recipe.
    pub fn replay(&self) -> Option<RecipeReplay> {
        let it = &self.decision;
        let slots = it.slots.iter().flatten().filter_map(|slot| Some((slot.name.clone(), js::trim(slot.value.as_deref()?).to_string())));
        let slots: IndexMap<_, _> = slots.filter(|(_, value)| !value.is_empty()).collect();
        let paths = |extra: bool| -> Vec<String> {
            let files = it.files.iter().flatten().enumerate();
            files.filter(|(index, file)| self.included.contains(index) && (file.extra == Some(true)) == extra).map(|(_, file)| file.path.clone()).collect()
        };
        let compose = it.compose.as_ref().map(|compose| &compose.recipes).filter(|recipes| recipes.len() > 1);
        Some(RecipeReplay {
            recipe_id: it.recipe.as_ref()?.id.clone(),
            slot_values: Some(slots).filter(|slots| !slots.is_empty()),
            include_paths: it.files.as_ref().filter(|files| !files.is_empty()).map(|_| paths(false)),
            approved_extra_paths: Some(paths(true)).filter(|paths| !paths.is_empty()),
            compose_ids: compose.map(|recipes| recipes.iter().map(|recipe| recipe.id.clone()).collect()),
        })
    }

    /// A line that compaction keeps, so that later turns still know the recipe.
    pub fn loop_line(&self) -> String {
        let it = &self.decision;
        let near = it.matches.as_ref().and_then(|matches| matches.first());
        let (id, title) = match (&it.recipe, near) {
            (Some(recipe), _) => (recipe.id.as_str(), recipe.title.replace('"', "")),
            (None, Some(near)) => (near.id.as_str(), near.title.replace('"', "")),
            (None, None) => ("", String::new()),
        };
        let verb = match it.mode.as_str() {
            _ if self.awaiting_choice => "previewed",
            "exact" => "reused",
            "adapt" => "adapted",
            "suggest" => "hinted",
            _ => "skipped",
        };
        let title = if title.is_empty() { title } else { format!(" \"{title}\"") };
        let id = if id.is_empty() { String::new() } else { format!(" id={id}") };
        format!("Last recipe decision: {verb}{title}{id}")
    }
}

/// For the model, when a replay that the user approved did not land.
pub fn failure_note(reason: &str) -> String {
    format!("A saved recipe was tried first and did not apply. Reason: {reason}\nNo files were changed by it.")
}

/// The row that is open.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenRecipe {
    pub id: String,
    pub edits: Edits,
    /// What a replay would change, as Markdown.
    pub preview: Option<String>,
    pub is_loading: bool,
}

/// What the Recipes tab asks before it goes on. The recipe is `id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipeQuestion {
    /// There is no way back.
    Retire { id: String },
    /// Other projects may use it. Needs the user's consent.
    Share { id: String, has_consent: bool },
}

impl RecipeQuestion {
    pub fn id(&self) -> &str {
        match self {
            Self::Retire { id } | Self::Share { id, .. } => id,
        }
    }

    pub fn can_confirm(&self) -> bool {
        !matches!(self, Self::Share { has_consent: false, .. })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecipeTask {
    Change { id: String },
    Save,
    Refuse,
}

#[derive(Clone, Debug, Default)]
pub struct RecipesState {
    /// In the Recipes tab: what Preview or Replay asks about.
    pub current: Option<TurnRecipe>,
    /// Off until the host says otherwise.
    pub settings: RecipeSettings,
    /// What the last turn left as a recipe.
    pub capture: Option<RecipeCaptureOutcome>,

    pub list: Vec<Recipe>,
    /// The turns before the last one too.
    pub captures: Vec<RecipeCaptureOutcome>,
    /// What the last request found.
    pub last_match: Option<RecipeMatchOutcome>,
    pub is_loading: bool,
    /// One at a time.
    pub running: Option<RecipeTask>,
    pub error: Option<Text>,
    pub filter: RecipeFilter,
    pub open: Option<OpenRecipe>,
    pub question: Option<RecipeQuestion>,
    /// What became of a skill.
    pub skill_result: Option<String>,
}

impl RecipesState {
    /// Another chat opens. What the page asks about stays.
    pub fn leave_chat(&mut self) {
        self.current.take_if(|current| current.source == RecipeSource::Turn);
    }

    pub fn get(&self, id: &str) -> Option<&Recipe> {
        self.list.iter().find(|recipe| recipe.item.id == id)
    }

    /// The verified recipe that a workflow memory stands for. The memory's row can replay it.
    pub fn linked(&self, memory: &str) -> Option<&Recipe> {
        self.get(recipe_id(memory)?).filter(|recipe| recipe.status == Status::Verified)
    }

    /// The buttons of this row wait.
    pub fn is_busy(&self, id: &str) -> bool {
        matches!(&self.running, Some(RecipeTask::Change { id: busy }) if busy == id)
    }
}

#[cfg(test)]
mod tests {
    use knox_types::protocol::turn::*;

    use super::*;

    fn recipe(change: impl FnOnce(&mut RecipeDecision)) -> TurnRecipe {
        let recipe = RecipeRef { id: "r1".into(), title: "Add lint script".into(), uses: 3, reverts: 0, score: 0.9, skill_eligible: None };
        let mut decision = RecipeDecision { mode: "exact".into(), recipe: Some(recipe), ..RecipeDecision::default() };
        change(&mut decision);
        TurnRecipe::new(decision, RecipeSource::Turn)
    }

    fn slot(value: Option<&str>) -> RecipeSlotPrompt {
        RecipeSlotPrompt { name: "x".into(), kind: "identifier".into(), value: value.map(Into::into), ..Default::default() }
    }

    fn file(path: &str, extra: bool) -> RecipeFilePrompt {
        RecipeFilePrompt { path: path.into(), action: "create".into(), extra: Some(extra) }
    }

    #[test]
    fn lines_for_later_turns() {
        assert_eq!(recipe(|_| {}).loop_line(), "Last recipe decision: reused \"Add lint script\" id=r1");
        assert_eq!(recipe(|it| it.mode = "generate".into()).loop_line(), "Last recipe decision: skipped \"Add lint script\" id=r1");
    }

    #[test]
    fn choices() {
        let asks = |change: fn(&mut RecipeDecision)| {
            let change = |it: &mut RecipeDecision| {
                it.needs_confirmation = true;
                change(it);
            };
            recipe(change).needs_choice()
        };
        assert!(asks(|it| it.preview = Some("x".into())));
        assert!(asks(|it| (it.preview, it.mode) = (Some("x".into()), "adapt".into())));
        assert!(asks(|it| it.slots = Some(vec![slot(None)])));
        assert!(asks(|it| it.files = Some(vec![file("a.ts", false)])));
        assert!(!asks(|_| {}));
        assert!(!asks(|it| (it.preview, it.needs_confirmation) = (Some("x".into()), false)));
        assert!(!asks(|it| (it.preview, it.mode) = (Some("x".into()), "suggest".into())));
        assert!(!asks(|it| (it.preview, it.replay) = (Some("x".into()), Some(RecipeReplaySummary::default()))));
        assert!(!recipe(|it| it.slots = Some(vec![slot(None)])).is_ready());
        assert!(recipe(|it| it.slots = Some(vec![slot(Some("Card"))])).is_ready());
    }

    #[test]
    fn what_apply_asks_for() {
        let mut recipe = recipe(|it| {
            it.slots = Some(vec![slot(Some(" Card "))]);
            it.files = Some(vec![file("a.ts", false), file("b.ts", false), file("c.ts", true)]);
            let step = |id: &str| PlannedRecipe { id: id.into(), ..Default::default() };
            it.compose = Some(RecipePlan { recipes: vec![step("r1"), step("r2")], ..Default::default() });
        });
        let paths = |list: Option<Vec<String>>| list.unwrap_or_default().join(" ");
        let replay = recipe.replay().unwrap();
        assert_eq!((replay.recipe_id.as_str(), replay.slot_values.unwrap()["x"].as_str()), ("r1", "Card"));
        assert_eq!((paths(replay.include_paths), replay.approved_extra_paths), ("a.ts b.ts".into(), None));
        assert_eq!(paths(replay.compose_ids), "r1 r2");
        recipe.included = [1, 2].into();
        let replay = recipe.replay().unwrap();
        assert_eq!((paths(replay.include_paths), paths(replay.approved_extra_paths)), ("b.ts".into(), "c.ts".into()));
    }
}
