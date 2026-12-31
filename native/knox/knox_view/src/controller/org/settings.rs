// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Settings, Department (`gui/controller/orgSettings.ts`, ORG-170). `knoxchat.org.*` goes through the host, org.yaml and the
//! roles through the core, which refuses an edit that would leave no valid Department.

use std::future::Future;
use std::sync::Arc;

use anyhow::Result;
use futures::FutureExt;
use knox_types::protocol::core::*;
use knox_types::protocol::org::{OrgCeoAction, OrgConfigOp, OrgHostSettings};
use knox_types::protocol::turn::{OrgSettingsGet, OrgSettingsSet};
use knox_util::{clock, js};
use serde_json::json;
use tokio::sync::oneshot;

use super::{Controller, LOG, REFUSED, message};
use crate::org::board::Board;
use crate::org::settings::{Action, Command, ConfigError, Edit, Field, Item, OrgSettings, Rows};
use crate::text::Text;

#[derive(Default)]
pub(in crate::controller) struct Work {
    /// Ends with the last edit of org.yaml that was asked for.
    last_edit: Option<oneshot::Receiver<()>>,
}

fn known<T>(answer: Result<T>, what: &str) -> Option<T> {
    answer.inspect_err(|error| LOG.warn(format!("The Department's {what} could not be loaded: {error:#}"))).ok()
}

fn refusal(error: Option<String>, field: Option<Field>) -> Option<ConfigError> {
    Some(ConfigError { field, message: error.unwrap_or_else(|| REFUSED.into()).into() })
}

fn patched(mut host: OrgHostSettings, patch: &OrgSettingsSet) -> OrgHostSettings {
    let OrgSettingsSet { enabled, preset, git_hosted, recipe_replay, verify_command } = patch.clone();
    host.enabled = enabled.unwrap_or(host.enabled);
    host.preset = preset.unwrap_or(host.preset);
    host.git_hosted = git_hosted.unwrap_or(host.git_hosted);
    host.recipe_replay = recipe_replay.unwrap_or(host.recipe_replay);
    host.verify_command = verify_command.unwrap_or(host.verify_command);
    host
}

impl Controller {
    fn change_org_settings<T>(&self, change: impl FnOnce(&mut OrgSettings) -> T) -> T {
        self.store.update(|state| change(&mut state.org.settings))
    }

    /// Loads all that the page shows. A part that fails leaves what was known of it.
    pub async fn load_org_settings(&self) {
        self.change_org_settings(|settings| settings.is_loading = true);
        let (host, config, board, insights) =
            tokio::join!(self.ask(OrgSettingsGet {}), self.ask(OrgConfig {}), self.ask(OrgBoard {}), self.ask(OrgInsightsGet {}));
        let (host, config) = (known(host, "settings"), known(config, "org.yaml"));
        let (board, insights) = (known(board, "board").map(Board::from), known(insights, "roadmap").flatten());
        self.store.update(|state| {
            if let Some(board) = board {
                state.org.set_board(board);
            }
            let settings = &mut state.org.settings;
            settings.is_loading = false;
            settings.host = host.or(settings.host.take());
            settings.config = config.map(Arc::new).or(settings.config.take());
            settings.insights = insights.map(Arc::new).or(settings.insights.take());
            if settings.config.is_none() {
                settings.error = Some(ConfigError { field: None, message: Text::key("orgSetLoadFailed") });
            }
        });
    }

    /// The Department's store changed, which happens every few seconds while it works. Only a change that shows is drawn.
    pub(super) async fn refresh_org_settings(&self) {
        let (host, board) = tokio::join!(self.ask(OrgSettingsGet {}), self.ask(OrgBoard {}));
        let (Some(host), Some(board)) = (known(host, "settings"), known(board, "board").map(Board::from)) else { return };
        if self.store.read(|state| state.org.settings.host.as_ref() != Some(&host)) {
            return self.load_org_settings().await;
        }
        self.store.update_if(|state| {
            let is_new = state.org.board.as_ref().is_none_or(|shown| shown.summary() != board.summary());
            if is_new {
                state.org.set_board(board);
            }
            is_new
        });
    }

    /// Shows the change at once, and takes it back when the host refuses it.
    fn set_org_host_settings(self: &Arc<Self>, patch: OrgSettingsSet) -> impl Future<Output = bool> + Send + use<> {
        let before = self.change_org_settings(|settings| {
            let before = settings.host.clone();
            settings.host = before.clone().map(|host| patched(host, &patch));
            settings.error = None;
            before
        });
        let (this, answer) = (self.clone(), self.ask(patch));
        async move {
            match answer.await {
                Ok(host) => {
                    this.change_org_settings(|settings| settings.host = Some(host));
                    this.load_org_settings().await;
                    true
                }
                Err(error) => {
                    this.change_org_settings(|settings| (settings.host, settings.error) = (before, refusal(Some(message(&error)), None)));
                    false
                }
            }
        }
    }

    /// Edits of org.yaml run one after another in the order of these calls, each on the text that the one before it left.
    fn edit_org_config(self: &Arc<Self>, ops: Vec<OrgConfigOp>, field: Option<Field>) -> impl Future<Output = bool> + Send + use<> {
        let (running, ended) = oneshot::channel();
        let previous = self.work().org.last_edit.replace(ended);
        let this = self.clone();
        async move {
            // Dropped at the end, however this one ends, and then the next one starts.
            let _running: oneshot::Sender<()> = running;
            if let Some(previous) = previous {
                _ = previous.await;
            }
            let hash = this.store.read(|state| state.org.settings.config.as_ref().map(|config| config.file.hash.clone()));
            let Some(hash) = hash else { return false };
            let (config, error) = match this.ask(OrgConfigSet { hash, ops }).await {
                Ok(result) => (result.config, if result.ok { None } else { refusal(result.error, field) }),
                Err(error) => (None, refusal(Some(message(&error)), field)),
            };
            let is_done = error.is_none();
            this.change_org_settings(|settings| settings.show(config, error));
            is_done
        }
    }

    /// Saves an edit in the order of these calls. `then` hears whether it was accepted.
    fn save_org_edit(self: &Arc<Self>, edit: Option<Edit>, field: Field, then: impl FnOnce(&mut OrgSettings, bool) + Send + 'static) {
        let saving = match edit {
            Some(Edit::Host(patch)) => self.set_org_host_settings(patch).boxed(),
            Some(Edit::Config(ops)) => self.edit_org_config(ops, Some(field)).boxed(),
            None => return,
        };
        self.run(|this| async move {
            let is_saved = saving.await;
            this.change_org_settings(|settings| then(settings, is_saved));
        });
    }

    /// The text of a field, which is not saved yet.
    pub fn type_org_setting(&self, field: Field, text: &str) {
        self.change_org_settings(|settings| _ = settings.drafts.insert(field, text.into()));
    }

    /// A text field lost the keyboard: saves it. Text for a new entry or a new row stays as it is.
    pub fn leave_org_setting(self: &Arc<Self>, field: Field) {
        if let Some((text, edit)) = self.change_org_settings(|settings| settings.commit(field)) {
            self.save_org_edit(Some(edit), field, move |settings, is_saved| settings.committed(field, &text, is_saved));
        }
    }

    /// Enter in a text field, or the button beside it: saves it, or adds the entry or the row.
    pub fn enter_org_setting(self: &Arc<Self>, field: Field) {
        match field {
            Field::NewTeam(_) => self.press_org_setting(Action::Add(Rows::Teams)),
            Field::NewSeat(_) => self.press_org_setting(Action::Add(Rows::Seats)),
            _ if field.is_list() => {
                let (text, edit) = self.store.read(|state| (state.org.settings.text(field), state.org.settings.add_draft(field)));
                self.save_org_edit(edit, field, move |settings, is_saved| settings.committed(field, js::trim(&text), is_saved));
            }
            _ => self.leave_org_setting(field),
        }
    }

    pub fn toggle_org_setting(self: &Arc<Self>, field: Field) {
        let edit = self.store.read(|state| state.org.settings.toggle(field));
        self.save_org_edit(edit, field, |_, _| {});
    }

    /// Another choice in a menu. For the models of a tier, one more model.
    pub fn choose_org_setting(self: &Arc<Self>, field: Field, value: &str) {
        let edit = self.change_org_settings(|settings| settings.choose(field, value));
        self.save_org_edit(edit, field, |_, _| {});
    }

    pub fn remove_org_entry(self: &Arc<Self>, field: Field, index: usize) {
        self.save_org_edit(Some(field.without(index)), field, |_, _| {});
    }

    pub fn toggle_org_item(&self, item: &Item) {
        self.change_org_settings(|settings| {
            if !settings.open.remove(item) {
                settings.open.insert(item.clone());
            }
        });
    }

    /// A button of the page. Those that remove rows do so with their second click.
    pub fn press_org_setting(self: &Arc<Self>, action: Action) {
        if matches!(action, Action::Reset(_) | Action::Remove(..)) && !self.change_org_settings(|settings| settings.confirms(&action)) {
            return;
        }
        let act = |action| _ = self.run(|this| async move { _ = this.run_org_action(action).await });
        match action {
            Action::Run(command) => self.run_org_command(command),
            Action::Pause => act(OrgCeoAction::Pause { epic_id: None }),
            Action::Resume => act(OrgCeoAction::Resume { epic_id: None }),
            Action::ExportAudit => _ = self.run(|this| async move { this.export_org_audit().await }),
            Action::UnpinPreset => self.save_org_edit(Some(Edit::Config(vec![OrgConfigOp::Unset { path: vec![json!("preset")] }])), Field::Preset, |_, _| {}),
            Action::Reset(rows) => self.save_org_edit(Some(rows.reset()), Field::Rows(rows), |_, _| {}),
            Action::Remove(rows, index) => self.save_org_edit(Some(Field::Rows(rows).without(index)), Field::Rows(rows), move |settings, is_saved| {
                if is_saved {
                    settings.removed_row(rows);
                }
            }),
            Action::Add(rows) => {
                let edit = self.store.read(|state| state.org.settings.add_row(rows));
                self.save_org_edit(edit, Field::Rows(rows), move |settings, is_saved| {
                    if is_saved {
                        settings.added_row(rows);
                    }
                });
            }
            Action::OpenFile(uri) => _ = self.run(|this| async move { this.open_org_file(&uri).await }),
            Action::CustomizeRole(name) => _ = self.run(|this| async move { this.customize_org_role(name).await }),
            Action::CreateFile => {
                // An edit without a change writes the file.
                let creating = self.edit_org_config(Vec::new(), None);
                self.run(|this| async move {
                    let uri = this.store.read(|state| state.org.settings.config.as_ref().and_then(|config| config.file.uri.clone()));
                    if let (true, Some(uri)) = (creating.await, uri) {
                        this.open_org_file(&uri).await;
                    }
                });
            }
            Action::Refresh => _ = self.run(|this| async move { this.load_org_settings().await }),
        }
    }

    async fn open_org_file(&self, uri: &str) {
        if let Err(error) = self.host.ide().open_file(uri).await {
            LOG.warn(format!("{uri} could not be opened: {error:#}"));
        }
    }

    /// Copies a role into the workspace, where it can be edited, and opens it.
    async fn customize_org_role(&self, name: String) {
        let (config, error, uri) = match self.ask(OrgCharterCustomize { name }).await {
            Ok(result) => (result.config, if result.ok { None } else { refusal(result.error, None) }, result.uri),
            Err(error) => (None, refusal(Some(message(&error)), None), None),
        };
        self.change_org_settings(|settings| settings.show(config, error));
        if let Some(uri) = uri.filter(|uri| !uri.is_empty()) {
            self.open_org_file(&uri).await;
        }
    }

    fn run_org_command(self: &Arc<Self>, command: Command) {
        self.run(|this| async move {
            if let Err(error) = this.host.execute_command(command.id(), Vec::new()).await {
                this.change_org_settings(|settings| settings.error = refusal(Some(message(&error)), None));
            }
            this.load_org_settings().await;
        });
    }

    async fn export_org_audit(&self) {
        let from = self.store.read(|state| state.org.settings.audit_from(clock::now_ms()));
        let exported = match self.ask(OrgAuditExport { from, to: None }).await {
            Ok(exported) => exported,
            Err(error) => Err(message(&error)),
        };
        self.change_org_settings(|settings| {
            (settings.notice, settings.error) = match exported {
                Ok(exported) => (Some(Text::with("orgSetAuditDone", &[("count", &exported.events), ("path", &exported.path)])), None),
                Err(error) => (None, refusal(Some(error), None)),
            };
        });
    }
}
