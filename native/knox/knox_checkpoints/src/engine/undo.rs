// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Steps back and forth through the checkpoints of a workspace (the undo stack of `AutoCheckpointSystem.ts`, T4).
//!
//! The stack is a file of the store, so that it outlives a reload. It is read for every step: windows share it.

use super::create::CreateOptions;
use super::restore::RestoreOptions;
use super::{Engine, LOG};
use crate::settings::AutoSettings;
use crate::store::durable::{self, UndoStack};
use crate::store::lock::with_store_lock;
use anyhow::{Context, bail};
use knox_util::clock;

/// A step that was made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The checkpoint that the workspace is as now.
    pub checkpoint_id: String,
    pub restored: Vec<String>,
    pub removed: Vec<String>,
}

impl UndoStack {
    fn current(&self) -> Option<usize> {
        usize::try_from(self.current_index).ok()
    }

    pub fn can_undo(&self) -> bool {
        self.current_index > 0
    }

    pub fn can_redo(&self) -> bool {
        self.next().is_some()
    }

    fn next(&self) -> Option<usize> {
        let next = self.current().map_or(0, |current| current + 1);
        (next < self.stack.len()).then_some(next)
    }

    /// A new checkpoint is the current one, and what was undone is gone.
    fn push(&mut self, id: &str) {
        self.stack.truncate(self.current().map_or(0, |current| current + 1));
        self.stack.push(id.into());
        let surplus = self.stack.len().saturating_sub(self.max_size);
        self.stack.drain(..surplus);
        self.current_index = self.stack.len() as i64 - 1;
    }

    /// Forgets checkpoints that were deleted; 2.x stopped at them with an error.
    fn retain(&mut self, exists: impl Fn(&String) -> bool) {
        let before = self.current().map_or(0, |current| self.stack.iter().take(current + 1).filter(|id| exists(id)).count());
        self.stack.retain(exists);
        self.current_index = before as i64 - 1;
    }
}

impl Engine {
    pub fn undo_stack(&self) -> UndoStack {
        let max_size = AutoSettings::read(&*self.shared.host).max_undo_stack.max(1);
        let mut steps = durable::load_undo_stack(&self.store).unwrap_or(UndoStack { current_index: -1, stack: Vec::new(), max_size });
        steps.max_size = max_size;
        let state = self.state();
        steps.retain(|id| state.find(id).is_some());
        steps
    }

    fn save_undo_stack(&self, steps: &UndoStack) {
        if let Err(error) = durable::save_undo_stack(&self.store, steps) {
            LOG.warn(format!("Cannot save the undo stack: {error:#}"));
        }
    }

    /// Every new checkpoint is a step that can be undone.
    pub(super) fn push_undo(&self, id: &str) {
        let pushed = with_store_lock(&self.store, || {
            let mut steps = self.undo_stack();
            steps.push(id);
            self.save_undo_stack(&steps);
        });
        if let Err(error) = pushed {
            LOG.warn(format!("Cannot add checkpoint {id} to the undo stack: {error:#}"));
        }
    }

    /// Goes back one checkpoint. `None` when there is none.
    ///
    /// Changes that no checkpoint has yet get one before, which is what a redo brings back. 2.x went on without it when it
    /// could not be made, and lost them.
    pub fn undo(&self) -> anyhow::Result<Option<Step>> {
        let steps = self.undo_stack();
        let Some(target) = steps.current().and_then(|current| current.checked_sub(1)) else { return Ok(None) };
        // After a step the workspace is not as the newest checkpoint, but as the one of the step. 2.x saved it again, and so
        // only one step could be redone.
        let is_saved = self.is_at(&steps.stack[target + 1]);
        let options = CreateOptions {
            message_id: Some(format!("undo-save-{}", clock::now_ms())),
            description: Some("Auto: Pre-undo checkpoint".into()),
            keep_all: true,
            ..CreateOptions::default()
        };
        let unsaved = if is_saved { None } else { self.create(&options).context("cannot save the changes before the undo")? };
        let mut undone = steps.clone();
        if let Some(id) = unsaved {
            undone.stack.truncate(target + 1);
            undone.stack.push(id);
        }
        self.step(steps, undone, target).map(Some)
    }

    /// Goes forward again. `None` when nothing was undone.
    pub fn redo(&self) -> anyhow::Result<Option<Step>> {
        let steps = self.undo_stack();
        let Some(target) = steps.next() else { return Ok(None) };
        self.step(steps.clone(), steps, target).map(Some)
    }

    /// Goes to a place of the stack (`jumpToCheckpoint`).
    pub fn jump(&self, index: usize) -> anyhow::Result<Option<Step>> {
        let steps = self.undo_stack();
        if index >= steps.stack.len() {
            return Ok(None);
        }
        self.step(steps.clone(), steps, index).map(Some)
    }

    /// Restores the checkpoint at `target` of `after`. The safety checkpoint of the restore is no step; in 2.x it was one,
    /// so that an undo after a redo went to the wrong place.
    fn step(&self, before: UndoStack, mut after: UndoStack, target: usize) -> anyhow::Result<Step> {
        after.current_index = target as i64;
        let checkpoint_id = after.stack[target].clone();
        let restored = self.restore(&checkpoint_id, &RestoreOptions::default()).and_then(|result| match result.failed.first() {
            Some(file) => bail!("{}: {}", file.path, file.error),
            None => Ok((result.restored, result.removed)),
        });
        self.save_undo_stack(if restored.is_ok() { &after } else { &before });
        self.history_changed();
        let (restored, removed) = restored?;
        Ok(Step { checkpoint_id, restored, removed })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Workspace;
    use serde_json::json;
    use std::fs;

    #[test]
    fn an_undo_can_be_redone_with_what_was_not_saved() {
        let ws = Workspace::new(&[("a.ts", "A")]);
        assert_eq!((ws.engine.undo().unwrap(), ws.engine.redo().unwrap()), (None, None));
        let a = ws.checkpoint("A");
        ws.write("a.ts", "B");
        let b = ws.checkpoint("B");
        assert_eq!(ws.engine.undo_stack().stack, [a.clone(), b]);

        ws.write("a.ts", "unsaved");
        let step = ws.engine.undo().unwrap().unwrap();
        assert_eq!((step.checkpoint_id, ws.read("a.ts")), (a.clone(), "A".into()));
        let steps = ws.engine.undo_stack();
        assert_eq!((steps.stack.len(), &steps.stack[0], steps.can_undo(), steps.can_redo()), (2, &a, false, true));
        assert_eq!(ws.engine.find(&steps.stack[1]).unwrap().description, "Auto: Pre-undo checkpoint");

        assert_eq!(ws.engine.redo().unwrap().unwrap().checkpoint_id, steps.stack[1]);
        assert_eq!(ws.read("a.ts"), "unsaved");
        // The safety checkpoints of the restores are not on the stack.
        assert_eq!(ws.engine.undo_stack(), UndoStack { current_index: 1, ..steps });
        assert_eq!(ws.engine.undo().unwrap().unwrap().checkpoint_id, a);
    }

    #[test]
    fn steps_without_changes_keep_the_way_forward() {
        let ws = Workspace::new(&[("a.ts", "0")]);
        let ids: Vec<String> = (0..3)
            .map(|step| {
                ws.write("a.ts", step.to_string());
                ws.checkpoint("step")
            })
            .collect();
        for expected in ["1", "0"] {
            ws.engine.undo().unwrap().unwrap();
            assert_eq!(ws.read("a.ts"), expected);
        }
        // After a reload it goes on where it was.
        let engine = ws.reopen();
        assert_eq!(engine.undo_stack(), UndoStack { current_index: 0, stack: ids.clone(), max_size: 50 });
        assert_eq!(engine.jump(2).unwrap().unwrap().checkpoint_id, ids[2]);
        assert_eq!((ws.read("a.ts").as_str(), engine.jump(3).unwrap()), ("2", None));
        assert!(!engine.undo_stack().can_redo());
    }

    #[test]
    fn a_step_that_fails_changes_nothing() {
        let ws = Workspace::new(&[("a.ts", "A")]);
        let a = ws.checkpoint("A");
        ws.write("a.ts", "B");
        ws.checkpoint("B");
        let before = ws.engine.undo_stack();
        fs::write(ws.engine.manifest_path(&a), "{broken").unwrap();
        assert!(ws.engine.undo().is_err());
        assert_eq!((ws.engine.undo_stack(), ws.read("a.ts")), (before, "B".into()));
    }

    #[test]
    fn the_stack_forgets_what_is_old_or_deleted() {
        let ws = Workspace::new(&[("a.ts", "0")]);
        ws.host.set("knox.checkpoints.auto.maxUndoStack", json!(3));
        let ids: Vec<String> = (0..5)
            .map(|step| {
                ws.write("a.ts", step.to_string());
                ws.checkpoint("step")
            })
            .collect();
        assert_eq!(ws.engine.undo_stack(), UndoStack { current_index: 2, stack: ids[2..].to_vec(), max_size: 3 });
        assert!(ws.engine.delete(&ids[3]).unwrap());
        assert_eq!(ws.engine.undo_stack(), UndoStack { current_index: 1, stack: vec![ids[2].clone(), ids[4].clone()], max_size: 3 });
        ws.engine.undo().unwrap().unwrap();
        assert_eq!(ws.read("a.ts"), "2");
    }
}
