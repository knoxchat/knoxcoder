// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department with its seats at work: what the stages of a ticket, the rituals and on-call run on.

use crate::charter::CharterSet;
use crate::department::{Department, Site};
use crate::dependencies::DependencyAuditor;
use crate::git_host::Target;
use crate::org_files::OrgFiles;
use crate::outputs::*;
use crate::session::{SeatRequest, SeatRunner, Stopped};
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use knox_types::CancellationToken;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;

/// Whether a run may start (ORG-153). An error says why not.
#[async_trait]
pub trait Gate: Send + Sync {
    async fn check(&self, department: &Department) -> Result<()>;
}

/// The folder of the CEO, for what is proposed when an epic is done.
#[derive(Clone)]
pub struct Workspace {
    pub dir: PathBuf,
    pub files: OrgFiles,
    pub charters: CharterSet,
}

#[derive(Clone)]
pub struct Crew {
    pub department: Department,
    pub seats: Arc<dyn SeatRunner>,
    /// Ends the run. What it interrupts is handed over, and never judged.
    pub cancel: CancellationToken,
    pub gate: Option<Arc<dyn Gate>>,
    /// Without it, the advisories of new dependencies are not known (ORG-101).
    pub auditor: Option<Arc<dyn DependencyAuditor>>,
    /// Whether a ticket may start from the bytes of a verified recipe (ORG-187).
    pub recipe_replay: bool,
    pub workspace: Option<Workspace>,
    /// Where the pull requests go, when the changes are mirrored there (ORG-146).
    pub git_host: Option<Target>,
}

impl Deref for Crew {
    type Target = Department;

    fn deref(&self) -> &Department {
        &self.department
    }
}

/// The type of one kind of output.
pub trait Draft: Sized {
    const KIND: OutputKind;
    fn of(output: SeatOutput) -> Option<Self>;
}

macro_rules! drafts {
    ($($type:ident = $kind:ident,)*) => {$(
        impl Draft for $type {
            const KIND: OutputKind = OutputKind::$kind;

            fn of(output: SeatOutput) -> Option<Self> {
                match output {
                    SeatOutput::$kind(draft) => Some(draft),
                    _ => None,
                }
            }
        }
    )*};
}

drafts! {
    Acceptance = Acceptance,
    ChangeSummary = ChangeRequest,
    IncidentReport = Incident,
    Intake = Intake,
    MemoryEntries = MemoryEntries,
    Plan = Plan,
    Postmortem = Postmortem,
    Retro = Retro,
    ReviewDraft = Review,
    RfcDraft = Rfc,
    SecurityReview = SecurityReview,
    Staffing = Staffing,
    StatusReport = StatusReport,
    TestSummary = TestReport,
}

/// What a session gave.
#[derive(Clone, Debug)]
pub struct Answer<T> {
    pub draft: T,
    /// Its row in the ledger.
    pub ledger_id: Option<String>,
}

impl Crew {
    /// Runs one session, for an output that the type of the draft names. The inner error is why there is none, and each caller goes on in
    /// its own way without it. The outer error is that the run was stopped: nothing may be concluded from a session that it interrupted.
    pub async fn ask<T: Draft>(&self, seat: &str, task: impl Into<String>, more: impl FnOnce(&mut SeatRequest)) -> Result<Result<Answer<T>>> {
        let mut request = SeatRequest::new(seat, T::KIND, task);
        more(&mut request);
        self.check_running()?;
        let session = self.seats.run(request).await;
        self.check_running()?;
        Ok(session.and_then(|session| {
            let draft = T::of(session.output).ok_or_else(|| anyhow!("{seat} gave another output than {}", T::KIND))?;
            Ok(Answer { draft, ledger_id: session.ledger_id })
        }))
    }

    pub fn check_running(&self) -> Result<()> {
        if self.cancel.is_cancelled() { Err(Stopped.into()) } else { Ok(()) }
    }

    /// The crew at the repo of a ticket (ORG-141).
    pub fn lane<'a>(&'a self, repo: Option<&'a str>) -> Result<Lane<'a>> {
        Ok(Lane { crew: self, site: self.department.site(repo)? })
    }
}

/// A repo and who works on it.
#[derive(Clone, Copy)]
pub struct Lane<'a> {
    pub crew: &'a Crew,
    pub site: Site<'a>,
}

impl<'a> Deref for Lane<'a> {
    type Target = Site<'a>;

    fn deref(&self) -> &Site<'a> {
        &self.site
    }
}
