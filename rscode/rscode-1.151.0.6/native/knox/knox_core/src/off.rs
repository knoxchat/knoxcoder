// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The answers for the Memory Brain, recipes and the Department when they are switched off, or not part of the program.

use crate::Core;
use anyhow::bail;
use knox_types::protocol::Request;
use knox_types::protocol::core::*;
use knox_types::protocol::org::*;
use knox_types::protocol::turn::*;
use knox_util::clock;
use knox_util::messenger::Messenger;
use std::sync::Arc;

const NO_BRAIN: &str = "Memory Brain is turned off in settings. Nothing was read or stored.";
const NO_RECIPES: &str = "Recipes are turned off in settings.";
const NO_DEPARTMENT: &str = "The Department is off (knoxchat.org.enabled).";

/// Answers what nobody else does.
struct Off<'a>(&'a Messenger);

impl Off<'_> {
    fn on<R: Request>(&self, answer: impl Fn(R) -> anyhow::Result<R::Response> + Copy + Send + Sync + 'static)
    where
        R::Response: Send,
    {
        if !self.0.handles(R::NAME) {
            self.0.on(move |request: R| async move { answer(request) });
        }
    }

    /// There is nothing: an empty list, zero, or `success: false`.
    fn empty<R: Request>(&self)
    where
        R::Response: Default + Send,
    {
        self.on(|_: R| Ok(R::Response::default()));
    }

    /// The user asked for work that is not done, and has to know.
    fn refuse<R: Request>(&self, why: &'static str)
    where
        R::Response: Send,
    {
        self.on(move |_: R| bail!(why));
    }
}

macro_rules! empty {
    ($off:ident: $($request:ty),* $(,)?) => { $($off.empty::<$request>();)* };
}

macro_rules! refuse {
    ($off:ident, $why:expr; $($request:ty),* $(,)?) => { $($off.refuse::<$request>($why);)* };
}

/// Answers the requests of these parts that have no handler yet. The program calls it after it has set up the parts that it has.
pub fn answer_for_missing_parts(core: &Arc<Core>) {
    let off = Off(&core.messenger);

    empty!(off: MemoryCreate, MemorySearch, MemoryDelete, MemoryList, MemoryCleanup, MemoryAutoStore, MemoryPostTurn);
    empty!(off:
        BrainTrackSession, BrainRecordMessage, BrainRecordSoulEvent, BrainGetLastSoulEvent, BrainAutoStore, BrainPinMemory, BrainUnpinMemory,
        BrainMismatchMemory, BrainGetAuditLog, BrainPinMemories, BrainUnpinMemories, BrainDeleteMemories, BrainStoreMemory, BrainUpdateMemory,
        BrainRecall, BrainStats, BrainDashboardGet, BrainConsolidate, BrainGraphStats, BrainSearchEntities, BrainListEntities, BrainExploreGraph,
        BrainGetConfig, BrainUpdateConfig, BrainHeal, BrainDeleteMemory, BrainArchiveMemory, BrainArchiveMemories, BrainSearchMemories,
        BrainLastInject, BrainListSessions, BrainSearchBacklogs, BrainListCheckpoints, BrainDeleteCheckpoint, BrainGetEffectiveContext,
        BrainGetPhaseStatus, BrainGetReviewDue, BrainGetEbbinghausStats, BrainCancelAutonomousLoop, BrainGetAutonomousLoopStatus,
        BrainUseSessionAsContext, BrainGetSessionHistory, BrainGetMetricsTrend,
    );
    refuse!(off, NO_BRAIN;
        BrainOptimize, BrainExport, BrainWipe, BrainImport, BrainSummarizeSession, BrainLlmExtractEntities, BrainLlmSummarizeSession,
        BrainLlmEvaluateImportance, BrainLlmPostActionMemory, BrainCreateCheckpoint, BrainRollbackCheckpoint, BrainRunPipeline, BrainRouteTask,
        BrainRunAutonomousLoop,
    );
    off.on(|_: BrainDispatch| Ok(ResultText { result: NO_BRAIN.into() }));
    let no_memories = || BuiltContext { context: None, items: Some(Vec::new()), timed_out: None };
    off.on(move |_: BrainBuildContext| Ok(no_memories()));
    off.on(move |_: MemoryBuildContext| Ok(no_memories()));
    empty!(off: MemoryBrainSettingsGet, MemoryBrainSettingsSet);

    empty!(off: RecipePreviewGet, RecipeListGet, RecipeReplay);
    let settings = || RecipeSettings { enabled: false, auto_replay: "off".into(), self_improve: false };
    off.on(move |_: RecipeSettingsGet| Ok(settings()));
    off.on(move |_: RecipeSettingsSet| Ok(settings()));
    let refused = || OkReason { ok: false, reason: Some(NO_RECIPES.into()) };
    off.on(move |_: RecipeSetStatus| Ok(refused()));
    off.on(move |_: RecipePatch| Ok(refused()));
    off.on(|_: RecipePromoteSkill| Ok(PromotedSkill { ok: false, path: None, reason: Some(NO_RECIPES.into()) }));
    let not_captured = || RecipeCaptureOutcome { reason: Some(NO_RECIPES.into()), at: clock::now_iso(), ..Default::default() };
    off.on(move |_: RecipeSave| Ok(not_captured()));
    off.on(move |_: RecipeRefuse| Ok(not_captured()));

    let settings = || OrgHostSettings { preset: "auto".into(), ..Default::default() };
    off.on(move |_: OrgSettingsGet| Ok(settings()));
    off.on(move |_: OrgSettingsSet| Ok(settings()));
    off.on(|_: OrgBoard| Ok(OrgBoardSnapshot { columns: OrgBoardColumn::ALL.to_vec(), ..Default::default() }));
    empty!(off: OrgArtifact, OrgEvents, OrgInsightsGet, OrgTreeRestored);
    off.on(|_: OrgLedger| Ok(OrgLedgerSummary { total: OrgLedgerGroup { key: "total".into(), ..Default::default() }, ..Default::default() }));
    off.on(|_: OrgTicketDiffGet| Ok(OrgTicketDiff { error: Some("not available".into()), ..Default::default() }));
    off.on(|_: OrgWhyFileGet| Ok(OrgWhyFileResult { error: Some(NO_DEPARTMENT.into()), ..Default::default() }));
    off.on(|_: OrgAction| Ok(OrgActionResult { ok: false, error: Some(NO_DEPARTMENT.into()), changed: Vec::new() }));
    off.on(|_: OrgRun| Ok(OrgRunResult::Error { error: NO_DEPARTMENT.into() }));
    off.on(|_: OrgRoadmap| Ok(Err(NO_DEPARTMENT.into())));
    off.on(|_: OrgSpec| Ok(Err(NO_DEPARTMENT.into())));
    off.on(|_: OrgAuditExport| Ok(Err(NO_DEPARTMENT.into())));
    off.on(|_: OrgRedBuild| Ok(OrgRedBuildResult::Ignored { reason: "the Department is off".into() }));
    refuse!(off, NO_DEPARTMENT; OrgConfig, OrgConfigSet, OrgCharterCustomize);
}
