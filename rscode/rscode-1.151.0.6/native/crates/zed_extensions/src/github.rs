//! `latest-github-release` and `github-release-by-tag-name` through GitHub's REST API. Unauthenticated it allows 60
//! requests an hour; a `GITHUB_TOKEN` or `GH_TOKEN` in the environment raises that, as GitHub's own tools read them.

use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Release {
    pub assets: Vec<Asset>,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Asset {
    pub digest: Option<String>,
    pub download_url: String,
    pub name: String,
}

/// The newest release of `repo` (`owner/name`) that has assets if `require_assets`, and is no pre-release unless
/// `pre_release`.
pub(crate) fn latest_release(api: &str, repo: &str, require_assets: bool, pre_release: bool) -> Result<Release, String> {
    let releases = fetch(&format!("{api}/repos/{repo}/releases?per_page=100"))?;
    let releases = releases.as_array().ok_or_else(|| format!("{repo}: GitHub answered no list of releases"))?;
    releases
        .iter()
        .filter(|release| pre_release || release["prerelease"] != true)
        .filter(|release| release["draft"] != true)
        .map(release)
        .find(|release| !require_assets || !release.assets.is_empty())
        .ok_or_else(|| format!("no release found in {repo}"))
}

pub(crate) fn release_by_tag(api: &str, repo: &str, tag: &str) -> Result<Release, String> {
    fetch(&format!("{api}/repos/{repo}/releases/tags/{tag}")).map(|value| release(&value))
}

fn fetch(url: &str) -> Result<Value, String> {
    let token = ["GITHUB_TOKEN", "GH_TOKEN"].iter().find_map(|name| std::env::var(name).ok().filter(|token| !token.is_empty()));
    let authorization = token.map(|token| format!("Bearer {token}"));
    let user_agent = exthost::product_name().replace(' ', "-");
    let mut headers = vec![("Accept", "application/vnd.github+json"), ("User-Agent", user_agent.as_str())];
    if let Some(authorization) = &authorization {
        headers.push(("Authorization", authorization));
    }
    let body = crate::http::get(url, &headers)?;
    serde_json::from_slice(&body).map_err(|error| format!("{url}: {error}"))
}

fn release(value: &Value) -> Release {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let assets = value["assets"].as_array().map(Vec::as_slice).unwrap_or_default();
    Release {
        assets: assets
            .iter()
            .map(|asset| Asset { digest: asset["digest"].as_str().map(str::to_owned), download_url: text(&asset["browser_download_url"]), name: text(&asset["name"]) })
            .collect(),
        version: text(&value["tag_name"]),
    }
}
