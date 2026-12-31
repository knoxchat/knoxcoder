// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What a new Cargo crate gets, whatever year the model remembers (`core/context/rustDefaults.ts`). Existing crates follow
//! their own `rust-toolchain.toml` and edition.

use knox_util::js;
use regex::Regex;
use std::borrow::Cow;

pub const EDITION: &str = "2024";
pub const VERSION: &str = "1.98.1";

/// `cargoPackageNameFromPath`: the name of a package from a path such as `snake/Cargo.toml`.
pub fn package_name(path: &str) -> String {
    let path = path.replace('\\', "/");
    let parent = path.split('/').filter(|part| !part.is_empty()).rev().nth(1).filter(|parent| *parent != ".").unwrap_or("app").to_lowercase();
    let slug = re!(r"[^a-z0-9_-]+").replace_all(&parent, "-");
    let slug = slug.trim_matches('-').trim_start_matches(|c: char| !c.is_ascii_lowercase());
    if slug.is_empty() { "app".into() } else { slug.into() }
}

pub fn is_cargo_toml(path: &str) -> bool {
    re!(r"(?i)(^|[/\\])Cargo\.toml$").is_match(path)
}

pub fn is_rust_toolchain(path: &str) -> bool {
    let path = path.replace('\\', "/");
    re!(r"(?i)^rust-toolchain(?:\.toml)?$").is_match(path.rsplit('/').next().unwrap_or(&path))
}

/// Puts `value` in the quotes that `pattern` (`(before)old(after)`) finds first.
fn replace_first(contents: &str, pattern: &Regex, value: &str) -> Option<String> {
    pattern.is_match(contents).then(|| pattern.replace(contents, format!("${{1}}{value}${{2}}")).into_owned())
}

fn upsert(contents: &str, existing: &Regex, key: &str, value: &str) -> String {
    if let Some(changed) = replace_first(contents, existing, value) {
        return changed;
    }
    let line = format!("{key} = \"{value}\"");
    let anchors = [
        re!(r#"(?m)^\s*edition\s*=\s*["'].*$"#),
        re!(r#"(?m)^\s*version\s*=\s*["'].*$"#),
        re!(r#"(?m)^\s*name\s*=\s*["'].*$"#),
        re!(r"(?m)^\s*\[package\]\s*$"),
        re!(r"(?m)^\s*\[workspace\.package\]\s*$"),
    ];
    if let Some(anchor) = anchors.iter().find_map(|anchor| anchor.find(contents)) {
        return format!("{}\n{line}{}", &contents[..anchor.end()], &contents[anchor.end()..]);
    }
    if js::trim(contents).is_empty() { format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n{line}\n") } else { format!("[package]\n{line}\n{contents}") }
}

fn manifest(contents: &str) -> String {
    let with_edition = upsert(contents, re!(r#"(?m)^(\s*edition\s*=\s*["'])[^"']*(["'])"#), "edition", EDITION);
    upsert(&with_edition, re!(r#"(?m)^(\s*rust-version\s*=\s*["'])[^"']*(["'])"#), "rust-version", VERSION)
}

fn toolchain(contents: &str) -> String {
    if let Some(changed) = replace_first(contents, re!(r#"(?m)^(\s*channel\s*=\s*["'])[^"']*(["'])"#), VERSION) {
        return changed;
    }
    let header = format!("[toolchain]\nchannel = \"{VERSION}\"");
    if let Some(found) = re!(r"(?m)^\s*\[toolchain\]\s*$").find(contents) {
        return format!("{}{header}{}", &contents[..found.start()], &contents[found.end()..]);
    }
    match js::trim(contents) {
        "" => format!("{header}\n"),
        body => format!("{header}\n{body}\n"),
    }
}

/// `applyNewRustProjectFileDefaults`: the text of a new Cargo.toml or rust-toolchain.toml with these versions; other files stay.
pub fn apply<'a>(path: &str, contents: &'a str) -> Cow<'a, str> {
    if is_cargo_toml(path) {
        Cow::Owned(manifest(contents))
    } else if is_rust_toolchain(path) {
        Cow::Owned(toolchain(contents))
    } else {
        Cow::Borrowed(contents)
    }
}

/// `alignRustPinsInSnippet`: a model that remembers `edition = "2021"` sends that as the text to replace, and [`apply`] wrote something
/// else. Only for when the exact text is not there.
pub fn align_snippet<'a>(path: &str, snippet: &'a str) -> Cow<'a, str> {
    if is_cargo_toml(path) {
        let snippet = re!(r#"(\bedition\s*=\s*["'])[^"'\r\n]*(["'])"#).replace_all(snippet, format!("${{1}}{EDITION}${{2}}"));
        Cow::Owned(re!(r#"(\brust-version\s*=\s*["'])[^"'\r\n]*(["'])"#).replace_all(&snippet, format!("${{1}}{VERSION}${{2}}")).into_owned())
    } else if is_rust_toolchain(path) {
        re!(r#"(\bchannel\s*=\s*["'])[^"'\r\n]*(["'])"#).replace_all(snippet, format!("${{1}}{VERSION}${{2}}"))
    } else {
        Cow::Borrowed(snippet)
    }
}

/// `describeRustDefaultsRewrite`: tells the model that the file is not what it sent; empty when it is.
pub fn describe_rewrite(path: &str, requested: &str, written: &str) -> String {
    if requested == written || !(is_cargo_toml(path) || is_rust_toolchain(path)) {
        return String::new();
    }
    let pins: Vec<&str> =
        crate::edit::matching::lines(written).into_iter().filter(|line| re!(r"^\s*(edition|rust-version|channel)\s*=").is_match(line)).map(js::trim).collect();
    let pins = if pins.is_empty() { format!("edition {EDITION}, rust-version {VERSION}") } else { pins.join(", ") };
    format!(
        "Knox normalized new Rust project pins in \"{path}\" ({pins}). The file on disk differs from the text you sent: read it before editing and use its exact lines as old_string."
    )
}

/// `rewriteCargoNewCommand`: older Cargo still makes crates of edition 2021.
pub fn rewrite_cargo_new(command: &str) -> Cow<'_, str> {
    let cargo_new = re!(r"(?i)\bcargo(?:\s+\+\S+)?\s+(new|init)\b");
    if !cargo_new.is_match(command) {
        return Cow::Borrowed(command);
    }
    if re!(r"\s--edition(?:\s|=)").is_match(command) {
        return re!(r#"--edition(?:\s+|=)(?:"[^"]+"|'[^']+'|\S+)"#).replace_all(command, format!("--edition {EDITION}"));
    }
    cargo_new.replace(command, format!("${{0}} --edition {EDITION}"))
}

/// `formatNewRustCratePolicy`: the rule in the system prompt.
pub fn new_crate_policy() -> String {
    format!(
        "New crate: edition {EDITION}, rust-version {VERSION}, rust-toolchain.toml channel {VERSION}. Never write edition = \"2021\" on a new Cargo.toml. \
         Existing crates: MSRV / edition from rust-toolchain.toml or package.edition — never newer syntax."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_package_is_named_after_its_folder() {
        for (path, name) in [
            ("snake/Cargo.toml", "snake"),
            ("Cargo.toml", "app"),
            ("My App/Cargo.toml", "my-app"),
            ("x\\9 lives\\Cargo.toml", "lives"),
            ("./Cargo.toml", "app"),
        ] {
            assert_eq!(package_name(path), name);
        }
    }

    #[test]
    fn new_manifests_get_the_current_versions() {
        let pins = format!("edition = \"{EDITION}\"\nrust-version = \"{VERSION}\"");
        for (before, after) in [
            ("[package]\nname = \"s\"\nversion = \"0.1.0\"\nedition = \"2021\"\n", format!("[package]\nname = \"s\"\nversion = \"0.1.0\"\n{pins}\n")),
            ("[package]\nname = \"s\"\n", format!("[package]\nname = \"s\"\n{pins}\n")),
            ("[workspace.package]\n", format!("[workspace.package]\n\n{pins}")),
            ("", format!("[package]\nname = \"app\"\nversion = \"0.1.0\"\n{pins}\n")),
            ("[dependencies]\n", format!("[package]\n{pins}\n[dependencies]\n")),
            ("rust-version = '1.70' # msrv\nedition='2018'", format!("rust-version = '{VERSION}' # msrv\nedition='{EDITION}'")),
        ] {
            assert_eq!(apply("a/Cargo.toml", before), after);
        }
        for (before, after) in [
            ("[toolchain]\nchannel = \"stable\"\n", format!("[toolchain]\nchannel = \"{VERSION}\"\n")),
            ("[toolchain]\nprofile = \"x\"\n", format!("[toolchain]\nchannel = \"{VERSION}\"\nprofile = \"x\"\n")),
            ("", format!("[toolchain]\nchannel = \"{VERSION}\"\n")),
            ("stable\n", format!("[toolchain]\nchannel = \"{VERSION}\"\nstable\n")),
        ] {
            assert_eq!(apply("rust-toolchain.toml", before), after);
        }
        assert_eq!(apply("src/main.rs", "fn main() {}"), "fn main() {}");
    }

    #[test]
    fn versions_in_old_texts_are_aligned() {
        assert_eq!(
            align_snippet("app/Cargo.toml", "edition = \"2021\"\nrust-version = \"1.70\""),
            format!("edition = \"{EDITION}\"\nrust-version = \"{VERSION}\"")
        );
        assert_eq!(align_snippet("rust-toolchain.toml", "channel = \"stable\""), format!("channel = \"{VERSION}\""));
        assert_eq!(align_snippet("src/lib.rs", "edition = \"2021\""), "edition = \"2021\"");
    }

    #[test]
    fn a_rewrite_is_told() {
        let requested = "[package]\nname = \"a\"\nedition = \"2021\"\n";
        let written = apply("a/Cargo.toml", requested);
        assert_eq!(
            describe_rewrite("a/Cargo.toml", requested, &written),
            format!(
                "Knox normalized new Rust project pins in \"a/Cargo.toml\" (edition = \"{EDITION}\", rust-version = \"{VERSION}\"). The file on disk differs from the text you sent: read it before editing and use its exact lines as old_string."
            )
        );
        assert_eq!((describe_rewrite("a/Cargo.toml", &written, &written), describe_rewrite("src/lib.rs", "a", "b")), Default::default());
    }

    #[test]
    fn cargo_new_gets_the_edition() {
        for (command, expected) in [
            ("cargo new snake", "cargo new --edition 2024 snake"),
            ("cargo +nightly init --bin", "cargo +nightly init --edition 2024 --bin"),
            ("cargo new --edition 2021 foo", "cargo new --edition 2024 foo"),
            ("cargo new --edition='2021' foo", "cargo new --edition 2024 foo"),
            ("cargo check", "cargo check"),
        ] {
            assert_eq!(rewrite_cargo_new(command), expected);
        }
    }
}
