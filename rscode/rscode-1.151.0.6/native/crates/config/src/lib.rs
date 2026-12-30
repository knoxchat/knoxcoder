//! Settings as platform/configuration and workbench/services/configuration hold them: the registered
//! defaults, the user and workspace `settings.json` files parsed with the JSONC rules of base/common/json.ts,
//! and the merged view extensions and the workbench read.

#![forbid(unsafe_code)]

pub mod configuration;
pub mod debuggers;
pub mod external_terminal;
pub mod indentation;
pub mod json;
pub mod json_edit;
pub mod json_schema;
pub mod model;
pub mod policy;
pub mod registry;
pub mod service;
pub mod uri;
pub mod variables;
pub mod workspace;
