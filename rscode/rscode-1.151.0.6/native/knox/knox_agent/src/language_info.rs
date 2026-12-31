// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Names and line comments of languages by file extension.

use knox_util::uri;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LanguageInfo {
    pub name: &'static str,
    /// Empty for a language without line comments.
    pub line_comment: &'static str,
}

const fn language(name: &'static str, line_comment: &'static str) -> LanguageInfo {
    LanguageInfo { name, line_comment }
}

const TYPESCRIPT: LanguageInfo = language("TypeScript", "//");

pub fn of_extension(extension: &str) -> Option<LanguageInfo> {
    Some(match extension {
        "ts" | "js" | "tsx" | "jsx" => TYPESCRIPT,
        "json" => language("JSON", "//"),
        "ipynb" | "py" | "pyi" => language("Python", "#"),
        "java" => language("Java", "//"),
        "cpp" | "cxx" | "h" | "hpp" => language("C++", "//"),
        "cs" => language("C#", "//"),
        "c" => language("C", "//"),
        "scala" | "sc" => language("Scala", "//"),
        "go" => language("Go", "//"),
        "rs" => language("Rust", "//"),
        "hs" => language("Haskell", "--"),
        "php" => language("PHP", "//"),
        "rb" => language("Ruby", "#"),
        "rails" => language("Ruby on Rails", "#"),
        "swift" => language("Swift", "//"),
        "kt" => language("Kotlin", "//"),
        "clj" | "cljs" | "cljc" => language("Clojure", ";"),
        "jl" => language("Julia", "#"),
        "fs" | "fsi" | "fsx" | "fsscript" => language("F#", "//"),
        "r" | "R" => language("R", "#"),
        "dart" => language("Dart", "//"),
        "sol" => language("Solidity", "//"),
        "yaml" | "yml" => language("YAML", "#"),
        "md" => language("Markdown", ""),
        "lua" | "luau" => language("Lua", "--"),
        _ => return None,
    })
}

/// The language of a file, TypeScript when it is unknown (`languageForFilepath`).
pub fn of_uri(uri: &str) -> LanguageInfo {
    of_extension(&uri::extension(uri)).unwrap_or(TYPESCRIPT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ast::{LANGUAGES, language_of_extension};
    use crate::testing::fixture;
    use serde::Deserialize;
    use std::collections::HashMap;

    /// The tables of 2.x.
    #[derive(Deserialize)]
    struct Fixture {
        info: HashMap<String, (String, String)>,
        files: Vec<(String, String)>,
        grammars: HashMap<String, String>,
    }

    #[test]
    fn knows_the_extensions_of_2x() {
        let fixture = fixture::<Fixture>("languages.json");
        for (extension, (name, line_comment)) in &fixture.info {
            let found = of_extension(extension).unwrap();
            assert_eq!((found.name, found.line_comment), (name.as_str(), line_comment.as_str()), "{extension}");
        }
        for (uri, name) in &fixture.files {
            assert_eq!(of_uri(uri).name, name);
        }
        for (extension, grammar) in &fixture.grammars {
            // The grammar for QL is too old for tree-sitter, in 2.x too.
            let expected = LANGUAGES.into_iter().find(|language| language == grammar);
            assert_eq!(expected.is_none(), extension == "ql");
            assert_eq!(language_of_extension(extension), expected, "{extension}");
        }
    }
}
