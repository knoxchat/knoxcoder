// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department of a window (`core/core/org.ts`, ORG-040, ORG-045): it answers the requests `org/*` of its view.
//!
//! - [`runs`] starts the work and goes on with it, one run at a time, [`duty`] is what people and builds ask for in between, and [`effects`]
//!   does what the CEO approved.
//! - The settings, the chart and the charters are read for each request, so that a change of them counts at once. A folder has one store as
//!   long as the Department is on.
//! - Switching it off stops its work. Its requests are answered all the same, and none of them makes a file.

mod duty;
mod effects;
mod runs;
#[cfg(test)]
mod tests;

use crate::{Core, lock};
use anyhow::{Context as _, Result};
use indexmap::{IndexMap, IndexSet};
use knox_brain::memory::Memory;
use knox_config::hooks::Hooks;
use knox_org::TEXTS;
use knox_org::audit;
use knox_org::board::{artifact_detail, events_since, ledger_summary, snapshot};
use knox_org::brain::BrainMemory;
use knox_org::chart::OrgChart;
use knox_org::charter::CharterSet;
use knox_org::department::Office;
use knox_org::dossier::{why_file, why_file_markdown};
use knox_org::hooks::{HookSource, attach, notify};
use knox_org::jobs::SeatJobs;
use knox_org::memory::{OrgMemory, filed_in};
use knox_org::org_config::{OrgConfig as ConfigPage, insights};
use knox_org::ownership::OwnershipMap;
use knox_org::repos::repo_ids;
use knox_org::rounds::Rounds;
use knox_org::settings::OrgSettings;
use knox_org::store::{Observing, OrgStore, apart};
use knox_org::trees::Checkouts;
use knox_org::types::Memo;
use knox_tools::context::Services;
use knox_types::config::ConfigValidationError;
use knox_types::ide::ToastType;
use knox_types::protocol::Request;
use knox_types::protocol::core::*;
use knox_types::protocol::events::UiEvent;
use knox_types::protocol::org::*;
use knox_types::{CancellationToken, IdeSettings, PermissionMode, ToolSetting};
use knox_util::log::Logger;
use knox_util::{js, redact, uri};
use runs::Slot;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

const LOG: Logger = Logger("Department");

/// How soon a view hears of what another window wrote.
const POLL: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 2_000 });
/// Of the difference between two rounds, in UTF-16 units.
const MAX_DIFF: usize = 200_000;
const MAX_EVENTS: usize = 5_000;

/// What seats may do without the CEO. When nobody has said it, that is Edits, and never more (contract I-3).
#[derive(Clone, Debug, PartialEq)]
struct Allowed {
    mode: PermissionMode,
    tool_settings: IndexMap<String, ToolSetting>,
}

impl Default for Allowed {
    fn default() -> Self {
        Self { mode: PermissionMode::AcceptEdits, tool_settings: IndexMap::new() }
    }
}

impl Allowed {
    fn of(mode: Option<PermissionMode>, tool_settings: Option<IndexMap<String, ToolSetting>>) -> Self {
        Self { mode: mode.unwrap_or(Self::default().mode), tool_settings: tool_settings.unwrap_or_default() }
    }
}

struct Opened {
    store: Arc<OrgStore>,
    /// The hooks for what is written.
    _hooks: Observing,
}

/// What the Department of a window remembers between requests.
#[derive(Default)]
struct State {
    /// The run that works now.
    run: Option<Slot>,
    /// Stops everything that seats do.
    all: CancellationToken,
    /// Work beside it: somebody looks into a red build, or an epic is undone.
    on_call: Option<Slot>,
    /// What the last run was allowed, for one that goes on by itself.
    allowed: Allowed,
    /// Epics that can go on, but not before the run that works now is over (ORG-160).
    pending: IndexSet<String>,
    /// When a tick of the roadmap last drove an epic.
    last_driven: HashMap<String, i64>,
    /// What went wrong in the last tick. It comes every 15 minutes, so that is said once.
    tick_error: Option<String>,
    /// The CEO was asked whether to go on with what an earlier window left.
    has_offered: bool,
    /// The last change that the view knows.
    seq: Option<i64>,
    /// Ends the look for changes by other windows.
    watch: Option<CancellationToken>,
}

pub struct Department {
    core: Weak<Core>,
    jobs: SeatJobs,
    brain: Option<Memory>,
    stores: Mutex<HashMap<PathBuf, Opened>>,
    state: Mutex<State>,
}

/// The Department of the folder that is open, as its files say it now.
#[derive(Clone)]
struct Folder {
    office: Office,
    charters: CharterSet,
    /// What is wrong with the chart and the charters.
    warnings: Vec<String>,
    org: OrgSettings,
    settings: IdeSettings,
    /// The folders of the window, as the editor names them and as paths.
    uris: Vec<String>,
    roots: Vec<PathBuf>,
}

/// Why there is no [`Folder`].
struct NotOpen {
    is_enabled: bool,
    /// `None` when it is switched off.
    error: Option<String>,
}

impl NotOpen {
    fn reason(self) -> String {
        self.error.unwrap_or_else(|| TEXTS.t("org.off"))
    }
}

impl Folder {
    fn root(&self) -> &Path {
        &self.roots[0]
    }

    /// The folder of a repo by its id; `None` is the first one.
    fn root_of(&self, repo: Option<&str>) -> Option<&Path> {
        let Some(repo) = repo else { return Some(self.root()) };
        self.repos().into_iter().find(|(id, _)| id == repo).map(|(_, at)| self.roots[at].as_path())
    }

    /// The ids of the other folders, each with its place in the window.
    fn repos(&self) -> Vec<(String, usize)> {
        let names: Vec<String> = self.roots.iter().map(|root| root.to_string_lossy().into_owned()).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        repo_ids(&names).into_iter().zip(1..).map(|((id, _), at)| (id, at)).collect()
    }
}

/// A folder of the editor without a slash at its end, as 2.x names it: the name decides which records are its own.
fn root_of(uri: &str) -> PathBuf {
    uri::to_path(uri).to_string_lossy().trim_end_matches(['/', '\\']).into()
}

fn text_of(error: &anyhow::Error) -> String {
    format!("{error:#}")
}

impl Department {
    /// Answers the requests of the Department from now on. `jobs` are also in the [`Features`](crate::features::Features) of the core. `brain`
    /// is the Memory Brain of the window, which knows by itself whether the user has turned it off.
    pub fn open(core: &Arc<Core>, jobs: SeatJobs, brain: Option<Memory>) -> Arc<Self> {
        let state = Mutex::new(State { all: core.closed.child_token(), ..State::default() });
        let department = Arc::new(Self { core: Arc::downgrade(core), jobs, brain, stores: Mutex::default(), state });
        department.serve();
        department.keep_ticking(core);
        department
    }

    fn core(&self) -> Result<Arc<Core>> {
        self.core.upgrade().context("Knox was closed")
    }

    fn on<R: Request, F>(self: &Arc<Self>, handler: impl Fn(Arc<Self>, Arc<Core>, R) -> F + Send + Sync + Copy + 'static)
    where
        F: Future<Output = Result<R::Response>> + Send + 'static,
    {
        let Ok(core) = self.core() else { return };
        let department = Arc::clone(self);
        core.messenger.on(move |request: R| {
            let department = Arc::clone(&department);
            async move { handler(Arc::clone(&department), department.core()?, request).await }
        });
    }

    fn serve(self: &Arc<Self>) {
        self.on(|department, core, _: OrgBoard| async move { Ok(department.board(&core).await) });
        self.on(|department, core, request: OrgArtifact| async move {
            let Ok(folder) = department.load(&core).await else { return Ok(None) };
            apart(|| artifact_detail(&folder.office, &request.id))
        });
        self.on(|department, core, request: OrgEvents| async move {
            let Ok(folder) = department.load(&core).await else { return Ok(OrgEventsResult::default()) };
            let limit = request.limit.filter(|limit| *limit > 0).unwrap_or(500).min(MAX_EVENTS);
            let after = request.after_seq.unwrap_or_default().try_into().unwrap_or(i64::MAX);
            apart(|| events_since(&folder.office.store, after, Some(limit)))
        });
        self.on(|department, core, _: OrgLedger| async move {
            let nothing = || OrgLedgerSummary { total: OrgLedgerGroup { key: "total".into(), ..Default::default() }, ..Default::default() };
            let Ok(folder) = department.load(&core).await else { return Ok(nothing()) };
            apart(|| ledger_summary(&folder.office.store))
        });
        self.on(|department, core, _: OrgInsightsGet| async move {
            let Ok(folder) = department.load(&core).await else { return Ok(None) };
            apart(|| insights(&folder.office)).map(Some)
        });
        self.on(|department, core, request: OrgAuditExport| async move {
            Ok(match department.load(&core).await {
                Ok(folder) => apart(|| audit::write(&folder.office.store, request.from, request.to)).map_err(|error| text_of(&error)),
                Err(closed) => Err(closed.reason()),
            })
        });
        self.on(|department, core, request: OrgTicketDiffGet| async move { Ok(department.ticket_diff(&core, request).await) });
        self.on(|department, core, request: OrgWhyFileGet| async move {
            let why = match department.load(&core).await {
                Ok(folder) => apart(|| department.why_file(&folder, &request.path)).map_err(|error| text_of(&error)),
                Err(closed) => Err(closed.reason()),
            };
            Ok(match why {
                Ok(why) => OrgWhyFileResult { markdown: Some(why_file_markdown(&why)), why: Some(why), error: None },
                Err(error) => OrgWhyFileResult { error: Some(error), ..Default::default() },
            })
        });

        // The settings page works while the Department is off, and never opens its records (ORG-170).
        self.on(|_, core, _: OrgConfig| async move { Ok(config_page(&core).await.read().await) });
        self.on(|_, core, request: OrgConfigSet| async move {
            let result = config_page(&core).await.write(&request.hash, &request.ops).await;
            if result.ok {
                core.messenger.send(UiEvent::OrgUpdate(OrgUpdate::default()));
            }
            Ok(result)
        });
        self.on(|_, core, request: OrgCharterCustomize| async move { Ok(config_page(&core).await.customize(&request.name).await) });

        self.on(|department, core, request: OrgAction| async move { Ok(department.act(&core, request.action).await) });
        self.on(|department, core, request: OrgRun| async move { Ok(department.run(&core, request).await) });
        self.on(|department, core, request: OrgSpec| async move { Ok(department.run_spec(&core, request).await) });
        self.on(|department, core, request: OrgRoadmap| async move { Ok(department.draft_roadmap(&core, request).await) });
        self.on(|department, core, _: OrgTreeRestored| async move { department.follow_tree(&core).await });
        self.on(|department, core, request: OrgRedBuild| async move { Ok(department.look_into(&core, request).await) });
    }

    /// Reads the settings, the chart and the charters, and opens the records.
    async fn load(self: &Arc<Self>, core: &Arc<Core>) -> Result<Folder, NotOpen> {
        let settings = core.ide.ide_settings().await.inspect_err(|error| LOG.warn(format_args!("the settings cannot be read: {error:#}")));
        let Ok(settings) = settings else { return Err(NotOpen { is_enabled: false, error: None }) };
        let org = OrgSettings::from(&settings);
        if !org.enabled {
            self.switch_off();
            return Err(NotOpen { is_enabled: false, error: None });
        }
        let failed = |error: String| NotOpen { is_enabled: true, error: Some(error) };
        let uris = core.workspace_dirs().await;
        let roots: Vec<PathBuf> = uris.iter().map(|uri| root_of(uri)).collect();
        let Some(root) = roots.first().filter(|root| !root.as_os_str().is_empty()) else { return Err(failed(TEXTS.t("org.openFolder"))) };
        let charters = CharterSet::load(&*core.ide).await;
        let messages = |problems: &[ConfigValidationError]| -> Vec<String> { problems.iter().map(|problem| problem.message.clone()).collect() };
        let (chart, notes) = OrgChart::load(&*core.ide, &charters, org.preset).await.map_err(|problems| failed(messages(&problems).join("\n")))?;
        let store = apart(|| self.store_of(core, root)).map_err(|error| failed(text_of(&error)))?;
        let mut warnings = messages(&notes);
        warnings.extend(charters.errors.iter().chain(&charters.warnings).map(|note| format!("{}: {}", note.source, note.message)));
        let ownership = OwnershipMap::new(&chart.teams, &[]);
        Ok(Folder { office: Office::new(store, chart, ownership), charters, warnings, org, settings, uris, roots })
    }

    fn store_of(self: &Arc<Self>, core: &Arc<Core>, root: &Path) -> Result<Arc<OrgStore>> {
        let mut stores = lock(&self.stores);
        if let Some(opened) = stores.get(root) {
            return Ok(Arc::clone(&opened.store));
        }
        let store = Arc::new(OrgStore::open(&root.to_string_lossy())?);
        let weak = Arc::downgrade(core);
        // For whoever writes: a seat, the queue, the CEO (ORG-104).
        let hooks = attach(&store, move |events| {
            let Some(core) = weak.upgrade() else { return };
            let hooks = hooks_of(&core);
            core.spawn(async move {
                if let Some(hooks) = hooks().await {
                    notify(&hooks, events).await;
                }
            });
        });
        stores.insert(root.into(), Opened { store: Arc::clone(&store), _hooks: hooks });
        Ok(store)
    }

    /// Nothing works for a Department that is switched off, and nobody has its records open.
    fn switch_off(&self) {
        if lock(&self.stores).drain().count() == 0 {
            return;
        }
        self.stop_all();
        let mut state = lock(&self.state);
        state.pending.clear();
        if let Some(watch) = state.watch.take() {
            watch.cancel();
        }
    }

    /// The settings of the window changed.
    pub async fn settings_changed(self: &Arc<Self>) {
        if let Ok(core) = self.core()
            && let Err(NotOpen { error: Some(error), .. }) = self.load_if_open(&core).await
        {
            LOG.info(format_args!("the Department cannot work with these settings: {error}"));
        }
    }

    /// Does not open what nobody has asked for.
    async fn load_if_open(self: &Arc<Self>, core: &Arc<Core>) -> Result<(), NotOpen> {
        if lock(&self.stores).is_empty() { Ok(()) } else { self.load(core).await.map(drop) }
    }

    /// Stops the run and everything else that seats do. Their handoffs are written, and their checkouts stay.
    fn stop_all(&self) {
        let mut state = lock(&self.state);
        let next = self.core.upgrade().map_or_else(CancellationToken::new, |core| core.closed.child_token());
        std::mem::replace(&mut state.all, next).cancel();
    }

    // What the view reads

    async fn board(self: &Arc<Self>, core: &Arc<Core>) -> OrgBoardSnapshot {
        let empty = |is_enabled: bool, error: Option<String>| OrgBoardSnapshot {
            enabled: is_enabled,
            error,
            columns: OrgBoardColumn::ALL.to_vec(),
            ..OrgBoardSnapshot::default()
        };
        let folder = match self.load(core).await {
            Ok(folder) => folder,
            Err(NotOpen { is_enabled, error }) => return empty(is_enabled, error),
        };
        match apart(|| snapshot(&folder.office, &folder.warnings)) {
            Ok(board) => {
                lock(&self.state).seq = i64::try_from(board.seq).ok();
                self.watch(core, &folder.office.store);
                board
            }
            Err(error) => empty(true, Some(text_of(&error))),
        }
    }

    /// Looks for what other windows write, as soon as somebody has seen the board.
    fn watch(self: &Arc<Self>, core: &Arc<Core>, store: &Arc<OrgStore>) {
        let ended = {
            let mut state = lock(&self.state);
            if state.watch.is_some() {
                return;
            }
            state.watch.insert(core.closed.child_token()).clone()
        };
        let (department, store) = (Arc::downgrade(self), Arc::downgrade(store));
        core.spawn(async move {
            while ended.run_until_cancelled(tokio::time::sleep(POLL)).await.is_some() {
                let (Some(department), Some(store)) = (department.upgrade(), store.upgrade()) else { return };
                if let Err(error) = department.tell_changes(&store) {
                    LOG.warn(format_args!("the board does not follow other windows any more: {error:#}"));
                    lock(&department.state).watch = None;
                    return;
                }
            }
        });
    }

    /// Tells the view that there is something new, if there is.
    fn tell_changes(&self, store: &OrgStore) -> Result<()> {
        let seq = apart(|| store.latest_seq())?;
        if lock(&self.state).seq.replace(seq) != Some(seq)
            && let Ok(core) = self.core()
        {
            core.messenger.send(UiEvent::OrgUpdate(OrgUpdate { seq: seq.try_into().unwrap_or_default(), ids: Vec::new() }));
        }
        Ok(())
    }

    /// After a change of this window: the view does not wait for the next look.
    fn changed(&self, store: &OrgStore) {
        if let Err(error) = self.tell_changes(store) {
            LOG.warn(format_args!("the board was not told of a change: {error:#}"));
        }
    }

    /// The difference between two rounds of a ticket that are kept (ORG-194); round 0 is where it started.
    async fn ticket_diff(self: &Arc<Self>, core: &Arc<Core>, request: OrgTicketDiffGet) -> OrgTicketDiff {
        let failed = |error: String| OrgTicketDiff { error: Some(error), ..Default::default() };
        let Ok(folder) = self.load(core).await else { return failed("not available".into()) };
        let checkouts = Checkouts::of(folder.root(), core.ide.checkpoints());
        let diff = Rounds(Arc::clone(checkouts.store())).diff(&request.ticket_id, request.from.into(), request.to.into()).await;
        let Some(diff) = diff else { return failed(TEXTS.t("org.roundGone")) };
        let shown = js::truncate(&diff, MAX_DIFF);
        OrgTicketDiff { truncated: (shown.len() < diff.len()).then_some(true), diff: Some(redact::redact_secrets(shown).into_owned()), error: None }
    }

    /// Why a file of a folder is as it is (ORG-193). A path that is not absolute is one of the first folder.
    fn why_file(&self, folder: &Folder, path: &str) -> Result<OrgWhyFile> {
        let file = uri::to_path(path);
        let (mut repo, mut relative) = (None, file.clone());
        // `\x` is absolute on Windows too, for 2.x and for the user.
        if file.has_root() {
            // The innermost folder that has it.
            let inside = folder.roots.iter().enumerate().filter_map(|(at, root)| Some((at, file.strip_prefix(root).ok()?)));
            let found = inside.filter(|(_, rest)| !rest.as_os_str().is_empty()).min_by_key(|(_, rest)| rest.as_os_str().len());
            let (at, rest) = found.with_context(|| TEXTS.t("org.notInFolder"))?;
            relative = rest.into();
            repo = folder.repos().into_iter().find(|(_, place)| *place == at).map(|(id, _)| id);
        }
        let memory = match &self.brain {
            Some(brain) if brain.is_enabled() => Some(BrainMemory::new(brain.clone(), &folder.uris[0], filed_in(&folder.office.store.all::<Memo>()?))),
            _ => None,
        };
        why_file(&folder.office, &relative.to_string_lossy(), repo.as_deref(), memory.as_ref().map(|memory| memory as &dyn OrgMemory))
    }

    // What the user is told

    fn say(&self, kind: ToastType, text: &str) {
        let Ok(core) = self.core() else { return };
        let (ide, text) = (Arc::clone(&core.ide), TEXTS.t_with("org.toast", &[("text", &text)]));
        core.spawn(async move {
            if let Err(error) = ide.show_toast(kind, &text, &[]).await {
                LOG.warn(format_args!("{text} ({error:#})"));
            }
        });
    }
}

async fn config_page(core: &Core) -> ConfigPage<'_> {
    let settings = core.ide.ide_settings().await.unwrap_or_else(|error| {
        LOG.warn(format_args!("the settings cannot be read: {error:#}"));
        IdeSettings::default()
    });
    ConfigPage { ide: &*core.ide, preset: OrgSettings::from(&settings).preset }
}

/// The hooks of the folder, as its files say when they are asked for.
fn hooks_of(core: &Arc<Core>) -> HookSource {
    let core = Arc::downgrade(core);
    Arc::new(move || {
        let core = core.clone();
        Box::pin(async move {
            let core = core.upgrade()?;
            Hooks::load(&*core.ide, core.host.is_trusted()).await.map(Arc::new)
        })
    })
}

/// What the tools of seats share. They have their own plans and their own view of the files, so that a chat and a seat do not mix them up,
/// and they start no agents (contract I-3).
fn services_of(core: &Core) -> Arc<Services> {
    let Services { ripgrep, http, page_client, web_search, repo_map, memory, skills, .. } = &*core.tools;
    let own = Services {
        ripgrep: ripgrep.clone(),
        http: http.clone(),
        page_client: page_client.clone(),
        web_search: web_search.clone(),
        repo_map: repo_map.clone(),
        memory: memory.clone(),
        shell_jobs: Some(core.shell_jobs.clone()),
        ..Services::default()
    };
    if let Some(skills) = skills.get() {
        own.skills.set((*skills).clone());
    }
    Arc::new(own)
}
