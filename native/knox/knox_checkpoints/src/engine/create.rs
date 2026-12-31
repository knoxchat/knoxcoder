// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Makes checkpoints (`create.ts`).

use super::filter::CaptureFilter;
use super::format::local_now;
use super::index::apply_known;
use super::{Engine, LOG};
use crate::events::Event;
use crate::host::MemoryPin;
use crate::id;
use crate::model::{CaptureMode, Checkpoint, ConversationContext, FileSnapshot, Manifest};
use crate::store::audit::{self, Action};
use crate::store::blobs;
use crate::store::lock::with_store_lock;
use crate::time::Time;
use indexmap::IndexSet;
use knox_util::{clock, js};
use std::collections::HashSet;
use std::sync::PoisonError;

/// Paths that the index keeps of a checkpoint, for searching.
pub const CHANGED_PATHS_LIMIT: usize = 200;

#[derive(Clone, Debug, Default)]
pub struct CreateOptions {
    pub description: Option<String>,
    pub tags: Vec<String>,
    /// Only these files and folders, relative to the workspace or absolute.
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    /// Makes a checkpoint also when nothing changed.
    pub allow_empty: bool,
    pub force_baseline: bool,
    /// There is one checkpoint for a message, and one for a stable id.
    pub message_id: Option<String>,
    pub stable_id: Option<String>,
    pub context: Option<ConversationContext>,
    pub intent: Option<String>,
    /// Records the exact state of these paths too (ORG-181).
    pub landing_paths: Option<Vec<String>>,
    /// Takes only what the agent wrote and what the watcher saw, when the agent wrote something.
    pub ai_files: bool,
    /// Does not delete old checkpoints to make room.
    pub keep_all: bool,
}

/// A checkpoint of an agent session (`AgentCheckpointOptions`).
#[derive(Clone, Debug, Default)]
pub struct AgentOptions {
    pub description: Option<String>,
    pub tags: Vec<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
    pub session_id: Option<String>,
    /// Without it there is one checkpoint for the session.
    pub message_id: Option<String>,
}

fn given(text: Option<String>) -> Option<String> {
    text.filter(|text| !text.is_empty())
}

/// The paths that a checkpoint changed; the old path of a renamed file is not one of them (`changedPathsFromSnapshots`).
pub fn changed_paths(files: &[FileSnapshot]) -> Vec<String> {
    let clean = |path: &str| js::trim(&path.replace('\\', "/")).to_owned();
    let sources: HashSet<String> = files.iter().filter_map(|file| file.renamed_from.as_deref()).map(clean).collect();
    let mut paths = IndexSet::new();
    for file in files {
        let path = clean(&file.relative_path);
        if !path.is_empty() && !(file.is_deleted() && sources.contains(&path)) {
            paths.insert(path);
        }
        if paths.len() == CHANGED_PATHS_LIMIT {
            break;
        }
    }
    paths.into_iter().collect()
}

fn unique_tags(tags: &[String]) -> Option<Vec<String>> {
    let tags: IndexSet<&str> = tags.iter().map(|tag| js::trim(tag)).filter(|tag| !tag.is_empty()).collect();
    (!tags.is_empty()).then(|| tags.into_iter().map(String::from).collect())
}

impl Engine {
    fn has_baseline(&self) -> bool {
        self.state().history.iter().any(|checkpoint| checkpoint.capture_mode == Some(CaptureMode::Baseline) && self.owns(checkpoint))
    }

    /// Files that an agent tool wrote (`trackAIFiles`).
    pub fn track_ai_files(&self, paths: impl IntoIterator<Item = String>) {
        self.ai_files.lock().unwrap_or_else(PoisonError::into_inner).extend(paths);
    }

    pub fn ai_files(&self) -> Vec<String> {
        self.ai_files.lock().unwrap_or_else(PoisonError::into_inner).iter().cloned().collect()
    }

    pub fn clear_ai_files(&self) {
        self.ai_files.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// Makes a checkpoint, and then room for it. `None` when nothing changed. A failure is in the audit log already.
    pub fn create(&self, options: &CreateOptions) -> anyhow::Result<Option<String>> {
        let known_as = |id: &Option<String>, stable: bool| {
            let state = self.state();
            let map = if stable { &state.stable_ids } else { &state.messages };
            map.get(id.as_deref().filter(|id| !id.is_empty())?).cloned()
        };
        if let Some(id) = known_as(&options.message_id, false).or_else(|| known_as(&options.stable_id, true)) {
            LOG.info(format!("Checkpoint {id} exists already"));
            return Ok(Some(id));
        }
        self.try_create(options).inspect_err(|error| {
            LOG.error(format!("Cannot make a checkpoint: {error:#}"));
            self.audit(audit::Event::failure(Action::Create, format!("{error:#}")));
        })
    }

    fn try_create(&self, options: &CreateOptions) -> anyhow::Result<Option<String>> {
        self.prepare_store()?;
        let started = clock::now_ms();
        let mut include = options.include.clone();
        if options.ai_files {
            let written = self.ai_files();
            if !written.is_empty() {
                include.extend(written);
                include.extend(self.watched_changes());
            }
        }
        let filter = CaptureFilter::new(&self.root, &include, &options.exclude);
        let needs_baseline = !self.has_baseline();
        let whole = options.force_baseline && !filter.is_active() || needs_baseline;
        let walk = if whole && filter.include.is_empty() { CaptureMode::Baseline } else { CaptureMode::Delta };
        // With a filter it is never a baseline: files are missing.
        let mode = if filter.is_active() { CaptureMode::Delta } else { walk };
        let known = self.state().known.clone();
        let mut captured = self.capture(walk, &filter, &known)?;
        self.annotate_renames(&mut captured.files, &known)?;
        let landing_files = options.landing_paths.as_ref().map(|paths| self.capture_landing(paths)).transpose()?;

        let context = options.context.as_ref();
        let allow_empty = options.allow_empty
            || context.is_some_and(|context| context.role == "user" || context.allow_empty == Some(true))
            || needs_baseline && !filter.is_active();
        if captured.files.is_empty() && !allow_empty {
            LOG.info("Nothing changed, so there is no new checkpoint");
            return Ok(None);
        }

        let session = self.shared.session();
        let context = options.context.clone().map(|context| {
            let session_id = given(context.session_id).or_else(|| given(session.clone()));
            ConversationContext { session_id, ..context }
        });
        let message_id = options.message_id.clone();
        let described = given(options.description.clone()).unwrap_or_else(|| match given(message_id.clone()) {
            Some(id) => format!("Checkpoint for message {id}"),
            None => format!("Manual checkpoint - {}", local_now()),
        });
        let mut manifest = Manifest {
            info: Checkpoint {
                id: id::new_checkpoint_id(),
                description: described,
                created: self.next_time(started),
                message_id: message_id.clone(),
                stable_id: options.stable_id.clone(),
                workspace_path: Some(self.root.clone()),
                workspace_key: Some(self.key.clone()),
                capture_mode: Some(mode),
                skipped_files: Some(captured.skipped),
                session_id: context.as_ref().and_then(|context| context.session_id.clone()).or_else(|| given(session)),
                intent: given(options.intent.clone()),
                changed_paths: Some(changed_paths(&captured.files)),
                conversation_context: context,
                tags: unique_tags(&options.tags),
                ..Checkpoint::default()
            },
            file_snapshots: captured.files,
            file_inventory: Some(captured.inventory),
            landing_files,
        };
        with_store_lock(&self.store, || {
            self.keep_blobs(&manifest.file_snapshots)?;
            self.add(&mut manifest)
        })??;
        self.state().last_capture = started;

        let id = manifest.info.id.clone();
        self.push_undo(&id);
        self.shared.events.fire(&Event::Created { checkpoint_id: id.clone() });
        self.history_changed();
        let settings = self.settings();
        let count = manifest.file_snapshots.len();
        if count > settings.max_files {
            LOG.warn(format!("Checkpoint {id} has {count} files, more than maxFilesPerCheckpoint ({}); it keeps them all", settings.max_files));
        }
        let stats = manifest.file_stats();
        let counted = audit::Event::success(Action::Create).resource(&id).since(started).count("files", count);
        self.audit(counted.count("renamed", stats.renamed.unwrap_or(0)).count("copied", stats.copied.unwrap_or(0)));
        self.audit_storage();
        if !options.keep_all {
            self.enforce_retention();
        }

        // Automatic checkpoints are too many: a restore of one uses the nearest pin.
        if !message_id.is_some_and(|id| id.starts_with("auto-")) {
            let label = format!("workspace {}: {}", js::truncate(&id, 8), manifest.info.description);
            let files = manifest.info.changed_paths.unwrap_or_default();
            let pin = MemoryPin { checkpoint_id: id.clone(), label, session_id: manifest.info.session_id, files };
            if let Err(error) = self.shared.host.pin_memory(&pin) {
                LOG.debug(format!("Cannot pin the memory of checkpoint {id}: {error:#}"));
            }
        }
        Ok(Some(id))
    }

    /// The history is sorted by time, so two checkpoints never have the same.
    pub(super) fn next_time(&self, now: i64) -> Time {
        let newest = self.state().history.iter().map(|checkpoint| checkpoint.created).max();
        Time(if newest == Some(Time(now)) { now + 1 } else { now })
    }

    /// Saves a checkpoint as the new head of the active line. Without a manifest on the disk there is no trace of it.
    pub fn add(&self, manifest: &mut Manifest) -> anyhow::Result<()> {
        with_store_lock(&self.store, || {
            let before = {
                let mut state = self.state();
                let before = (state.branches.clone(), state.active_branch.clone(), state.detached.clone());
                state.bind(&mut manifest.info, |checkpoint| self.owns(checkpoint));
                before
            };
            if let Err(error) = self.save(manifest) {
                let mut state = self.state();
                (state.branches, state.active_branch, state.detached) = before;
                return Err(error);
            }
            let mut state = self.state();
            let record = manifest.index_record();
            if let Some(message) = given(record.message_id.clone()) {
                state.messages.insert(message, record.id.clone());
            }
            if let Some(stable) = given(record.stable_id.clone()) {
                state.stable_ids.insert(stable, record.id.clone());
            }
            state.history.push(record);
            apply_known(&mut state.known, &manifest.file_snapshots);
            drop(state);
            self.save_index();
            Ok(())
        })?
    }

    /// The size of the store in the audit log, for the dashboard (`recordStorageSnapshot`).
    pub(super) fn audit_storage(&self) {
        match blobs::summarize(&self.store) {
            Ok(blobs) => {
                let event = audit::Event::success(Action::StorageSnapshot).count("totalBytes", self.disk_usage() as usize);
                let event = event.count("checkpointDataBytes", blobs.bytes as usize).count("blobCount", blobs.count);
                self.audit(event.count("checkpointCount", self.state().history.len()));
            }
            Err(error) => LOG.debug(format!("Cannot measure the checkpoint store: {error}")),
        }
    }

    /// The checkpoint of a chat message (`createCheckpointForMessage`).
    pub fn create_for_message(
        &self,
        message_id: &str,
        description: Option<String>,
        stable_id: Option<String>,
        context: Option<ConversationContext>,
        intent: Option<String>,
    ) -> anyhow::Result<Option<String>> {
        self.create(&CreateOptions { description, message_id: Some(message_id.into()), stable_id, context, intent, ..CreateOptions::default() })
    }

    /// The checkpoint of an agent session, which holds what the agent wrote. `session` is the one that runs now.
    pub fn create_for_agent(&self, options: AgentOptions, session: Option<&str>) -> anyhow::Result<Option<String>> {
        let description = given(options.description).unwrap_or_else(|| "AI agent changes".into());
        let session = given(options.session_id).or_else(|| given(session.map(String::from)));
        let context = session.clone().map(|session_id| ConversationContext {
            role: "agent-turn".into(),
            message_content: description.clone(),
            timestamp: clock::now_iso(),
            session_id: Some(session_id),
            allow_empty: Some(true),
            ..ConversationContext::default()
        });
        self.create(&CreateOptions {
            description: Some(description),
            tags: options.tags,
            include: options.include,
            exclude: options.exclude,
            allow_empty: true,
            message_id: options.message_id.or(session).or_else(|| Some(format!("agent-{}", clock::now_ms()))),
            context,
            ai_files: true,
            ..CreateOptions::default()
        })
    }

    /// A checkpoint of what changed since the last one; the first one is a baseline all the same.
    pub fn create_incremental(&self, options: AgentOptions, session: Option<&str>) -> anyhow::Result<Option<String>> {
        let session = given(session.map(String::from));
        let about = session.clone().unwrap_or_else(local_now);
        let description = given(options.description).unwrap_or_else(|| format!("Incremental checkpoint - {about}"));
        let context = session.map(|session_id| ConversationContext {
            role: "agent-turn".into(),
            message_content: description.clone(),
            timestamp: clock::now_iso(),
            session_id: Some(session_id),
            ..ConversationContext::default()
        });
        let tags = std::iter::once("incremental".to_owned()).chain(options.tags).collect();
        let (include, exclude) = (options.include, options.exclude);
        self.create(&CreateOptions { description: Some(description), tags, include, exclude, context, ai_files: true, ..CreateOptions::default() })
    }
}
