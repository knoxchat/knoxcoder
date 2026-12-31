// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What kind of failure a terminal shows (HL-10, `classifyTerminalError.ts`), for the watcher of the user's terminals.

use knox_util::js;
use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;

/// Newest output kept of a terminal that is watched.
pub const TERMINAL_OUTPUT_CAPTURE_CHARS: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TerminalErrorCategory {
    Build,
    Test,
    Runtime,
    Dependency,
    General,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalError {
    /// The pattern that found it, which names the kind of error.
    pub pattern: &'static str,
    pub matched_text: String,
    pub category: TerminalErrorCategory,
    pub severity: Severity,
    pub suggested_action: &'static str,
}

/// The first match of a line counts, so gcc and kernel panics come before the general `Error:`: a kernel build is not an
/// npm failure.
const PATTERNS: [(&str, TerminalErrorCategory, Severity, &str); 26] = {
    use Severity::{Error, Warning};
    use TerminalErrorCategory::*;
    [
        (r":\d+(?::\d+)?:\s+(?:fatal\s+)?error:", Build, Error, "Fix compiler error"),
        (r"undefined reference to", Build, Error, "Fix linker error"),
        (r"Kernel panic(?: - not syncing)?", Runtime, Error, "Diagnose kernel panic"),
        (r"qemu-system-[\w-]+:", Runtime, Error, "Diagnose QEMU failure"),
        (r"^FAILED:\s+", Build, Error, "Fix ninja / kselftest FAILED line"),
        (r"error TS\d+:", Build, Error, "Fix TypeScript errors"),
        (r"SyntaxError:", Build, Error, "Fix syntax error"),
        (r#"Cannot find module ['"](.+?)['"]"#, Dependency, Error, "Install missing module"),
        (r"Module not found", Dependency, Error, "Install missing module"),
        (r"npm ERR!", Dependency, Error, "Fix npm error"),
        (r"ERR_PNPM", Dependency, Error, "Fix pnpm error"),
        (r"error.*ENOENT", Build, Error, "Fix missing file"),
        (r"FAIL\s+[\w/\\]+\.(test|spec)\.\w+", Test, Error, "Fix failing tests"),
        (r"Tests?:\s+\d+ failed", Test, Error, "Fix failing tests"),
        (r"AssertionError:", Test, Error, "Fix test assertion"),
        (r"Traceback \(most recent call last\)", Runtime, Error, "Fix Python error"),
        (r"ModuleNotFoundError:", Dependency, Error, "Install Python package"),
        (r"ImportError:", Dependency, Error, "Fix import error"),
        (r"error\[E\d+\]:", Build, Error, "Fix Rust compiler error"),
        (r"cargo build.*FAILED", Build, Error, "Fix build error"),
        (r"FATAL ERROR", General, Error, "Fix fatal error"),
        (r"Segmentation fault", Runtime, Error, "Fix segmentation fault"),
        (r"Error:\s+(.+)", General, Error, "Fix error"),
        (r"exit code [1-9]\d*", General, Error, "Fix command failure"),
        (r"warning TS\d+:", Build, Warning, "Review TypeScript warnings"),
        (r"DeprecationWarning:", General, Warning, "Update deprecated API"),
    ]
};

/// Each kind of failure once, in the order they appear.
pub fn classify_terminal_output(output: &str) -> Vec<TerminalError> {
    static REGEXES: LazyLock<Vec<Regex>> = LazyLock::new(|| PATTERNS.iter().map(|(pattern, ..)| js::regex(&format!("(?i){pattern}"))).collect());
    let mut errors: Vec<TerminalError> = Vec::new();
    for line in output.split('\n') {
        let mut found = REGEXES.iter().zip(PATTERNS).filter(|(regex, _)| regex.is_match(line)).map(|(_, kind)| kind);
        let new = found.find(|(.., action)| errors.iter().all(|error| error.suggested_action != *action));
        if let Some((pattern, category, severity, suggested_action)) = new {
            errors.push(TerminalError { pattern, matched_text: js::truncate(js::trim(line), 200).to_string(), category, severity, suggested_action });
        }
    }
    errors
}

/// Whether to suggest an npm or pip install: not for a kernel or QEMU build.
pub fn should_offer_package_install(category: TerminalErrorCategory, command: &str, output: &str) -> bool {
    let text = format!("{command}\n{output}");
    category == TerminalErrorCategory::Dependency
        && !pattern!(r"(?i)(?:^|[\s;|&])(?:make|ninja|gcc|g\+\+|clang|qemu-system-)").is_match(&text)
        && !pattern!(r"(?i)Kconfig|Kernel panic|undefined reference|:\d+:\d+:\s+error:").is_match(&text)
}

#[cfg(test)]
mod tests {
    use super::TerminalErrorCategory::*;
    use super::*;

    #[test]
    fn systems_errors_have_their_own_kinds() {
        for (line, category, action) in [
            ("mm/file.c:12:3: error: implicit declaration of function 'foo'", Build, "Fix compiler error"),
            ("Kernel panic - not syncing: Fatal exception", Runtime, "Diagnose kernel panic"),
            ("undefined reference to `bar'", Build, "Fix linker error"),
            ("qemu-system-x86_64: error: kernel too old", Runtime, "Diagnose QEMU failure"),
            ("FAILED: foo.o", Build, "Fix ninja / kselftest FAILED line"),
        ] {
            let error = &classify_terminal_output(line)[0];
            assert_eq!((error.category, error.suggested_action, error.matched_text.as_str()), (category, action, line));
        }
        assert!(classify_terminal_output("all good\n").is_empty());
    }

    #[test]
    fn each_kind_is_reported_once() {
        let log = "a.c:1: error: x\n  b.c:2: error: y\nTypeError: z\nnpm ERR! code 1\nnpm ERR! again";
        let actions: Vec<&str> = classify_terminal_output(log).iter().map(|error| error.suggested_action).collect();
        // The second line is a compiler error again, and also has `error: y`.
        assert_eq!(actions, ["Fix compiler error", "Fix error", "Fix npm error"]);
    }

    #[test]
    fn a_kernel_build_gets_no_offer_to_install_packages() {
        assert!(!should_offer_package_install(Dependency, "make -j8", "Cannot find module 'foo'"));
        assert!(should_offer_package_install(Dependency, "npm test", "Cannot find module 'foo'"));
        assert!(!should_offer_package_install(Build, "npm test", ""));
    }
}
