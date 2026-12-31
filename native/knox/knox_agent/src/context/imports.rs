// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The files that a file imports, and what those import (`context/dependencyGraph.ts`), found by the text of the import lines. Only the
//! folders that an import points to are listed.

use super::visible::is_inside;
use indexmap::{IndexMap, IndexSet};
use knox_types::{FileType, Ide};
use knox_util::log::Logger;
use knox_util::uri;
use std::collections::{HashMap, VecDeque};

const LOG: Logger = Logger("Imports");

const MAX_FILES: usize = 50;

/// What may be missing at the end of an import, in this order.
const ENDINGS: [&str; 7] = ["", ".ts", ".tsx", ".js", ".jsx", ".mjs", ".cjs"];
const INDEX_FILES: [&str; 4] = ["index.ts", "index.tsx", "index.js", "index.jsx"];

/// Build output and dependencies; hidden folders count as well.
const SKIPPED_FOLDERS: [&str; 6] = ["target", "build", "out", "dist", "vendor", "node_modules"];

/// `extractImports`: the relative imports of a file, each once.
fn relative_imports(text: &str) -> Vec<String> {
    let patterns = [
        // import … from "…"
        re!(r#"import\s+(?:(?:\{[^}]*\}|\*\s+as\s+\w+|\w+)(?:\s*,\s*(?:\{[^}]*\}|\*\s+as\s+\w+|\w+))*\s+from\s+)?["']([^"']+)["']"#),
        re!(r#"require\s*\(\s*["']([^"']+)["']\s*\)"#),
        re!(r#"import\s*\(\s*["']([^"']+)["']\s*\)"#),
        // Python
        re!(r"(?m)^(?:from|import)\s+([a-zA-Z0-9_.]+)"),
    ];
    let found: IndexSet<&str> = patterns.iter().flat_map(|pattern| pattern.captures_iter(text)).filter_map(|found| Some(found.get(1)?.as_str())).collect();
    found.into_iter().filter(|import| import.starts_with(['.', '/'])).map(str::to_string).collect()
}

/// The folders that were needed so far, with the kind of their entries by name. One that cannot be listed is empty.
struct Folders<'a> {
    ide: &'a dyn Ide,
    dirs: &'a [String],
    known: HashMap<String, HashMap<String, FileType>>,
}

impl Folders<'_> {
    fn is_skipped(&self, folder: &str) -> bool {
        let Some(dir) = self.dirs.iter().map(|dir| dir.trim_end_matches('/')).find(|dir| folder == *dir || is_inside(folder, dir)) else { return true };
        folder[dir.len()..].split('/').any(|name| name.starts_with('.') || SKIPPED_FOLDERS.contains(&name))
    }

    async fn kind(&mut self, folder: &str, name: &str) -> Option<FileType> {
        if self.is_skipped(folder) {
            return None;
        }
        if !self.known.contains_key(folder) {
            let entries = self.ide.list_dir(folder).await.unwrap_or_else(|error| {
                LOG.debug(format_args!("{folder} cannot be listed: {error}"));
                Vec::new()
            });
            self.known.insert(folder.into(), entries.into_iter().collect());
        }
        self.known.get(folder)?.get(name).copied()
    }

    /// `resolveImportPath`: the file that `import` in `from` means.
    async fn resolve(&mut self, import: &str, from: &str) -> Option<String> {
        if !import.starts_with('.') {
            return None;
        }
        let mut folder = uri::parent(from)?.to_string();
        let mut names: Vec<&str> = import.split('/').filter(|name| !matches!(*name, "" | ".")).collect();
        let last = names.pop().filter(|name| *name != "..");
        for name in names.into_iter().chain(last.is_none().then_some("..").filter(|_| import.ends_with(".."))) {
            folder = if name == ".." { uri::parent(&folder)?.to_string() } else { uri::join(&folder, &[name]).ok()? };
        }
        if let Some(last) = last {
            for ending in ENDINGS {
                let name = format!("{last}{ending}");
                if self.kind(&folder, &name).await == Some(FileType::File) {
                    return uri::join(&folder, &[&name]).ok();
                }
            }
            if self.kind(&folder, last).await != Some(FileType::Directory) {
                return None;
            }
            folder = uri::join(&folder, &[last]).ok()?;
        }
        for name in INDEX_FILES {
            if self.kind(&folder, name).await == Some(FileType::File) {
                return uri::join(&folder, &[name]).ok();
            }
        }
        None
    }
}

/// The files up to `max_depth` imports away from `roots`, with that distance; the roots are among them with 0. A file that cannot be read
/// is left out.
pub(super) async fn neighbors(ide: &dyn Ide, dirs: &[String], roots: &[String], max_depth: usize) -> IndexMap<String, usize> {
    let mut folders = Folders { ide, dirs, known: HashMap::new() };
    let mut found = IndexMap::new();
    let mut queue: VecDeque<(String, usize)> = roots.iter().map(|root| (root.clone(), 0)).collect();
    while found.len() < MAX_FILES
        && let Some((file, depth)) = queue.pop_front()
    {
        if found.contains_key(&file) {
            continue;
        }
        let text = match ide.read_file(&file).await {
            Ok(text) => text,
            Err(error) => {
                LOG.debug(format_args!("{file} cannot be read: {error}"));
                continue;
            }
        };
        found.insert(file.clone(), depth);
        if depth == max_depth {
            continue;
        }
        for import in relative_imports(&text) {
            if let Some(next) = folders.resolve(&import, &file).await {
                queue.push_back((next, depth + 1));
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::testing::{ROOT, World, strings};
    use crate::testing::fixture;
    use serde_json::{Value, json};

    #[test]
    fn imports_are_those_of_2_x() {
        for case in fixture::<Value>("context.json")["imports"].as_array().unwrap() {
            assert_eq!(relative_imports(case["text"].as_str().unwrap()), strings(&case["imports"]), "{}", case["text"]);
        }
    }

    #[tokio::test]
    async fn imports_are_followed_without_listing_build_output() {
        let world = World::of_files(&json!({
            "src/main.ts": "import { helper } from './lib';\nimport x from '../dist/bundle';\nimport y from '../.cache/y';\nimport z from '../../outside';\nimport '..';\nimport w from './wide/';",
            "src/lib.ts": "import deep from './a/b/c/d/e/deep';",
            "src/a/b/c/d/e/deep.ts": "import '../../far';",
            "src/a/b/c/far.js": "",
            "src/wide/index.tsx": "",
            "index.ts": "",
            "dist/bundle.js": "",
            ".cache/y.ts": "",
        }));
        let ide = world.ide();
        let found = neighbors(&*ide, &[ROOT.into()], &[format!("{ROOT}/src/main.ts"), format!("{ROOT}/missing.ts")], 2).await;
        let found: Vec<(&str, usize)> = found.iter().map(|(file, depth)| (&file[ROOT.len() + 1..], *depth)).collect();
        assert_eq!(found, [("src/main.ts", 0), ("src/lib.ts", 1), ("index.ts", 1), ("src/wide/index.tsx", 1), ("src/a/b/c/d/e/deep.ts", 2)]);
        let mut listed = ide.0.listed_folders();
        listed.sort();
        assert_eq!(listed, ["", "src", "src/a/b/c/d/e", "src/wide"]);
    }
}
