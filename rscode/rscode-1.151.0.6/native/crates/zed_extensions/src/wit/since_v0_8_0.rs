use wasmtime::Store;
use wasmtime::component::{Component, HasSelf, Linker, Resource};

use crate::host::State;
use crate::http::{HttpRequest, ResponseStream};
use crate::wit::{Api, Call, additional_exports, code_labels, completion, dap, dap_exports, key_value_store_host, language_server_exports, project_host, world_imports, worktree_host};
use crate::{CodeLabel, Completion, Worktree};

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/since_v0.8.0",
        imports: { default: trappable },
        with: {
            "key-value-store": crate::host::KeyValueStore,
            "project": crate::host::ProjectResource,
            "worktree": crate::Worktree,
            "zed:extension/http-client.http-response-stream": crate::http::ResponseStream,
        },
    });
}

use bindings::zed::extension::{common, context_server, github, http_client, lsp, nodejs, platform, process, slash_command};

pub(super) fn instantiate(store: &mut Store<State>, component: &Component, linker: &mut Linker<State>) -> wasmtime::Result<Box<dyn Api>> {
    bindings::Extension::add_to_linker::<State, HasSelf<State>>(linker, |state| state)?;
    Ok(Box::new(bindings::Extension::instantiate(store, component, linker)?))
}

worktree_host!(bindings, full);
project_host!(bindings);
key_value_store_host!(bindings);
world_imports!(bindings, |kind| match kind {
    bindings::DownloadedFileType::Bzip2 => crate::work_dir::FileKind::Bzip2,
    bindings::DownloadedFileType::Bzip2Tar => crate::work_dir::FileKind::Bzip2Tar,
    bindings::DownloadedFileType::Gzip => crate::work_dir::FileKind::Gzip,
    bindings::DownloadedFileType::GzipTar => crate::work_dir::FileKind::GzipTar,
    bindings::DownloadedFileType::Uncompressed => crate::work_dir::FileKind::Uncompressed,
    bindings::DownloadedFileType::Zip => crate::work_dir::FileKind::Zip,
});
dap!(bindings, super::ip_address, super::wit_ip_address);

fn ip_address(address: bindings::zed::extension::dap::IpAddress) -> std::net::IpAddr {
    match address {
        bindings::zed::extension::dap::IpAddress::Ipv4((a, b, c, d)) => std::net::Ipv4Addr::new(a, b, c, d).into(),
        bindings::zed::extension::dap::IpAddress::Ipv6((a, b, c, d, e, f, g, h)) => std::net::Ipv6Addr::new(a, b, c, d, e, f, g, h).into(),
    }
}

fn wit_ip_address(address: std::net::IpAddr) -> bindings::zed::extension::dap::IpAddress {
    match address {
        std::net::IpAddr::V4(address) => {
            let [a, b, c, d] = address.octets();
            bindings::zed::extension::dap::IpAddress::Ipv4((a, b, c, d))
        }
        std::net::IpAddr::V6(address) => {
            let [a, b, c, d, e, f, g, h] = address.segments();
            bindings::zed::extension::dap::IpAddress::Ipv6((a, b, c, d, e, f, g, h))
        }
    }
}

impl common::Host for State {}
impl context_server::Host for State {}
impl lsp::Host for State {}
impl slash_command::Host for State {}

impl github::Host for State {
    fn latest_github_release(&mut self, repo: String, options: github::GithubReleaseOptions) -> wasmtime::Result<Result<github::GithubRelease, String>> {
        Ok(State::latest_github_release(self, &repo, options.require_assets, options.pre_release).map(release))
    }

    fn github_release_by_tag_name(&mut self, repo: String, tag: String) -> wasmtime::Result<Result<github::GithubRelease, String>> {
        Ok(State::github_release_by_tag_name(self, &repo, &tag).map(release))
    }
}

fn release(release: crate::github::Release) -> github::GithubRelease {
    github::GithubRelease {
        assets: release.assets.into_iter().map(|asset| github::GithubReleaseAsset { digest: asset.digest, download_url: asset.download_url, name: asset.name }).collect(),
        version: release.version,
    }
}

impl platform::Host for State {
    fn current_platform(&mut self) -> wasmtime::Result<(platform::Os, platform::Architecture)> {
        let (os, architecture) = crate::host::current_platform();
        let os = match os {
            crate::host::Os::Linux => platform::Os::Linux,
            crate::host::Os::Mac => platform::Os::Mac,
            crate::host::Os::Windows => platform::Os::Windows,
        };
        let architecture = match architecture {
            crate::host::Architecture::Aarch64 => platform::Architecture::Aarch64,
            crate::host::Architecture::X86 | crate::host::Architecture::X8664 => platform::Architecture::X8664,
        };
        Ok((os, architecture))
    }
}

impl nodejs::Host for State {
    fn node_binary_path(&mut self) -> wasmtime::Result<Result<String, String>> {
        Ok(State::node_binary_path(self))
    }

    fn npm_package_latest_version(&mut self, package: String) -> wasmtime::Result<Result<String, String>> {
        Ok(State::npm_package_latest_version(self, &package))
    }

    fn npm_package_installed_version(&mut self, package: String) -> wasmtime::Result<Result<Option<String>, String>> {
        Ok(State::npm_package_installed_version(self, &package))
    }

    fn npm_install_package(&mut self, package: String, version: String) -> wasmtime::Result<Result<(), String>> {
        Ok(State::npm_install_package(self, &package, &version))
    }
}

impl process::Host for State {
    fn run_command(&mut self, command: process::Command) -> wasmtime::Result<Result<process::Output, String>> {
        Ok(State::run_command(self, &command.command, &command.args, &command.env).map(|(status, stdout, stderr)| process::Output { status, stderr, stdout }))
    }
}

fn http_request(request: http_client::HttpRequest) -> HttpRequest {
    let method = match request.method {
        http_client::HttpMethod::Delete => "DELETE",
        http_client::HttpMethod::Get => "GET",
        http_client::HttpMethod::Head => "HEAD",
        http_client::HttpMethod::Options => "OPTIONS",
        http_client::HttpMethod::Patch => "PATCH",
        http_client::HttpMethod::Post => "POST",
        http_client::HttpMethod::Put => "PUT",
    };
    HttpRequest { body: request.body, headers: request.headers, method, url: request.url }
}

impl http_client::Host for State {
    fn fetch(&mut self, request: http_client::HttpRequest) -> wasmtime::Result<Result<http_client::HttpResponse, String>> {
        Ok(State::fetch(self, http_request(request)).map(|body| http_client::HttpResponse { body, headers: Vec::new() }))
    }

    fn fetch_stream(&mut self, request: http_client::HttpRequest) -> wasmtime::Result<Result<Resource<ResponseStream>, String>> {
        State::fetch_stream(self, http_request(request))
    }
}

impl http_client::HostHttpResponseStream for State {
    fn next_chunk(&mut self, stream: Resource<ResponseStream>) -> wasmtime::Result<Result<Option<Vec<u8>>, String>> {
        Ok(Ok(State::next_chunk(self, &stream)?))
    }

    fn drop(&mut self, stream: Resource<ResponseStream>) -> wasmtime::Result<()> {
        self.table.delete(stream)?;
        Ok(())
    }
}

impl Api for bindings::Extension {
    language_server_exports!();
    additional_exports!();
    dap_exports!();

    fn language_server_initialization_options_schema(&self, store: &mut Store<State>, server: &str, worktree: Resource<Worktree>) -> wasmtime::Result<Option<String>> {
        self.call_language_server_initialization_options_schema(store, server, worktree)
    }

    fn language_server_workspace_configuration_schema(&self, store: &mut Store<State>, server: &str, worktree: Resource<Worktree>) -> wasmtime::Result<Option<String>> {
        self.call_language_server_workspace_configuration_schema(store, server, worktree)
    }

    fn labels_for_completions(&self, store: &mut Store<State>, server: &str, completions: Vec<Completion>) -> Call<Vec<Option<CodeLabel>>> {
        let completions: Vec<lsp::Completion> = completions.into_iter().map(|completion| completion!(lsp, completion, details)).collect();
        Ok(code_labels!(bindings, self.call_labels_for_completions(store, server, &completions)?))
    }
}
