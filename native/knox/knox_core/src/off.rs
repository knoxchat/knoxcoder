// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The answers for the Department when it is switched off, or not part of the program.

use crate::Core;
use anyhow::bail;
use knox_types::protocol::Request;
use knox_types::protocol::core::*;
use knox_types::protocol::org::*;
use knox_types::protocol::turn::*;
use knox_util::messenger::Messenger;
use std::sync::Arc;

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

/// Answers the requests of the Department that have no handler yet. The program calls it after it has set up the parts that it has.
pub fn answer_for_missing_parts(core: &Arc<Core>) {
    let off = Off(&core.messenger);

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
