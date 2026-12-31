// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! `config.yaml`, the profiles, and everything that lies over them.

pub mod file;
mod handler;
mod load;
pub mod model;
pub mod shared;
#[cfg(test)]
mod tests;
pub mod unroll;

pub use handler::{ConfigHandler, Loaded, is_assistant_file};
pub use load::{Complete, KnoxConfig};
