// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Which check follows an edit (K-082, `core/tools/postEditVerification.ts`): the build command when there is one, else the language
//! server, unless it cannot judge the file.

use crate::guards;
use crate::tool::{Args, text};
use knox_shell::build::cargo::{CrateHints, is_rust_library};
use knox_types::{ContextItem, Ide, VerifyMode};
use knox_util::log::Logger;
use knox_util::uri;
use serde_json::Value;

const LOG: Logger = Logger("Verify");

fn file_name(path: &str) -> String {
    let path = path.split('?').next().unwrap_or(path).replace('\\', "/");
    path.rsplit('/').next().unwrap_or(&path).to_lowercase()
}

/// `isRustLanguagePath`: rust-analyzer judges these when it runs.
pub fn is_rust(path: &str) -> bool {
    let name = file_name(path);
    name.ends_with(".rs") || name == "cargo.toml"
}

/// `isLspWeakLanguagePath`: without `compile_commands.json`, what clangd says about C, assembly, device trees and Kconfig is old or wrong.
pub(crate) fn is_beyond_lsp(path: &str) -> bool {
    let name = file_name(path);
    if matches!(name.as_str(), "makefile" | "gnumakefile" | "kbuild") || name.starts_with("kconfig") {
        return true;
    }
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
    matches!(extension, "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hxx" | "s" | "asm" | "lds" | "dts" | "dtsi")
}

/// `shouldSkipLspVerify`.
pub fn skips_lsp(path: &str, mode: Option<VerifyMode>, command: &str, has_rust_analyzer: bool) -> bool {
    matches!(mode, Some(VerifyMode::Off | VerifyMode::Command)) || !command.trim().is_empty() || is_beyond_lsp(path) || (is_rust(path) && !has_rust_analyzer)
}

/// `lspVerifySkippedItem`: tells the model how to check the file instead.
pub fn skipped(path: &str) -> ContextItem {
    let (why, text) = if is_rust(path) {
        (
            "rust-analyzer not ready",
            format!(
                "Skipped LSP auto-verification for {path} (rust-analyzer missing or not ready). Use builtin_build (cargo check) or install/enable the rust-analyzer VS Code extension."
            ),
        )
    } else {
        (
            "LSP cannot help for this language",
            format!(
                "Skipped LSP auto-verification for {path} (C/systems source without a compile oracle). Use builtin_build or set knoxchat.verifyCommand / experimental.agentVerifyCommand (e.g. make -j8)."
            ),
        )
    };
    ContextItem::new("Auto-Verification Skipped", why, text)
}

/// `mutatingArgsTouchedUnsafe`: the new text of an edit has `unsafe` in it.
pub fn touches_unsafe(args: &Args) -> bool {
    let edits = args.get("edits").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_object);
    let of_edits = edits.flat_map(|edit| ["new_string", "contents"].into_iter().filter_map(|key| edit.get(key)?.as_str()));
    let of_call = ["new_string", "contents", "patch"].into_iter().filter_map(|key| text(args, key));
    of_call.chain(of_edits).any(guards::touches_unsafe)
}

/// `rustVerifyLibHints`: whether a Rust file belongs to a library, as far as the workspace tells.
pub async fn is_in_rust_library(ide: &dyn Ide, path: &str) -> bool {
    let hints = async {
        let Some(root) = ide.workspace_dirs().await?.into_iter().next() else { return anyhow::Ok((None, false)) };
        let manifest = uri::join(&root, &["Cargo.toml"])?;
        let manifest = if ide.file_exists(&manifest).await? { Some(ide.read_file(&manifest).await?) } else { None };
        Ok((manifest, ide.file_exists(&uri::join(&root, &["src", "lib.rs"])?).await?))
    };
    // The build runs without the hints too.
    let (manifest, has_lib_rs) = hints.await.unwrap_or_else(|error| {
        LOG.debug(format_args!("no crate for {path}: {error}"));
        (None, false)
    });
    is_rust_library(CrateHints { file: Some(path), cargo_toml: manifest.as_deref(), has_lib_rs })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{MemoryIde, args};
    use serde_json::json;

    #[test]
    fn the_language_server_is_asked_only_when_it_can_judge() {
        use VerifyMode::{Command, Diagnostics, Off};
        for (path, mode, command, has_rust_analyzer, expected) in [
            ("foo.c", None, "", false, true),
            ("arch/x86/entry_64.S", None, "", false, true),
            ("lib/Kconfig.debug", None, "", false, true),
            ("foo.ts", None, "", false, false),
            ("foo.ts", Some(Diagnostics), "", false, false),
            ("foo.ts", None, "make", false, true),
            ("foo.ts", Some(Off), "", false, true),
            ("src/lib.rs", Some(Command), "cargo check --workspace --all-targets", true, true),
            ("src/lib.rs", None, "", false, true),
            ("Cargo.toml", None, "", false, true),
            ("src/lib.rs", None, "", true, false),
        ] {
            assert_eq!(skips_lsp(path, mode, command, has_rust_analyzer), expected, "{path} {command}");
        }
        for path in ["src/lib.rs", "mm/a.c"] {
            assert!(skipped(path).content.contains("builtin_build"));
        }
        assert!(skipped("src/lib.rs").content.contains("rust-analyzer") && !skipped("mm/a.c").content.contains("rust-analyzer"));
    }

    #[test]
    fn unsafe_in_an_edit() {
        for (call, expected) in [
            (json!({"new_string": "unsafe { x }"}), true),
            (json!({"edits": [{"new_string": "a"}, {"new_string": "unsafe fn a()"}]}), true),
            (json!({"old_string": "unsafe { x }", "new_string": "x"}), false),
            (json!({"patch": "+unsafe impl Send for A {}"}), true),
        ] {
            assert_eq!(touches_unsafe(&args(call.clone())), expected, "{call}");
        }
    }

    #[tokio::test]
    async fn a_library_by_its_files() {
        let app = MemoryIde::with([("file:///ws/Cargo.toml", "[package]\nname = \"a\"\n")]);
        assert!(!is_in_rust_library(&*app, "src/main.rs").await && is_in_rust_library(&*app, "src/lib.rs").await);
        let library = MemoryIde::with([("file:///ws/src/lib.rs", "")]);
        assert!(is_in_rust_library(&*library, "src/a.rs").await);
    }
}
