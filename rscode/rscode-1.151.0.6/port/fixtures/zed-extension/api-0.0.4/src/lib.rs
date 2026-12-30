use zed_extension_api::{self as zed};

struct Fixture;

impl zed::Extension for Fixture {
    fn new() -> Self {
        Fixture
    }

    fn language_server_command(&mut self, config: zed::LanguageServerConfig, worktree: &zed::Worktree) -> zed::Result<zed::Command> {
        zed::set_language_server_installation_status(&config.name, &zed::LanguageServerInstallationStatus::CheckingForUpdate);
        let release = zed::latest_github_release("fixture/server", zed::GithubReleaseOptions { require_assets: true, pre_release: false })?;
        let asset = release.assets.first().ok_or("no asset")?;
        zed::download_file(&asset.download_url, "fourth/server", zed::DownloadedFileType::Gzip)?;
        zed::set_language_server_installation_status(&config.name, &zed::LanguageServerInstallationStatus::None);
        let tool = worktree.which("fixture-tool").unwrap_or_default();
        Ok(zed::Command { command: "fourth/server".to_owned(), args: vec![config.name, config.language_name, tool], env: vec![] })
    }

    fn language_server_initialization_options(&mut self, config: zed::LanguageServerConfig, _worktree: &zed::Worktree) -> zed::Result<Option<String>> {
        Ok(Some(format!("{{\"server\":\"{}\"}}", config.name)))
    }
}

zed::register_extension!(Fixture);
