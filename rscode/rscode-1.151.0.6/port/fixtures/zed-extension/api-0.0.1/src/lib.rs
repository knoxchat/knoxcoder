use zed_extension_api::{self as zed};

struct Fixture;

impl zed::Extension for Fixture {
    fn new() -> Self {
        Fixture
    }

    fn language_server_command(&mut self, config: zed::LanguageServerConfig, worktree: &zed::Worktree) -> zed::Result<zed::Command> {
        let release = zed::latest_github_release("fixture/server", zed::GithubReleaseOptions { require_assets: true, pre_release: false })?;
        let asset = release.assets.first().ok_or("no asset")?;
        zed::download_file(&asset.download_url, "first-server", zed::DownloadedFileType::Gzip)?;
        let tool = worktree.which("fixture-tool").unwrap_or_default();
        Ok(zed::Command { command: "first-server".to_owned(), args: vec![config.name, config.language_name, tool], env: vec![] })
    }
}

zed::register_extension!(Fixture);
