wit_bindgen::generate!({ path: "../../../../native/crates/zed_extensions/wit/since_v0.8.0", world: "extension" });

use zed::extension::dap::{self, IpAddress, StartDebuggingRequestArguments, TcpArgumentsTemplate};

#[link_section = "zed:api-version"]
#[used]
static API_VERSION: [u8; 6] = [0, 0, 0, 8, 0, 0];

const LEFT_OUT: &str = "the fixture does not do this";

struct Fixture;

impl Guest for Fixture {
    fn init_extension() {}

    fn language_server_command(language_server_id: String, worktree: &Worktree) -> Result<Command, String> {
        let location = SettingsLocation { worktree_id: worktree.id(), path: worktree.root_path() };
        let lsp: serde_json::Value = serde_json::from_str(&get_settings(Some(&location), "lsp", Some(&language_server_id))?).map_err(|error| error.to_string())?;
        let tool = worktree.which("fixture-tool").ok_or("no fixture-tool")?;
        Ok(Command { command: tool, args: vec![language_server_id, lsp["settings"]["mode"].as_str().unwrap_or_default().to_owned(), worktree.root_path()], env: vec![] })
    }

    fn language_server_initialization_options(_language_server_id: String, _worktree: &Worktree) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn language_server_workspace_configuration(_language_server_id: String, _worktree: &Worktree) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn language_server_initialization_options_schema(_language_server_id: String, _worktree: &Worktree) -> Option<String> {
        Some(r#"{"properties":{"mode":{"type":"string"}},"type":"object"}"#.to_owned())
    }

    fn language_server_workspace_configuration_schema(_language_server_id: String, _worktree: &Worktree) -> Option<String> {
        None
    }

    fn language_server_additional_initialization_options(_language_server_id: String, _target: String, _worktree: &Worktree) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn language_server_additional_workspace_configuration(_language_server_id: String, _target: String, _worktree: &Worktree) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn labels_for_completions(_language_server_id: String, completions: Vec<Completion>) -> Result<Vec<Option<CodeLabel>>, String> {
        Ok(completions.iter().map(|_| None).collect())
    }

    fn labels_for_symbols(_language_server_id: String, symbols: Vec<Symbol>) -> Result<Vec<Option<CodeLabel>>, String> {
        Ok(symbols.iter().map(|_| None).collect())
    }

    fn complete_slash_command_argument(_command: SlashCommand, _args: Vec<String>) -> Result<Vec<SlashCommandArgumentCompletion>, String> {
        Err(LEFT_OUT.to_owned())
    }

    fn run_slash_command(_command: SlashCommand, _args: Vec<String>, _worktree: Option<&Worktree>) -> Result<SlashCommandOutput, String> {
        Err(LEFT_OUT.to_owned())
    }

    fn context_server_command(_context_server_id: String, _project: &Project) -> Result<Command, String> {
        Err(LEFT_OUT.to_owned())
    }

    fn context_server_configuration(_context_server_id: String, _project: &Project) -> Result<Option<ContextServerConfiguration>, String> {
        Err(LEFT_OUT.to_owned())
    }

    fn suggest_docs_packages(_provider: String) -> Result<Vec<String>, String> {
        Err(LEFT_OUT.to_owned())
    }

    fn index_docs(_provider: String, _package: String, _database: &KeyValueStore) -> Result<(), String> {
        Err(LEFT_OUT.to_owned())
    }

    fn get_dap_binary(_adapter_name: String, config: DebugTaskDefinition, _user_installed_path: Option<String>, _worktree: &Worktree) -> Result<DebugAdapterBinary, String> {
        let template = config.tcp_connection.unwrap_or(TcpArgumentsTemplate { port: None, host: Some(IpAddress::Ipv6((0, 0, 0, 0, 0, 0, 0, 1))), timeout: None });
        let connection = dap::resolve_tcp_template(template)?;
        let request_args = StartDebuggingRequestArguments { configuration: config.config, request: StartDebuggingRequestArgumentsRequest::Launch };
        Ok(DebugAdapterBinary { command: None, arguments: vec![], envs: vec![], cwd: None, connection: Some(connection), request_args })
    }

    fn dap_request_kind(_adapter_name: String, _config: String) -> Result<StartDebuggingRequestArgumentsRequest, String> {
        Ok(StartDebuggingRequestArgumentsRequest::Launch)
    }

    fn dap_config_to_scenario(_config: DebugConfig) -> Result<DebugScenario, String> {
        Err(LEFT_OUT.to_owned())
    }

    fn dap_locator_create_scenario(_locator_name: String, _build_config_template: BuildTaskTemplate, _resolved_label: String, _debug_adapter_name: String) -> Option<DebugScenario> {
        None
    }

    fn run_dap_locator(_locator_name: String, _config: ResolvedTask) -> Result<DebugRequest, String> {
        Err(LEFT_OUT.to_owned())
    }
}

export!(Fixture);
