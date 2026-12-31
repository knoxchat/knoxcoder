// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Declarations of system sources that tree-sitter does not read well: GNU assembler, Makefile, Kconfig and linker scripts (HL-23).

use super::MAX_SIGNATURES_PER_FILE;
use knox_util::js;
use std::collections::HashSet;

/// Whether a `.h` file is C++, as some in kernel-style trees are.
pub(crate) fn looks_like_cpp(contents: &str) -> bool {
    re!(r"\b(class|namespace|template\s*<|virtual\s+|public:|private:|protected:|std::)\b").is_match(contents)
}

/// Empty for other files and when there is nothing to find; then tree-sitter may know more.
pub(super) fn system_signatures(uri: &str, contents: &str) -> Vec<String> {
    let path = uri.split('?').next().unwrap_or_default();
    let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
    let lower = name.to_lowercase();
    let extension = lower.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map_or("", |(_, extension)| extension);

    let lines = contents.split('\n').map(|line| line.strip_suffix('\r').unwrap_or(line));
    if matches!(extension, "s" | "asm") {
        first_of_each(lines.filter_map(assembler)).into_iter().map(shorten_asmlinkage).collect()
    } else if matches!(lower.as_str(), "makefile" | "gnumakefile" | "kbuild") || lower.ends_with(".mk") {
        first_of_each(lines.filter_map(make_target))
    } else if name == "Kconfig" || name.starts_with("Kconfig.") || name.ends_with(".kconfig") {
        first_of_each(lines.filter_map(kconfig_symbol))
    } else if extension == "lds" || name.ends_with(".lds.h") {
        first_of_each(lines.filter_map(linker_section))
    } else {
        Vec::new()
    }
}

fn first_of_each(signatures: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    signatures.filter(|signature| seen.insert(signature.clone())).take(MAX_SIGNATURES_PER_FILE).collect()
}

fn assembler(line: &str) -> Option<String> {
    let macros = re!(
        r"^\s*(SYM_FUNC_START(?:_[A-Z]+)*|SYM_CODE_START(?:_[A-Z]+)*|SYM_INNER_LABEL(?:_[A-Z]+)*|SYM_FUNC_END(?:_[A-Z]+)*|SYM_CODE_END(?:_[A-Z]+)*|ENTRY|ENDPROC|END|GLOBAL)\s*\(\s*([A-Za-z_][\w.]*)"
    );
    if let Some(found) = macros.captures(line) {
        return Some(format!("{}({})", &found[1], &found[2]));
    }
    if let Some(found) = re!(r"^\s*\.glob[al]?\s+([A-Za-z_][\w.]*)").captures(line) {
        return Some(format!(".globl {}", &found[1]));
    }
    re!(r"^\s*asmlinkage\b").is_match(line).then(|| js::trim(line).to_owned())
}

fn shorten_asmlinkage(signature: String) -> String {
    if signature.starts_with("asmlinkage") && js::len(&signature) > 120 { format!("{}…", js::truncate(&signature, 117)) } else { signature }
}

fn make_target(line: &str) -> Option<String> {
    let found = re!(r"^([A-Za-z0-9_./][A-Za-z0-9_./%-]*):").captures(line)?;
    let is_special = found[1].starts_with(".PHONY") || found[1].starts_with(".SUFFIXES");
    (!is_special).then(|| format!("{}:", &found[1]))
}

fn kconfig_symbol(line: &str) -> Option<String> {
    let found = re!(r"^\s*(menuconfig|config|choice|menu)\s+([A-Za-z0-9_]+)").captures(line)?;
    Some(format!("{} {}", &found[1], &found[2]))
}

fn linker_section(line: &str) -> Option<String> {
    if let Some(found) = re!(r"^\s*ENTRY\s*\(\s*([A-Za-z_][\w]*)").captures(line) {
        return Some(format!("ENTRY({})", &found[1]));
    }
    re!(r"^\s*(SECTIONS|PHDRS|MEMORY)\b").captures(line).map(|found| found[1].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_macros_of_a_kernel_assembler_file() {
        let source = "asmlinkage\nSYM_FUNC_START(copy_to_user)\n\tret\nSYM_FUNC_END(copy_to_user)\nENTRY(memcpy)\nEND(memcpy)";
        assert_eq!(
            system_signatures("arch/x86/lib/copy_user.S", source),
            ["asmlinkage", "SYM_FUNC_START(copy_to_user)", "SYM_FUNC_END(copy_to_user)", "ENTRY(memcpy)", "END(memcpy)"]
        );
    }

    #[test]
    fn finds_make_targets_and_kconfig_symbols() {
        assert_eq!(system_signatures("Makefile", "obj-y += mm/\nvmlinux:\n\t$(Q)$(MAKE)\n"), ["vmlinux:"]);
        assert_eq!(system_signatures("Kconfig", "config MMU\n\tbool\nmenuconfig EXPERT\n"), ["config MMU", "menuconfig EXPERT"]);
    }

    #[test]
    fn tells_a_cpp_header() {
        assert!(looks_like_cpp("class Foo { template <typename T> void bar(); };"));
        assert!(!looks_like_cpp("struct page { unsigned long flags; };"));
    }
}
