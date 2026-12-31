// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Why a language server knows nothing (HL-25, `compileCommands.ts`): there is no server, or clangd has no
//! compile_commands.json, which a kernel tree only has after `bear -- make`.

use anyhow::Result;
use knox_types::Ide;
use knox_util::uri;
use std::collections::HashSet;

pub const COMPILE_COMMANDS_ADVICE: &str = "No compile_commands.json found. clangd cannot resolve kernel/C includes until you generate one once (`bear -- make`, `compiledb -n make`, or `python scripts/clang-tools/gen_compile_commands.py`). Do not invent include paths.";
pub const NO_LSP_SERVER_ADVICE: &str = "No LSP server is available for this file type. Install/enable the language server (clangd for C/C++). If this is a kernel tree, also generate compile_commands.json.";
pub const RUST_ANALYZER_ADVICE: &str = "Install/enable the rust-analyzer VS Code extension. Until then use builtin_build (cargo check) and read crate source under ~/.cargo/registry/src or vendor/. Do not invent method names.";

const FILE_NAME: &str = "compile_commands.json";

/// The compile database of the workspace, or the one beside `file`, a URI. It needs no language server (K-084).
pub async fn find_compile_commands(ide: &dyn Ide, file: Option<&str>) -> Result<Option<String>> {
    let mut candidates = Vec::new();
    for dir in ide.workspace_dirs().await? {
        candidates.push(uri::join(&dir, &[FILE_NAME])?);
        candidates.push(uri::join(&dir, &["build", FILE_NAME])?);
    }
    if let Some((folder, _)) = file.filter(|file| file.starts_with("file:")).and_then(|file| file.rsplit_once(['/', '\\'])) {
        candidates.push(format!("{}/{FILE_NAME}", folder.replace('\\', "/")));
    }
    let mut seen = HashSet::new();
    for candidate in candidates {
        // A folder that cannot be read has none.
        if seen.insert(candidate.clone()) && ide.file_exists(&candidate).await.unwrap_or(false) {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

pub fn is_missing_server_error(message: &str) -> bool {
    pattern!(r"(?i)no (?:matching )?(?:language )?server|no provider|provider not found|language server.*(not|missing)|not available|could not find.*server")
        .is_match(message)
}

/// What a language server request came to.
#[derive(Clone, Copy, Debug, Default)]
pub struct LspOutcome<'a> {
    pub error: Option<&'a str>,
    pub empty_result: bool,
    /// C, assembly, a device tree or Kconfig.
    pub is_c_like: bool,
    pub is_rust: bool,
    pub has_compile_commands: bool,
    /// The answer came from a tags file instead.
    pub via_tags: bool,
}

/// `formatLspFailureAdvice`: what the model should do about it, or None.
pub fn lsp_failure_advice(outcome: LspOutcome) -> Option<String> {
    let failed = outcome.empty_result || outcome.error.is_some();
    if outcome.via_tags || !failed {
        return None;
    }
    if outcome.is_rust {
        return Some(RUST_ANALYZER_ADVICE.into());
    }
    let no_server = outcome.error.is_some_and(is_missing_server_error);
    let no_database = outcome.is_c_like && !outcome.has_compile_commands;
    match (no_server, no_database) {
        (true, true) => Some(format!("{NO_LSP_SERVER_ADVICE}\n{COMPILE_COMMANDS_ADVICE}")),
        (true, false) => Some(NO_LSP_SERVER_ADVICE.into()),
        (false, true) => Some(COMPILE_COMMANDS_ADVICE.into()),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::fs_ide::FileSystemIde;
    use knox_util::testing::TempDir;

    #[test]
    fn the_advice_fits_the_failure() {
        let c = LspOutcome { empty_result: true, is_c_like: true, ..LspOutcome::default() };
        assert_eq!(lsp_failure_advice(c).as_deref(), Some(COMPILE_COMMANDS_ADVICE));
        assert_eq!(lsp_failure_advice(LspOutcome { has_compile_commands: true, ..c }), None);
        assert_eq!(lsp_failure_advice(LspOutcome { via_tags: true, ..c }), None);
        assert_eq!(lsp_failure_advice(LspOutcome { is_c_like: true, ..LspOutcome::default() }), None);

        let error = Some("No language server for this file");
        assert_eq!(lsp_failure_advice(LspOutcome { error, ..c }).unwrap(), format!("{NO_LSP_SERVER_ADVICE}\n{COMPILE_COMMANDS_ADVICE}"));
        assert_eq!(lsp_failure_advice(LspOutcome { error, ..LspOutcome::default() }).as_deref(), Some(NO_LSP_SERVER_ADVICE));
        assert_eq!(lsp_failure_advice(LspOutcome { error, is_rust: true, ..LspOutcome::default() }).as_deref(), Some(RUST_ANALYZER_ADVICE));
        assert_eq!(lsp_failure_advice(LspOutcome { error: Some("timed out"), ..LspOutcome::default() }), None);
    }

    #[tokio::test]
    async fn the_database_is_found_in_the_workspace_and_beside_the_file() {
        let dir = TempDir::new("compile-commands");
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();
        let root = uri::from_path(dir.path());
        let ide = FileSystemIde::new(root.clone());
        let file = format!("{root}/sub/a.c");
        assert_eq!(find_compile_commands(&ide, Some(&file)).await.unwrap(), None);
        for (path, file) in [("sub", Some(file.as_str())), ("build", None), (".", None)] {
            std::fs::create_dir_all(dir.path().join(path)).unwrap();
            std::fs::write(dir.path().join(path).join(FILE_NAME), "[]").unwrap();
            let expected = if path == "." { format!("{root}/{FILE_NAME}") } else { format!("{root}/{path}/{FILE_NAME}") };
            assert_eq!(find_compile_commands(&ide, file).await.unwrap(), Some(expected));
        }
    }
}
