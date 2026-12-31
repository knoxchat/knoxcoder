// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! An open workspace folder. Its changes run one after another, so that a checkpoint never sees half of a restore.
//!
//! 2.x let changes of different files run side by side (CP-14, `ConflictResolver.ts`), but two restores had only one journal.

use crate::engine::Engine;
use anyhow::Context;
use knox_util::clock;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::{Mutex as Queue, OwnedMutexGuard};

const WAITS: usize = 1000;

pub struct Folder {
    pub engine: Engine,
    queue: Arc<Queue<()>>,
    /// The change that runs now, for the question to the user.
    running: Mutex<Option<&'static str>>,
    /// When a change had to wait for another one, the last [`WAITS`] times.
    waits: Mutex<VecDeque<i64>>,
}

/// The right to change a folder, until it is dropped.
pub struct Turn {
    folder: Arc<Folder>,
    _guard: OwnedMutexGuard<()>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.folder.set_running(None);
    }
}

impl Folder {
    pub fn new(engine: Engine) -> Self {
        Self { engine, queue: Arc::default(), running: Mutex::default(), waits: Mutex::default() }
    }

    /// The name of the change that runs now.
    pub fn running(&self) -> Option<&'static str> {
        *self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_running(&self, name: Option<&'static str>) {
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) = name;
    }

    fn start(self: &Arc<Self>, name: &'static str, guard: OwnedMutexGuard<()>) -> Turn {
        self.set_running(Some(name));
        Turn { folder: self.clone(), _guard: guard }
    }

    /// Waits until the earlier changes are done.
    pub async fn turn(self: &Arc<Self>, name: &'static str) -> Turn {
        if let Some(turn) = self.try_turn(name) {
            return turn;
        }
        {
            let mut waits = self.waits.lock().unwrap_or_else(PoisonError::into_inner);
            waits.truncate(WAITS - 1);
            waits.push_front(clock::now_ms());
        }
        self.start(name, self.queue.clone().lock_owned().await)
    }

    /// How often a change had to wait for another one since a time.
    pub fn waits_since(&self, time: i64) -> usize {
        self.waits.lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|wait| **wait >= time).count()
    }

    /// Forgets the changes that had to wait.
    pub fn forget_waits(&self) {
        self.waits.lock().unwrap_or_else(PoisonError::into_inner).clear();
    }

    /// A turn if no change runs or waits.
    pub fn try_turn(self: &Arc<Self>, name: &'static str) -> Option<Turn> {
        Some(self.start(name, self.queue.clone().try_lock_owned().ok()?))
    }

    /// Runs work that changes nothing on a worker thread.
    pub async fn read<T: Send + 'static>(self: &Arc<Self>, work: impl FnOnce(&Engine) -> T + Send + 'static) -> anyhow::Result<T> {
        let folder = self.clone();
        tokio::task::spawn_blocking(move || work(&folder.engine)).await.context("the checkpoint worker stopped")
    }

    /// Runs work that changes checkpoints or files. It runs to its end, also when the caller stops waiting.
    pub async fn change<T: Send + 'static>(self: &Arc<Self>, name: &'static str, work: impl FnOnce(&Engine) -> T + Send + 'static) -> anyhow::Result<T> {
        let turn = self.turn(name).await;
        self.change_in(turn, work).await
    }

    /// [`Self::change`] with a turn of this folder.
    pub async fn change_in<T: Send + 'static>(self: &Arc<Self>, turn: Turn, work: impl FnOnce(&Engine) -> T + Send + 'static) -> anyhow::Result<T> {
        self.read(move |engine| {
            let _turn = turn;
            work(engine)
        })
        .await
    }
}
