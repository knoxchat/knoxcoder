// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
use super::*;
use knox_util::testing::TempDir;
use serde::Deserialize;
use std::time::Instant;

/// Made with the functions of 2.x.
#[derive(Deserialize)]
struct Fixture {
    args: Vec<(SearchOptions, Vec<String>)>,
    types: Vec<(String, Vec<String>)>,
    summaries: Vec<(String, String, usize, usize)>,
    merges: Vec<(Vec<String>, i64, String, usize, String)>,
}

fn fixture() -> Fixture {
    serde_json::from_str(include_str!("../../fixtures/search.json")).unwrap()
}

#[test]
fn arguments_are_those_of_2x() {
    for (options, mut expected) in fixture().args {
        if cfg!(windows) {
            expected.splice(4..4, ["--path-separator".to_string(), "/".to_string()]);
        }
        assert_eq!(arguments("fn ui(&mut self,", &options), expected, "{options:?}");
    }
    for (name, expected) in fixture().types {
        let flag: Vec<String> = type_flag(&name).into_iter().filter(|part| !part.is_empty()).collect();
        assert_eq!(flag, expected, "{name}");
    }
}

#[test]
fn an_unlimited_search_has_no_limit_for_a_file() {
    let args = arguments("x", &SearchOptions { max_results: Some(UNLIMITED), ..Default::default() });
    assert!(!args.contains(&"-m".to_string()));
}

#[test]
fn summaries_are_those_of_2x() {
    for (output, mode, files, matches) in fixture().summaries {
        assert_eq!(summarize(&output, Mode::of(Some(&mode))), Summary { files, matches }, "{mode}: {output}");
    }
}

#[test]
fn merged_results_are_those_of_2x() {
    for (results, max, mode, offset, expected) in fixture().merges {
        let max = u32::try_from(max).unwrap_or(UNLIMITED);
        assert_eq!(merge(&results, max, Mode::of(Some(&mode)), offset), expected, "{max} {mode} {offset}: {results:?}");
    }
}

#[test]
fn a_path_belongs_to_the_first_folder_that_has_it() {
    let temp = TempDir::new("rg-roots");
    for path in ["app/src", "lib/core/tools"] {
        fs::create_dir_all(temp.path().join(path)).unwrap();
    }
    fs::write(temp.path().join("lib/core/tools/ripgrep.ts"), "").unwrap();
    let folders = ["app", "lib"].map(|name| temp.path().join(name));
    let all = |path: &str| roots(&folders, Some(path)).unwrap();
    let one = |path: &str| {
        let [Root { folder, path }] = <[Root; 1]>::try_from(all(path)).unwrap();
        (folder.file_name().unwrap().to_string_lossy().into_owned(), path)
    };
    for (path, expected) in [
        ("lib/core/tools/ripgrep.ts", ("lib", "core/tools/ripgrep.ts")),
        (">core/tools/ripgrep.ts", ("lib", "core/tools/ripgrep.ts")),
        ("./src", ("app", "src")),
        ("lib", ("lib", ".")),
        ("src/../src", ("app", "src")),
    ] {
        assert_eq!(one(path), (expected.0.into(), expected.1.into()), "{path}");
    }
    let outside = temp.path().join("lib/core").to_string_lossy().into_owned();
    let searched = if cfg!(windows) { outside.replace('\\', "/") } else { outside.clone() };
    assert_eq!(one(&outside), ("app".into(), searched), "an absolute path is searched where it is");
    assert_eq!(all("").len(), 2);
    assert_eq!(all(".").len(), 2);
    assert_eq!(roots(&folders, Some("no/such/dir/here")).unwrap_err(), "Search error: path not found: no/such/dir/here");
    assert_eq!(roots(&[], None).unwrap_err(), "Search error: no workspace folders");
}

#[test]
fn patterns_of_nested_ignore_files_get_their_folder() {
    for (folder, line, expected) in [
        ("pkg", "*.log", Some("pkg/**/*.log")),
        ("pkg", "/exact", Some("pkg/exact")),
        ("pkg", "a/b", Some("pkg/a/b")),
        ("pkg", "!keep.txt", Some("!pkg/**/keep.txt")),
        ("pkg", "# comment", None),
        ("pkg", "", None),
        ("pkg", "!", None),
        // 2.x made `pkg/secret/` of it, which misses `pkg/a/secret/`.
        ("pkg", "secret/", Some("pkg/**/secret/")),
        ("app/[id]", "a/b  ", Some(r"app/\[id\]/a/b")),
    ] {
        assert_eq!(prefix_pattern(folder, line).as_deref(), expected, "{line}");
    }
}

#[test]
fn nested_ignore_files_are_collected() {
    let temp = tree(&[(".knoxignore", "root-secret/\n"), ("pkg/.knoxignore", "secret/\n"), ("node_modules/x/.knoxignore", "x\n")]);
    assert_eq!(nested_ignore_files(temp.path()), [("pkg".to_string(), "secret/\n".to_string())]);
}

fn tree(files: &[(&str, &str)]) -> TempDir {
    let temp = TempDir::new("rg-tree");
    for (path, text) in files {
        let path = temp.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    temp
}

/// The binary for tests: `KNOX_TEST_RG`, or the one on the `PATH`. Without one, the tests that need it say so and pass;
/// `KNOX_REQUIRE_TEST_RG=1` makes them fail.
pub(crate) fn binary() -> Option<PathBuf> {
    let binary = std::env::var_os("KNOX_TEST_RG").map_or_else(|| PathBuf::from("rg"), PathBuf::from);
    if std::process::Command::new(&binary).arg("--version").output().is_ok() {
        return Some(binary);
    }
    assert!(std::env::var_os("KNOX_REQUIRE_TEST_RG").is_none(), "no ripgrep for tests");
    eprintln!("skipped: no ripgrep on the PATH, and KNOX_TEST_RG is not set");
    None
}

async fn find(temp: &TempDir, query: &str, options: SearchOptions) -> Option<String> {
    Some(search(&binary()?, &[temp.path().to_path_buf()], query, &options, TIME_LIMIT).await.unwrap())
}

fn files_only() -> SearchOptions {
    SearchOptions { output_mode: Some("files_with_matches".into()), ..Default::default() }
}

#[tokio::test]
async fn ignore_files_count_without_git() {
    let temp = tree(&[
        (".gitignore", "gen/\n"),
        (".knoxignore", "secret/\n"),
        ("gen/a.txt", "NEEDLE\n"),
        ("secret/b.txt", "NEEDLE\n"),
        ("keep.txt", "NEEDLE\n"),
        ("pkg/.knoxignore", "private/\n"),
        ("pkg/private/c.txt", "NEEDLE\n"),
        ("pkg/deep/private/d.txt", "NEEDLE\n"),
        ("other/private/e.txt", "NEEDLE\n"),
        ("app/[id]/.knoxignore", "/f.txt\n"),
        ("app/[id]/f.txt", "NEEDLE\n"),
        ("node_modules/x/g.txt", "NEEDLE\n"),
    ]);
    let Some(found) = find(&temp, "NEEDLE", files_only()).await else { return };
    let mut found: Vec<&str> = found.lines().collect();
    found.sort_unstable();
    assert_eq!(found, ["./keep.txt", "./other/private/e.txt"]);
}

#[tokio::test]
async fn code_is_found_as_it_is() {
    let temp = tree(&[("src/a.rs", "one\nfn ui(&mut self,\nthree\n"), ("src/b.ts", "fn ui(&mut self,\n")]);
    let rust = SearchOptions { file_type: Some("rs".into()), ..Default::default() };
    let Some(found) = find(&temp, "FN ui(&mut", rust).await else { return };
    assert_eq!(found, "./src/a.rs\n1-one\n2:fn ui(&mut self,\n3-three\n");
    let pattern = SearchOptions { fixed_strings: Some(false), ..Default::default() };
    let error = find(&temp, "fn ui(", pattern).await.unwrap();
    assert!(error.starts_with("Search error: ") && error.contains("unclosed group"), "{error}");
    let lookaround = SearchOptions { pcre2: Some(true), context_lines: Some(0), path: Some("src/a.rs".into()), ..Default::default() };
    assert_eq!(find(&temp, "t(?=hree)", lookaround).await.unwrap(), "src/a.rs\n3:three\n");
    assert_eq!(find(&temp, "zzz_no_such_text", SearchOptions::default()).await.unwrap(), NO_MATCHES);
}

#[tokio::test]
async fn all_folders_are_searched() {
    let (one, two) = (tree(&[("a.txt", "x NEEDLE\n")]), tree(&[("b.txt", "NEEDLE\n"), ("c.txt", "none\n")]));
    let Some(binary) = binary() else { return };
    let folders = [&one, &two].map(|temp| temp.path().to_path_buf());
    let found = search(&binary, &folders, "NEEDLE", &SearchOptions::default(), TIME_LIMIT).await.unwrap();
    assert_eq!(found, "./a.txt\n1:x NEEDLE\n\n\n./b.txt\n1:NEEDLE\n");
}

#[tokio::test]
async fn a_large_tree_is_searched_quickly() {
    let temp = TempDir::new("rg-large");
    for folder in 0..200 {
        let folder = temp.path().join(format!("pkg{folder}"));
        fs::create_dir(&folder).unwrap();
        for file in 0..100 {
            fs::write(folder.join(format!("f{file}.ts")), if file == 7 && folder.ends_with("pkg150") { "TARGET\n" } else { "x\n" }).unwrap();
        }
    }
    let started = Instant::now();
    let Some(found) = find(&temp, "TARGET", SearchOptions::default()).await else { return };
    assert!(found.contains("pkg150/f7.ts"));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[cfg(unix)]
mod with_a_fake {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A folder with a program `rg` that is this shell script.
    fn fake(script: &str) -> TempDir {
        let temp = tree(&[("rg", &format!("#!/bin/sh\n[ \"$1\" = probe ] && exit 0\n{script}\n"))]);
        let path = temp.path().join("rg");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        // A program that another test starts now may hold the file open for writing for a moment.
        while std::process::Command::new(&path).arg("probe").status().is_err_and(|error| error.kind() == ErrorKind::ExecutableFileBusy) {
            std::thread::sleep(Duration::from_millis(5));
        }
        temp
    }

    async fn output(script: &str, limit: Duration) -> Result<String> {
        let temp = fake(script);
        search(&temp.path().join("rg"), &[temp.path().to_path_buf()], "x", &SearchOptions { max_results: Some(UNLIMITED), ..Default::default() }, limit).await
    }

    #[tokio::test]
    async fn a_search_that_takes_too_long_says_so() {
        let output = output("printf './a.ts\\n1:x\\n2:cu'; exec sleep 30", Duration::from_millis(500)).await.unwrap();
        assert_eq!(output, "./a.ts\n1:x\n\n[search stopped: timed out after 500 ms; results are partial. Narrow with path/fileGlob/fileType.]");
        assert!(is_timeout(&output));
        assert!(!is_timeout(NO_MATCHES));
    }

    #[tokio::test]
    async fn output_has_a_limit() {
        let output = output("exec yes 1:0123456789", TIME_LIMIT).await.unwrap();
        assert!(output.ends_with("1:0123456789\n\n[search stopped: output exceeded 16777216 bytes; results are partial. Narrow with path/fileGlob/fileType.]"));
        assert!(output.len() < MAX_OUTPUT_BYTES + 200);
    }

    #[tokio::test]
    async fn errors_of_single_files_do_not_lose_matches() {
        let limit = TIME_LIMIT;
        assert_eq!(output("printf './a.ts\\n1:x\\n'; echo denied >&2; exit 2", limit).await.unwrap(), "./a.ts\n1:x\n");
        assert_eq!(output("echo ' bad pattern ' >&2; exit 2", limit).await.unwrap(), "Search error: bad pattern");
        assert_eq!(output("exit 2", limit).await.unwrap(), "Search error: Invalid search pattern");
        assert_eq!(output("echo oh >&2; exit 7", limit).await.unwrap_err().to_string(), "Process exited with code: 7. oh\n");
    }

    #[tokio::test]
    async fn dropping_a_search_stops_the_program() {
        let temp = fake("echo $$ > pid.tmp; mv pid.tmp pid; exec sleep 30");
        let (binary, folders) = (temp.path().join("rg"), [temp.path().to_path_buf()]);
        let options = SearchOptions::default();
        let search = search(&binary, &folders, "x", &options, TIME_LIMIT);
        let pid = async {
            loop {
                if let Ok(pid) = fs::read_to_string(temp.path().join("pid")) {
                    return pid.trim().to_string();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let pid = tokio::select! { _ = search => panic!("the search ended"), pid = pid => pid };
        for _ in 0..200 {
            let state = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid]).output().unwrap().stdout;
            if state.is_empty() || state.starts_with(b"Z") {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the program still runs");
    }

    #[tokio::test]
    async fn a_missing_program_is_named() {
        let temp = TempDir::new("rg-none");
        let found = search(&temp.path().join("rg"), &[temp.path().to_path_buf()], "x", &SearchOptions::default(), TIME_LIMIT).await.unwrap();
        assert_eq!(found, "Error: ripgrep binary not found. Please ensure ripgrep 15.2.0 is bundled.");
    }
}
