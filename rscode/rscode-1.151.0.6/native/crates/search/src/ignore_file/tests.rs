use super::*;

/// ignoreFile.test.ts `runAssert`, with and without a `/someFolder` prefix; a trailing `/` marks a folder.
fn check(contents: &str, location: &str, input: &str, should_match: bool, traverse: bool, ignore_case: bool) {
    let is_dir = input.ends_with('/');
    let raw = input.trim_end_matches('/');
    for prefix in ["", "/someFolder"] {
        let file = IgnoreFile::new(contents, &format!("{prefix}{location}"), None, ignore_case);
        let path = format!("{prefix}{raw}");
        let result = if traverse { file.is_path_included_in_traversal(&path, is_dir) } else { file.is_arbitrary_path_ignored(&path, is_dir) };
        assert_eq!(result, should_match, "{location}: {contents:?} traverse {traverse}, is_dir {is_dir}, {path}");
    }
}

fn no_traverses(contents: &str, location: &str, input: &str) {
    check(contents, location, input, false, true, false);
}

fn traverses(contents: &str, location: &str, input: &str) {
    check(contents, location, input, true, true, false);
}

fn ignore_match(contents: &str, location: &str, input: &str) {
    check(contents, location, input, true, false, false);
}

fn no_ignore_match(contents: &str, location: &str, input: &str) {
    check(contents, location, input, false, false, false);
}

#[test]
fn paths_with_trailing_slashes_do_not_match_files() {
    let i = "node_modules/\n";

    no_ignore_match(i, "/", "/node_modules");
    ignore_match(i, "/", "/node_modules/");

    no_ignore_match(i, "/", "/inner/node_modules");
    ignore_match(i, "/", "/inner/node_modules/");
}

#[test]
fn parsing_simple_gitignore_files() {
    let mut i = "node_modules\nout\n";

    ignore_match(i, "/", "/node_modules");
    no_traverses(i, "/", "/node_modules");
    ignore_match(i, "/", "/node_modules/file");
    ignore_match(i, "/", "/dir/node_modules");
    ignore_match(i, "/", "/dir/node_modules/file");

    ignore_match(i, "/", "/out");
    no_traverses(i, "/", "/out");
    ignore_match(i, "/", "/out/file");
    ignore_match(i, "/", "/dir/out");
    ignore_match(i, "/", "/dir/out/file");

    i = "/node_modules\n/out\n";

    ignore_match(i, "/", "/node_modules");
    ignore_match(i, "/", "/node_modules/file");
    no_ignore_match(i, "/", "/dir/node_modules");
    no_ignore_match(i, "/", "/dir/node_modules/file");

    ignore_match(i, "/", "/out");
    ignore_match(i, "/", "/out/file");
    no_ignore_match(i, "/", "/dir/out");
    no_ignore_match(i, "/", "/dir/out/file");

    i = "node_modules/\nout/\n";

    no_ignore_match(i, "/", "/node_modules");
    ignore_match(i, "/", "/node_modules/");
    ignore_match(i, "/", "/node_modules/file");
    ignore_match(i, "/", "/dir/node_modules/");
    no_ignore_match(i, "/", "/dir/node_modules");
    ignore_match(i, "/", "/dir/node_modules/file");

    ignore_match(i, "/", "/out/");
    no_ignore_match(i, "/", "/out");
    ignore_match(i, "/", "/out/file");
    no_ignore_match(i, "/", "/dir/out");
    ignore_match(i, "/", "/dir/out/");
    ignore_match(i, "/", "/dir/out/file");
}

#[test]
fn parsing_files_in_folder_exclude() {
    let mut i = "node_modules/*\n";

    no_ignore_match(i, "/", "/node_modules");
    no_ignore_match(i, "/", "/node_modules/");
    traverses(i, "/", "/node_modules");
    traverses(i, "/", "/node_modules/");
    ignore_match(i, "/", "/node_modules/something");
    no_traverses(i, "/", "/node_modules/something");
    ignore_match(i, "/", "/node_modules/something/else");
    ignore_match(i, "/", "/node_modules/@types");
    no_traverses(i, "/", "/node_modules/@types");

    i = "node_modules/**/*\n";

    no_ignore_match(i, "/", "/node_modules");
    no_ignore_match(i, "/", "/node_modules/");
    ignore_match(i, "/", "/node_modules/something");
    ignore_match(i, "/", "/node_modules/something/else");
    ignore_match(i, "/", "/node_modules/@types");
}

#[test]
fn parsing_simple_negations() {
    let mut i = "node_modules/*\n!node_modules/@types\n";

    no_ignore_match(i, "/", "/node_modules");
    traverses(i, "/", "/node_modules");

    ignore_match(i, "/", "/node_modules/something");
    no_traverses(i, "/", "/node_modules/something");
    ignore_match(i, "/", "/node_modules/something/else");

    no_ignore_match(i, "/", "/node_modules/@types");
    traverses(i, "/", "/node_modules/@types");
    traverses(i, "/", "/node_modules/@types/boop");

    i = "*.log\n!important.log\n";

    ignore_match(i, "/", "/test.log");
    ignore_match(i, "/", "/inner/test.log");

    no_ignore_match(i, "/", "/important.log");
    no_ignore_match(i, "/", "/inner/important.log");

    no_traverses(i, "/", "/test.log");
    no_traverses(i, "/", "/inner/test.log");
    traverses(i, "/", "/important.log");
    traverses(i, "/", "/inner/important.log");
}

#[test]
fn nested_gitignores() {
    let mut i = "node_modules\nout\n";

    ignore_match(i, "/inner/", "/inner/node_modules");
    ignore_match(i, "/inner/", "/inner/more/node_modules");


    i = "/node_modules\n/out\n";

    ignore_match(i, "/inner/", "/inner/node_modules");
    no_ignore_match(i, "/inner/", "/inner/more/node_modules");
    no_ignore_match(i, "/inner/", "/node_modules");

    i = "node_modules/\nout/\n";

    no_ignore_match(i, "/inner/", "/inner/node_modules");
    ignore_match(i, "/inner/", "/inner/node_modules/");
    no_ignore_match(i, "/inner/", "/inner/more/node_modules");
    ignore_match(i, "/inner/", "/inner/more/node_modules/");
    no_ignore_match(i, "/inner/", "/node_modules");
}

#[test]
fn file_extension_matches() {
    let mut i = "*.js\n";

    no_ignore_match(i, "/", "/myFile.ts");
    ignore_match(i, "/", "/myFile.js");
    no_ignore_match(i, "/", "/inner/myFile.ts");
    ignore_match(i, "/", "/inner/myFile.js");

    i = "/*.js";
    no_ignore_match(i, "/", "/myFile.ts");
    ignore_match(i, "/", "/myFile.js");
    no_ignore_match(i, "/", "/inner/myFile.ts");
    no_ignore_match(i, "/", "/inner/myFile.js");

    i = "**/*.js";
    no_ignore_match(i, "/", "/myFile.ts");
    ignore_match(i, "/", "/myFile.js");
    no_ignore_match(i, "/", "/inner/myFile.ts");
    ignore_match(i, "/", "/inner/myFile.js");
    no_ignore_match(i, "/", "/inner/more/myFile.ts");
    ignore_match(i, "/", "/inner/more/myFile.js");

    i = "inner/*.js";
    no_ignore_match(i, "/", "/myFile.ts");
    no_ignore_match(i, "/", "/myFile.js");
    no_ignore_match(i, "/", "/inner/myFile.ts");
    ignore_match(i, "/", "/inner/myFile.js");
    no_ignore_match(i, "/", "/inner/more/myFile.ts");
    no_ignore_match(i, "/", "/inner/more/myFile.js");

    i = "/inner/*.js";
    no_ignore_match(i, "/", "/myFile.ts");
    no_ignore_match(i, "/", "/myFile.js");
    no_ignore_match(i, "/", "/inner/myFile.ts");
    ignore_match(i, "/", "/inner/myFile.js");
    no_ignore_match(i, "/", "/inner/more/myFile.ts");
    no_ignore_match(i, "/", "/inner/more/myFile.js");

    i = "**/inner/*.js";
    no_ignore_match(i, "/", "/myFile.ts");
    no_ignore_match(i, "/", "/myFile.js");
    no_ignore_match(i, "/", "/inner/myFile.ts");
    ignore_match(i, "/", "/inner/myFile.js");
    no_ignore_match(i, "/", "/inner/more/myFile.ts");
    no_ignore_match(i, "/", "/inner/more/myFile.js");

    i = "**/inner/**/*.js";
    no_ignore_match(i, "/", "/myFile.ts");
    no_ignore_match(i, "/", "/myFile.js");
    no_ignore_match(i, "/", "/inner/myFile.ts");
    ignore_match(i, "/", "/inner/myFile.js");
    no_ignore_match(i, "/", "/inner/more/myFile.ts");
    ignore_match(i, "/", "/inner/more/myFile.js");

    i = "**/more/*.js";
    no_ignore_match(i, "/", "/myFile.ts");
    no_ignore_match(i, "/", "/myFile.js");
    no_ignore_match(i, "/", "/inner/myFile.ts");
    no_ignore_match(i, "/", "/inner/myFile.js");
    no_ignore_match(i, "/", "/inner/more/myFile.ts");
    ignore_match(i, "/", "/inner/more/myFile.js");
}

#[test]
fn real_world_example_vscode_js_debug() {
    let i = ".cache/
        .profile/
        .cdp-profile/
        .headless-profile/
        .vscode-test/
        .DS_Store
        node_modules/
        out/
        dist
        /coverage
        /.nyc_output
        demos/web-worker/vscode-pwa-dap.log
        demos/web-worker/vscode-pwa-cdp.log
        .dynamic-testWorkspace
        **/test/**/*.actual
        /testWorkspace/web/tmp
        /testWorkspace/**/debug.log
        /testWorkspace/webview/win/true/
        *.cpuprofile";

    let included = [
        "/distro",

        "/inner/coverage",
        "/inner/.nyc_output",

        "/inner/demos/web-worker/vscode-pwa-dap.log",
        "/inner/demos/web-worker/vscode-pwa-cdp.log",

        "/testWorkspace/webview/win/true",

        "/a/best/b/c.actual",
        "/best/b/c.actual",
    ];

    let excluded = [
        "/.profile/",
        "/inner/.profile/",

        "/.DS_Store",
        "/inner/.DS_Store",

        "/coverage",
        "/.nyc_output",

        "/demos/web-worker/vscode-pwa-dap.log",
        "/demos/web-worker/vscode-pwa-cdp.log",

        "/.dynamic-testWorkspace",
        "/inner/.dynamic-testWorkspace",

        "/test/.actual",
        "/test/hello.actual",
        "/a/test/.actual",
        "/a/test/b.actual",
        "/a/test/b/.actual",
        "/a/test/b/c.actual",
        "/a/b/test/.actual",
        "/a/b/test/f/c.actual",

        "/testWorkspace/web/tmp",

        "/testWorkspace/debug.log",
        "/testWorkspace/a/debug.log",
        "/testWorkspace/a/b/debug.log",

        "/testWorkspace/webview/win/true/",

        "/.cpuprofile",
        "/a.cpuprofile",
        "/aa/a.cpuprofile",
        "/aaa/aa/a.cpuprofile",
    ];

    for include in included {
        no_ignore_match(i, "/", include);
    }

    for exclude in excluded {
        ignore_match(i, "/", exclude);
    }
}

#[test]
fn real_world_example_vscode() {
    let i = ".DS_Store
        .cache
        npm-debug.log
        Thumbs.db
        node_modules/
        .build/
        extensions/**/dist/
        /out*/
        /extensions/**/out/
        src/vs/server
        resources/server
        build/node_modules
        coverage/
        test_data/
        test-results/
        yarn-error.log
        vscode.lsif
        vscode.db
        /.profile-oss";

    let included = [
        "/inner/extensions/dist",
        "/inner/extensions/boop/dist/test",
        "/inner/extensions/boop/doop/dist",
        "/inner/extensions/boop/doop/dist/test",
        "/inner/extensions/boop/doop/dist/test",

        "/inner/extensions/out/test",
        "/inner/extensions/boop/out",
        "/inner/extensions/boop/out/test",

        "/inner/out/",
        "/inner/out/test",
        "/inner/out1/",
        "/inner/out1/test",
        "/inner/out2/",
        "/inner/out2/test",

        "/inner/.profile-oss",

        // Files.
        "/extensions/dist",
        "/extensions/boop/doop/dist",
        "/extensions/boop/out",
    ];

    let excluded = [
        "/extensions/dist/",
        "/extensions/boop/dist/test",
        "/extensions/boop/doop/dist/",
        "/extensions/boop/doop/dist/test",
        "/extensions/boop/doop/dist/test",

        "/extensions/out/test",
        "/extensions/boop/out/",
        "/extensions/boop/out/test",

        "/out/",
        "/out/test",
        "/out1/",
        "/out1/test",
        "/out2/",
        "/out2/test",

        "/.profile-oss",
    ];

    for include in included {
        no_ignore_match(i, "/", include);
    }

    for exclude in excluded {
        ignore_match(i, "/", exclude);
    }

}



fn run_test(pattern: &str, included: &[&str], excluded: &[&str]) {
    for include in included {
        no_ignore_match(pattern, "/", include);
    }
    for exclude in excluded {
        ignore_match(pattern, "/", exclude);
    }
}

#[test]
fn various_advanced_constructs_found_in_popular_repos() {
    run_test(
        "**/node_modules\n/packages/*/dist",
        &["/inner/packages/a/dist", "/inner/packages/abc/dist", "/inner/packages/abc/dist/test", "/packages/dist", "/packages/dist/test", "/packages/a/b/dist", "/packages/a/b/dist/test"],
        &["/node_modules", "/test/node_modules", "/node_modules/test", "/test/node_modules/test", "/packages/a/dist", "/packages/abc/dist", "/packages/abc/dist/test"],
    );
    run_test(
        ".yarn/*\n# !.yarn/cache\n!.yarn/patches\n!.yarn/plugins\n!.yarn/releases\n!.yarn/sdks\n!.yarn/versions",
        &["/inner/.yarn/test", "/inner/.yarn/cache", "/.yarn/patches", "/.yarn/plugins", "/.yarn/releases", "/.yarn/sdks", "/.yarn/versions"],
        &["/.yarn/test", "/.yarn/cache"],
    );
    run_test(
        "[._]*s[a-w][a-z]\n[._]s[a-w][a-z]\n*.un~\n*~",
        &["/.jaa"],
        &["/~", "/abc~", "/inner/~", "/inner/abc~", "/.un~", "/a.un~", "/test/.un~", "/test/a.un~", "/.saa", "/....saa", "/._._sby", "/inner/._._sby", "/_swz"],
    );
    // Upstream lists the patterns of five more repos with no paths to check ("TODO: the rest of these").
}

#[test]
fn child_negation_overrides_parent_ignore() {
    let parent = Arc::new(IgnoreFile::new(".myconfig\n", "/", None, false));
    let child = IgnoreFile::new("!.myconfig/\n", "/", Some(parent.clone()), false);
    assert!(!child.is_arbitrary_path_ignored("/.myconfig", true));
    assert!(!child.is_arbitrary_path_ignored("/.myconfig/settings/test.md", false));

    let child_no_negation = IgnoreFile::new("node_modules/\n", "/", Some(parent), false);
    assert!(child_no_negation.is_arbitrary_path_ignored("/.myconfig", true));
    assert!(child_no_negation.is_arbitrary_path_ignored("/.myconfig/settings/test.md", false));
}

#[test]
fn child_negation_overrides_parent_ignore_for_files() {
    let parent = Arc::new(IgnoreFile::new("*.log\n", "/", None, false));
    let child = IgnoreFile::new("!important.log\n", "/", Some(parent), false);
    assert!(!child.is_arbitrary_path_ignored("/important.log", false));
    assert!(child.is_arbitrary_path_ignored("/other.log", false));
}

#[test]
fn case_insensitive_ignore_files() {
    check("node_modules/\n", "/", "/Node_Modules/", false, false, false);
    check("node_modules/\n", "/", "/Node_Modules/", true, false, true);

    check("NODE_MODULES/\n", "/", "/Node_Modules/", false, false, false);
    check("NODE_MODULES/\n", "/", "/Node_Modules/", true, false, true);

    let f3 = "\n\t\t\ttemp/*\n\t\t\t!temp/keep\n\t\t";
    check(f3, "/", "/TEMP/other", false, false, false);
    check(f3, "/", "/temp/KEEP", true, false, false);
    check(f3, "/", "/TEMP/other", true, false, true);
    check(f3, "/", "/TEMP/KEEP", false, false, true);
}
