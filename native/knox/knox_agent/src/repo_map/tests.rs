// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.

use super::*;
use crate::testing::{ScriptedLlm, fixture, grammars};
use indexmap::IndexMap;
use knox_types::Range;
use knox_util::fs_ide::FileSystemIde;
use knox_util::testing::{GlobalDir, TempDir};
use serde::Deserialize;
use std::fs;
use std::time::{Duration, Instant, UNIX_EPOCH};

fn llm(context_length: u64) -> ScriptedLlm {
    ScriptedLlm::new([""; 0]).with_context_length(context_length).with_token_count(|text| js::len(text).div_ceil(4))
}

/// Without grammars, which most of these tests do not need.
fn no_grammars() -> Arc<Grammars> {
    Arc::new(Grammars::new("/nonexistent"))
}

fn project<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> (TempDir, FileSystemIde) {
    let folder = TempDir::new("repo-map");
    for (path, contents) in files {
        let path = folder.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    let ide = FileSystemIde::new(uri::from_path(folder.path()));
    (folder, ide)
}

fn paths_only() -> RepoMapOptions {
    RepoMapOptions { relative_paths: true, skip_cache: true, ..Default::default() }
}

const C_FILE: &str = "int foo(void) { return 0; }\n";

fn kernel(file_count: usize) -> (TempDir, FileSystemIde) {
    let start = ["Makefile", "Kconfig", "MAINTAINERS", "mm/filemap.c"].map(str::to_owned);
    let drivers = (0..file_count - start.len()).map(|at| format!("drivers/d{}/f{}.c", at / 100, at % 100));
    let paths: Vec<String> = start.into_iter().chain(drivers).collect();
    project(paths.iter().map(|path| (path.as_str(), C_FILE)))
}

// What 2.x makes of the same files.

#[derive(Deserialize)]
struct Fixture {
    system: Vec<SystemCase>,
    rank: Vec<RankCase>,
    directories: Vec<DirectoryCase>,
    keys: Vec<KeyCase>,
    fingerprints: [String; 2],
    project: IndexMap<String, String>,
    maps: Vec<MapCase>,
}

#[derive(Deserialize)]
struct SystemCase {
    uri: String,
    text: String,
    signatures: Vec<String>,
}

#[derive(Deserialize)]
struct RankCase {
    paths: Vec<String>,
    query: Option<String>,
    git_touched: HashSet<String>,
    modified: HashMap<String, i64>,
    ranked: Vec<String>,
}

#[derive(Deserialize)]
struct DirectoryCase {
    paths: Vec<String>,
    map: String,
}

#[derive(Deserialize)]
struct KeyCase {
    dirs: Vec<String>,
    path: String,
    signatures: bool,
    query: String,
    key: String,
}

#[derive(Deserialize)]
struct MapCase {
    context: u64,
    include_signatures: bool,
    relative: bool,
    path: Option<String>,
    dirs: Option<Vec<String>>,
    query: Option<String>,
    map: String,
    /// The file in `repo-map`.
    cache: Option<String>,
}

#[test]
fn finds_system_signatures_like_2x() {
    for case in fixture::<Fixture>("repo_map.json").system {
        // 2.x cuts the list of an assembler file later.
        let expected = &case.signatures[..case.signatures.len().min(MAX_SIGNATURES_PER_FILE)];
        assert_eq!(signatures::system_signatures(&case.uri, &case.text), expected, "{}", case.uri);
    }
}

#[test]
fn ranks_like_2x() {
    for case in fixture::<Fixture>("repo_map.json").rank {
        let signals = Signals { query: case.query, modified: case.modified, git_touched: case.git_touched };
        assert_eq!(rank::rank(&case.paths, &signals), case.ranked);
    }
}

#[test]
fn counts_files_like_2x() {
    for case in fixture::<Fixture>("repo_map.json").directories {
        assert_eq!(rank::directory_map(&case.paths), case.map);
    }
}

#[test]
fn finds_the_cache_of_2x() {
    let global = GlobalDir::new();
    let fixture = fixture::<Fixture>("repo_map.json");
    for case in fixture.keys {
        let file = cache::file(&case.dirs, &case.path, case.signatures, &case.query).unwrap();
        assert_eq!(file, global.path().join("repo-map").join(format!("{}.json", case.key)));
    }
    let uris = ["file:///a", "file:///b"].map(str::to_owned);
    assert_eq!([cache::fingerprint(&[], 0), cache::fingerprint(&uris, 1_790_000_000_123)], fixture.fingerprints);
}

#[tokio::test]
async fn maps_a_project_like_2x() {
    let Some(grammars) = grammars() else { return };
    let global = GlobalDir::new();
    let fixture = fixture::<Fixture>("repo_map.json");
    let (folder, ide) = project(fixture.project.iter().map(|(path, contents)| (path.as_str(), contents.as_str())));
    for (at, path) in fixture.project.keys().enumerate() {
        let modified = if path == "src/point.rs" { 1_790_000_000_123 } else { 1_000_000_000_000 + at as u64 };
        let file = fs::File::options().write(true).open(folder.path().join(path)).unwrap();
        file.set_modified(UNIX_EPOCH + Duration::from_millis(modified)).unwrap();
    }
    let ide = ide.with_command_output(|_| "src/card.tsx\r\nsrc/long.ts\n\ncommit x\nmany/f77.c\n".into());
    let root = uri::from_path(folder.path());
    let here = |text: &str| text.replace("file:///w", &root);

    for (at, case) in fixture.maps.into_iter().enumerate() {
        let options = RepoMapOptions {
            include_signatures: case.include_signatures,
            dir_uris: case.dirs.map(|dirs| dirs.iter().map(|dir| here(dir)).collect()),
            relative_paths: case.relative,
            path: case.path,
            query: case.query,
            skip_cache: false,
        };
        let _ = fs::remove_dir_all(global.path().join("repo-map"));
        let map = generate_repo_map(&llm(case.context), &ide, &grammars, &options).await.unwrap();
        // The notice is new, as 2.x never got to it.
        let (map, notice) = map.split_once("\n[truncated: ").map_or((map.as_str(), None), |(map, notice)| (map, Some(notice)));
        assert_eq!(map, here(&case.map), "case {at}");
        assert_eq!(notice.is_some(), case.include_signatures && case.context == 600, "case {at}");

        let written = fs::read_dir(global.path().join("repo-map")).unwrap().next().unwrap().unwrap();
        if let Some(cache) = case.cache {
            assert_eq!(fs::read_to_string(written.path()).unwrap(), here(&cache));
        }
        assert_eq!(fs::read_to_string(paths::repo_map()).unwrap().split("\n[truncated: ").next().unwrap(), map);
    }
}

// The tests of 2.x.

fn symbol(kind: &str, name: &str, content: &str) -> Symbol {
    Symbol { filepath: "src/a.ts".into(), kind: kind.into(), name: name.into(), range: Range::default(), content: content.into() }
}

#[test]
fn a_signature_is_the_first_line() {
    let hello = symbol("function_declaration", "hello", "export function hello(name: string) {\n  return name;\n}");
    assert_eq!(symbol_signature(&hello), "export function hello(name: string) {");
    assert_eq!(symbol_signature(&symbol("class_declaration", "Foo", "   ")), "class_declaration Foo");
}

#[test]
fn an_entry_has_its_signatures_below_the_path() {
    assert_eq!(file_entry("src/a.ts", &[]), "src/a.ts\n");
    let signatures = ["export class Foo {", "export function bar() {"].map(str::to_owned);
    assert_eq!(file_entry("src/a.ts", &signatures), "src/a.ts:\n\texport class Foo {\n\texport function bar() {\n");
}

#[tokio::test]
async fn has_the_subsystems_in_a_small_context() {
    // HL-20
    let _global = GlobalDir::new();
    let (_folder, ide) = kernel(5000);
    let map = generate_repo_map(&llm(2000), &ide, &no_grammars(), &paths_only()).await.unwrap();
    for expected in ["## Subsystems", "drivers/", "mm/", "MAINTAINERS"] {
        assert!(map.contains(expected), "{expected}");
    }
}

#[tokio::test]
async fn maps_one_folder() {
    let _global = GlobalDir::new();
    let (_folder, ide) = kernel(200);
    let options = RepoMapOptions { path: Some("mm".into()), ..paths_only() };
    let map = generate_repo_map(&llm(32_000), &ide, &no_grammars(), &options).await.unwrap();
    assert!(map.contains("filemap.c") && !map.contains("drivers/"), "{map}");
}

#[tokio::test]
async fn takes_a_large_map_from_the_cache() {
    let _global = GlobalDir::new();
    let (folder, ide) = kernel(5000);
    let options = RepoMapOptions { skip_cache: false, ..paths_only() };
    let first = generate_repo_map(&llm(200_000), &ide, &no_grammars(), &options).await.unwrap();
    assert!(first.contains("## Subsystems") && first.contains("drivers/"));
    let start = Instant::now();
    // The context is not part of the key, so that a map from the cache is known by its length.
    assert_eq!(generate_repo_map(&llm(200), &ide, &no_grammars(), &options).await.unwrap(), first);
    assert!(start.elapsed() < Duration::from_secs(2));

    fs::write(folder.path().join("new.c"), C_FILE).unwrap();
    assert!(generate_repo_map(&llm(200_000), &ide, &no_grammars(), &options).await.unwrap().contains("new.c"));
}

#[tokio::test]
async fn reads_assembler_without_a_grammar() {
    // HL-23
    let _global = GlobalDir::new();
    let asm = "#include <linux/linkage.h>\nasmlinkage\nSYM_FUNC_START(copy_to_user)\n\tret\nSYM_FUNC_END(copy_to_user)\nENTRY(memcpy)\n\tret\nEND(memcpy)\n";
    let (_folder, ide) = project([("Makefile", C_FILE), ("Kconfig", C_FILE), ("arch/x86/entry.S", asm), ("mm/filemap.c", C_FILE)]);
    let options = RepoMapOptions { include_signatures: true, ..paths_only() };
    let map = generate_repo_map(&llm(32_000), &ide, &no_grammars(), &options).await.unwrap();
    for expected in ["entry.S", "SYM_FUNC_START(copy_to_user)", "ENTRY(memcpy)", "asmlinkage"] {
        assert!(map.contains(expected), "{expected}");
    }
}

#[tokio::test]
async fn leaves_out_ignored_files() {
    // HL-19
    let _global = GlobalDir::new();
    let files = [("Makefile", C_FILE), ("Kconfig", C_FILE), ("mm/filemap.c", C_FILE), ("generated/foo.c", C_FILE), ("vmlinux", C_FILE)];
    let (_folder, ide) = project(files.into_iter().chain([(".gitignore", "generated/\nvmlinux\n")]));
    let map = generate_repo_map(&llm(32_000), &ide, &no_grammars(), &paths_only()).await.unwrap();
    assert!(map.contains("mm/filemap.c") && !map.contains("generated/") && !map.contains("vmlinux"), "{map}");
}
