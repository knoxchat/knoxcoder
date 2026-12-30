//! Zed's extension API in every version Zed hosts, chosen by the `zed:api-version` of the extension's wasm. Each
//! `since_*` module binds one version's WIT; interfaces a version shares with a later one take the later one's
//! bindings (`with`), so only what changed converts. Every version calls the one host in `host.rs` and answers the
//! app through `Api`.

mod since_v0_0_1;
mod since_v0_0_4;
mod since_v0_0_6;
mod since_v0_1_0;
mod since_v0_2_0;
mod since_v0_3_0;
mod since_v0_4_0;
mod since_v0_5_0;
mod since_v0_6_0;
mod since_v0_8_0;

use wasmtime::Store;
use wasmtime::component::{Component, Resource};

use crate::host::State;
use crate::{CodeLabel, Command, Completion, DebugAdapterBinary, DebugConfig, DebugRequestKind, DebugScenario, DebugTaskDefinition, Worktree};

pub(crate) type Call<T> = wasmtime::Result<Result<T, String>>;

/// The exports of an instantiated extension, whatever its API version. An export a version lacks answers as Zed's
/// host does for it: nothing to add, or an error naming the version it needs.
pub(crate) trait Api: Send {
    fn init_extension(&self, store: &mut Store<State>) -> wasmtime::Result<()>;

    fn language_server_command(&self, store: &mut Store<State>, server: &str, language: &str, worktree: Resource<Worktree>) -> Call<Command>;

    fn language_server_initialization_options(&self, store: &mut Store<State>, server: &str, language: &str, worktree: Resource<Worktree>) -> Call<Option<String>>;

    fn language_server_workspace_configuration(&self, _store: &mut Store<State>, _server: &str, _worktree: Resource<Worktree>) -> Call<Option<String>> {
        Ok(Ok(None))
    }

    fn language_server_initialization_options_schema(&self, _store: &mut Store<State>, _server: &str, _worktree: Resource<Worktree>) -> wasmtime::Result<Option<String>> {
        Ok(None)
    }

    fn language_server_workspace_configuration_schema(&self, _store: &mut Store<State>, _server: &str, _worktree: Resource<Worktree>) -> wasmtime::Result<Option<String>> {
        Ok(None)
    }

    fn language_server_additional_initialization_options(&self, _store: &mut Store<State>, _server: &str, _target: &str, _worktree: Resource<Worktree>) -> Call<Option<String>> {
        Ok(Ok(None))
    }

    fn language_server_additional_workspace_configuration(&self, _store: &mut Store<State>, _server: &str, _target: &str, _worktree: Resource<Worktree>) -> Call<Option<String>> {
        Ok(Ok(None))
    }

    fn labels_for_completions(&self, _store: &mut Store<State>, _server: &str, completions: Vec<Completion>) -> Call<Vec<Option<CodeLabel>>> {
        Ok(Ok(vec![None; completions.len()]))
    }

    fn get_dap_binary(&self, _store: &mut Store<State>, _adapter: &str, _definition: DebugTaskDefinition, _user_installed_path: Option<String>, _worktree: Resource<Worktree>) -> Call<DebugAdapterBinary> {
        Ok(Err(NO_DEBUG_ADAPTERS.to_owned()))
    }

    fn dap_request_kind(&self, _store: &mut Store<State>, _adapter: &str, _config: String) -> Call<DebugRequestKind> {
        Ok(Err(NO_DEBUG_ADAPTERS.to_owned()))
    }

    fn dap_config_to_scenario(&self, _store: &mut Store<State>, _config: DebugConfig) -> Call<DebugScenario> {
        Ok(Err(NO_DEBUG_ADAPTERS.to_owned()))
    }
}

const NO_DEBUG_ADAPTERS: &str = "debug adapters need Zed extension API 0.6.0 or later";

/// The newest API version this host serves; 0.7.x is served by 0.6.0's bindings, as Zed does.
pub(crate) const MAX_VERSION: (u16, u16, u16) = (0, 8, u16::MAX);

/// Links and instantiates `component` with the bindings of its API version.
pub(crate) fn instantiate(store: &mut Store<State>, component: &Component, version: (u16, u16, u16)) -> wasmtime::Result<Box<dyn Api>> {
    let engine = store.engine().clone();
    let mut linker = wasmtime::component::Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
    match version {
        version if version > MAX_VERSION => wasmtime::bail!("the extension needs Zed extension API {}.{}.{}, newer than this editor's", version.0, version.1, version.2),
        (0, 8, _) => since_v0_8_0::instantiate(store, component, &mut linker),
        (0, 6 | 7, _) => since_v0_6_0::instantiate(store, component, &mut linker),
        (0, 5, _) => since_v0_5_0::instantiate(store, component, &mut linker),
        (0, 4, _) => since_v0_4_0::instantiate(store, component, &mut linker),
        (0, 3, _) => since_v0_3_0::instantiate(store, component, &mut linker),
        (0, 2, _) => since_v0_2_0::instantiate(store, component, &mut linker),
        (0, 1, _) => since_v0_1_0::instantiate(store, component, &mut linker),
        (0, 0, 6..) => since_v0_0_6::instantiate(store, component, &mut linker),
        (0, 0, 4 | 5) => since_v0_0_4::instantiate(store, component, &mut linker),
        (0, 0, 1..=3) => since_v0_0_1::instantiate(store, component, &mut linker),
        version => wasmtime::bail!("Zed extension API {}.{}.{} is not supported", version.0, version.1, version.2),
    }
}

/// A code label's spans joined into its text; a code range outside the code adds nothing.
pub(crate) fn label_text<'a>(code: &str, spans: impl IntoIterator<Item = LabelSpan<'a>>, filter: (u32, u32)) -> CodeLabel {
    let mut text = String::new();
    for span in spans {
        match span {
            LabelSpan::Code(start, end) => text.push_str(code.get(start as usize..end as usize).unwrap_or_default()),
            LabelSpan::Literal(literal) => text.push_str(literal),
        }
    }
    let end = (filter.1 as usize).min(text.len());
    CodeLabel { filter_range: (filter.0 as usize).min(end)..end, text }
}

pub(crate) enum LabelSpan<'a> {
    Code(u32, u32),
    Literal(&'a str),
}

/// The worktree resource's methods; `basic` for the versions before 0.0.6, which have no `id` and `root-path`.
macro_rules! worktree_host {
    ($api:ident, basic) => {
        impl $api::HostWorktree for $crate::host::State {
            fn read_text_file(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>, path: String) -> wasmtime::Result<Result<String, String>> {
                Ok($crate::host::read_text_file(self.worktree(&worktree)?, &path))
            }

            fn which(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>, binary: String) -> wasmtime::Result<Option<String>> {
                Ok($crate::host::which(self.worktree(&worktree)?, &binary))
            }

            fn shell_env(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>) -> wasmtime::Result<Vec<(String, String)>> {
                Ok(self.worktree(&worktree)?.shell_env.as_ref().clone())
            }

            fn drop(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>) -> wasmtime::Result<()> {
                self.table.delete(worktree)?;
                Ok(())
            }
        }
    };
    ($api:ident, full) => {
        impl $api::HostWorktree for $crate::host::State {
            fn id(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>) -> wasmtime::Result<u64> {
                Ok(self.worktree(&worktree)?.id)
            }

            fn root_path(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>) -> wasmtime::Result<String> {
                Ok(self.worktree(&worktree)?.root.to_string_lossy().into_owned())
            }

            fn read_text_file(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>, path: String) -> wasmtime::Result<Result<String, String>> {
                Ok($crate::host::read_text_file(self.worktree(&worktree)?, &path))
            }

            fn which(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>, binary: String) -> wasmtime::Result<Option<String>> {
                Ok($crate::host::which(self.worktree(&worktree)?, &binary))
            }

            fn shell_env(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>) -> wasmtime::Result<Vec<(String, String)>> {
                Ok(self.worktree(&worktree)?.shell_env.as_ref().clone())
            }

            fn drop(&mut self, worktree: wasmtime::component::Resource<$crate::Worktree>) -> wasmtime::Result<()> {
                self.table.delete(worktree)?;
                Ok(())
            }
        }
    };
}

/// `project` (0.2.0 on).
macro_rules! project_host {
    ($api:ident) => {
        impl $api::HostProject for $crate::host::State {
            fn worktree_ids(&mut self, _project: wasmtime::component::Resource<$crate::host::ProjectResource>) -> wasmtime::Result<Vec<u64>> {
                Ok($crate::host::State::worktree_ids(self))
            }

            fn drop(&mut self, project: wasmtime::component::Resource<$crate::host::ProjectResource>) -> wasmtime::Result<()> {
                self.table.delete(project)?;
                Ok(())
            }
        }
    };
}

/// `key-value-store` (0.1.0 on), handed out only by docs indexing, which is left out.
macro_rules! key_value_store_host {
    ($api:ident) => {
        impl $api::HostKeyValueStore for $crate::host::State {
            fn insert(&mut self, _store: wasmtime::component::Resource<$crate::host::KeyValueStore>, _key: String, _value: String) -> wasmtime::Result<Result<(), String>> {
                Ok(Err("docs indexing is not available in this editor".to_owned()))
            }

            fn drop(&mut self, store: wasmtime::component::Resource<$crate::host::KeyValueStore>) -> wasmtime::Result<()> {
                self.table.delete(store)?;
                Ok(())
            }
        }
    };
}

/// The installation status of 0.0.4 on.
macro_rules! installation_status {
    ($api:ident, $status:expr) => {
        match $status {
            $api::LanguageServerInstallationStatus::CheckingForUpdate => $crate::InstallationStatus::CheckingForUpdate,
            $api::LanguageServerInstallationStatus::Downloading => $crate::InstallationStatus::Downloading,
            $api::LanguageServerInstallationStatus::Failed(message) => $crate::InstallationStatus::Failed(message),
            $api::LanguageServerInstallationStatus::None => $crate::InstallationStatus::None,
        }
    };
}

/// The four download kinds before 0.8.0.
macro_rules! file_kind {
    ($api:ident, $kind:expr) => {
        match $kind {
            $api::DownloadedFileType::Gzip => $crate::work_dir::FileKind::Gzip,
            $api::DownloadedFileType::GzipTar => $crate::work_dir::FileKind::GzipTar,
            $api::DownloadedFileType::Uncompressed => $crate::work_dir::FileKind::Uncompressed,
            $api::DownloadedFileType::Zip => $crate::work_dir::FileKind::Zip,
        }
    };
}

/// The world's own imports of 0.0.6 on: settings, downloads, executables, installation status.
macro_rules! world_imports {
    ($api:ident, $file_kind:expr) => {
        impl $api::ExtensionImports for $crate::host::State {
            fn get_settings(&mut self, location: Option<$api::SettingsLocation>, category: String, key: Option<String>) -> wasmtime::Result<Result<String, String>> {
                Ok($crate::host::State::get_settings(self, location.map(|location| (location.worktree_id, location.path)), &category, key))
            }

            fn download_file(&mut self, url: String, path: String, kind: $api::DownloadedFileType) -> wasmtime::Result<Result<(), String>> {
                let file_kind: fn($api::DownloadedFileType) -> $crate::work_dir::FileKind = $file_kind;
                Ok($crate::host::State::download_file(self, &url, &path, file_kind(kind)))
            }

            fn make_file_executable(&mut self, path: String) -> wasmtime::Result<Result<(), String>> {
                Ok($crate::host::State::make_file_executable(self, &path))
            }

            fn set_language_server_installation_status(&mut self, server: String, status: $api::LanguageServerInstallationStatus) -> wasmtime::Result<()> {
                self.set_installation_status(&server, $crate::wit::installation_status!($api, status));
                Ok(())
            }
        }
    };
}

/// An LSP completion in the version's `lsp` types; `$details` for the versions with label details (0.2.0 on).
macro_rules! completion {
    ($lsp:ident, $completion:expr, $details:tt) => {{
        let completion: $crate::Completion = $completion;
        let kind = completion.kind.map(|kind| match kind {
            1 => $lsp::CompletionKind::Text,
            2 => $lsp::CompletionKind::Method,
            3 => $lsp::CompletionKind::Function,
            4 => $lsp::CompletionKind::Constructor,
            5 => $lsp::CompletionKind::Field,
            6 => $lsp::CompletionKind::Variable,
            7 => $lsp::CompletionKind::Class,
            8 => $lsp::CompletionKind::Interface,
            9 => $lsp::CompletionKind::Module,
            10 => $lsp::CompletionKind::Property,
            11 => $lsp::CompletionKind::Unit,
            12 => $lsp::CompletionKind::Value,
            13 => $lsp::CompletionKind::Enum,
            14 => $lsp::CompletionKind::Keyword,
            15 => $lsp::CompletionKind::Snippet,
            16 => $lsp::CompletionKind::Color,
            17 => $lsp::CompletionKind::File,
            18 => $lsp::CompletionKind::Reference,
            19 => $lsp::CompletionKind::Folder,
            20 => $lsp::CompletionKind::EnumMember,
            21 => $lsp::CompletionKind::Constant,
            22 => $lsp::CompletionKind::Struct,
            23 => $lsp::CompletionKind::Event,
            24 => $lsp::CompletionKind::Operator,
            25 => $lsp::CompletionKind::TypeParameter,
            other => $lsp::CompletionKind::Other(other as i32),
        });
        let insert_text_format = completion.insert_text_format.map(|format| match format {
            1 => $lsp::InsertTextFormat::PlainText,
            2 => $lsp::InsertTextFormat::Snippet,
            other => $lsp::InsertTextFormat::Other(other as i32),
        });
        $crate::wit::completion!(@build $lsp, completion, kind, insert_text_format, $details)
    }};
    (@build $lsp:ident, $completion:ident, $kind:ident, $format:ident, details) => {
        $lsp::Completion {
            detail: $completion.detail,
            insert_text_format: $format,
            kind: $kind,
            label: $completion.label,
            label_details: ($completion.label_detail.is_some() || $completion.label_description.is_some())
                .then_some($lsp::CompletionLabelDetails { description: $completion.label_description, detail: $completion.label_detail }),
        }
    };
    (@build $lsp:ident, $completion:ident, $kind:ident, $format:ident, plain) => {
        $lsp::Completion { detail: $completion.detail, insert_text_format: $format, kind: $kind, label: $completion.label }
    };
}

/// A version's code labels as plain text.
macro_rules! code_labels {
    ($api:ident, $labels:expr) => {
        $labels.map(|labels: Vec<Option<$api::CodeLabel>>| {
            labels
                .into_iter()
                .map(|label| {
                    label.map(|label| {
                        let spans = label.spans.iter().map(|span| match span {
                            $api::CodeLabelSpan::CodeRange(range) => $crate::wit::LabelSpan::Code(range.start, range.end),
                            $api::CodeLabelSpan::Literal(literal) => $crate::wit::LabelSpan::Literal(&literal.text),
                        });
                        $crate::wit::label_text(&label.code, spans, (label.filter_range.start, label.filter_range.end))
                    })
                })
                .collect()
        })
    };
}

/// The exports every version from 0.0.6 on has, taking a language server's id.
macro_rules! language_server_exports {
    () => {
        fn init_extension(&self, store: &mut wasmtime::Store<$crate::host::State>) -> wasmtime::Result<()> {
            self.call_init_extension(store)
        }

        fn language_server_command(&self, store: &mut wasmtime::Store<$crate::host::State>, server: &str, _language: &str, worktree: wasmtime::component::Resource<$crate::Worktree>) -> $crate::wit::Call<$crate::Command> {
            Ok(self.call_language_server_command(store, server, worktree)?.map(|command| $crate::Command { args: command.args, command: command.command, env: command.env }))
        }

        fn language_server_initialization_options(&self, store: &mut wasmtime::Store<$crate::host::State>, server: &str, _language: &str, worktree: wasmtime::component::Resource<$crate::Worktree>) -> $crate::wit::Call<Option<String>> {
            self.call_language_server_initialization_options(store, server, worktree)
        }

        fn language_server_workspace_configuration(&self, store: &mut wasmtime::Store<$crate::host::State>, server: &str, worktree: wasmtime::component::Resource<$crate::Worktree>) -> $crate::wit::Call<Option<String>> {
            self.call_language_server_workspace_configuration(store, server, worktree)
        }
    };
}

/// The additional options of 0.4.0 on.
macro_rules! additional_exports {
    () => {
        fn language_server_additional_initialization_options(&self, store: &mut wasmtime::Store<$crate::host::State>, server: &str, target: &str, worktree: wasmtime::component::Resource<$crate::Worktree>) -> $crate::wit::Call<Option<String>> {
            self.call_language_server_additional_initialization_options(store, server, target, worktree)
        }

        fn language_server_additional_workspace_configuration(&self, store: &mut wasmtime::Store<$crate::host::State>, server: &str, target: &str, worktree: wasmtime::component::Resource<$crate::Worktree>) -> $crate::wit::Call<Option<String>> {
            self.call_language_server_additional_workspace_configuration(store, server, target, worktree)
        }
    };
}

/// The debug adapter exports and the `dap` import of 0.6.0 on, the address types converted by `$to_ip` and
/// `$from_ip`.
macro_rules! dap {
    ($api:ident, $to_ip:expr, $from_ip:expr) => {
        mod dap_conversions {
            use super::$api::zed::extension::dap;

            pub(super) fn template(template: dap::TcpArgumentsTemplate) -> $crate::TcpTemplate {
                let to_ip: fn(_) -> std::net::IpAddr = $to_ip;
                $crate::TcpTemplate { host: template.host.map(to_ip), port: template.port, timeout: template.timeout }
            }

            pub(super) fn wit_template(template: $crate::TcpTemplate) -> dap::TcpArgumentsTemplate {
                let from_ip: fn(std::net::IpAddr) -> _ = $from_ip;
                dap::TcpArgumentsTemplate { host: template.host.map(from_ip), port: template.port, timeout: template.timeout }
            }

            pub(super) fn connection(connection: $crate::TcpConnection) -> dap::TcpArguments {
                let from_ip: fn(std::net::IpAddr) -> _ = $from_ip;
                dap::TcpArguments { host: from_ip(connection.host), port: connection.port, timeout: connection.timeout }
            }

            pub(super) fn request_kind(kind: dap::StartDebuggingRequestArgumentsRequest) -> $crate::DebugRequestKind {
                match kind {
                    dap::StartDebuggingRequestArgumentsRequest::Attach => $crate::DebugRequestKind::Attach,
                    dap::StartDebuggingRequestArgumentsRequest::Launch => $crate::DebugRequestKind::Launch,
                }
            }

            pub(super) fn binary(binary: dap::DebugAdapterBinary) -> $crate::DebugAdapterBinary {
                let to_ip: fn(_) -> std::net::IpAddr = $to_ip;
                $crate::DebugAdapterBinary {
                    arguments: binary.arguments,
                    command: binary.command,
                    configuration: binary.request_args.configuration,
                    connection: binary.connection.map(|connection| $crate::TcpConnection { host: to_ip(connection.host), port: connection.port, timeout: connection.timeout }),
                    cwd: binary.cwd,
                    envs: binary.envs,
                    request: request_kind(binary.request_args.request),
                }
            }

            pub(super) fn definition(definition: $crate::DebugTaskDefinition) -> dap::DebugTaskDefinition {
                dap::DebugTaskDefinition { adapter: definition.adapter, config: definition.config, label: definition.label, tcp_connection: definition.tcp_connection.map(wit_template) }
            }

            pub(super) fn config(config: $crate::DebugConfig) -> dap::DebugConfig {
                let request = match config.request {
                    $crate::DebugRequest::Attach { process_id } => dap::DebugRequest::Attach(dap::AttachRequest { process_id }),
                    $crate::DebugRequest::Launch { args, cwd, envs, program } => dap::DebugRequest::Launch(dap::LaunchRequest { args, cwd, envs, program }),
                };
                dap::DebugConfig { adapter: config.adapter, label: config.label, request, stop_on_entry: config.stop_on_entry }
            }

            pub(super) fn scenario(scenario: dap::DebugScenario) -> $crate::DebugScenario {
                $crate::DebugScenario { adapter: scenario.adapter, config: scenario.config, label: scenario.label, tcp_connection: scenario.tcp_connection.map(template) }
            }
        }

        impl $api::zed::extension::dap::Host for $crate::host::State {
            fn resolve_tcp_template(&mut self, template: $api::zed::extension::dap::TcpArgumentsTemplate) -> wasmtime::Result<Result<$api::zed::extension::dap::TcpArguments, String>> {
                Ok($crate::host::resolve_tcp_template(dap_conversions::template(template)).map(dap_conversions::connection))
            }
        }
    };
}

/// The debug adapter exports, inside an `Api` impl of a version that has `dap!`.
macro_rules! dap_exports {
    () => {
        fn get_dap_binary(&self, store: &mut wasmtime::Store<$crate::host::State>, adapter: &str, definition: $crate::DebugTaskDefinition, user_installed_path: Option<String>, worktree: wasmtime::component::Resource<$crate::Worktree>) -> $crate::wit::Call<$crate::DebugAdapterBinary> {
            Ok(self.call_get_dap_binary(store, adapter, &dap_conversions::definition(definition), user_installed_path.as_deref(), worktree)?.map(dap_conversions::binary))
        }

        fn dap_request_kind(&self, store: &mut wasmtime::Store<$crate::host::State>, adapter: &str, config: String) -> $crate::wit::Call<$crate::DebugRequestKind> {
            Ok(self.call_dap_request_kind(store, adapter, &config)?.map(dap_conversions::request_kind))
        }

        fn dap_config_to_scenario(&self, store: &mut wasmtime::Store<$crate::host::State>, config: $crate::DebugConfig) -> $crate::wit::Call<$crate::DebugScenario> {
            Ok(self.call_dap_config_to_scenario(store, &dap_conversions::config(config))?.map(dap_conversions::scenario))
        }
    };
}

pub(crate) use {additional_exports, code_labels, completion, dap, dap_exports, file_kind, installation_status, key_value_store_host, language_server_exports, project_host, world_imports, worktree_host};
