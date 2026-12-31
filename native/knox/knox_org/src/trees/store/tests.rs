// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! OpenStore against real folders, `git` and what 2.x made of them (`treeStore.test.ts`; `tests/fixtures/trees/trees.json` was recorded with
//! its `TreeStore` and `treePatch`).
#![cfg(unix)]

use super::*;
use crate::testing::strings;
use crate::trees::diff::{exact_text, patch};
use base64::Engine;
use knox_util::testing::TempDir;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::sync::LazyLock;

struct Folders {
    dir: TempDir,
    store: TreeStore,
}

impl Folders {
    fn new() -> Self {
        let dir = TempDir::new("trees");
        fs::create_dir(dir.path().join("user")).unwrap();
        Self { store: TreeStore::new(dir.path().join("store"), None), dir }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn user(&self) -> PathBuf {
        self.at("user")
    }

    fn put(&self, path: &str, bytes: impl AsRef<[u8]>) {
        put(&self.user(), path, bytes);
    }

    fn work<T>(&self, work: impl FnOnce(&OpenStore) -> Result<T>) -> Result<T> {
        self.store.work_now(None, work)
    }

    fn freeze(&self) -> TreeBase {
        self.work(|trees| trees.freeze(&self.user(), &[])).unwrap()
    }

    fn checkout(&self, base: &TreeBase, name: &str) -> Result<PathBuf> {
        self.work(|trees| trees.checkout(base, &self.at(name), &self.user(), None))?;
        Ok(self.at(name))
    }

    fn changes(&self, base: &TreeBase, checkout: &Path) -> Result<Vec<TreeChange>> {
        self.work(|trees| trees.changes(base, checkout, &[], None))
    }

    fn patch(&self, base: &TreeBase, checkout: &Path) -> String {
        self.work(|trees| patch(trees, &trees.changes(base, checkout, &[], None)?)).unwrap()
    }
}

fn put(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
}

fn set_mode(file: &Path, mode: u32) {
    fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
}

/// Kind, executable bit and hash of every path but those in `.git`.
fn listing(root: &Path) -> std::collections::BTreeMap<String, String> {
    fn add(root: &Path, dir: &str, out: &mut std::collections::BTreeMap<String, String>) {
        for entry in fs::read_dir(root.join(dir)).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            let path = if dir.is_empty() { name.clone() } else { format!("{dir}/{name}") };
            let kind = entry.file_type().unwrap();
            if name == ".git" {
            } else if kind.is_dir() {
                add(root, &path, out);
            } else if kind.is_symlink() {
                out.insert(path, format!("link {}", fs::read_link(entry.path()).unwrap().display()));
            } else {
                let is_exec = is_executable(&entry.metadata().unwrap());
                out.insert(path, format!("{is_exec} {}", crypto::sha256_hex(fs::read(entry.path()).unwrap())));
            }
        }
    }
    let mut out = Default::default();
    add(root, "", &mut out);
    out
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").args(args).current_dir(dir).env("GIT_CEILING_DIRECTORIES", dir.parent().unwrap()).output().unwrap();
    assert!(output.status.success(), "{args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

// What 2.x recorded

#[derive(Deserialize)]
struct Spec {
    text: Option<String>,
    base64: Option<String>,
    exec: Option<bool>,
    link: Option<String>,
}

type Specs = IndexMap<String, Option<Spec>>;

#[derive(Deserialize)]
struct Recorded {
    tree: RecordedTree,
    texts: Vec<RecordedText>,
    big: Vec<RecordedBig>,
    ignore: Vec<RecordedIgnore>,
}

#[derive(Deserialize)]
struct RecordedTree {
    before: Specs,
    hash: String,
    manifest: String,
    edit: Specs,
    changes: Vec<serde_json::Value>,
    patch: String,
}

#[derive(Deserialize)]
struct RecordedText {
    before: String,
    after: String,
    patch: String,
}

#[derive(Deserialize)]
struct RecordedBig {
    before: (String, usize),
    after: (String, usize),
    end: String,
    sha: String,
}

#[derive(Deserialize)]
struct RecordedIgnore {
    files: IndexMap<String, String>,
    paths: Vec<String>,
    hash: String,
}

static RECORDED: LazyLock<Recorded> = LazyLock::new(|| serde_json::from_str(include_str!("../../../tests/fixtures/trees/trees.json")).unwrap());

fn put_specs(root: &Path, specs: &Specs) {
    for (path, spec) in specs {
        let file = root.join(path);
        match spec {
            None => fs::remove_file(file).unwrap(),
            Some(Spec { link: Some(link), .. }) => {
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                symlink(link, &file).unwrap();
            }
            Some(Spec { text, base64, exec, .. }) => {
                let decode = |text: &String| base64::engine::general_purpose::STANDARD.decode(text).unwrap();
                put(root, path, base64.as_ref().map_or_else(|| text.clone().unwrap().into_bytes(), decode));
                set_mode(&file, if *exec == Some(true) { 0o755 } else { 0o644 });
            }
        }
    }
}

#[test]
fn trees_and_patches_are_those_of_2x() {
    let folders = Folders::new();
    let recorded = &RECORDED.tree;
    put_specs(&folders.user(), &recorded.before);
    let base = folders.freeze();
    assert_eq!(base.hash, recorded.hash);
    let text = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
    assert_eq!(text(&fs::read_to_string(folders.store.manifest(&base.hash)).unwrap()), text(&recorded.manifest));
    let checkout = folders.checkout(&base, "checkout").unwrap();
    put_specs(&checkout, &recorded.edit);
    let changes = folders.changes(&base, &checkout).unwrap();
    for (change, expected) in changes.iter().zip(&recorded.changes) {
        let entry = |key: &str| expected.get(key).map(|entry| serde_json::from_value::<TreeEntry>(entry.clone()).unwrap());
        assert_eq!((Some(change.path.as_str()), &change.before, &change.after), (expected["path"].as_str(), &entry("before"), &entry("after")));
    }
    assert_eq!(changes.len(), recorded.changes.len());
    assert_eq!(folders.patch(&base, &checkout), recorded.patch);
}

/// The hash of a patch is what a review is about, so a ticket that 2.x began must keep it.
#[test]
fn line_diffs_are_those_of_2x() {
    let folders = Folders::new();
    let patch_of = |before: &str, after: &str| {
        folders
            .work(|trees| {
                let entry = |text: &str| -> Result<Option<TreeEntry>> {
                    Ok(Some(TreeEntry { sha: trees.put(text.as_bytes())?, kind: EntryKind::File, size: text.len() as u64, exec: None, disk: None }))
                };
                patch(trees, &[TreeChange { path: "f".into(), before: entry(before)?, after: entry(after)? }])
            })
            .unwrap()
    };
    for RecordedText { before, after, patch } in &RECORDED.texts {
        assert_eq!(&patch_of(before, after), patch, "{before:?} → {after:?}");
    }
    let numbered = |(prefix, count): &(String, usize)| (0..*count).map(|n| format!("{prefix}{n}\n")).collect::<String>();
    for RecordedBig { before, after, end, sha } in &RECORDED.big {
        assert_eq!(&crypto::sha256_hex(patch_of(&numbered(before), &(numbered(after) + end))), sha, "{} and {end:?}", before.1);
    }
}

#[test]
fn ignore_files_are_read_as_in_2x() {
    for (at, RecordedIgnore { files, paths, hash }) in RECORDED.ignore.iter().enumerate() {
        let folders = Folders::new();
        files.iter().for_each(|(path, text)| folders.put(path, text));
        let base = folders.freeze();
        let rules: Vec<_> = files.iter().filter(|(path, _)| path.contains(".git")).collect();
        let sorted = |mut paths: Vec<String>| {
            paths.sort();
            paths
        };
        assert_eq!(sorted(base.files.into_keys().collect()), sorted(paths.clone()), "case {at}: {rules:?}");
        assert_eq!(&base.hash, hash);
    }
}

// Round trips

/// A small generator, so that a failure can name its seed.
struct Random(u32);

impl Random {
    fn below(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12_345) & 0x7fff_ffff;
        (self.0 >> 8) % n
    }

    fn lines(&mut self, count: u32) -> Vec<String> {
        (0..count).map(|n| format!("line {n} {}", self.below(9))).collect()
    }

    fn bytes(&mut self) -> Vec<u8> {
        match self.below(6) {
            0 => Vec::new(),
            1 => (0..1 + self.below(300)).map(|_| self.below(256) as u8).collect(),
            2 => b"\xff\xfeu\0t\0f\0".to_vec(),
            3 => "\u{feff}bom\r\ncrlf\r\n".into(),
            4 => {
                let count = self.below(40);
                self.lines(count).join("\n").into()
            }
            _ => {
                let count = 1 + self.below(40);
                (self.lines(count).join("\n") + "\n").into()
            }
        }
    }

    fn tree(&mut self, root: &Path) {
        const NAMES: [&str; 10] = ["a", "b c", "ünï", "日本", "x.y", "UP", "-dash", "q'uote", "#h", "sp ace b"];
        for _ in 0..25 {
            let folders: String = (0..self.below(4)).map(|_| format!("d{}/", self.below(3))).collect();
            let path = format!("{folders}{}{}", NAMES[self.below(10) as usize], self.below(20));
            if !root.join(&path).exists() {
                put(root, &path, self.bytes());
                set_mode(&root.join(&path), if self.below(4) == 0 { 0o755 } else { 0o644 });
            }
        }
        symlink("d0", &root.join("link")).unwrap();
    }
}

#[test]
fn every_byte_mode_and_link_comes_back() {
    let folders = Folders::new();
    for seed in 1..=25 {
        let root = folders.at(&format!("user{seed}"));
        fs::create_dir(&root).unwrap();
        Random(seed).tree(&root);
        let dest = folders.at(&format!("copy{seed}"));
        let base = folders.work(|trees| trees.freeze(&root, &[])).unwrap();
        folders.work(|trees| trees.checkout(&base, &dest, &root, None)).unwrap();
        assert_eq!(listing(&dest), listing(&root), "seed {seed}");
        assert_eq!(folders.changes(&base, &dest).unwrap(), []);
        assert_eq!(folders.work(|trees| trees.freeze(&dest, &[])).unwrap().hash, base.hash);
        assert_eq!(folders.store.load(&base.hash).as_ref(), Some(&base));
    }
}

#[test]
fn git_applies_a_patch_to_exactly_the_same_files() {
    let folders = Folders::new();
    for seed in 1..=25 {
        let mut random = Random(seed * 7_919);
        let root = folders.at(&format!("user{seed}"));
        fs::create_dir(&root).unwrap();
        random.tree(&root);
        let dest = folders.at(&format!("copy{seed}"));
        let base = folders.work(|trees| trees.freeze(&root, &[])).unwrap();
        folders.work(|trees| trees.checkout(&base, &dest, &root, None)).unwrap();
        for (path, entry) in &base.files {
            let file = dest.join(path);
            let Some(text) = Some(entry).filter(|entry| entry.kind == EntryKind::File).and_then(|_| exact_text(&fs::read(&file).unwrap()).map(str::to_string))
            else {
                continue;
            };
            match random.below(5) {
                0 => fs::remove_file(&file).unwrap(),
                1 => {
                    let mut lines: Vec<&str> = text.split('\n').collect();
                    let at = random.below(lines.len() as u32) as usize;
                    let end = lines.len().min(at + 1 + random.below(2) as usize);
                    lines.splice(at..end, ["changed", "twice"]);
                    fs::write(&file, lines.join("\n")).unwrap();
                }
                2 => set_mode(&file, if entry.is_exec() { 0o644 } else { 0o755 }),
                3 => fs::write(&file, text.strip_suffix('\n').map_or_else(|| format!("{text}\n"), str::to_string)).unwrap(),
                _ => {}
            }
        }
        put(&dest, &format!("new{seed}.txt"), "brand\nnew\n");
        let changes = folders.changes(&base, &dest).unwrap();
        let patch = folders.patch(&base, &dest);
        let file = folders.at(&format!("{seed}.patch"));
        fs::write(&file, &patch).unwrap();
        git(&root, &["apply", "--whitespace=nowarn", file.to_str().unwrap()]);
        assert_eq!(listing(&root), listing(&dest), "seed {seed}");
        let named: Vec<String> = crate::patch::diffstat(&patch).into_keys().collect();
        assert_eq!(named, changes.into_iter().map(|change| change.path).collect::<Vec<_>>());
    }
}

// What is stored

#[test]
fn a_checkout_is_the_folder_at_one_moment() {
    let folders = Folders::new();
    folders.put("a.txt", "one");
    let base = folders.freeze();
    folders.put("a.txt", "two");
    assert_eq!(fs::read(folders.checkout(&base, "copy").unwrap().join("a.txt")).unwrap(), b"one");
    // The same size, and right after the first freeze.
    assert_ne!(folders.freeze().hash, base.hash);
}

#[test]
fn unchanged_files_are_not_read_again_unless_their_contents_are_gone() {
    let folders = Folders::new();
    let file = folders.user().join("a.txt");
    folders.put("a.txt", "bytes");
    let old = SystemTime::now() - Duration::from_secs(60);
    File::options().write(true).open(&file).unwrap().set_modified(old).unwrap();
    let base = folders.freeze();
    // The time of the file itself is still new, so the cache is trusted only after a while.
    let stat = fs::read_dir(folders.at("store/stat")).unwrap().next().unwrap().unwrap().path();
    let mut cache: serde_json::Value = serde_json::from_slice(&fs::read(&stat).unwrap()).unwrap();
    cache["at"] = (now_ms() + 60_000.0).into();
    let sha = "0".repeat(64);
    cache["files"][0][5] = sha.as_str().into();
    fs::write(&stat, cache.to_string()).unwrap();
    fs::create_dir_all(folders.store.blob(&sha).parent().unwrap()).unwrap();
    fs::write(folders.store.blob(&sha), "").unwrap();
    let again = Folders { store: TreeStore::new(folders.at("store"), None), dir: folders.dir };
    assert_eq!(again.freeze().files["a.txt"].sha, sha, "the cache was not used");
    fs::remove_dir_all(again.at("store/objects")).unwrap();
    let fresh = Folders { store: TreeStore::new(again.at("store"), None), dir: again.dir };
    assert_eq!(fresh.freeze(), base);
    assert_eq!(fresh.work(|trees| trees.read(&base.files["a.txt"].sha)).unwrap(), b"bytes");
}

#[test]
fn there_is_never_a_part_of_a_tree() {
    let folders = Folders::new();
    for n in 0..60 {
        folders.put(&format!("{n}.txt"), format!("{n}"));
    }
    let base = folders.freeze();
    let blob = folders.store.blob(&base.files["59.txt"].sha);
    for (bytes, expected) in [(Some("rot"), "corrupt"), (None, "missing")] {
        match bytes {
            Some(bytes) => fs::write(&blob, bytes).unwrap(),
            None => fs::remove_file(&blob).unwrap(),
        }
        assert!(format!("{:#}", folders.checkout(&base, "copy").unwrap_err()).contains(expected));
        assert!(!folders.at("copy").exists() && !stat_file(&folders.at("copy")).exists());
    }
    // The next freeze stores it again.
    folders.freeze();
    folders.checkout(&base, "copy").unwrap();
    assert!(folders.checkout(&base, "copy").unwrap_err().to_string().ends_with("is not empty"));
}

#[test]
fn a_file_that_is_too_large_is_copied_and_may_not_change() {
    let mut folders = Folders::new();
    folders.store.max_file_bytes = 4;
    folders.put("big.bin", "123456");
    let base = folders.freeze();
    assert!(base.files["big.bin"].is_on_disk());
    assert!(!folders.store.blob(&base.files["big.bin"].sha).exists());
    let copy = folders.checkout(&base, "copy").unwrap();
    assert_eq!(fs::read(copy.join("big.bin")).unwrap(), b"123456");
    put(&copy, "big.bin", "654321");
    assert!(folders.changes(&base, &copy).unwrap_err().to_string().contains("cannot touch it"));
    folders.put("big.bin", "1234567");
    assert!(format!("{:#}", folders.checkout(&base, "other").unwrap_err()).contains("changed while"));
}

#[test]
fn no_link_leads_out_of_a_checkout() {
    let folders = Folders::new();
    folders.put("in/a.txt", "a");
    folders.put("in/deep/b.txt", "b");
    for (link, target) in [
        ("ok", "in/a.txt"),
        ("in/deep/up", "../../in/a.txt"),
        ("back", "in/deep/../a.txt"),
        ("top", "in/.."),
        ("in/root", ".."),
        ("up", "../secret"),
        ("abs", folders.user().join("in").to_str().unwrap()),
        // `in/root` is the folder itself, so this is the one above it.
        ("around", "in/root/../secret"),
        ("git", ".git/hooks"),
    ] {
        symlink(target, &folders.user().join(link)).unwrap();
    }
    let base = folders.freeze();
    assert_eq!(base.files.keys().collect::<Vec<_>>(), ["back", "in/a.txt", "in/deep/b.txt", "in/deep/up", "in/root", "ok", "top"]);
    let copy = folders.checkout(&base, "copy").unwrap();
    assert_eq!(folders.changes(&base, &copy).unwrap(), []);
    let refused = || folders.changes(&base, &copy).unwrap_err().to_string();
    symlink("/etc", &copy.join("etc")).unwrap();
    assert_eq!(refused(), "etc is a symlink out of the checkout; a change cannot contain one");
    fs::remove_file(copy.join("etc")).unwrap();
    fs::remove_file(copy.join("ok")).unwrap();
    assert_eq!(refused(), "ok is a symlink; a change cannot remove one");
    put(&copy, "ok", "a file");
    assert_eq!(refused(), "ok is a symlink; a change cannot add or alter one");
}

#[test]
fn a_manifest_on_the_disk_is_checked() {
    let folders = Folders::new();
    folders.put("a.txt", "a");
    let base = folders.freeze();
    let entry = base.files["a.txt"].clone();
    let files = IndexMap::from([("../x".to_string(), entry)]);
    let evil = hash_of(&files);
    files::write_json(&folders.store.manifest(&evil), &Manifest { version: 1, files }).unwrap();
    assert_eq!(folders.store.load(&evil), None);
    assert_eq!(folders.store.load("../../a"), None);
    fs::write(folders.store.manifest(&base.hash), "{\"version\":1,\"files\":{}}").unwrap();
    assert_eq!(folders.store.load(&base.hash), None);
    // Nothing is deleted while a tree that is kept is damaged.
    let keep = HashSet::from([base.hash.clone()]);
    assert_eq!(folders.work(|trees| trees.collect(&keep, || Ok(HashSet::new()))).unwrap(), (0, 0));
    assert_eq!(folders.freeze(), base);
    assert_eq!(folders.store.load(&base.hash), Some(base));
}

/// A stand-in for the encryption of the checkpoints.
struct Flip {
    seals: bool,
}

impl CheckpointCipher for Flip {
    fn seal(&self, bytes: &[u8]) -> Option<Result<Vec<u8>>> {
        self.seals.then(|| Ok([b"SEAL", bytes].concat().into_iter().map(|byte| byte ^ 0x5a).collect()))
    }

    fn open(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        let bytes: Vec<u8> = bytes.iter().map(|byte| byte ^ 0x5a).collect();
        Ok(bytes.strip_prefix(b"SEAL").context("not sealed")?.to_vec())
    }
}

#[test]
fn contents_are_private_and_readable_after_the_encryption_is_off() {
    let folders = Folders::new();
    folders.put("a.txt", "plain words");
    let work = |seals: bool| -> Option<Arc<dyn CheckpointCipher>> { Some(Arc::new(Flip { seals })) };
    let base = folders.store.work_now(work(true), |trees| trees.freeze(&folders.user(), &[])).unwrap();
    let sha = &base.files["a.txt"].sha;
    let blob = folders.store.blob(sha);
    assert!(!String::from_utf8_lossy(&fs::read(&blob).unwrap()).contains("plain words"));
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!([mode(&blob), mode(&folders.store.manifest(&base.hash)), mode(blob.parent().unwrap())], [0o600, 0o600, 0o700]);
    let read = |cipher| folders.store.work_now(cipher, |trees| trees.read(sha));
    assert_eq!(read(work(false)).unwrap(), b"plain words");
    assert!(read(None).unwrap_err().to_string().ends_with("is corrupt"));
    folders.store.work_now(work(true), |trees| trees.checkout(&base, &folders.at("copy"), &folders.user(), None)).unwrap();
    assert_eq!(fs::read(folders.at("copy/a.txt")).unwrap(), b"plain words");
}

#[test]
fn equal_contents_are_one_blob_and_the_store_has_a_limit() {
    let mut folders = Folders::new();
    for n in 0..64 {
        folders.put(&format!("f{n}.txt"), "the same bytes");
    }
    folders.store.max_store_bytes = 14;
    let base = folders.freeze();
    assert_eq!(folders.store.with_blobs(|blobs| (blobs.sizes.len(), blobs.bytes)).unwrap(), (1, 14));
    folders.checkout(&base, "copy").unwrap();
    folders.put("one-more.txt", "x");
    let full = folders.work(|trees| trees.freeze(&folders.user(), &[])).unwrap_err();
    assert_eq!(full.to_string(), "the Department's tree storage is full; finish or cancel open tickets to free it");
    // As a new process counts them.
    assert_eq!(TreeStore::new(folders.at("store"), None).with_blobs(|blobs| blobs.bytes).unwrap(), 14);
}

#[test]
fn cleaning_deletes_what_no_kept_tree_names() {
    let folders = Folders::new();
    folders.put("a.txt", "a");
    let first = folders.freeze();
    folders.put("a.txt", "bb");
    let second = folders.freeze();
    let round = folders.work(|trees| trees.put(b"a round")).unwrap();
    let abandoned = folders.store.blob(&round).with_extension("1.x.tmp");
    fs::write(&abandoned, "half").unwrap();
    File::options().write(true).open(&abandoned).unwrap().set_modified(SystemTime::now() - ABANDONED * 2).unwrap();
    let recent = folders.store.blob(&round).with_extension("2.x.tmp");
    fs::write(&recent, "half").unwrap();
    let keep = HashSet::from([second.hash.clone()]);
    let unreadable = folders.work(|trees| trees.collect(&keep, || bail!("a lane cannot be read")));
    assert!(unreadable.is_err() && folders.store.load(&first.hash).is_some());
    assert_eq!(folders.work(|trees| trees.collect(&keep, || Ok(HashSet::from([round.clone()])))).unwrap(), (1, 1));
    assert_eq!(folders.store.load(&first.hash), None);
    assert_eq!((abandoned.exists(), recent.exists()), (false, true));
    assert_eq!(folders.work(|trees| trees.read(&round)).unwrap(), b"a round");
    folders.checkout(&second, "copy").unwrap();
}

// What belongs to a tree

fn paths(base: &TreeBase) -> Vec<&str> {
    base.files.keys().map(String::as_str).collect()
}

#[test]
fn a_tree_has_what_git_lists() {
    let folders = Folders::new();
    git(&folders.user(), &["init", "-q"]);
    folders.put(".gitignore", "*.log\n!keep.log\n/build/\ntmp/*\n!tmp/keep\n**/gen/*.js\nfoo\n\\#odd\n");
    folders.put("sub/.gitignore", "!important.log\n/local\n*.tmp\n");
    folders.put(".git/info/exclude", "excluded.txt\n");
    for file in "a.ts|x.log|keep.log|build/o.js|sub/build/o.js|tmp/x|tmp/keep|a/gen/x.js|a/gen/x.ts|foo|sub/foo/y|sub/important.log|sub/x.log|sub/local|\
                 sub/deep/local|sub/a.tmp|sub/deep/b.tmp|#odd|excluded.txt|sp ace.ts|日本.ts"
        .split('|')
    {
        folders.put(file, file);
    }
    folders.put("node_modules/x/index.js", "x");
    let listed = git(&folders.user(), &["ls-files", "-z", "-o", "--exclude-standard"]);
    let mut listed: Vec<&str> = listed.split_terminator('\0').filter(|path| !path.starts_with("node_modules/")).collect();
    listed.sort_unstable();
    assert_eq!(paths(&folders.freeze()), listed);
    // The same without the repository, but for its own list.
    fs::remove_dir_all(folders.user().join(".git")).unwrap();
    fs::remove_file(folders.user().join("excluded.txt")).unwrap();
    assert_eq!(paths(&folders.freeze()), listed);
}

#[test]
fn caches_stay_out_and_what_git_tracks_stays_in() {
    let folders = Folders::new();
    folders.put("a.py", "a");
    folders.put("__pycache__/a.pyc", "x");
    assert_eq!(paths(&folders.freeze()), ["a.py"]);
    folders.put(".gitignore", "out/\n");
    folders.put("out/kept.js", "k");
    folders.put("out/other.js", "o");
    let base = folders.work(|trees| trees.freeze(&folders.user(), &strings(&["out/kept.js"]))).unwrap();
    assert_eq!(paths(&base), [".gitignore", "__pycache__/a.pyc", "a.py", "out/kept.js"]);
}

#[test]
fn a_cone_has_the_files_beside_its_folders() {
    let folders = Folders::new();
    for file in ["root.txt", "a/one.txt", "a/b/two.txt", "a/bc/no.txt", "a/c/three.txt", "z/four.txt"] {
        folders.put(file, file);
    }
    let base = folders.freeze();
    let (dirs, copy) = (strings(&["a/b"]), folders.at("copy"));
    folders.work(|trees| trees.checkout(&base, &copy, &folders.user(), Some(&dirs))).unwrap();
    assert_eq!(listing(&copy).into_keys().collect::<Vec<_>>(), ["a/b/two.txt", "a/one.txt", "root.txt"]);
    // What is outside of it was not deleted.
    assert_eq!(folders.work(|trees| trees.changes(&base, &copy, &[], Some(&dirs))).unwrap(), []);
}

#[test]
fn a_file_that_the_change_ignores_is_still_compared() {
    let folders = Folders::new();
    folders.put(".gitignore", "x.log\n");
    folders.put("a.ts", "a");
    let base = folders.freeze();
    let copy = folders.checkout(&base, "copy").unwrap();
    put(&copy, ".gitignore", "x.log\na.ts\n");
    put(&copy, "a.ts", "changed");
    put(&copy, "linked/x", "of the user");
    let changes = folders.work(|trees| trees.changes(&base, &copy, &strings(&["linked"]), None)).unwrap();
    assert_eq!(changes.iter().map(|change| change.path.as_str()).collect::<Vec<_>>(), [".gitignore", "a.ts"]);
}

#[test]
fn binary_files_are_in_the_patch_by_their_hash() {
    let folders = Folders::new();
    folders.put("i.png", [0, 1, 2]);
    let base = folders.freeze();
    let copy = folders.checkout(&base, "copy").unwrap();
    let patch_with = |bytes: [u8; 3]| {
        put(&copy, "i.png", bytes);
        folders.patch(&base, &copy)
    };
    let one = patch_with([0, 255, 2]);
    assert!(one.contains("Binary files a/i.png and b/i.png differ"));
    assert_ne!(one, patch_with([0, 254, 2]));
    assert_eq!([exact_text(b"a\xff"), exact_text(b"a\0"), exact_text("\u{feff}é".as_bytes())], [None, None, Some("\u{feff}é")]);
}
