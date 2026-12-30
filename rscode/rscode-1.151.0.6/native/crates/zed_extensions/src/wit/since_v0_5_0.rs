use wasmtime::Store;
use wasmtime::component::{Component, HasSelf, Linker};

use crate::host::State;
use crate::wit::{Api, Call, additional_exports, code_labels, completion, file_kind, key_value_store_host, language_server_exports, project_host, world_imports, worktree_host};
use crate::{CodeLabel, Completion};

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/since_v0.5.0",
        imports: { default: trappable },
        with: {
            "key-value-store": crate::host::KeyValueStore,
            "project": crate::host::ProjectResource,
            "worktree": crate::Worktree,
            "zed:extension/common": crate::wit::since_v0_8_0::bindings::zed::extension::common,
            "zed:extension/context-server": crate::wit::since_v0_8_0::bindings::zed::extension::context_server,
            "zed:extension/github": crate::wit::since_v0_6_0::bindings::zed::extension::github,
            "zed:extension/http-client": crate::wit::since_v0_8_0::bindings::zed::extension::http_client,
            "zed:extension/lsp": crate::wit::since_v0_6_0::bindings::zed::extension::lsp,
            "zed:extension/nodejs": crate::wit::since_v0_8_0::bindings::zed::extension::nodejs,
            "zed:extension/platform": crate::wit::since_v0_6_0::bindings::zed::extension::platform,
            "zed:extension/process": crate::wit::since_v0_8_0::bindings::zed::extension::process,
            "zed:extension/slash-command": crate::wit::since_v0_8_0::bindings::zed::extension::slash_command,
        },
    });
}

use crate::wit::since_v0_6_0::bindings::zed::extension::lsp;

pub(super) fn instantiate(store: &mut Store<State>, component: &Component, linker: &mut Linker<State>) -> wasmtime::Result<Box<dyn Api>> {
    bindings::Extension::add_to_linker::<State, HasSelf<State>>(linker, |state| state)?;
    Ok(Box::new(bindings::Extension::instantiate(store, component, linker)?))
}

worktree_host!(bindings, full);
project_host!(bindings);
key_value_store_host!(bindings);
world_imports!(bindings, |kind| file_kind!(bindings, kind));

impl Api for bindings::Extension {
    language_server_exports!();
    additional_exports!();

    fn labels_for_completions(&self, store: &mut Store<State>, server: &str, completions: Vec<Completion>) -> Call<Vec<Option<CodeLabel>>> {
        let completions: Vec<lsp::Completion> = completions.into_iter().map(|completion| completion!(lsp, completion, details)).collect();
        Ok(code_labels!(bindings, self.call_labels_for_completions(store, server, &completions)?))
    }
}
