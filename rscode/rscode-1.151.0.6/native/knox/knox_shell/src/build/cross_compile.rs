// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Is the cross compiler of a build there (HL-35, `crossCompile.ts`)? A missing `aarch64-linux-gnu-gcc` is one clear
//! error, not a make log of 200 lines.

use knox_types::Ide;
use knox_util::js;

/// The usual `CROSS_COMPILE` of an `ARCH`.
pub fn cross_prefix(arch: &str) -> Option<&'static str> {
    Some(match arch {
        "arm64" | "aarch64" => "aarch64-linux-gnu-",
        "arm" => "arm-linux-gnueabihf-",
        "riscv" | "riscv64" => "riscv64-linux-gnu-",
        "powerpc" | "ppc64" => "powerpc64le-linux-gnu-",
        "mips" => "mips-linux-gnu-",
        "loongarch" => "loongarch64-linux-gnu-",
        "s390" => "s390x-linux-gnu-",
        _ => return None,
    })
}

/// An `ARCH` that the compiler of this machine builds.
fn is_native(arch: &str) -> bool {
    matches!(arch, "" | "x86_64" | "x86" | "i386" | "um" | "host")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CrossCompiler {
    /// The build uses the compiler of this machine.
    NotNeeded,
    /// It needs `gcc`; `missing` is for the model when that is not on the PATH.
    Needed { gcc: String, missing: String },
    /// It needs one, and which is not known; the text is for the model.
    Unknown(String),
}

/// What a build with these two variables needs.
pub fn cross_compiler(arch: Option<&str>, cross_compile: Option<&str>) -> CrossCompiler {
    let arch = js::trim(arch.unwrap_or_default()).to_lowercase();
    let explicit = js::trim(cross_compile.unwrap_or_default());
    let prefix = if explicit.is_empty() {
        if is_native(&arch) {
            return CrossCompiler::NotNeeded;
        }
        let Some(prefix) = cross_prefix(&arch) else {
            return CrossCompiler::Unknown(format!(
                "ARCH={arch} usually needs CROSS_COMPILE, but the triple is unknown.\n\
                 Set env.CROSS_COMPILE (e.g. aarch64-linux-gnu-) or install the matching gcc."
            ));
        };
        prefix.to_string()
    } else {
        format!("{}-", explicit.strip_suffix('-').unwrap_or(explicit))
    };
    let gcc = format!("{prefix}gcc");
    let missing = format!(
        "Cross compiler not found: {gcc}\n\
         ARCH={} needs CROSS_COMPILE={prefix} (expected {gcc} on PATH).\n\
         Install the toolchain or set env.CROSS_COMPILE to the prefix that exists.\n\
         builtin_build did not start make (avoiding a long missing-compiler log).",
        if arch.is_empty() { "(set)" } else { &arch }
    );
    CrossCompiler::Needed { gcc, missing }
}

/// Why the build cannot start, or None.
pub async fn missing_cross_compiler(ide: &dyn Ide, arch: Option<&str>, cross_compile: Option<&str>) -> Option<String> {
    match cross_compiler(arch, cross_compile) {
        CrossCompiler::NotNeeded => None,
        CrossCompiler::Unknown(message) => Some(message),
        CrossCompiler::Needed { gcc, missing } => (!binary_on_path(ide, &gcc).await).then_some(missing),
    }
}

/// Asks the shell of the workspace, which may be on another machine. A name that needs quotes is never there.
pub async fn binary_on_path(ide: &dyn Ide, name: &str) -> bool {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_+=@%/,.-".contains(&byte);
    if name.is_empty() || !name.bytes().all(plain) {
        return false;
    }
    let found = ide.subprocess(&format!("command -v {name} || true"), None).await;
    found.is_ok_and(|(stdout, _)| !js::trim(&stdout).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::fs_ide::FileSystemIde;

    #[test]
    fn only_a_foreign_architecture_needs_one() {
        for arch in [None, Some("x86_64"), Some(" X86 "), Some("um")] {
            assert_eq!(cross_compiler(arch, None), CrossCompiler::NotNeeded, "{arch:?}");
        }
        for (arch, cross_compile, expected) in [
            (Some("arm64"), None, "aarch64-linux-gnu-gcc"),
            (Some("ARM64"), Some("aarch64-linux-gnu-"), "aarch64-linux-gnu-gcc"),
            (None, Some("/opt/x/bin/riscv64-elf"), "/opt/x/bin/riscv64-elf-gcc"),
        ] {
            let CrossCompiler::Needed { gcc, missing } = cross_compiler(arch, cross_compile) else { panic!("{arch:?}") };
            assert_eq!(gcc, expected);
            assert!(missing.contains(expected) && missing.contains("CROSS_COMPILE=") && missing.contains("did not start make"));
            // It must not look like a make log.
            assert!(!missing.contains("error:") && missing.lines().count() < 10);
        }
        assert!(matches!(cross_compiler(Some("vax"), None), CrossCompiler::Unknown(text) if text.starts_with("ARCH=vax ")));
    }

    #[tokio::test]
    async fn a_missing_compiler_is_reported() {
        // Its shell finds nothing.
        let ide = FileSystemIde::new("file:///ws");
        assert!(missing_cross_compiler(&ide, Some("arm64"), None).await.unwrap().contains("aarch64-linux-gnu-gcc"));
        assert_eq!(missing_cross_compiler(&ide, Some("x86_64"), None).await, None);
        assert!(!binary_on_path(&ide, "gcc; rm -rf /").await);
    }
}
