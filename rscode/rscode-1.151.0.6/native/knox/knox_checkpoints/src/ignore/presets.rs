// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Ready-made `.knoxignore` files for kinds of projects (`IgnorePatternPresets.ts`, `core/util/checkpointIgnore.ts`).

use anyhow::Context;
use knox_util::log::Logger;
use knox_util::paths;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const LOG: Logger = Logger("Checkpoints");

#[derive(Debug, PartialEq, Eq)]
pub struct Preset {
    pub name: &'static str,
    pub description: &'static str,
    /// The lines after [`COMMON`].
    own: &'static str,
}

/// The lines of every preset.
const COMMON: &str = r#"# Version Control
.git/
.svn/
.hg/

# Knox Internal
.knox/
.knox-debug/

# Secrets (un-ignore in .knoxignore if you truly need them checkpointed)
.env
.env.*
*.pem
*.key
id_rsa
id_ed25519
credentials.json
*.p12
*.pfx
.npmrc
.pypirc
secrets.*
*.keystore

# IDE & Editor
.vscode/
.idea/
*.swp
*.swo
*~
.DS_Store

# Logs & Temporary Files
*.log
*.tmp
*.temp
*.bak
*.cache
"#;

pub const MINIMAL: Preset = Preset { name: "Minimal", description: "Basic patterns for any project", own: "" };

pub const KERNEL: Preset = Preset {
    name: "Linux kernel",
    description: "For Linux / kernel trees — skip vmlinux, *.ko, dtb; still checkpoint *.c",
    own: r#"# Linux kernel artifacts
vmlinux
vmlinux.bin
vmlinux.o
.tmp_vmlinux*
System.map
Module.symvers
modules.order
modules.builtin
modules.builtin.modinfo
*.ko
*.ko.cmd
*.mod
*.mod.c
*.o
*.a
*.dtb
*.dtbo
*.elf
"#,
};

pub const QEMU: Preset = Preset {
    name: "QEMU",
    description: "For QEMU — skip qemu-system-* binaries and pc-bios blobs",
    own: r#"# QEMU artifacts
qemu-system-*
qemu-img
pc-bios/
build/
*.o
*.a
"#,
};

pub const NODE: Preset = Preset {
    name: "Node.js / TypeScript",
    description: "For JavaScript, TypeScript, Node.js, React, Vue, Angular projects",
    own: r#"# Dependencies
node_modules/
bower_components/
jspm_packages/

# Build Output
dist/
build/
out/
.next/
.nuxt/
.cache/
.parcel-cache/

# Package Manager
package-lock.json
yarn.lock
pnpm-lock.yaml

# Testing
coverage/
.nyc_output/

# Environment
.env
.env.local
.env.*.local"#,
};

pub const PYTHON: Preset = Preset {
    name: "Python",
    description: "For Python, Django, Flask projects",
    own: r#"# Python
__pycache__/
*.py[cod]
*$py.class
*.so

# Virtual Environments
venv/
env/
.venv/
ENV/
env.bak/
venv.bak/

# Distribution / Packaging
dist/
build/
*.egg-info/
.eggs/

# Testing
.pytest_cache/
.tox/
.coverage
htmlcov/

# Jupyter
.ipynb_checkpoints/

# Django
*.sqlite3
db.sqlite3
media/
staticfiles/"#,
};

pub const RUST: Preset = Preset {
    name: "Rust",
    description: "For Rust projects using Cargo",
    own: r#"# Rust / Cargo
target/
**/*.rlib
**/*.rmeta
incremental/
Cargo.lock

# Build artifacts
**/*.rs.bk
*.pdb"#,
};

pub const JAVA: Preset = Preset {
    name: "Java / Maven / Gradle",
    description: "For Java, Kotlin, Spring Boot projects",
    own: r#"# Java
*.class
*.jar
*.war
*.ear

# Maven
target/
pom.xml.tag
pom.xml.releaseBackup
pom.xml.versionsBackup
pom.xml.next
release.properties

# Gradle
.gradle/
build/
gradle-app.setting
!gradle-wrapper.jar

# IntelliJ
.idea/
*.iml
*.iws
out/"#,
};

pub const GO: Preset = Preset {
    name: "Go",
    description: "For Go / Golang projects",
    own: r#"# Go
bin/
pkg/
*.exe
*.exe~
*.dll
*.so
*.dylib

# Testing
*.test
*.out

# Go workspace
go.work"#,
};

pub const CPP: Preset = Preset {
    name: "C / C++",
    description: "For C and C++ projects",
    own: r#"# Compiled Object files
*.o
*.obj
*.ko
*.elf

# Executables
*.exe
*.out
*.app
*.i*86
*.x86_64
*.hex

# Libraries
*.lib
*.a
*.la
*.lo
*.dll
*.so
*.so.*
*.dylib

# Build directories
build/
cmake-build-*/

# CMake
CMakeFiles/
CMakeCache.txt
cmake_install.cmake"#,
};

pub const DOTNET: Preset = Preset {
    name: ".NET / C#",
    description: "For .NET, C#, ASP.NET projects",
    own: r#"# Build results
[Dd]ebug/
[Dd]ebugPublic/
[Rr]elease/
[Rr]eleases/
x64/
x86/
bld/
[Bb]in/
[Oo]bj/

# Visual Studio
.vs/
*.user
*.userosscache
*.sln.docstates
*.suo

# NuGet
*.nupkg
*.snupkg
packages/

# Test Results
TestResults/
[Tt]est[Rr]esult*/"#,
};

pub const RUBY: Preset = Preset {
    name: "Ruby / Rails",
    description: "For Ruby and Ruby on Rails projects",
    own: r#"# Ruby
*.gem
*.rbc
.bundle/
vendor/bundle/

# Rails
log/
tmp/
db/*.sqlite3
db/*.sqlite3-journal
public/system/
public/uploads/

# Environment
.env
.env.local"#,
};

pub const PHP: Preset = Preset {
    name: "PHP",
    description: "For PHP, Laravel, Symfony projects",
    own: r#"# Composer
vendor/
composer.lock

# Laravel
storage/
bootstrap/cache/
.env
.env.backup

# Symfony
var/
public/bundles/"#,
};

pub const ALL: [&Preset; 12] = [&MINIMAL, &KERNEL, &QEMU, &NODE, &PYTHON, &RUST, &JAVA, &GO, &CPP, &DOTNET, &RUBY, &PHP];

impl Preset {
    /// The text of a `.knoxignore`.
    pub fn file(&self) -> String {
        let Self { name, description, own } = self;
        let more = if own.is_empty() { "" } else { "\n" };
        format!(
            "# Knox Checkpoint System - Ignore Patterns\n# Generated for: {name}\n# {description}\n#\n\
             # This file tells the Knox checkpoint system which files to ignore.\n\
             # Similar to .gitignore, but specific to checkpoint tracking.\n\n{COMMON}{more}{own}"
        )
    }

    /// Writes `~/.knoxcoder/.knoxignore`, which is for all projects.
    pub fn write_global(&self) -> anyhow::Result<PathBuf> {
        let path = paths::global_knoxignore();
        let written = path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&path, self.file()));
        written.with_context(|| format!("cannot write {}", path.display()))?;
        Ok(path)
    }
}

pub fn by_name(name: &str) -> Option<&'static Preset> {
    ALL.into_iter().find(|preset| preset.name.eq_ignore_ascii_case(name))
}

/// The preset for a project, by what its folder holds. A folder that cannot be read gets the smallest one.
pub fn detect(workspace: &Path) -> &'static Preset {
    match fs::read_dir(workspace) {
        Ok(entries) => of_entries(&entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()),
        Err(error) => {
            LOG.warn(format!("Cannot tell the kind of the project {}: {error}", workspace.display()));
            &MINIMAL
        }
    }
}

/// `detectCheckpointPresetKind`.
fn of_entries(names: &HashSet<String>) -> &'static Preset {
    let any = |wanted: &[&str]| wanted.iter().any(|name| names.contains(*name));
    let kconfig = any(&["Kconfig"]) || names.iter().any(|name| name.starts_with("Kconfig."));
    let rules: [(bool, &'static Preset); 11] = [
        // A Makefile alone is no kernel, and one tree may have a Cargo.toml too (rust-for-linux).
        (kconfig && any(&["arch", "Makefile", "Kbuild"]), &KERNEL),
        (any(&["meson.build"]) && any(&["target", "accel", "hw"]), &QEMU),
        (any(&["package.json"]), &NODE),
        (any(&["Cargo.toml"]), &RUST),
        (any(&["requirements.txt", "setup.py", "pyproject.toml"]), &PYTHON),
        (any(&["pom.xml", "build.gradle", "build.gradle.kts"]), &JAVA),
        (any(&["go.mod"]), &GO),
        (any(&["CMakeLists.txt", "Makefile"]), &CPP),
        (names.iter().any(|name| name.ends_with(".csproj") || name.ends_with(".sln")), &DOTNET),
        (any(&["Gemfile", "Rakefile"]), &RUBY),
        (any(&["composer.json"]), &PHP),
    ];
    rules.into_iter().find_map(|(found, preset)| found.then_some(preset)).unwrap_or(&MINIMAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ignore::Filter;
    use knox_util::testing::{GlobalDir, TempDir};

    #[test]
    fn projects_are_told_by_their_files() {
        for (names, preset) in [
            (&["Kconfig", "arch", "Makefile", "mm", "Cargo.toml"][..], &KERNEL),
            (&["meson.build", "target", "accel"], &QEMU),
            (&["Makefile", "src"], &CPP),
            (&["Cargo.toml", "src"], &RUST),
            (&["package.json", "Cargo.toml"], &NODE),
            (&["App.csproj"], &DOTNET),
            (&["src"], &MINIMAL),
        ] {
            assert_eq!(of_entries(&names.iter().map(ToString::to_string).collect()).name, preset.name, "{names:?}");
        }
        let dir = TempDir::new("preset");
        fs::write(dir.path().join("go.mod"), "").unwrap();
        assert_eq!((detect(dir.path()), detect(&dir.path().join("missing"))), (&GO, &MINIMAL));
        assert_eq!(by_name("node.js / typescript"), Some(&NODE));
        assert_eq!(by_name("Cobol"), None);
    }

    #[test]
    fn a_preset_is_a_usable_ignore_file() {
        let _global = GlobalDir::new();
        let path = RUST.write_global().unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(path, paths::global_knoxignore());
        assert!(text.starts_with("# Knox Checkpoint System - Ignore Patterns\n# Generated for: Rust\n# For Rust projects using Cargo\n#\n# This file"));
        assert!(text.contains("checkpoint tracking.\n\n# Version Control\n.git/\n") && text.contains("*.cache\n\n# Rust / Cargo\ntarget/\n"));
        assert!(text.ends_with("*.pdb"));
        for preset in ALL {
            let filter = Filter::only([preset.file().as_str()]);
            assert!(filter.ignores("sub/.env", false) && !filter.ignores("src/main.c", false), "{}", preset.name);
        }
        assert!(Filter::only([KERNEL.file().as_str()]).ignores("drivers/x.ko", false));
        assert!(Filter::only([DOTNET.file().as_str()]).ignores("App/Bin", true));
    }
}
