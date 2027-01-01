use super::*;
use crate::fuzzy_scorer::prepare_query;

fn range(start_line_number: usize, start_column: usize, end_line_number: usize, end_column: usize) -> TextRange {
    TextRange { start_line_number, start_column, end_line_number, end_column }
}

// extractRange.test.ts
#[test]
fn extract_range_basics() {
    assert_eq!(extract_range_from_filter("", &[]), None);
    assert_eq!(extract_range_from_filter("/some/path", &[]), None);
    assert_eq!(extract_range_from_filter("/some/path/file.txt", &[]), None);
    let base = "/some/path/file.txt";
    for line_sep in [":", "#", "(", ":line "] {
        for col_sep in [":", "#", ","] {
            let (filter, range) = extract_range_from_filter(&format!("{base}{line_sep}20"), &[]).unwrap();
            assert_eq!((filter.as_str(), range.start_line_number, range.start_column), (base, 20, 1));
            let (filter, range) = extract_range_from_filter(&format!("{base}{line_sep}20{col_sep}"), &[]).unwrap();
            assert_eq!((filter.as_str(), range.start_line_number, range.start_column), (base, 20, 1));
            let (filter, range) = extract_range_from_filter(&format!("{base}{line_sep}20{col_sep}3"), &[]).unwrap();
            assert_eq!((filter.as_str(), range.start_line_number, range.start_column), (base, 20, 3));
        }
    }
}

#[test]
fn extract_range_allows_space_after_path() {
    let (filter, range) = extract_range_from_filter("/some/path/file.txt (19,20)", &[]).unwrap();
    assert_eq!((filter.as_str(), range.start_line_number, range.start_column), ("/some/path/file.txt", 19, 20));
}

#[test]
fn extract_range_ranges() {
    let base = "/some/path/file.txt";
    let specs = [
        (format!("{base}:20-40"), range(20, 1, 40, 1)),
        (format!("{base}:20:3-40:5"), range(20, 3, 40, 5)),
        (format!("{base}:20:3-40"), range(20, 3, 40, 1)),
        (format!("{base}#20#3-40,5"), range(20, 3, 40, 5)),
        (format!("{base}(20,3-40,5)"), range(20, 3, 40, 5)),
        (format!("{base}:20-"), range(20, 1, 20, 1)),
    ];
    for (filter, expected) in specs {
        assert_eq!(extract_range_from_filter(&filter, &[]), Some((base.to_owned(), expected)), "{filter}");
    }
    assert_eq!(extract_range_from_filter("/some/path/my-file.txt", &[]), None);
    assert_eq!(extract_range_from_filter("/some/path/file-2.txt", &[]), None);
}

#[test]
fn extract_range_unless() {
    assert_eq!(extract_range_from_filter("/some/path/file.txt@alphasymbol", &["@"]), None);
    assert_eq!(extract_range_from_filter("@/some/path/file.txt (19,20)", &["@"]), None);
    assert_eq!(extract_range_from_filter("/some/path/file.txt (19,20)@", &["@"]), None);
    assert_eq!(extract_range_from_filter("/some/@path/file.txt (19,20)", &["@"]), Some(("/some/@path/file.txt".into(), range(19, 20, 19, 20))));
    assert_eq!(extract_range_from_filter("/some/@path/file.txt:19:20", &["@"]), Some(("/some/@path/file.txt".into(), range(19, 20, 19, 20))));
    assert_eq!(extract_range_from_filter("/some/@path/file.txt#19", &["@"]), Some(("/some/@path/file.txt".into(), range(19, 1, 19, 1))));
}

#[test]
fn a_trailing_separator_opens_the_file_at_its_start() {
    assert_eq!(extract_range_from_filter("main.ts:", &[]), Some(("main.ts".into(), range(1, 1, 1, 1))));
}

/// `//var/...` is `/var/...` on macOS and Linux, and a path on UNC host `var` to the check.
#[cfg(unix)]
#[test]
fn an_absolute_path_on_a_refused_unc_host_is_not_probed() {
    let dir = std::env::temp_dir().join(format!("quick-access-unc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ts"), "").unwrap();
    let query = prepare_query(&format!("/{}", dir.join("a.ts").display()));
    let host = dir.components().nth(1).unwrap().as_os_str().to_str().unwrap().to_owned();
    files::unc::restrict_unc_access_on_this_thread(Some(&[]));
    assert_eq!(absolute_path_result(&query, "/home"), None);
    files::unc::restrict_unc_access_on_this_thread(Some(&[&host]));
    assert!(absolute_path_result(&query, "/home").is_some());
    files::unc::restrict_unc_access_on_this_thread(None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn quick_open_keeps_files_that_differ_only_in_case_distinct() {
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("quick-access-case-{}-{nonce}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let paths = [dir.join("Readme.md"), dir.join("README.md")];
    for path in &paths {
        std::fs::File::create_new(path).expect("case-sensitive file system with two distinct files");
    }
    let picks = paths.each_ref().map(|path| absolute_path_result(&prepare_query(path.to_str().unwrap()), "/home"));
    for path in &paths {
        std::fs::remove_file(path).unwrap();
    }
    std::fs::remove_dir(&dir).unwrap();
    assert_eq!(picks, paths.map(Some));
}

fn entries(root: &str, relative: &[&str]) -> Vec<FileEntry> {
    relative.iter().map(|path| FileEntry { relative_path: path.to_string(), path: Path::new(root).join(path) }).collect()
}

#[test]
fn file_results_put_label_matches_first() {
    let files = entries("/w", &["README.md", "docs/guide.md", "notes.txt", "package.json", "src/main.ts", "src/util.ts"]);
    let query = prepare_query("main");
    let results = file_search_results(&files, &query);
    assert_eq!(results, [PathBuf::from("/w/src/main.ts")]);
    let query = prepare_query("ts");
    let results = file_search_results(&files, &query);
    // Equal label scores fall back to `compareAnything`, which sorts the labels.
    assert_eq!(results, [PathBuf::from("/w/src/main.ts"), PathBuf::from("/w/src/util.ts"), PathBuf::from("/w/notes.txt")]);
}

fn large_workspace(count: usize) -> Vec<FileEntry> {
    let relative: Vec<String> = (0..count).map(|i| format!("modules/module{}/sub{}/file{i}Controller.php", i % 300, i % 17)).collect();
    entries("/w", &relative.iter().map(String::as_str).collect::<Vec<_>>())
}

// rawSearchService.ts `sortResults` keeps the top `maxResults` (`arrays.top`): the same picks as a full stable sort.
#[test]
fn file_results_over_the_limit_are_the_best_of_a_full_sort() {
    // 10,000 files, so up to four threads score them. The second folder repeats paths of the first, in other chunks: only the file
    // index orders such a pair. "b9/f" matches more files than the limit in all, but not in any chunk.
    let mut files = large_workspace(6000);
    files.extend(large_workspace(4000).into_iter().map(|file| FileEntry { path: Path::new("/v").join(&file.relative_path), ..file }));
    for filter in ["co", "file1", "m1/s", "b9/f"] {
        let query = prepare_query(filter);
        let mut cache = FuzzyScorerCache::new();
        let mut expected: Vec<&FileEntry> = files.iter().filter(|file| search::file_search::fuzzy_contains(&file.relative_path, &query.piece.normalized_lowercase)).collect();
        assert!(expected.len() > MAX_RESULTS, "{filter} matches {}", expected.len());
        expected.sort_by(|a, b| fuzzy_scorer::compare_items_by_fuzzy_score(&file_match_item(a), &file_match_item(b), &query, true, &mut cache));
        expected.truncate(MAX_RESULTS);
        let expected: Vec<PathBuf> = expected.into_iter().map(|file| file.path.clone()).collect();
        assert_eq!(sorted_file_search(&files, filter), (expected, true), "{filter}");
    }
}

// Quick Open in a 100k file workspace, scored off the main thread: 808 ms per keystroke before issue 116, 74 ms after,
// 36 ms on four threads (M1 Max). cargo gc test --release -p app -- --ignored quick_open_keystroke_time --nocapture
#[test]
#[ignore]
fn quick_open_keystroke_time() {
    let files = large_workspace(100_000);
    let start = std::time::Instant::now();
    let filters = ["c", "co", "con", "cont", "contr", "file12"];
    for filter in filters {
        file_search_results(&files, &prepare_query(filter));
    }
    let per_keystroke = start.elapsed() / filters.len() as u32;
    println!("quick open, 100k files: {per_keystroke:?} per keystroke");
    assert!(per_keystroke < std::time::Duration::from_millis(50), "{per_keystroke:?} per keystroke");
}

#[test]
fn picks_show_the_folder_relative_to_the_workspace_and_highlight_the_match() {
    let folder = Workspace::folder("/w".into());
    let workspace = Some(&folder);
    let picks = vec![FilePick::new("/w/src/main.ts".into(), workspace), FilePick::new("/w/README.md".into(), workspace)];
    assert_eq!((picks[0].label.as_str(), picks[0].description.as_str()), ("main.ts", "src"));
    assert_eq!(picks[1].description, "");
    let picks = additional_picks(picks, &prepare_query("srcmain"), &mut FuzzyScorerCache::new());
    assert_eq!(picks.len(), 1);
    assert_eq!(picks[0].label_highlights, vec![0..4]);
    assert_eq!(picks[0].description_highlights, vec![0..3]);
}

#[test]
fn history_matches_labels_unless_the_query_has_a_path_separator() {
    let history = [PathBuf::from("/w/src/util.ts"), PathBuf::from("/w/docs/guide.md")];
    let folder = Workspace::folder("/w".into());
    let workspace = Some(&folder);
    let mut cache = FuzzyScorerCache::new();
    let history = || history.iter().map(|path| FilePick::new(path.clone(), workspace)).collect();
    assert_eq!(editor_history_picks(history(), &prepare_query(""), true, false, &mut cache).len(), 2);
    assert!(editor_history_picks(history(), &prepare_query("src"), true, false, &mut cache).is_empty());
    let picks = editor_history_picks(history(), &prepare_query("src/ut"), true, false, &mut cache);
    assert_eq!(picks.iter().map(|pick| pick.label.as_str()).collect::<Vec<_>>(), ["util.ts"]);
    assert!(editor_history_picks(history(), &prepare_query("u"), false, false, &mut cache).is_empty());
    let picks = editor_history_picks(history(), &prepare_query("u"), true, false, &mut cache);
    assert_eq!(picks.iter().map(|pick| pick.label.as_str()).collect::<Vec<_>>(), ["util.ts", "guide.md"]);
}

#[test]
fn untildify_replaces_only_a_leading_home() {
    assert_eq!(untildify("~/a.txt", "/Users/me"), "/Users/me/a.txt");
    assert_eq!(untildify("~", "/Users/me"), "/Users/me");
    assert_eq!(untildify("~x/a", "/Users/me"), "~x/a");
    assert_eq!(untildify("/a/~", "/Users/me"), "/a/~");
}
