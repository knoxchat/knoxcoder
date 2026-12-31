//! platform/update/common/githubReleaseUpdate.ts: the GitHub release of a version, for its notes and its page. The
//! repository is the one of product.json `updateUrl`; another host has neither.

use serde_json::Value;

/// `parseGitHubRepository`: the owner and the name in a URL of github.com or of its API.
fn repository(update_url: &str) -> Option<(String, String)> {
    let url = url::Url::parse(update_url).ok()?;
    let mut parts = url.path_segments()?.filter(|part| !part.is_empty());
    match url.host_str()?.to_lowercase().as_str() {
        "github.com" | "www.github.com" => {}
        "api.github.com" if parts.next() == Some("repos") => {}
        _ => return None,
    }
    let owner = parts.next()?.to_owned();
    let name = parts.next()?;
    Some((owner, name.strip_suffix(".git").unwrap_or(name).to_owned()))
}

/// `normalizeReleaseVersion`: a tag without its `v`.
fn normalized_version(tag: &str) -> Option<&str> {
    let tag = tag.trim();
    let version = tag.strip_prefix(['v', 'V']).unwrap_or(tag);
    (!version.is_empty()).then_some(version)
}

/// `createGitHubReleasePageUrl`: the page of the version's release, the newest one's without a version.
pub fn page_url(update_url: &str, version: &str) -> Option<String> {
    let (owner, name) = repository(update_url)?;
    let page = format!("https://github.com/{owner}/{name}/releases");
    Some(match normalized_version(version) {
        Some(version) => format!("{page}/tag/v{version}"),
        None => format!("{page}/latest"),
    })
}

/// `createGitHubReleaseByTagUrls`: the API's addresses of the version's release, whose tag may have no `v`.
pub fn by_tag_urls(update_url: &str, version: &str) -> Vec<String> {
    let (Some((owner, name)), Some(version)) = (repository(update_url), normalized_version(version)) else { return Vec::new() };
    let tags = format!("https://api.github.com/repos/{owner}/{name}/releases/tags");
    vec![format!("{tags}/v{version}"), format!("{tags}/{version}")]
}

/// updateModal.ts `loadReleaseNotes`: the text of the version's release, none when it has none or cannot be read.
pub fn notes(update_url: &str, version: &str) -> Option<String> {
    let release = by_tag_urls(update_url, version).iter().find_map(|url| match get(url) {
        Ok((status, body)) if (200..300).contains(&status) => serde_json::from_slice::<Value>(&body).ok(),
        _ => None,
    })?;
    Some(release["body"].as_str()?.trim().to_owned()).filter(|body| !body.is_empty())
}

/// updateModal.ts `loadPackageSize`: the length the server names for the download, asked without reading it.
pub fn package_size(url: &str) -> Option<u64> {
    if !url.get(..6)?.eq_ignore_ascii_case("https:") {
        return None;
    }
    super::content_length(&head(url).ok()?).filter(|size| *size > 0)
}

#[cfg(not(test))]
fn get(url: &str) -> anyhow::Result<(u16, Vec<u8>)> {
    super::fetch(url, &["-H", "Accept: application/vnd.github+json", "-H", "X-GitHub-Api-Version: 2022-11-28"])
}

#[cfg(not(test))]
fn head(url: &str) -> anyhow::Result<String> {
    super::fetch_headers(url)
}

#[cfg(test)]
use test_answers::{get, head};

/// Tests have no network: they read what they put here.
#[cfg(test)]
pub mod test_answers {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use anyhow::Context as _;

    thread_local! {
        static ANSWERS: RefCell<HashMap<String, String>> = RefCell::default();
    }

    /// `url` answers `text`: a body to GET, the headers to HEAD.
    pub fn set(url: &str, text: &str) {
        ANSWERS.with_borrow_mut(|answers| answers.insert(url.to_owned(), text.to_owned()));
    }

    pub fn get(url: &str) -> anyhow::Result<(u16, Vec<u8>)> {
        Ok(ANSWERS.with_borrow(|answers| answers.get(url).map_or_else(|| (404, Vec::new()), |text| (200, text.clone().into_bytes()))))
    }

    pub fn head(url: &str) -> anyhow::Result<String> {
        ANSWERS.with_borrow(|answers| answers.get(url).cloned()).context("no answer")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPOSITORY: &str = "https://github.com/knoxchat/knoxcoder";

    // githubReleaseUpdate.test.ts "builds release-by-tag URLs for release notes".
    #[test]
    fn a_version_names_the_addresses_and_the_page_of_its_release() {
        let tags = "https://api.github.com/repos/knoxchat/knoxcoder/releases/tags";
        assert_eq!(by_tag_urls(REPOSITORY, "1.138.2"), [format!("{tags}/v1.138.2"), format!("{tags}/1.138.2")]);
        assert_eq!(by_tag_urls("https://github.com/knoxchat/knoxcoder/releases", "v1.138.2"), [format!("{tags}/v1.138.2"), format!("{tags}/1.138.2")]);
        assert!(by_tag_urls("https://update.example", "1.0.0").is_empty());
        let page = |version| page_url(REPOSITORY, version).unwrap();
        assert_eq!(page("2.3.4"), "https://github.com/knoxchat/knoxcoder/releases/tag/v2.3.4");
        assert_eq!(page("v2.3.4"), "https://github.com/knoxchat/knoxcoder/releases/tag/v2.3.4");
        assert_eq!(page(""), "https://github.com/knoxchat/knoxcoder/releases/latest");
        assert_eq!(page_url("https://update.example", "2.3.4"), None);
    }

    // githubReleaseUpdate.test.ts "parses the KnoxCoder GitHub repository" and its cases of `normalizeReleaseVersion`.
    #[test]
    fn the_repository_is_read_from_a_page_a_clone_and_an_api_address() {
        let knoxcoder = Some(("knoxchat".to_owned(), "knoxcoder".to_owned()));
        for url in [REPOSITORY, "https://github.com/knoxchat/knoxcoder.git", "https://api.github.com/repos/knoxchat/knoxcoder/releases/latest"] {
            assert_eq!(repository(url), knoxcoder, "{url}");
        }
        for url in ["https://update.example/api", "https://github.com/knoxchat", "https://api.github.com/users/knoxchat", ""] {
            assert_eq!(repository(url), None, "{url}");
        }
        assert_eq!(normalized_version("v1.138.2"), Some("1.138.2"));
        assert_eq!(normalized_version("v2.0.0-beta"), Some("2.0.0-beta"));
        assert_eq!(normalized_version(" v "), None);
    }

    #[test]
    fn the_notes_come_from_the_first_tag_that_has_a_release() {
        let [with_v, plain] = by_tag_urls(REPOSITORY, "3.1.0").try_into().unwrap();
        assert_eq!(notes(REPOSITORY, "3.1.0"), None);
        test_answers::set(&plain, r##"{ "body": "\n# Plain\n" }"##);
        assert_eq!(notes(REPOSITORY, "3.1.0").as_deref(), Some("# Plain"));
        test_answers::set(&with_v, r#"{ "body": "  " }"#);
        assert_eq!(notes(REPOSITORY, "3.1.0"), None, "a release without a text has no notes");
    }

    #[test]
    fn the_size_is_the_last_answers_and_only_https_is_asked() {
        let url = "https://github.com/knoxchat/knoxcoder/releases/download/v3.1.0/KnoxCoder-3.1.0-linux-x64.tar.gz";
        test_answers::set(url, "HTTP/2 302\r\ncontent-length: 5\r\nlocation: https://example.com/a\r\n\r\nHTTP/2 200\r\nContent-Length: 1048576\r\n\r\n");
        assert_eq!(package_size(url), Some(1048576));
        let insecure = "http://example.com/a";
        test_answers::set(insecure, "HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n");
        assert_eq!(package_size(insecure), None);
        assert_eq!(package_size("https://example.com/none"), None);
    }
}
