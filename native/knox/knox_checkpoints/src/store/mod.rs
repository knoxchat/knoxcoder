// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files of one checkpoint store, which 2.x windows may use at the same time:
//!
//! ```text
//! ~/.knoxcoder/checkpoints/workspaces/<key>/
//!   cp_<uuid>.json          a checkpoint: which path has which blob
//!   index.json              the history without the files, the branches
//!   objects/ab/ab…[.gz|.enc] contents by SHA-256
//!   events.jsonl            audit log
//!   restore-journal.json    a restore that is running or was cut off
//!   sessions.json, undo-stack.json, stash/index.json
//!   .store.lock/            held while any of this changes
//! ```

pub mod atomic;
pub mod audit;
pub mod blobs;
pub mod bundle;
pub mod durable;
pub mod encoding;
pub mod encryption;
pub mod hmac;
pub mod integrity;
pub mod lock;
pub mod pins;
pub mod stash;
pub mod workspace;
