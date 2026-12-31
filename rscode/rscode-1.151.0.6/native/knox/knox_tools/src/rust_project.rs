// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! What Knox does around a Cargo command: `target/` stays out of git (`core/context/rustGitignore.ts`), and a new crate gets the versions
//! of [`rust_defaults`] (`core/context/rustNewProject.ts`). Nothing here fails the command.

use crate::folders::{display, resolve};
use crate::rust_defaults;
use knox_config::policy::paths::{home_dir, is_outside_workspace};
use knox_util::log::Logger;
use knox_util::{atomic, js};
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write as _};
use std::path::{Path, PathBuf};

const LOG: Logger = Logger("RustProject");
const IGNORE_LINE: &str = "/target/";

/// `shellInvokesCargo`: the command runs Cargo, or the gate script, which runs it for every crate.
pub fn runs_cargo(command: &str) -> bool {
    re!(r"(?i)(?:^|[\s;|&(])cargo(?:\s|$)").is_match(command)
        || re!(r"(?i)(?:^|[\s;|&(])(?:bash\s+|sh\s+|\.\/)?(?:[\w./-]*\/)?scripts\/pre-commit\.sh(?:\s|$)").is_match(command)
}

/// `gitignoreCoversCargoTarget`: whether a `.gitignore` covers the `target` of the crate in `folder`, which is relative to it, with `/`
/// and empty for the same folder. The last rule that matches counts, so `!target` takes it back.
fn covers_target(ignore: &str, folder: &str) -> bool {
    let relative = if folder.is_empty() { "target".into() } else { format!("{folder}/target") };
    let mut covered = false;
    for line in ignore.split('\n').map(js::trim).filter(|line| !line.starts_with('#')) {
        let rule = line.strip_prefix('!').unwrap_or(line);
        // `target`, `target/`, `target/*` and `target/**` are the same here.
        let rule = re!(r"\/(?:\*{1,2})?$").replace(rule, "");
        if rule == "target" || rule == "**/target" || rule.strip_prefix('/').unwrap_or(&rule) == relative {
            covered = !line.starts_with('!');
        }
    }
    covered
}

/// `withCargoTargetIgnored`: what a `.gitignore` in the folder of the crate lacks; `None`: nothing.
fn missing_rule(ignore: Option<&str>) -> Option<String> {
    let ignore = ignore.unwrap_or_default();
    if covers_target(ignore, "") {
        return None;
    }
    let end = if ignore.contains("\r\n") { "\r\n" } else { "\n" };
    let start = if ignore.is_empty() || ignore.ends_with('\n') { "" } else { end };
    Some(format!("{start}{IGNORE_LINE}{end}"))
}

/// The folders from `dir` up to `root`; none when `dir` is not in it.
fn up_to<'a>(dir: &'a Path, root: &'a Path) -> impl Iterator<Item = &'a Path> {
    dir.ancestors().take_while(move |dir| dir.starts_with(root))
}

/// `findCargoTargetRoot`: the folder that has the `target` of the crate around `start`, which is that of its Cargo workspace.
fn target_root(start: &Path, workspace: &Path) -> Option<PathBuf> {
    let (start, workspace) = (resolve(start, ""), resolve(workspace, ""));
    let mut nearest = None;
    for dir in up_to(&start, &workspace) {
        let Ok(manifest) = fs::read(dir.join("Cargo.toml")) else { continue };
        if re!(r"(?m)^\s*\[workspace\]").is_match(&String::from_utf8_lossy(&manifest)) {
            return Some(dir.into());
        }
        nearest.get_or_insert_with(|| dir.into());
    }
    nearest
}

fn read_ignore(dir: &Path) -> io::Result<Option<String>> {
    match fs::read(dir.join(".gitignore")) {
        Ok(text) => Ok(Some(String::from_utf8_lossy(&text).into_owned())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The file that got the rule; `None` when one was there.
fn ignore_in(crate_root: &Path, workspace: &Path) -> io::Result<Option<PathBuf>> {
    let workspace_root = resolve(workspace, "");
    for dir in up_to(crate_root, &workspace_root) {
        let folder = crate_root.strip_prefix(dir).unwrap_or(crate_root).to_string_lossy().replace('\\', "/");
        if read_ignore(dir)?.is_some_and(|ignore| covers_target(&ignore, &folder)) {
            return Ok(None);
        }
    }
    let file = crate_root.join(".gitignore");
    if is_outside_workspace(&file.to_string_lossy(), &[display(&workspace_root)], &home_dir()) {
        LOG.warn(format_args!("{} is a link that leads out of the workspace, so it stays as it is", file.display()));
        return Ok(None);
    }
    let Some(rule) = missing_rule(read_ignore(crate_root)?.as_deref()) else { return Ok(None) };
    // Added at the end and not written anew: what another program writes at the same time stays.
    OpenOptions::new().append(true).create(true).open(&file)?.write_all(rule.as_bytes())?;
    Ok(Some(file))
}

/// `ensureCargoTargetIgnored`: git ignores the `target` of the crates around these folders, in new and in existing projects. A note for
/// the model when a file was changed.
pub fn ignore_target<'a>(folders: impl IntoIterator<Item = &'a Path>, workspace: &Path) -> Option<String> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut changed = Vec::new();
    for folder in folders {
        let Some(root) = target_root(folder, workspace).filter(|root| !roots.contains(root)) else { continue };
        match ignore_in(&root, workspace) {
            Ok(file) => changed.extend(file.map(|file| format!("\"{}\"", file.display()))),
            Err(error) => LOG.warn(format_args!("cannot keep target/ of {} out of git: {error}", root.display())),
        }
        roots.push(root);
    }
    (!changed.is_empty()).then(|| {
        format!(
            "Knox added \"{IGNORE_LINE}\" to {} so Cargo's target/ build directory stays out of git. Never commit or `git add` target/.",
            changed.join(", ")
        )
    })
}

/// `cargo new` or `cargo init` in a command.
#[derive(Debug, PartialEq, Eq)]
struct CargoNew {
    path: String,
    /// The folder of a `cd` right before it.
    cd: Option<String>,
}

fn unquote(word: &str) -> &str {
    ['"', '\''].iter().find_map(|quote| word.strip_prefix(*quote)?.strip_suffix(*quote)).unwrap_or(word)
}

/// `parseCargoNewCommand`: the first one of a command; `None` too when it does not say where.
fn parse_cargo_new(command: &str) -> Option<CargoNew> {
    /// They take the next word.
    const WITH_VALUE: [&str; 9] = ["--name", "--vcs", "--edition", "--registry", "--color", "--config", "-Z", "-C", "--manifest-path"];
    let found = re!(r"(?i)\bcargo(?:\s+\+\S+)?\s+(new|init)\b").captures(command)?;
    let (whole, is_new) = (found.get(0)?, found[1].eq_ignore_ascii_case("new"));
    let rest = re!(r"&&|\|\||[;|]").split(&command[whole.end()..]).next().unwrap_or_default();
    let mut words = re!(r#""[^"]*"|'[^']*'|\S+"#).find_iter(rest).map(|word| unquote(word.as_str()));
    let mut path = None;
    while let Some(word) = words.next() {
        if !word.starts_with('-') {
            path = Some(word);
            break;
        }
        if WITH_VALUE.contains(&word) {
            words.next();
        }
    }
    if is_new && path.is_none() {
        return None;
    }
    let cd = re!(r#"(?:^|&&|;)\s*cd\s+("[^"]+"|'[^']+'|\S+)\s*&&\s*$"#).captures(&command[..whole.start()]);
    Some(CargoNew { path: path.unwrap_or(".").into(), cd: cd.map(|cd| unquote(&cd[1]).into()) })
}

/// A crate that a command is about to make (`CargoNewPlan`).
pub struct NewCrate {
    pub dir: PathBuf,
    workspace: PathBuf,
}

impl NewCrate {
    /// Looks before the command runs: a project that is there keeps its versions.
    pub fn plan(command: &str, cwd: &Path, workspace: &Path) -> Option<Self> {
        let CargoNew { path, cd } = parse_cargo_new(command)?;
        let dir = resolve(&cd.map_or_else(|| cwd.into(), |cd| resolve(cwd, cd)), path);
        let is_new = matches!(dir.join("Cargo.toml").try_exists(), Ok(false));
        // The command may make a crate elsewhere, but Knox writes in the workspace only.
        let is_inside = !is_outside_workspace(&dir.to_string_lossy(), &[display(workspace)], &home_dir());
        (is_new && is_inside).then(|| Self { dir, workspace: resolve(workspace, "") })
    }

    /// `finalizeNewCargoProject`: writes the versions into the crate. A note for the model when it did.
    pub fn pin(&self) -> Option<String> {
        let pins = self.write_pins().unwrap_or_else(|error| {
            LOG.warn(format_args!("cannot pin the new crate in {}: {error}", self.dir.display()));
            Vec::new()
        });
        (!pins.is_empty()).then(|| {
            format!(
                "Knox pinned the new crate at \"{}\" ({}). Read Cargo.toml before editing it and use its exact lines as old_string.",
                self.dir.display(),
                pins.join("; ")
            )
        })
    }

    fn write_pins(&self) -> io::Result<Vec<String>> {
        const TOOLCHAINS: [&str; 2] = ["rust-toolchain.toml", "rust-toolchain"];
        let mut pins = Vec::new();
        let manifest = self.dir.join("Cargo.toml");
        let before = match fs::read_to_string(&manifest) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(pins),
            before => before?,
        };
        if !re!(r"(?m)^\s*rust-version\s*=").is_match(&before) {
            atomic::write(&manifest, rust_defaults::apply("Cargo.toml", &before).as_bytes())?;
            pins.push(format!("Cargo.toml: rust-version = \"{}\"", rust_defaults::VERSION));
        }
        // One of the crate or of a folder around it counts for the crate.
        let has_toolchain = up_to(&self.dir, &self.workspace).any(|dir| TOOLCHAINS.iter().any(|name| dir.join(name).exists()));
        if !has_toolchain {
            atomic::write(&self.dir.join(TOOLCHAINS[0]), rust_defaults::apply(TOOLCHAINS[0], "").as_bytes())?;
            pins.push(format!("rust-toolchain.toml: channel = \"{}\"", rust_defaults::VERSION));
        }
        Ok(pins)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use knox_util::testing::TempDir;

    #[test]
    fn commands_that_run_cargo() {
        for (command, expected) in [
            ("cargo build", true),
            ("cd app && cargo +nightly test", true),
            ("FOO=1 cargo check; ls", true),
            ("echo cargoish", false),
            ("ls -la", false),
            // The gate script fills target/ too.
            ("bash scripts/pre-commit.sh --quick", true),
            ("./scripts/pre-commit.sh", true),
            ("cd app && sh app/scripts/pre-commit.sh", true),
            ("cat scripts/pre-commit.sh.bak", false),
            ("git commit -m pre-commit", false),
        ] {
            assert_eq!(runs_cargo(command), expected, "{command}");
        }
    }

    #[test]
    fn rules_that_cover_target() {
        for (ignore, folder, expected) in [
            ("target\n", "", true),
            ("target/\n", "", true),
            ("/target\n", "", true),
            ("/target/\n", "", true),
            ("**/target\n", "", true),
            ("target/*\n", "", true),
            ("# target\n*.log\n", "", false),
            ("targets/\nmy-target\n", "", false),
            ("target/\n!target\n", "", false),
            ("!target\ntarget/\n", "", true),
            ("/app/target/\n", "app", true),
            ("/target/\n", "app", false),
            ("app/target\n", "app", true),
        ] {
            assert_eq!(covers_target(ignore, folder), expected, "{ignore:?} in {folder:?}");
        }
    }

    #[test]
    fn a_rule_is_added_when_none_is_there() {
        for (ignore, expected) in [
            (None, Some("/target/\n")),
            (Some(""), Some("/target/\n")),
            (Some("*.log"), Some("*.log\n/target/\n")),
            (Some("*.log\n"), Some("*.log\n/target/\n")),
            (Some("*.log\r\n"), Some("*.log\r\n/target/\r\n")),
            (Some("/target\n"), None),
        ] {
            let after = missing_rule(ignore).map(|rule| ignore.unwrap_or_default().to_string() + &rule);
            assert_eq!(after.as_deref(), expected, "{ignore:?}");
        }
    }

    struct Project(TempDir);

    impl Project {
        fn with<const N: usize>(files: [(&str, &str); N]) -> Self {
            let project = Self(TempDir::new("rust-project"));
            files.iter().for_each(|(path, text)| project.write(path, text));
            project
        }
        fn root(&self) -> &Path {
            self.0.path()
        }
        fn write(&self, path: &str, text: &str) {
            let file = self.root().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        fn read(&self, path: &str) -> Option<String> {
            fs::read_to_string(self.root().join(path)).ok()
        }
        fn ignore(&self, folder: &str) -> Option<String> {
            ignore_target([&*self.root().join(folder)], self.root())
        }
    }

    const CRATE: &str = "[package]\nname = \"a\"\n";

    #[test]
    fn target_is_ignored_in_the_right_file() {
        let project = Project::with([("Cargo.toml", CRATE)]);
        let note = project.ignore("").unwrap();
        let file = project.root().join(".gitignore");
        assert_eq!(
            note,
            format!(
                "Knox added \"/target/\" to \"{}\" so Cargo's target/ build directory stays out of git. Never commit or `git add` target/.",
                file.display()
            )
        );
        assert_eq!(project.read(".gitignore").unwrap(), "/target/\n");

        let project = Project::with([("Cargo.toml", CRATE), (".gitignore", "*.log")]);
        assert!(project.ignore("").is_some());
        assert_eq!(project.ignore(""), None, "once is enough");
        assert_eq!(project.read(".gitignore").unwrap(), "*.log\n/target/\n");

        let project = Project::with([("Cargo.toml", CRATE), (".gitignore", "target\n")]);
        assert_eq!(project.ignore(""), None);
        assert_eq!(project.read(".gitignore").unwrap(), "target\n");

        let project = Project::with([("package.json", "{}")]);
        assert_eq!((project.ignore(""), project.read(".gitignore")), (None, None), "no Cargo project");
    }

    #[test]
    fn the_folder_that_has_target_gets_the_rule() {
        let project = Project::with([("Cargo.toml", "[workspace]\nmembers = [\"crates/a\"]\n"), ("crates/a/Cargo.toml", CRATE)]);
        assert_eq!(target_root(&project.root().join("crates/a/src"), project.root()).as_deref(), Some(project.root()));
        project.ignore("crates/a");
        assert_eq!((project.read(".gitignore").as_deref(), project.read("crates/a/.gitignore")), (Some("/target/\n"), None));

        let project = Project::with([(".gitignore", "**/target\n"), ("apps/snake/Cargo.toml", CRATE)]);
        assert_eq!((project.ignore("apps/snake"), project.read("apps/snake/.gitignore")), (None, None), "the rule above it counts");

        let project = Project::with([("apps/snake/Cargo.toml", CRATE)]);
        project.ignore("apps/snake");
        assert_eq!(project.read("apps/snake/.gitignore").unwrap(), "/target/\n");

        let (workspace, outside) = (Project::with([]), Project::with([("Cargo.toml", CRATE)]));
        assert_eq!(ignore_target([outside.root()], workspace.root()), None);
        assert_eq!(outside.read(".gitignore"), None);
        #[cfg(unix)]
        {
            let project = Project::with([("Cargo.toml", CRATE)]);
            outside.write("ignore", "x");
            std::os::unix::fs::symlink(outside.root().join("ignore"), project.root().join(".gitignore")).unwrap();
            assert_eq!((project.ignore(""), outside.read("ignore").as_deref()), (None, Some("x")), "not through a link");
        }
    }

    #[test]
    fn cargo_new_in_a_command() {
        let new = |path: &str, cd: Option<&str>| Some(CargoNew { path: path.into(), cd: cd.map(Into::into) });
        for (command, expected) in [
            ("cargo new snake", new("snake", None)),
            ("cargo new --edition 2024 --name foo apps/bar", new("apps/bar", None)),
            ("cargo init", new(".", None)),
            ("cargo +nightly init --lib pkg", new("pkg", None)),
            ("cd work && cargo new snake && cargo build", new("snake", Some("work"))),
            ("cd 'my work' && cargo new \"a b\"", new("a b", Some("my work"))),
            ("cargo check", None),
            ("cargo new --lib", None),
        ] {
            assert_eq!(parse_cargo_new(command), expected, "{command}");
        }
    }

    const NEW: &str = "[package]\nname = \"snake\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\n";

    /// What `cargo new snake` does to a project, and the note.
    fn cargo_new(project: &Project, manifest: &str) -> Option<String> {
        let plan = NewCrate::plan("cargo new snake", project.root(), project.root()).unwrap();
        project.write("snake/Cargo.toml", manifest);
        plan.pin()
    }

    #[test]
    fn a_new_crate_gets_the_versions() {
        let version = rust_defaults::VERSION;
        let project = Project::with([]);
        let note = cargo_new(&project, NEW).unwrap();
        let dir = project.root().join("snake");
        assert_eq!(
            note,
            format!(
                "Knox pinned the new crate at \"{}\" (Cargo.toml: rust-version = \"{version}\"; rust-toolchain.toml: channel = \"{version}\"). Read Cargo.toml before editing it and use its exact lines as old_string.",
                dir.display()
            )
        );
        assert_eq!(project.read("snake/Cargo.toml").unwrap(), NEW.replace("\"2024\"", &format!("\"2024\"\nrust-version = \"{version}\"")));
        assert_eq!(project.read("snake/rust-toolchain.toml").unwrap(), format!("[toolchain]\nchannel = \"{version}\"\n"));

        let project = Project::with([]);
        let own = NEW.replace("\"2024\"", "\"2024\"\nrust-version = \"1.90\"");
        cargo_new(&project, &own);
        assert_eq!(project.read("snake/Cargo.toml").unwrap(), own, "a version that is there stays");

        let project = Project::with([("rust-toolchain.toml", "[toolchain]\nchannel = \"1.80.0\"\n")]);
        cargo_new(&project, NEW);
        assert_eq!(project.read("snake/rust-toolchain.toml"), None, "that of the workspace counts");
        assert!(project.read("snake/Cargo.toml").unwrap().contains(&format!("rust-version = \"{version}\"")));
    }

    #[test]
    fn other_crates_stay_as_they_are() {
        let project = Project::with([("old/Cargo.toml", CRATE)]);
        assert!(NewCrate::plan("cargo init old", project.root(), project.root()).is_none());
        assert!(NewCrate::plan("cargo new ../other", project.root(), project.root()).is_none(), "outside the workspace");
        // The command failed.
        let plan = NewCrate::plan("cargo new ghost", project.root(), project.root()).unwrap();
        assert_eq!(plan.pin(), None);
        assert!(!project.root().join("ghost").exists());
    }
}
