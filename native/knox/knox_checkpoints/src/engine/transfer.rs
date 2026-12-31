// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Checkpoints as one file, to keep or to give to somebody (CP-22, CP-27, `bundleTransfer.ts`, `shareBundles.ts`).

use super::branch::{self, by_creation, predecessor};
use super::manifest::LoadError;
use super::replay::fold;
use super::{Engine, LOG};
use crate::model::{Branch, CaptureMode, Checkpoint, FileSnapshot, IdMap, Manifest};
use crate::store::audit::{self, Action, Event, Outcome};
use crate::store::blobs;
use crate::store::bundle::{self, Bundle, BundleBlob, BundleError, BundleProblem};
use crate::store::lock::with_store_lock;
use crate::store::{atomic, hmac, workspace};
use crate::time::Time;
use crate::{TEXTS, id, sandbox};
use anyhow::Context;
use indexmap::{IndexMap, IndexSet};
use knox_types::protocol::host::{AuditRecord, SharedBundle};
use knox_util::{clock, crypto, js};
use serde::Serialize;
use serde_json::{Map, Value, json};
use serde_with::skip_serializing_none;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// The smallest limit for the size of a bundle.
const MIN_FILE_LIMIT: u64 = 10 * 1024 * 1024;

const SHARES_LIMIT: usize = 500;

#[derive(Clone, Debug, Default)]
pub struct ExportOptions {
    /// All when empty.
    pub checkpoint_ids: Vec<String>,
    /// Recipes to put in, only after the user agreed (MC-63).
    pub recipes: Vec<Value>,
}

#[derive(Clone, Debug, Default)]
pub struct ShareOptions {
    /// All when empty.
    pub checkpoint_ids: Vec<String>,
    pub description: Option<String>,
    pub recipes: Vec<Value>,
}

/// Takes the recipes of a bundle and the hashes of its blobs. The blobs are in the store; those that no recipe needs
/// afterwards go with the next garbage collection.
pub type OnRecipes = Arc<dyn Fn(Vec<Value>, &HashSet<String>) -> anyhow::Result<()> + Send + Sync>;

#[derive(Clone, Default)]
pub struct ImportOptions {
    /// Deletes the checkpoints that are there now.
    pub replace: bool,
    /// Gives every checkpoint a new id, not only those whose id is taken.
    pub remap_ids: bool,
    /// Without it, a bundle of another workspace is [`BundleProblem::WorkspaceMismatch`].
    pub allow_workspace_mismatch: bool,
    pub on_recipes: Option<OnRecipes>,
}

fn error(problem: BundleProblem, message: impl Into<String>) -> anyhow::Error {
    BundleError::new(problem, message).into()
}

/// A checkpoint in a bundle, with the keys in the order of 2.x, which left out `intent` and `label`.
#[skip_serializing_none]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Record<'a> {
    id: &'a str,
    description: &'a str,
    created: Time,
    message_id: Option<&'a str>,
    stable_id: Option<&'a str>,
    workspace_path: Option<&'a str>,
    workspace_key: Option<&'a str>,
    capture_mode: Option<CaptureMode>,
    skipped_files: Option<&'a [crate::model::SkippedFile]>,
    schema_version: Option<u32>,
    content_sha256: Option<&'a str>,
    file_inventory: Option<&'a [String]>,
    file_stats: Option<crate::model::FileStats>,
    pinned: Option<bool>,
    tags: Option<&'a [String]>,
    session_id: Option<&'a str>,
    branch_id: Option<&'a str>,
    parent_checkpoint_id: Option<&'a str>,
    parent_checkpoint_ids: Option<&'a [String]>,
    changed_paths: Option<&'a [String]>,
    conversation_context: Option<&'a crate::model::ConversationContext>,
    intent: Option<&'a str>,
    label: Option<&'a str>,
    file_snapshots: &'a [FileSnapshot],
}

fn record(manifest: &Manifest) -> anyhow::Result<Map<String, Value>> {
    let info = &manifest.info;
    let record = Record {
        id: &info.id,
        description: &info.description,
        created: info.created,
        message_id: info.message_id.as_deref(),
        stable_id: info.stable_id.as_deref(),
        workspace_path: info.workspace_path.as_deref(),
        workspace_key: info.workspace_key.as_deref(),
        capture_mode: info.capture_mode,
        skipped_files: info.skipped_files.as_deref(),
        schema_version: info.schema_version,
        content_sha256: info.content_sha256.as_deref(),
        file_inventory: manifest.file_inventory.as_deref(),
        file_stats: info.file_stats,
        pinned: info.pinned,
        tags: info.tags.as_deref(),
        session_id: info.session_id.as_deref(),
        branch_id: info.branch_id.as_deref(),
        parent_checkpoint_id: info.parent_checkpoint_id.as_deref(),
        parent_checkpoint_ids: info.parent_checkpoint_ids.as_deref(),
        changed_paths: info.changed_paths.as_deref(),
        conversation_context: info.conversation_context.as_ref(),
        intent: info.intent.as_deref(),
        label: info.label.as_deref(),
        file_snapshots: &manifest.file_snapshots,
    };
    match serde_json::to_value(record)? {
        Value::Object(record) => Ok(record),
        _ => anyhow::bail!("checkpoint {} is no object", info.id),
    }
}

/// The blobs that the steps of recipes name.
fn recipe_blobs(recipes: &[Value]) -> impl Iterator<Item = &str> {
    let steps = recipes.iter().filter_map(|recipe| recipe["steps"].as_array()).flatten();
    steps.flat_map(|step| ["blobHash", "baseBlobHash"].map(|key| step[key].as_str().unwrap_or_default())).filter(|hash| !hash.is_empty())
}

/// An id becomes a file name, and that of a bundle can be anything.
fn is_file_name(id: &str) -> bool {
    let rest = id.strip_prefix("cp_").unwrap_or_default();
    (1..=100).contains(&rest.len()) && rest.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

impl Engine {
    /// A checkpoint that can be used without those that are not exported with it: 2.x exported only what it changed, so that
    /// most files were missing where it was imported.
    fn whole(&self, id: &str, exported: &IndexSet<String>) -> anyhow::Result<Manifest> {
        let load = |id: &str| {
            self.load(id).map_err(|reason| match reason {
                LoadError::NotFound => error(BundleProblem::Incomplete, format!("Cannot export missing checkpoint {id}")),
                LoadError::Corrupt(reason) => error(BundleProblem::ChecksumMismatch, format!("Cannot export corrupt checkpoint {id}: {reason}")),
            })
        };
        let mut manifest = load(id)?;
        let history = self.history();
        let previous = history.iter().find(|checkpoint| checkpoint.id == id).and_then(|checkpoint| predecessor(&history, checkpoint));
        if previous.is_none_or(|previous| exported.contains(&previous.id)) {
            return Ok(manifest);
        }
        let line = branch::lineage(&history, id).unwrap_or_default();
        let mut files = Vec::new();
        for earlier in line.iter().filter(|earlier| earlier.id != id) {
            match self.load(&earlier.id) {
                // Another window deleted it, and gave its files to the next one.
                Err(LoadError::NotFound) => {}
                _ => files = fold(files, load(&earlier.id)?.file_snapshots),
            }
        }
        manifest.file_snapshots = fold(files, manifest.file_snapshots);
        manifest.info.capture_mode = Some(CaptureMode::Baseline);
        manifest.info.file_stats = None;
        Ok(manifest)
    }

    fn bundle(&self, options: &ExportOptions) -> anyhow::Result<Bundle> {
        let history = self.history();
        let known: HashSet<&str> = history.iter().map(|checkpoint| checkpoint.id.as_str()).collect();
        let ids: IndexSet<String> = if options.checkpoint_ids.is_empty() {
            history.iter().map(|checkpoint| checkpoint.id.clone()).collect()
        } else {
            options.checkpoint_ids.iter().cloned().collect()
        };
        if ids.is_empty() {
            return Err(error(BundleProblem::Incomplete, "No checkpoints to export"));
        }
        let unknown: Vec<&str> = ids.iter().map(String::as_str).filter(|id| !known.contains(id)).collect();
        if !unknown.is_empty() {
            return Err(error(BundleProblem::Incomplete, format!("Cannot export unknown checkpoint(s): {}", unknown.join(", "))));
        }
        let (mut checkpoints, mut hashes) = (Vec::new(), HashSet::new());
        for id in &ids {
            let mut manifest = self.whole(id, &ids)?;
            // 2.x does not read a manifest of schema 1 without the contents, which it left out.
            self.seal(&mut manifest)?;
            hashes.extend(blobs::referenced(&manifest.file_snapshots).map(String::from));
            checkpoints.push(record(&manifest)?);
        }
        hashes.extend(recipe_blobs(&options.recipes).map(String::from));
        let mut hashes: Vec<String> = hashes.into_iter().collect();
        hashes.sort();
        let key = self.read_key()?;
        let blobs = hashes.iter().map(|hash| BundleBlob::encode(&blobs::get(&self.store, hash, key.as_ref())?)).collect::<anyhow::Result<Vec<_>>>()?;
        let (message_checkpoints, stable_id_checkpoints) = {
            let state = self.state();
            let named = |map: &IdMap| map.iter().filter(|(_, id)| ids.contains(*id)).map(|(key, id)| (key.clone(), id.clone())).collect();
            (named(&state.messages), named(&state.stable_ids))
        };
        let bundle = Bundle {
            exported_at: clock::now_iso(),
            workspace_hint: Some(self.root.clone()),
            workspace_key: Some(self.key.clone()),
            checkpoint_ids: ids.into_iter().collect(),
            message_checkpoints,
            stable_id_checkpoints,
            checkpoints,
            blobs,
            recipes: Some(options.recipes.clone()).filter(|recipes| !recipes.is_empty()),
            ..Bundle::default()
        };
        Ok(bundle.seal()?)
    }

    /// Writes checkpoints into a file. Returns how many.
    pub fn export(&self, file: &Path, options: &ExportOptions) -> anyhow::Result<usize> {
        let started = clock::now_ms();
        let write = || {
            // No other window deletes a blob meanwhile.
            let bundle = with_store_lock(&self.store, || self.bundle(options))??;
            atomic::write_out(file, js::stringify_pretty(&bundle)?.as_bytes()).with_context(|| format!("cannot write {}", file.display()))?;
            Ok((bundle.checkpoints.len(), bundle.blobs.len()))
        };
        let written: anyhow::Result<(usize, usize)> = write();
        let event = match &written {
            Ok((checkpoints, blobs)) => Event::success(Action::Export).count("checkpoints", *checkpoints).count("blobs", *blobs),
            Err(error) => Event::failure(Action::Export, format!("{error:#}")),
        };
        self.audit(event.resource(&file.to_string_lossy()).since(started));
        let (count, _) = written?;
        LOG.info(format!("Exported {count} checkpoints to {}", file.display()));
        Ok(count)
    }

    /// Exports checkpoints with the signature of this machine, and remembers it in the audit log.
    pub fn share(&self, file: &Path, options: ShareOptions) -> anyhow::Result<SharedBundle> {
        let started = clock::now_ms();
        let ids: IndexSet<String> = match options.checkpoint_ids {
            ids if ids.is_empty() => self.history().into_iter().map(|checkpoint| checkpoint.id).collect(),
            ids => ids.into_iter().collect(),
        };
        let checkpoint_ids: Vec<String> = ids.into_iter().collect();
        let count = checkpoint_ids.len();
        let given = options.description.as_deref().map(js::trim).filter(|text| !text.is_empty()).map(String::from);
        let description = given.unwrap_or_else(|| format!("Shared {count} checkpoint{}", if count == 1 { "" } else { "s" }));
        let (id, file_path) = (format!("bundle_{}", crypto::uuid()), file.to_string_lossy().into_owned());
        let event = |event: Event| {
            let event = event.resource(&file_path).since(started).detail("bundleId", id.as_str()).detail("description", description.as_str());
            event.detail("checkpointIds", checkpoint_ids.clone()).detail("filePath", file_path.as_str())
        };
        let export = || {
            if let Some(folder) = file.parent() {
                fs::create_dir_all(folder).with_context(|| format!("cannot create {}", folder.display()))?;
            }
            self.export(file, &ExportOptions { checkpoint_ids: checkpoint_ids.clone(), recipes: options.recipes })?;
            hmac::attach(file, &self.shared.hmac_key_file())
        };
        let signature = export().inspect_err(|error| self.audit(event(Event::failure(Action::Share, format!("{error:#}")))))?;
        let shared = event(Event::success(Action::Share)).count("checkpoints", count);
        self.audit(shared.detail("hmacSha256", signature.hmac_sha256.as_str()).detail("hmacKeyId", signature.key_id.as_str()));
        LOG.info(format!("Shared {count} checkpoints to {file_path}"));
        let machine = Some(self.shared.host.machine_id()).filter(|machine| !machine.is_empty()).unwrap_or_else(|| "unknown".into());
        Ok(SharedBundle {
            id,
            description,
            shared_at: clock::now_iso(),
            checkpoint_count: u32::try_from(count)?,
            checkpoint_ids,
            file_path,
            shared_by: machine.clone(),
            machine_id: machine,
            hmac_sha256: Some(signature.hmac_sha256),
            hmac_key_id: Some(signature.key_id),
            exists: true,
        })
    }

    /// The bundles that were shared from this folder, the newest first, also those whose file is gone.
    pub fn shared_bundles(&self) -> anyhow::Result<Vec<SharedBundle>> {
        let mut bundles: IndexMap<String, SharedBundle> = IndexMap::new();
        for event in audit::trail(&self.store, SHARES_LIMIT, Some(Action::Share))?.into_iter().filter(|event| event.outcome == Outcome::Success) {
            let text = |key: &str| event.details.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(String::from);
            let Some(file_path) = text("filePath").or_else(|| event.resource_id.clone()).filter(|path| !path.is_empty()) else { continue };
            let file = Path::new(&file_path);
            let listed = event.details.get("checkpointIds").and_then(Value::as_array).into_iter().flatten();
            let checkpoint_ids: Vec<String> = listed.filter_map(Value::as_str).filter(|id| !id.is_empty()).map(String::from).collect();
            let count = event.counts.get("checkpoints").and_then(Value::as_u64).and_then(|count| u32::try_from(count).ok());
            let id = text("bundleId").unwrap_or_else(|| format!("{}:{file_path}", event.timestamp));
            let name = || file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let bundle = SharedBundle {
                id: id.clone(),
                description: text("description").unwrap_or_else(name),
                shared_at: event.timestamp.clone(),
                checkpoint_count: count.unwrap_or(checkpoint_ids.len() as u32),
                checkpoint_ids,
                exists: file.exists(),
                shared_by: event.user_id.clone(),
                machine_id: event.user_id.clone(),
                hmac_sha256: text("hmacSha256"),
                hmac_key_id: text("hmacKeyId"),
                file_path,
            };
            bundles.entry(id).or_insert(bundle);
        }
        Ok(bundles.into_values().collect())
    }

    /// Reads checkpoints from a file into this folder. Returns how many. The error is a [`BundleError`] when the file is to
    /// blame. The files of the workspace do not change.
    pub fn import(&self, file: &Path, options: &ImportOptions) -> anyhow::Result<usize> {
        let started = clock::now_ms();
        let imported = self.try_import(file, options);
        let event = match &imported {
            Ok(count) => Event::success(Action::Import).count("checkpoints", *count),
            Err(error) => {
                LOG.error(format!("Cannot import checkpoints from {}: {error:#}", file.display()));
                Event::failure(Action::Import, format!("{error:#}"))
            }
        };
        self.audit(event.resource(&file.to_string_lossy()).since(started));
        let count = imported?;
        LOG.info(format!("Imported {count} checkpoints from {}", file.display()));
        self.audit_storage();
        self.history_changed();
        Ok(count)
    }

    fn try_import(&self, file: &Path, options: &ImportOptions) -> anyhow::Result<usize> {
        let quota = self.settings().max_storage_bytes;
        let size = fs::metadata(file).with_context(|| format!("cannot read {}", file.display()))?.len();
        if quota > 0 && size > quota.saturating_mul(3).max(MIN_FILE_LIMIT) {
            return Err(error(BundleProblem::TooLarge, format!("Checkpoint bundle is too large ({size} bytes)")));
        }
        let value = bundle::read(&fs::read(file).with_context(|| format!("cannot read {}", file.display()))?)?;
        let bundle = if value["format"] == bundle::FORMAT { Bundle::verify(value)? } else { legacy(value)? };
        if bundle.hmac_sha256.is_some() {
            hmac::verify(&bundle, hmac::read_key(&self.shared.hmac_key_file())?.as_deref())?;
        }
        let (hint, key) = (bundle.workspace_hint.as_deref(), bundle.workspace_key.as_deref().filter(|key| !key.is_empty()));
        let is_other = match (key, hint) {
            (Some(key), _) => key != self.key,
            (None, Some(hint)) => !workspace::same_folder(hint, &self.root),
            (None, None) => false,
        };
        if is_other && !options.allow_workspace_mismatch {
            return Err(BundleError::workspace_mismatch(hint, key).into());
        }
        let mut manifests = bundle.checkpoints.iter().map(|record| self.manifest(record)).collect::<anyhow::Result<Vec<_>>>()?;
        self.check(&manifests, &bundle)?;

        self.prepare_store()?;
        let count = manifests.len();
        with_store_lock(&self.store, || {
            self.merge_foreign();
            self.check_room(&bundle, options.replace)?;
            let put = self.put_options()?;
            for blob in &bundle.blobs {
                blobs::put(&self.store, &blob.decode()?, &put)?;
            }
            self.take_in(&mut manifests, &bundle, options)?;
            // 2.x collected the garbage first when it replaced the checkpoints, and with it the blobs of the recipes.
            if let (Some(recipes), Some(take)) = (&bundle.recipes, &options.on_recipes) {
                let hashes = bundle.blobs.iter().map(|blob| blob.hash.clone()).collect();
                if let Err(error) = take(recipes.clone(), &hashes) {
                    LOG.warn(format!("The recipes of the bundle were not imported: {error:#}"));
                }
            }
            if options.replace {
                self.collect_garbage();
            }
            anyhow::Ok(())
        })??;
        Ok(count)
    }

    fn manifest(&self, record: &Map<String, Value>) -> anyhow::Result<Manifest> {
        let mut manifest: Manifest = serde_json::from_value(Value::Object(record.clone()))
            .map_err(|reason| error(BundleProblem::InvalidFormat, format!("Cannot read a checkpoint of the bundle: {reason}")))?;
        let info = &mut manifest.info;
        if info.description.is_empty() {
            info.description = "Imported checkpoint".into();
        }
        if info.created == Time::default() {
            info.created = Time::now();
        }
        (info.workspace_path, info.workspace_key) = (Some(self.root.clone()), Some(self.key.clone()));
        // These are of a landing on the other machine, whose blobs are not in the bundle.
        manifest.landing_files = None;
        Ok(manifest)
    }

    /// No path leaves the workspace, and every file has its contents.
    fn check(&self, manifests: &[Manifest], bundle: &Bundle) -> anyhow::Result<()> {
        let paths = |manifest: &Manifest| {
            let files = manifest.file_snapshots.iter().map(|file| file.relative_path.clone());
            let skipped = manifest.info.skipped_files.iter().flatten().map(|file| file.path.clone());
            files.chain(manifest.file_inventory.clone().unwrap_or_default()).chain(skipped).collect::<Vec<_>>()
        };
        let escaping = manifests.iter().filter(|manifest| paths(manifest).iter().any(|path| sandbox::is_unsafe(path))).count();
        if escaping > 0 {
            let message = format!("Imported checkpoint contains paths that escape the workspace ({escaping} checkpoint(s))");
            return Err(error(BundleProblem::PathEscape, message));
        }
        let included: HashSet<&str> = bundle.blobs.iter().map(|blob| blob.hash.as_str()).collect();
        let is_there = |hash: &str| included.contains(hash) || blobs::is_hash(hash) && blobs::exists(&self.store, hash);
        let is_missing = |file: &FileSnapshot| !file.is_deleted() && !file.hash.as_deref().map_or(file.content.is_some(), is_there);
        if manifests.iter().any(|manifest| manifest.file_snapshots.iter().any(is_missing)) {
            return Err(error(BundleProblem::Incomplete, "Legacy bundle is missing file contents; re-export from a current Knox build"));
        }
        Ok(())
    }

    fn check_room(&self, bundle: &Bundle, replace: bool) -> anyhow::Result<()> {
        let limit = self.settings().max_storage_bytes;
        let bytes = |blob: &&BundleBlob| u64::try_from(blob.size).unwrap_or(0);
        let new: u64 = if replace {
            bundle.blob_bytes()
        } else {
            bundle.blobs.iter().filter(|blob| !blobs::exists(&self.store, &blob.hash)).map(|blob| bytes(&blob)).sum()
        };
        let used = if replace || new > limit { new } else { self.disk_usage() + new };
        if limit > 0 && used > limit {
            let message = TEXTS.t_with("checkpoint.error.quotaExceeded", &[("used", &used), ("limit", &limit)]);
            return Err(error(BundleProblem::TooLarge, message));
        }
        Ok(())
    }

    /// Saves the checkpoints as lines of their own. 2.x mixed them into the current line, where a checkpoint without a parent
    /// also got the changes of older ones that have nothing to do with it.
    fn take_in(&self, manifests: &mut [Manifest], bundle: &Bundle, options: &ImportOptions) -> anyhow::Result<()> {
        let before = self.history();
        let is_first = options.replace || before.is_empty();
        let mut taken: HashSet<String> =
            if options.replace { HashSet::new() } else { self.manifest_ids()?.into_iter().chain(before.iter().map(|own| own.id.clone())).collect() };
        manifests.sort_by(|a, b| by_creation(&a.info, &b.info));

        let mut ids: HashMap<String, String> = HashMap::new();
        for manifest in manifests.iter_mut() {
            let old = &manifest.info.id;
            let is_usable = !options.remap_ids && is_file_name(old) && !taken.contains(old);
            let new = if is_usable { old.clone() } else { id::new_checkpoint_id() };
            taken.insert(new.clone());
            ids.insert(std::mem::replace(&mut manifest.info.id, new.clone()), new);
        }
        let has_new_ids = ids.iter().any(|(old, new)| old != new);
        // Checkpoints from before branches have no parent: the one before them is it.
        let mut previous: Option<String> = None;
        let mut lines: IndexMap<Option<String>, String> = IndexMap::new();
        let branches: HashSet<String> = if options.replace { HashSet::new() } else { self.state().branches.iter().map(|branch| branch.id.clone()).collect() };
        for Manifest { info, .. } in manifests.iter_mut() {
            let new_id = |id: &String| ids.get(id).unwrap_or(id).clone();
            // 2.x left the ids of the bundle here, and so the parent of another checkpoint, or of none.
            info.parent_checkpoint_id = info.parent_checkpoint_id.as_ref().filter(|id| !id.is_empty()).map(new_id);
            info.parent_checkpoint_ids = info.parent_checkpoint_ids.as_ref().map(|parents| parents.iter().map(new_id).collect());
            if info.parent_checkpoint_id.is_none() && !is_first {
                // An id of no checkpoint ends the line here.
                info.parent_checkpoint_id = Some(previous.replace(info.id.clone()).unwrap_or_else(id::new_checkpoint_id));
            }
            let line = lines.entry(info.branch_id.clone().filter(|id| !id.is_empty())).or_insert_with_key(|old| match old {
                Some(old) if !has_new_ids && !branches.contains(old) => old.clone(),
                _ => id::new_branch_id(),
            });
            info.branch_id = Some(line.clone());
        }

        if options.replace {
            for own in before.iter().filter(|own| !taken.contains(&own.id)) {
                if let Some(reason) = self.needed_by(&own.id) {
                    anyhow::bail!("Checkpoint {} {reason}", own.id);
                }
            }
        }
        for manifest in manifests.iter_mut() {
            self.save(manifest)?;
        }
        let records: Vec<Checkpoint> = manifests.iter().map(Manifest::index_record).collect();
        {
            let mut state = self.state();
            if options.replace {
                let old: HashSet<String> = before.iter().map(|own| own.id.clone()).collect();
                state.history.retain(|own| !old.contains(&own.id));
                let branches = std::mem::take(&mut state.branches);
                state.removed.extend(old.into_iter().chain(branches.into_iter().map(|branch| branch.id)));
                (state.messages, state.stable_ids, state.active_branch, state.detached) = (IdMap::new(), IdMap::new(), None, None);
            } else if !is_first {
                // Else an imported line would become the default one of a store from before branches.
                state.ensure_default("", |own| self.owns(own));
            }
            for (at, branch) in branch::from_history(&records).into_iter().enumerate() {
                let names: HashSet<&str> = state.branches.iter().map(|branch| branch.name.as_str()).collect();
                let mut free =
                    (1..).map(|n| if n == 1 { "imported".into() } else { format!("imported-{n}") }).filter(|name: &String| !names.contains(name.as_str()));
                let name = if at == 0 && is_first { branch::MAIN.into() } else { free.next().unwrap_or_default() };
                state.removed.remove(&branch.id);
                state.branches.push(Branch { name, ..branch });
            }
            if is_first {
                state.active_branch = branch::default_branch(&state.branches).map(|branch| branch.id.clone());
                state.detached = None;
            }
            for record in records {
                state.removed.remove(&record.id);
                state.history.push(record);
            }
            state.history.sort_by_key(|checkpoint| checkpoint.created);
            // What is here already keeps its messages: 2.x led them to the imported checkpoint.
            let state = &mut *state;
            for (own, imported) in [(&mut state.messages, &bundle.message_checkpoints), (&mut state.stable_ids, &bundle.stable_id_checkpoints)] {
                for (key, old) in imported {
                    if let Some(new) = ids.get(old) {
                        own.entry(key.clone()).or_insert_with(|| new.clone());
                    }
                }
            }
        }
        self.save_index();
        for own in before.iter().filter(|own| options.replace && !taken.contains(&own.id)) {
            self.delete_manifest(&own.id)?;
        }
        if is_first {
            // The files of the workspace can be others than those of the new head, however old they are.
            self.rebuild_known();
            self.state().last_capture = 0;
            self.forget_scan();
        }
        Ok(())
    }
}

/// An export from before there were bundles: `{workspace, checkpoints, messageCheckpoints}` with the contents in it.
fn legacy(value: Value) -> Result<Bundle, BundleError> {
    let invalid = || BundleError::new(BundleProblem::InvalidFormat, "Invalid backup file format");
    let Value::Object(value) = value else { return Err(invalid()) };
    let checkpoints: Vec<Map<String, Value>> =
        value.get("checkpoints").and_then(Value::as_array).ok_or_else(invalid)?.iter().filter_map(Value::as_object).cloned().collect();
    if checkpoints.is_empty() {
        return Err(invalid());
    }
    let messages = value.get("messageCheckpoints").and_then(Value::as_object).into_iter().flatten();
    Ok(Bundle {
        workspace_hint: value.get("workspace").and_then(Value::as_str).map(String::from),
        message_checkpoints: messages.filter_map(|(key, id)| Some((key.clone(), id.as_str()?.to_owned()))).collect(),
        checkpoints,
        ..Bundle::default()
    })
}

/// An event of the audit log as the page of shared bundles shows it (`auditEventToPanelRecord`).
pub fn panel_record(event: &Event, index: usize) -> anyhow::Result<AuditRecord> {
    let text = |value: Value| value.as_str().unwrap_or_default().to_owned();
    let action = text(serde_json::to_value(event.action)?);
    let resource_id = event.resource_id.clone().unwrap_or_default();
    let mut details = event.details.clone();
    details.extend(event.error.iter().map(|error| ("error".to_owned(), json!(error))));
    Ok(AuditRecord {
        id: format!("{}:{action}:{resource_id}:{index}", event.timestamp),
        timestamp: event.timestamp.clone(),
        user_id: event.user_id.clone(),
        machine_id: event.user_id.clone(),
        action,
        resource_type: if matches!(event.action, Action::Share | Action::Export | Action::Import) { "checkpoint_bundle" } else { "checkpoint" }.into(),
        resource_id,
        outcome: if event.outcome == Outcome::Success { "Success" } else { "Failure" }.into(),
        details: js::stringify(&details)?,
    })
}
