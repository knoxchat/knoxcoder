// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What an approved proposal does to files, git and the Memory Brain.

use super::Folder;
use anyhow::{Context as _, Result};
use async_trait::async_trait;
use knox_brain::memory::Memory;
use knox_org::board::{DecisionEffects, EffectOutcome};
use knox_org::brain::BrainRecipes;
use knox_org::charter::CharterSet;
use knox_org::department::Office;
use knox_org::git_host::{self, GitHost};
use knox_org::org_files::OrgFiles;
use knox_org::recipes::promote_skill;
use knox_org::rituals::retro::apply_charter_change;
use knox_org::store::apart;
use knox_org::types::{ChangeRequest, DecisionEffect, DecisionEffectKind, DecisionRequest, Ticket};
use knox_org::{TEXTS, hiring, release, reorg};
use knox_types::Ide;
use knox_util::paths;
use std::path::PathBuf;
use std::sync::Arc;

pub(super) struct Effects<'a> {
    pub ide: &'a Arc<dyn Ide>,
    pub folder: &'a Folder,
    /// `None` when the user turned the Memory Brain off.
    pub brain: Option<&'a Memory>,
}

impl Effects<'_> {
    fn promote_skill(&self, effect: &DecisionEffect) -> Result<EffectOutcome> {
        let brain = self.brain.with_context(|| TEXTS.t("org.memoryOff"))?;
        let recipes = BrainRecipes::new(Arc::clone(brain.brain()), &self.folder.uris[0], Arc::clone(self.ide), self.folder.root().into());
        apart(|| promote_skill(&recipes, &paths::global().join("skills"), effect))
    }

    /// The folder with the ticket of a change request.
    fn folder_of(&self, office: &Office, change_id: &str) -> Result<Option<PathBuf>> {
        let store = &office.store;
        let ticket = store.get::<ChangeRequest>(change_id)?.map(|change| store.get::<Ticket>(&change.ticket_id)).transpose()?.flatten();
        Ok(self.folder.root_of(ticket.and_then(|ticket| ticket.repo).as_deref()).map(Into::into))
    }

    async fn mirror(&self, office: &Office, effect: &DecisionEffect) -> Result<EffectOutcome> {
        let workspace = self.folder_of(office, &effect.target)?;
        git_host::mirror(office, effect, GitHost { is_enabled: self.folder.org.git_hosted, workspace, gh: "gh".into() }).await
    }
}

#[async_trait]
impl DecisionEffects for Effects<'_> {
    async fn apply(&self, office: &Office, effect: &DecisionEffect, _: &DecisionRequest) -> Option<Result<EffectOutcome>> {
        let files = OrgFiles::new(self.folder.root());
        let charters: &CharterSet = &self.folder.charters;
        Some(match effect.kind {
            DecisionEffectKind::SkillPromote => self.promote_skill(effect),
            DecisionEffectKind::CharterChange => apply_charter_change(&files, charters, effect),
            DecisionEffectKind::OrgChange => reorg::apply_org_change(office, &files, charters, effect),
            DecisionEffectKind::SeatHire => hiring::apply_seat_hire(&files, charters, effect),
            DecisionEffectKind::ReleaseTag => release::tag(self.folder.root(), &**self.ide, effect).await,
            DecisionEffectKind::PrMirror => self.mirror(office, effect).await,
            DecisionEffectKind::BudgetExtend | DecisionEffectKind::RoadmapAdopt => return None,
        })
    }
}
