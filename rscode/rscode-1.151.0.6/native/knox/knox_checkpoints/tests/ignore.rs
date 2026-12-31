// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! The ignore rules against the results of the npm package `ignore` 7.0.18 on random patterns.

use knox_checkpoints::ignore::Gitignore;
use serde::Deserialize;

#[derive(Deserialize)]
struct Fixture {
    paths: Vec<String>,
    /// The ignore file, and for each path whether it is ignored.
    cases: Vec<(String, String)>,
}

#[test]
fn the_rules_are_those_of_the_npm_package() {
    let file = std::env::var_os("KNOX_IGNORE_FIXTURE")
        .map_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ignore.json").into(), std::path::PathBuf::from);
    let Fixture { paths, cases } = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let mut wrong = Vec::new();
    for (text, expected) in cases {
        let rules = Gitignore::new([text.as_str()]).unwrap_or_else(|error| panic!("{text:?}: {error}"));
        for (path, expected) in paths.iter().zip(expected.bytes()) {
            if rules.ignores(path) != (expected == b'1') {
                wrong.push(format!("{text:?} on {path:?} should be {}", expected == b'1'));
            }
        }
    }
    assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong[..wrong.len().min(40)].join("\n"));
}
