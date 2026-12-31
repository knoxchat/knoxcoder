// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What other parts of KnoxCoder still need from a store: blobs that recipes name (MC-12) and checkpoints that the
//! Department's landings name (ORG-181).
//!
//! The app registers the providers, so this crate never opens their databases. When one fails, nothing is deleted: a lost
//! undo is worse than an old checkpoint.

use indexmap::IndexMap;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

/// Names what must stay. It runs on a worker thread and may read a database.
pub type Provider = Arc<dyn Fn() -> anyhow::Result<Vec<String>> + Send + Sync>;

#[derive(Default)]
struct Providers(Mutex<IndexMap<String, Provider>>);

impl Providers {
    fn register(&self, name: &str, provider: Provider) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).insert(name.into(), provider);
    }

    fn unregister(&self, name: &str) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).shift_remove(name);
    }

    fn collect(&self) -> anyhow::Result<HashSet<String>> {
        let providers: Vec<Provider> = self.0.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect();
        let mut names = HashSet::new();
        for provider in providers {
            names.extend(provider()?);
        }
        Ok(names)
    }
}

#[derive(Default)]
pub struct Pins {
    blobs: Providers,
    checkpoints: Providers,
}

impl Pins {
    /// Blob hashes that garbage collection keeps. A second provider of the same name replaces the first.
    pub fn register_blobs(&self, name: &str, provider: Provider) {
        self.blobs.register(name, provider);
    }

    pub fn unregister_blobs(&self, name: &str) {
        self.blobs.unregister(name);
    }

    /// Checkpoint ids that retention keeps. A person can still delete them.
    pub fn register_checkpoints(&self, name: &str, provider: Provider) {
        self.checkpoints.register(name, provider);
    }

    pub fn unregister_checkpoints(&self, name: &str) {
        self.checkpoints.unregister(name);
    }

    pub fn blobs(&self) -> anyhow::Result<HashSet<String>> {
        self.blobs.collect()
    }

    pub fn checkpoints(&self) -> anyhow::Result<HashSet<String>> {
        self.checkpoints.collect()
    }
}
