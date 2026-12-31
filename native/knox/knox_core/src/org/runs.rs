// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The work of the Department: one run at a time in a window (ORG-155), and one window at a time in a folder (ORG-157). A run ends at the
//! next step when its window closes, and then writes its handoffs; what is open goes on when the CEO says so, here or in another window.

use super::*;
use async_trait::async_trait;
use futures::FutureExt as _;
use futures::future::BoxFuture;
use knox_agent::turn::agent_loop::LoopOptions;
use knox_config::permissions::PermissionGate;
use knox_config::policy::config_policy;
use knox_org::crew::{Crew, Workspace};
use knox_org::dispatcher::RunOptions;
use knox_org::epic::{EpicRequest, Epics, Outcome};
use knox_org::git_host::Target;
use knox_org::host::{ConfirmRed, Host, Staff};
use knox_org::org_files::OrgFiles;
use knox_org::resume::{backlog_tickets, movable_epics};
use knox_org::rituals::intake::{Hint, classify};
use knox_org::rituals::spec::Prd;
use knox_org::roadmap::{self, Goal, Tick};
use knox_org::types::RiskLevel;
use knox_org::{human_seats, lease};
use knox_tools::context::{CallOptions, ToolContext};
use knox_types::config::ModelRole;
use knox_util::clock;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::time::{Instant, MissedTickBehavior};

/// How often the roadmap may go on (ORG-140), and when it first does.
const TICK: Duration = Duration::from_secs(15 * 60);
const FIRST_TICK: Duration = Duration::from_secs(60);
/// A question about a red tree that nobody answers does not hold up the window.
const CONFIRM_LIMIT: Duration = Duration::from_secs(5 * 60);

/// A run that works now.
#[derive(Default)]
pub(super) struct Slot {
    /// Cancelled when it is over.
    pub over: CancellationToken,
}

/// The claim on the slot. When it is dropped, the next run may start.
pub(super) struct Claim {
    department: Arc<Department>,
    over: CancellationToken,
}

impl Drop for Claim {
    fn drop(&mut self) {
        lock(&self.department.state).run = None;
        self.over.cancel();
    }
}

/// How a run starts.
struct Order {
    prefix: &'static str,
    /// What the CEO allows; `None` is the same as for the last run.
    allowed: Option<Allowed>,
    /// A person started it, who can be asked about a red tree.
    is_attended: bool,
}

impl Order {
    fn attended(prefix: &'static str, allowed: Option<Allowed>) -> Self {
        Self { prefix, allowed, is_attended: true }
    }
}

/// What the end of a run says.
type Said = Option<(ToastType, String)>;

fn info(key: &str, args: &[(&str, &dyn std::fmt::Display)]) -> (ToastType, String) {
    (ToastType::Info, TEXTS.t_with(key, args))
}

pub(super) fn run_id(prefix: &str) -> String {
    static STARTED: AtomicU64 = AtomicU64::new(1);
    let time = js::base36(clock::now_ms().unsigned_abs());
    format!("{prefix}{time}{}", STARTED.fetch_add(1, Ordering::Relaxed))
}

/// Asks the CEO, with a limit.
struct AskCeo {
    core: Weak<Core>,
    cancel: CancellationToken,
}

#[async_trait]
impl ConfirmRed for AskCeo {
    async fn starts_anyway(&self, reason: &str) -> bool {
        let Some(core) = self.core.upgrade() else { return false };
        let (text, yes) = (TEXTS.t_with("org.toast", &[("text", &reason.lines().next().unwrap_or_default())]), TEXTS.t("org.startAnyway"));
        let answer = tokio::time::timeout(CONFIRM_LIMIT, core.ide.show_toast(ToastType::Warning, &text, std::slice::from_ref(&yes)));
        matches!(self.cancel.run_until_cancelled(answer).await, Some(Ok(Ok(Some(answer)))) if answer == yes)
    }
}

impl Department {
    fn is_busy(&self) -> bool {
        lock(&self.state).run.is_some()
    }

    /// Takes the slot, with the token that stops the run.
    pub(super) fn claim(self: &Arc<Self>, allowed: Option<Allowed>) -> Result<(Claim, CancellationToken)> {
        let mut state = lock(&self.state);
        if state.run.is_some() {
            anyhow::bail!(TEXTS.t("org.busy"));
        }
        if let Some(allowed) = allowed {
            state.allowed = allowed;
        }
        let slot = Slot::default();
        let claim = Claim { department: Arc::clone(self), over: slot.over.clone() };
        state.run = Some(slot);
        Ok((claim, state.all.child_token()))
    }

    /// Until what works now is over.
    pub(super) async fn runs_are_over(&self) {
        let running: Vec<CancellationToken> = {
            let state = lock(&self.state);
            state.run.iter().chain(&state.on_call).map(|slot| slot.over.clone()).collect()
        };
        for over in running {
            over.cancelled().await;
        }
    }

    /// The Department with its seats, for work that `cancel` stops.
    pub(super) async fn crew(&self, core: &Arc<Core>, folder: &Folder, run_id: String, cancel: &CancellationToken, is_attended: bool) -> Result<Crew> {
        let config = core.loaded_config().await?;
        let llm = core.selected_model(&config, ModelRole::Chat).await.with_context(|| TEXTS.t("org.noModel"))?;
        let policy = config_policy(config.settings.experimental.as_ref());
        let mut context = ToolContext::new(Arc::clone(&core.ide), llm, services_of(core));
        context.resolve_model = Some(core.resolve_model());
        context.options = Arc::new(CallOptions {
            policy: Some(policy.clone()),
            workspace_dirs: Some(folder.uris.clone()),
            hooks: Hooks::load(&*core.ide, core.host.is_trusted()).await.map(Arc::new),
            default_max_files: config.settings.experimental.as_ref().and_then(|settings| settings.agent_view_subdirectory_max_files),
            ..CallOptions::default()
        });
        let Allowed { mode, tool_settings } = lock(&self.state).allowed.clone();
        let staff = Staff {
            context,
            tools: config.settings.tools.clone(),
            permissions: PermissionGate {
                mode,
                tool_settings,
                policy: Some(policy),
                workspace_dirs: folder.uris.clone(),
                unattended: true,
                ..PermissionGate::default()
            },
            options: LoopOptions { memory: core.memory.config(), ..LoopOptions::default() },
            jobs: self.jobs.clone(),
            run_id,
            recipe_replay: folder.org.recipe_replay,
            git_host: folder.org.git_hosted.then(Target::default),
            confirm_red: is_attended.then(|| Arc::new(AskCeo { core: Arc::downgrade(core), cancel: cancel.clone() }) as _),
            workspace: Some(Workspace { dir: folder.root().into(), files: OrgFiles::new(folder.root()), charters: folder.charters.clone() }),
        };
        self.host(core, folder, cancel).crew(staff).await
    }

    pub(super) fn host(&self, core: &Arc<Core>, folder: &Folder, cancel: &CancellationToken) -> Host {
        Host {
            office: folder.office.clone(),
            editor: Arc::clone(&core.ide),
            roots: folder.roots.clone(),
            verify_command: folder.settings.agent_verify_command.clone().filter(|command| !js::trim(command).is_empty()),
            brain: self.brain.clone().filter(Memory::is_enabled),
            folder: folder.uris[0].clone(),
            hooks: Some(hooks_of(core)),
            cancel: cancel.clone(),
        }
    }

    /// Starts `work` in the background and returns the id of its run. It has the slot of the window from before the first wait, and the lease
    /// of the folder, until everything that it wrote is there.
    async fn launch<W>(self: &Arc<Self>, core: &Arc<Core>, folder: &Folder, order: Order, work: impl FnOnce(Crew) -> W + Send + 'static) -> Result<String>
    where
        W: Future<Output = Result<Said>> + Send + 'static,
    {
        let Order { prefix, allowed, is_attended } = order;
        let (claim, cancel) = self.claim(allowed)?;
        let id = run_id(prefix);
        let store = Arc::clone(&folder.office.store);
        let (department, stop) = (Arc::downgrade(self), cancel.clone());
        let on_lost = move || {
            stop.cancel();
            if let Some(department) = department.upgrade() {
                department.say(ToastType::Warning, &TEXTS.t("org.takenOver"));
            }
        };
        let lease = lease::acquire(&store, on_lost).await?;
        let crew = self.crew(core, folder, id.clone(), &cancel, is_attended).await?;
        let department = Arc::clone(self);
        drop(core.spawn_to_end(async move {
            let said = work(crew).await;
            let is_stopped = cancel.is_cancelled();
            drop(lease);
            drop(claim);
            match said {
                Ok(Some((kind, text))) => department.say(kind, &text),
                Err(error) if !is_stopped => department.say_problem(is_attended, &text_of(&error)),
                Err(error) => LOG.info(format_args!("a stopped run ended: {error:#}")),
                Ok(None) => {}
            }
            department.changed(&store);
            // What the CEO stopped does not go on with what arrived meanwhile.
            if !is_stopped {
                department.go_on().await;
            }
        }));
        Ok(id)
    }

    /// A run that comes every 15 minutes says a new problem once.
    fn say_problem(&self, is_attended: bool, problem: &str) {
        let is_known = !is_attended && lock(&self.state).tick_error.replace(problem.into()).as_deref() == Some(problem);
        if !is_known {
            self.say(ToastType::Error, problem);
        }
    }

    // Going on

    /// Goes on with the epics that could move while something else worked (ORG-160).
    pub(super) fn go_on(self: &Arc<Self>) -> BoxFuture<'static, ()> {
        let department = Arc::clone(self);
        async move {
            let Ok(core) = department.core() else { return };
            let is_idle = || {
                let state = lock(&department.state);
                state.run.is_none() && !state.pending.is_empty()
            };
            if !is_idle() {
                return;
            }
            let Ok(folder) = department.load(&core).await else { return };
            if !is_idle() {
                return;
            }
            let wanted: Vec<String> = lock(&department.state).pending.drain(..).collect();
            let epics = match apart(|| movable_epics(&folder.office, Some(wanted))) {
                Ok(epics) if epics.is_empty() => return,
                Ok(epics) => epics,
                Err(error) => return LOG.warn(format_args!("the epics that wait are not known: {error:#}")),
            };
            if let Err(error) = department.resume(&core, &folder, epics.clone(), Vec::new()).await {
                if department.is_busy() {
                    lock(&department.state).pending.extend(epics);
                } else {
                    department.say(ToastType::Error, &text_of(&error));
                }
            }
        }
        .boxed()
    }

    /// Goes on with every open epic that can move, and then with the ready tickets of no epic.
    pub(super) async fn go_on_with_all(self: &Arc<Self>, core: &Arc<Core>, folder: &Folder) -> Result<Vec<String>> {
        let (epics, backlog) = apart(|| anyhow::Ok((movable_epics(&folder.office, None)?, backlog_tickets(&folder.office)?)))?;
        let all = [epics.clone(), backlog.clone()].concat();
        anyhow::ensure!(!all.is_empty(), TEXTS.t("org.nothingToContinue"));
        self.resume(core, folder, epics, backlog).await?;
        Ok(all)
    }

    async fn resume(self: &Arc<Self>, core: &Arc<Core>, folder: &Folder, epics: Vec<String>, backlog: Vec<String>) -> Result<String> {
        let options = options(core);
        let work = move |crew: Crew| async move {
            let mut lines = Vec::new();
            for epic in epics {
                if crew.cancel.is_cancelled() {
                    break;
                }
                let driven = crew.continue_epic(&epic, &options).await?;
                let (done, all) = (driven.dispatched.finished(), driven.ticket_ids.len());
                lines.push(TEXTS.t_with("org.epicResumed", &[("epic", &epic), ("done", &done), ("all", &all)]));
            }
            if !backlog.is_empty() && !crew.cancel.is_cancelled() {
                crew.before_run().await?;
                let done = crew.dispatch(&backlog, &options).await?.finished();
                lines.push(TEXTS.t_with("org.backlogDone", &[("done", &done), ("all", &backlog.len())]));
            }
            Ok((!lines.is_empty()).then(|| (ToastType::Info, lines.join(" "))))
        };
        self.launch(core, folder, Order::attended("r", None), work).await
    }

    /// Once in a window: an earlier one was closed in the middle of epics. Nothing goes on before the CEO says so.
    async fn offer_to_go_on(self: &Arc<Self>, core: &Arc<Core>, folder: &Folder) -> Result<()> {
        {
            let mut state = lock(&self.state);
            if state.has_offered || state.run.is_some() {
                return Ok(());
            }
            state.has_offered = true;
        }
        if lease::foreign_holder(&folder.office.store).is_some() {
            return Ok(());
        }
        let epics = apart(|| movable_epics(&folder.office, None))?;
        if epics.is_empty() || self.is_busy() {
            return Ok(());
        }
        let text = TEXTS.t_with("org.toast", &[("text", &TEXTS.t_with("org.stoppedBefore", &[("epics", &epics.join(", "))]))]);
        let (department, ide) = (Arc::downgrade(self), Arc::clone(&core.ide));
        // The question may stay open for hours, and the clock goes on.
        core.spawn(async move {
            let yes = TEXTS.t("org.continue");
            let answer = ide.show_toast(ToastType::Info, &text, std::slice::from_ref(&yes)).await;
            if let (Ok(Some(answer)), Some(department)) = (answer, department.upgrade())
                && answer == yes
            {
                lock(&department.state).pending.extend(epics);
                department.go_on().await;
            }
        });
        Ok(())
    }

    // What the CEO asks for

    /// A small change is for the chat, and nothing is written or asked for it (contract I-7). Everything else starts in the background, and
    /// the board shows how far it is.
    pub(super) async fn run(self: &Arc<Self>, core: &Arc<Core>, request: OrgRun) -> OrgRunResult {
        let message = js::trim(&request.message).to_string();
        if message.is_empty() {
            return OrgRunResult::Error { error: TEXTS.t("org.describe") };
        }
        let folder = match self.load(core).await {
            Ok(folder) => folder,
            Err(closed) => return OrgRunResult::Error { error: closed.reason() },
        };
        let risk = classify(&message, &folder.office.chart.risky_paths, Hint::default());
        let (level, reasons) = (risk.level.to_string(), risk.reasons);
        if risk.level == RiskLevel::L0 {
            return OrgRunResult::FastPath { level, reasons };
        }
        let options = options(core);
        let work = move |crew: Crew| async move {
            let request = EpicRequest { message: &message, hint: Hint::default(), plan: None };
            Ok(Some(match crew.run_epic(request, &mut |_| Ok(()), &options).await? {
                Outcome::FastPath(_) => info("org.smallChange", &[]),
                Outcome::Epic { epic, planned, driven } => {
                    info("org.epicDone", &[("epic", &epic.id), ("done", &driven.dispatched.finished()), ("all", &planned.tickets.len())])
                }
            }))
        };
        let order = Order::attended("r", Some(Allowed::of(request.permission_mode, request.tool_settings)));
        match self.launch(core, &folder, order, work).await {
            Ok(run_id) => OrgRunResult::Started { run_id, level, reasons },
            Err(error) => OrgRunResult::Error { error: text_of(&error) },
        }
    }

    /// A PRD becomes an epic (ORG-147).
    pub(super) async fn run_spec(self: &Arc<Self>, core: &Arc<Core>, request: OrgSpec) -> OrgSpecResult {
        let prd = Prd::parse(&request.prd).map_err(|error| text_of(&error))?;
        let folder = self.load(core).await.map_err(NotOpen::reason)?;
        let (title, requirements) = (prd.title.clone(), prd.requirements.len().try_into().unwrap_or(u32::MAX));
        let options = options(core);
        let work = move |crew: Crew| async move {
            let trace = crew.run_spec(&request.prd, &prd, &options).await?;
            let (epic, trace) = (trace.epic.id, trace.trace);
            let uncovered = match trace.uncovered() {
                0 => String::new(),
                count => TEXTS.t_with("org.specUncovered", &[("count", &count)]),
            };
            let args: &[(&str, &dyn std::fmt::Display)] =
                &[("epic", &epic), ("title", &prd.title), ("done", &trace.done()), ("all", &prd.requirements.len()), ("uncovered", &uncovered)];
            Ok(Some(info("org.specDone", args)))
        };
        let order = Order::attended("sp", Some(Allowed::of(request.permission_mode, request.tool_settings)));
        let run_id = self.launch(core, &folder, order, work).await.map_err(|error| text_of(&error))?;
        Ok(OrgSpecStarted { run_id, title, requirements })
    }

    /// The Head of Engineering drafts a roadmap for a goal (ORG-140), and the CEO is asked whether to adopt it.
    pub(super) async fn draft_roadmap(self: &Arc<Self>, core: &Arc<Core>, request: OrgRoadmap) -> OrgRoadmapResult {
        let text = js::trim(&request.goal).to_string();
        if text.is_empty() {
            return Err(TEXTS.t("org.writeGoal"));
        }
        let folder = self.load(core).await.map_err(NotOpen::reason)?;
        let goal = Goal { text, weeks: request.weeks.map(Into::into), budget_tokens: request.budget_tokens.and_then(|tokens| tokens.try_into().ok()) };
        let work = move |crew: Crew| async move {
            let (roadmap, decision) = roadmap::draft(&crew, &*crew.seats, &goal).await?;
            let count = roadmap.items.len();
            Ok(Some(info("org.roadmapDrafted", &[("roadmap", &roadmap.id), ("count", &count), ("decision", &decision.id)])))
        };
        self.launch(core, &folder, Order::attended("rm", None), work).await.map_err(|error| text_of(&error))
    }

    // The clock

    /// An adopted roadmap goes on as long as the editor is open, and people in seats are reminded of their reviews (ORG-145).
    pub(super) fn keep_ticking(self: &Arc<Self>, core: &Arc<Core>) {
        let department = Arc::downgrade(self);
        core.spawn(async move {
            let mut clock = tokio::time::interval_at(Instant::now() + FIRST_TICK, TICK);
            clock.set_missed_tick_behavior(MissedTickBehavior::Delay);
            loop {
                clock.tick().await;
                let Some(department) = department.upgrade() else { return };
                if let Err(error) = department.tick().await {
                    LOG.warn(format_args!("the clock: {error:#}"));
                }
            }
        });
    }

    pub(super) async fn tick(self: &Arc<Self>) -> Result<()> {
        let core = self.core()?;
        let Ok(folder) = self.load(&core).await else { return Ok(()) };
        if !apart(|| human_seats::remind(&folder.office))?.is_empty() {
            self.changed(&folder.office.store);
        }
        self.go_on_with_roadmap(&core, &folder).await?;
        self.offer_to_go_on(&core, &folder).await
    }

    async fn go_on_with_roadmap(self: &Arc<Self>, core: &Arc<Core>, folder: &Folder) -> Result<()> {
        let Some(roadmap) = apart(|| roadmap::active(&folder.office))?.filter(|_| !self.is_busy()) else { return Ok(()) };
        let (department, options, id) = (Arc::clone(self), options(core), roadmap.id.clone());
        let work = move |crew: Crew| async move {
            let mut last_driven = lock(&department.state).last_driven.clone();
            let epics = Epics { crew: crew.clone(), options };
            let done = roadmap::tick(&crew, &*crew.seats, &epics, &id, &mut last_driven, &crew.cancel).await;
            lock(&department.state).last_driven = last_driven;
            let done = done?;
            lock(&department.state).tick_error = None;
            Ok(tick_text(&id, &done))
        };
        let order = Order { prefix: "rmt", allowed: None, is_attended: false };
        // Another run was faster, or another window works here. The next tick tries it again.
        if let Err(error) = self.launch(core, folder, order, work).await {
            LOG.info(format_args!("{} did not go on: {error:#}", roadmap.id));
        }
        Ok(())
    }
}

fn tick_text(roadmap: &str, done: &Tick) -> Said {
    let mut parts = Vec::new();
    match &done.started {
        Some((item, Some(epic))) => parts.push(TEXTS.t_with("org.tickStarted", &[("item", item), ("epic", epic)])),
        Some((item, None)) => parts.push(TEXTS.t_with("org.tickSmall", &[("item", item)])),
        None => {}
    }
    if !done.continued.is_empty() {
        parts.push(TEXTS.t_with("org.tickContinued", &[("epics", &done.continued.join(", "))]));
    }
    if done.report.is_some() {
        parts.push(TEXTS.t("org.tickReport"));
    }
    if let Some(decision) = &done.budget_decision {
        parts.push(TEXTS.t_with("org.tickBudget", &[("decision", decision)]));
    }
    if done.closed {
        parts.push(TEXTS.t("org.tickDone"));
    }
    let kind = if done.budget_decision.is_some() { ToastType::Warning } else { ToastType::Info };
    (!parts.is_empty()).then(|| (kind, TEXTS.t_with("org.tick", &[("roadmap", &roadmap), ("parts", &parts.join("; "))])))
}

/// The seats take their turns with the subagents of the chat (ORG-060).
fn options(core: &Core) -> RunOptions {
    RunOptions { pool: core.tools.subagents.pool.clone(), ..RunOptions::default() }
}
