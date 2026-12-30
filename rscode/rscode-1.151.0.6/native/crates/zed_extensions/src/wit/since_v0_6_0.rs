use wasmtime::Store;
use wasmtime::component::{Component, HasSelf, Linker};

use crate::host::State;
use crate::wit::{Api, Call, additional_exports, code_labels, completion, dap, dap_exports, file_kind, key_value_store_host, language_server_exports, project_host, world_imports, worktree_host};
use crate::{CodeLabel, Completion};

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/since_v0.6.0",
        imports: { default: trappable },
        with: {
            "key-value-store": crate::host::KeyValueStore,
            "project": crate::host::ProjectResource,
            "worktree": crate::Worktree,
            "zed:extension/common": crate::wit::since_v0_8_0::bindings::zed::extension::common,
            "zed:extension/context-server": crate::wit::since_v0_8_0::bindings::zed::extension::context_server,
            "zed:extension/http-client": crate::wit::since_v0_8_0::bindings::zed::extension::http_client,
            "zed:extension/nodejs": crate::wit::since_v0_8_0::bindings::zed::extension::nodejs,
            "zed:extension/process": crate::wit::since_v0_8_0::bindings::zed::extension::process,
            "zed:extension/slash-command": crate::wit::since_v0_8_0::bindings::zed::extension::slash_command,
        },
    });
}

use bindings::zed::extension::{github, lsp, platform};

pub(super) fn instantiate(store: &mut Store<State>, component: &Component, linker: &mut Linker<State>) -> wasmtime::Result<Box<dyn Api>> {
    bindings::Extension::add_to_linker::<State, HasSelf<State>>(linker, |state| state)?;
    Ok(Box::new(bindings::Extension::instantiate(store, component, linker)?))
}

worktree_host!(bindings, full);
project_host!(bindings);
key_value_store_host!(bindings);
world_imports!(bindings, |kind| file_kind!(bindings, kind));
dap!(bindings, |host: u32| std::net::Ipv4Addr::from_bits(host).into(), |host: std::net::IpAddr| match host {
    std::net::IpAddr::V4(host) => host.to_bits(),
    std::net::IpAddr::V6(_) => std::net::Ipv4Addr::LOCALHOST.to_bits(),
});

impl lsp::Host for State {}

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
        assets: release.assets.into_iter().map(|asset| github::GithubReleaseAsset { download_url: asset.download_url, name: asset.name }).collect(),
        version: release.version,
    }
}

/// `current-platform` up to 0.6.0, which still knows 32-bit x86.
impl platform::Host for State {
    fn current_platform(&mut self) -> wasmtime::Result<(platform::Os, platform::Architecture)> {
        Ok(current_platform())
    }
}

pub(crate) fn current_platform() -> (platform::Os, platform::Architecture) {
    let (os, architecture) = crate::host::current_platform();
    let os = match os {
        crate::host::Os::Linux => platform::Os::Linux,
        crate::host::Os::Mac => platform::Os::Mac,
        crate::host::Os::Windows => platform::Os::Windows,
    };
    let architecture = match architecture {
        crate::host::Architecture::Aarch64 => platform::Architecture::Aarch64,
        crate::host::Architecture::X86 => platform::Architecture::X86,
        crate::host::Architecture::X8664 => platform::Architecture::X8664,
    };
    (os, architecture)
}

impl Api for bindings::Extension {
    language_server_exports!();
    additional_exports!();
    dap_exports!();

    fn labels_for_completions(&self, store: &mut Store<State>, server: &str, completions: Vec<Completion>) -> Call<Vec<Option<CodeLabel>>> {
        let completions: Vec<lsp::Completion> = completions.into_iter().map(|completion| completion!(lsp, completion, details)).collect();
        Ok(code_labels!(bindings, self.call_labels_for_completions(store, server, &completions)?))
    }
}
