use zed_extension_api::{self as zed, settings::LspSettings, serde_json::json};

struct Fixture;

impl zed::Extension for Fixture {
    fn new() -> Self {
        Fixture
    }

    fn language_server_command(&mut self, id: &zed::LanguageServerId, worktree: &zed::Worktree) -> zed::Result<zed::Command> {
        let lsp = LspSettings::for_worktree(id.as_ref(), worktree)?;
        let mode = lsp.settings.unwrap_or_default()["mode"].as_str().unwrap_or_default().to_owned();
        let tool = worktree.which("fixture-tool").ok_or("no fixture-tool")?;
        let output = zed::process::Command::new(&tool).output()?;
        Ok(zed::Command { command: tool, args: vec![mode, output.status.unwrap_or(-1).to_string()], env: lsp.binary.and_then(|binary| binary.env).map(|env| env.into_iter().collect()).unwrap_or_default() })
    }

    fn language_server_additional_workspace_configuration(&mut self, _id: &zed::LanguageServerId, target: &zed::LanguageServerId, _worktree: &zed::Worktree) -> zed::Result<Option<zed::serde_json::Value>> {
        Ok(Some(json!({ "fromFifth": target.as_ref() })))
    }
}

zed::register_extension!(Fixture);
