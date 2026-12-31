// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Recipes tab (MC-70): rows, filters, families, what may be done with a recipe, and its inspector.

use std::cmp::Reverse;

use indexmap::{IndexMap, IndexSet};
use knox_types::protocol::turn::{
    RecipeCaptureOutcome, RecipeListItem, RecipeMatchOutcome, RecipePatch, RecipePreconditionView, RecipeSettings, RecipeSlotView, RecipeStepView,
};
use knox_util::i18n::Language;
use knox_util::js;

use super::format::time_ago;
use crate::TEXTS;
use crate::text::Text;

/// Checkpoints that a row links to.
const SHOWN_CHECKPOINTS: usize = 3;

macro_rules! words {
    ($($(#[$meta:meta])* $name:ident { $($variant:ident = $word:literal => $key:literal),* $(,)? })*) => {$(
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant),* }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant),*];

            pub fn parse(word: &str) -> Option<Self> {
                match word {
                    $($word => Some(Self::$variant),)*
                    _ => None,
                }
            }

            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $word),*
                }
            }

            pub fn label_key(self) -> &'static str {
                match self {
                    $(Self::$variant => $key),*
                }
            }
        }
    )*};
}

words! {
    Status {
        Candidate = "candidate" => "memoryRecipeStatus_candidate",
        Verified = "verified" => "memoryRecipeStatus_verified",
        Quarantined = "quarantined" => "memoryRecipeStatus_quarantined",
        Retired = "retired" => "memoryRecipeStatus_retired",
    }
    Scope { Project = "project" => "memoryRecipeScopeProject", Global = "global" => "memoryRecipeGlobal" }
    /// What proved that a recipe works.
    Oracle {
        Build = "build" => "memoryRecipeOracle_build",
        Test = "test" => "memoryRecipeOracle_test",
        Lsp = "lsp" => "memoryRecipeOracle_lsp",
        User = "user" => "memoryRecipeOracle_user",
    }
    /// What a recipe may have besides its steps.
    Kind { Slots = "slots" => "memoryRecipeKindSlots", Skill = "skill" => "memoryRecipeKindSkill" }
    SortBy { Recent = "recent" => "memoryRecipeSortRecent", Uses = "uses" => "memoryRecipeSortUses", Score = "score" => "memoryRecipeSortScore" }
    SlotKind {
        Identifier = "identifier" => "memoryRecipeSlotKind_identifier",
        Path = "path" => "memoryRecipeSlotKind_path",
        Package = "package" => "memoryRecipeSlotKind_package",
        Text = "text" => "memoryRecipeSlotKind_text",
    }
    /// The conditions that the user may write; the host adds others.
    PreconditionKind {
        FileExists = "file_exists" => "memoryRecipePreKind_file_exists",
        FileAbsent = "file_absent" => "memoryRecipePreKind_file_absent",
        Dependency = "dependency" => "memoryRecipePreKind_dependency",
    }
    /// When a recipe answers a request in place of the model.
    AutoReplay {
        Off = "off" => "recipesAutoReplay_off",
        Ask = "ask" => "recipesAutoReplay_ask",
        Exact = "exact" => "recipesAutoReplay_exact",
        Adapt = "adapt" => "recipesAutoReplay_adapt",
    }
}

/// Off for what this version does not know.
pub fn auto_replay(settings: &RecipeSettings) -> AutoReplay {
    AutoReplay::parse(&settings.auto_replay).unwrap_or(AutoReplay::Off)
}

/// A row that the tab can show.
#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub status: Status,
    pub scope: Scope,
    pub oracle: Option<Oracle>,
    pub item: RecipeListItem,
}

/// A button of a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Pin,
    Unpin,
    Verify,
    /// Back to a candidate.
    Restore,
    SkillForProject,
    SkillForAll,
    ShareWithProjects,
    KeepInProject,
    Preview,
    Replay,
    Quarantine,
    Retire,
}

impl Action {
    pub fn label_key(self) -> &'static str {
        match self {
            Self::Pin => "memoryRecipePin",
            Self::Unpin => "memoryRecipeUnpin",
            Self::Verify => "memoryRecipeVerify",
            Self::Restore => "memoryRecipeRestore",
            Self::SkillForProject => "recipePromoteProject",
            Self::SkillForAll => "recipePromoteGlobal",
            Self::ShareWithProjects => "memoryRecipePromoteScope",
            Self::KeepInProject => "memoryRecipeDemoteScope",
            Self::Preview => "memoryRecipePreview",
            Self::Replay => "memoryRecipeReplay",
            Self::Quarantine => "memoryRecipeQuarantine",
            Self::Retire => "memoryRecipeRetire",
        }
    }

    /// A Lucide icon.
    pub fn icon(self) -> Option<&'static str> {
        Some(match self {
            Self::Pin => "pin",
            Self::Unpin => "pin-off",
            Self::Verify => "check",
            Self::Restore => "rotate-ccw",
            Self::SkillForProject | Self::SkillForAll => "zap",
            Self::Preview => "eye",
            Self::Replay => "rotate-cw",
            Self::Quarantine => "alert-triangle",
            Self::Retire => "trash-2",
            Self::ShareWithProjects | Self::KeepInProject => return None,
        })
    }
}

/// `is_enabled`: apart from a request that runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub action: Action,
    pub hint: Option<Text>,
    pub is_enabled: bool,
}

impl Recipe {
    /// Unset for a status that this version does not know.
    pub fn new(mut item: RecipeListItem) -> Option<Self> {
        let status = Status::parse(&item.status).filter(|_| !item.id.is_empty())?;
        if item.title.is_empty() {
            item.title = js::truncate(&item.id, 12).into();
        }
        let scope = Scope::parse(&item.scope).unwrap_or(Scope::Project);
        Some(Self { status, scope, oracle: item.oracle_kind.as_deref().and_then(Oracle::parse), item })
    }

    pub fn is_pinned(&self) -> bool {
        self.item.pinned == Some(true)
    }

    pub fn slots(&self) -> &[RecipeSlotView] {
        self.item.slots.as_deref().unwrap_or_default()
    }

    pub fn preconditions(&self) -> &[RecipePreconditionView] {
        self.item.preconditions.as_deref().unwrap_or_default()
    }

    /// Enough clean replays to become a skill (MC-42).
    pub fn is_skill_eligible(&self) -> bool {
        self.item.skill_eligible == Some(true)
    }

    fn slot_value(&self, slot: &str) -> Option<&str> {
        self.item.slot_values.as_ref()?.get(slot).map(String::as_str).filter(|value| !value.is_empty())
    }

    /// The part of its replays that worked.
    fn success(&self) -> f64 {
        let total = self.item.ok + self.item.reverted + self.item.failed_verify;
        if total == 0 { 0. } else { f64::from(self.item.ok) / f64::from(total) }
    }

    fn changed_at(&self) -> &str {
        if self.item.updated_at.is_empty() { self.item.last_replayed_at.as_deref().unwrap_or_default() } else { &self.item.updated_at }
    }

    /// The checks before a replay, for the question whether other projects may use the recipe.
    pub fn checks(&self) -> String {
        let checks: Vec<_> = self.preconditions().iter().map(|check| format!("{} {}", check.kind, check.value)).collect();
        if checks.is_empty() { "—".into() } else { checks.join(", ") }
    }

    /// What the user may do. The host checks it again (T5, T13).
    pub fn buttons(&self) -> Vec<Button> {
        use Action::*;
        let is_verified = self.status == Status::Verified;
        let hint = |key| Some(Text::key(key));
        let has_checks = !self.preconditions().is_empty();
        let share_hint =
            if has_checks { Text::with("memoryRecipePromoteScopeHint", &[("checks", &self.checks())]) } else { Text::key("memoryRecipeNeedsPrecondition") };
        [
            (if self.is_pinned() { Unpin } else { Pin }, self.status != Status::Retired, None),
            (Verify, self.status == Status::Candidate && self.item.oracle_kind.is_some(), hint("memoryRecipeVerifyHint")),
            (Restore, self.status == Status::Quarantined, hint("memoryRecipeRestoreHint")),
            (SkillForProject, is_verified && self.is_skill_eligible(), None),
            (SkillForAll, is_verified && self.is_skill_eligible(), None),
            (ShareWithProjects, is_verified && self.scope == Scope::Project, Some(share_hint)),
            (KeepInProject, self.scope == Scope::Global, None),
            (Preview, is_verified, hint("memoryRecipePreviewHint")),
            (Replay, is_verified, hint("memoryRecipeReplayHint")),
            (Quarantine, is_verified || self.status == Status::Candidate, hint("memoryRecipeQuarantineHint")),
            (Retire, self.status != Status::Retired, hint("memoryRecipeRetireHint")),
        ]
        .into_iter()
        .filter(|(_, is_shown, _)| *is_shown)
        .map(|(action, _, hint)| Button { action, hint, is_enabled: action != ShareWithProjects || has_checks })
        .collect()
    }

    pub fn allows(&self, action: Action) -> bool {
        self.buttons().iter().any(|button| button.action == action && button.is_enabled)
    }

    /// The line below the title.
    pub fn stats(&self, now: i64, language: Language) -> String {
        let when = time_ago(self.item.last_replayed_at.as_deref(), now).show(language);
        [
            Text::with("memoryRecipeUses", &[("count", &self.item.uses)]),
            Text::with("memoryRecipeReverts", &[("count", &self.item.reverted)]),
            Text::with("memoryRecipeFailedVerify", &[("count", &self.item.failed_verify)]),
            Text::with("memoryRecipeFiles", &[("count", &self.item.files)]),
            Text::with("memoryRecipeLastUsed", &[("when", &when)]),
        ]
        .map(|text| text.show(language))
        .join(" · ")
    }

    /// The checkpoints it came from: the id and the short form.
    pub fn checkpoints(&self) -> impl Iterator<Item = (&str, &str)> {
        self.item.source_checkpoint_ids.iter().take(SHOWN_CHECKPOINTS).map(|id| (id.as_str(), js::truncate(id, 8)))
    }

    /// The badge that tells it from the others of its family.
    pub fn variant(&self, slot: Option<&str>) -> Option<Text> {
        slot.and_then(|slot| Some(Text::with("memoryRecipeVariant", &[("slot", &slot), ("value", &self.slot_value(slot)?)])))
    }

    /// `componentName (Name) = Button · e.g. Card`
    pub fn slot_lines(&self, language: Language) -> Vec<String> {
        let line = |slot: &RecipeSlotView| {
            let kind = SlotKind::parse(&slot.kind).map_or_else(|| slot.kind.clone(), |kind| TEXTS.translate(language, kind.label_key(), &[]));
            let value = self.slot_value(&slot.name).map(|value| format!(" = {value}")).unwrap_or_default();
            let examples = slot.examples.as_ref().filter(|examples| !examples.is_empty()).map(|examples| examples.join(", "));
            let examples = examples.map(|examples| format!(" · {}", TEXTS.translate(language, "memoryRecipeSlotExamples", &[("examples", &examples)])));
            format!("{} ({kind}){value}{}", slot.name, examples.unwrap_or_default())
        };
        self.slots().iter().map(line).collect()
    }

    pub fn precondition_lines(&self, language: Language) -> Vec<String> {
        self.preconditions().iter().map(|check| format!("{}: {}", precondition_label(&check.kind).show(language), check.value)).collect()
    }

    pub fn step_lines(&self, language: Language) -> Vec<String> {
        let line = |step: &RecipeStepView| {
            let text = |key| TEXTS.translate(language, key, &[]);
            let path = step.path.as_deref().unwrap_or_default();
            match step.kind.as_str() {
                "command" => format!("{}: {}", text("memoryRecipeStep_command"), step.command.as_deref().unwrap_or_default()),
                "write_file" => format!("{} {path}", text("memoryRecipeStep_write_file")),
                "delete_file" => format!("{} {path}", text("memoryRecipeStep_delete_file")),
                kind => format!("{kind} {path}"),
            }
        };
        self.item.steps.iter().flatten().map(line).collect()
    }

    /// What proved it, with the command.
    pub fn oracle_line(&self, language: Language) -> Option<String> {
        let kind = self.item.oracle_kind.as_deref()?;
        let kind = self.oracle.map_or_else(|| kind.to_string(), |oracle| TEXTS.translate(language, oracle.label_key(), &[]));
        let command = self.item.oracle_command.as_ref().filter(|command| !command.is_empty()).map(|command| format!(" ({command})"));
        Some(format!("{kind}{}", command.unwrap_or_default()))
    }
}

pub fn precondition_label(kind: &str) -> Text {
    Text::key(match kind {
        "file_exists" => "memoryRecipePreKind_file_exists",
        "file_absent" => "memoryRecipePreKind_file_absent",
        "dependency" => "memoryRecipePreKind_dependency",
        "language" => "memoryRecipePreKind_language",
        "framework" => "memoryRecipePreKind_framework",
        "clean_paths" => "memoryRecipePreKind_clean_paths",
        kind => return Text::Plain(kind.replace('_', " ")),
    })
}

/// Unset: all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecipeFilter {
    pub query: String,
    pub status: Option<Status>,
    pub scope: Option<Scope>,
    pub oracle: Option<Oracle>,
    pub kind: Option<Kind>,
    pub sort: SortBy,
}

impl Default for RecipeFilter {
    fn default() -> Self {
        Self { query: String::new(), status: None, scope: None, oracle: None, kind: None, sort: SortBy::Recent }
    }
}

impl RecipeFilter {
    pub fn apply<'a>(&self, recipes: &'a [Recipe]) -> Vec<&'a Recipe> {
        let query = js::trim(&self.query).to_lowercase();
        let has_kind = |recipe: &Recipe| match self.kind {
            None => true,
            Some(Kind::Slots) => !recipe.slots().is_empty(),
            Some(Kind::Skill) => recipe.is_skill_eligible(),
        };
        let mut found: Vec<_> = recipes
            .iter()
            .filter(|recipe| self.status.is_none_or(|status| recipe.status == status))
            .filter(|recipe| self.scope.is_none_or(|scope| recipe.scope == scope))
            .filter(|recipe| self.oracle.is_none() || recipe.oracle == self.oracle)
            .filter(|recipe| has_kind(recipe) && (query.is_empty() || searched_text(recipe).contains(&query)))
            .collect();
        let newest = |a: &Recipe, b: &Recipe| js::compare(b.changed_at(), a.changed_at());
        let by_id = |a: &Recipe, b: &Recipe| js::compare(&a.item.id, &b.item.id);
        match self.sort {
            SortBy::Recent => found.sort_by(|a, b| newest(a, b).then_with(|| by_id(a, b))),
            SortBy::Uses => found.sort_by(|a, b| b.item.uses.cmp(&a.item.uses).then_with(|| newest(a, b)).then_with(|| by_id(a, b))),
            SortBy::Score => found.sort_by(|a, b| {
                let rank = |recipe: &Recipe| (Reverse(recipe.is_pinned()), Reverse(recipe.item.uses));
                rank(a).0.cmp(&rank(b).0).then_with(|| b.success().total_cmp(&a.success())).then_with(|| rank(a).1.cmp(&rank(b).1)).then_with(|| by_id(a, b))
            }),
        }
        found
    }
}

fn searched_text(recipe: &Recipe) -> String {
    let it = &recipe.item;
    let steps = it.steps.iter().flatten().filter_map(|step| step.path.as_ref().or(step.command.as_ref()));
    let texts = [Some(&it.title), it.intent_text.as_ref(), it.intent_fingerprint.as_ref(), it.notes.as_ref()].into_iter().flatten();
    texts.chain(steps).chain(recipe.slots().iter().map(|slot| &slot.name)).map(String::as_str).collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Recipes that differ in what fills their slots.
#[derive(Clone, Debug, PartialEq)]
pub struct Family<'a> {
    pub id: &'a str,
    /// The value in the title is replaced with the slot's name.
    pub title: String,
    /// The slot that tells them apart.
    pub slot: Option<&'a str>,
    pub recipes: Vec<&'a Recipe>,
}

pub fn families<'a>(recipes: &[&'a Recipe]) -> Vec<Family<'a>> {
    let mut groups = IndexMap::<&str, Vec<&Recipe>>::new();
    for recipe in recipes {
        let id = recipe.item.family_id.as_deref().filter(|id| !id.is_empty()).unwrap_or(&recipe.item.id);
        groups.entry(id).or_default().push(recipe);
    }
    let family = |(id, recipes): (&'a str, Vec<&'a Recipe>)| {
        let first = recipes[0];
        let slot = telling_slot(&recipes);
        let title = match slot.and_then(|slot| Some((slot, first.slot_value(slot)?))) {
            Some((slot, value)) => first.item.title.replace(value, &format!("{{{slot}}}")),
            None => first.item.title.clone(),
        };
        Family { id, title, slot, recipes }
    };
    groups.into_iter().map(family).collect()
}

fn telling_slot<'a>(recipes: &[&'a Recipe]) -> Option<&'a str> {
    let names: IndexSet<&str> = recipes.iter().flat_map(|recipe| recipe.slots()).map(|slot| slot.name.as_str()).collect();
    let differs = |name: &&str| recipes.iter().filter_map(|recipe| recipe.slot_value(name)).collect::<IndexSet<_>>().len() > 1;
    names.into_iter().find(differs).or_else(|| recipes[0].slots().first().map(|slot| slot.name.as_str()))
}

/// Why the last turn became no recipe.
fn skip_key(reason: Option<&str>) -> &'static str {
    match reason.unwrap_or_default() {
        "" => "memoryRecipeSkip_unknown",
        "no_session" => "memoryRecipeSkip_no_session",
        "no_turn_mark" => "memoryRecipeSkip_no_turn_mark",
        "history_truncated" => "memoryRecipeSkip_history_truncated",
        "no_mutation" => "memoryRecipeSkip_no_mutation",
        "no_oracle" => "memoryRecipeSkip_no_oracle",
        "oracle_failed" => "memoryRecipeSkip_oracle_failed",
        "no_checkpoint" => "memoryRecipeSkip_no_checkpoint",
        "no_changes" => "memoryRecipeSkip_no_changes",
        "too_many_files" => "memoryRecipeSkip_too_many_files",
        "secret_detected" => "memoryRecipeSkip_secret_detected",
        "no_intent" => "memoryRecipeSkip_no_intent",
        "delete_not_replayable" => "memoryRecipeSkip_delete_not_replayable",
        "user_refused" => "memoryRecipeSkip_user_refused",
        "too_large" => "memoryRecipeSkip_too_large",
        "disabled" => "memoryRecipeSkip_disabled",
        _ => "memoryRecipeSkip_error",
    }
}

/// What became of the last turn.
pub fn capture_notice(capture: &RecipeCaptureOutcome, language: Language) -> String {
    if !capture.captured {
        return TEXTS.translate(language, skip_key(capture.reason.as_deref()), &[]);
    }
    let status = capture.status.as_deref().and_then(Status::parse).unwrap_or(Status::Candidate);
    let status = TEXTS.translate(language, status.label_key(), &[]);
    TEXTS.translate(language, "memoryRecipeCaptured", &[("title", &capture.title.as_deref().unwrap_or_default()), ("status", &status)])
}

/// How many turns before the last one became no recipe.
pub fn earlier_skips(last: &RecipeCaptureOutcome, captures: &[RecipeCaptureOutcome]) -> Option<Text> {
    let skips = captures.iter().filter(|capture| !capture.captured).count().saturating_sub(usize::from(!last.captured));
    (skips > 0).then(|| Text::with("memoryRecipesEarlierSkips", &[("count", &skips)]))
}

/// Why no recipe answered the last request. Unset when one did: the chat says so.
pub fn match_notice(found: &RecipeMatchOutcome) -> Option<Text> {
    if !matches!(found.mode.as_str(), "exact" | "adapt" | "suggest" | "generate") || found.replayable && found.mode != "generate" {
        return None;
    }
    let title = found.title.as_deref().filter(|title| !title.is_empty() && !found.replayable);
    Some(title.map_or(Text::key("memoryRecipeMatchNone"), |title| {
        let percent = found.score.map(|score| js::number_to_string(js::round(score * 100.))).unwrap_or_default();
        Text::with("memoryRecipeMatchNearMiss", &[("title", &title), ("percent", &percent)])
    }))
}

/// What the user changes in the inspector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edits {
    pub title: String,
    pub notes: String,
    /// One more slot, when it has a name.
    pub slot_name: String,
    pub slot_kind: SlotKind,
    /// One more condition, when it has a value.
    pub precondition_kind: PreconditionKind,
    pub precondition_value: String,
}

impl Edits {
    pub fn new(recipe: &Recipe) -> Self {
        Self {
            title: recipe.item.title.clone(),
            notes: recipe.item.notes.clone().unwrap_or_default(),
            slot_name: String::new(),
            slot_kind: SlotKind::Identifier,
            precondition_kind: PreconditionKind::FileExists,
            precondition_value: String::new(),
        }
    }

    pub fn patch(&self, recipe: &Recipe) -> RecipePatch {
        let known_kind =
            |slot: &RecipeSlotView| RecipeSlotView { kind: SlotKind::parse(&slot.kind).unwrap_or(SlotKind::Identifier).as_str().into(), ..slot.clone() };
        let mut slots: Vec<_> = recipe.slots().iter().map(known_kind).collect();
        let name = js::trim(&self.slot_name);
        if !name.is_empty() && !slots.iter().any(|slot| slot.name == name) {
            slots.push(RecipeSlotView { name: name.into(), kind: self.slot_kind.as_str().into(), examples: None });
        }
        let mut checks: Vec<_> = recipe.preconditions().iter().filter(|check| PreconditionKind::parse(&check.kind).is_some()).cloned().collect();
        let check = RecipePreconditionView { kind: self.precondition_kind.as_str().into(), value: js::trim(&self.precondition_value).into() };
        if !check.value.is_empty() && !checks.contains(&check) {
            checks.push(check);
        }
        RecipePatch {
            recipe_id: recipe.item.id.clone(),
            title: Some(self.title.clone()),
            notes: Some(self.notes.clone()),
            slots: Some(slots),
            user_preconditions: Some(checks),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use knox_types::protocol::turn::RecipeList;
    use serde_json::{Value, json};

    use super::*;

    fn recipe(item: Value) -> Option<Recipe> {
        Recipe::new(serde_json::from_value(item).unwrap())
    }

    fn button() -> Recipe {
        recipe(json!({
            "id": "aa".repeat(32), "title": "Create Button", "status": "verified", "scope": "project", "uses": 2, "intentText": "create a Button component",
            "intentFingerprint": "create button component", "familyId": "fam1", "pinned": true, "notes": "from lint turn",
            "slots": [{ "name": "componentName", "kind": "identifier", "examples": ["Button"] }], "slotValues": { "componentName": "Button" },
            "preconditions": [{ "kind": "file_exists", "value": "package.json" }, { "kind": "clean_paths", "value": "src" }],
            "steps": [{ "kind": "write_file", "path": "src/Button.tsx" }, { "kind": "command", "command": "npm test" }],
            "oracleKind": "test", "oracleCommand": "npm test",
        }))
        .unwrap()
    }

    fn card() -> Recipe {
        recipe(json!({
            "id": "bb".repeat(32), "title": "Create Card", "status": "verified", "familyId": "fam1", "slotValues": { "componentName": "Card" },
            "slots": [{ "name": "componentName", "kind": "identifier" }], "steps": [{ "kind": "write_file", "path": "src/Card.tsx" }],
        }))
        .unwrap()
    }

    #[test]
    fn rows() {
        assert_eq!(recipe(json!({ "id": "a", "status": "weird" })), None);
        assert_eq!(recipe(json!({ "status": "verified" })), None);
        let row = recipe(json!({ "id": "0123456789abcdef", "status": "verified", "reverted": 2 })).unwrap();
        assert_eq!((row.item.title.as_str(), row.scope, row.item.reverted, row.oracle), ("0123456789ab", Scope::Project, 2, None));
    }

    #[test]
    fn what_may_be_done() {
        use Action::*;
        let actions = |change: Value| {
            let mut item = json!({ "id": "a", "title": "a", "scope": "project" });
            item.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
            recipe(item).unwrap().buttons().into_iter().filter(|button| button.is_enabled).map(|button| button.action).collect::<Vec<_>>()
        };
        for (change, expected) in [
            (json!({ "status": "candidate" }), vec![Pin, Quarantine, Retire]),
            (json!({ "status": "candidate", "oracleKind": "build" }), vec![Pin, Verify, Quarantine, Retire]),
            (json!({ "status": "verified" }), vec![Pin, Preview, Replay, Quarantine, Retire]),
            (json!({ "status": "verified", "skillEligible": true }), vec![Pin, SkillForProject, SkillForAll, Preview, Replay, Quarantine, Retire]),
            (
                json!({ "status": "verified", "preconditions": [{ "kind": "file_exists", "value": "package.json" }] }),
                vec![Pin, ShareWithProjects, Preview, Replay, Quarantine, Retire],
            ),
            (json!({ "status": "verified", "scope": "global", "pinned": true }), vec![Unpin, KeepInProject, Preview, Replay, Quarantine, Retire]),
            (json!({ "status": "quarantined" }), vec![Pin, Restore, Retire]),
            (json!({ "status": "retired" }), vec![]),
        ] {
            assert_eq!(actions(change.clone()), expected, "{change}");
        }
        let share = card().buttons().into_iter().find(|button| button.action == ShareWithProjects).unwrap();
        assert_eq!((share.is_enabled, share.hint), (false, Some(Text::key("memoryRecipeNeedsPrecondition"))));
        assert!(!card().allows(ShareWithProjects) && button().allows(ShareWithProjects));
    }

    #[test]
    fn search_and_order() {
        let recipes = [button(), card()];
        let titles = |filter: RecipeFilter| filter.apply(&recipes).iter().map(|recipe| recipe.item.title.as_str()).collect::<Vec<_>>();
        let filter = |change: fn(&mut RecipeFilter)| {
            let mut filter = RecipeFilter::default();
            change(&mut filter);
            filter
        };
        assert_eq!(titles(filter(|it| it.query = " src/card".into())), ["Create Card"]);
        assert_eq!(titles(filter(|it| it.query = "NPM test".into())), ["Create Button"]);
        assert_eq!(titles(filter(|it| it.kind = Some(Kind::Slots))).len(), 2);
        assert_eq!(titles(filter(|it| it.kind = Some(Kind::Skill))).len(), 0);
        assert_eq!(titles(filter(|it| it.oracle = Some(Oracle::Test))), ["Create Button"]);
        assert_eq!(titles(filter(|it| it.status = Some(Status::Retired))).len(), 0);
        assert_eq!(titles(filter(|it| it.scope = Some(Scope::Project))).len(), 2);

        let row = |id: &str, ok: u32, uses: u32, updated: &str, pinned: bool| {
            recipe(json!({ "id": id, "title": id, "status": "verified", "ok": ok, "failedVerify": 1, "uses": uses, "updatedAt": updated, "lastReplayedAt": "2026-01-09", "pinned": pinned })).unwrap()
        };
        let recipes = [row("a", 1, 5, "2026-01-02", false), row("b", 9, 5, "2026-01-03", false), row("c", 0, 1, "", true)];
        let order = |sort| RecipeFilter { sort, ..Default::default() }.apply(&recipes).iter().map(|recipe| recipe.item.id.as_str()).collect::<String>();
        assert_eq!([order(SortBy::Recent), order(SortBy::Uses), order(SortBy::Score)], ["cba", "bac", "cba"]);
    }

    #[test]
    fn a_family_is_told_apart_by_a_slot() {
        let (button, card) = (button(), card());
        let single = recipe(json!({ "id": "c", "title": "Other", "status": "candidate" })).unwrap();
        let found = families(&[&button, &single, &card]);
        assert_eq!(
            found.iter().map(|family| (family.title.as_str(), family.slot, family.recipes.len())).collect::<Vec<_>>(),
            [("Create {componentName}", Some("componentName"), 2), ("Other", None, 1)]
        );
        assert_eq!(card.variant(found[0].slot).unwrap().show(Language::English), "componentName = Card");
        assert_eq!(single.variant(Some("componentName")), None);
    }

    #[test]
    fn notices() {
        let capture = |raw: Value| capture_notice(&serde_json::from_value(raw).unwrap(), Language::English);
        assert_eq!(capture(json!({ "captured": true, "title": "Add lint", "status": "candidate" })), "Saved \"Add lint\" as a Candidate recipe.");
        for (reason, key) in [
            ("no_oracle", "memoryRecipeSkip_no_oracle"),
            ("user_refused", "memoryRecipeSkip_user_refused"),
            ("nope", "memoryRecipeSkip_error"),
            ("", "memoryRecipeSkip_unknown"),
        ] {
            assert_eq!(capture(json!({ "captured": false, "reason": reason })), TEXTS.t(key));
        }
        let list: RecipeList = serde_json::from_value(json!({
            "lastCapture": { "captured": false, "reason": "no_oracle" },
            "lastCaptures": [{ "captured": false }, { "captured": true }, { "captured": false, "reason": "no_oracle" }],
        }))
        .unwrap();
        let (last, captures) = (list.last_capture.unwrap(), list.last_captures.unwrap());
        assert_eq!(earlier_skips(&last, &captures), Some(Text::with("memoryRecipesEarlierSkips", &[("count", &1)])));
        assert_eq!(earlier_skips(&last, &captures[2..]), None);
        let found = |mode: &str, title: Option<&str>, replayable| {
            match_notice(&RecipeMatchOutcome { mode: mode.into(), title: title.map(Into::into), score: Some(0.62), replayable, ..Default::default() })
        };
        assert_eq!(
            found("suggest", Some("Create Button"), false),
            Some(Text::with("memoryRecipeMatchNearMiss", &[("title", &"Create Button"), ("percent", &"62")]))
        );
        assert_eq!(found("generate", None, false), Some(Text::key("memoryRecipeMatchNone")));
        assert_eq!(found("exact", Some("Create Button"), true), None);
    }

    #[test]
    fn the_inspector() {
        let button = button();
        assert_eq!(
            button.slot_lines(Language::English),
            [format!("componentName (Name) = Button · {}", TEXTS.t_with("memoryRecipeSlotExamples", &[("examples", &"Button")]))]
        );
        assert_eq!(button.precondition_lines(Language::English), ["File exists: package.json", "No uncommitted changes: src"]);
        assert_eq!(button.step_lines(Language::English), ["Write src/Button.tsx", "Command: npm test"]);
        assert_eq!(button.oracle_line(Language::English).as_deref(), Some("Tests (npm test)"));
        assert_eq!(precondition_label("os_family"), Text::Plain("os family".into()));

        let mut edits = Edits::new(&button);
        let patch = edits.patch(&button);
        assert_eq!((patch.title.as_deref(), patch.notes.as_deref()), (Some("Create Button"), Some("from lint turn")));
        assert_eq!((patch.slots.unwrap().len(), patch.user_preconditions.unwrap().len()), (1, 1), "the host's own conditions stay with the host");
        (edits.slot_name, edits.slot_kind) = (" dir ".into(), SlotKind::Path);
        (edits.precondition_kind, edits.precondition_value) = (PreconditionKind::Dependency, " react ".into());
        let patch = edits.patch(&button);
        assert_eq!(patch.slots.unwrap()[1], RecipeSlotView { name: "dir".into(), kind: "path".into(), examples: None });
        assert_eq!(patch.user_preconditions.unwrap()[1], RecipePreconditionView { kind: "dependency".into(), value: "react".into() });
        (edits.slot_name, edits.precondition_kind, edits.precondition_value) = ("componentName".into(), PreconditionKind::FileExists, "package.json".into());
        let patch = edits.patch(&button);
        assert_eq!((patch.slots.unwrap().len(), patch.user_preconditions.unwrap().len()), (1, 1));
    }

    #[test]
    fn every_name_has_a_text() {
        let keys = [Status::ALL.iter().map(|it| it.label_key()).collect::<Vec<_>>(), Scope::ALL.iter().map(|it| it.label_key()).collect()]
            .into_iter()
            .flatten()
            .chain(Oracle::ALL.iter().map(|it| it.label_key()))
            .chain(Kind::ALL.iter().map(|it| it.label_key()))
            .chain(SortBy::ALL.iter().map(|it| it.label_key()))
            .chain(SlotKind::ALL.iter().map(|it| it.label_key()))
            .chain(PreconditionKind::ALL.iter().map(|it| it.label_key()))
            .chain(AutoReplay::ALL.iter().map(|it| it.label_key()));
        crate::text::assert_translated(keys);
        let settings = |auto_replay: &str| RecipeSettings { auto_replay: auto_replay.into(), ..Default::default() };
        assert_eq!(["ask", "always", ""].map(|word| auto_replay(&settings(word))), [AutoReplay::Ask, AutoReplay::Off, AutoReplay::Off]);
    }
}
