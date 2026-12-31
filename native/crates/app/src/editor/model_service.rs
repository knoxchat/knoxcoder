//! The closed-model undo cache of modelService.ts (with workbench/services/model's `file` scheme): a model of a
//! file closed with undo or redo elements keeps them, and a model created again for that file with the same
//! text takes them back with its version ids.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use config::configuration::Overrides;
use config::service::Settings;
use serde_json::json;
use sha2::{Digest, Sha256};

use super::edit_stack::UndoService;
use super::{OpenEditor, Position, Replace};
use crate::undo_redo::ResourceEditStackSnapshot;

/// `ModelService.MAX_MEMORY_FOR_CLOSED_FILES_UNDO_STACK`.
const MAX_MEMORY_FOR_CLOSED_FILES_UNDO_STACK: usize = 20 * 1024 * 1024;
/// `DefaultModelSHA1Computer.MAX_MODEL_SIZE`.
const MAX_MODEL_SIZE: usize = 10 * 1024 * 1024;

/// `DisposedModelInfo`.
struct DisposedModel {
    undo_redo: UndoService,
    initial_undo_redo_snapshot: Option<ResourceEditStackSnapshot>,
    version_id: u32,
    alternative_version_id: u32,
    digest: [u8; 32],
    time: Instant,
    heap_size: usize,
}

#[derive(Default)]
pub struct DisposedModels {
    models: HashMap<String, DisposedModel>,
    heap_size: usize,
    /// Read for `files.restoreUndoStack`; without it the stacks are kept.
    pub settings: Option<Arc<Mutex<Settings>>>,
}

impl DisposedModels {
    /// `_onWillDispose`: the model's edit stack elements stay, invalid until it opens again, when its scheme maintains
    /// them (`_schemaShouldMaintainUndoRedoElements`), they fit in the cache and the text is small enough to hash;
    /// otherwise its stack goes back to before its first edit.
    pub fn insert(&mut self, model: OpenEditor) {
        let key = model.document().uri_string();
        let model = model.text_model();
        let mut heap_size = None;
        if self.should_restore_undo_stack() && matches!(model.document.scheme.as_str(), "file" | files::user_data::SCHEME | "fake-fs") {
            let service = model.undo_redo.borrow();
            let (past, future) = service.elements(&key);
            for size in past.into_iter().chain(future).filter_map(|element| element.edit_stack_heap_size(&key)) {
                *heap_size.get_or_insert(0) += size;
            }
        }
        let text = model.document.lines.join(model.document.eol);
        let Some(heap_size) = heap_size.filter(|&size| size <= MAX_MEMORY_FOR_CLOSED_FILES_UNDO_STACK && text.len() <= MAX_MODEL_SIZE) else {
            if let Some(snapshot) = &model.initial_undo_redo_snapshot {
                model.undo_redo.borrow_mut().restore_snapshot(snapshot);
            }
            return;
        };
        self.ensure_heap_size(MAX_MEMORY_FOR_CLOSED_FILES_UNDO_STACK - heap_size);
        model.undo_redo.borrow_mut().set_elements_valid_flag(&key, false, |element| element.is_edit_stack_element_of(&key));
        let disposed = DisposedModel {
            undo_redo: model.undo_redo.clone(),
            initial_undo_redo_snapshot: model.initial_undo_redo_snapshot.clone(),
            version_id: model.version_id,
            alternative_version_id: model.history.alternative_version_id,
            digest: digest(&text),
            time: Instant::now(),
            heap_size,
        };
        self.heap_size += heap_size;
        if let Some(replaced) = self.models.insert(key, disposed) {
            self.heap_size -= replaced.heap_size;
        }
    }

    /// `_createModelData`: a new model of a disposed one's resource makes its elements valid again and takes back its
    /// version ids when the text is the same, else the stack goes back to before the old model's first edit; either
    /// way the disposed entry goes.
    pub fn restore(&mut self, model: &mut OpenEditor) {
        let key = model.document().uri_string();
        let Some(disposed) = self.models.remove(&key) else { return };
        self.heap_size -= disposed.heap_size;
        let text = model.document().lines.join(model.document().eol);
        if text.len() > MAX_MODEL_SIZE || digest(&text) != disposed.digest {
            if let Some(snapshot) = &disposed.initial_undo_redo_snapshot {
                disposed.undo_redo.borrow_mut().restore_snapshot(snapshot);
            }
            return;
        }
        disposed.undo_redo.borrow_mut().set_elements_valid_flag(&key, true, |element| element.is_edit_stack_element_of(&key));
        let mut text_model = model.text_model_mut();
        text_model.version_id = disposed.version_id;
        text_model.history.alternative_version_id = disposed.alternative_version_id;
        text_model.initial_undo_redo_snapshot = disposed.initial_undo_redo_snapshot;
        drop(text_model);
        // textFileEditorModel.ts `updateSavedVersionId` after the model is created: it matches the disk.
        model.mark_saved();
    }

    /// `_shouldRestoreUndoStack`: `files.restoreUndoStack` unless it is not a boolean.
    fn should_restore_undo_stack(&self) -> bool {
        let Some(settings) = &self.settings else { return true };
        settings.lock().unwrap().get_value(Some("files.restoreUndoStack"), &Overrides::default()) != Some(json!(false))
    }

    /// A boolean setting of `resource` that is on unless it is `false`.
    pub fn setting_enabled(&self, key: &str, resource: &Path) -> bool {
        let Some(settings) = &self.settings else { return true };
        settings.lock().unwrap().get_value(Some(key), &Overrides { resource: Some(resource), override_identifier: None }) != Some(json!(false))
    }

    /// `_ensureDisposedModelsHeapSize`: the oldest entries go first.
    fn ensure_heap_size(&mut self, max_heap_size: usize) {
        while self.heap_size > max_heap_size {
            let oldest = self.models.iter().min_by_key(|(_, model)| model.time).map(|(uri, _)| uri.clone()).expect("a heap size above 0 has entries");
            let removed = self.models.remove(&oldest).expect("just found");
            self.heap_size -= removed.heap_size;
            if let Some(snapshot) = &removed.initial_undo_redo_snapshot {
                removed.undo_redo.borrow_mut().restore_snapshot(snapshot);
            }
        }
    }
}

/// `ModelService._computeEdits`: one edit from `old` to `new` lines over the lines between their common prefix
/// and suffix, its text joined with `eol`; `None` when they are equal.
pub fn compute_edits(old: &[String], new: &[String], eol: &str) -> Option<Replace> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if old.len() == new.len() && prefix == old.len() {
        return None;
    }
    let max_suffix = (old.len() - prefix).min(new.len() - prefix);
    let suffix = old[prefix..].iter().rev().zip(new[prefix..].iter().rev()).take(max_suffix).take_while(|(a, b)| a == b).count();
    let chars = |line: &String| line.chars().count();
    if suffix > 0 {
        let mut text = String::new();
        for line in &new[prefix..new.len() - suffix] {
            text.push_str(line);
            text.push_str(eol);
        }
        return Some(Replace::new(Position::new(prefix, 0), Position::new(old.len() - suffix, 0), text));
    }
    if prefix > 0 {
        let text = match new.len() > prefix {
            true => format!("{eol}{}", new[prefix..].join(eol)),
            false => String::new(),
        };
        return Some(Replace::new(Position::new(prefix - 1, chars(&old[prefix - 1])), Position::new(old.len() - 1, chars(&old[old.len() - 1])), text));
    }
    Some(Replace::new(Position::new(0, 0), Position::new(old.len() - 1, chars(&old[old.len() - 1])), new.join(eol)))
}

/// `computeSHA1`; SHA-256 here, the only digest the port links.
fn digest(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes()).into()
}

#[cfg(test)]
mod tests;
