// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Makes a new checkout runnable (`treeSetup.ts`, ORG-151). It has no installed packages, so a repository whose tests need them would fail
//! there.
//!
//! - **Links.** Each `node_modules` beside a `package.json` becomes a folder with links to what is in the one of the user. The entries are
//!   links and not the folder: a package manager that removes `node_modules` then removes links and never the packages of the user. A
//!   package of the workspace itself is linked to its copy in the checkout, so that tests run the change. `worktree.link` of `org.yaml`
//!   adds whole paths, such as a `.venv`.
//! - **A command**, `worktree.setup` of `org.yaml`, under the same policy as the verify command (contract I-4).
//!
//! Links are never part of a change, and [`unlink`] removes them before the checkout is cleaned, so that nothing follows one into the tree
//! of the user.

use super::store::look;
use super::{is_tree_path, place};
use crate::chart::TreeSetup;
use crate::department::LOG;
use crate::ports::{CommandRunner, refused_by_policy};
use anyhow::{Result, ensure};
use knox_util::js;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::Path;
use std::time::Duration;
use std::{fs, io};

const SETUP_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const PACKAGES: &str = "node_modules";
/// What test runs write beside the packages: each checkout has its own.
const PRIVATE: [&str; 8] = [".cache", ".vite", ".vite-temp", ".vitest", ".tmp", ".package-lock.json", ".yarn-state.yml", ".modules.yaml"];

/// What a queue tree says when a change edits a manifest and nothing can install it.
pub(super) const NO_SETUP: &str = "This change edits a dependency manifest, and org.yaml has no `worktree.setup` command to install it in a fresh checkout.";

/// Whether one of these files says which packages there are.
pub(super) fn touches_manifest<'a>(mut paths: impl Iterator<Item = &'a str>) -> bool {
    let manifest = re!(
        r"(^|\/)(package\.json|package-lock\.json|npm-shrinkwrap\.json|yarn\.lock|pnpm-lock\.yaml|bun\.lockb?|requirements[^/]*\.txt|pyproject\.toml|poetry\.lock|uv\.lock|Gemfile(\.lock)?|composer\.(json|lock))$"
    );
    paths.any(|path| manifest.is_match(path))
}

pub(super) struct Links {
    /// Their paths in the checkout.
    pub linked: Vec<String>,
    pub problems: Vec<String>,
}

/// Links packages and the paths of the settings into the checkout. `known` are the files that belong to the tree of the user: a folder with
/// one of them is content and no install.
pub(super) fn link(user: &Path, tree: &Path, config: &TreeSetup, known: &[String]) -> Links {
    let real = |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let (user, tree) = (real(user), real(tree));
    let mut links = Links { linked: Vec::new(), problems: Vec::new() };
    let mut add = |path: String, work: &dyn Fn(&str) -> Result<bool>| match work(&path) {
        Ok(true) => links.linked.push(path),
        Ok(false) => {}
        Err(error) => links.problems.push(format!("could not link {path}: {error:#}")),
    };
    // Every folder with a file of the tree in it.
    let folders: HashSet<&str> = known.iter().flat_map(|path| path.match_indices('/').map(|(at, _)| &path[..at])).collect();
    if config.link_dependencies != Some(false) {
        let mut packages: Vec<&str> =
            known.iter().filter_map(|path| path.strip_suffix("package.json")).filter(|dir| dir.is_empty() || dir.ends_with('/')).collect();
        packages.retain(|dir| !dir.split('/').any(|part| part == PACKAGES));
        packages.sort_by(|a, b| js::len(a).cmp(&js::len(b)).then_with(|| js::locale_compare(a, b)));
        for dir in packages {
            add(format!("{dir}{PACKAGES}"), &|path| {
                let source = user.join(path);
                // A sparse checkout may not have this package.
                if !tree.join(dir).is_dir() || folders.contains(path) || !look(&source)?.is_some_and(|data| data.is_dir()) {
                    return Ok(false);
                }
                mirror(&source, &place(&tree, path)?, &user, &tree)?;
                Ok(true)
            });
        }
    }
    let tracked: HashSet<&str> = known.iter().map(String::as_str).collect();
    for given in &config.link {
        let path: Vec<&str> = given.split('/').filter(|part| !matches!(*part, "" | ".")).collect();
        add(path.join("/"), &|path| {
            ensure!(!given.starts_with('/') && is_tree_path(path), "it is not in the workspace");
            let source = user.join(path);
            if !source.exists() || tracked.contains(path) || folders.contains(path) || look(&tree.join(path))?.is_some() {
                return Ok(false);
            }
            let at = place(&tree, path)?;
            fs::create_dir_all(at.parent().unwrap_or(&tree))?;
            link_to(&source, &at)?;
            Ok(true)
        });
    }
    links
}

/// Links the entries of a package folder.
fn mirror(source: &Path, dest: &Path, user: &Path, tree: &Path) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let (from, at, kind) = (entry.path(), dest.join(entry.file_name()), entry.file_type()?);
        let name = entry.file_name().to_string_lossy().into_owned();
        if PRIVATE.contains(&name.as_str()) || fs::symlink_metadata(&at).is_ok() {
            continue;
        }
        if name == ".bin" && kind.is_dir() {
            mirror_programs(&from, &at)?;
        } else if kind.is_dir() && name.starts_with('@') {
            mirror(&from, &at, user, tree)?;
        } else if kind.is_symlink() {
            // One that leads nowhere has nothing to offer.
            let Ok(target) = fs::canonicalize(&from) else { continue };
            match target.strip_prefix(user) {
                Ok(package) if !package.iter().any(|part| part == OsStr::new(PACKAGES)) => link_to(&tree.join(package), &at)?,
                _ => link_to(&from, &at)?,
            }
        } else {
            link_to(&from, &at)?;
        }
    }
    Ok(())
}

/// The programs of the packages. Their relative links stay as they are, so that the program of a workspace package is the one in the
/// checkout.
fn mirror_programs(source: &Path, dest: &Path) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let (from, at, kind) = (entry.path(), dest.join(entry.file_name()), entry.file_type()?);
        if kind.is_symlink() {
            let target = fs::read_link(&from)?;
            if target.is_absolute() { link_to(&from, &at)? } else { symlink(&target, &at, from.is_dir())? }
        } else if kind.is_file() {
            // With its mode.
            fs::copy(&from, &at)?;
        }
    }
    Ok(())
}

/// A link to something that is there.
fn link_to(target: &Path, at: &Path) -> io::Result<()> {
    match fs::metadata(target) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        data => symlink(target, at, data?.is_dir()),
    }
}

#[cfg(unix)]
fn symlink(target: &Path, at: &Path, _is_dir: bool) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)
}

/// Links need a privilege here that most users do not have. A junction does not, and a file is copied.
#[cfg(windows)]
fn symlink(target: &Path, at: &Path, is_dir: bool) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    let target = if target.is_absolute() { target.to_path_buf() } else { at.parent().unwrap_or(at).join(target) };
    if !is_dir {
        return fs::copy(target, at).map(drop);
    }
    if std::os::windows::fs::symlink_dir(&target, at).is_ok() {
        return Ok(());
    }
    let mut command = std::process::Command::new("cmd");
    command.raw_arg(format!("/d /s /c \"mklink /J \"{}\" \"{}\"\"", at.display(), target.display())).creation_flags(0x0800_0000);
    let made = command.output()?;
    if made.status.success() { Ok(()) } else { Err(io::Error::other(String::from_utf8_lossy(&made.stderr).trim().to_string())) }
}

/// Runs the setup command of the settings in the checkout; why that did not work.
pub(super) async fn run(tree: &Path, config: &TreeSetup, runner: &dyn CommandRunner) -> Option<String> {
    let command = config.setup.as_deref().filter(|command| !command.is_empty())?;
    if let Some(reason) = refused_by_policy(command, tree) {
        return Some(format!("setup command refused by policy: {reason}"));
    }
    let run = runner.run(command, tree, SETUP_TIMEOUT).await;
    if run.exit_code == Some(0) {
        return None;
    }
    let why = run.reason.or_else(|| run.exit_code.map(|code| format!("exit {code}"))).unwrap_or_default();
    Some(format!("setup command failed ({why}): {command}\n{}", js::slice(&run.output, -2_000, None)))
}

/// Removes the links themselves, and never what they lead to.
pub(super) fn unlink(tree: &Path, linked: &[String]) {
    for path in linked {
        let path = path.trim_end_matches('/');
        // The last part may be a link, those before it may not: a seat could have put one there that leads to the user.
        let at = match path.rsplit_once('/') {
            Some((folder, name)) => place(tree, folder).map(|folder| folder.join(name)),
            None => Ok(tree.join(path)),
        };
        if let Err(error) = at.and_then(|at| unlink_at(&at)) {
            LOG.warn(format_args!("{path} is not unlinked: {error:#}"));
        }
    }
}

fn unlink_at(at: &Path) -> Result<()> {
    let Some(data) = look(at)? else { return Ok(()) };
    if data.is_symlink() {
        remove_link(at)?;
    } else if data.is_dir() {
        for entry in fs::read_dir(at)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type()?.is_symlink() || name.starts_with('@') || name == ".bin" {
                unlink_at(&entry.path())?;
            }
        }
    }
    Ok(())
}

fn remove_link(at: &Path) -> io::Result<()> {
    // Windows removes a link to a folder as a folder.
    fs::remove_file(at).or_else(|error| if cfg!(windows) { fs::remove_dir(at) } else { Err(error) })
}
