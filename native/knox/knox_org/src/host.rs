// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The Department of a window (`host.ts`, ORG-045): the real files, checkouts, commands and Brain, and seats on the model of the user.
//!
//! Seats cannot ask the CEO anything (contract I-3). What the session would ask about is refused, and never allowed.

#[cfg(test)]
mod tests;

use crate::brain::{BrainMemory, BrainRecipes};
use crate::chart::OrgChart;
use crate::crew::{Crew, Gate, Workspace};
use crate::department::{Department, LOG, Office, RepoPorts};
use crate::dependencies::CommandAuditor;
use crate::git_host::Target;
use crate::hooks::HookSource;
use crate::jobs::SeatJobs;
use crate::landing::editor::EditorLander;
use crate::memory::{OrgMemory, filed_in, session_id};
use crate::on_call::Sre;
use crate::policy::session_catalog;
use crate::ports::CommandVerifier;
use crate::preflight::{self, Preflight};
use crate::queue::QueueOptions;
use crate::recipes::OrgRecipes;
use crate::repos::repo_ids;
use crate::rounds::Rounds;
use crate::runner::ShellRunner;
use crate::seat::{SeatKit, SeatSessions};
use crate::session::{SeatRunner, Stopped};
use crate::staffing::Staffing;
use crate::trees::{TreeOptions, Trees};
use crate::types::Memo;
use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use indexmap::IndexSet;
use knox_agent::turn::agent_loop::LoopOptions;
use knox_brain::memory::Memory;
use knox_brain::thompson::Seeded;
use knox_config::permissions::PermissionGate;
use knox_tools::context::ToolContext;
use knox_tools::registry::Offer;
use knox_types::{CancellationToken, Ide, Llm, Tool};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

/// Asks whether a run may start on a tree that is red already (ORG-153).
#[async_trait]
pub trait ConfirmRed: Send + Sync {
    async fn starts_anyway(&self, reason: &str) -> bool;
}

/// The folders of a window, and what the Department knows about them.
#[derive(Clone)]
pub struct Host {
    pub office: Office,
    pub editor: Arc<dyn Ide>,
    /// The first folder has the store and the settings. Each other one is a repo of its own (ORG-141).
    pub roots: Vec<PathBuf>,
    /// Checks the first folder; `None` is what is found there. The other folders are always checked with what is found.
    pub verify_command: Option<String>,
    /// `None` when the user turned the Memory Brain off.
    pub brain: Option<Memory>,
    /// The first folder as the turns of the chat name it, so that both share a project (ORG-182).
    pub folder: String,
    pub hooks: Option<HookSource>,
    /// Ends the work, with the commands that it runs.
    pub cancel: CancellationToken,
}

/// What a run needs besides, to have seats.
pub struct Staff {
    /// With the model of the chat, the policy and the hooks. It gets the editor and the cancellation of the [`Host`].
    pub context: ToolContext,
    /// The tools of the user's config.
    pub tools: Vec<Tool>,
    pub permissions: PermissionGate,
    pub options: LoopOptions,
    pub jobs: SeatJobs,
    pub run_id: String,
    pub recipe_replay: bool,
    pub git_host: Option<Target>,
    /// `None`: a run that nobody watches does not start on a red tree.
    pub confirm_red: Option<Arc<dyn ConfirmRed>>,
    /// The folder of the settings, for what an epic proposes at its end.
    pub workspace: Option<Workspace>,
}

/// Every model that a seat may get, by the title in the settings.
fn titles(chart: &OrgChart) -> IndexSet<&String> {
    let models = &chart.models;
    let pinned = chart.seats.iter().filter_map(|staffed| staffed.seat.model.as_ref());
    pinned.chain(models.pins.values()).chain(&models.low).chain(&models.mid).chain(&models.top).filter(|title| !title.is_empty()).collect()
}

async fn models(chart: &OrgChart, context: &ToolContext) -> HashMap<String, Arc<dyn Llm>> {
    let mut models = HashMap::new();
    for title in titles(chart) {
        let found = match &context.resolve_model {
            Some(resolve) => resolve(title.clone()).await,
            None => Ok(None),
        };
        match found {
            Ok(Some(model)) => drop(models.insert(title.clone(), model)),
            Ok(None) => LOG.info(format_args!("seat model \"{title}\" is not configured; those seats use the chat model")),
            Err(error) => LOG.warn(format_args!("seat model \"{title}\" cannot be used, so those seats use the chat model: {error:#}")),
        }
    }
    models
}

/// Every repo must have a tree for tickets and be green.
struct GreenTree {
    confirm: Option<Arc<dyn ConfirmRed>>,
    /// What else decides about the result.
    config: String,
    cancel: CancellationToken,
}

#[async_trait]
impl Gate for GreenTree {
    async fn check(&self, department: &Department) -> Result<()> {
        for site in department.sites() {
            let found = preflight::check(site.ports, &self.config).await;
            if self.cancel.is_cancelled() {
                bail!(Stopped);
            }
            match (found?, &self.confirm) {
                (Preflight::Ready, _) => {}
                (Preflight::Red(reason), Some(confirm)) if confirm.starts_anyway(&reason).await => {}
                (Preflight::Red(reason) | Preflight::Impossible(reason), _) => bail!(reason),
            }
        }
        Ok(())
    }
}

impl Host {
    fn runner(&self) -> Arc<ShellRunner> {
        Arc::new(ShellRunner { stop: self.cancel.clone() })
    }

    fn repo(&self, root: PathBuf, command: Option<String>) -> (RepoPorts, Arc<Trees>) {
        let setup = self.office.chart.worktree.clone();
        let trees = Arc::new(Trees::new(TreeOptions::new(root.clone(), Arc::clone(&self.editor), setup, self.runner())));
        let lander = EditorLander { editor: Arc::clone(&self.editor), workspace: root.clone(), trees: Arc::clone(&trees) };
        let verifier = CommandVerifier { command, ..CommandVerifier::new(self.runner()) };
        let ports = RepoPorts { lander: Arc::new(lander), verifier: Arc::new(verifier), trees: Arc::clone(&trees) as _, workspace_dir: Some(root) };
        (ports, trees)
    }

    /// The Department without its seats. This is enough to follow the tree after a checkpoint was restored (ORG-185).
    pub fn department(&self) -> Result<Department> {
        let workspace = self.roots.first().context("no folder is open")?;
        let (primary, trees) = self.repo(workspace.clone(), self.verify_command.clone());
        let names: Vec<String> = self.roots.iter().map(|root| root.to_string_lossy().into_owned()).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let repos: BTreeMap<String, RepoPorts> = repo_ids(&names).into_iter().map(|(id, root)| (id, self.repo(root.into(), None).0)).collect();
        let (mut memory, mut recipes) = (None, None);
        if let Some(brain) = &self.brain {
            let filed = filed_in(&self.office.store.all::<Memo>()?);
            memory = Some(Arc::new(BrainMemory::new(brain.clone(), &self.folder, filed)) as Arc<dyn OrgMemory>);
            let own = BrainRecipes::new(Arc::clone(brain.brain()), &self.folder, Arc::clone(&self.editor), workspace.clone());
            recipes = Some(Arc::new(own) as Arc<dyn OrgRecipes>);
        }
        Ok(Department {
            office: self.office.clone(),
            primary,
            repos,
            memory,
            recipes,
            rounds: Some(Rounds(Arc::clone(trees.checkouts().store()))),
            hooks: self.hooks.clone(),
            queue: QueueOptions::default(),
            on_call: None,
        })
    }

    /// The Department with its seats, for one run.
    pub async fn crew(&self, staff: Staff) -> Result<Crew> {
        let mut department = self.department()?;
        let Staff { mut context, tools, permissions, options, jobs, run_id, recipe_replay, git_host, confirm_red, workspace } = staff;
        context.ide = Arc::clone(&self.editor);
        context.cancel = self.cancel.clone();
        let repo_dir = |(id, ports): (&String, &RepoPorts)| Some((id.clone(), ports.workspace_dir.clone()?));
        let kit = SeatKit {
            models: models(&self.office.chart, &context).await,
            context,
            catalog: session_catalog(&Offer::default().select(tools), &permissions),
            permissions,
            options,
            workspace_dir: self.roots[0].clone(),
            repos: department.repos.iter().filter_map(repo_dir).collect(),
            memory_session: department.memory.is_some().then(|| session_id(&self.folder)),
        };
        let staffing = Staffing::new(self.office.clone(), Seeded::random());
        let sessions = SeatSessions { office: self.office.clone(), memory: department.memory.clone(), kit, staffing, jobs, run_id };
        let seats: Arc<dyn SeatRunner> = Arc::new(sessions);
        department.on_call = Some(Arc::new(Sre { seats: Arc::clone(&seats) }));
        let setup = &self.office.chart.worktree;
        let config = json!([self.verify_command, setup.trees, setup.setup, setup.link, setup.link_dependencies]).to_string();
        Ok(Crew {
            department,
            seats,
            cancel: self.cancel.clone(),
            gate: Some(Arc::new(GreenTree { confirm: confirm_red, config, cancel: self.cancel.clone() })),
            auditor: Some(Arc::new(CommandAuditor::new(self.runner()))),
            recipe_replay,
            workspace,
            git_host,
        })
    }
}
