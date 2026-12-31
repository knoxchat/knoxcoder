// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What the card of a Cargo project says about its versions (RL-25, RL-30, `context/cargoCard.ts`): the ones in the lock file, never
//! the ranges in Cargo.toml.

use knox_shell::build::pinned_crates::resolve_pinned_crates;
use knox_util::js;

/// `parseRustToolchain`: the channel in a `rust-toolchain.toml` or in the older file with only its name.
pub(super) fn toolchain_channel(text: &str) -> Option<String> {
    if let Some(quoted) = re!(r#"(?m)^\s*channel\s*=\s*"([^"]+)""#).captures(text) {
        return Some(js::trim(&quoted[1]).into());
    }
    let is_channel =
        |line: &&str| re!(r"^(stable|beta|nightly)(?:-\d{4}-\d{2}-\d{2})?$").is_match(line) || re!(r"^\d+\.\d+(?:\.\d+)?(?:-nightly|-beta)?$").is_match(line);
    text.split('\n').map(js::trim).find(is_channel).map(str::to_string)
}

/// `formatMsrvLine`.
pub(super) fn msrv_line(rust_version: Option<&str>, channel: Option<&str>, has_toolchain_file: bool) -> Option<String> {
    let mut parts = Vec::new();
    match channel.filter(|channel| !channel.is_empty()) {
        Some(channel) => parts.push(format!("channel {channel}")),
        None if has_toolchain_file => parts.push("rust-toolchain.toml present".into()),
        None => {}
    }
    parts.extend(rust_version.map(|version| format!("package.rust-version {version}")));
    let parts = parts.join("; ");
    (!parts.is_empty()).then(|| format!("MSRV / toolchain: {parts}. Pass through rustup — do not append +nightly unless miri/sanitizers are required."))
}

/// `formatPinnedCratesBlock`.
pub(super) fn pinned_crates_line(cargo_toml: &str, cargo_lock: &str) -> String {
    let Some(crates) = resolve_pinned_crates(cargo_toml, cargo_lock) else {
        return "Pinned crates: no Cargo.lock — run cargo generate-lockfile. Do not invent crate versions.".into();
    };
    if crates.is_empty() {
        return "Pinned crates (Cargo.lock): none (no direct deps resolved).".into();
    }
    let crates: Vec<String> = crates.iter().map(|pinned| format!("{} {}", pinned.name, pinned.version)).collect();
    format!("Pinned crates (Cargo.lock): {}. Use these versions, not caret ranges.", crates.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = "[package]\nname = \"demo\"\n\n[dependencies]\nserde = \"1.0\"\ntokio = { version = \"1\", features = [\"full\"] }\n\n[dev-dependencies]\ntempfile = \"3\"\n";
    const LOCK: &str = "version = 3\n\n[[package]]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"serde\"\nversion = \"1.0.210\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"tempfile\"\nversion = \"3.13.0\"\n\n[[package]]\nname = \"tokio\"\nversion = \"1.40.0\"\n";

    #[test]
    fn versions_come_from_the_lock_file() {
        assert_eq!(
            pinned_crates_line(MANIFEST, LOCK),
            "Pinned crates (Cargo.lock): serde 1.0.210, tempfile 3.13.0, tokio 1.40.0. Use these versions, not caret ranges."
        );
        assert!(pinned_crates_line(MANIFEST, "").contains("run cargo generate-lockfile"));
    }

    #[test]
    fn toolchains() {
        for (text, channel) in [
            ("[toolchain]\nchannel = \"1.76.0\"\n", Some("1.76.0")),
            ("1.76.0\n", Some("1.76.0")),
            ("stable\n", Some("stable")),
            ("# stable\n\nnightly-2026-01-02", Some("nightly-2026-01-02")),
            ("my-own\n", None),
        ] {
            assert_eq!(toolchain_channel(text).as_deref(), channel, "{text:?}");
        }
        let line = msrv_line(Some("1.76"), Some("1.76.0"), true).unwrap();
        assert!(line.contains("channel 1.76.0; package.rust-version 1.76. ") && line.contains("do not append +nightly"), "{line}");
        assert_eq!(msrv_line(None, None, false), None);
    }
}
