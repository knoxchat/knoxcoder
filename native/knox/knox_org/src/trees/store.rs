// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Byte-exact trees without git (`treeStore.ts`, ORG-188): freezes a folder, checks it out somewhere else, and says what changed there.
//!
//! - The **manifest** of a tree has every path with the SHA-256 of its bytes, whether it is a file or a link, and whether it may be
//!   executed. Its hash names the tree.
//! - The bytes are blobs in `objects/`, which the trees share. A checkout is written from them and not from the folder, so a save in the
//!   middle mixes no two states. Every blob is checked when it is read.
//! - A file that is too large to keep is in the manifest only: a checkout copies it from the folder, where it must be the same still, and
//!   a change may not touch it.
//! - A link that leads out of the folder is left out: a checkout must have no way back to the files of the user.
//!
//! What was hashed is remembered with the size and the times of the file, so only what changed is read again. A file that was touched
//! just before it was hashed is read again, because the clock of the disk may be too coarse to tell two writes apart.
//!
//! The work blocks. [`TreeStore::work`] does it on a thread of its own, one piece at a time: the cleaning must not delete what is being
//! written.

use super::ignore::{Rules, is_never_in_tree};
use super::is_tree_path;
use super::threads::try_map;
use crate::department::LOG;
use crate::files;
use crate::types::{records, texts};
use anyhow::{Context, Result, anyhow, bail, ensure};
use indexmap::IndexMap;
use knox_types::{CheckpointCipher, WorkspaceCheckpoints};
use knox_util::{atomic, crypto, js};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::task::spawn_blocking;

pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_STORE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// A file that changed this many milliseconds before it was hashed is hashed again.
const RACY_MS: f64 = 2_000.0;
/// What is left of a write that a crash cut short is deleted after this time.
const ABANDONED: Duration = Duration::from_secs(60 * 60);

texts! {
    EntryKind { File = "file", Link = "link" }
}

records! {
    pub struct TreeEntry {
        /// Of the bytes, or of the target of a link.
        pub sha: String,
        pub kind: EntryKind,
        pub size: u64,
        /// `true` or missing.
        pub exec: Option<bool>,
        /// `true` or missing: too large for the store, and copied from the folder.
        pub disk: Option<bool>,
    }
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: u32,
    files: IndexMap<String, TreeEntry>,
}

impl TreeEntry {
    pub fn is_exec(&self) -> bool {
        self.exec == Some(true)
    }

    pub fn is_on_disk(&self) -> bool {
        self.disk == Some(true)
    }

    pub fn is_same(&self, other: &Self) -> bool {
        self.sha == other.sha && self.kind == other.kind && self.is_exec() == other.is_exec()
    }
}

/// A frozen tree.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeBase {
    pub hash: String,
    /// In the order of their paths.
    pub files: IndexMap<String, TreeEntry>,
}

/// One path of a change; `None` is absent.
#[derive(Clone, Debug, PartialEq)]
pub struct TreeChange {
    pub path: String,
    pub before: Option<TreeEntry>,
    pub after: Option<TreeEntry>,
}

/// Which folders of a tree are checked out, as `git sparse-checkout` in cone mode: these with all that is in them, and the files beside
/// them and beside the folders above them. `None` is everything.
pub type Cone<'a> = Option<&'a [String]>;

/// Whether a path is in the cone (`inSparse`).
pub fn is_in_cone(path: &str, cone: Cone) -> bool {
    let (Some(dirs), Some((parent, _))) = (cone, path.rsplit_once('/')) else { return true };
    let is_below = |path: &str, dir: &str| path.strip_prefix(dir).is_some_and(|rest| rest.starts_with('/'));
    dirs.iter().any(|dir| is_below(path, dir) || dir == parent || is_below(dir, parent))
}

/// The name of a tree. It is of the paths in the order of JavaScript's `sort`.
fn hash_of(files: &IndexMap<String, TreeEntry>) -> String {
    let mut paths: Vec<&String> = files.keys().collect();
    if !paths.is_sorted_by(|a, b| js::compare(a, b).is_le()) {
        paths.sort_by(|a, b| js::compare(a, b));
    }
    let mut hash = Sha256::new();
    for path in paths {
        let TreeEntry { sha, kind, .. } = &files[path];
        hash.update(format!("{path}\0{sha}\0{kind}\0{}\0", if files[path].is_exec() { "x" } else { "" }));
    }
    crypto::hex(&hash.finalize())
}

fn is_sha(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// The numbers of a file that change with it, as Node gives them.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Stamp {
    size: f64,
    modified: f64,
    changed: f64,
    inode: f64,
}

impl Stamp {
    #[cfg(unix)]
    fn of(data: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        let ms = |seconds: i64, nanos: i64| seconds as f64 * 1_000.0 + nanos as f64 / 1e6;
        Self { size: data.len() as f64, modified: ms(data.mtime(), data.mtime_nsec()), changed: ms(data.ctime(), data.ctime_nsec()), inode: data.ino() as f64 }
    }

    #[cfg(not(unix))]
    fn of(data: &Metadata) -> Self {
        let since = data.modified().ok().and_then(|at| at.duration_since(UNIX_EPOCH).ok()).unwrap_or_default();
        let modified = since.as_secs() as f64 * 1_000.0 + f64::from(since.subsec_nanos()) / 1e6;
        Self { size: data.len() as f64, modified, changed: modified, inode: 0.0 }
    }

    fn latest(&self) -> f64 {
        self.modified.max(self.changed)
    }
}

#[cfg(unix)]
fn is_executable(data: &Metadata) -> bool {
    std::os::unix::fs::PermissionsExt::mode(&data.permissions()) & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &Metadata) -> bool {
    false
}

/// The clock of the disk, not the one that tests set.
fn now_ms() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as f64
}

#[derive(Clone, Debug, PartialEq)]
struct Known {
    stamp: Stamp,
    sha: String,
    exec: bool,
}

/// What was hashed before.
#[derive(Default)]
struct StatCache {
    /// When it was written.
    at: f64,
    files: HashMap<String, Known>,
}

/// Path, size, times of the change of the bytes and of the file, inode, SHA-256, executable.
type StatRow<'a> = (Cow<'a, str>, f64, f64, f64, f64, Cow<'a, str>, u8);

#[derive(Serialize, Deserialize)]
struct StatFile<'a> {
    at: f64,
    #[serde(borrow)]
    files: Vec<StatRow<'a>>,
}

impl StatCache {
    /// Nothing when there is no cache, or it cannot be read.
    fn load(file: &Path) -> Self {
        let Ok(bytes) = fs::read(file) else { return Self::default() };
        let Ok(StatFile { at, files }) = serde_json::from_slice(&bytes) else { return Self::default() };
        let known = |(path, size, modified, changed, inode, sha, exec): StatRow| {
            (path.into_owned(), Known { stamp: Stamp { size, modified, changed, inode }, sha: sha.into_owned(), exec: exec == 1 })
        };
        Self { at, files: files.into_iter().map(known).collect() }
    }

    fn save(file: &Path, at: f64, files: &HashMap<String, Known>) {
        let row = |(path, known): (&String, &Known)| -> StatRow {
            let Known { stamp: Stamp { size, modified, changed, inode }, sha, exec } = known;
            (path.clone().into(), *size, *modified, *changed, *inode, sha.clone().into(), u8::from(*exec))
        };
        let write = || -> Result<()> {
            fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))?;
            Ok(put_unsynced(file, &serde_json::to_vec(&StatFile { at, files: files.iter().map(row).collect() })?)?)
        };
        if let Err(error) = write() {
            LOG.warn(format_args!("{} is not written, so its files are read again: {error:#}", file.display()));
        }
    }

    fn sha_of(&self, path: &str, stamp: Stamp) -> Option<&str> {
        self.files.get(path).filter(|known| known.stamp == stamp && stamp.latest() < self.at - RACY_MS).map(|known| known.sha.as_str())
    }

    /// Whether the cache has nothing to learn from `files`.
    fn has_all(&self, files: &HashMap<String, Known>) -> bool {
        self.files.len() == files.len() && files.iter().all(|(path, known)| self.files.get(path) == Some(known) && known.stamp.latest() < self.at - RACY_MS)
    }
}

/// The metadata of the path itself; `None` when there is nothing.
pub(crate) fn look(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(None),
        data => data.map(Some).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// The SHA-256 of a file that may be too large for the memory.
fn sha_of_file(path: &Path) -> io::Result<String> {
    let (mut file, mut hash, mut buffer) = (File::open(path)?, Sha256::new(), vec![0; 1024 * 1024]);
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(crypto::hex(&hash.finalize())),
            read => hash.update(&buffer[..read]),
        }
    }
}

/// Whether a link at `path` below `root` stays in the tree and out of `.git`.
fn stays_inside(root: &Path, path: &str, target: &str) -> bool {
    let target = if cfg!(windows) { target.replace('\\', "/") } else { target.into() };
    if target.starts_with('/') || Path::new(&target).is_absolute() || target.as_bytes().get(1) == Some(&b':') && cfg!(windows) {
        return false;
    }
    let mut place: Vec<&str> = path.split('/').collect();
    place.pop();
    let (mut has_name, mut goes_back) = (false, false);
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                goes_back |= has_name;
                if place.pop().is_none() {
                    return false;
                }
            }
            name => {
                has_name = true;
                place.push(name);
            }
        }
    }
    if place.iter().any(|part| part.eq_ignore_ascii_case(".git")) {
        return false;
    }
    // `a/..` is not the folder of `a` when `a` is a link, too.
    !goes_back || fs::canonicalize(root.join(path)).is_ok_and(|real| real.starts_with(root))
}

/// Folders that are not above another one: making them makes the rest.
fn deepest<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut dirs: BTreeSet<&str> = paths.filter_map(|path| Some(path.rsplit_once('/')?.0)).collect();
    for dir in dirs.iter().copied().collect::<Vec<_>>() {
        let mut dir = dir;
        while let Some((parent, _)) = dir.rsplit_once('/') {
            dirs.remove(parent);
            dir = parent;
        }
    }
    dirs.into_iter().collect()
}

#[cfg(unix)]
fn symlink(target: &str, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

#[cfg(windows)]
fn symlink(target: &str, at: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(target, at)
}

/// Writes a file that must not exist yet.
fn write_new(path: &Path, bytes: &[u8], mode: u32) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, mode);
    #[cfg(not(unix))]
    let _ = mode;
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    Ok(file)
}

/// Writes a whole file or none, private to the user. It does not wait for the disk, which after a large checkout takes many seconds: a crash
/// may damage the file, and its readers must notice that.
fn put_unsynced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".{}.{}.tmp", std::process::id(), crypto::uuid()));
    let temporary = PathBuf::from(temporary);
    write_new(&temporary, bytes, 0o600).and_then(|_| atomic::rename(&temporary, path)).inspect_err(|_| {
        if let Err(error) = fs::remove_file(&temporary)
            && error.kind() != io::ErrorKind::NotFound
        {
            LOG.warn(format_args!("{} is left: {error}", temporary.display()));
        }
    })
}

fn create_private_dir(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

fn remove_dir(dir: &Path) {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => LOG.warn(format_args!("{} is not removed: {error}", dir.display())),
        _ => {}
    }
}

/// `<checkout>.stat.json`.
pub fn stat_file(checkout: &Path) -> PathBuf {
    let mut name = checkout.as_os_str().to_owned();
    name.push(".stat.json");
    name.into()
}

/// Waits until a file that is written now gets a later time than all of these. `false`: the clock of the disk is too coarse for that.
fn clock_has_passed(checkout: &Path, files: &HashMap<String, Known>) -> io::Result<bool> {
    let last = files.values().map(|known| known.stamp.latest()).fold(0.0, f64::max);
    let mut probe = checkout.as_os_str().to_owned();
    probe.push(".tick");
    let probe = PathBuf::from(probe);
    let mut has_passed = Ok(false);
    for attempt in 0..25 {
        let stamp = fs::write(&probe, attempt.to_string()).and_then(|()| Ok(Stamp::of(&fs::symlink_metadata(&probe)?)));
        has_passed = stamp.map(|stamp| stamp.modified > last && stamp.changed > last);
        if !matches!(has_passed, Ok(false)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let removed = fs::remove_file(&probe);
    has_passed.and_then(|has_passed| removed.map(|()| has_passed))
}

/// The blobs that are there.
#[derive(Default)]
struct Blobs {
    sizes: HashMap<String, u64>,
    bytes: u64,
}

/// The trees of one project (`<org dir>/trees`). Every part of the Department uses the same one, because work on it takes turns.
pub struct TreeStore {
    dir: PathBuf,
    /// The encryption of the user's checkpoints, which these contents get, too.
    checkpoints: Option<Arc<dyn WorkspaceCheckpoints>>,
    pub max_file_bytes: u64,
    pub max_store_bytes: u64,
    turn: Mutex<()>,
    /// Read from the folder once.
    blobs: Mutex<Option<Blobs>>,
}

/// The store during one piece of work, with the key.
pub struct OpenStore<'a> {
    store: &'a TreeStore,
    cipher: Option<Arc<dyn CheckpointCipher>>,
}

impl TreeStore {
    pub fn new(dir: PathBuf, checkpoints: Option<Arc<dyn WorkspaceCheckpoints>>) -> Self {
        Self { dir, checkpoints, max_file_bytes: MAX_FILE_BYTES, max_store_bytes: MAX_STORE_BYTES, turn: Mutex::default(), blobs: Mutex::default() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Runs `work` on a thread that may block, after the work before it. It goes on to its end when the caller is dropped.
    pub async fn work<T: Send + 'static>(self: &Arc<Self>, work: impl FnOnce(&OpenStore) -> Result<T> + Send + 'static) -> Result<T> {
        let cipher = match &self.checkpoints {
            Some(checkpoints) => checkpoints.cipher().await?,
            None => None,
        };
        let store = Arc::clone(self);
        spawn_blocking(move || store.work_now(cipher, work)).await?
    }

    pub(super) fn work_now<T>(&self, cipher: Option<Arc<dyn CheckpointCipher>>, work: impl FnOnce(&OpenStore) -> Result<T>) -> Result<T> {
        let _turn = self.turn.lock();
        work(&OpenStore { store: self, cipher })
    }

    fn blob(&self, sha: &str) -> PathBuf {
        self.dir.join("objects").join(sha.get(..2).unwrap_or(sha)).join(sha)
    }

    fn manifest(&self, hash: &str) -> PathBuf {
        self.dir.join("manifests").join(format!("{hash}.json"))
    }

    fn with_blobs<T>(&self, work: impl FnOnce(&mut Blobs) -> T) -> Result<T> {
        let mut blobs = self.blobs.lock();
        if blobs.is_none() {
            *blobs = Some(self.read_blobs()?);
        }
        Ok(work(blobs.get_or_insert_default()))
    }

    fn read_blobs(&self) -> Result<Blobs> {
        let list = |dir: &Path| -> Result<Vec<fs::DirEntry>> {
            match fs::read_dir(dir) {
                Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => Ok(Vec::new()),
                entries => Ok(entries?.collect::<io::Result<_>>()?),
            }
        };
        let found = try_map(&list(&self.dir.join("objects"))?, |prefix| {
            let mut found = Vec::new();
            for blob in list(&prefix.path())? {
                if let Some(sha) = blob.file_name().to_str().filter(|name| is_sha(name)) {
                    found.push((sha.to_string(), blob.metadata()?.len()));
                }
            }
            Ok(found)
        })?;
        let sizes: HashMap<String, u64> = found.into_iter().flatten().collect();
        Ok(Blobs { bytes: sizes.values().sum(), sizes })
    }

    /// Not counted as stored any more, so that the next freeze writes it again.
    fn forget(&self, sha: &str) {
        if let Some(blobs) = &mut *self.blobs.lock()
            && let Some(size) = blobs.sizes.remove(sha)
        {
            blobs.bytes -= size;
        }
    }

    /// `None` when there is no such tree, or its manifest is damaged.
    pub fn load(&self, hash: &str) -> Option<TreeBase> {
        if !is_sha(hash) {
            return None;
        }
        let manifest = files::read_json::<Manifest>(&self.manifest(hash)).unwrap_or_else(|error| {
            LOG.warn(format_args!("{error:#}"));
            None
        })?;
        let is_sound = manifest.version == 1 && manifest.files.keys().all(|path| is_tree_path(path)) && hash_of(&manifest.files) == hash;
        if !is_sound {
            LOG.warn(format_args!("the tree {} is damaged", short(hash)));
        }
        is_sound.then(|| TreeBase { hash: hash.into(), files: manifest.files })
    }
}

/// One path as it is now, with its numbers when it is a file.
type Entry = (TreeEntry, Option<Known>);

impl OpenStore<'_> {
    pub fn dir(&self) -> &Path {
        self.store.dir()
    }

    pub fn load(&self, hash: &str) -> Option<TreeBase> {
        self.store.load(hash)
    }

    /// Keeps bytes, unless they are there, and gives their SHA-256.
    pub fn put(&self, bytes: &[u8]) -> Result<String> {
        let sha = crypto::sha256_hex(bytes);
        self.put_as(bytes, &sha)?;
        Ok(sha)
    }

    fn put_as(&self, bytes: &[u8], sha: &str) -> Result<()> {
        let store = self.store;
        if store.with_blobs(|blobs| blobs.sizes.contains_key(sha))? {
            return Ok(());
        }
        let sealed = self.cipher.as_ref().and_then(|cipher| cipher.seal(bytes)).transpose()?;
        let payload = sealed.as_deref().unwrap_or(bytes);
        let size = payload.len() as u64;
        // Its place is taken before it is written, so that one thread writes it and the limit holds.
        let is_mine = store.with_blobs(|blobs| {
            if blobs.sizes.contains_key(sha) {
                return Ok(false);
            }
            ensure!(blobs.bytes + size <= store.max_store_bytes, "the Department's tree storage is full; finish or cancel open tickets to free it");
            blobs.sizes.insert(sha.into(), size);
            blobs.bytes += size;
            Ok(true)
        })??;
        if !is_mine {
            return Ok(());
        }
        let path = store.blob(sha);
        create_private_dir(path.parent().unwrap_or(&store.dir)).and_then(|()| put_unsynced(&path, payload)).map_err(|error| {
            store.forget(sha);
            anyhow!(error).context(format!("cannot keep {}", path.display()))
        })
    }

    /// The bytes of a blob, checked.
    pub fn read(&self, sha: &str) -> Result<Vec<u8>> {
        let bad = |what: &str| {
            self.store.forget(sha);
            anyhow!("tree content {} is {what}", short(sha))
        };
        if !is_sha(sha) {
            return Err(bad("missing"));
        }
        let stored = match fs::read(self.store.blob(sha)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(bad("missing")),
            stored => stored.with_context(|| format!("cannot read the tree content {}", short(sha)))?,
        };
        if crypto::sha256_hex(&stored) == sha {
            return Ok(stored);
        }
        // It may have been sealed before the encryption was turned off.
        let opened = self.cipher.as_ref().and_then(|cipher| cipher.open(&stored).ok());
        opened.filter(|bytes| crypto::sha256_hex(bytes) == sha).ok_or_else(|| bad("corrupt"))
    }

    fn save(&self, files: IndexMap<String, TreeEntry>) -> Result<TreeBase> {
        let manifest = Manifest { version: 1, files };
        let hash = hash_of(&manifest.files);
        let path = self.store.manifest(&hash);
        // One that a crash or a bad disk has damaged is written again.
        if self.store.load(&hash).is_none() {
            create_private_dir(path.parent().unwrap_or(&self.store.dir))?;
            files::write_json(&path, &manifest)?;
        }
        Ok(TreeBase { hash, files: manifest.files })
    }

    /// The files and links that belong to the tree of `root`, in order. `keep` are in it whatever the rules say. A name that no tree can
    /// have is an error when `is_strict`, and otherwise left out.
    fn walk(&self, root: &Path, skip: &HashSet<&str>, keep: &HashSet<&str>, is_strict: bool) -> Result<Vec<String>> {
        struct Folder {
            path: String,
            /// `None`: the rules exclude it, and only what is kept counts.
            rules: Option<Rules>,
        }
        let keep_dirs: HashSet<&str> = keep.iter().flat_map(|path| path.match_indices('/').map(|(at, _)| &path[..at])).collect();
        let mut found = Vec::new();
        let mut level = vec![Folder { path: String::new(), rules: Some(Rules::of_root(root)?) }];
        while !level.is_empty() {
            let read = try_map(&level, |folder| {
                let (mut files, mut folders) = (Vec::new(), Vec::new());
                let dir = root.join(&folder.path);
                let entries = match fs::read_dir(&dir) {
                    // It went while the others were read.
                    Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Ok((files, folders)),
                    entries => entries.with_context(|| format!("cannot read {}", dir.display()))?,
                };
                for entry in entries {
                    let entry = entry?;
                    let name = entry.file_name();
                    let Some(name) = name.to_str() else {
                        ensure!(!is_strict, "{} is no name that a change can have", entry.path().display());
                        LOG.warn(format_args!("{} is not in the tree: its name is not UTF-8", entry.path().display()));
                        continue;
                    };
                    let path = if folder.path.is_empty() { name.to_string() } else { format!("{}/{name}", folder.path) };
                    if is_never_in_tree(name) || skip.contains(path.as_str()) {
                        continue;
                    }
                    let kind = entry.file_type()?;
                    let is_excluded = folder.rules.as_ref().is_none_or(|rules| rules.exclude(&path, kind.is_dir()));
                    if !is_tree_path(&path) {
                        ensure!(is_excluded || !is_strict, "{path:?} is no name that a change can have");
                        continue;
                    }
                    if !kind.is_dir() {
                        if (kind.is_file() || kind.is_symlink()) && (!is_excluded || keep.contains(path.as_str())) {
                            files.push(path);
                        }
                    } else if !is_excluded {
                        let rules = folder.rules.as_ref().map(|rules| rules.enter(root, &path)).transpose()?;
                        folders.push(Folder { path, rules });
                    } else if keep_dirs.contains(path.as_str()) {
                        folders.push(Folder { path, rules: None });
                    }
                }
                Ok((files, folders))
            })?;
            level = Vec::new();
            for (files, folders) in read {
                found.extend(files);
                level.extend(folders);
            }
        }
        found.sort_by(|a, b| js::compare(a, b));
        Ok(found)
    }

    /// One path as it is now; `None` when it is gone or does not belong in a tree. `is_kept`: its bytes go into the store.
    fn entry(&self, root: &Path, path: &str, cache: &StatCache, is_kept: bool) -> Result<Option<Entry>> {
        let full = root.join(path);
        for _ in 0..5 {
            let Some(data) = look(&full)? else { return Ok(None) };
            if data.is_symlink() {
                let Ok(target) = fs::read_link(&full) else { continue };
                let Some(target) = target.to_str().filter(|target| stays_inside(root, path, target)) else { return Ok(None) };
                let sha = if is_kept { self.put(target.as_bytes())? } else { crypto::sha256_hex(target) };
                return Ok(Some((TreeEntry { sha, kind: EntryKind::Link, size: target.len() as u64, exec: None, disk: None }, None)));
            }
            if !data.is_file() {
                return Ok(None);
            }
            let (stamp, exec, is_large) = (Stamp::of(&data), is_executable(&data), data.len() > self.store.max_file_bytes);
            let known = cache.sha_of(path, stamp);
            let is_there = |sha: &&str| -> Result<bool> { Ok(!is_kept || is_large || self.store.with_blobs(|blobs| blobs.sizes.contains_key(*sha))?) };
            let sha = match known {
                Some(sha) if is_there(&sha)? => sha.to_string(),
                _ => {
                    let read = if is_large {
                        sha_of_file(&full).map(|sha| (sha, None))
                    } else {
                        fs::read(&full).map(|bytes| (crypto::sha256_hex(&bytes), Some(bytes)))
                    };
                    let (sha, bytes) = match read {
                        Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                        read => read.with_context(|| format!("cannot read {path}"))?,
                    };
                    if look(&full)?.is_none_or(|after| Stamp::of(&after) != stamp) {
                        continue;
                    }
                    if let Some(bytes) = bytes.filter(|_| is_kept) {
                        self.put_as(&bytes, &sha)?;
                    }
                    sha
                }
            };
            let entry = TreeEntry { sha: sha.clone(), kind: EntryKind::File, size: data.len(), exec: exec.then_some(true), disk: is_large.then_some(true) };
            return Ok(Some((entry, Some(Known { stamp, sha, exec }))));
        }
        bail!("{path} keeps changing")
    }

    /// The folder as it is now, with its contents in the store. `include` are paths that are in the tree though a rule excludes them.
    pub fn freeze(&self, folder: &Path, include: &[String]) -> Result<TreeBase> {
        let root = fs::canonicalize(folder).with_context(|| format!("cannot read {}", folder.display()))?;
        let stat_file = self.store.dir.join("stat").join(format!("{}.json", &crypto::sha256_hex(root.to_string_lossy().as_bytes())[..32]));
        let (cache, at) = (StatCache::load(&stat_file), now_ms());
        let paths = self.walk(&root, &HashSet::new(), &include.iter().map(String::as_str).collect(), false)?;
        let entries = try_map(&paths, |path| self.entry(&root, path, &cache, true))?;
        let (mut files, mut known) = (IndexMap::new(), HashMap::new());
        for (path, entry) in paths.into_iter().zip(entries) {
            let Some((entry, file)) = entry else { continue };
            known.extend(file.map(|file| (path.clone(), file)));
            files.insert(path, entry);
        }
        if !cache.has_all(&known) {
            StatCache::save(&stat_file, at, &known);
        }
        self.save(files)
    }

    /// Writes a tree to `dest`, which must be empty or missing: all of it, or nothing. `folder` has the files that are too large.
    pub fn checkout(&self, base: &TreeBase, dest: &Path, folder: &Path, cone: Cone) -> Result<()> {
        let is_empty = match fs::read_dir(dest) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => true,
            entries => entries?.next().is_none(),
        };
        ensure!(is_empty, "{} is not empty", dest.display());
        self.write_tree(base, dest, folder, cone).inspect_err(|_| {
            remove_dir(dest);
            if let Err(error) = files::remove(&stat_file(dest)) {
                LOG.warn(format_args!("{error:#}"));
            }
        })
    }

    fn write_tree(&self, base: &TreeBase, dest: &Path, folder: &Path, cone: Cone) -> Result<()> {
        let entries: Vec<(&String, &TreeEntry)> = base.files.iter().filter(|(path, _)| is_in_cone(path, cone)).collect();
        create_private_dir(dest)?;
        try_map(&deepest(entries.iter().map(|(path, _)| path.as_str())), |dir| Ok(fs::create_dir_all(dest.join(dir))?))?;
        let (links, files): (Vec<_>, Vec<_>) = entries.into_iter().partition(|(_, entry)| entry.kind == EntryKind::Link);
        let written = try_map(&files, |(path, entry)| {
            let (to, mode) = (dest.join(path), if entry.is_exec() { 0o755 } else { 0o644 });
            let write = || -> Result<Metadata> {
                if !entry.is_on_disk() {
                    return Ok(write_new(&to, &self.read(&entry.sha)?, mode)?.metadata()?);
                }
                fs::copy(folder.join(path), &to)?;
                #[cfg(unix)]
                fs::set_permissions(&to, std::os::unix::fs::PermissionsExt::from_mode(mode))?;
                ensure!(sha_of_file(&to)? == entry.sha, "{path} changed while it was copied");
                Ok(fs::symlink_metadata(&to)?)
            };
            let data = write().with_context(|| format!("cannot check out {path}"))?;
            Ok(((*path).clone(), Known { stamp: Stamp::of(&data), sha: entry.sha.clone(), exec: entry.is_exec() }))
        })?;
        // The links come last: nothing is written through one.
        for (path, entry) in links {
            symlink(&String::from_utf8_lossy(&self.read(&entry.sha)?), &dest.join(path)).with_context(|| format!("cannot check out {path}"))?;
        }
        // Nobody else has written here yet. Once the clock of the disk is past the last write, each later one shows in the times of its
        // file, so these numbers can be trusted.
        let known = written.into_iter().collect();
        if clock_has_passed(dest, &known)? {
            StatCache::save(&stat_file(dest), now_ms() + RACY_MS * 2.0, &known);
        }
        Ok(())
    }

    /// What the checkout has changed since [`Self::checkout`] of `base`; the new contents are in the store. `exclude` are paths that are
    /// not part of the change.
    pub fn changes(&self, base: &TreeBase, checkout: &Path, exclude: &[String], cone: Cone) -> Result<Vec<TreeChange>> {
        let root = fs::canonicalize(checkout).with_context(|| format!("cannot read {}", checkout.display()))?;
        let cache = StatCache::load(&stat_file(checkout));
        let skip: HashSet<&str> = exclude.iter().map(String::as_str).collect();
        let tracked: HashSet<&str> = base.files.keys().map(String::as_str).filter(|path| is_in_cone(path, cone)).collect();
        let paths = self.walk(&root, &skip, &tracked, true)?;
        let change_of = |path: &String| -> Result<Option<TreeChange>> {
            let before = base.files.get(path);
            let change = |after: Option<TreeEntry>| Some(TreeChange { path: path.clone(), before: before.cloned(), after });
            let Some((now, _)) = self.entry(&root, path, &cache, false)? else {
                let is_link = look(&root.join(path))?.is_some_and(|data| data.is_symlink());
                ensure!(!is_link, "{path} is a symlink out of the checkout; a change cannot contain one");
                return Ok(before.and_then(|_| change(None)));
            };
            if before.is_some_and(|before| before.is_same(&now)) {
                return Ok(None);
            }
            let is_link = |entry: &TreeEntry| entry.kind == EntryKind::Link;
            ensure!(!is_link(&now) && !before.is_some_and(is_link), "{path} is a symlink; a change cannot add or alter one");
            let is_large = now.is_on_disk() || before.is_some_and(TreeEntry::is_on_disk);
            ensure!(!is_large, "{path} is larger than {} MB; a change cannot touch it", (self.store.max_file_bytes as f64 / 1024.0 / 1024.0).round());
            // The caller reads it from the store, so that a later edit cannot slip in.
            let after = self.entry(&root, path, &StatCache::default(), true)?.map(|(entry, _)| entry);
            let is_changed = match (before, &after) {
                (Some(before), Some(after)) => !before.is_same(after),
                (before, after) => before.is_some() || after.is_some(),
            };
            Ok(is_changed.then(|| change(after)).flatten())
        };
        let mut changes: Vec<TreeChange> = try_map(&paths, change_of)?.into_iter().flatten().collect();
        let seen: HashSet<&str> = paths.iter().map(String::as_str).collect();
        for path in tracked.iter().filter(|path| !seen.contains(*path) && !skip.contains(*path) && !path.split('/').any(is_never_in_tree)) {
            let before = &base.files[*path];
            ensure!(before.kind != EntryKind::Link, "{path} is a symlink; a change cannot remove one");
            changes.push(TreeChange { path: path.to_string(), before: Some(before.clone()), after: None });
        }
        changes.sort_by(|a, b| js::compare(&a.path, &b.path));
        Ok(changes)
    }

    /// Deletes the trees that are not in `keep`, and the contents that neither the others nor `contents` name. Nothing goes when a tree
    /// that is kept cannot be read. How many trees and blobs went.
    pub fn collect(&self, keep: &HashSet<String>, contents: impl FnOnce() -> Result<HashSet<String>>) -> Result<(usize, usize)> {
        let mut live = contents()?;
        let mut old = Vec::new();
        let manifests = match fs::read_dir(self.store.dir.join("manifests")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            entries => entries?.collect::<io::Result<_>>()?,
        };
        for entry in manifests {
            let name = entry.file_name().to_string_lossy().into_owned();
            match name.strip_suffix(".json").filter(|hash| is_sha(hash) && keep.contains(*hash)) {
                Some(hash) => {
                    let Some(base) = self.load(hash) else { return Ok((0, 0)) };
                    live.extend(base.files.into_values().map(|entry| entry.sha));
                }
                None => old.push(entry.path()),
            }
        }
        for manifest in &old {
            files::remove(manifest)?;
        }
        let dead: Vec<String> = self.store.with_blobs(|blobs| blobs.sizes.keys().filter(|sha| !live.contains(*sha)).cloned().collect())?;
        for sha in &dead {
            files::remove(&self.store.blob(sha))?;
            self.store.forget(sha);
        }
        self.remove_abandoned();
        Ok((old.len(), dead.len()))
    }

    /// The temporary files of a process that died.
    fn remove_abandoned(&self) {
        let list = |dir: &Path| fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path()).collect::<Vec<_>>();
        let is_old = |path: &PathBuf| {
            let written = fs::metadata(path).and_then(|data| data.modified()).ok();
            path.extension().is_some_and(|end| end == "tmp") && written.and_then(|at| at.elapsed().ok()).is_some_and(|age| age > ABANDONED)
        };
        for file in list(&self.store.dir.join("objects")).iter().flat_map(|prefix| list(prefix)).filter(is_old) {
            if let Err(error) = files::remove(&file) {
                LOG.warn(format_args!("{error:#}"));
            }
        }
    }
}

#[cfg(test)]
mod bench;
#[cfg(test)]
mod tests;
