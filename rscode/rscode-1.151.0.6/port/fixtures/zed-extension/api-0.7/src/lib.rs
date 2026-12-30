use zed_extension_api::{self as zed, settings::LanguageSettings, settings::LspSettings, serde_json::json};

struct Fixture;

impl zed::Extension for Fixture {
    fn new() -> Self {
        Fixture
    }

    fn language_server_command(&mut self, id: &zed::LanguageServerId, worktree: &zed::Worktree) -> zed::Result<zed::Command> {
        let lsp = LspSettings::for_worktree(id.as_ref(), worktree)?;
        let language = LanguageSettings::for_worktree(Some("TOML"), worktree)?;
        let settings = lsp.settings.unwrap_or_default();
        if settings["trap"] == true {
            panic!("the fixture was asked to trap");
        }
        if settings["spin"] == true {
            let mut turns = 0u64;
            loop {
                turns = std::hint::black_box(turns.wrapping_add(1));
            }
        }
        if settings["fail"] == true {
            return Err("the fixture was asked to fail".to_owned());
        }
        if settings["sleep"] == true {
            zed::process::Command::new("sleep").arg("30").output()?;
        }
        zed::set_language_server_installation_status(id, &zed::LanguageServerInstallationStatus::Downloading);
        let release = zed::latest_github_release("fixture/server", zed::GithubReleaseOptions { require_assets: true, pre_release: false })?;
        let asset = release.assets.first().ok_or("no asset")?;
        let folder = format!("server-{}", release.version);
        let binary = format!("{folder}/server");
        zed::download_file(&asset.download_url, &binary, zed::DownloadedFileType::Gzip)?;
        zed::make_file_executable(&binary)?;
        zed::set_language_server_installation_status(id, &zed::LanguageServerInstallationStatus::None);
        let text = worktree.read_text_file("fixture.txt")?;
        let tool = worktree.which("fixture-tool").unwrap_or_default();
        let shell = worktree.shell_env().into_iter().find(|(key, _)| key == "FIXTURE_SHELL").map(|(_, value)| value).unwrap_or_default();
        let output = zed::process::Command::new("echo").arg("run").output()?;
        let ran = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let downloaded = std::fs::read_to_string(&binary).map_err(|error| error.to_string())?;
        Ok(zed::Command {
            command: binary,
            args: vec![text.trim().to_owned(), tool, shell, ran, downloaded.trim().to_owned(), release.version],
            env: vec![
                ("ARGUMENTS".to_owned(), lsp.binary.and_then(|binary| binary.arguments).unwrap_or_default().join(" ")),
                ("TAB_SIZE".to_owned(), language.tab_size.to_string()),
            ],
        })
    }

    fn language_server_initialization_options(&mut self, _id: &zed::LanguageServerId, _worktree: &zed::Worktree) -> zed::Result<Option<zed::serde_json::Value>> {
        Ok(Some(json!({ "list": [1], "nested": { "extension": true, "user": false } })))
    }

    fn language_server_workspace_configuration(&mut self, id: &zed::LanguageServerId, worktree: &zed::Worktree) -> zed::Result<Option<zed::serde_json::Value>> {
        let settings = LspSettings::for_worktree(id.as_ref(), worktree)?.settings;
        Ok(Some(json!({ "fixture": settings })))
    }

    fn language_server_additional_initialization_options(&mut self, id: &zed::LanguageServerId, target: &zed::LanguageServerId, worktree: &zed::Worktree) -> zed::Result<Option<zed::serde_json::Value>> {
        if LspSettings::for_worktree(id.as_ref(), worktree)?.settings.unwrap_or_default()["fail"] == true {
            return Err("the fixture was asked to fail".to_owned());
        }
        Ok((target.as_ref() == "other-ls").then(|| json!({ "list": [2], "fromFixture": true })))
    }

    fn label_for_completion(&self, _id: &zed::LanguageServerId, completion: zed::lsp::Completion) -> Option<zed::CodeLabel> {
        let code = format!("fn {}()", completion.label);
        let name = 3..3 + completion.label.len();
        Some(zed::CodeLabel {
            filter_range: (0..completion.label.len()).into(),
            spans: vec![zed::CodeLabelSpan::code_range(name), zed::CodeLabelSpan::literal(format!(": {}", completion.detail.unwrap_or_default()), None)],
            code,
        })
    }

    fn get_dap_binary(&mut self, _adapter: String, config: zed::DebugTaskDefinition, user_installed_path: Option<String>, _worktree: &zed::Worktree) -> zed::Result<zed::DebugAdapterBinary> {
        let connection = zed::resolve_tcp_template(config.tcp_connection.unwrap_or(zed::TcpArgumentsTemplate { host: None, port: None, timeout: Some(4000) }))?;
        let parsed: zed::serde_json::Value = zed::serde_json::from_str(&config.config).map_err(|error| error.to_string())?;
        Ok(zed::DebugAdapterBinary {
            arguments: vec!["--port".to_owned(), connection.port.to_string()],
            command: Some(user_installed_path.unwrap_or_else(|| "adapter/run".to_owned())),
            connection: Some(connection),
            cwd: None,
            envs: vec![],
            request_args: zed::StartDebuggingRequestArguments { configuration: config.config, request: self.dap_request_kind(config.adapter, parsed)? },
        })
    }

    fn dap_request_kind(&mut self, _adapter: String, config: zed::serde_json::Value) -> zed::Result<zed::StartDebuggingRequestArgumentsRequest> {
        match config["request"].as_str() {
            Some("attach") => Ok(zed::StartDebuggingRequestArgumentsRequest::Attach),
            Some("launch") => Ok(zed::StartDebuggingRequestArgumentsRequest::Launch),
            _ if config.get("processId").is_some() => Ok(zed::StartDebuggingRequestArgumentsRequest::Attach),
            _ => Err("the configuration has no request".to_owned()),
        }
    }
}

zed::register_extension!(Fixture);
