// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the Department needs of the store of recipes: a change that worked, kept to be repeated (`OrgRecipePort`).

use crate::landing::RecipeUse;
use crate::types::SoulOracle;
use anyhow::Result;
use knox_brain::store::outcomes::ReplayOutcome;

/// A green landing that may become a recipe (ORG-186).
#[derive(Clone, Debug)]
pub struct RecipeCapture<'a> {
    pub intent: &'a str,
    pub checkpoint_id: &'a str,
    /// Path, text before and text after; `None` is no file.
    pub files: Vec<(&'a str, Option<&'a str>, Option<&'a str>)>,
    pub oracle: SoulOracle,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Captured {
    /// As a new one, or the bytes of an earlier one a second time.
    Recipe(RecipeUse),
    /// Why there is none.
    Skipped(String),
}

/// The running half adds matching and the list for team bundles.
pub trait OrgRecipes: Send + Sync {
    fn capture(&self, landing: &RecipeCapture) -> Result<Captured>;
    /// The landing behind it was reverted (ORG-185). A second call changes nothing.
    fn undo(&self, recipe: &RecipeUse) -> Result<()>;

    /// The bytes that a step of a recipe writes (ORG-187); `None` when they are gone.
    fn read_blob(&self, _hash: &str) -> Result<Option<Vec<u8>>> {
        Ok(None)
    }

    /// Counts how a [replay](crate::replay) went.
    fn record_replay(&self, _recipe_id: &str, _outcome: ReplayOutcome) -> Result<()> {
        Ok(())
    }
}
