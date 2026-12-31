// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Lists the files of a folder without dependencies, build output and what `.gitignore` and `.knoxignore` leave out (HL-19).

use knox_types::{FileType, Ide};
use knox_util::gitignore::{Gitignore, is_relative};
use knox_util::log::Logger;
use knox_util::{js, uri};

const LOG: Logger = Logger("Walk");

/// Entries of a list. A larger tree, such as the kernel, gives a short list and not a hang.
pub const MAX_ENTRIES: usize = 100_000;

pub const IGNORE_FILES: [&str; 2] = [".gitignore", ".knoxignore"];

const SKIPPED_NAMES: &[&str] = &[
    "node_modules",
    ".git",
    ".svn",
    ".hg",
    "dist",
    "build",
    "out",
    "target",
    "bin",
    "obj",
    "coverage",
    ".next",
    ".nuxt",
    ".vscode",
    ".idea",
    "__pycache__",
    ".pytest_cache",
    "venv",
    ".venv",
    "env",
    ".env",
];

const SKIPPED_ENDINGS: &[&str] = &[
    ".log",
    ".tmp",
    ".temp",
    ".cache",
    ".DS_Store",
    ".git",
    ".svn",
    ".hg",
    ".lock",
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    ".min.js",
    ".min.css",
    ".map",
    ".exe",
    ".dll",
    ".so",
    ".dylib",
    ".o",
    ".obj",
    ".ko",
    ".dtb",
    ".dtbo",
    ".mod.c",
    ".cmd",
    ".pyc",
    ".pyo",
    ".class",
    ".jar",
    ".war",
    ".ear",
];

/// What a kernel build leaves behind under names without an extension.
pub const KERNEL_ARTIFACTS: &[&str] = &["vmlinux", "vmlinux.bin", "System.map", "Module.symvers", "modules.order", "modules.builtin"];

fn is_skipped(name: &str) -> bool {
    matches!(name, "." | "..") || SKIPPED_NAMES.contains(&name) || KERNEL_ARTIFACTS.contains(&name) || SKIPPED_ENDINGS.iter().any(|end| name.ends_with(end))
}

/// The ignore files of a walk. Each one speaks about the folder it is in.
#[derive(Default)]
pub struct IgnoreLayers(Vec<Layer>);

struct Layer {
    folder: String,
    file: &'static str,
    rules: Gitignore,
}

impl IgnoreLayers {
    /// The ignore files in `folders`, which are URIs. More follow with [`Self::read`].
    pub async fn load(ide: &dyn Ide, folders: impl IntoIterator<Item = &str>) -> Self {
        let mut layers = Self::default();
        for folder in folders {
            for name in IGNORE_FILES {
                layers.read(ide, folder, name).await;
            }
        }
        layers
    }

    /// Reads `name` in `folder` when it is an ignore file that exists.
    pub async fn read(&mut self, ide: &dyn Ide, folder: &str, name: &str) {
        let folder = folder.strip_suffix('/').unwrap_or(folder);
        let Some(file) = IGNORE_FILES.into_iter().find(|file| *file == name) else { return };
        if folder.is_empty() || self.0.iter().any(|layer| layer.folder == folder && layer.file == file) {
            return;
        }
        let read = async {
            let uri = uri::join(folder, &[file])?;
            anyhow::Ok(if ide.file_exists(&uri).await? { Some(ide.read_file(&uri).await?) } else { None })
        };
        match read.await {
            Ok(Some(text)) => self.add(folder, file, &text),
            Ok(None) => {}
            Err(error) => LOG.warn(format_args!("{file} in {folder} cannot be read: {error}")),
        }
    }

    fn add(&mut self, folder: &str, file: &'static str, text: &str) {
        if js::trim(text).is_empty() {
            return;
        }
        match Gitignore::new([text]) {
            Ok(rules) => self.0.push(Layer { folder: folder.into(), file, rules }),
            Err(error) => LOG.warn(format_args!("{file} in {folder} cannot be used: {error}")),
        }
    }

    /// Whether a rule leaves `uri` out. An ignore file is always there.
    pub fn ignores(&self, uri: &str, is_dir: bool) -> bool {
        let uri = uri.strip_suffix('/').unwrap_or(uri);
        let name = uri.rsplit('/').next().unwrap_or_default();
        if IGNORE_FILES.contains(&name) {
            return false;
        }
        self.0.iter().any(|layer| {
            layer.path_of(uri).is_some_and(|path| is_relative(&path) && (layer.rules.ignores(&path) || (is_dir && layer.rules.ignores(&format!("{path}/")))))
        })
    }
}

impl Layer {
    /// `uri` relative to the folder; None outside.
    fn path_of(&self, uri: &str) -> Option<String> {
        let inside = uri.strip_prefix(self.folder.as_str()).and_then(|rest| rest.strip_prefix('/'));
        if let Some(path) = inside {
            return Some(path.split('/').map(|part| js::decode_uri_component(part).unwrap_or_else(|| part.into())).collect::<Vec<_>>().join("/"));
        }
        // The same folder may be written in another way, for example with `%40`.
        let (path, folder) = (uri::to_path(uri), uri::to_path(&self.folder));
        Some(path.strip_prefix(folder).ok()?.to_string_lossy().replace('\\', "/"))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Options<'a> {
    /// Also list folders.
    pub with_dirs: bool,
    pub max_entries: usize,
    pub use_ignore_files: bool,
    /// The ignore files of these count too, for a walk of a folder in them.
    pub workspace_dirs: &'a [String],
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self { with_dirs: false, max_entries: MAX_ENTRIES, use_ignore_files: true, workspace_dirs: &[] }
    }
}

/// A file or folder that a walk found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub uri: String,
    pub is_dir: bool,
}

/// The URIs of all files below `folder`. Links are not followed.
pub async fn walk(ide: &dyn Ide, folder: &str, options: Options<'_>) -> Vec<String> {
    entries(ide, folder, options).await.into_iter().map(|entry| entry.uri).collect()
}

/// [`walk`], for those who list folders and need to tell them from files.
pub async fn entries(ide: &dyn Ide, folder: &str, options: Options<'_>) -> Vec<Entry> {
    let mut found = Vec::new();
    let mut layers = IgnoreLayers::default();
    if options.use_ignore_files {
        let folders: Vec<&str> = std::iter::once(folder).chain(options.workspace_dirs.iter().map(String::as_str)).collect();
        layers = IgnoreLayers::load(ide, folders).await;
    }
    let mut open = Vec::new();
    let mut next = Some(folder.to_string());
    loop {
        if let Some(folder) = next.take() {
            match ide.list_dir(&folder).await {
                Ok(entries) => {
                    if options.use_ignore_files {
                        for (name, _) in entries.iter().filter(|(_, kind)| *kind == FileType::File) {
                            layers.read(ide, &folder, name).await;
                        }
                    }
                    open.push((folder, entries.into_iter()));
                }
                Err(error) => LOG.warn(format_args!("Error walking directory {folder}: {error}")),
            }
        }
        let Some((folder, entries)) = open.last_mut() else { break };
        let Some((name, kind)) = entries.next() else {
            open.pop();
            continue;
        };
        if found.len() >= options.max_entries {
            break;
        }
        let is_dir = kind == FileType::Directory;
        if is_skipped(&name) || !(is_dir || kind == FileType::File) {
            continue;
        }
        let uri = match uri::join(folder, &[&name]) {
            Ok(uri) if !layers.ignores(&uri, is_dir) => uri,
            Ok(_) => continue,
            Err(error) => {
                LOG.warn(format_args!("{name} in {folder} is left out: {error}"));
                continue;
            }
        };
        if !is_dir || options.with_dirs {
            found.push(Entry { uri: uri.clone(), is_dir });
        }
        next = is_dir.then_some(uri);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;

    async fn list(files: &[(&str, &str)], options: Options<'_>) -> Vec<String> {
        let dir = TempDir::new("walk");
        for (name, text) in files {
            let file = dir.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let root = uri::from_path(dir.path());
        let found = walk(&FileSystemIde::new(root.clone()), &root, options).await;
        found.iter().map(|uri| uri.strip_prefix(&format!("{root}/")).unwrap().to_string()).collect()
    }

    const TREE: &[(&str, &str)] = &[
        ("Makefile", ""),
        ("arch/x86/foo.c", ""),
        ("arch/a b.c", ""),
        ("node_modules/pkg/index.js", ""),
        (".git/HEAD", ""),
        ("vmlinux", ""),
        ("mm/filemap.ko", ""),
    ];

    #[tokio::test]
    async fn folders_are_searched() {
        assert_eq!(list(TREE, Options::default()).await, ["Makefile", "arch/a%20b.c", "arch/x86/foo.c"]);
        let with_dirs = Options { with_dirs: true, ..Options::default() };
        assert_eq!(list(TREE, with_dirs).await, ["Makefile", "arch", "arch/a%20b.c", "arch/x86", "arch/x86/foo.c", "mm"]);
        assert_eq!(list(TREE, Options { max_entries: 1, ..Options::default() }).await, ["Makefile"]);

        let dir = TempDir::new("walk-entries");
        std::fs::create_dir_all(dir.path().join("a.b")).unwrap();
        std::fs::write(dir.path().join("a.b/c"), "").unwrap();
        let root = uri::from_path(dir.path());
        let found = entries(&FileSystemIde::new(root.clone()), &root, with_dirs).await;
        assert_eq!(found, [Entry { uri: format!("{root}/a.b"), is_dir: true }, Entry { uri: format!("{root}/a.b/c"), is_dir: false }]);
    }

    #[tokio::test]
    async fn ignore_files_count_in_their_folder() {
        let tree = &[
            (".gitignore", "*.ko\ngenerated/\n"),
            (".knoxignore", "big.txt\n"),
            ("big.txt", ""),
            ("generated/foo.c", ""),
            ("mm/filemap.c", ""),
            ("pkg/.knoxignore", "secret/\n"),
            ("pkg/ok.c", ""),
            ("pkg/secret/hidden.c", ""),
            ("secret/shown.c", ""),
        ];
        let expected = [".gitignore", ".knoxignore", "mm/filemap.c", "pkg/.knoxignore", "pkg/ok.c", "secret/shown.c"];
        assert_eq!(list(tree, Options::default()).await, expected);
        assert_eq!(list(tree, Options { use_ignore_files: false, ..Options::default() }).await.len(), tree.len());
    }

    #[tokio::test]
    async fn a_walk_inside_a_workspace_sees_its_rules() {
        let dir = TempDir::new("walk-inside");
        std::fs::create_dir_all(dir.path().join("mm")).unwrap();
        std::fs::write(dir.path().join(".gitignore"), "*.bak").unwrap();
        std::fs::write(dir.path().join("mm/a.bak"), "").unwrap();
        let root = uri::from_path(dir.path());
        let ide = FileSystemIde::new(root.clone());
        let inside = uri::join(&root, &["mm"]).unwrap();
        assert_eq!(walk(&ide, &inside, Options::default()).await.len(), 1);
        assert_eq!(walk(&ide, &inside, Options { workspace_dirs: &[root], ..Options::default() }).await, [""; 0]);
    }

    #[test]
    fn layers() {
        let mut layers = IgnoreLayers::default();
        layers.add("file:///tmp/ws", ".gitignore", "*.ko\nvmlinux\ngenerated/\n!.gitignore\n*.o");
        layers.add("file:///tmp/ws/drivers", ".gitignore", "staging/\n");
        let cases = [
            ("mm/filemap.ko", false, true),
            ("vmlinux", false, true),
            ("generated", true, true),
            ("generated/foo.c", false, true),
            ("mm/filemap.c", false, false),
            (".gitignore", false, false),
            ("drivers/staging", true, true),
            ("mm/staging/foo.c", false, false),
        ];
        for (path, is_dir, ignored) in cases {
            assert_eq!(layers.ignores(&format!("file:///tmp/ws/{path}"), is_dir), ignored, "{path}");
        }
        assert!(layers.ignores("file:///tmp/%77s/vmlinux", false));
        assert!(!layers.ignores("file:///tmp/other/vmlinux", false));
    }
}
