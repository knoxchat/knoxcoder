//! Zed extensions' code: each `extension.wasm` runs in wasmtime against Zed's extension API (the WIT files in
//! `wit/`, every version Zed hosts), one instance per extension on a thread of its own, with the host functions
//! written for the port (docs/extensions.md "Zed extensions").

#![forbid(unsafe_code)]

mod engine;
mod extension;
mod github;
mod host;
mod http;
mod npm;
mod process;
pub mod rscode;
pub mod settings;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
mod tests;
mod wit;
pub mod work_dir;

use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

pub use engine::{api_version, set_cache_directory};
pub use extension::Extension;

/// The settings as the extensions' code reads them.
pub trait Configuration {
    /// The value of a setting for a language and a resource, as `getValue` with overrides reads it.
    fn configuration(&self, key: &str, language: Option<&str>, resource: Option<&Path>) -> Option<Value>;
}

/// What the app gives the extensions' code: its settings and where installation progress goes. Called on the
/// extension's thread.
pub trait Host: Configuration + Send + Sync {
    /// `set-language-server-installation-status`.
    fn installation_status(&self, extension_id: &str, server: &str, status: InstallationStatus);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallationStatus {
    CheckingForUpdate,
    Downloading,
    Failed(String),
    None,
}

/// One installed Zed extension.
#[derive(Clone, Debug)]
pub struct ExtensionInfo {
    /// Its identifier in the window (`zed.toml`).
    pub id: String,
    /// Its languages: the Zed language name and the window's language id for it.
    pub languages: Vec<(String, String)>,
    pub location: PathBuf,
    /// `User/globalStorage/zed.<id>`: the one folder its code writes.
    pub work_dir: PathBuf,
}

impl ExtensionInfo {
    fn language_id(&self, zed_name: &str) -> Option<&str> {
        self.languages.iter().find(|(name, _)| name.eq_ignore_ascii_case(zed_name)).map(|(_, id)| id.as_str())
    }
}

/// Where the GitHub releases and the npm packages come from.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub github: String,
    pub npm: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Endpoints { github: "https://api.github.com".to_owned(), npm: "https://registry.npmjs.org".to_owned() }
    }
}

/// How long the parts of a call may take before it fails.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The extension's own code in one call, the time spent in host functions not counted.
    pub guest: Duration,
    /// A process the extension runs (`run-command`, `bun add`), killed when it takes longer.
    pub process: Duration,
    /// An HTTP request, a download included; one that receives nothing for 60 seconds fails before.
    pub request: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { guest: Duration::from_secs(60), process: Duration::from_secs(10 * 60), request: Duration::from_secs(30 * 60) }
    }
}

/// A folder of the workspace as Zed's worktree.
#[derive(Clone, Debug)]
pub struct Worktree {
    pub id: u64,
    pub root: PathBuf,
    /// The environment of the user's login shell (the app's own environment once `shell_env.rs` applied it).
    pub shell_env: Arc<Vec<(String, String)>>,
}

/// The workspace's folders and the one a call is about.
#[derive(Clone, Debug)]
pub struct Project {
    pub worktree: u64,
    pub worktrees: Vec<Worktree>,
}

impl Project {
    fn worktree(&self, id: u64) -> Option<&Worktree> {
        self.worktrees.iter().find(|worktree| worktree.id == id)
    }
}

/// A process to start: a language server.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Command {
    pub args: Vec<String>,
    pub command: String,
    pub env: Vec<(String, String)>,
}

/// The parts of an LSP completion item the extension sees.
#[derive(Clone, Debug, Default)]
pub struct Completion {
    pub detail: Option<String>,
    /// `InsertTextFormat` as LSP numbers it.
    pub insert_text_format: Option<u32>,
    /// `CompletionItemKind` as LSP numbers it.
    pub kind: Option<u32>,
    pub label: String,
    pub label_detail: Option<String>,
    pub label_description: Option<String>,
}

/// A code label as plain text: the spans joined, and the part of it a completion filters on.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeLabel {
    pub filter_range: std::ops::Range<usize>,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugRequestKind {
    Attach,
    Launch,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TcpTemplate {
    pub host: Option<IpAddr>,
    pub port: Option<u16>,
    pub timeout: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TcpConnection {
    pub host: IpAddr,
    pub port: u16,
    pub timeout: Option<u64>,
}

/// A launch configuration as the adapter's extension receives it.
#[derive(Clone, Debug)]
pub struct DebugTaskDefinition {
    pub adapter: String,
    /// The configuration as JSON.
    pub config: String,
    pub label: String,
    pub tcp_connection: Option<TcpTemplate>,
}

/// How to start a debug adapter and what to send it.
#[derive(Clone, Debug, PartialEq)]
pub struct DebugAdapterBinary {
    pub arguments: Vec<String>,
    pub command: Option<String>,
    /// The `launch` or `attach` request's arguments, JSON.
    pub configuration: String,
    /// TCP when set, else stdio.
    pub connection: Option<TcpConnection>,
    pub cwd: Option<String>,
    pub envs: Vec<(String, String)>,
    pub request: DebugRequestKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DebugRequest {
    Attach { process_id: Option<u32> },
    Launch { args: Vec<String>, cwd: Option<String>, envs: Vec<(String, String)>, program: String },
}

/// Zed's debug configuration that `dap-config-to-scenario` turns into an adapter's.
#[derive(Clone, Debug)]
pub struct DebugConfig {
    pub adapter: String,
    pub label: String,
    pub request: DebugRequest,
    pub stop_on_entry: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DebugScenario {
    pub adapter: String,
    pub config: String,
    pub label: String,
    pub tcp_connection: Option<TcpTemplate>,
}

/// A call that failed: the extension's own error, a trap, or what kept it from starting. `message` is one line for
/// a notification, `detail` the whole story for the log.
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub detail: String,
    pub message: String,
}

impl Error {
    pub fn new(message: impl Into<String>) -> Error {
        let message = message.into();
        Error { detail: message.clone(), message }
    }

    fn trap(error: &wasmtime::Error) -> Error {
        Error { detail: format!("{error:?}"), message: error.root_cause().to_string() }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}
