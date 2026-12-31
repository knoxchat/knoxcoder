// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The messages between the UI, the core and the editor host (`core/protocol/*`).
//!
//! A message is a struct that implements [`Request`]. TypeScript looked handlers up by name over a messenger; here
//! `knox_util::messenger::Messenger` looks them up by type, so a request without a handler is found by one test over [`CORE`] and
//! [`HOST`] and payloads are not serialized in process. `NAME` keeps the TypeScript name for logs, tests and the ledger.
//!
//! - [`core`]: what the UI and the editor ask the core. [`brain`]: what Memory Brain answers about itself.
//! - [`host`]: what the UI asks the editor host (checkpoints, diffs, sign-in, settings).
//! - [`turn`]: running a chat turn, and recipes.
//! - [`org`]: the Department.
//! - [`events`]: what the core and the host push to the UI.

use crate::checkpoint::data;

pub mod brain;
pub mod core;
pub mod events;
pub mod host;
pub mod jobs;
pub mod oauth;
pub mod org;
pub mod turn;

pub trait Request: Send + 'static {
    const NAME: &'static str;
    type Response: Send + 'static;
}

/// `"name" => Struct { fields } -> Response;`, and a `const` list of the names.
macro_rules! requests {
    ($(#[$list_meta:meta])* $list:ident: $($(#[$meta:meta])* $name:literal => $ty:ident $({ $($(#[$field_meta:meta])* $field:ident: $field_ty:ty),* $(,)? })? -> $response:ty;)*) => {
        $($(#[$meta])*
        #[serde_with::skip_serializing_none]
        #[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        pub struct $ty { $($($(#[$field_meta])* pub $field: $field_ty),*)? }

        impl $crate::protocol::Request for $ty {
            const NAME: &'static str = $name;
            type Response = $response;
        })*

        $(#[$list_meta])*
        pub const $list: &[&str] = &[$($name),*];
    };
}
pub(crate) use requests;

data! {
    /// `{ success }`.
    pub struct Success { pub success: bool }
    /// `{ success, message }`.
    pub struct SuccessMessage { pub success: bool, pub message: Option<String> }
}

impl Success {
    pub fn new(success: bool) -> Self {
        Self { success }
    }
}
