use zed_extension_api::{self as zed, settings::LspSettings, serde_json::json};

struct Fixture;

impl zed::Extension for Fixture {
    fn new() -> Self {
        Fixture
    }

    fn language_server_command(&mut self, id: &zed::LanguageServerId, worktree: &zed::Worktree) -> zed::Result<zed::Command> {
        let settings = LspSettings::for_worktree(id.as_ref(), worktree)?.settings.unwrap_or_default();
        let release = zed::github_release_by_tag_name("fixture/server", "v1.0.0")?;
        Ok(zed::Command { command: "early-server".to_owned(), args: vec![settings["mode"].as_str().unwrap_or_default().to_owned(), release.version, worktree.root_path()], env: vec![] })
    }

    fn language_server_workspace_configuration(&mut self, _id: &zed::LanguageServerId, _worktree: &zed::Worktree) -> zed::Result<Option<zed::serde_json::Value>> {
        Ok(Some(json!({ "early": true })))
    }

    fn label_for_completion(&self, _id: &zed::LanguageServerId, completion: zed::lsp::Completion) -> Option<zed::CodeLabel> {
        Some(zed::CodeLabel { code: completion.label.clone(), spans: vec![zed::CodeLabelSpan::code_range(0..completion.label.len())], filter_range: (0..completion.label.len()).into() })
    }
}

zed::register_extension!(Fixture);
