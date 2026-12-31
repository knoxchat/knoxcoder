//! RSCode's signed, static counterpart to extensionGalleryService.ts query and download.
//! Only the signed payload supplies package URLs. Store settings supply the trust anchor.
use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::vscode::{filter, take_query_filters};
use super::*;
use crate::zip::Archive;

const INDEX_LIMIT: u64 = 8 << 20;
const VSIX_LIMIT: u64 = 256 << 20;

fn digest(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn hex(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 || !value.bytes().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) {
        return None;
    }
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(bytes)
}

fn key(pin: &str) -> Option<VerifyingKey> {
    VerifyingKey::from_bytes(&hex(pin)?).ok().filter(|k| !k.is_weak())
}

pub(super) fn pin(kind: StoreKind, entry: &Value) -> Result<Option<String>, String> {
    if kind != StoreKind::Static {
        return Ok(None);
    }
    entry["publicKey"]
        .as_str()
        .filter(|pin| key(pin).is_some())
        .map(|pin| Some(pin.to_owned()))
        .ok_or_else(|| "static registries require a lowercase hex Ed25519 publicKey.".into())
}

pub(super) fn identity(store: &Store) -> String {
    format!("static:{}", digest(format!("{}\0{}\0{}", store.id, store.url, store.public_key.as_deref().unwrap_or_default()).as_bytes()))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Envelope {
    key_id: String,
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalog {
    schema_version: u32,
    registry_id: String,
    revision: u64,
    expires_at: String,
    extensions: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    id: String,
    display_name: String,
    description: String,
    categories: Vec<String>,
    icon: Option<String>,
    readme: Option<String>,
    changelog: Option<String>,
    #[serde(deserialize_with = "supported_versions")]
    versions: Vec<Release>,
}

// Future package formats need not have VSIX-specific fields. Read the discriminator first.
fn supported_versions<'de, D: serde::Deserializer<'de>>(input: D) -> Result<Vec<Release>, D::Error> {
    use serde::de::Error;
    let mut releases = Vec::new();
    for value in Vec::<Value>::deserialize(input)? {
        let kind = value["packageType"].as_str().filter(|s| !s.is_empty()).ok_or_else(|| D::Error::custom("Missing packageType"))?;
        if kind == "vsix" {
            releases.push(serde_json::from_value(value).map_err(D::Error::custom)?);
        }
    }
    Ok(releases)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Release {
    version: String,
    package_type: String,
    engines: Engines,
    target_platform: String,
    pre_release: bool,
    url: String,
    sha256: String,
    signature: String,
    #[serde(default)]
    dependencies: Vec<String>,
    #[serde(default)]
    extension_pack: Vec<String>,
    runtime: Option<String>,
    readme: Option<String>,
    changelog: Option<String>,
    #[serde(skip)]
    parsed: Option<semver::Version>,
    #[serde(skip)]
    minimum: [u64; 4],
}

#[derive(Deserialize)]
struct Engines {
    rscode: String,
}

fn version(text: &str) -> Option<[u64; 4]> {
    let mut parts = text.split('.');
    let mut numbers = [0; 4];
    for n in &mut numbers {
        let part = parts.next()?;
        if !part.bytes().all(|b| b.is_ascii_digit()) || (part.starts_with('0') && part.len() > 1) {
            return None;
        }
        *n = part.parse().ok()?;
    }
    parts.next().is_none().then_some(numbers)
}

fn product_version(text: &str) -> Option<[u64; 4]> {
    let text = text.strip_suffix("-insider").unwrap_or(text);
    if text.matches('.').count() == 2 {
        static RELEASE: OnceLock<Option<u64>> = OnceLock::new();
        let release = (*RELEASE.get_or_init(|| serde_json::from_str::<Value>(include_str!("../../../../../port/product.json")).ok()?["release"].as_u64()))?;
        version(&format!("{text}.{release}"))
    } else {
        version(text)
    }
}

/// Applies to sideloaded VSIXs and restored profiles as well as registry installations.
pub(crate) fn check_engine(manifest: &Value, product: &str) -> Result<()> {
    if let Some(engine) = manifest["engines"].get("rscode") {
        let minimum = engine.as_str().and_then(|s| s.strip_prefix(">=")).and_then(version).context("Invalid engines.rscode")?;
        ensure!(product_version(product).is_some_and(|build| build >= minimum), "Extension requires KnoxCoder {engine}");
    }
    Ok(())
}

/// Only verified catalog rows can supply this proof to the installer.
#[derive(Clone, Debug, PartialEq)]
pub struct RegistryPackage {
    revision: u64,
    expires: SystemTime,
    index_hash: String,
    signature: String,
    sha256: String,
    runtime: Option<String>,
    source: String,
    key: String,
}

/// A pane keeps this handle while paging, even if a different query refreshes the store.
#[derive(Clone)]
pub struct PageSnapshot(String, Arc<Snapshot>);

impl PartialEq for PageSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0 && Arc::ptr_eq(&self.1, &other.1)
    }
}

impl std::fmt::Debug for PageSnapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("PageSnapshot").field(&self.1.catalog.revision).finish()
    }
}

struct Snapshot {
    catalog: Catalog,
    hash: String,
    expires: SystemTime,
    etag: Option<String>,
    modified: Option<String>,
}

fn signature(text: &str) -> Result<Signature> {
    Ok(Signature::from_slice(&STANDARD.decode(text)?)?)
}

fn verify(bytes: &[u8], key: &VerifyingKey) -> Result<Snapshot> {
    ensure!(bytes.len() as u64 <= INDEX_LIMIT, "Registry index too large");
    let envelope: Envelope = serde_json::from_slice(bytes)?;
    ensure!(envelope.key_id == digest(key.as_bytes()), "Wrong registry key");
    let payload = STANDARD.decode(envelope.payload)?;
    key.verify_strict(&payload, &signature(&envelope.signature)?)?;
    let mut catalog: Catalog = serde_json::from_slice(&payload)?;
    ensure!(catalog.schema_version == 1 && catalog.revision > 0 && is_store_id(&catalog.registry_id), "Invalid registry header");
    let expires: SystemTime = chrono::DateTime::parse_from_rfc3339(&catalog.expires_at)?.into();
    ensure!(expires > SystemTime::now(), "Expired registry");
    let mut ids = HashSet::new();
    for entry in &mut catalog.extensions {
        ensure!(is_extension_identifier(&entry.id) && ids.insert(entry.id.to_ascii_lowercase()), "Duplicate or invalid extension id");
        ensure!(entry.icon.as_deref().is_none_or(is_store_url), "Invalid icon URL");
        let mut releases = HashSet::new();
        for release in &mut entry.versions {
            release.parsed = Some(semver::Version::parse(&release.version)?);
            ensure!(releases.insert((&release.version, &release.target_platform)), "Duplicate release");
            release.minimum = release.engines.rscode.strip_prefix(">=").and_then(version).context("Invalid engines.rscode")?;
            ensure!(is_store_url(&release.url) && hex(&release.sha256).is_some(), "Invalid package URL or digest");
            signature(&release.signature)?;
            ensure!(release.dependencies.iter().chain(&release.extension_pack).all(|id| is_extension_identifier(id)), "Invalid dependency");
        }
        entry.versions.sort_by(|a, b| b.parsed.cmp(&a.parsed).then_with(|| (b.target_platform == CURRENT_TARGET_PLATFORM).cmp(&(a.target_platform == CURRENT_TARGET_PLATFORM))));
    }
    Ok(Snapshot { catalog, hash: digest(&payload), expires, etag: None, modified: None })
}

fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_added_extension(format!("{}.tmp", getrandom::u64()?));
    let mut file = File::create_new(&tmp)?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if let Err(error) = result.and_then(|_| fs::rename(&tmp, path)) {
        let _ = fs::remove_file(tmp);
        return Err(error.into());
    }
    Ok(())
}

// The lease covers the read, comparison and atomic rename across windows and CLI processes.
fn accept(root: &Path, source: &str, snapshot: &Snapshot) -> Result<()> {
    fs::create_dir_all(root)?;
    let path = root.join(source.trim_start_matches("static:"));
    let lease = File::options().create(true).truncate(false).read(true).write(true).open(path.with_extension("lock"))?;
    lease.lock()?;
    ensure!(snapshot.expires > SystemTime::now(), "Expired registry");
    let revision = snapshot.catalog.revision;
    match fs::read(&path) {
        Ok(bytes) => {
            let (last, hash): (u64, String) = serde_json::from_slice(&bytes)?;
            ensure!(revision >= last, "Registry rollback");
            if revision == last {
                ensure!(snapshot.hash == hash, "Conflicting registry revision");
                return Ok(());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    replace(&path, &serde_json::to_vec(&(revision, &snapshot.hash))?)
}

fn state_dir() -> Result<PathBuf> {
    #[cfg(test)]
    return Ok(std::env::temp_dir().join(format!("registry-tests-{}", std::process::id())));
    #[cfg(not(test))]
    Ok(std::env::home_dir().context("No home for registry state")?.join(".knoxcoder/registries"))
}

fn get(url: &str, previous: Option<&Arc<Snapshot>>, limit: u64) -> Result<ureq::http::Response<ureq::Body>> {
    ensure!(is_store_url(url), "Invalid registry URL");
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(if limit == INDEX_LIMIT { 15 } else { 60 }))).max_redirects(0).build().new_agent();
    let mut request = agent.get(url);
    if let Some(snapshot) = previous {
        if let Some(etag) = &snapshot.etag {
            request = request.header("If-None-Match", etag);
        }
        if let Some(modified) = &snapshot.modified {
            request = request.header("If-Modified-Since", modified);
        }
    }
    Ok(request.call()?)
}

fn fetch(store: &Store, previous: Option<&Arc<Snapshot>>) -> Result<Arc<Snapshot>> {
    let key = store.public_key.as_deref().and_then(key).context("Invalid registry pin")?;
    let mut response = get(&store.url, previous, INDEX_LIMIT)?;
    if response.status() == 304 {
        return previous.cloned().context("No cached registry");
    }
    ensure!(response.status() == 200, "Registry returned {}", response.status());
    let mut snapshot = verify(&response.body_mut().with_config().limit(INDEX_LIMIT).read_to_vec()?, &key)?;
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    snapshot.etag = header("etag");
    snapshot.modified = header("last-modified");
    Ok(Arc::new(snapshot))
}

pub(super) fn probe(url: &str, _product_version: &str, public_key: &str) -> Result<String> {
    let mut store = Store {
        id: String::new(),
        name: String::new(),
        kind: StoreKind::Static,
        url: url.into(),
        enabled: true,
        verify: Verify::Gallery,
        origin: Origin::User,
        public_key: Some(public_key.into()),
    };
    let snapshot = fetch(&store, None)?;
    store.id.clone_from(&snapshot.catalog.registry_id);
    accept(&state_dir()?, &identity(&store), &snapshot)?;
    Ok(store.id)
}

pub(super) struct Registry {
    store: Store,
    build: Option<[u64; 4]>,
    cache: Cache,
}

// One timer per active store list, started on first use. Dropping the list disconnects
// the channel, so a removed registry never starts a new refresh on an old timer.
#[derive(Clone, Debug, Default)]
pub(super) struct Cache(Arc<OnceLock<ActiveCache>>);

struct Cached {
    store: Store,
    source: String,
    snapshot: Arc<Snapshot>,
    refresh_at: Option<SystemTime>,
}

impl Cached {
    fn new(store: &Store, source: String, snapshot: Arc<Snapshot>) -> Self {
        let remaining = snapshot.expires.duration_since(SystemTime::now()).unwrap_or_default();
        let refresh_at = snapshot.expires - (remaining / 2).min(Duration::from_secs(300));
        Self { store: store.clone(), source, snapshot, refresh_at: Some(refresh_at) }
    }
}

type Entries = Arc<Mutex<VecDeque<Cached>>>;

struct ActiveCache {
    entries: Entries,
    wake: mpsc::SyncSender<()>,
}

impl std::fmt::Debug for ActiveCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ActiveCache")
    }
}

impl ActiveCache {
    fn new() -> Self {
        let entries = Entries::default();
        let (wake, rx) = mpsc::sync_channel(1);
        let shared = entries.clone();
        std::thread::spawn(move || {
            loop {
                let next = shared.lock().unwrap().iter().filter_map(|item| item.refresh_at).min();
                let wait = next.map(|t| t.duration_since(SystemTime::now()).unwrap_or_default()).unwrap_or(Duration::from_secs(3600));
                match rx.recv_timeout(wait) {
                    Ok(()) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                let (store, previous) = {
                    let mut cache = shared.lock().unwrap();
                    let Some(item) = cache.iter_mut().find(|item| item.refresh_at.is_some_and(|t| t <= SystemTime::now())) else { continue };
                    item.refresh_at = None;
                    (item.store.clone(), item.snapshot.clone())
                };
                let source = identity(&store);
                let Ok(snapshot) = fetch(&store, Some(&previous)) else { continue };
                if snapshot.catalog.registry_id != store.id || snapshot.expires <= previous.expires || state_dir().and_then(|root| accept(&root, &source, &snapshot)).is_err() {
                    continue;
                }
                let mut cache = shared.lock().unwrap();
                if let Some(item) = cache.iter_mut().find(|item| Arc::ptr_eq(&item.snapshot, &previous)) {
                    *item = Cached::new(&store, source, snapshot);
                }
            }
        });
        Self { entries, wake }
    }
}

impl Registry {
    pub fn new(store: &Store, product: &str, cache: &Cache) -> Self {
        Self { store: store.clone(), build: product_version(product), cache: cache.clone() }
    }

    fn snapshot(&self, refresh: bool) -> Result<Arc<Snapshot>> {
        let source = identity(&self.store);
        let active = self.cache.0.get_or_init(ActiveCache::new);
        let previous = active.entries.lock().unwrap().iter().find(|item| item.source == source).map(|item| item.snapshot.clone());
        let snapshot = match previous {
            Some(snapshot) if !refresh && snapshot.expires > SystemTime::now() => snapshot,
            other => fetch(&self.store, other.as_ref())?,
        };
        ensure!(snapshot.catalog.registry_id == self.store.id, "Wrong registry id");
        accept(&state_dir()?, &source, &snapshot)?;
        let mut cache = active.entries.lock().unwrap();
        if !cache.iter().any(|item| Arc::ptr_eq(&item.snapshot, &snapshot)) {
            cache.retain(|item| item.source != source);
            cache.push_front(Cached::new(&self.store, source, snapshot.clone()));
            cache.truncate(4);
            let _ = active.wake.try_send(());
        }
        Ok(snapshot)
    }

    fn compatible(&self, release: &Release, preview: bool) -> bool {
        release.package_type == "vsix"
            && (preview || !release.pre_release)
            && matches!(release.target_platform.as_str(), UNIVERSAL | CURRENT_TARGET_PLATFORM)
            && self.build.is_some_and(|build| build >= release.minimum)
            && matches!(release.runtime.as_deref(), None | Some("javascript" | "wasm"))
    }

    fn select<'a>(&self, entry: &'a Entry, exact: Option<&str>, preview: bool) -> Option<&'a Release> {
        entry.versions.iter().find(|r| self.compatible(r, preview || exact.is_some()) && exact.is_none_or(|v| v == r.version))
    }

    fn row(&self, snapshot: &Snapshot, entry: &Entry, release: &Release) -> GalleryExtension {
        let (publisher, name) = entry.id.split_once('.').unwrap();
        let asset = |uri: &String| Asset { uri: uri.clone(), ..Default::default() };
        GalleryExtension {
            store_kind: StoreKind::Static,
            store: self.store.id.clone(),
            publisher_authority: self.store.publisher_authority(),
            id: entry.id.clone(),
            name: name.into(),
            publisher: publisher.into(),
            publisher_display_name: publisher.into(),
            display_name: entry.display_name.clone(),
            description: entry.description.clone(),
            categories: entry.categories.clone(),
            version: release.version.clone(),
            target_platform: release.platform(),
            all_target_platforms: vec![release.platform()],
            is_pre_release_version: release.pre_release,
            has_pre_release_version: entry.versions.iter().any(|r| r.pre_release && self.compatible(r, true)),
            engine: release.engines.rscode.clone(),
            dependencies: release.dependencies.clone(),
            extension_pack: release.extension_pack.clone(),
            icon: entry.icon.as_ref().map(asset),
            readme: release.readme.as_ref().or(entry.readme.as_ref()).map(|_| Asset::default()),
            changelog: release.changelog.as_ref().or(entry.changelog.as_ref()).map(|_| Asset::default()),
            download: asset(&release.url),
            is_signed: true,
            public_key: self.store.public_key.clone(),
            registry_package: Some(Arc::new(RegistryPackage {
                revision: snapshot.catalog.revision,
                expires: snapshot.expires,
                index_hash: snapshot.hash.clone(),
                signature: release.signature.clone(),
                sha256: release.sha256.clone(),
                runtime: release.runtime.clone(),
                source: identity(&self.store),
                key: self.store.public_key.clone().unwrap_or_default(),
            })),
            ..Default::default()
        }
    }

    pub fn query(&self, options: &QueryOptions, cursor: &mut Option<PageSnapshot>) -> Result<(Vec<GalleryExtension>, usize)> {
        let source = identity(&self.store);
        let snapshot = match cursor {
            Some(PageSnapshot(id, saved)) if options.page_number > 1 && *id == source => {
                ensure!(saved.expires > SystemTime::now(), "Expired registry");
                saved.clone()
            }
            _ => self.snapshot(options.page_number <= 1)?,
        };
        let (text, filters) = take_query_filters(&options.text);
        let text = text.trim().to_lowercase();
        let mut entries: Vec<_> = snapshot
            .catalog
            .extensions
            .iter()
            .filter(|e| {
                filters.iter().all(|(kind, value)| *kind == filter::CATEGORY && value.as_ref().is_some_and(|v| e.categories.iter().any(|c| c.eq_ignore_ascii_case(v))))
                    && (text.is_empty() || [&e.id, &e.display_name, &e.description].iter().any(|s| s.to_lowercase().contains(&text)))
            })
            .filter_map(|e| self.select(e, None, options.include_pre_release).map(|r| (e, r)))
            .collect();
        match options.sort_by {
            Some(SortBy::Title) => entries.sort_by_cached_key(|(e, _)| e.display_name.to_lowercase()),
            Some(SortBy::PublisherName) => entries.sort_by_cached_key(|(e, _)| e.id.to_lowercase()),
            _ => {}
        }
        if options.sort_order == Some(2) {
            entries.reverse();
        }
        let total = entries.len();
        let size = options.page_size.unwrap_or(50).max(1);
        let start = options.page_number.saturating_sub(1).saturating_mul(size);
        *cursor = (start.saturating_add(size) < total).then(|| PageSnapshot(source, snapshot.clone()));
        Ok((entries.into_iter().skip(start).take(size).map(|(e, r)| self.row(&snapshot, e, r)).collect(), total))
    }

    pub fn get_extensions(&self, infos: &[ExtensionInfo]) -> Result<Vec<GalleryExtension>> {
        let snapshot = self.snapshot(true)?;
        Ok(infos
            .iter()
            .filter_map(|info| {
                let entry = snapshot.catalog.entry(&info.id)?;
                self.select(entry, info.version.as_deref(), info.pre_release).map(|r| self.row(&snapshot, entry, r))
            })
            .collect())
    }

    pub fn installable(&self, id: &str, exact: Option<&str>, preview: bool) -> Result<GalleryExtension> {
        let snapshot = self.snapshot(true)?;
        let entry = snapshot.catalog.entry(id).with_context(|| format!("Extension '{id}' not found"))?;
        let release = self.select(entry, exact, preview).with_context(|| format!("No compatible release of '{id}'"))?;
        Ok(self.row(&snapshot, entry, release))
    }

    pub fn versions(&self, id: &str, preview: bool) -> Result<Vec<GalleryVersion>> {
        let snapshot = self.snapshot(true)?;
        let mut versions: Vec<GalleryVersion> = Vec::new();
        if let Some(entry) = snapshot.catalog.entry(id) {
            for release in entry.versions.iter().filter(|r| self.compatible(r, preview)) {
                if let Some(version) = versions.last_mut().filter(|v| v.version == release.version) {
                    version.target_platforms.push(release.platform());
                } else {
                    versions.push(GalleryVersion {
                        version: release.version.clone(),
                        date: String::new(),
                        is_pre_release_version: release.pre_release,
                        target_platforms: vec![release.platform()],
                    });
                }
            }
        }
        Ok(versions)
    }

    pub fn dependencies(&self, id: &str, deps: &[String], pack: &[String], installed: &[ScannedExtension], preview: bool) -> Result<Vec<GalleryExtension>> {
        let snapshot = self.snapshot(false)?;
        let mut seen: HashSet<_> = installed.iter().map(|e| e.id.to_ascii_lowercase()).collect();
        seen.insert(id.to_ascii_lowercase());
        let mut queue: VecDeque<_> = deps.iter().chain(pack).collect();
        let mut rows = Vec::new();
        while let Some(id) = queue.pop_front() {
            if !seen.insert(id.to_ascii_lowercase()) {
                continue;
            }
            let entry = snapshot.catalog.entry(id).with_context(|| format!("Missing dependency '{id}'"))?;
            let release = self.select(entry, None, preview).with_context(|| format!("Incompatible dependency '{id}'"))?;
            queue.extend(release.dependencies.iter().chain(&release.extension_pack));
            rows.push(self.row(&snapshot, entry, release));
        }
        Ok(rows)
    }

    pub fn details(&self, row: &GalleryExtension, changelog: bool) -> Result<String> {
        let snapshot = self.snapshot(false)?;
        let entry = snapshot.catalog.entry(&row.id).context("Extension removed")?;
        let release = self.select(entry, Some(&row.version), true).context("Release removed")?;
        let text = if changelog { release.changelog.as_ref().or(entry.changelog.as_ref()) } else { release.readme.as_ref().or(entry.readme.as_ref()) };
        Ok(text.cloned().unwrap_or_default())
    }

    pub fn download(&self, row: &GalleryExtension, folder: &Path) -> Result<PathBuf> {
        let location = download_location(row, folder)?;
        self.save(row, &location)?;
        Ok(location)
    }

    pub fn save(&self, row: &GalleryExtension, location: &Path) -> Result<()> {
        let snapshot = self.snapshot(true)?;
        let entry = snapshot.catalog.entry(&row.id).context("Extension removed")?;
        let release = self.select(entry, Some(&row.version), true).context("Release removed")?;
        ensure!(self.row(&snapshot, entry, release) == *row, "Registry release changed");
        let mut response = get(&release.url, None, VSIX_LIMIT)?;
        ensure!(response.status() == 200, "Package returned {}", response.status());
        let bytes = response.body_mut().with_config().limit(VSIX_LIMIT).read_to_vec()?;
        let (archive, _) = checked_archive(bytes, row)?;
        accept(&state_dir()?, &identity(&self.store), &snapshot)?;
        replace(location, archive.bytes())
    }
}

impl Catalog {
    fn entry(&self, id: &str) -> Option<&Entry> {
        self.extensions.iter().find(|entry| entry.id.eq_ignore_ascii_case(id))
    }
}

impl Release {
    fn platform(&self) -> &'static str {
        if self.target_platform == UNIVERSAL { UNIVERSAL } else { CURRENT_TARGET_PLATFORM }
    }
}

pub(crate) fn checked_archive(bytes: Vec<u8>, row: &GalleryExtension) -> Result<(Archive, Value)> {
    let proof = row.registry_package.as_ref().context("Missing package signature")?;
    ensure!(row.publisher_authority.as_ref() == Some(&proof.source), "Registry identity mismatch");
    ensure!(proof.expires > SystemTime::now(), "Expired registry");
    let path = state_dir()?.join(proof.source.trim_start_matches("static:"));
    let (revision, hash): (u64, String) = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(revision == proof.revision && hash == proof.index_hash, "Registry changed before installation");
    ensure!(bytes.len() as u64 <= VSIX_LIMIT && digest(&bytes) == proof.sha256, "Package digest mismatch");
    key(&proof.key).context("Invalid registry pin")?.verify_strict(&bytes, &signature(&proof.signature)?)?;
    let archive = Archive::open(bytes)?;
    let mut names = HashSet::new();
    for file in &archive.entries {
        ensure!(names.insert(file.name.to_lowercase()), "Duplicate package entry");
    }
    let file = archive.entry("extension/package.json").context("Missing package.json")?;
    let manifest: Value = serde_json::from_slice(&archive.read(file)?)?;
    ensure!(crate::extension_management::gallery_extension_id(&manifest).eq_ignore_ascii_case(&row.id) && manifest["version"] == row.version, "Package identity mismatch");
    ensure!(manifest["engines"]["rscode"] == row.engine, "Package engine mismatch");
    check_target(&archive, &manifest, row)?;
    validate_manifest(&manifest, row, proof.runtime.as_deref(), &archive)?;
    Ok((archive, manifest))
}

// VSCE writes TargetPlatform on Identity. Some packages also carry it in package.json.
// All explicit claims must match, and only universal packages may omit it entirely.
fn check_target(archive: &Archive, manifest: &Value, row: &GalleryExtension) -> Result<()> {
    let mut declared = false;
    for target in [manifest.get("targetPlatform"), manifest["__metadata"].get("targetPlatform")].into_iter().flatten() {
        ensure!(target == row.target_platform, "Package platform mismatch");
        declared = true;
    }
    if let Some(xml) = archive.entry("extension.vsixmanifest") {
        let bytes = archive.read(xml)?;
        let document = roxmltree::Document::parse_with_options(std::str::from_utf8(&bytes)?, roxmltree::ParsingOptions { nodes_limit: 16384, ..Default::default() })?;
        for node in document.descendants().filter(|n| n.tag_name().name() == "Identity") {
            if let Some(target) = node.attribute("TargetPlatform") {
                ensure!(target == row.target_platform, "VSIX platform mismatch");
                declared = true;
            }
            ensure!(
                node.attribute("Version").is_none_or(|v| v == row.version)
                    && node.attribute("Publisher").is_none_or(|v| v.eq_ignore_ascii_case(&row.publisher))
                    && node.attribute("Id").is_none_or(|v| v.eq_ignore_ascii_case(&row.name) || v.eq_ignore_ascii_case(&row.id)),
                "VSIX identity mismatch"
            );
        }
    }
    ensure!(declared || row.target_platform == UNIVERSAL, "Missing VSIX platform");
    Ok(())
}

fn validate_manifest(manifest: &Value, release: &GalleryExtension, runtime: Option<&str>, archive: &Archive) -> Result<()> {
    for (field, ids) in [("extensionDependencies", &release.dependencies), ("extensionPack", &release.extension_pack)] {
        ensure!(manifest.get(field).map_or(ids.is_empty(), |v| *v == serde_json::json!(ids)), "Package {field} mismatch");
    }
    crate::scan::validate_wasm_entry(manifest)?;
    ensure!(manifest.get("__metadata").is_none_or(|m| m.as_object().is_some_and(|o| o.keys().all(|k| k == "targetPlatform"))), "Unexpected package metadata");
    ensure!(manifest.get("packageType").is_none_or(|v| v == "vsix") && manifest.get("runtime").is_none(), "Unsupported package declaration");
    ensure!(manifest.get("browser").is_none(), "Browser entry points are unsupported");
    let entry = match (runtime, manifest.get("main"), manifest.get("rscodeWasm")) {
        (None, None, None) => return Ok(()),
        (Some("javascript"), Some(main), None) => main,
        (Some("wasm"), None, Some(wasm)) => &wasm["main"],
        _ => bail!("Package runtime mismatch"),
    };
    let path = entry.as_str().context("Missing entry point")?;
    if runtime == Some("javascript") {
        ensure!(path.ends_with(".js") || path.ends_with(".cjs"), "Expected built JavaScript");
    }
    let path = path.strip_prefix("./").unwrap_or(path);
    ensure!(
        !path.contains(['\\', ':']) && path.split('/').all(|c| !matches!(c, "" | "." | "..")) && archive.entry(&format!("extension/{path}")).is_some(),
        "Invalid package entry point"
    );
    Ok(())
}

#[cfg(test)]
mod tests;
