use zed_extension_api::{self as zed, settings::LspSettings, serde_json::json};

struct Fixture;

impl zed::Extension for Fixture {
    fn new() -> Self {
        Fixture
    }

    fn language_server_command(&mut self, id: &zed::LanguageServerId, worktree: &zed::Worktree) -> zed::Result<zed::Command> {
        let settings = LspSettings::for_worktree(id.as_ref(), worktree)?.settings.unwrap_or_default();
        let release = zed::latest_github_release("fixture/server", zed::GithubReleaseOptions { require_assets: true, pre_release: false })?;
        let asset = release.assets.first().ok_or("no asset")?;
        zed::download_file(&asset.download_url, "sixth/server", zed::DownloadedFileType::Gzip)?;
        zed::make_file_executable("sixth/server")?;
        let tool = worktree.which("fixture-tool").unwrap_or_default();
        Ok(zed::Command { command: "sixth/server".to_owned(), args: vec![id.as_ref().to_owned(), settings["mode"].as_str().unwrap_or_default().to_owned(), tool, worktree.root_path()], env: vec![] })
    }

    fn language_server_workspace_configuration(&mut self, id: &zed::LanguageServerId, worktree: &zed::Worktree) -> zed::Result<Option<zed::serde_json::Value>> {
        Ok(Some(json!({ "sixth": LspSettings::for_worktree(id.as_ref(), worktree)?.settings })))
    }

    fn label_for_completion(&self, _id: &zed::LanguageServerId, completion: zed::lsp::Completion) -> Option<zed::CodeLabel> {
        let text = format!("{} {}", completion.label, completion.detail.unwrap_or_default());
        Some(zed::CodeLabel { code: text.clone(), spans: vec![zed::CodeLabelSpan::code_range(0..text.len())], filter_range: (0..completion.label.len()).into() })
    }
}

zed::register_extension!(Fixture);
