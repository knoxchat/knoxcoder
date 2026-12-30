//! A store that speaks Zed's extension registry API (zed: crates/extension_host/src/extension_store.rs
//! `fetch_extensions_from_api`, `install_extension`): the list of `/extensions`, the latest compatible versions of
//! `/extensions/updates`, every version of `/extensions/{id}`, and the gzip tar of `/extensions/{id}/{version}/download`.
//! An extension is `zed.<id>` by the GitHub owner of its repository; the registry lists only what this host can run.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use serde_json::Value;

use super::vscode::{filter, take_query_filters};
use super::{Asset, ExtensionInfo, GalleryExtension, GalleryVersion, QueryOptions, SortBy, StoreKind, UNDEFINED, download_location};
use crate::request::{Request, Response, request};
use crate::targz::Package;
use crate::zed_manifest;

mod catalog;

/// The public source index. Its reviewed snapshot ships with the editor.
pub(super) const CATALOG_URL: &str = "https://github.com/zed-industries/extensions";

/// The prefix of a Zed extension's id.
pub const ID_PREFIX: &str = "zed.";
/// The newest `extension.toml` schema the host reads (zed: `extension::schema_version_range`).
const MAX_SCHEMA_VERSION: u64 = 1;
/// The wasm API versions the host offers (zed: `wasm_host::wasm_api_version_range`).
const WASM_API_VERSIONS: (semver::Version, semver::Version) = (semver::Version::new(0, 0, 1), semver::Version::new(0, 8, 0));

/// The registry of one zed store.
#[derive(Clone, Debug)]
pub struct ZedStore {
    pub id: String,
    pub publisher_authority: Option<String>,
    pub url: String,
    pub product_version: String,
}

impl ZedStore {
    fn compatibility() -> String {
        let (min, max) = WASM_API_VERSIONS;
        format!("min_schema_version=0&max_schema_version={MAX_SCHEMA_VERSION}&min_wasm_api_version={min}&max_wasm_api_version={max}")
    }

    fn get(&self, url: &str) -> anyhow::Result<Response> {
        let agent = format!("VSCode {} (Code - OSS)", self.product_version);
        let headers = [("Accept", "*/*"), ("User-Agent", agent.as_str())];
        request(&Request { url, method: "GET", headers: &headers, body: None, timeout: Duration::from_secs(60) })
    }

    /// The `data` rows of a registry answer.
    fn rows(&self, path_and_query: &str) -> anyhow::Result<Vec<Value>> {
        if self.url == CATALOG_URL {
            return catalog::rows(path_and_query);
        }
        let answer = self.get(&format!("{}{path_and_query}", self.url))?.as_json()?;
        match answer["data"].as_array() {
            Some(rows) => Ok(rows.clone()),
            None => bail!("The store answered without a list of extensions."),
        }
    }

    /// `query`: the registry's search, which answers up to 1000 extensions by downloads; sorted and paged here. A
    /// `category:` this registry has no kind for, a `tag:` and `featured` find nothing.
    pub fn query(&self, options: &QueryOptions) -> anyhow::Result<(Vec<GalleryExtension>, usize)> {
        let (text, filters) = take_query_filters(&options.text);
        let mut provides = None;
        for (filter_type, value) in filters {
            let kind = match (filter_type, value.as_deref().map(str::to_lowercase).as_deref()) {
                (filter::CATEGORY, Some("themes")) => "themes",
                (filter::CATEGORY, Some("programming languages")) => "languages",
                (filter::CATEGORY, Some("snippets")) => "snippets",
                (filter::CATEGORY, Some("debuggers")) => "debug-adapters",
                _ => return Ok((Vec::new(), 0)),
            };
            if provides.replace(kind).is_some_and(|other| other != kind) {
                return Ok((Vec::new(), 0));
            }
        }
        let text: String = text.trim().chars().take(200).collect();
        let mut path = format!("/extensions?max_schema_version={MAX_SCHEMA_VERSION}&filter={}", encode_component(&text));
        if let Some(kind) = provides {
            path.push_str(&format!("&provides={kind}"));
        }
        let mut extensions: Vec<GalleryExtension> = self.rows(&path)?.iter().filter_map(|row| self.to_extension(row)).collect();
        match options.sort_by {
            Some(SortBy::Title) => extensions.sort_by_key(|extension| extension.display_name.to_lowercase()),
            Some(SortBy::PublishedDate | SortBy::LastUpdatedDate) => extensions.sort_by(|a, b| b.last_updated.cmp(&a.last_updated)),
            _ => {}
        }
        let total = extensions.len();
        let page_size = options.page_size.unwrap_or(50).max(1);
        let page = extensions.into_iter().skip((options.page_number.max(1) - 1) * page_size).take(page_size).collect();
        Ok((page, total))
    }

    /// `getExtensions`: the latest compatible version of each id, or the version an info names.
    pub fn get_extensions(&self, infos: &[ExtensionInfo]) -> anyhow::Result<Vec<GalleryExtension>> {
        let ids: Vec<&str> = infos.iter().filter(|info| info.version.is_none()).filter_map(|info| zed_id(&info.id)).collect();
        let mut found = Vec::new();
        if !ids.is_empty() {
            let rows = self.rows(&format!("/extensions/updates?ids={}&{}", ids.iter().map(|id| encode_component(id)).collect::<Vec<_>>().join(","), Self::compatibility()))?;
            found.extend(rows.iter().filter_map(|row| self.to_extension(row)).filter(|extension| ids.iter().any(|id| id.eq_ignore_ascii_case(&extension.name))));
        }
        for info in infos {
            if let (Some(id), Some(version)) = (zed_id(&info.id), &info.version)
                && let Some(extension) = self.all_versions(id)?.into_iter().find(|extension| &extension.version == version)
            {
                found.push(extension);
            }
        }
        Ok(found)
    }

    /// The version of `id` to install: `version`, or the latest compatible one.
    pub fn installable_extension(&self, id: &str, version: Option<&str>) -> anyhow::Result<GalleryExtension> {
        let info = ExtensionInfo { id: id.into(), uuid: None, version: version.map(Into::into), pre_release: false };
        match (self.get_extensions(&[info])?.into_iter().next(), version) {
            (Some(extension), _) => Ok(extension),
            (None, Some(version)) => bail!("The extension '{id}' cannot be installed because the requested version '{version}' was not found."),
            (None, None) => bail!("The extension '{id}' cannot be installed because it was not found."),
        }
    }

    /// The compatible versions of `id`, newest first, for Install Specific Version.
    pub fn versions(&self, id: &str) -> anyhow::Result<Vec<GalleryVersion>> {
        let mut extensions = self.all_versions(zed_id(id).unwrap_or_default())?;
        extensions.sort_by(|a, b| semver_of(&b.version).cmp(&semver_of(&a.version)));
        Ok(extensions.into_iter().map(|extension| GalleryVersion { version: extension.version, date: extension.last_updated, is_pre_release_version: false, target_platforms: vec![UNDEFINED] }).collect())
    }

    /// Every compatible version of `id`.
    fn all_versions(&self, id: &str) -> anyhow::Result<Vec<GalleryExtension>> {
        if !zed_manifest::is_id(id) {
            return Ok(Vec::new());
        }
        Ok(self.rows(&format!("/extensions/{id}?{}", Self::compatibility()))?.iter().filter_map(|row| self.to_extension(row)).filter(|extension| extension.name.eq_ignore_ascii_case(id)).collect())
    }

    /// Whether the URL answers the registry's search as a Zed registry does: Add Store's probe.
    pub fn answers_queries(&self) -> bool {
        self.rows(&format!("/extensions?max_schema_version={MAX_SCHEMA_VERSION}&filter=a")).is_ok()
    }

    /// A registry row as a gallery extension; None for an invalid id, a version that is not semver (it names a folder),
    /// a version this host cannot run, or an extension that provides only parts the port leaves out, so no search,
    /// lookup, update or install reaches it.
    pub(super) fn to_extension(&self, row: &Value) -> Option<GalleryExtension> {
        let id = row["id"].as_str().filter(|id| zed_manifest::is_id(id))?;
        let version = row["version"].as_str().filter(|version| semver_of(version).is_some())?;
        let provides: Vec<String> = row["provides"].as_array().into_iter().flatten().filter_map(|kind| kind.as_str().map(str::to_owned)).collect();
        if !is_compatible(row) || zed_manifest::provides_only_left_out(&provides) {
            return None;
        }
        let text = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
        let authors: Vec<String> = row["authors"].as_array().into_iter().flatten().filter_map(|author| author.as_str().map(str::to_owned)).collect();
        let repository = row["repository"].as_str().filter(|repository| !repository.is_empty()).map(str::to_owned);
        let owner = repository.as_deref().and_then(github_owner);
        let publisher = owner.clone().or_else(|| authors.first().map(|author| author_name(author).to_owned())).unwrap_or_default();
        let download = format!("{}/extensions/{id}/{version}/download?{}", self.url, Self::compatibility());
        Some(GalleryExtension {
            id: format!("{ID_PREFIX}{id}").to_lowercase(),
            name: id.into(),
            version: version.into(),
            display_name: text("name"),
            publisher_display_name: publisher.clone(),
            publisher,
            publisher_link: owner.map(|owner| format!("https://github.com/{owner}")),
            description: text("description"),
            install_count: row["download_count"].as_f64().unwrap_or_default(),
            categories: zed_manifest::categories(&provides),
            release_date: text("published_at"),
            last_updated: text("published_at"),
            all_target_platforms: vec![UNDEFINED],
            target_platform: UNDEFINED,
            download: Asset { uri: download.clone(), fallback_uri: download },
            repository,
            authors,
            provides,
            store: self.id.clone(),
            publisher_authority: self.publisher_authority.clone(),
            store_kind: StoreKind::Zed,
            ..GalleryExtension::default()
        })
    }

    /// The package of `extension` at its `download_location` in `folder`: two attempts, each checked to be a gzip tar
    /// with `extension.toml`.
    pub fn download(&self, extension: &GalleryExtension, folder: &Path) -> anyhow::Result<PathBuf> {
        let location = download_location(extension, folder)?;
        if self.url == CATALOG_URL {
            return catalog::download(self, extension, &location);
        }
        if std::fs::read(&location).is_ok_and(|bytes| is_package(&bytes)) {
            return Ok(location);
        }
        let mut last_error = None;
        for _ in 0..2 {
            let attempt = self.get(&extension.download.uri).context("Download").and_then(|response| {
                if response.status != 200 {
                    bail!("Expected 200, got back {} instead.", response.status);
                }
                Package::open(&response.body)?.file(zed_manifest::FILE_NAME).context("extension.toml not found in the package")?;
                Ok(response.body)
            });
            match attempt {
                Ok(package) => {
                    std::fs::write(&location, package)?;
                    return Ok(location);
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.expect("two attempts ran"))
    }
}

fn is_package(bytes: &[u8]) -> bool {
    Package::open(bytes).is_ok_and(|package| package.file(zed_manifest::FILE_NAME).is_some())
}

/// The registry id of `zed.<id>`.
pub(super) fn zed_id(id: &str) -> Option<&str> {
    let (prefix, name) = id.split_once('.')?;
    (prefix.eq_ignore_ascii_case(zed_manifest::PUBLISHER) && zed_manifest::is_id(name)).then_some(name)
}

/// A schema this host reads and a wasm API it offers; a package without wasm (a theme) runs anywhere.
fn is_compatible(row: &Value) -> bool {
    let schema = row["schema_version"].as_u64().unwrap_or_default();
    let wasm = match row["wasm_api_version"].as_str() {
        None => true,
        Some(version) => semver::Version::parse(version).is_ok_and(|version| (WASM_API_VERSIONS.0..=WASM_API_VERSIONS.1).contains(&version)),
    };
    schema <= MAX_SCHEMA_VERSION && wasm
}

/// The repository of Zed itself, which holds the extensions Zed's team maintains, each in `extensions/<id>`.
const ZED_REPOSITORY: (&str, &str) = ("zed-industries", "zed");

/// The owner and name of a GitHub repository, from its web URL or its SSH remote (`git@github.com:owner/repo.git`).
fn github_repository(repository: &str) -> Option<(&str, &str)> {
    let path = repository.strip_prefix("git@github.com:").or_else(|| {
        let address = repository.strip_prefix("https://").or_else(|| repository.strip_prefix("http://"))?;
        address.strip_prefix("www.").unwrap_or(address).strip_prefix("github.com/")
    })?;
    let mut parts = path.trim_end_matches('/').split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let valid = |part: &str| !part.is_empty() && part != ".." && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    (valid(owner) && valid(repo) && parts.next().is_none()).then_some((owner, repo))
}

/// The raw `README.md` of the default branch of a Zed extension's GitHub repository, in Zed's own repository the one
/// in the extension's folder; none for another host.
pub fn readme_url(repository: &str, id: &str) -> Option<String> {
    let (owner, repo) = github_repository(repository)?;
    let path = if (owner, repo) == ZED_REPOSITORY { format!("extensions/{id}/README.md") } else { "README.md".to_owned() };
    Some(format!("https://raw.githubusercontent.com/{owner}/{repo}/HEAD/{path}"))
}

/// The README of a Zed extension's page (`id` is Zed's id, without `zed.`): its repository's, else its description.
/// Zed's registry serves none.
pub fn readme(repository: Option<&str>, id: &str, description: &str, product_version: &str) -> String {
    let Some(url) = repository.and_then(|repository| readme_url(repository, id)) else { return description.to_owned() };
    let agent = format!("VSCode {product_version} (Code - OSS)");
    let headers = [("Accept", "text/plain"), ("User-Agent", agent.as_str())];
    match request(&Request { url: &url, method: "GET", headers: &headers, body: None, timeout: Duration::from_secs(60) }) {
        Ok(response) if response.status == 200 => String::from_utf8_lossy(&response.body).into_owned(),
        _ => description.to_owned(),
    }
}

fn semver_of(version: &str) -> Option<semver::Version> {
    semver::Version::parse(version).ok()
}

/// The owner of a GitHub repository.
pub(super) fn github_owner(repository: &str) -> Option<String> {
    github_repository(repository).map(|(owner, _)| owner.to_owned())
}

/// An author without the `<email>` that follows the name.
pub fn author_name(author: &str) -> &str {
    author.split('<').next().unwrap_or_default().trim()
}

/// `encodeURIComponent`.
fn encode_component(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => encoded.push(byte as char),
            byte => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}
