// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What comes in between the runs: the actions of the CEO, a checkpoint that was restored, and a build of the user that turned red.

use super::effects::Effects;
use super::runs::{Slot, run_id};
use super::*;
use async_trait::async_trait;
use knox_org::board::apply_ceo_action;
use knox_org::kill_switch::{Runs, pause, stand_down};
use knox_org::landing::Landings;
use knox_org::landing::revert::{OnCallOutcome, RedTreeReport, RedTreeSource};
use knox_org::on_call::Sre;
use knox_org::resume::epics_to_continue;
use knox_org::types::{IncidentState, Ticket};
use knox_org::{lease, work};

/// How long the kill switch waits for the handoffs of the seats.
const STOP_LIMIT: Duration = Duration::from_secs(30);
/// Of the output of a red build, from its end, in UTF-16 units.
const MAX_OUTPUT: usize = 8_000;

/// Runs `work` to its end, also when nobody waits for it any more.
async fn to_the_end<T: Send + 'static>(core: &Core, work: impl Future<Output = Result<T>> + Send + 'static) -> Result<T> {
    core.spawn_to_end(work).await?
}

fn refused(error: impl Into<String>) -> OrgActionResult {
    OrgActionResult { ok: false, error: Some(error.into()), changed: Vec::new() }
}

/// The runs of this window, for the kill switch.
struct RunsHere<'a> {
    department: &'a Arc<Department>,
    core: &'a Arc<Core>,
    folder: &'a Folder,
}

#[async_trait]
impl Runs for RunsHere<'_> {
    fn abort(&self) {
        self.department.stop_all();
    }

    async fn wait(&self) -> Result<()> {
        tokio::time::timeout(STOP_LIMIT, self.department.runs_are_over()).await.context("a run still works")
    }

    async fn discard(&self, ticket_id: &str) -> Result<()> {
        let repo = apart(|| self.folder.office.store.get::<Ticket>(ticket_id))?.and_then(|ticket| ticket.repo);
        let department = self.department.host(self.core, self.folder, &self.core.closed).department()?;
        department.site(repo.as_deref())?.ports.trees.release(ticket_id).await
    }
}

impl Department {
    pub(super) async fn act(self: &Arc<Self>, core: &Arc<Core>, action: OrgCeoAction) -> OrgActionResult {
        let folder = match self.load(core).await {
            Ok(folder) => folder,
            Err(closed) => return refused(closed.reason()),
        };
        let office = &folder.office;
        let runs = RunsHere { department: self, core, folder: &folder };
        let result = match &action {
            OrgCeoAction::Continue => {
                return match self.go_on_with_all(core, &folder).await {
                    Ok(changed) => OrgActionResult { ok: true, error: None, changed },
                    Err(error) => refused(text_of(&error)),
                };
            }
            OrgCeoAction::UndoEpic { epic_id, confirm } => return self.undo(core, folder.clone(), epic_id.clone(), *confirm).await,
            OrgCeoAction::StandDown { confirm } => match lease::foreign_holder(&office.store) {
                Some(other) => return refused(TEXTS.t_with("org.elsewhere", &[("pid", &other.pid), ("host", &other.host)])),
                None => stand_down(office, &runs, *confirm).await.unwrap_or_else(|error| refused(text_of(&error))),
            },
            OrgCeoAction::Pause { epic_id: None } => pause(office, &runs).await,
            other => {
                let brain = self.brain.as_ref().filter(|brain| brain.is_enabled());
                apply_ceo_action(office, &Effects { ide: &core.ide, folder: &folder, brain }, other.clone()).await
            }
        };
        if !result.changed.is_empty() {
            self.changed(&office.store);
        }
        if !matches!(action, OrgCeoAction::Pause { .. } | OrgCeoAction::StandDown { .. }) {
            // An approved design, an answer or a resumed epic lets the Department go on.
            match apart(|| epics_to_continue(office, &action, &result)) {
                Ok(epics) => lock(&self.state).pending.extend(epics),
                Err(error) => LOG.warn(format_args!("what can go on is not known: {error:#}")),
            }
            core.spawn(self.go_on());
        }
        result
    }

    /// Takes the second slot, for work beside a run. It ends with the runs when the CEO stops them.
    pub(super) fn claim_duty(self: &Arc<Self>) -> Result<(Duty, CancellationToken)> {
        let mut state = lock(&self.state);
        if state.on_call.is_some() {
            anyhow::bail!("on-call is already running");
        }
        let slot = Slot::default();
        let duty = Duty { department: Arc::clone(self), over: slot.over.clone() };
        state.on_call = Some(slot);
        Ok((duty, state.all.child_token()))
    }

    /// Takes every landing of an epic off the tree (ORG-195).
    async fn undo(self: &Arc<Self>, core: &Arc<Core>, folder: Folder, epic: String, is_confirmed: bool) -> OrgActionResult {
        if !is_confirmed {
            return refused(TEXTS.t("org.confirmUndo"));
        }
        let (department, own) = (Arc::clone(self), Arc::clone(core));
        let work = async move {
            let (_duty, cancel) = department.claim_duty()?;
            let stop = cancel.clone();
            let _lease = lease::acquire(&folder.office.store, move || stop.cancel()).await?;
            let crew = department.crew(&own, &folder, run_id("undo"), &cancel, false).await?;
            crew.recover_reverts().await?;
            let undone = crew.undo_epic(&epic).await?;
            department.changed(&folder.office.store);
            let changed = if undone.reverted.is_empty() { Vec::new() } else { [vec![epic], undone.reverted].concat() };
            Ok(OrgActionResult { ok: undone.problem.is_none(), error: undone.problem, changed })
        };
        to_the_end(core, work).await.unwrap_or_else(|error| refused(text_of(&error)))
    }

    /// The user restored a checkpoint: what landings recorded about the code follows the tree (ORG-185). A run that works now does it when
    /// it starts and when it lands.
    pub(super) async fn follow_tree(self: &Arc<Self>, core: &Arc<Core>) -> Result<OrgTreeRestoredResult> {
        let Ok(folder) = self.load(core).await else { return Ok(OrgTreeRestoredResult::default()) };
        let has_landed = |repo: Option<&str>| !Landings::of(&folder.office.store, repo).all().is_empty();
        if !apart(|| has_landed(None) || folder.repos().iter().any(|(repo, _)| has_landed(Some(repo)))) {
            return Ok(OrgTreeRestoredResult::default());
        }
        let host = self.host(core, &folder, &core.closed);
        let work = async move {
            let Ok(_lease) = lease::acquire(&folder.office.store, || {}).await else { return Ok(OrgTreeRestoredResult::default()) };
            let work::Followed { off_tree, back_on_tree } = work::reconcile(&host.department()?).await;
            Ok(OrgTreeRestoredResult { off_tree, back_on_tree })
        };
        to_the_end(core, work).await
    }

    /// A build or test in the terminal turned red (ORG-111). It is an incident only when a landing may be the cause and the check of the
    /// Department fails, too. A landing that is taken back gets its postmortem at once (ORG-112); its fix waits on the board.
    pub(super) async fn look_into(self: &Arc<Self>, core: &Arc<Core>, build: OrgRedBuild) -> OrgRedBuildResult {
        let ignored = |reason: String| OrgRedBuildResult::Ignored { reason };
        let command = js::trim(&build.command);
        if command.is_empty() || build.category.as_deref().is_some_and(|category| !matches!(category, "" | "build" | "test")) {
            return ignored("not a build or test failure".into());
        }
        if lock(&self.state).on_call.is_some() {
            return ignored("on-call is already running".into());
        }
        let folder = match self.load(core).await {
            Ok(folder) => folder,
            Err(closed) => return ignored(closed.error.unwrap_or_else(|| "the Department is off".into())),
        };
        if apart(|| Landings::of(&folder.office.store, None).all()).is_empty() {
            return ignored("the Department has not landed anything".into());
        }
        let exit = build.exit_code.map_or_else(String::new, |code| format!(" (exit {code})"));
        let report = RedTreeReport {
            trigger: format!("`{}` failed in the terminal{exit}", js::truncate(command, 300)),
            source: RedTreeSource::UserBuild,
            output: Some(js::slice(&build.output, -(MAX_OUTPUT as isize), None).to_string()),
            oracle: None,
            after_ticket: None,
        };
        let (department, own) = (Arc::clone(self), Arc::clone(core));
        let work = async move { department.respond(&own, &folder, report).await };
        to_the_end(core, work).await.unwrap_or_else(|error| ignored(text_of(&error)))
    }

    async fn respond(self: &Arc<Self>, core: &Arc<Core>, folder: &Folder, report: RedTreeReport) -> Result<OrgRedBuildResult> {
        let (_duty, cancel) = self.claim_duty()?;
        let stop = cancel.clone();
        let _lease = lease::acquire(&folder.office.store, move || stop.cancel()).await?;
        let crew = self.crew(core, folder, run_id("oncall"), &cancel, false).await?;
        crew.recover_reverts().await?;
        work::reconcile(&crew).await;
        let sre = Sre { seats: Arc::clone(&crew.seats) };
        let found = sre.report(&crew.site(None)?, report).await?;
        let mut has_postmortem = false;
        if let Some(incident) = &found.incident {
            if incident.state == IncidentState::Mitigated {
                let written = crew.write_postmortem(&incident.id).await;
                has_postmortem = written
                    .inspect_err(|error| LOG.warn(format_args!("{} has no postmortem: {error:#}", incident.id)))
                    .is_ok_and(|written| written.skipped.is_none());
            }
            let ticket = found.culprit.as_deref().unwrap_or_default();
            let (kind, text) = match (&found.outcome, &found.fix_ticket) {
                (OnCallOutcome::Reverted, Some(fix)) => {
                    (ToastType::Warning, TEXTS.t_with("org.revertedWithFix", &[("incident", &incident.id), ("ticket", &ticket), ("fix", &fix.id)]))
                }
                (OnCallOutcome::Reverted, None) => (ToastType::Warning, TEXTS.t_with("org.reverted", &[("incident", &incident.id), ("ticket", &ticket)])),
                (outcome, _) => {
                    let outcome = outcome.to_string().replace('_', " ");
                    (ToastType::Info, TEXTS.t_with("org.incident", &[("incident", &incident.id), ("outcome", &outcome)]))
                }
            };
            self.say(kind, &text);
            self.changed(&folder.office.store);
        }
        Ok(OrgRedBuildResult::Handled {
            outcome: found.outcome.to_string(),
            incident_id: found.incident.map(|incident| incident.id),
            culprit: found.culprit,
            fix_ticket: found.fix_ticket.map(|ticket| ticket.id),
            postmortem: Some(has_postmortem),
        })
    }
}

/// The claim on the second slot.
pub(super) struct Duty {
    department: Arc<Department>,
    over: CancellationToken,
}

impl Drop for Duty {
    fn drop(&mut self) {
        lock(&self.department.state).on_call = None;
        self.over.cancel();
    }
}
