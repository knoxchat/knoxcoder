// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a new, empty file starts with (`core/tools/templates/fileTemplates.ts`). The texts are in `templates/`, with `%Name%` for what is
//! made of the path.

use crate::rust_defaults;
use knox_util::clock;

macro_rules! templates {
    ($($name:literal)*) => {
        /// The template with this name.
        fn source(name: &str) -> Option<&'static str> {
            match name {
                $($name => Some(include_str!(concat!("templates/", $name, ".txt"))),)*
                _ => None,
            }
        }

        #[cfg(test)]
        const NAMES: &[&str] = &[$($name),*];
    };
}

templates! {
    "typescript-react" "typescript-class" "typescript-interface" "typescript-function" "javascript-react" "javascript-module"
    "python-script" "python-class" "java-class" "rust-cargo-toml" "rust-toolchain" "rust-bin" "rust-lib" "rust-module" "go-package"
    "markdown" "html" "css" "json" "yaml" "dockerfile" "gitignore" "test-vitest" "config-eslint" "config-prettier" "config-tsconfig"
}

/// `getTemplate`: the text for a file at `path`; `None` for an unknown template.
pub fn render(template: &str, path: &str) -> Option<String> {
    let source = source(template)?;
    let mut folders = path.rsplit('/');
    let base = folders.next().map(|name| name.rfind('.').map_or(name, |dot| &name[..dot])).unwrap_or_default();
    let class = pascal_case(base);
    let mut first = class.chars();
    let name = first.next().map(|c| c.to_lowercase().chain(first).collect::<String>()).unwrap_or_default();
    let values = [
        ("%Name%", class.as_str()),
        ("%name%", &name),
        ("%base%", base),
        ("%package%", folders.next().unwrap_or("main")),
        ("%crate%", &rust_defaults::package_name(path)),
        ("%date%", &clock::now_iso()[..10]),
    ];
    // One pass, so that a name with a mark in it stays.
    let filled = re!(r"%\w+%").replace_all(source, |mark: &regex::Captures| {
        values.iter().find(|(name, _)| *name == &mark[0]).map_or_else(|| mark[0].to_string(), |(_, value)| (*value).to_string())
    });
    Some(filled.into_owned())
}

/// `toPascalCase`.
fn pascal_case(base: &str) -> String {
    let upper = |found: &regex::Captures| found[1].to_uppercase();
    let joined = re!(r"[-_.](.)").replace_all(base, upper);
    let capital = re!(r"^(.)").replace(&joined, upper);
    capital.rfind('.').map_or(&*capital, |dot| &capital[..dot]).to_string()
}

fn extension(path: &str) -> String {
    path.rsplit('.').next().unwrap_or_default().to_lowercase()
}

/// `detectTemplateFromExtension`.
pub fn detect(path: &str) -> Option<&'static str> {
    let lower = path.replace('\\', "/").to_lowercase();
    let extension = extension(path);
    let of_name = match lower.rsplit('/').next().unwrap_or_default() {
        "cargo.toml" => "rust-cargo-toml",
        "rust-toolchain.toml" | "rust-toolchain" => "rust-toolchain",
        "main.rs" => "rust-bin",
        "lib.rs" => "rust-lib",
        _ if lower.ends_with("dockerfile") => "dockerfile",
        _ if lower.ends_with(".gitignore") => "gitignore",
        _ if (lower.contains(".test.") || lower.contains(".spec.")) && matches!(extension.as_str(), "ts" | "tsx" | "js" | "jsx") => "test-vitest",
        _ if [".eslintrc.js", ".eslintrc.cjs"].iter().any(|end| lower.ends_with(end)) => "config-eslint",
        _ if [".prettierrc", ".prettierrc.json"].iter().any(|end| lower.ends_with(end)) => "config-prettier",
        _ if lower.ends_with("tsconfig.json") => "config-tsconfig",
        _ => "",
    };
    if !of_name.is_empty() {
        return Some(of_name);
    }
    Some(match extension.as_str() {
        "tsx" => "typescript-react",
        "jsx" => "javascript-react",
        "ts" => "typescript-function",
        "js" => "javascript-module",
        "py" => "python-script",
        "java" => "java-class",
        "rs" => "rust-module",
        "go" => "go-package",
        "md" => "markdown",
        "html" => "html",
        "css" => "css",
        "json" => "json",
        "yml" | "yaml" => "yaml",
        _ => return None,
    })
}

/// `detectLanguageFromExtension`: the language id of the editor.
pub fn language_of(path: &str) -> &'static str {
    if path.to_lowercase().ends_with("dockerfile") {
        return "dockerfile";
    }
    match extension(path).as_str() {
        "ts" => "typescript",
        "tsx" => "typescriptreact",
        "js" => "javascript",
        "jsx" => "javascriptreact",
        "py" => "python",
        "java" => "java",
        "rs" => "rust",
        "toml" => "toml",
        "go" => "go",
        "c" => "c",
        "cpp" => "cpp",
        "cs" => "csharp",
        "rb" => "ruby",
        "php" => "php",
        "sh" | "bash" | "zsh" => "shellscript",
        "md" => "markdown",
        "html" => "html",
        "css" => "css",
        "scss" => "scss",
        "json" => "json",
        "xml" => "xml",
        "yml" | "yaml" => "yaml",
        "sql" => "sql",
        _ => "plaintext",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rows of 2.x: path, template, language and text, with `DATE` for the day.
    #[test]
    fn templates_are_those_of_2x() {
        let rows: Vec<(String, Option<String>, String, Option<String>)> = serde_json::from_str(include_str!("../fixtures/templates.json")).unwrap();
        assert!(rows.len() > 40);
        let today = clock::now_iso()[..10].to_string();
        for (path, template, language, text) in rows {
            assert_eq!(detect(&path), template.as_deref(), "{path}");
            assert_eq!(language_of(&path), language, "{path}");
            let rendered = template.and_then(|template| render(&template, &path)).map(|text| text.replace(&today, "DATE"));
            assert_eq!(rendered, text, "{path}");
        }
    }

    #[test]
    fn every_template_is_filled_in() {
        for name in NAMES {
            let text = render(name, "com/acme/my_widget.x").unwrap();
            assert!(!re!(r"%\w+%").is_match(&text), "{name}: {text}");
        }
        assert_eq!((render("none", "a"), render("", "a")), (None, None));
    }

    #[test]
    fn rust_templates_compile() {
        let module = render("rust-module", "src/widget.rs").unwrap();
        for part in ["#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]", "pub struct Widget;", "#[cfg(test)]", "Widget::default()"] {
            assert!(module.contains(part), "{part}");
        }
        let manifest = render("rust-cargo-toml", "snake/Cargo.toml").unwrap();
        let versions = [format!("edition = \"{}\"", rust_defaults::EDITION), format!("rust-version = \"{}\"", rust_defaults::VERSION)];
        assert!(manifest.contains("name = \"snake\"") && versions.iter().all(|version| manifest.contains(version)));
        assert!(render("rust-toolchain", "rust-toolchain.toml").unwrap().contains(&format!("channel = \"{}\"", rust_defaults::VERSION)));
    }
}
