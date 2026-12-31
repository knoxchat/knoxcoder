// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checkpoints as files: patches, exports and shared bundles with their dialogs (`shareCommands.ts` and the export half of
//! `graphMessages.ts`).

use super::pages::{Pages, small, text};
use crate::TEXTS;
use crate::engine::LOG;
use crate::engine::list::is_listable;
use crate::engine::transfer::{ExportOptions, ImportOptions, ShareOptions, panel_record};
use crate::host::{Choice, Level, Question};
use crate::store::bundle::{BundleError, BundleProblem};
use crate::time::Time;
use knox_types::protocol::SuccessMessage;
use knox_types::protocol::host::*;
use knox_util::js;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How many lines of the audit log the panel of shared bundles shows.
const AUDIT_LINES: usize = 100;

impl Pages<'_> {
    fn notify(&self, level: Level, text: &str) {
        self.0.shared.host.notify(level, text);
    }

    fn nothing_exported(&self) -> Exported {
        Exported { cancelled: Some(true), ..Exported::default() }
    }

    /// Saves the changes of a checkpoint as a patch where the user wants it.
    pub async fn export_patch(&self, id: &str) -> Exported {
        let failed = |error: String| {
            self.notify(Level::Error, &TEXTS.t_with("checkpoint.patch.failed", &[("error", &error)]));
            Exported { message: Some(error), ..Exported::default() }
        };
        let patch = match self.0.read_at(id, crate::engine::Engine::export_patch).await {
            Ok(exported) if exported.success => exported.patch.unwrap_or_default(),
            Ok(exported) => return failed(exported.message.unwrap_or_else(|| "unknown error".into())),
            Err(error) => return failed(text(&error)),
        };
        let name = format!("knox-checkpoint-{}.patch", js::truncate(id, 12));
        let Some(file) = self.0.shared.host.save_file(&name, &TEXTS.t("checkpoint.patch.filter"), &["patch", "diff"]).await else {
            return self.nothing_exported();
        };
        if let Err(error) = tokio::fs::write(&file, patch).await {
            return failed(error.to_string());
        }
        self.notify(Level::Info, &TEXTS.t_with("checkpoint.patch.exported", &[("id", &js::truncate(id, 11))]));
        Exported { success: true, path: Some(file.to_string_lossy().into_owned()), ..Exported::default() }
    }

    async fn choose_bundle(&self, name: &str) -> Option<PathBuf> {
        self.0.shared.host.save_file(name, &TEXTS.t("checkpoint.graph.bundleFilter"), &["json"]).await
    }

    /// Saves a checkpoint as a bundle where the user wants it.
    pub async fn export(&self, id: &str) -> Exported {
        let Some(file) = self.choose_bundle(&format!("knox-checkpoint-{}.knoxcp.json", js::truncate(id, 12))).await else {
            return self.nothing_exported();
        };
        let target = file.clone();
        let options = ExportOptions { checkpoint_ids: vec![id.into()], ..ExportOptions::default() };
        match self.0.change_at(id, "export", move |engine, _| engine.export(&target, &options)).await {
            Ok(_) => Exported { success: true, path: Some(file.to_string_lossy().into_owned()), ..Exported::default() },
            Err(error) => {
                LOG.error(format!("Cannot export {id}: {error:#}"));
                self.notify(Level::Error, &TEXTS.t_with("checkpoint.failedExport", &[("error", &text(&error))]));
                Exported { message: Some(text(&error)), ..Exported::default() }
            }
        }
    }

    /// Asks for what is missing. `None` when the user called it off.
    async fn ask_what_to_share(&self, request: ShareCheckpoints) -> Option<(PathBuf, ShareOptions)> {
        let host = &self.0.shared.host;
        let mut listed = self.history();
        listed.retain(is_listable);
        if listed.is_empty() {
            self.notify(Level::Info, &TEXTS.t("checkpoint.noCheckpoints"));
            return None;
        }
        let mut checkpoint_ids: Vec<String> = request.checkpoint_ids.unwrap_or_default().into_iter().filter(|id| !js::trim(id).is_empty()).collect();
        if checkpoint_ids.is_empty() {
            let row = |checkpoint: &crate::model::Checkpoint| Choice {
                label: format!("$(export) {}", checkpoint.description),
                description: checkpoint.created.to_string(),
                detail: checkpoint.id.clone(),
            };
            let all: Vec<usize> = (0..listed.len()).collect();
            let chosen = host.choose_many(&TEXTS.t("checkpoint.share.selectCheckpoints"), listed.iter().map(row).collect(), &all).await?;
            checkpoint_ids = chosen.into_iter().filter_map(|index| Some(listed.get(index)?.id.clone())).collect();
            if checkpoint_ids.is_empty() {
                return None;
            }
        }
        let described = TEXTS.t_with("checkpoint.share.defaultDescription", &[("count", &checkpoint_ids.len())]);
        let description = match request.description.filter(|text| !text.is_empty()) {
            Some(text) => text,
            None => host.input(&TEXTS.t("checkpoint.share.enterDescription"), &TEXTS.t("checkpoint.share.descPlaceholder"), &described).await?,
        };
        let description = Some(js::trim(&description)).filter(|text| !text.is_empty()).map_or(described, String::from);
        let file = match request.file_path.filter(|path| !path.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => self.choose_bundle(&format!("knox-share-{}.knoxcp.json", js::truncate(&Time::now().to_string(), 10))).await?,
        };
        // MC-63: recipes leave the machine only when the user says yes, every time.
        let mut recipes = host.shareable_recipes().await;
        if !recipes.is_empty() {
            let question = Question {
                text: TEXTS.t_with("checkpoint.share.includeRecipes", &[("count", &recipes.len())]),
                modal: true,
                buttons: ["checkpoint.share.includeRecipesYes", "checkpoint.share.includeRecipesNo"].map(|key| TEXTS.t(key)).into(),
            };
            if host.ask(question).await? != 0 {
                recipes.clear();
            }
        }
        Some((file, ShareOptions { checkpoint_ids, description: Some(description), recipes }))
    }

    /// Saves checkpoints as a signed bundle for somebody else.
    pub async fn share(&self, request: ShareCheckpoints) -> SharedResult {
        self.0.ready().await;
        let host = &self.0.shared.host;
        if !self.0.is_ready() {
            self.notify(Level::Error, &TEXTS.t("checkpoint.systemNotInit"));
            return SharedResult { cancelled: Some(true), ..SharedResult::default() };
        }
        let Some((file, options)) = self.ask_what_to_share(request).await else {
            return SharedResult { cancelled: Some(true), ..SharedResult::default() };
        };
        let target = file.clone();
        let bundle = match self.0.change_active("export", move |engine| engine.share(&target, options)).await {
            Ok(bundle) => bundle,
            Err(error) => return SharedResult { message: Some(text(&error)), ..SharedResult::default() },
        };
        let shared = Question {
            text: TEXTS.t_with("checkpoint.share.success", &[("path", &bundle.file_path), ("count", &bundle.checkpoint_count)]),
            modal: false,
            buttons: ["checkpoint.openFile", "checkpoint.showInExplorer"].map(|key| TEXTS.t(key)).into(),
        };
        // The page lists the bundle now. In 2.x it waited until somebody closed the notice, which hides after a while.
        let host = Arc::clone(host);
        tokio::spawn(async move {
            match host.ask(shared).await {
                Some(0) => host.open_file(&file),
                Some(_) => host.reveal(&file),
                None => {}
            }
        });
        SharedResult { success: true, bundle: Some(bundle), ..SharedResult::default() }
    }

    /// Imports a bundle; the user is asked before one of another workspace.
    pub async fn import(&self, request: ImportSharedBundle) -> ImportedBundle {
        let host = &self.0.shared.host;
        let file = PathBuf::from(&request.file_path);
        let mut options = ImportOptions {
            replace: request.merge == Some(false),
            remap_ids: request.remap_ids == Some(true),
            on_recipes: host.import_recipes(),
            ..ImportOptions::default()
        };
        loop {
            let (source, with) = (file.clone(), options.clone());
            let error = match self.0.change_active("import", move |engine| engine.import(&source, &with)).await {
                Ok(count) => return ImportedBundle { success: true, imported_count: Some(small(count)), ..ImportedBundle::default() },
                Err(error) => error,
            };
            let other = error.downcast_ref::<BundleError>().filter(|error| error.problem == BundleProblem::WorkspaceMismatch);
            let Some(other) = other.filter(|_| !options.allow_workspace_mismatch) else {
                return ImportedBundle { message: Some(text(&error)), ..ImportedBundle::default() };
            };
            let workspace = other.workspace.clone().unwrap_or_else(|| TEXTS.t("checkpoint.importUnknownWorkspace"));
            let question = Question {
                text: TEXTS.t_with("checkpoint.importWrongWorkspaceConfirm", &[("workspace", &workspace)]),
                modal: true,
                buttons: vec![TEXTS.t("checkpoint.importWrongWorkspaceAction")],
            };
            if host.ask(question).await != Some(0) {
                return ImportedBundle { cancelled: Some(true), message: Some(text(&error)), ..ImportedBundle::default() };
            }
            options.allow_workspace_mismatch = true;
        }
    }

    pub fn reveal_bundle(&self, file: &str) -> SuccessMessage {
        let success = Path::new(file).exists();
        if success {
            self.0.shared.host.reveal(Path::new(file));
        } else {
            self.notify(Level::Warning, &TEXTS.t_with("checkpoint.share.fileMissing", &[("path", &file)]));
        }
        SuccessMessage { success, message: None }
    }

    /// The shared bundles and the last lines of the audit log.
    pub async fn shared_bundles(&self, limit: Option<usize>) -> SharedBundles {
        let limit = limit.unwrap_or(AUDIT_LINES);
        let read = move |engine: &crate::engine::Engine| {
            let events = crate::store::audit::trail(&engine.store, limit, None)?;
            let records = events.iter().enumerate().map(|(index, event)| panel_record(event, index)).collect::<anyhow::Result<Vec<_>>>()?;
            Ok((engine.shared_bundles()?, records))
        };
        match self.0.read_active(read).await {
            Ok((bundles, audit_records)) => SharedBundles { success: true, bundles, audit_records },
            Err(error) => {
                LOG.error(format!("Cannot list the shared bundles: {error:#}"));
                SharedBundles::default()
            }
        }
    }
}
