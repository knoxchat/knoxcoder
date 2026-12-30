use wasmtime::Store;
use wasmtime::component::{Component, HasSelf, Linker};

use crate::host::State;
use crate::wit::{Api, Call, code_labels, completion, file_kind, language_server_exports, world_imports, worktree_host};
use crate::{CodeLabel, Completion};

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/since_v0.0.6",
        imports: { default: trappable },
        with: {
            "worktree": crate::Worktree,
            "zed:extension/nodejs": crate::wit::since_v0_8_0::bindings::zed::extension::nodejs,
            "zed:extension/platform": crate::wit::since_v0_6_0::bindings::zed::extension::platform,
        },
    });
}

use bindings::zed::extension::{github, lsp};

pub(super) fn instantiate(store: &mut Store<State>, component: &Component, linker: &mut Linker<State>) -> wasmtime::Result<Box<dyn Api>> {
    bindings::Extension::add_to_linker::<State, HasSelf<State>>(linker, |state| state)?;
    Ok(Box::new(bindings::Extension::instantiate(store, component, linker)?))
}

worktree_host!(bindings, full);
world_imports!(bindings, |kind| file_kind!(bindings, kind));

impl lsp::Host for State {}

/// `github` before 0.1.0: the latest release only.
impl github::Host for State {
    fn latest_github_release(&mut self, repo: String, options: github::GithubReleaseOptions) -> wasmtime::Result<Result<github::GithubRelease, String>> {
        Ok(State::latest_github_release(self, &repo, options.require_assets, options.pre_release).map(release))
    }
}

pub(crate) fn release(release: crate::github::Release) -> github::GithubRelease {
    github::GithubRelease {
        assets: release.assets.into_iter().map(|asset| github::GithubReleaseAsset { download_url: asset.download_url, name: asset.name }).collect(),
        version: release.version,
    }
}

impl Api for bindings::Extension {
    language_server_exports!();

    fn labels_for_completions(&self, store: &mut Store<State>, server: &str, completions: Vec<Completion>) -> Call<Vec<Option<CodeLabel>>> {
        let completions: Vec<lsp::Completion> = completions.into_iter().map(|completion| completion!(lsp, completion, plain)).collect();
        Ok(code_labels!(bindings, self.call_labels_for_completions(store, server, &completions)?))
    }
}
