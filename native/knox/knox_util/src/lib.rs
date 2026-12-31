// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What every Knox crate needs below the domain code (`extensions/knox/src/core/util`, `core/i18n`): paths of the user's
//! data, atomic writes, the cross-process lock, Git, redaction, translations, and [`js`] for output that must match the
//! TypeScript version byte for byte.

pub mod atomic;
pub mod clock;
pub mod console;
pub mod crypto;
pub mod fs_ide;
pub mod git;
pub mod gitignore;
pub mod global_context;
pub mod hosts;
pub mod i18n;
pub mod js;
pub mod limits;
pub mod line_diff;
pub mod links;
pub mod lock;
pub mod log;
pub mod messenger;
pub mod oracle;
pub mod paths;
pub mod private;
pub mod redact;
pub mod schema;
pub mod testing;
pub mod tool_path;
pub mod uri;
