//! The host side of Zed's extension API, once: every API version's bindings (`wit/since_*.rs`) convert their types
//! and call these.

use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::path::Path;
use std::process::Command as Process;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use wasmtime::component::{Resource, ResourceTable};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxView, WasiView};

use crate::github::Release;
use crate::http::{HttpRequest, ResponseStream};
use crate::work_dir::{FileKind, confined_path};
use crate::{Endpoints, ExtensionInfo, Host, InstallationStatus, Limits, Project, TcpConnection, TcpTemplate, Worktree};

/// The store's data: WASI, the resources the extension holds, and what the call is about.
pub(crate) struct State {
    pub clock: Clock,
    pub endpoints: Endpoints,
    pub host: Arc<dyn Host>,
    pub info: Arc<ExtensionInfo>,
    pub limits: Limits,
    pub project: Option<Project>,
    pub table: ResourceTable,
    wasi: WasiCtx,
}

/// Time of the running call spent in the extension's code, and the flag that stops it.
pub(crate) struct Clock {
    in_host: Duration,
    pub interrupted: Arc<AtomicBool>,
    started: Instant,
}

impl Clock {
    pub fn start(&mut self) {
        self.started = Instant::now();
        self.in_host = Duration::ZERO;
    }

    pub fn guest_time(&self) -> Duration {
        self.started.elapsed().saturating_sub(self.in_host)
    }

    pub fn is_interrupted(&self) -> bool {
        self.interrupted.load(Ordering::Relaxed)
    }
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

/// The resource behind `key-value-store`; docs indexing, which hands one out, is left out.
pub struct KeyValueStore;

/// The resource behind `project`.
pub struct ProjectResource;

impl State {
    /// The work directory is created and preopened as `.` and at its own path, the guest's `PWD`.
    pub fn new(info: Arc<ExtensionInfo>, host: Arc<dyn Host>, endpoints: Endpoints, limits: Limits, interrupted: Arc<AtomicBool>) -> Result<State, String> {
        let work_dir = &info.work_dir;
        std::fs::create_dir_all(work_dir).map_err(|error| format!("{}: {error}", work_dir.display()))?;
        let work_dir_text = work_dir.to_string_lossy();
        let mut wasi = WasiCtx::builder();
        wasi.inherit_stdio().env("PWD", &work_dir_text).env("RUST_BACKTRACE", "full");
        for guest in [".", work_dir_text.as_ref()] {
            wasi.preopened_dir(work_dir, guest, FsPerms::ReadWrite).map_err(|error| format!("{}: {error}", work_dir.display()))?;
        }
        Ok(State {
            clock: Clock { in_host: Duration::ZERO, interrupted, started: Instant::now() },
            endpoints,
            host,
            info,
            limits,
            project: None,
            table: ResourceTable::new(),
            wasi: wasi.build(),
        })
    }

    /// Runs a host function that may wait (network, processes) outside the call's time limit.
    fn waiting<R>(&mut self, work: impl FnOnce(&Self) -> R) -> R {
        let started = Instant::now();
        let result = work(self);
        self.clock.in_host += started.elapsed();
        result
    }

    /// An HTTP request on a thread of its own, given up when the extension stops or the request limit passes.
    fn request<R: Send + 'static>(&mut self, name: &str, work: impl FnOnce() -> Result<R, String> + Send + 'static) -> Result<R, String> {
        self.waiting(|state| crate::process::wait(work, name, &state.clock.interrupted, state.limits.request))
    }

    pub fn worktree(&self, resource: &Resource<Worktree>) -> wasmtime::Result<&Worktree> {
        Ok(self.table.get(resource)?)
    }

    pub fn push_worktree(&mut self, worktree: Worktree) -> wasmtime::Result<Resource<Worktree>> {
        Ok(self.table.push(worktree)?)
    }

    pub fn get_settings(&self, location: Option<(u64, String)>, category: &str, key: Option<String>) -> Result<String, String> {
        let resource = location.and_then(|(worktree, path)| Some(self.project.as_ref()?.worktree(worktree)?.root.join(path)));
        let resource = resource.as_deref();
        let value = match category {
            "language" => {
                let language = key.as_deref().and_then(|name| self.info.language_id(name).map(str::to_owned).or_else(|| Some(exthost::zed_manifest::language_id(name))));
                crate::settings::language_settings(self.host.as_ref(), language.as_deref(), resource)
            }
            "lsp" => match key {
                Some(server) => crate::settings::lsp_settings(self.host.as_ref(), &server, resource),
                None => serde_json::json!({ "binary": null, "initialization_options": null, "settings": null }),
            },
            "context_servers" => return Err("context servers are not available in this editor".to_owned()),
            other => return Err(format!("Unknown settings category: {other}")),
        };
        Ok(value.to_string())
    }

    pub fn download_file(&mut self, url: &str, path: &str, kind: FileKind) -> Result<(), String> {
        let target = confined_path(&self.info.work_dir, path)?;
        let owned_url = url.to_owned();
        let bytes = self.request(url, move || crate::http::get(&owned_url, &[]))?;
        self.waiting(|_| crate::work_dir::unpack(&bytes, kind, &target))
    }

    pub fn make_file_executable(&self, path: &str) -> Result<(), String> {
        crate::work_dir::make_executable(&confined_path(&self.info.work_dir, path)?)
    }

    pub fn set_installation_status(&self, server: &str, status: InstallationStatus) {
        self.host.installation_status(&self.info.id, server, status);
    }

    pub fn latest_github_release(&mut self, repo: &str, require_assets: bool, pre_release: bool) -> Result<Release, String> {
        let (api, repo) = (self.endpoints.github.clone(), repo.to_owned());
        self.request(&format!("the latest release of {repo}"), move || crate::github::latest_release(&api, &repo, require_assets, pre_release))
    }

    pub fn github_release_by_tag_name(&mut self, repo: &str, tag: &str) -> Result<Release, String> {
        let (api, repo, tag) = (self.endpoints.github.clone(), repo.to_owned(), tag.to_owned());
        self.request(&format!("the release {tag} of {repo}"), move || crate::github::release_by_tag(&api, &repo, &tag))
    }

    pub fn node_binary_path(&self) -> Result<String, String> {
        crate::npm::node_binary_path().map(|path| path.to_string_lossy().into_owned())
    }

    pub fn npm_package_latest_version(&mut self, package: &str) -> Result<String, String> {
        let (registry, package) = (self.endpoints.npm.clone(), package.to_owned());
        self.request(&format!("the latest version of {package}"), move || crate::npm::latest_version(&registry, &package))
    }

    pub fn npm_package_installed_version(&self, package: &str) -> Result<Option<String>, String> {
        crate::npm::installed_version(&self.info.work_dir, package)
    }

    pub fn npm_install_package(&mut self, package: &str, version: &str) -> Result<(), String> {
        self.waiting(|state| crate::npm::install(&state.info.work_dir, package, version, &state.clock.interrupted, state.limits.process))
    }

    pub fn fetch(&mut self, request: HttpRequest) -> Result<Vec<u8>, String> {
        let url = request.url.clone();
        self.request(&url, move || crate::http::fetch(&request))
    }

    pub fn fetch_stream(&mut self, request: HttpRequest) -> wasmtime::Result<Result<Resource<ResponseStream>, String>> {
        match self.fetch(request) {
            Ok(body) => Ok(Ok(self.table.push(ResponseStream::new(body))?)),
            Err(error) => Ok(Err(error)),
        }
    }

    pub fn next_chunk(&mut self, stream: &Resource<ResponseStream>) -> wasmtime::Result<Option<Vec<u8>>> {
        Ok(self.table.get_mut(stream)?.next_chunk())
    }

    /// `process.run-command`: no shell, the app's environment with the command's on top, no working directory of
    /// its own.
    pub fn run_command(&mut self, command: &str, args: &[String], env: &[(String, String)]) -> Result<(Option<i32>, Vec<u8>, Vec<u8>), String> {
        self.waiting(|state| {
            let mut process = Process::new(command);
            process.args(args).envs(env.iter().map(|(key, value)| (key, value)));
            exthost::hide_console(&mut process);
            let output = crate::process::output(process, command, &state.clock.interrupted, state.limits.process)?;
            Ok((output.status.code(), output.stdout, output.stderr))
        })
    }

    pub fn worktree_ids(&self) -> Vec<u64> {
        self.project.as_ref().map(|project| project.worktrees.iter().map(|worktree| worktree.id).collect()).unwrap_or_default()
    }
}

pub(crate) fn read_text_file(worktree: &Worktree, path: &str) -> Result<String, String> {
    let path = confined_path(&worktree.root, path)?;
    std::fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))
}

/// The first executable named `binary` on the `PATH` of the worktree's shell environment.
pub(crate) fn which(worktree: &Worktree, binary: &str) -> Option<String> {
    let path = worktree.shell_env.iter().find(|(key, _)| key == "PATH").map(|(_, value)| value.as_str())?;
    let names: Vec<String> = if cfg!(windows) { vec![binary.to_owned(), format!("{binary}.exe"), format!("{binary}.cmd")] } else { vec![binary.to_owned()] };
    std::env::split_paths(path).flat_map(|folder| names.iter().map(move |name| folder.join(name))).find(|candidate| is_executable(candidate)).map(|found| found.to_string_lossy().into_owned())
}

pub(crate) fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else { return false };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    metadata.is_file()
}

/// `dap.resolve-tcp-template`: a free local port and the loopback host where the template leaves them open.
pub(crate) fn resolve_tcp_template(template: TcpTemplate) -> Result<TcpConnection, String> {
    let host = template.host.unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
    let port = match template.port {
        Some(port) => port,
        None => TcpListener::bind((host, 0)).and_then(|listener| listener.local_addr()).map(|address| address.port()).map_err(|error| format!("no free port on {host}: {error}"))?,
    };
    Ok(TcpConnection { host, port, timeout: template.timeout })
}

/// `(os, architecture)` of `current-platform`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Os {
    Linux,
    Mac,
    Windows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Architecture {
    Aarch64,
    X86,
    X8664,
}

pub(crate) fn current_platform() -> (Os, Architecture) {
    let os = match std::env::consts::OS {
        "macos" => Os::Mac,
        "windows" => Os::Windows,
        _ => Os::Linux,
    };
    let architecture = match std::env::consts::ARCH {
        "aarch64" => Architecture::Aarch64,
        "x86" => Architecture::X86,
        _ => Architecture::X8664,
    };
    (os, architecture)
}

/// The program of a command the extension returns: a relative path is relative to its work directory. On Windows a
/// path the guest wrote in its own shape, `/C:/...`, loses the leading slash, as Zed's host trims it.
pub(crate) fn resolve_command_path(work_dir: &Path, command: &str) -> String {
    let command = if cfg!(windows) { trim_drive_slash(command) } else { command };
    work_dir.join(command).to_string_lossy().into_owned()
}

fn trim_drive_slash(command: &str) -> &str {
    let bytes = command.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':';
    if drive { &command[1..] } else { command }
}

#[cfg(test)]
mod tests {
    use super::trim_drive_slash;

    #[test]
    fn a_drive_path_in_the_guest_s_shape_loses_its_leading_slash() {
        assert_eq!(trim_drive_slash("/C:/tools/server.exe"), "C:/tools/server.exe");
        assert_eq!(trim_drive_slash("/usr/bin/server"), "/usr/bin/server");
        assert_eq!(trim_drive_slash("bin/server"), "bin/server");
    }
}
