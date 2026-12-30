use wasmtime::Store;
use wasmtime::component::{Component, HasSelf, Linker, Resource};

use crate::host::State;
use crate::wit::{Api, Call, file_kind, worktree_host};
use crate::{Command, Worktree};

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        path: "wit/since_v0.0.4",
        imports: { default: trappable },
        with: {
            "worktree": crate::Worktree,
            "zed:extension/github": crate::wit::since_v0_0_6::bindings::zed::extension::github,
            "zed:extension/platform": crate::wit::since_v0_6_0::bindings::zed::extension::platform,
        },
    });
}

use crate::wit::since_v0_0_6::bindings::zed::extension::github;
use crate::wit::since_v0_6_0::bindings::zed::extension::platform;

pub(super) fn instantiate(store: &mut Store<State>, component: &Component, linker: &mut Linker<State>) -> wasmtime::Result<Box<dyn Api>> {
    bindings::Extension::add_to_linker::<State, HasSelf<State>>(linker, |state| state)?;
    Ok(Box::new(bindings::Extension::instantiate(store, component, linker)?))
}

worktree_host!(bindings, basic);

/// Before 0.0.6 the platform, Node and GitHub functions are the world's own.
impl bindings::ExtensionImports for State {
    fn current_platform(&mut self) -> wasmtime::Result<(platform::Os, platform::Architecture)> {
        Ok(crate::wit::since_v0_6_0::current_platform())
    }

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

    fn latest_github_release(&mut self, repo: String, options: github::GithubReleaseOptions) -> wasmtime::Result<Result<github::GithubRelease, String>> {
        Ok(State::latest_github_release(self, &repo, options.require_assets, options.pre_release).map(crate::wit::since_v0_0_6::release))
    }

    fn download_file(&mut self, url: String, path: String, kind: bindings::DownloadedFileType) -> wasmtime::Result<Result<(), String>> {
        Ok(State::download_file(self, &url, &path, file_kind!(bindings, kind)))
    }

    fn make_file_executable(&mut self, path: String) -> wasmtime::Result<Result<(), String>> {
        Ok(State::make_file_executable(self, &path))
    }

    fn set_language_server_installation_status(&mut self, server: String, status: bindings::LanguageServerInstallationStatus) -> wasmtime::Result<()> {
        let status = match status {
            bindings::LanguageServerInstallationStatus::CheckingForUpdate => crate::InstallationStatus::CheckingForUpdate,
            bindings::LanguageServerInstallationStatus::Downloading => crate::InstallationStatus::Downloading,
            bindings::LanguageServerInstallationStatus::Failed(message) => crate::InstallationStatus::Failed(message),
            bindings::LanguageServerInstallationStatus::None => crate::InstallationStatus::None,
        };
        self.set_installation_status(&server, status);
        Ok(())
    }
}

/// Before 0.0.6 a server is named by its id and its language's name.
impl Api for bindings::Extension {
    fn init_extension(&self, store: &mut Store<State>) -> wasmtime::Result<()> {
        self.call_init_extension(store)
    }

    fn language_server_command(&self, store: &mut Store<State>, server: &str, language: &str, worktree: Resource<Worktree>) -> Call<Command> {
        let config = bindings::LanguageServerConfig { language_name: language.to_owned(), name: server.to_owned() };
        Ok(self.call_language_server_command(store, &config, worktree)?.map(|command| Command { args: command.args, command: command.command, env: command.env }))
    }

    fn language_server_initialization_options(&self, store: &mut Store<State>, server: &str, language: &str, worktree: Resource<Worktree>) -> Call<Option<String>> {
        let config = bindings::LanguageServerConfig { language_name: language.to_owned(), name: server.to_owned() };
        self.call_language_server_initialization_options(store, &config, worktree)
    }
}
